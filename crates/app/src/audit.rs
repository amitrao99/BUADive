//! The audit log: one JSON line per event, written before anything runs.
//!
//! The file holds goals and descriptions of actions, so it is private to its
//! owner. A lock in the same directory lets only one task run at a time.

use std::fs::{DirBuilder, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use deskhand_core::{Audit, AuditEvent};
use rustix::fs::{FlockOperation, OFlags};
use serde::Serialize;

use crate::{fsutil, timestamp};

pub const LOG_FILE: &str = "audit.jsonl";
pub const OLD_LOG_FILE: &str = "audit.jsonl.1";
const LOCK_FILE: &str = "lock";
/// The log is rotated before a task once it is larger than this.
const ROTATE_BYTES: u64 = 10 * 1024 * 1024;
/// How much of the end of a log `deskhand log` will read.
const TAIL_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Serialize)]
struct Line<'a> {
    ts: String,
    task: &'a str,
    #[serde(flatten)]
    event: &'a AuditEvent,
}

/// The log of one task. Holds the single-task lock until dropped.
pub struct AuditLog {
    file: File,
    path: PathBuf,
    task: String,
    /// After a failed write the file may end in half a line; write no more.
    failed: bool,
    _lock: Lock,
}

impl AuditLog {
    /// Takes the lock, rotates an oversized log and opens it for appending.
    pub fn start(state_dir: &Path) -> Result<AuditLog, String> {
        AuditLog::start_rotating_over(state_dir, ROTATE_BYTES)
    }

    fn start_rotating_over(state_dir: &Path, limit: u64) -> Result<AuditLog, String> {
        let dir = private_dir(state_dir)?;
        let lock = lock(&dir, state_dir)?;
        let path = state_dir.join(LOG_FILE);
        let mut file = open_for_append(&dir, &path)?;
        let size = file
            .metadata()
            .map_err(|e| format!("cannot inspect {}: {e}", path.display()))?
            .len();
        if size > limit {
            rustix::fs::renameat(&dir, LOG_FILE, &dir, OLD_LOG_FILE)
                .map_err(|e| format!("cannot rotate {}: {e}", path.display()))?;
            file = open_for_append(&dir, &path)?;
        }
        Ok(AuditLog {
            file,
            path,
            task: task_id(),
            failed: false,
            _lock: lock,
        })
    }

    fn write(&mut self, event: &AuditEvent) -> std::io::Result<()> {
        let line = Line {
            ts: timestamp::rfc3339(SystemTime::now()),
            task: &self.task,
            event,
        };
        let mut bytes = serde_json::to_vec(&line)?;
        bytes.push(b'\n');
        // One write per line, so an interrupted run leaves whole lines behind.
        self.file.write_all(&bytes)?;
        self.file.flush()?;
        if matches!(event, AuditEvent::Executing { .. }) {
            self.file.sync_data()?;
        }
        Ok(())
    }
}

impl Audit for AuditLog {
    fn record(&mut self, event: &AuditEvent) -> Result<(), String> {
        if self.failed {
            return Err("the audit log failed earlier".to_owned());
        }
        self.write(event).map_err(|e| {
            self.failed = true;
            format!("cannot write the audit log {}: {e}", self.path.display())
        })
    }
}

/// Unique enough to tell tasks apart: start time, process and a counter.
fn task_id() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    format!(
        "{millis:x}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// Creates the directory if needed and opens it, requiring mode 0700 or less.
fn private_dir(path: &Path) -> Result<File, String> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    let dir = fsutil::open_dir(path, false)
        .map_err(|e| format!("cannot open the directory {}: {e}", path.display()))?;
    fsutil::check_owner_and_mode(&dir, 0o077, path)?;
    Ok(dir)
}

/// Opens one of our files in the state directory, never through a symlink.
fn open_private(dir: &File, path: &Path, name: &str, flags: OFlags) -> Result<File, String> {
    let file = fsutil::open_at(dir, name, flags | OFlags::NOFOLLOW)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    fsutil::check_regular(&file, 0o077, path)?;
    Ok(file)
}

fn open_for_append(dir: &File, path: &Path) -> Result<File, String> {
    let flags = OFlags::WRONLY | OFlags::APPEND | OFlags::CREATE;
    open_private(dir, path, LOG_FILE, flags)
}

/// An advisory `flock`, released on drop or when the process dies.
struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        // Closing would not be enough while a process being spawned on another
        // thread still shares the descriptor.
        let _ = rustix::fs::flock(&self.0, FlockOperation::Unlock);
    }
}

fn lock(dir: &File, state_dir: &Path) -> Result<Lock, String> {
    let path = state_dir.join(LOCK_FILE);
    let file = open_private(dir, &path, LOCK_FILE, OFlags::RDWR | OFlags::CREATE)?;
    match rustix::fs::flock(&file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(Lock(file)),
        Err(rustix::io::Errno::WOULDBLOCK) => {
            Err("another Deskhand task is already running".to_owned())
        }
        Err(e) => Err(format!("cannot lock {}: {e}", path.display())),
    }
}

/// The last `count` lines of the log, oldest first, including the rotated file
/// when the current one is too short. Creates nothing.
pub fn recent(state_dir: &Path, count: usize) -> Result<Vec<String>, String> {
    let dir = match fsutil::open_dir(state_dir, false) {
        Ok(dir) => dir,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot open {}: {e}", state_dir.display())),
    };
    fsutil::check_owner_and_mode(&dir, 0o077, state_dir)?;

    let mut lines = tail(&dir, state_dir, LOG_FILE, count)?;
    let missing = count.saturating_sub(lines.len());
    if missing > 0 {
        let mut older = tail(&dir, state_dir, OLD_LOG_FILE, missing)?;
        older.append(&mut lines);
        lines = older;
    }
    Ok(lines)
}

fn tail(dir: &File, state_dir: &Path, name: &str, count: usize) -> Result<Vec<String>, String> {
    let path = state_dir.join(name);
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW;
    let mut file = match fsutil::open_at(dir, name, flags) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot open {}: {e}", path.display())),
    };
    fsutil::check_regular(&file, 0o077, &path)?;

    let read = |e: std::io::Error| format!("cannot read {}: {e}", path.display());
    let size = file.metadata().map_err(read)?.len();
    let start = size.saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).map_err(read)?;
    let mut bytes = Vec::new();
    file.take(TAIL_BYTES)
        .read_to_end(&mut bytes)
        .map_err(read)?;
    let text = String::from_utf8_lossy(&bytes);
    let mut lines: Vec<&str> = text.lines().collect();
    if start > 0 && !lines.is_empty() {
        lines.remove(0); // Probably the second half of a line.
    }
    let skip = lines.len().saturating_sub(count);
    Ok(lines.into_iter().skip(skip).map(str::to_owned).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsutil::testing::{TempDir, chmod};
    use std::os::unix::fs::PermissionsExt;

    fn event(n: u32) -> AuditEvent {
        AuditEvent::Executing {
            action: format!("press {n}"),
        }
    }

    fn mode(path: &Path) -> u32 {
        std::fs::symlink_metadata(path)
            .unwrap()
            .permissions()
            .mode()
            & 0o7777
    }

    fn start_error(state: &Path) -> String {
        match AuditLog::start(state) {
            Ok(_) => panic!("should have been refused"),
            Err(e) => e,
        }
    }

    #[test]
    fn writes_private_json_lines() {
        let tmp = TempDir::new();
        let state = tmp.path().join("state/deskhand");
        let mut log = AuditLog::start(&state).unwrap();
        log.record(&AuditEvent::TaskStarted {
            goal: "add\ntwo".to_owned(),
        })
        .unwrap();
        log.record(&event(1)).unwrap();
        assert_eq!(mode(&state), 0o700);
        assert_eq!(mode(&state.join(LOG_FILE)), 0o600);

        let lines = recent(&state, 10).unwrap();
        assert_eq!(lines.len(), 2);
        let first: serde_json::Value = serde_json::from_str(lines.first().unwrap()).unwrap();
        assert_eq!(first["event"], "task_started");
        assert_eq!(first["goal"], "add\ntwo");
        let second: serde_json::Value = serde_json::from_str(lines.get(1).unwrap()).unwrap();
        assert_eq!(second["event"], "executing");
        assert_eq!(second["action"], "press 1");
        assert_eq!(second["task"], first["task"]);
        let ts = second["ts"].as_str().unwrap();
        assert_eq!(ts.len(), "2026-12-27T17:24:00.000Z".len());
        assert!(ts.ends_with('Z'), "{ts}");
    }

    #[test]
    fn appends_across_tasks_with_different_ids() {
        let tmp = TempDir::new();
        let state = tmp.path().join("d");
        AuditLog::start(&state).unwrap().record(&event(1)).unwrap();
        AuditLog::start(&state).unwrap().record(&event(2)).unwrap();
        let lines = recent(&state, 10).unwrap();
        assert_eq!(lines.len(), 2);
        let ids: Vec<serde_json::Value> = lines
            .iter()
            .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()["task"].clone())
            .collect();
        assert_ne!(ids.first(), ids.get(1));
    }

    #[test]
    fn only_one_task_at_a_time() {
        let tmp = TempDir::new();
        let state = tmp.path().join("d");
        let held = AuditLog::start(&state).unwrap();
        assert!(start_error(&state).contains("already running"));
        drop(held);
        AuditLog::start(&state).unwrap();
    }

    #[test]
    fn rotates_at_start_only() {
        let tmp = TempDir::new();
        let state = tmp.path().join("d");
        let mut log = AuditLog::start_rotating_over(&state, 100).unwrap();
        for n in 0..10 {
            log.record(&event(n)).unwrap();
        }
        // Far over the limit, but a running task keeps its file.
        assert!(!state.join(OLD_LOG_FILE).exists());
        drop(log);

        let mut log = AuditLog::start_rotating_over(&state, 100).unwrap();
        log.record(&event(10)).unwrap();
        assert!(state.join(OLD_LOG_FILE).exists());
        assert_eq!(mode(&state.join(LOG_FILE)), 0o600);
        // Reading spans both files, oldest first.
        let lines = recent(&state, 3).unwrap();
        assert_eq!(lines.len(), 3);
        for (line, n) in lines.iter().zip([8, 9, 10]) {
            assert!(line.contains(&format!("press {n}\"")), "{line}");
        }
        drop(log);

        // A second rotation replaces the old file.
        AuditLog::start_rotating_over(&state, 10).unwrap();
        assert_eq!(recent(&state, 100).unwrap().len(), 1);
    }

    #[test]
    fn small_log_is_not_rotated() {
        let tmp = TempDir::new();
        let state = tmp.path().join("d");
        AuditLog::start(&state).unwrap().record(&event(1)).unwrap();
        AuditLog::start(&state).unwrap();
        assert!(!state.join(OLD_LOG_FILE).exists());
    }

    #[test]
    fn refuses_a_symlinked_log_or_lock() {
        for name in [LOG_FILE, LOCK_FILE] {
            let tmp = TempDir::new();
            let state = tmp.path().join("d");
            private_dir(&state).unwrap();
            let target = tmp.path().join("target");
            std::fs::write(&target, "keep").unwrap();
            chmod(&target, 0o600);
            std::os::unix::fs::symlink(&target, state.join(name)).unwrap();
            start_error(&state);
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
        }
    }

    #[test]
    fn refuses_a_symlinked_or_open_directory() {
        let tmp = TempDir::new();
        let real = tmp.path().join("real");
        private_dir(&real).unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        start_error(&link);

        chmod(&real, 0o750);
        assert!(start_error(&real).contains("unsafe permissions"));
        assert!(recent(&real, 1).is_err());
    }

    #[test]
    fn refuses_a_log_others_can_read() {
        let tmp = TempDir::new();
        let state = tmp.path().join("d");
        private_dir(&state).unwrap();
        std::fs::write(state.join(LOG_FILE), "").unwrap();
        chmod(&state.join(LOG_FILE), 0o644);
        assert!(start_error(&state).contains("unsafe permissions"));
    }

    #[test]
    fn refuses_a_log_that_is_not_a_file() {
        let tmp = TempDir::new();
        let state = tmp.path().join("d");
        private_dir(&state).unwrap();
        let made = std::process::Command::new("mkfifo")
            .args(["-m", "600"])
            .arg(state.join(LOG_FILE))
            .status()
            .unwrap();
        assert!(made.success());
        start_error(&state);
    }

    #[test]
    fn a_failed_write_is_reported_and_final() {
        let tmp = TempDir::new();
        let state = tmp.path().join("d");
        let mut log = AuditLog::start(&state).unwrap();
        // Writing to /dev/full fails with "no space left on device".
        log.file = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .unwrap();
        assert!(log.record(&event(1)).unwrap_err().contains("cannot write"));
        assert!(log.record(&event(2)).unwrap_err().contains("earlier"));
    }

    #[test]
    fn reading_nothing_creates_nothing() {
        let tmp = TempDir::new();
        let state = tmp.path().join("d");
        assert!(recent(&state, 5).unwrap().is_empty());
        assert!(!state.exists());
    }
}
