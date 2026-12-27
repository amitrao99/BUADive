//! Walking the accessibility trees of the allowed applications, within limits.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use deskhand_core::{AllowedApp, DesktopError, Element, Handle, Role, Snapshot};

use crate::bus::{Bus, CallError, NULL_PATH, Obj, ObjectRef, REGISTRY, ROOT_PATH};
use crate::identity::{self, Identity};
use crate::map;
use crate::node::{self, Contents, Node, Reading};

/// Limits on one snapshot.
const MAX_ELEMENTS: usize = 600;
const MAX_VISITED: usize = 4_000;
const MAX_DEPTH: u16 = 40;
const MAX_CHILDREN: usize = 512;
const MAX_REGISTERED: usize = 256;
const MAX_ERRORS_PER_APP: u32 = 25;
const DEADLINE: Duration = Duration::from_secs(4);
/// The least an application is offered, when that much is left.
const MIN_APP_TIME: Duration = Duration::from_millis(1_500);
const MIN_APP_VISITED: usize = 1_000;
const MIN_APP_ELEMENTS: usize = 150;

/// The window a control was found in.
#[derive(Debug, Clone)]
pub(crate) struct WindowRef {
    pub title: String,
    /// `None` outside any window.
    pub path: Option<String>,
    pub top_level: bool,
    pub is_dialog: bool,
}

/// What must still hold when a listed control is acted on.
#[derive(Debug, Clone)]
pub(crate) struct Record {
    pub identity: Identity,
    pub top_level: bool,
    pub label_hash: u64,
    pub contents: Option<Contents>,
    pub window: WindowRef,
}

pub(crate) type Records = HashMap<Handle, Record>;

/// Title of a window from its label.
pub(crate) fn window_title(label: &str, app: &str) -> String {
    if label.is_empty() { app } else { label }.to_owned()
}

/// Every connection registered as an accessible application.
pub(crate) fn registered(bus: &Bus) -> Result<Vec<ObjectRef>, DesktopError> {
    let root = Obj {
        bus_name: REGISTRY,
        path: ROOT_PATH,
    };
    let mut entries = bus
        .children(root)
        .map_err(|e| DesktopError::Unavailable(format!("the accessibility registry: {e}")))?;
    entries.truncate(MAX_REGISTERED);
    Ok(entries)
}

/// The registered application objects that belong to allowed applications.
fn targets(
    bus: &Bus,
    apps: &[AllowedApp],
    uid: u32,
    deadline: Instant,
    truncated: &mut bool,
) -> Result<Vec<(Identity, String, String)>, DesktopError> {
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for (bus_name, path) in registered(bus)? {
        if Instant::now() >= deadline {
            *truncated = true;
            break;
        }
        let path = path.as_str().to_owned();
        if !seen.insert((bus_name.clone(), path.clone())) {
            continue;
        }
        // An error here means the connection has gone: nothing to show.
        if let Ok(Some(identity)) = identity::identify(bus, apps, uid, &bus_name) {
            found.push((identity, bus_name, path));
        }
    }
    Ok(found)
}

/// An equal share of what is left, but not less than `floor` while that is available.
fn share<T: Ord + Copy>(equal: T, floor: T, left: T) -> T {
    equal.max(floor.min(left))
}

pub(crate) fn take(
    bus: &Bus,
    apps: &[AllowedApp],
    uid: u32,
) -> Result<(Snapshot, Records), DesktopError> {
    let deadline = Instant::now() + DEADLINE;
    let mut snapshot = Snapshot::default();
    let mut records = Records::new();
    let found = targets(bus, apps, uid, deadline, &mut snapshot.truncated)?;

    let mut visited_left = MAX_VISITED;
    let mut visited: HashMap<&str, HashSet<String>> = HashMap::new();
    for (position, (identity, bus_name, root)) in found.iter().enumerate() {
        let Some(app) = apps.get(identity.app) else {
            continue;
        };
        let apps_left = found.len().saturating_sub(position).max(1);
        let now = Instant::now();
        let time_left = deadline.saturating_duration_since(now);
        let time = share(
            time_left / u32::try_from(apps_left).unwrap_or(u32::MAX),
            MIN_APP_TIME,
            time_left,
        );
        let visits = share(visited_left / apps_left, MIN_APP_VISITED, visited_left);
        let room = MAX_ELEMENTS.saturating_sub(snapshot.elements.len());
        let elements = share(room / apps_left, MIN_APP_ELEMENTS, room);

        let mut walk = Walk {
            bus,
            app: &app.name,
            bus_name,
            identity: *identity,
            deadline: now + time,
            visits_left: visits,
            elements_left: elements,
            errors: 0,
            visited: visited.entry(bus_name).or_default(),
            snapshot: &mut snapshot,
            records: &mut records,
        };
        bus.set_deadline(Some(walk.deadline));
        walk.application(root);
        bus.set_deadline(None);
        visited_left = visited_left.saturating_sub(visits - walk.visits_left);
    }
    Ok((snapshot, records))
}

/// The rest of the current application is to be skipped.
struct Abandon;

struct Walk<'a> {
    bus: &'a Bus,
    app: &'a str,
    bus_name: &'a str,
    identity: Identity,
    deadline: Instant,
    visits_left: usize,
    elements_left: usize,
    errors: u32,
    visited: &'a mut HashSet<String>,
    snapshot: &'a mut Snapshot,
    records: &'a mut Records,
}

impl Walk<'_> {
    fn obj<'p>(&'p self, path: &'p str) -> Obj<'p> {
        Obj {
            bus_name: self.bus_name,
            path,
        }
    }

    /// Walks from the application object, which is never listed itself.
    fn application(&mut self, root: &str) {
        let outside = WindowRef {
            title: self.app.to_owned(),
            path: None,
            top_level: false,
            is_dialog: false,
        };
        if self.visited.insert(root.to_owned()) {
            // `Abandon` has already recorded why; there is nothing more to do.
            let _ = self.descend(root, 0, &outside);
        }
    }

    fn abandon(&mut self) -> Abandon {
        self.snapshot.truncated = true;
        Abandon
    }

    /// Counts a failed call. Gives up on an application that hangs or keeps failing.
    fn failed(&mut self, error: &CallError) -> Result<(), Abandon> {
        self.errors += 1;
        match error {
            CallError::Failed(_) if self.errors <= MAX_ERRORS_PER_APP => Ok(()),
            _ => Err(self.abandon()),
        }
    }

    fn check_time(&mut self) -> Result<(), Abandon> {
        if Instant::now() >= self.deadline {
            return Err(self.abandon());
        }
        Ok(())
    }

    /// Paths of the children of `path` that belong to the same connection.
    fn children(&mut self, path: &str) -> Result<Vec<String>, Abandon> {
        let count =
            match self
                .bus
                .int_property(self.obj(path), crate::bus::ACCESSIBLE, "ChildCount")
            {
                Ok(count) => usize::try_from(count).unwrap_or(0),
                Err(e) => return self.failed(&e).map(|()| Vec::new()),
            };
        if count == 0 {
            return Ok(Vec::new());
        }
        let mut refs = Vec::new();
        if count <= MAX_CHILDREN {
            match self.bus.children(self.obj(path)) {
                Ok(all) => refs = all,
                Err(e) => self.failed(&e)?,
            }
        } else {
            // Never ask for the whole list of an enormous container.
            self.snapshot.truncated = true;
            for index in (0..).take(MAX_CHILDREN) {
                self.check_time()?;
                match self.bus.child_at(self.obj(path), index) {
                    Ok(child) => refs.push(child),
                    Err(e) => self.failed(&e)?,
                }
            }
        }
        if refs.len() > MAX_CHILDREN {
            self.snapshot.truncated = true;
            refs.truncate(MAX_CHILDREN);
        }
        Ok(refs
            .into_iter()
            // A reference into another connection could point anywhere: never follow.
            .filter(|(owner, child)| owner == self.bus_name && child.as_str() != NULL_PATH)
            .map(|(_, child)| child.as_str().to_owned())
            .collect())
    }

    fn descend(&mut self, path: &str, depth: u16, window: &WindowRef) -> Result<(), Abandon> {
        for child in self.children(path)? {
            self.visit(&child, depth, window)?;
        }
        Ok(())
    }

    fn visit(&mut self, path: &str, depth: u16, window: &WindowRef) -> Result<(), Abandon> {
        self.check_time()?;
        if !self.visited.insert(path.to_owned()) {
            return Ok(());
        }
        let Some(left) = self.visits_left.checked_sub(1) else {
            return Err(self.abandon());
        };
        self.visits_left = left;

        let top_level = depth == 0;
        let mut inner = None;
        match node::read(self.bus, self.obj(path), top_level) {
            Ok(Reading::Hidden) => return Ok(()),
            Ok(Reading::OffScreen) => {}
            Ok(Reading::Shown(node)) => {
                if matches!(node.role, Role::Window | Role::Dialog) {
                    inner = Some(WindowRef {
                        title: window_title(&node.label, self.app),
                        path: Some(path.to_owned()),
                        top_level,
                        is_dialog: node.role == Role::Dialog,
                    });
                }
                // Whatever is inside a secret control may repeat the secret, and a
                // terminal is left closed altogether.
                let closed = node.role == Role::Secret || node.terminal;
                self.list(path, depth, inner.as_ref().unwrap_or(window), *node)?;
                if closed {
                    return Ok(());
                }
            }
            Err(e) => return self.failed(&e),
        }

        let window = inner.as_ref().unwrap_or(window);
        if depth >= MAX_DEPTH {
            self.snapshot.truncated = true;
            return Ok(());
        }
        self.descend(path, depth + 1, window)
    }

    fn list(
        &mut self,
        path: &str,
        depth: u16,
        window: &WindowRef,
        node: Node,
    ) -> Result<(), Abandon> {
        let verbs: Vec<_> = node.actions.iter().map(|a| a.verb).collect();
        if !map::worth_listing(
            node.role,
            !node.label.is_empty(),
            node.value.as_ref().is_some_and(|v| !v.is_empty()),
            !verbs.is_empty(),
            node.editable,
        ) {
            return Ok(());
        }
        let Some(left) = self.elements_left.checked_sub(1) else {
            return Err(self.abandon());
        };
        self.elements_left = left;

        let handle = Handle {
            bus_name: self.bus_name.to_owned(),
            path: path.to_owned(),
        };
        self.records.insert(
            handle.clone(),
            Record {
                identity: self.identity,
                top_level: depth == 0,
                label_hash: node.label_hash,
                contents: node.contents,
                window: window.clone(),
            },
        );
        self.snapshot.elements.push(Element {
            id: format!("e{}", self.snapshot.elements.len() + 1),
            app: self.app.to_owned(),
            role: node.role,
            label: node.label,
            value: node.value,
            verbs,
            editable: node.editable,
            enabled: node.enabled,
            focused: node.focused,
            checked: node.checked,
            depth,
            window: window.title.clone(),
            handle,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_of_a_budget() {
        assert_eq!(share(2_000, 1_000, 4_000), 2_000);
        assert_eq!(share(100, 1_000, 4_000), 1_000);
        assert_eq!(share(100, 1_000, 400), 400);
        assert_eq!(share(0, 150, 0), 0);
    }

    #[test]
    fn untitled_windows_are_named_after_the_application() {
        assert_eq!(window_title("", "kcalc"), "kcalc");
        assert_eq!(window_title("Save", "kwrite"), "Save");
    }
}
