//! `deskhand setup`: turn accessibility on and leave a config to edit.

use std::fs::{DirBuilder, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use deskhand_core::agent::Limits;

use crate::render::one_line;
use crate::terminal::Terminal;
use crate::{config, exit, user};

pub const KCALC: &str = "/usr/bin/kcalc";

/// A config with everything optional commented out. The calculator is listed
/// only where it is installed: a path that does not exist would be an error.
pub fn starter_config(kcalc_installed: bool) -> String {
    let mut text = format!(
        "\
# Deskhand configuration.
#
# Deskhand sees and operates only the applications listed here. The labels and
# text of their controls are sent to Anthropic, so do not add an application
# that shows things you would not send. To see what is running, with a snippet
# to copy for each: deskhand apps

[claude]
# program = \"/usr/local/bin/claude\"   # absolute path; searched for if unset
# model = \"sonnet\"                    # the claude CLI's default if unset
# effort = \"low\"                      # low, medium, high, xhigh or max
# timeout_secs = 90                   # 10 to 600
# allow_billed_login = false          # true: run a pay-per-use sign-in unasked

[limits]
# max_steps = {}                      # 1 to 100

",
        Limits::default().max_steps
    );
    let example = [
        "[[app]]".to_owned(),
        "name = \"kcalc\"".to_owned(),
        format!("exe = \"{KCALC}\""),
    ];
    if !kcalc_installed {
        text.push_str("# No application is allowed yet. Edit and uncomment an entry.\n");
    }
    for line in example {
        if !kcalc_installed {
            text.push_str("# ");
        }
        text.push_str(&line);
        text.push('\n');
    }
    text.push_str(
        "\
# args = []                           # fixed arguments used to start it
# auto_press = [\"1\", \"2\"]             # exact labels pressed WITHOUT asking
# auto_text = false                   # true: text is entered WITHOUT asking
",
    );
    text
}

/// Writes the starter config unless anything is already at that path. Returns
/// whether it was written.
pub fn write_starter(dir: &Path, kcalc_installed: bool) -> Result<(PathBuf, bool), String> {
    let path = dir.join(config::FILE_NAME);
    let fail = |e: std::io::Error| format!("cannot write {}: {e}", path.display());
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(fail)?;
    // create_new is O_CREAT|O_EXCL: it never overwrites or follows a symlink.
    let opened = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path);
    match opened {
        Ok(mut file) => {
            file.write_all(starter_config(kcalc_installed).as_bytes())
                .map_err(fail)?;
            Ok((path, true))
        }
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok((path, false)),
        Err(e) => Err(fail(e)),
    }
}

/// Explains, asks, and only then changes anything.
pub fn run(
    terminal: Option<&mut dyn Terminal>,
    dir: &Path,
    kcalc_installed: bool,
    stop: &AtomicBool,
    enable: &mut dyn FnMut() -> Result<(), String>,
    out: &mut dyn Write,
) -> u8 {
    let path = dir.join(config::FILE_NAME);
    let Some(terminal) = terminal else {
        let _ = writeln!(
            out,
            "setup asks before changing anything and needs a terminal."
        );
        return exit::USAGE;
    };
    let explanation = format!(
        "Deskhand setup will:\n\
         1. Turn accessibility on for your desktop session, so that applications\n   \
            publish their controls. While it is on, any program running as you can\n   \
            read and operate applications this way.\n\
         2. Write a starter config to {},\n   \
            unless something is already there.\n",
        one_line(&path.display().to_string())
    );
    if terminal.write(&explanation).is_err() {
        return exit::FAILED;
    }
    match user::confirm(terminal, "Continue?", stop) {
        Some(true) => {}
        Some(false) => {
            let _ = writeln!(out, "Nothing was changed.");
            return exit::STOPPED;
        }
        None => {
            let _ = writeln!(out, "Stopped. Nothing was changed.");
            return exit::STOPPED;
        }
    }

    let mut code = exit::DONE;
    match enable() {
        Ok(()) => {
            let _ = writeln!(out, "Accessibility is on.");
        }
        Err(e) => {
            let _ = writeln!(out, "Could not turn accessibility on: {}", one_line(&e));
            code = exit::FAILED;
        }
    }
    match write_starter(dir, kcalc_installed) {
        Ok((path, true)) => {
            let _ = writeln!(out, "Wrote {}", one_line(&path.display().to_string()));
        }
        Ok((path, false)) => {
            let _ = writeln!(
                out,
                "Left your existing {} unchanged.",
                one_line(&path.display().to_string())
            );
        }
        Err(e) => {
            let _ = writeln!(out, "{}", one_line(&e));
            code = exit::FAILED;
        }
    }
    let _ = writeln!(
        out,
        "Restart applications that were already open, then run: deskhand doctor"
    );
    code
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsutil::testing::TempDir;
    use crate::terminal::testing::FakeTerminal;
    use std::os::unix::fs::PermissionsExt;

    struct Outcome {
        code: u8,
        enabled: u32,
        out: String,
    }

    fn setup(terminal: Option<FakeTerminal>, dir: &Path, enable: Result<(), String>) -> Outcome {
        let mut terminal = terminal;
        let mut enabled = 0;
        let mut out = Vec::new();
        let code = run(
            terminal.as_mut().map(|t| t as &mut dyn Terminal),
            dir,
            false,
            &AtomicBool::new(false),
            &mut || {
                enabled += 1;
                enable.clone()
            },
            &mut out,
        );
        Outcome {
            code,
            enabled,
            out: String::from_utf8(out).unwrap(),
        }
    }

    #[test]
    fn nothing_changes_without_a_yes() {
        let tmp = TempDir::new();
        let dir = tmp.path().join("deskhand");
        for (terminal, code) in [
            (Some(FakeTerminal::typing(&[""])), exit::STOPPED),
            (Some(FakeTerminal::typing(&["n"])), exit::STOPPED),
            (Some(FakeTerminal::default()), exit::STOPPED),
            (None, exit::USAGE),
        ] {
            let outcome = setup(terminal, &dir, Ok(()));
            assert_eq!(outcome.code, code);
            assert_eq!(outcome.enabled, 0);
            assert!(!dir.exists());
        }
    }

    #[test]
    fn yes_enables_and_writes_a_private_config() {
        let tmp = TempDir::new();
        let dir = tmp.path().join("x/deskhand");
        let outcome = setup(Some(FakeTerminal::typing(&["y"])), &dir, Ok(()));
        assert_eq!((outcome.code, outcome.enabled), (exit::DONE, 1));
        let path = dir.join("config.toml");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        // Without the calculator it loads, but allows nothing.
        let config = config::load(&dir).unwrap();
        assert!(config.apps.is_empty());
    }

    #[test]
    fn an_existing_config_is_never_overwritten() {
        let tmp = TempDir::new();
        std::fs::write(tmp.path().join("config.toml"), "mine").unwrap();
        let outcome = setup(Some(FakeTerminal::typing(&["y"])), tmp.path(), Ok(()));
        assert_eq!(outcome.code, exit::DONE);
        assert!(outcome.out.contains("unchanged"), "{}", outcome.out);
        let kept = std::fs::read_to_string(tmp.path().join("config.toml")).unwrap();
        assert_eq!(kept, "mine");
    }

    #[test]
    fn a_dangling_symlink_is_not_written_through() {
        let tmp = TempDir::new();
        let target = tmp.path().join("elsewhere");
        std::os::unix::fs::symlink(&target, tmp.path().join("config.toml")).unwrap();
        let (_, written) = write_starter(tmp.path(), true).unwrap();
        assert!(!written);
        assert!(!target.exists());
    }

    #[test]
    fn failure_to_enable_is_reported() {
        let tmp = TempDir::new();
        let outcome = setup(
            Some(FakeTerminal::typing(&["yes"])),
            tmp.path(),
            Err("no bus".to_owned()),
        );
        assert_eq!(outcome.code, exit::FAILED);
        assert!(outcome.out.contains("no bus"), "{}", outcome.out);
    }

    #[test]
    fn starter_config_is_valid_toml_either_way() {
        for installed in [true, false] {
            let value: toml::Table = toml::from_str(&starter_config(installed)).unwrap();
            assert_eq!(value.contains_key("app"), installed);
        }
    }

    #[test]
    fn every_commented_setting_is_accepted_when_uncommented() {
        let tmp = TempDir::new();
        let exe = std::env::current_exe().unwrap();
        // Uncomment the settings, pointing the paths at a file that exists.
        let text: String = starter_config(false)
            .lines()
            .map(|line| {
                let body = line.strip_prefix("# ").unwrap_or("");
                let setting = body.starts_with('[') || body.contains(" = ");
                if setting { body } else { line }
            })
            .map(|line| {
                let line = line
                    .replace("/usr/local/bin/claude", exe.to_str().unwrap())
                    .replace(KCALC, exe.to_str().unwrap());
                line + "\n"
            })
            .collect();
        std::fs::write(tmp.path().join("config.toml"), text).unwrap();
        crate::fsutil::testing::chmod(&tmp.path().join("config.toml"), 0o600);
        let config = config::load(tmp.path()).unwrap();
        assert_eq!(config.apps.len(), 1);
        assert_eq!(
            config.max_steps,
            u32::try_from(Limits::default().max_steps).ok()
        );
        assert_eq!(config.model.as_deref(), Some("sonnet"));
        assert!(config.program.is_some());
    }
}
