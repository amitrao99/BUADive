//! Deciding whether a connection belongs to an allowed application. Only the bus
//! daemon and the kernel are consulted: the application itself is never asked.

use deskhand_core::AllowedApp;

use crate::bus::{Bus, CallError};
use crate::proc;

/// A verified process. Equal values mean the same process, not merely the same pid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Identity {
    pub pid: u32,
    pub start_time: u64,
    /// Index into the list of allowed applications.
    pub app: usize,
}

/// `Ok(None)` for anything that is not an allowed application of this user.
pub(crate) fn identify(
    bus: &Bus,
    apps: &[AllowedApp],
    uid: u32,
    bus_name: &str,
) -> Result<Option<Identity>, CallError> {
    if !bus_name.starts_with(':') || bus.user_of(bus_name)? != uid {
        return Ok(None);
    }
    let pid = bus.process_of(bus_name)?;
    let Some(start_time) = proc::start_time(pid) else {
        return Ok(None);
    };
    let Some(app) = proc::matching_app(pid, apps) else {
        return Ok(None);
    };
    // The pid must not have been handed to another process while we looked.
    if proc::start_time(pid) != Some(start_time) || bus.process_of(bus_name)? != pid {
        return Ok(None);
    }
    Ok(Some(Identity {
        pid,
        start_time,
        app,
    }))
}
