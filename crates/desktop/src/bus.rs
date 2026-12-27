//! The handful of raw D-Bus calls Deskhand needs. Every reply is deserialised
//! against an expected signature, so a malformed one is an error, never a panic.

use std::cell::Cell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use deskhand_core::DesktopError;
use serde::Serialize;
use zbus::connection::Builder;
use zbus::message::Message;
use zbus::{Connection, DBusError, DynamicType, OwnedObjectPath, OwnedVariant, Variant, block_on};

use crate::map::States;

const DAEMON: &str = "org.freedesktop.DBus";
const DAEMON_PATH: &str = "/org/freedesktop/DBus";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

pub(crate) const REGISTRY: &str = "org.a11y.atspi.Registry";
pub(crate) const ROOT_PATH: &str = "/org/a11y/atspi/accessible/root";
pub(crate) const NULL_PATH: &str = "/org/a11y/atspi/null";

pub(crate) const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
pub(crate) const ACTION: &str = "org.a11y.atspi.Action";
pub(crate) const TEXT: &str = "org.a11y.atspi.Text";
pub(crate) const EDITABLE_TEXT: &str = "org.a11y.atspi.EditableText";
pub(crate) const VALUE: &str = "org.a11y.atspi.Value";

/// How long one call to an application or the bus may take.
const CALL_TIMEOUT: Duration = Duration::from_millis(800);
/// The session bus may have to start the accessibility services first.
const SESSION_TIMEOUT: Duration = Duration::from_secs(5);
const REGISTRY_START_ATTEMPTS: u32 = 5;

/// Why a call produced no usable answer.
#[derive(Debug)]
pub(crate) enum CallError {
    /// No reply within the time limit: the peer is hung or busy.
    Timeout,
    /// An error reply or an unusable one. Holds only a D-Bus error name or a
    /// description of our own, never free text from the peer.
    Failed(String),
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::Timeout => f.write_str("no answer in time"),
            CallError::Failed(why) => f.write_str(why),
        }
    }
}

impl From<zbus::Error> for CallError {
    fn from(error: zbus::Error) -> Self {
        match error {
            zbus::Error::InputOutput(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                CallError::Timeout
            }
            zbus::Error::InputOutput(e) => {
                CallError::Failed(format!("bus connection: {}", e.kind()))
            }
            zbus::Error::Connection(e, _) => {
                CallError::Failed(format!("bus connection: {}", e.kind()))
            }
            // Only the name: the description is free text from the peer.
            zbus::Error::MethodError(name, _, _) => CallError::Failed(name.to_string()),
            zbus::Error::FDO(e) => CallError::Failed(e.name().to_string()),
            zbus::Error::IncorrectType | zbus::Error::SignatureMismatch(..) => {
                CallError::Failed("unexpected reply type".into())
            }
            _ => CallError::Failed("D-Bus call failed".into()),
        }
    }
}

/// One accessible object: which connection owns it and where.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Obj<'a> {
    pub bus_name: &'a str,
    pub path: &'a str,
}

/// A reference to an accessible object as applications send it.
pub(crate) type ObjectRef = (String, OwnedObjectPath);

fn unavailable(what: &str) -> impl FnOnce(zbus::Error) -> DesktopError + '_ {
    move |e| DesktopError::Unavailable(format!("{what}: {}", CallError::from(e)))
}

fn session() -> Result<Connection, DesktopError> {
    block_on(Builder::session().method_timeout(SESSION_TIMEOUT).build())
        .map_err(unavailable("cannot connect to the session bus"))
}

/// Sets `org.a11y.Status.IsEnabled` on the session bus.
pub(crate) fn set_accessibility_enabled() -> Result<(), DesktopError> {
    let session = session()?;
    let body = ("org.a11y.Status", "IsEnabled", Variant::from(true));
    let call = session.call_method(
        Some("org.a11y.Bus"),
        "/org/a11y/bus",
        Some(PROPERTIES),
        "Set",
        &body,
    );
    block_on(call)
        .map(drop)
        .map_err(unavailable("cannot enable accessibility"))
}

fn accessibility_address() -> Result<String, DesktopError> {
    let session = session()?;
    let call = session.call_method(
        Some("org.a11y.Bus"),
        "/org/a11y/bus",
        Some("org.a11y.Bus"),
        "GetAddress",
        &(),
    );
    let reply = block_on(call).map_err(unavailable("cannot ask for the accessibility bus"))?;
    let address: String = reply
        .body()
        .deserialize()
        .map_err(unavailable("bad accessibility bus address"))?;
    if address.is_empty() {
        return Err(DesktopError::Unavailable(
            "there is no accessibility bus".into(),
        ));
    }
    Ok(address)
}

/// A connection to the accessibility bus.
pub(crate) struct Bus {
    connection: Connection,
    /// No call is started after this, so that an application which answers every
    /// call just in time cannot stretch one control without end.
    deadline: Cell<Option<Instant>>,
}

impl Bus {
    pub fn connect() -> Result<Self, DesktopError> {
        let address = accessibility_address()?;
        let connecting = Builder::address(address.as_str())
            .method_timeout(CALL_TIMEOUT)
            .build();
        let connection =
            block_on(connecting).map_err(unavailable("cannot connect to the accessibility bus"))?;
        let bus = Self {
            connection,
            deadline: Cell::new(None),
        };
        bus.start_registry();
        Ok(bus)
    }

    pub fn set_deadline(&self, deadline: Option<Instant>) {
        self.deadline.set(deadline);
    }

    /// Starting the registry can outlast one call. Failure is not reported here:
    /// the first snapshot reports it.
    fn start_registry(&self) {
        for _ in 0..REGISTRY_START_ATTEMPTS {
            match self.call(
                DAEMON,
                DAEMON_PATH,
                DAEMON,
                "StartServiceByName",
                &(REGISTRY, 0u32),
            ) {
                Err(CallError::Timeout) => {}
                _ => break,
            }
        }
    }

    fn call<B>(
        &self,
        destination: &str,
        path: &str,
        interface: &str,
        member: &str,
        body: &B,
    ) -> Result<Message, CallError>
    where
        B: Serialize + DynamicType,
    {
        if self.deadline.get().is_some_and(|d| Instant::now() >= d) {
            return Err(CallError::Timeout);
        }
        let call =
            self.connection
                .call_method(Some(destination), path, Some(interface), member, body);
        let reply = block_on(call)?;
        // For a unique name, the daemon-stamped sender must be that very peer.
        if destination.starts_with(':')
            && reply.header().sender().map(|s| s.as_str()) != Some(destination)
        {
            return Err(CallError::Failed("reply from the wrong peer".into()));
        }
        Ok(reply)
    }

    fn on<B>(
        &self,
        obj: Obj<'_>,
        interface: &str,
        member: &str,
        body: &B,
    ) -> Result<Message, CallError>
    where
        B: Serialize + DynamicType,
    {
        self.call(obj.bus_name, obj.path, interface, member, body)
    }

    fn property(
        &self,
        obj: Obj<'_>,
        interface: &str,
        name: &str,
    ) -> Result<OwnedVariant, CallError> {
        let reply = self.on(obj, PROPERTIES, "Get", &(interface, name))?;
        Ok(reply.body().deserialize()?)
    }

    pub fn string_property(
        &self,
        obj: Obj<'_>,
        interface: &str,
        name: &str,
    ) -> Result<String, CallError> {
        Ok(String::try_from(self.property(obj, interface, name)?)?)
    }

    pub fn int_property(
        &self,
        obj: Obj<'_>,
        interface: &str,
        name: &str,
    ) -> Result<i32, CallError> {
        Ok(i32::try_from(self.property(obj, interface, name)?)?)
    }

    pub fn float_property(
        &self,
        obj: Obj<'_>,
        interface: &str,
        name: &str,
    ) -> Result<f64, CallError> {
        Ok(f64::try_from(self.property(obj, interface, name)?)?)
    }

    /// The process id the bus daemon recorded for a connection.
    pub fn process_of(&self, bus_name: &str) -> Result<u32, CallError> {
        let reply = self.call(
            DAEMON,
            DAEMON_PATH,
            DAEMON,
            "GetConnectionUnixProcessID",
            &(bus_name,),
        )?;
        Ok(reply.body().deserialize()?)
    }

    pub fn user_of(&self, bus_name: &str) -> Result<u32, CallError> {
        let reply = self.call(
            DAEMON,
            DAEMON_PATH,
            DAEMON,
            "GetConnectionUnixUser",
            &(bus_name,),
        )?;
        Ok(reply.body().deserialize()?)
    }

    pub fn children(&self, obj: Obj<'_>) -> Result<Vec<ObjectRef>, CallError> {
        let reply = self.on(obj, ACCESSIBLE, "GetChildren", &())?;
        Ok(reply.body().deserialize()?)
    }

    pub fn child_at(&self, obj: Obj<'_>, index: i32) -> Result<ObjectRef, CallError> {
        let reply = self.on(obj, ACCESSIBLE, "GetChildAtIndex", &(index,))?;
        Ok(reply.body().deserialize()?)
    }

    pub fn role(&self, obj: Obj<'_>) -> Result<u32, CallError> {
        let reply = self.on(obj, ACCESSIBLE, "GetRole", &())?;
        Ok(reply.body().deserialize()?)
    }

    pub fn states(&self, obj: Obj<'_>) -> Result<States, CallError> {
        let reply = self.on(obj, ACCESSIBLE, "GetState", &())?;
        let words: Vec<u32> = reply.body().deserialize()?;
        Ok(States::from_words(&words))
    }

    pub fn interfaces(&self, obj: Obj<'_>) -> Result<Vec<String>, CallError> {
        let reply = self.on(obj, ACCESSIBLE, "GetInterfaces", &())?;
        Ok(reply.body().deserialize()?)
    }

    pub fn attributes(&self, obj: Obj<'_>) -> Result<HashMap<String, String>, CallError> {
        let reply = self.on(obj, ACCESSIBLE, "GetAttributes", &())?;
        Ok(reply.body().deserialize()?)
    }

    pub fn relations(&self, obj: Obj<'_>) -> Result<Vec<(u32, Vec<ObjectRef>)>, CallError> {
        let reply = self.on(obj, ACCESSIBLE, "GetRelationSet", &())?;
        Ok(reply.body().deserialize()?)
    }

    pub fn action_name(&self, obj: Obj<'_>, index: i32) -> Result<String, CallError> {
        let reply = self.on(obj, ACTION, "GetName", &(index,))?;
        Ok(reply.body().deserialize()?)
    }

    pub fn do_action(&self, obj: Obj<'_>, index: i32) -> Result<bool, CallError> {
        let reply = self.on(obj, ACTION, "DoAction", &(index,))?;
        Ok(reply.body().deserialize()?)
    }

    pub fn text(&self, obj: Obj<'_>, start: i32, end: i32) -> Result<String, CallError> {
        let reply = self.on(obj, TEXT, "GetText", &(start, end))?;
        Ok(reply.body().deserialize()?)
    }

    pub fn set_text_contents(&self, obj: Obj<'_>, text: &str) -> Result<bool, CallError> {
        let reply = self.on(obj, EDITABLE_TEXT, "SetTextContents", &(text,))?;
        Ok(reply.body().deserialize()?)
    }
}
