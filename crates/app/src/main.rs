//! The `deskhand` command: arguments, configuration, the terminal and the audit
//! log around the agent loop in `deskhand_core`.

mod apps;
mod audit;
mod cli;
mod commands;
mod config;
mod doctor;
mod exit;
mod fsutil;
mod log;
mod paths;
mod render;
mod repl;
mod session;
mod setup;
mod terminal;
mod timestamp;
mod user;

#[cfg(test)]
mod pty_tests;

use std::io::Write;
use std::process::ExitCode;

use cli::Command;

fn main() -> ExitCode {
    // Writing is allowed to fail (a closed pipe, say) without a panic.
    let mut out = std::io::stdout();
    let code = match cli::parse(std::env::args_os().skip(1)) {
        Ok(command) => dispatch(command, &mut out),
        Err(why) => {
            let _ = writeln!(std::io::stderr(), "deskhand: {why}\nTry: deskhand --help");
            exit::USAGE
        }
    };
    ExitCode::from(code)
}

fn dispatch(command: Command, out: &mut dyn Write) -> u8 {
    match command {
        Command::Help => {
            let _ = write!(out, "{}", cli::HELP);
            exit::DONE
        }
        Command::Version => {
            let note = if ROOT_ALLOWED {
                " (test build: may run as root)"
            } else {
                ""
            };
            let _ = writeln!(out, "deskhand {}{note}", env!("CARGO_PKG_VERSION"));
            exit::DONE
        }
        _ if refused_as_root(
            rustix::process::getuid().as_raw(),
            fsutil::euid(),
            ROOT_ALLOWED,
        ) =>
        {
            let _ = writeln!(
                std::io::stderr(),
                "deskhand: refusing to run as root. It operates your own desktop \
                 session; run it as your normal user."
            );
            exit::USAGE
        }
        Command::Interactive => session::interactive(out),
        Command::Run { goal } => session::run(&goal, out),
        Command::Setup => commands::setup(out),
        Command::Apps => commands::apps(out),
        Command::Doctor => commands::doctor(out),
        Command::Log { count } => commands::log(count, out),
    }
}

/// Set only by the `allow-root-for-tests` build feature: nothing at run time can.
const ROOT_ALLOWED: bool = cfg!(feature = "allow-root-for-tests");

fn refused_as_root(uid: u32, euid: u32, allowed: bool) -> bool {
    !allowed && (uid == 0 || euid == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_is_refused_by_either_id() {
        assert!(refused_as_root(0, 1000, false));
        assert!(refused_as_root(1000, 0, false));
        assert!(!refused_as_root(1000, 1000, false));
        assert!(!refused_as_root(0, 0, true));
    }
}
