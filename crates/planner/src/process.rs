//! Runs one child process with a cleared environment, an empty working directory,
//! bounded output and a deadline, and leaves nothing of its process group behind.

use deskhand_core::types::PlannerError;
use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder, File};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(10);
/// How long to wait for the pipes to close once the group is dead. Only a process
/// that left the group can still hold them open.
const DRAIN_GRACE: Duration = Duration::from_secs(2);

/// Variables copied to the child. Notably absent: every `ANTHROPIC_*` variable, so
/// the user's Claude Code login is used and nothing is billed to an API key.
const PASSED: &[&str] = &[
    "USER",
    "LOGNAME",
    "LANG",
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "NO_PROXY",
    "https_proxy",
    "http_proxy",
    "no_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_EXTRA_CA_CERTS",
];
/// Copied only when absolute: a relative one would point into the working directory.
const PASSED_DIRECTORIES: &[&str] = &[
    "HOME",
    "TMPDIR",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_RUNTIME_DIR",
    "CLAUDE_CONFIG_DIR",
];
/// Set for the child: a planning run must not update the CLI or report telemetry.
const FIXED: &[(&str, &str)] = &[
    ("DISABLE_AUTOUPDATER", "1"),
    ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
];

/// A fresh, private, empty directory with an unguessable name, removed on drop.
pub(crate) struct WorkDir(PathBuf);

impl WorkDir {
    pub(crate) fn new() -> Result<Self, PlannerError> {
        Self::create().map_err(|e| {
            PlannerError::Other(format!("cannot create a working directory: {}", e.kind()))
        })
    }

    fn create() -> io::Result<Self> {
        let mut random = [0u8; 16];
        File::open("/dev/urandom")?.read_exact(&mut random)?;
        let base = std::env::temp_dir();
        let base = if base.is_absolute() {
            base
        } else {
            PathBuf::from("/tmp")
        };
        let path = base.join(format!("deskhand-{:032x}", u128::from_le_bytes(random)));
        // Not recursive: fails if anything, a symlink included, already has the name.
        DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        // Does not follow symlinks.
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(crate) struct Invocation<'a> {
    pub program: &'a Path,
    pub args: &'a [String],
    pub input: Vec<u8>,
    pub dir: &'a Path,
    pub timeout: Duration,
    pub stop: &'a AtomicBool,
    pub max_stdout: usize,
    pub max_stderr: usize,
}

pub(crate) struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

fn other(message: impl Into<String>) -> PlannerError {
    PlannerError::Other(message.into())
}

fn stopped() -> PlannerError {
    other("stopped")
}

/// The child's whole environment, built from `vars`.
fn child_env(vars: impl IntoIterator<Item = (OsString, OsString)>) -> Vec<(OsString, OsString)> {
    let mut env: Vec<(OsString, OsString)> = vars
        .into_iter()
        .filter_map(|(name, value)| {
            let text = name.to_str()?;
            if text == "PATH" {
                return Some((name, absolute_entries(&value)?));
            }
            let keep = PASSED.contains(&text)
                || text.starts_with("LC_")
                || (PASSED_DIRECTORIES.contains(&text) && Path::new(&value).is_absolute());
            keep.then_some((name, value))
        })
        .collect();
    env.extend(FIXED.iter().map(|(n, v)| (n.into(), v.into())));
    env
}

fn absolute_entries(path: &OsStr) -> Option<OsString> {
    let entries: Vec<PathBuf> = std::env::split_paths(path)
        .filter(|p| p.is_absolute())
        .collect();
    if entries.is_empty() {
        return None;
    }
    std::env::join_paths(entries).ok()
}

/// The child and its process group. Dropping it kills the group and reaps the child.
struct Group {
    child: Child,
    status: Option<ExitStatus>,
}

impl Group {
    /// True once the child has exited. Does not reap it, so that its process group
    /// id cannot be reused before the group has been killed.
    fn has_exited(&self) -> Option<bool> {
        let stat = fs::read_to_string(format!("/proc/{}/stat", self.child.id())).ok()?;
        let state = stat.rsplit_once(')')?.1.trim_start().chars().next()?;
        Some(matches!(state, 'Z' | 'X'))
    }

    fn finish(&mut self) -> io::Result<ExitStatus> {
        if let Some(status) = self.status {
            return Ok(status);
        }
        kill_group(self.child.id());
        // In case the group kill could not run.
        let _ = self.child.kill();
        let status = self.child.wait()?;
        self.status = Some(status);
        Ok(status)
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

/// Sends `SIGKILL` to every process in the group, without unsafe code. Uses the
/// shell's built-in `kill` with a constant script: some `/usr/bin/kill` versions
/// misread a negative process group and signal every process of the user.
fn kill_group(group: u32) {
    if group <= 1 {
        return;
    }
    let _ = Command::new("/bin/sh")
        .args(["-c", "kill -s KILL -- \"-$1\"", "deskhand-kill"])
        .arg(group.to_string())
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// One output pipe being drained by its own thread.
struct Capture {
    bytes: Arc<Mutex<Vec<u8>>>,
    overflow: Arc<AtomicBool>,
    closed: Receiver<()>,
}

impl Capture {
    fn start(mut pipe: impl Read + Send + 'static, limit: usize) -> io::Result<Self> {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let overflow = Arc::new(AtomicBool::new(false));
        let (done, closed) = mpsc::channel();
        let (sink, full) = (Arc::clone(&bytes), Arc::clone(&overflow));
        thread::Builder::new().spawn(move || {
            let mut chunk = [0u8; 8192];
            loop {
                let read = match pipe.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => chunk.get(..n).unwrap_or_default(),
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
                let mut sink = sink.lock().unwrap_or_else(PoisonError::into_inner);
                if sink.len().saturating_add(read.len()) > limit {
                    full.store(true, Ordering::SeqCst);
                    break;
                }
                sink.extend_from_slice(read);
            }
            let _ = done.send(());
        })?;
        Ok(Self {
            bytes,
            overflow,
            closed,
        })
    }

    fn overflowed(&self) -> bool {
        self.overflow.load(Ordering::SeqCst)
    }

    fn wait(&self, until: Instant) {
        let _ = self
            .closed
            .recv_timeout(until.saturating_duration_since(Instant::now()));
    }

    fn take(&self) -> Vec<u8> {
        std::mem::take(&mut *self.bytes.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

pub(crate) fn run(spec: Invocation<'_>) -> Result<Output, PlannerError> {
    if spec.stop.load(Ordering::SeqCst) {
        return Err(stopped());
    }
    let started = Instant::now();
    let child = Command::new(spec.program)
        .args(spec.args)
        .env_clear()
        .envs(child_env(std::env::vars_os()))
        .current_dir(spec.dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|e| other(format!("cannot start claude: {}", e.kind())))?;
    // From here on every return kills the group and reaps the child.
    let mut group = Group {
        child,
        status: None,
    };

    let (Some(mut stdin), Some(stdout), Some(stderr)) = (
        group.child.stdin.take(),
        group.child.stdout.take(),
        group.child.stderr.take(),
    ) else {
        return Err(other("the pipes to claude are missing"));
    };
    let io_error = |e: io::Error| other(format!("cannot talk to claude: {}", e.kind()));
    let stdout = Capture::start(stdout, spec.max_stdout).map_err(io_error)?;
    let stderr = Capture::start(stderr, spec.max_stderr).map_err(io_error)?;
    let input = spec.input;
    thread::Builder::new()
        .spawn(move || {
            // A child that stops reading early shows up in its reply or status.
            let _ = stdin.write_all(&input);
        })
        .map_err(io_error)?;

    let too_much = || other("claude wrote more than the output limit");
    loop {
        if spec.stop.load(Ordering::SeqCst) {
            return Err(stopped());
        }
        if stdout.overflowed() || stderr.overflowed() {
            return Err(too_much());
        }
        match group.has_exited() {
            Some(true) => break,
            Some(false) => {}
            None => return Err(other("cannot watch the claude process")),
        }
        if started.elapsed() >= spec.timeout {
            return Err(PlannerError::Timeout);
        }
        thread::sleep(POLL);
    }
    // Also kills anything the child left running.
    let status = group.finish().map_err(io_error)?;
    let until = Instant::now() + DRAIN_GRACE;
    stdout.wait(until);
    stderr.wait(until);
    if stdout.overflowed() || stderr.overflowed() {
        return Err(too_much());
    }
    Ok(Output {
        status,
        stdout: stdout.take(),
        stderr: stderr.take(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn environment_is_an_allowlist() {
        let dropped = [
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_BASE_URL",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "CLAUDE_CODE_USE_BEDROCK",
            "AWS_SECRET_ACCESS_KEY",
            "GH_TOKEN",
            "LD_PRELOAD",
            "NODE_OPTIONS",
            "BUN_OPTIONS",
            "DBUS_SESSION_BUS_ADDRESS",
            "DISPLAY",
            "SHELL",
            "lc_all",
        ];
        let kept = [
            "USER",
            "LOGNAME",
            "LANG",
            "LC_ALL",
            "LC_CTYPE",
            "HOME",
            "TMPDIR",
            "XDG_CONFIG_HOME",
            "XDG_RUNTIME_DIR",
            "CLAUDE_CONFIG_DIR",
            "HTTPS_PROXY",
            "no_proxy",
            "SSL_CERT_FILE",
            "NODE_EXTRA_CA_CERTS",
        ];
        let vars = dropped
            .iter()
            .chain(&kept)
            .map(|n| (OsString::from(n), OsString::from("/v")));
        let env = child_env(vars);
        let mut names: Vec<&str> = env.iter().filter_map(|(n, _)| n.to_str()).collect();
        let mut expected: Vec<&str> = kept.to_vec();
        expected.extend(FIXED.iter().map(|(n, _)| *n));
        names.sort_unstable();
        expected.sort_unstable();
        assert_eq!(names, expected);
    }

    #[test]
    fn relative_paths_are_removed() {
        let vars = [
            ("PATH", "/usr/bin::.:bin:/bin"),
            ("HOME", "home"),
            ("CLAUDE_CONFIG_DIR", ".claude"),
        ]
        .map(|(n, v)| (OsString::from(n), OsString::from(v)));
        let env = child_env(vars);
        assert_eq!(env.len(), 1 + FIXED.len());
        assert_eq!(env[0], ("PATH".into(), "/usr/bin:/bin".into()));
        let only_relative = child_env([("PATH".into(), ".:bin".into())]);
        assert_eq!(only_relative.len(), FIXED.len());
    }

    #[test]
    fn working_directories_are_private_distinct_and_removed() {
        let (a, b) = (WorkDir::new().unwrap(), WorkDir::new().unwrap());
        assert_ne!(a.path(), b.path());
        let mode = fs::metadata(a.path()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        assert_eq!(fs::read_dir(a.path()).unwrap().count(), 0);
        let path = a.path().to_owned();
        drop(a);
        assert!(!path.exists());
    }
}
