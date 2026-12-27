//! Process exit codes.

pub const DONE: u8 = 0;
/// The task failed or reached its step limit, or a command could not finish.
pub const FAILED: u8 = 1;
/// The command line or the config file is wrong.
pub const USAGE: u8 = 2;
/// The user stopped it.
pub const STOPPED: u8 = 130;
