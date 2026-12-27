//! What the kernel says about a process: `/proc` reads and executable matching.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use deskhand_core::AllowedApp;

/// Field 22 of `/proc/<pid>/stat`: when the process started. The command name in
/// field 2 may contain spaces and parentheses, so parsing starts after the last `)`.
pub(crate) fn parse_start_time(stat: &str) -> Option<u64> {
    let (_, rest) = stat.rsplit_once(')')?;
    // `rest` begins at field 3.
    rest.split_ascii_whitespace().nth(19)?.parse().ok()
}

pub(crate) fn start_time(pid: u32) -> Option<u64> {
    parse_start_time(&fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

/// The effective user id of this process.
pub(crate) fn own_uid() -> Option<u32> {
    parse_effective_uid(&fs::read_to_string("/proc/self/status").ok()?)
}

fn parse_effective_uid(status: &str) -> Option<u32> {
    let line = status.lines().find_map(|l| l.strip_prefix("Uid:"))?;
    line.split_ascii_whitespace().nth(1)?.parse().ok()
}

/// The kernel appends this to the link of an executable that has been removed or
/// replaced; such a process no longer corresponds to any file we can name.
fn is_deleted(exe: &Path) -> bool {
    exe.as_os_str().as_encoded_bytes().ends_with(b" (deleted)")
}

/// Path of the program a process is running, unless it cannot be trusted.
pub(crate) fn executable(pid: u32) -> Option<PathBuf> {
    let exe = fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    (exe.is_absolute() && !is_deleted(&exe)).then_some(exe)
}

/// Index of the allowed application the process is running, if any.
///
/// Both the path and the file itself (device and inode) must agree: a process in
/// its own mount namespace can make an unrelated file appear under an allowed path.
pub(crate) fn matching_app(pid: u32, apps: &[AllowedApp]) -> Option<usize> {
    let exe = executable(pid)?;
    let running = fs::metadata(format!("/proc/{pid}/exe")).ok()?;
    apps.iter().position(|app| {
        fs::canonicalize(&app.exe).is_ok_and(|allowed| {
            allowed == exe
                && fs::metadata(&allowed)
                    .is_ok_and(|m| m.dev() == running.dev() && m.ino() == running.ino())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_time_survives_hostile_command_names() {
        let tail = "S 1 2 3 0 -1 4 5 6 7 8 9 10 11 12 20 0 1 0 987654 100 200";
        let stat = format!("42 (a) b) (c) {tail}");
        assert_eq!(parse_start_time(&stat), Some(987_654));
        assert_eq!(parse_start_time("42 (x) S 1"), None);
        assert_eq!(parse_start_time("garbage"), None);
    }

    #[test]
    fn effective_uid_is_the_second_field() {
        assert_eq!(parse_effective_uid("Name:\tx\nUid:\t1\t2\t3\t4\n"), Some(2));
        assert_eq!(parse_effective_uid("Name:\tx\n"), None);
    }

    #[test]
    fn deleted_executables_are_rejected() {
        assert!(is_deleted(Path::new("/usr/bin/kcalc (deleted)")));
        assert!(!is_deleted(Path::new("/usr/bin/kcalc")));
    }

    #[test]
    fn own_process_matches_only_its_own_executable() {
        let pid = std::process::id();
        let exe = executable(pid).unwrap();
        let app = |path: &Path| AllowedApp {
            name: "x".into(),
            exe: path.to_owned(),
            launch: Vec::new(),
            auto_press: Vec::new(),
            auto_text: false,
        };
        assert_eq!(
            matching_app(pid, &[app(Path::new("/bin/true")), app(&exe)]),
            Some(1)
        );
        assert_eq!(matching_app(pid, &[app(Path::new("/bin/true"))]), None);
        assert_eq!(matching_app(pid, &[app(Path::new("/no/such/file"))]), None);
        assert!(start_time(pid).is_some());
        assert!(own_uid().is_some());
    }
}
