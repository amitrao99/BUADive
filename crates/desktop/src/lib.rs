//! Desktop backend over AT-SPI2, the Linux accessibility bus.
//!
//! Only the processes of allowed applications are ever spoken to. They are named by
//! the executable the kernel reports for the process id the bus daemon recorded,
//! never by anything an application says about itself.

mod act;
mod bus;
mod identity;
mod map;
mod node;
mod proc;
mod snapshot;
mod spawn;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use deskhand_core::{AllowedApp, Desktop, DesktopError, Element, Snapshot, Verb};

use crate::act::Actor;
use crate::bus::Bus;
use crate::snapshot::Records;

/// A process with a connection to the accessibility bus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningApp {
    pub exe: PathBuf,
    pub pid: u32,
}

/// The allowed applications, seen and operated through AT-SPI2.
pub struct AtspiDesktop {
    bus: Bus,
    apps: Vec<AllowedApp>,
    uid: u32,
    /// About the elements of the latest snapshot; nothing else can be acted on.
    records: Records,
}

/// Tells applications (Qt and KDE ones in particular) to expose their controls.
/// Applications that are already running may have to be restarted.
pub fn enable_accessibility() -> Result<(), DesktopError> {
    bus::set_accessibility_enabled()
}

impl AtspiDesktop {
    pub fn connect(apps: Vec<AllowedApp>) -> Result<AtspiDesktop, DesktopError> {
        let uid = proc::own_uid()
            .ok_or_else(|| DesktopError::Unavailable("cannot read /proc/self/status".into()))?;
        Ok(Self {
            bus: Bus::connect()?,
            apps,
            uid,
            records: Records::new(),
        })
    }

    /// Executables of this user's processes on the accessibility bus. Nothing is
    /// asked of the applications themselves.
    pub fn running_apps(&self) -> Result<Vec<RunningApp>, DesktopError> {
        let mut seen = HashSet::new();
        let mut running = Vec::new();
        for (bus_name, _) in snapshot::registered(&self.bus)? {
            if !bus_name.starts_with(':') || self.bus.user_of(&bus_name).ok() != Some(self.uid) {
                continue;
            }
            let Ok(pid) = self.bus.process_of(&bus_name) else {
                continue;
            };
            if !seen.insert(pid) {
                continue;
            }
            if let Some(exe) = proc::executable(pid) {
                running.push(RunningApp { exe, pid });
            }
        }
        running.sort_by(|a, b| (&a.exe, a.pid).cmp(&(&b.exe, b.pid)));
        Ok(running)
    }

    fn actor(&self) -> Actor<'_> {
        Actor {
            bus: &self.bus,
            apps: &self.apps,
            uid: self.uid,
            records: &self.records,
        }
    }
}

impl Desktop for AtspiDesktop {
    fn snapshot(&mut self) -> Result<Snapshot, DesktopError> {
        // A failed snapshot must not leave an older one actionable.
        self.records.clear();
        let (snapshot, records) = snapshot::take(&self.bus, &self.apps, self.uid)?;
        self.records = records;
        Ok(snapshot)
    }

    fn control(&mut self, expected: &Element, verb: Verb) -> Result<(), DesktopError> {
        self.actor().control(expected, verb)
    }

    fn set_text(&mut self, expected: &Element, text: &str) -> Result<(), DesktopError> {
        self.actor().set_text(expected, text)
    }

    fn launch(&mut self, app: &AllowedApp) -> Result<(), DesktopError> {
        spawn::launch(&self.apps, app)
    }

    fn open_url(&mut self, url: &str) -> Result<(), DesktopError> {
        spawn::open_url(Path::new(spawn::OPENER), url)
    }
}
