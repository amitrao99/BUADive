//! Plans with the user's own signed-in Claude Code CLI: one process per plan, with
//! every tool disabled. Deskhand never reads or handles credentials.
//!
//! The reply is untrusted. This crate only checks that it has the agreed shape; the
//! policy in `deskhand-core` decides what may actually happen.

mod process;
mod prompt;
mod reply;
mod schema;

#[cfg(test)]
mod live;

use deskhand_core::types::{Plan, PlanRequest, Planner, PlannerError};
use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
const MAX_MODEL_LEN: usize = 80;
const MAX_STDOUT: usize = 4 * 1024 * 1024;
const MAX_STDERR: usize = 64 * 1024;
const MAX_QUERY_OUTPUT: usize = 16 * 1024;
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);

/// How to run the CLI.
#[derive(Debug, Clone)]
pub struct ClaudeConfig {
    /// Absolute path of the `claude` executable.
    pub program: PathBuf,
    /// `--model`; the CLI's own default when `None`.
    pub model: Option<String>,
    /// `--effort`; the CLI's own default when `None`.
    pub effort: Option<String>,
    /// Longest one plan may take.
    pub timeout: Duration,
}

/// How the CLI is signed in, as far as it matters for who pays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Login {
    /// A Claude subscription.
    Subscription,
    /// Signed in some other way, which may be billed per use. Holds the CLI's own
    /// short name for it, or nothing if that is not a plain identifier.
    Other(String),
    SignedOut,
}

/// A [`Planner`] backed by the Claude Code CLI.
#[derive(Debug)]
pub struct ClaudePlanner {
    config: ClaudeConfig,
    stop: Arc<AtomicBool>,
}

impl ClaudePlanner {
    /// Validates the configuration. Setting `stop` kills a running CLI process.
    pub fn new(config: ClaudeConfig, stop: Arc<AtomicBool>) -> Result<Self, PlannerError> {
        if !config.program.is_absolute() || !is_executable_file(&config.program) {
            return Err(PlannerError::Other(
                "the claude program must be an absolute path to an executable file".into(),
            ));
        }
        if config.model.as_deref().is_some_and(|m| !valid_model(m)) {
            return Err(PlannerError::Other("the model name is not valid".into()));
        }
        if config
            .effort
            .as_deref()
            .is_some_and(|e| !EFFORTS.contains(&e))
        {
            return Err(PlannerError::Other(format!(
                "the effort must be one of {}",
                EFFORTS.join(", ")
            )));
        }
        Ok(Self { config, stop })
    }

    /// Runs `claude --version` and returns its first line. Makes no model call.
    pub fn check(&self) -> Result<String, PlannerError> {
        reply::version(&self.query(&["--version"])?)
    }

    /// Runs `claude auth status`. Makes no model call. The account's address and
    /// organisation, which the CLI also reports, are discarded.
    pub fn login(&self) -> Result<Login, PlannerError> {
        reply::login(&self.query(&["auth", "status", "--json"])?)
    }

    fn query(&self, args: &[&str]) -> Result<process::Output, PlannerError> {
        let args: Vec<String> = args.iter().map(|&a| a.to_owned()).collect();
        let dir = process::WorkDir::new()?;
        process::run(process::Invocation {
            program: &self.config.program,
            args: &args,
            input: Vec::new(),
            dir: dir.path(),
            timeout: self.config.timeout.min(CHECK_TIMEOUT),
            stop: &self.stop,
            max_stdout: MAX_QUERY_OUTPUT,
            max_stderr: MAX_STDERR,
        })
    }

    /// Arguments of a planning run. Nothing private: other processes can see them.
    fn args(&self) -> Vec<String> {
        let mut args = vec!["-p".to_owned()];
        let chosen = [
            ("--model", &self.config.model),
            ("--effort", &self.config.effort),
        ];
        for (flag, value) in chosen {
            if let Some(value) = value {
                args.extend([flag.to_owned(), value.clone()]);
            }
        }
        args.extend(
            [
                "--tools",
                "",
                "--safe-mode",
                "--restricted",
                "--strict-mcp-config",
                "--disable-slash-commands",
                "--no-chrome",
                "--no-session-persistence",
                "--system-prompt",
                prompt::SYSTEM_PROMPT,
                "--output-format",
                "json",
                "--json-schema",
            ]
            .map(str::to_owned),
        );
        args.push(schema::plan_schema().to_string());
        args
    }

    /// Runs the CLI once in `dir`, with `message` on its standard input.
    fn run_in(&self, dir: &Path, message: String) -> Result<Plan, PlannerError> {
        let output = process::run(process::Invocation {
            program: &self.config.program,
            args: &self.args(),
            input: message.into_bytes(),
            dir,
            timeout: self.config.timeout,
            stop: &self.stop,
            max_stdout: MAX_STDOUT,
            max_stderr: MAX_STDERR,
        })?;
        reply::plan(&output)
    }
}

impl Planner for ClaudePlanner {
    fn plan(&mut self, request: &PlanRequest) -> Result<Plan, PlannerError> {
        let message = prompt::user_message(request)?;
        let dir = process::WorkDir::new()?;
        self.run_in(dir.path(), message)
    }
}

/// Finds `claude` in the absolute entries of `PATH`.
pub fn find_claude() -> Option<PathBuf> {
    find_in(&std::env::var_os("PATH")?)
}

fn find_in(path: &OsStr) -> Option<PathBuf> {
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("claude"))
        .find(|candidate| is_executable_file(candidate))
}

fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// `[A-Za-z0-9._\[\]-]{1,80}`, not starting with `-` so it cannot pose as a flag.
fn valid_model(model: &str) -> bool {
    (1..=MAX_MODEL_LEN).contains(&model.len())
        && !model.starts_with('-')
        && model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._[]-".contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> ClaudeConfig {
        ClaudeConfig {
            program: PathBuf::from("/bin/sh"),
            model: Some("sonnet".into()),
            effort: Some("low".into()),
            timeout: Duration::from_secs(1),
        }
    }

    fn accepted(config: ClaudeConfig) -> bool {
        ClaudePlanner::new(config, Arc::default()).is_ok()
    }

    #[test]
    fn configuration_is_validated() {
        assert!(accepted(config()));
        for program in ["sh", "./claude", "", "/", "/etc/hostname", "/no/such/file"] {
            let program = PathBuf::from(program);
            assert!(!accepted(ClaudeConfig {
                program,
                ..config()
            }));
        }
        let long = "a".repeat(81);
        for model in [
            "",
            "-p",
            "--tools",
            "a b",
            "a;b",
            "a\nb",
            "é",
            long.as_str(),
        ] {
            let model = Some(model.to_owned());
            assert!(!accepted(ClaudeConfig { model, ..config() }));
        }
        for model in ["opus", "claude-sonnet-5-6[1m]", "a.b_c"] {
            let model = Some(model.to_owned());
            assert!(accepted(ClaudeConfig { model, ..config() }));
        }
        for effort in EFFORTS {
            let effort = Some(effort.to_owned());
            assert!(accepted(ClaudeConfig { effort, ..config() }));
        }
        for effort in ["", "Low", "ultra", "low "] {
            let effort = Some(effort.to_owned());
            assert!(!accepted(ClaudeConfig { effort, ..config() }));
        }
    }

    #[test]
    fn arguments_disable_tools_and_omit_unset_choices() {
        let planner = ClaudePlanner::new(config(), Arc::default()).unwrap();
        let args = planner.args();
        assert_eq!(
            args[..7],
            ["-p", "--model", "sonnet", "--effort", "low", "--tools", ""]
        );
        for flag in [
            "--safe-mode",
            "--restricted",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--no-chrome",
            "--no-session-persistence",
        ] {
            assert!(args.iter().any(|a| a == flag), "{flag}");
        }
        let bare = ClaudeConfig {
            model: None,
            effort: None,
            ..config()
        };
        let args = ClaudePlanner::new(bare, Arc::default()).unwrap().args();
        assert!(!args.iter().any(|a| a == "--model" || a == "--effort"));
    }

    #[test]
    fn find_skips_relative_and_non_executable_entries() {
        let dir = process::WorkDir::new().unwrap();
        let plain = dir.path().join("plain");
        let good = dir.path().join("good");
        for (folder, mode) in [(&plain, 0o600), (&good, 0o700)] {
            std::fs::create_dir(folder).unwrap();
            let file = folder.join("claude");
            std::fs::write(&file, "").unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        let path = std::env::join_paths([Path::new(""), Path::new("good"), &plain, &good]).unwrap();
        assert_eq!(find_in(&path), Some(good.join("claude")));
        let relative = std::env::join_paths(["", ".", "bin"]).unwrap();
        assert_eq!(find_in(&relative), None);
    }
}
