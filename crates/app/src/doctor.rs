//! `deskhand doctor`: checks what a task needs, without calling the model.

use std::ffi::OsString;
use std::io::Write;
use std::path::Path;

use crate::config::{self, Config};
use crate::exit;
use crate::render::{indented, one_line};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub status: Status,
    pub name: &'static str,
    pub detail: String,
}

impl Check {
    pub fn new(status: Status, name: &'static str, detail: impl Into<String>) -> Check {
        Check {
            status,
            name,
            detail: detail.into(),
        }
    }
}

pub fn session(env: &dyn Fn(&str) -> Option<OsString>) -> Vec<Check> {
    let get = |name: &str| {
        env(name)
            .and_then(|v| v.into_string().ok())
            .unwrap_or_default()
    };
    let kind = get("XDG_SESSION_TYPE");
    let display = !get("DISPLAY").is_empty() || !get("WAYLAND_DISPLAY").is_empty();
    let session = match kind.as_str() {
        "wayland" | "x11" if display => Check::new(Status::Ok, "session", kind),
        _ if display => Check::new(Status::Warn, "session", "XDG_SESSION_TYPE is not set"),
        _ => Check::new(
            Status::Fail,
            "session",
            "no graphical session (neither DISPLAY nor WAYLAND_DISPLAY is set)",
        ),
    };
    let desktop = get("XDG_CURRENT_DESKTOP");
    let desktop = if desktop.split(':').any(|d| d == "KDE") {
        Check::new(Status::Ok, "desktop", desktop)
    } else {
        Check::new(
            Status::Warn,
            "desktop",
            format!("\"{desktop}\": Deskhand is written for KDE Plasma"),
        )
    };
    vec![session, desktop]
}

/// Loads the config and reports on it.
pub fn config(
    dir: &Path,
    validate: &dyn Fn(&Config) -> Result<(), String>,
) -> (Vec<Check>, Option<Config>) {
    let loaded = config::load(dir).and_then(|c| c.require_apps().map(|()| c));
    let loaded = match loaded {
        Ok(c) => validate(&c).map(|()| c),
        Err(e) => Err(e.to_string()),
    };
    match loaded {
        Ok(config) => {
            let names: Vec<&str> = config.apps.iter().map(|a| a.name.as_str()).collect();
            let mut checks = vec![Check::new(
                Status::Ok,
                "config",
                format!("{} allows: {}", config.path.display(), names.join(", ")),
            )];
            if let Some(warning) = config.auto_approval_warning() {
                checks.push(Check::new(Status::Warn, "approvals", warning));
            }
            (checks, Some(config))
        }
        Err(e) => (vec![Check::new(Status::Fail, "config", e)], None),
    }
}

/// Prints the checks and picks the exit code: a bad config is a usage error.
pub fn report(checks: &[Check], out: &mut dyn Write) -> u8 {
    let mut code = exit::DONE;
    for check in checks {
        let mark = match check.status {
            Status::Ok => "ok  ",
            Status::Warn => "warn",
            Status::Fail => "FAIL",
        };
        if check.status == Status::Fail {
            if check.name == "config" {
                code = exit::USAGE;
            } else if code == exit::DONE {
                code = exit::FAILED;
            }
        }
        // Details quote paths and errors, so they are sanitised and indented.
        let _ = writeln!(out, "{mark}  {}", one_line(check.name));
        let _ = out.write_all(indented("      ", &check.detail).as_bytes());
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsutil::testing::{TempDir, chmod};

    fn env(pairs: &'static [(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        move |name| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| OsString::from(v))
        }
    }

    fn statuses(checks: &[Check]) -> Vec<Status> {
        checks.iter().map(|c| c.status).collect()
    }

    #[test]
    fn session_checks() {
        let kde = session(&env(&[
            ("XDG_SESSION_TYPE", "wayland"),
            ("WAYLAND_DISPLAY", "wayland-0"),
            ("XDG_CURRENT_DESKTOP", "KDE"),
        ]));
        assert_eq!(statuses(&kde), [Status::Ok, Status::Ok]);
        let other = session(&env(&[("DISPLAY", ":0"), ("XDG_CURRENT_DESKTOP", "GNOME")]));
        assert_eq!(statuses(&other), [Status::Warn, Status::Warn]);
        let none = session(&env(&[]));
        assert_eq!(statuses(&none), [Status::Fail, Status::Warn]);
    }

    #[test]
    fn config_checks() {
        let tmp = TempDir::new();
        let ok = |_: &Config| Ok(());
        let (checks, loaded) = config(tmp.path(), &ok);
        assert_eq!(statuses(&checks), [Status::Fail]);
        assert!(loaded.is_none());

        let exe = std::env::current_exe().unwrap();
        let file = tmp.path().join("config.toml");
        std::fs::write(
            &file,
            format!("[[app]]\nname = \"a\"\nexe = {exe:?}\nauto_text = true\n"),
        )
        .unwrap();
        chmod(&file, 0o600);
        let (checks, loaded) = config(tmp.path(), &ok);
        assert_eq!(statuses(&checks), [Status::Ok, Status::Warn]);
        assert!(loaded.is_some());

        let (checks, _) = config(tmp.path(), &|_| Err("policy says no".to_owned()));
        assert_eq!(statuses(&checks), [Status::Fail]);
    }

    #[test]
    fn exit_codes() {
        let check = |status, name| Check::new(status, name, "d\u{1b}");
        let mut out = Vec::new();
        assert_eq!(report(&[check(Status::Warn, "x")], &mut out), exit::DONE);
        assert_eq!(report(&[check(Status::Fail, "x")], &mut out), exit::FAILED);
        assert_eq!(
            report(
                &[check(Status::Fail, "config"), check(Status::Fail, "x")],
                &mut out
            ),
            exit::USAGE
        );
        assert!(!out.contains(&0x1b));
    }
}
