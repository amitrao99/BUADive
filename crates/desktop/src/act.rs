//! Operating a control, after checking that it is still what was approved.

use std::thread;
use std::time::Duration;

use deskhand_core::{AllowedApp, DesktopError, Element, MAX_TEXT_CHARS, Role, Verb};

use crate::bus::{Bus, CallError, Obj, TEXT};
use crate::identity;
use crate::map;
use crate::node::{self, Node, Reading};
use crate::snapshot::{Record, Records, window_title};

/// How long an accepted action is given to take effect. Qt releases a pressed
/// button about 100 ms later and ignores a second press until then.
const SETTLE: Duration = Duration::from_millis(200);
const READ_BACK_ATTEMPTS: u32 = 5;
const READ_BACK_PAUSE: Duration = Duration::from_millis(60);

fn stale(why: impl Into<String>) -> DesktopError {
    DesktopError::Stale(why.into())
}

fn unsupported(why: &str) -> DesktopError {
    DesktopError::Unsupported(why.to_owned())
}

pub(crate) struct Actor<'a> {
    pub bus: &'a Bus,
    pub apps: &'a [AllowedApp],
    pub uid: u32,
    pub records: &'a Records,
}

fn object(expected: &Element) -> Obj<'_> {
    Obj {
        bus_name: &expected.handle.bus_name,
        path: &expected.handle.path,
    }
}

impl Actor<'_> {
    /// The owning process is still the one seen in the snapshot, and still allowed.
    fn verify_owner(&self, record: &Record, expected: &Element) -> Result<(), DesktopError> {
        match identity::identify(self.bus, self.apps, self.uid, &expected.handle.bus_name) {
            Ok(Some(now)) if now == record.identity => {}
            Ok(_) => return Err(stale("its application is gone or is a different process")),
            Err(e) => return Err(stale(format!("its application could not be verified: {e}"))),
        }
        let owner = self.apps.get(record.identity.app).map(|a| a.name.as_str());
        if owner != Some(expected.app.as_str()) {
            return Err(stale("it belongs to a different application"));
        }
        Ok(())
    }

    /// Reads the control again and compares it with what was approved.
    fn recheck(&self, expected: &Element) -> Result<(&Record, Box<Node>), DesktopError> {
        let record = self
            .records
            .get(&expected.handle)
            .ok_or_else(|| stale("it is not part of the latest snapshot"))?;
        self.verify_owner(record, expected)?;

        let node = match node::read(self.bus, object(expected), record.top_level) {
            Ok(Reading::Shown(node)) => node,
            Ok(_) => return Err(stale("it is no longer showing")),
            Err(e) => return Err(stale(format!("it could not be read again: {e}"))),
        };
        if node.role != expected.role {
            return Err(stale("its role changed"));
        }
        if node.terminal {
            return Err(unsupported("terminals are never operated or written"));
        }
        if node.label != expected.label || node.label_hash != record.label_hash {
            return Err(stale("its label changed"));
        }
        if node.enabled != expected.enabled {
            return Err(stale(if node.enabled {
                "it was disabled and no longer is"
            } else {
                "it is now disabled"
            }));
        }
        if node.editable != expected.editable {
            return Err(stale("whether it can be edited changed"));
        }
        if node.checked != expected.checked {
            return Err(stale("its checked state changed"));
        }
        self.recheck_window(record, expected)?;

        if !node.enabled {
            return Err(unsupported("the control is disabled"));
        }
        if node.role == Role::Secret {
            return Err(unsupported("password fields are never operated or written"));
        }
        Ok((record, node))
    }

    /// Frame titles follow the open document, but a dialog's title is part of what
    /// its buttons mean.
    fn recheck_window(&self, record: &Record, expected: &Element) -> Result<(), DesktopError> {
        if expected.window != record.window.title {
            return Err(stale("its window title changed"));
        }
        let Some(path) = &record.window.path else {
            return Ok(());
        };
        if *path == expected.handle.path {
            return Ok(());
        }
        let window = Obj {
            bus_name: &expected.handle.bus_name,
            path,
        };
        match node::read(self.bus, window, record.window.top_level) {
            Ok(Reading::Shown(window)) => {
                if record.window.is_dialog
                    && window_title(&window.label, &expected.app) != expected.window
                {
                    return Err(stale("the title of its dialog changed"));
                }
                Ok(())
            }
            Ok(_) => Err(stale("its window is no longer showing")),
            Err(e) => Err(stale(format!("its window could not be read again: {e}"))),
        }
    }

    pub fn control(&self, expected: &Element, verb: Verb) -> Result<(), DesktopError> {
        let (record, node) = self.recheck(expected)?;
        if !expected.verbs.contains(&verb) {
            return Err(unsupported("the control did not offer that action"));
        }
        if expected.approval_covers_value(verb) && node.value != expected.value {
            return Err(stale("its value changed"));
        }
        let action = node
            .actions
            .iter()
            .find(|a| a.verb == verb)
            .ok_or_else(|| stale("it no longer offers that action"))?;
        let obj = object(expected);
        match self.bus.action_name(obj, action.index) {
            Ok(name) if name == action.name => {}
            Ok(_) => return Err(stale("its actions changed")),
            Err(e) => return Err(stale(format!("its actions could not be read again: {e}"))),
        }
        self.verify_owner(record, expected)?;
        accepted(self.bus.do_action(obj, action.index))?;
        thread::sleep(SETTLE);
        Ok(())
    }

    pub fn set_text(&self, expected: &Element, text: &str) -> Result<(), DesktopError> {
        if text.chars().count() > MAX_TEXT_CHARS {
            return Err(unsupported("the text is too long"));
        }
        if expected.role == Role::Secret {
            return Err(unsupported("password fields are never operated or written"));
        }
        let (record, node) = self.recheck(expected)?;
        if !node.editable {
            return Err(unsupported(
                "it does not accept text through the accessibility interface",
            ));
        }
        unchanged_contents(record, &node, expected)?;
        let obj = object(expected);
        self.verify_owner(record, expected)?;
        accepted(self.bus.set_text_contents(obj, text))?;
        if node.has_text {
            self.read_back(obj, text)?;
        }
        Ok(())
    }

    /// Confirms that the control now holds exactly `text`.
    fn read_back(&self, obj: Obj<'_>, text: &str) -> Result<(), DesktopError> {
        let unconfirmed = |e: CallError| {
            DesktopError::Other(format!("the text was sent but could not be read back: {e}"))
        };
        // Some toolkits count characters and others UTF-16 units; the latter is
        // never smaller, so anything longer than this cannot be the same text.
        let longest = text.encode_utf16().count();
        for attempt in 0..READ_BACK_ATTEMPTS {
            if attempt > 0 {
                thread::sleep(READ_BACK_PAUSE);
            }
            if self.bus.role(obj).map_err(unconfirmed)? == map::role::PASSWORD_TEXT {
                return Err(DesktopError::Other(
                    "the control became a password field, so the text was not read back".into(),
                ));
            }
            let count = self
                .bus
                .int_property(obj, TEXT, "CharacterCount")
                .map_err(unconfirmed)?;
            if usize::try_from(count).is_ok_and(|c| c <= longest) {
                let now = if count == 0 {
                    String::new()
                } else {
                    self.bus.text(obj, 0, count).map_err(unconfirmed)?
                };
                if now == text {
                    return Ok(());
                }
            }
        }
        Err(DesktopError::Other(
            "the text did not read back as written; the control holds something else".into(),
        ))
    }
}

/// Writing replaces everything, so everything must still be what it was: text
/// typed since the snapshot must not be destroyed.
fn unchanged_contents(
    record: &Record,
    node: &Node,
    expected: &Element,
) -> Result<(), DesktopError> {
    if node.value != expected.value {
        return Err(stale("its contents changed"));
    }
    if !node.has_text {
        return Ok(());
    }
    // The value may be cut, so the fingerprint of the whole text decides.
    match (record.contents, node.contents) {
        (Some(before), Some(now)) if before == now => Ok(()),
        (Some(_), Some(_)) => Err(stale("its contents changed")),
        _ => Err(unsupported(
            "what it holds is too long to check, so it is not overwritten",
        )),
    }
}

/// Turns the answer to an operation into success only if the application said so.
fn accepted(answer: Result<bool, CallError>) -> Result<(), DesktopError> {
    match answer {
        Ok(true) => Ok(()),
        Ok(false) => Err(DesktopError::Other(
            "the application refused the request".into(),
        )),
        Err(CallError::Timeout) => Err(DesktopError::Other(
            "the application has not answered (a dialog it opened may be holding the reply); \
             it may or may not have happened"
                .into(),
        )),
        Err(e) => Err(DesktopError::Other(format!("the request failed: {e}"))),
    }
}
