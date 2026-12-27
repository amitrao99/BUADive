//! Starting programs: directly, never through a shell, and only ones that no one
//! but their owner could have rewritten.

use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;

use deskhand_core::{AllowedApp, DesktopError};

/// The system's "open with the default application" program.
pub(crate) const OPENER: &str = "/usr/bin/xdg-open";

fn refuse(why: &str) -> DesktopError {
    DesktopError::Unsupported(why.to_owned())
}

/// The canonical path of a regular executable not writable by group or others.
fn runnable(path: &Path) -> Result<PathBuf, DesktopError> {
    let missing = |e: std::io::Error| {
        DesktopError::Unavailable(format!("cannot use {}: {}", path.display(), e.kind()))
    };
    let canonical = fs::canonicalize(path).map_err(missing)?;
    let metadata = fs::metadata(&canonical).map_err(missing)?;
    let mode = metadata.permissions().mode();
    if !metadata.is_file() || mode & 0o111 == 0 {
        return Err(refuse("the program is not a regular executable file"));
    }
    if mode & 0o022 != 0 {
        return Err(refuse("the program file is writable by other users"));
    }
    Ok(canonical)
}

/// Starts a program detached from Deskhand's terminal and collects it when it ends.
fn spawn(program: &Path, args: &[String]) -> Result<(), DesktopError> {
    let home = env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_dir())
        .unwrap_or_else(|| PathBuf::from("/"));
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .current_dir(home)
        .spawn()
        .map_err(|e| {
            DesktopError::Other(format!("cannot start {}: {}", program.display(), e.kind()))
        })?;
    // The program is already running; without a thread it is merely not reaped.
    let _ = thread::Builder::new()
        .name("deskhand-reap".into())
        .spawn(move || child.wait());
    Ok(())
}

pub(crate) fn launch(apps: &[AllowedApp], app: &AllowedApp) -> Result<(), DesktopError> {
    if !apps.contains(app) {
        return Err(refuse("it is not one of the allowed applications"));
    }
    let Some((first, args)) = app.launch.split_first() else {
        return Err(refuse("the application has no launch command"));
    };
    if Path::new(first) != app.exe {
        return Err(refuse(
            "the launch command does not start the allowed executable",
        ));
    }
    spawn(&runnable(&app.exe)?, args)
}

pub(crate) fn open_url(opener: &Path, url: &str) -> Result<(), DesktopError> {
    // The policy has already validated the address; this is a second barrier.
    if url.starts_with('-')
        || !url.starts_with("https://")
        || url.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(refuse("only plain https addresses are opened"));
    }
    spawn(&runnable(opener)?, &[url.to_owned()])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn scratch(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("deskhand-spawn-{}-{name}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::canonicalize(dir).unwrap()
    }

    fn script(dir: &Path, name: &str, body: &str, mode: u32) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    fn app(exe: &Path, args: &[&str]) -> AllowedApp {
        let mut launch = vec![exe.to_string_lossy().into_owned()];
        launch.extend(args.iter().map(|a| (*a).to_owned()));
        AllowedApp {
            name: "t".into(),
            exe: exe.to_owned(),
            launch,
            auto_press: Vec::new(),
            auto_text: false,
        }
    }

    fn wait_for_lines(path: &Path, lines: usize) -> String {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            let text = fs::read_to_string(path).unwrap_or_default();
            if text.lines().count() >= lines {
                return text;
            }
            assert!(Instant::now() < end, "the program wrote nothing");
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Children of this process that have ended and not been collected.
    fn zombies_with_pid(pid: &str) -> bool {
        fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| s.contains(") Z "))
    }

    // One test so that no other thread is writing an executable while one is being
    // started, which the kernel would refuse.
    #[test]
    fn programs_start_detached_without_a_shell_and_are_reaped() {
        let dir = scratch("run");
        let log = dir.join("log");
        let body = format!(
            "{{ echo \"$$\"; pwd; printf '%s\\n' \"$@\"; }} > '{}'",
            log.display()
        );
        let good = script(&dir, "good", &body, 0o755);
        let shared = script(&dir, "shared", "true", 0o775);
        let world = script(&dir, "world", "true", 0o757);
        let plain = script(&dir, "plain", "true", 0o644);

        let allowed = app(&good, &["a b", "$(false)"]);
        launch(std::slice::from_ref(&allowed), &allowed).unwrap();
        let written = wait_for_lines(&log, 4);
        let lines: Vec<_> = written.lines().collect();
        let home = env::var("HOME").unwrap();
        assert_eq!(
            fs::canonicalize(lines[1]).unwrap(),
            fs::canonicalize(home).unwrap()
        );
        assert_eq!(&lines[2..], ["a b", "$(false)"]);
        let end = Instant::now() + Duration::from_secs(5);
        while zombies_with_pid(lines[0]) {
            assert!(Instant::now() < end, "the child was left as a zombie");
            thread::sleep(Duration::from_millis(20));
        }

        // Not in the list, or changed from the listed entry.
        assert!(launch(&[], &allowed).is_err());
        let changed = app(&good, &["--other"]);
        assert!(launch(std::slice::from_ref(&allowed), &changed).is_err());
        // Starts something other than the verified executable.
        let mut other = allowed.clone();
        other.launch = vec!["/bin/sh".into()];
        assert!(launch(std::slice::from_ref(&other), &other).is_err());
        for bad in [&shared, &world, &plain, &dir, &dir.join("absent")] {
            let entry = app(bad, &[]);
            assert!(
                launch(std::slice::from_ref(&entry), &entry).is_err(),
                "{} was started",
                bad.display()
            );
        }

        for url in [
            "http://example.com",
            "-https://example.com",
            "file:///etc/passwd",
            "https://a b",
            "https://a\nb",
        ] {
            assert!(open_url(&good, url).is_err(), "{url:?} was opened");
        }
        fs::remove_file(&log).unwrap();
        let url = "https://example.com/?q=$(id)&x=-1";
        open_url(&good, url).unwrap();
        let written = wait_for_lines(&log, 3);
        assert_eq!(written.lines().nth(2), Some(url));

        fs::remove_dir_all(&dir).unwrap();
    }
}
