//! The commands that do not run a task.

use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use deskhand_core::policy::{Policy, forbidden_reason};
use deskhand_desktop::AtspiDesktop;
use deskhand_planner::{ClaudeConfig, ClaudePlanner, Login, find_claude};

use crate::config::{self, Config, ConfigError};
use crate::doctor::{Check, Status};
use crate::render::{indented, one_line};
use crate::terminal::{Terminal, Tty};
use crate::{apps, audit, doctor, exit, log, paths, session, setup};

pub fn env(name: &str) -> Option<OsString> {
    std::env::var_os(name)
}

/// Prints an error to standard error and returns `code`.
pub fn fail(code: u8, why: &str) -> u8 {
    let text = indented("", &format!("deskhand: {why}"));
    let _ = std::io::stderr().write_all(text.as_bytes());
    code
}

pub fn config_dir() -> Result<PathBuf, u8> {
    paths::config_dir(&env).map_err(|e| fail(exit::USAGE, &e))
}

pub fn state_dir() -> Result<PathBuf, u8> {
    paths::state_dir(&env).map_err(|e| fail(exit::USAGE, &e))
}

pub fn setup(out: &mut dyn Write) -> u8 {
    let dir = match config_dir() {
        Ok(dir) => dir,
        Err(code) => return code,
    };
    let stop = Arc::new(AtomicBool::new(false));
    if let Err(e) = session::watch_signals(&stop) {
        return fail(exit::FAILED, &format!("cannot handle signals: {e}"));
    }
    let mut tty = Tty::open().ok();
    setup::run(
        tty.as_mut().map(|t| t as &mut dyn Terminal),
        &dir,
        std::path::Path::new(setup::KCALC).is_file(),
        &stop,
        &mut || deskhand_desktop::enable_accessibility().map_err(|e| e.to_string()),
        out,
    )
}

pub fn apps(out: &mut dyn Write) -> u8 {
    let dir = match config_dir() {
        Ok(dir) => dir,
        Err(code) => return code,
    };
    let configured = match config::load(&dir) {
        Ok(config) => config.apps,
        Err(ConfigError::Missing(_)) => Vec::new(),
        Err(e) => return fail(exit::USAGE, &e.to_string()),
    };
    // Listing needs no access to any application's content.
    let running = AtspiDesktop::connect(Vec::new()).and_then(|d| d.running_apps());
    let running: Vec<(PathBuf, u32)> = match running {
        Ok(running) => running.into_iter().map(|a| (a.exe, a.pid)).collect(),
        Err(e) => return fail(exit::FAILED, &e.to_string()),
    };
    let report = apps::report(
        &running,
        &configured,
        &forbidden_reason,
        &dir.join(config::FILE_NAME),
    );
    let _ = out.write_all(report.as_bytes());
    exit::DONE
}

pub fn doctor(out: &mut dyn Write) -> u8 {
    let (dir, state) = match (config_dir(), state_dir()) {
        (Ok(dir), Ok(state)) => (dir, state),
        (Err(code), _) | (_, Err(code)) => return code,
    };
    let mut checks = doctor::session(&env);

    let policy = |c: &Config| Policy::new(c.apps.clone()).map(drop);
    let (config_checks, config) = doctor::config(&dir, &policy);
    checks.extend(config_checks);

    checks.push(match Tty::open() {
        Ok(_) => Check::new(Status::Ok, "terminal", "approvals can be asked here"),
        Err(e) => Check::new(
            Status::Warn,
            "terminal",
            format!("none ({e}): tasks stop at the first action that needs approval"),
        ),
    });

    checks.push(
        match AtspiDesktop::connect(Vec::new()).and_then(|d| d.running_apps()) {
            Ok(running) if running.is_empty() => Check::new(
                Status::Warn,
                "accessibility",
                "connected, but no application is on the bus: run deskhand setup, \
                 then reopen the application",
            ),
            Ok(running) => Check::new(
                Status::Ok,
                "accessibility",
                format!("{} process(es) on the bus", running.len()),
            ),
            Err(e) => Check::new(Status::Fail, "accessibility", e.to_string()),
        },
    );

    checks.extend(claude_checks(config.as_ref()));

    checks.push(match audit::recent(&state, 1) {
        Ok(_) => Check::new(Status::Ok, "audit log", state.display().to_string()),
        Err(e) => Check::new(Status::Fail, "audit log", e),
    });
    doctor::report(&checks, out)
}

/// Asks claude for its version and how it is signed in: no model call.
fn claude_checks(config: Option<&Config>) -> Vec<Check> {
    let Some(program) = config.and_then(|c| c.program.clone()).or_else(find_claude) else {
        return vec![Check::new(
            Status::Fail,
            "claude CLI",
            "not found on PATH; install Claude Code, or set [claude] program",
        )];
    };
    let shown = one_line(&program.display().to_string());
    let claude = ClaudeConfig {
        program,
        model: config.and_then(|c| c.model.clone()),
        effort: config.map(|c| c.effort.clone()),
        timeout: config.map_or_else(
            || std::time::Duration::from_secs(config::DEFAULT_TIMEOUT_SECS),
            |c| c.timeout,
        ),
    };
    let planner = match ClaudePlanner::new(claude, Arc::new(AtomicBool::new(false))) {
        Ok(planner) => planner,
        Err(e) => {
            return vec![Check::new(
                Status::Fail,
                "claude CLI",
                format!("{shown}: {e}"),
            )];
        }
    };
    let version = match planner.check() {
        Ok(version) => Check::new(Status::Ok, "claude CLI", format!("{version} at {shown}")),
        Err(e) => Check::new(Status::Fail, "claude CLI", format!("{shown}: {e}")),
    };
    let sign_in = match planner.login() {
        Ok(Login::Subscription) => Check::new(Status::Ok, "sign-in", "Claude subscription"),
        Ok(Login::Other(method)) => {
            let allowed = if config.is_some_and(|c| c.allow_billed_login) {
                "\nYour config allows this without asking (allow_billed_login)."
            } else {
                ""
            };
            let warning = format!("{}{allowed}", session::billed_warning(&method));
            Check::new(Status::Warn, "sign-in", warning)
        }
        Ok(Login::SignedOut) => Check::new(
            Status::Fail,
            "sign-in",
            "not signed in: run `claude` and use /login",
        ),
        Err(e) => Check::new(Status::Fail, "sign-in", e.to_string()),
    };
    vec![version, sign_in]
}

pub fn log(count: usize, out: &mut dyn Write) -> u8 {
    let dir = match state_dir() {
        Ok(dir) => dir,
        Err(code) => return code,
    };
    match audit::recent(&dir, count) {
        Ok(lines) if lines.is_empty() => {
            let shown = one_line(&dir.join(audit::LOG_FILE).display().to_string());
            let _ = writeln!(out, "No audit entries yet ({shown}).");
            exit::DONE
        }
        Ok(lines) => {
            for line in lines {
                if writeln!(out, "{}", log::format_entry(&line)).is_err() {
                    break;
                }
            }
            exit::DONE
        }
        Err(e) => fail(exit::FAILED, &e),
    }
}
