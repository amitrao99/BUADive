//! The configuration file: who may be operated, and how the model is run.
//!
//! This file decides what Deskhand is allowed to touch, so it is refused unless
//! only its owner could have written it.

use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use deskhand_core::AllowedApp;
use rustix::fs::OFlags;
use serde::Deserialize;

use crate::fsutil;

pub const FILE_NAME: &str = "config.toml";
const MAX_FILE_BYTES: u64 = 64 * 1024;
pub const DEFAULT_EFFORT: &str = "low";
const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
pub const DEFAULT_TIMEOUT_SECS: u64 = 90;
const TIMEOUT_SECS: std::ops::RangeInclusive<u64> = 10..=600;
const MAX_STEPS: std::ops::RangeInclusive<u32> = 1..=100;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ConfigError {
    #[error("there is no config file at {}; create one with: deskhand setup", .0.display())]
    Missing(PathBuf),
    #[error("{0}")]
    Invalid(String),
}

/// A validated configuration. The application list may still be empty; commands
/// that operate applications call [`Config::require_apps`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub path: PathBuf,
    /// The claude CLI, when the config names one.
    pub program: Option<PathBuf>,
    pub model: Option<String>,
    pub effort: String,
    pub timeout: Duration,
    pub max_steps: Option<u32>,
    /// Run without asking even if the sign-in may be billed per use.
    pub allow_billed_login: bool,
    pub apps: Vec<AllowedApp>,
}

impl Config {
    /// There are no default applications: without a list, nothing can be done.
    pub fn require_apps(&self) -> Result<(), ConfigError> {
        if self.apps.is_empty() {
            return Err(ConfigError::Invalid(format!(
                "no applications are allowed yet. Add one to {}, for example:\n\n\
                 [[app]]\nname = \"kcalc\"\nexe = \"/usr/bin/kcalc\"\n\n\
                 `deskhand apps` lists running applications with a snippet for each.",
                self.path.display()
            )));
        }
        Ok(())
    }

    /// Describes what will run without asking, if anything.
    pub fn auto_approval_warning(&self) -> Option<String> {
        let mut lines = Vec::new();
        for app in &self.apps {
            if !app.auto_press.is_empty() {
                let labels: Vec<String> = app
                    .auto_press
                    .iter()
                    .map(|label| format!("\"{label}\""))
                    .collect();
                lines.push(format!(
                    "  {}: pressing {} (auto_press)",
                    app.name,
                    labels.join(", ")
                ));
            }
            if app.auto_text {
                lines.push(format!(
                    "  {}: replacing the text of any editable field (auto_text)",
                    app.name
                ));
            }
        }
        if lines.is_empty() {
            return None;
        }
        Some(format!(
            "Warning: your config lets these run WITHOUT asking you:\n{}",
            lines.join("\n")
        ))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    #[serde(default)]
    claude: RawClaude,
    #[serde(default)]
    limits: RawLimits,
    #[serde(default, rename = "app")]
    apps: Vec<RawApp>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawClaude {
    program: Option<PathBuf>,
    model: Option<String>,
    effort: Option<String>,
    timeout_secs: Option<u64>,
    #[serde(default)]
    allow_billed_login: bool,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLimits {
    max_steps: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawApp {
    name: String,
    exe: PathBuf,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    auto_press: Vec<String>,
    #[serde(default)]
    auto_text: bool,
}

/// Loads `config.toml` from the Deskhand config directory.
pub fn load(dir: &Path) -> Result<Config, ConfigError> {
    let path = dir.join(FILE_NAME);
    let text = read_private(dir, &path)?;
    parse(&text, path)
}

/// Reads the file only if it and its directory are ours and not writable by
/// others. The checks are made on the open handles, so nothing can be swapped
/// between checking and reading.
fn read_private(dir: &Path, path: &Path) -> Result<String, ConfigError> {
    let cannot = |what: &Path, e: std::io::Error| {
        if e.kind() == std::io::ErrorKind::NotFound {
            ConfigError::Missing(path.to_owned())
        } else {
            ConfigError::Invalid(format!("cannot open {}: {e}", what.display()))
        }
    };
    let dir_handle = fsutil::open_dir(dir, true).map_err(|e| cannot(dir, e))?;
    fsutil::check_owner_and_mode(&dir_handle, 0o022, dir).map_err(ConfigError::Invalid)?;
    let file =
        fsutil::open_at(&dir_handle, FILE_NAME, OFlags::RDONLY).map_err(|e| cannot(path, e))?;
    fsutil::check_regular(&file, 0o022, path).map_err(ConfigError::Invalid)?;

    let mut text = String::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|e| ConfigError::Invalid(format!("cannot read {}: {e}", path.display())))?;
    if text.len() as u64 > MAX_FILE_BYTES {
        return Err(ConfigError::Invalid(format!(
            "{} is larger than {MAX_FILE_BYTES} bytes",
            path.display()
        )));
    }
    Ok(text)
}

fn parse(text: &str, path: PathBuf) -> Result<Config, ConfigError> {
    let invalid = |message: String| ConfigError::Invalid(format!("{}: {message}", path.display()));
    let raw: RawConfig = toml::from_str(text).map_err(|e| invalid(e.to_string()))?;

    let timeout_secs = raw.claude.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS);
    if !TIMEOUT_SECS.contains(&timeout_secs) {
        return Err(invalid(format!(
            "claude.timeout_secs must be from {} to {}",
            TIMEOUT_SECS.start(),
            TIMEOUT_SECS.end()
        )));
    }
    let effort = raw
        .claude
        .effort
        .unwrap_or_else(|| DEFAULT_EFFORT.to_owned());
    if !EFFORTS.contains(&effort.as_str()) {
        return Err(invalid(format!(
            "claude.effort must be one of {}",
            EFFORTS.join(", ")
        )));
    }
    if let Some(model) = &raw.claude.model {
        // The same shape the planner accepts, reported here as a config error.
        let plain = (1..=80).contains(&model.len())
            && !model.starts_with('-')
            && model
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._[]-".contains(&b));
        if !plain {
            return Err(invalid("claude.model is not a model name".to_owned()));
        }
    }
    if let Some(program) = &raw.claude.program {
        check_executable(program).map_err(|e| invalid(format!("claude.program: {e}")))?;
    }
    if let Some(steps) = raw.limits.max_steps
        && !MAX_STEPS.contains(&steps)
    {
        return Err(invalid(format!(
            "limits.max_steps must be from {} to {}",
            MAX_STEPS.start(),
            MAX_STEPS.end()
        )));
    }

    let mut apps: Vec<AllowedApp> = Vec::with_capacity(raw.apps.len());
    for app in raw.apps {
        let app = allowed_app(app).map_err(&invalid)?;
        if let Some(other) = apps.iter().find(|a| a.exe == app.exe) {
            return Err(invalid(format!(
                "apps {:?} and {:?} are the same program; keep one",
                other.name, app.name
            )));
        }
        apps.push(app);
    }

    Ok(Config {
        path,
        program: raw.claude.program,
        model: raw.claude.model,
        effort,
        timeout: Duration::from_secs(timeout_secs),
        max_steps: raw.limits.max_steps,
        allow_billed_login: raw.claude.allow_billed_login,
        apps,
    })
}

fn allowed_app(app: RawApp) -> Result<AllowedApp, String> {
    let fail = |why: String| format!("app {:?}: {why}", app.name);
    check_executable(&app.exe).map_err(|e| fail(format!("exe: {e}")))?;
    let exe = app
        .exe
        .canonicalize()
        .map_err(|e| fail(format!("exe: cannot resolve {}: {e}", app.exe.display())))?;
    let program = exe
        .to_str()
        .ok_or_else(|| fail("exe: the path is not valid UTF-8".to_owned()))?
        .to_owned();
    if is_script(&exe) {
        // The kernel reports the interpreter as the running program, so this
        // entry would never be recognised.
        return Err(fail(format!(
            "exe: {} is a script; give the program it starts (see: deskhand apps)",
            exe.display()
        )));
    }
    if app.args.iter().any(|a| a.contains('\0')) {
        return Err(fail("args must not contain NUL characters".to_owned()));
    }
    if app.auto_press.iter().any(|label| label.trim().is_empty()) {
        return Err(fail("auto_press labels must not be empty".to_owned()));
    }
    let mut launch = vec![program];
    launch.extend(app.args);
    Ok(AllowedApp {
        name: app.name,
        exe,
        launch,
        auto_press: app.auto_press,
        auto_text: app.auto_text,
    })
}

fn is_script(path: &Path) -> bool {
    let mut start = [0_u8; 2];
    std::fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut start))
        .is_ok_and(|()| &start == b"#!")
}

/// An absolute path to a regular file with an execute bit.
fn check_executable(path: &Path) -> Result<(), String> {
    if !path.is_absolute() {
        return Err(format!("{} is not an absolute path", path.display()));
    }
    let meta =
        std::fs::metadata(path).map_err(|e| format!("cannot use {}: {e}", path.display()))?;
    if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
        return Err(format!("{} is not an executable file", path.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsutil::testing::{TempDir, chmod};

    /// A config directory holding `text`, plus an executable to refer to.
    fn fixture(text: &str) -> (TempDir, PathBuf) {
        let dir = TempDir::new();
        let exe = dir.path().join("app-bin");
        std::fs::write(&exe, "x").unwrap();
        chmod(&exe, 0o700);
        let file = dir.path().join(FILE_NAME);
        std::fs::write(&file, text.replace("EXE", exe.to_str().unwrap())).unwrap();
        chmod(&file, 0o600);
        (dir, exe)
    }

    fn error(text: &str) -> String {
        let (dir, _) = fixture(text);
        load(dir.path()).unwrap_err().to_string()
    }

    const ONE_APP: &str = "[[app]]\nname = \"calc\"\nexe = \"EXE\"\n";

    #[test]
    fn minimal_config_and_defaults() {
        let (dir, exe) = fixture(ONE_APP);
        let config = load(dir.path()).unwrap();
        assert_eq!(config.effort, "low");
        assert_eq!(config.timeout, Duration::from_secs(90));
        assert_eq!(config.model, None);
        assert_eq!(config.program, None);
        assert_eq!(config.max_steps, None);
        assert!(!config.allow_billed_login);
        config.require_apps().unwrap();
        assert_eq!(config.auto_approval_warning(), None);
        let exe = exe.canonicalize().unwrap();
        let app = config.apps.first().unwrap();
        assert_eq!(app.name, "calc");
        assert_eq!(app.exe, exe);
        assert_eq!(app.launch, vec![exe.to_str().unwrap().to_owned()]);
        assert!(app.auto_press.is_empty());
        assert!(!app.auto_text);
    }

    #[test]
    fn full_config() {
        let (dir, _) = fixture(
            "[claude]\nprogram = \"EXE\"\nmodel = \"sonnet\"\neffort = \"high\"\n\
             timeout_secs = 30\nallow_billed_login = true\n[limits]\nmax_steps = 100\n\
             [[app]]\nname = \"calc\"\nexe = \"EXE\"\nargs = [\"--new window\", \"a;b\"]\n\
             auto_press = [\"1\", \"2\"]\nauto_text = true\n",
        );
        let config = load(dir.path()).unwrap();
        assert_eq!(config.model.as_deref(), Some("sonnet"));
        assert_eq!(config.effort, "high");
        assert_eq!(config.timeout, Duration::from_secs(30));
        assert_eq!(config.max_steps, Some(100));
        assert!(config.allow_billed_login);
        let app = config.apps.first().unwrap();
        // Arguments are passed as they are: there is no shell to interpret them.
        assert_eq!(app.launch.get(1..).unwrap(), ["--new window", "a;b"]);
        let warning = config.auto_approval_warning().unwrap();
        assert!(warning.contains("pressing \"1\", \"2\""), "{warning}");
        assert!(warning.contains("auto_text"), "{warning}");
    }

    #[test]
    fn symlinked_exe_is_canonicalised() {
        let (dir, exe) = fixture("");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&exe, &link).unwrap();
        std::fs::write(
            dir.path().join(FILE_NAME),
            format!(
                "[[app]]\nname = \"a\"\nexe = {:?}\n",
                link.to_str().unwrap()
            ),
        )
        .unwrap();
        let config = load(dir.path()).unwrap();
        assert_eq!(
            config.apps.first().unwrap().exe,
            exe.canonicalize().unwrap()
        );
    }

    #[test]
    fn scripts_and_repeated_programs_are_refused() {
        let message = error(&format!("{ONE_APP}{}", ONE_APP.replace("calc", "again")));
        assert!(message.contains("same program"), "{message}");

        let (dir, exe) = fixture(ONE_APP);
        std::fs::write(&exe, "#!/bin/sh\nexec kcalc\n").unwrap();
        let message = load(dir.path()).unwrap_err().to_string();
        assert!(message.contains("is a script"), "{message}");
    }

    #[test]
    fn empty_app_list_explains_how_to_add_one() {
        let (dir, _) = fixture("# nothing\n");
        let config = load(dir.path()).unwrap();
        let message = config.require_apps().unwrap_err().to_string();
        assert!(message.contains("[[app]]"), "{message}");
        assert!(message.contains("deskhand apps"), "{message}");
    }

    #[test]
    fn missing_file_or_directory() {
        let dir = TempDir::new();
        assert!(matches!(load(dir.path()), Err(ConfigError::Missing(_))));
        assert!(matches!(
            load(&dir.path().join("nowhere")),
            Err(ConfigError::Missing(_))
        ));
    }

    #[test]
    fn unknown_fields_are_refused() {
        for text in [
            "surprise = 1\n",
            "[claude]\napi_key = \"x\"\n",
            "[limits]\nmax_stepz = 1\n",
            "[[app]]\nname = \"a\"\nexe = \"EXE\"\nauto_click = true\n",
            "[[apps]]\nname = \"a\"\nexe = \"EXE\"\n",
        ] {
            assert!(error(text).contains("unknown field"), "{text}");
        }
    }

    #[test]
    fn values_out_of_range_are_refused() {
        for (text, needle) in [
            ("[claude]\ntimeout_secs = 0\n", "timeout_secs"),
            ("[claude]\ntimeout_secs = 601\n", "timeout_secs"),
            ("[claude]\neffort = \"extreme\"\n", "effort"),
            ("[claude]\nmodel = \"\"\n", "model"),
            ("[claude]\nmodel = \"--dangerous\"\n", "model"),
            ("[claude]\nmodel = \"a b\"\n", "model"),
            ("[claude]\nprogram = \"claude\"\n", "absolute"),
            ("[claude]\nprogram = \"/nonexistent/claude\"\n", "program"),
            ("[limits]\nmax_steps = 0\n", "max_steps"),
            ("[limits]\nmax_steps = 101\n", "max_steps"),
        ] {
            assert!(error(text).contains(needle), "{text}: {}", error(text));
        }
    }

    #[test]
    fn bad_applications_are_refused() {
        for (text, needle) in [
            ("[[app]]\nname = \"a\"\nexe = \"calc\"\n", "absolute"),
            (
                "[[app]]\nname = \"a\"\nexe = \"/nonexistent\"\n",
                "cannot use",
            ),
            (
                "[[app]]\nname = \"a\"\nexe = \"/usr\"\n",
                "not an executable",
            ),
            (
                "[[app]]\nname = \"a\"\nexe = \"/etc/hostname\"\n",
                "not an executable",
            ),
            (
                "[[app]]\nname = \"a\"\nexe = \"EXE\"\nauto_press = [\" \"]\n",
                "auto_press",
            ),
            (
                "[[app]]\nname = \"a\"\nexe = \"EXE\"\nargs = [\"a\\u0000\"]\n",
                "NUL",
            ),
        ] {
            let message = error(text);
            assert!(message.contains(needle), "{text}: {message}");
        }
    }

    #[test]
    fn writable_by_others_is_refused() {
        for mode in [0o620, 0o602, 0o666] {
            let (dir, _) = fixture(ONE_APP);
            chmod(&dir.path().join(FILE_NAME), mode);
            let message = load(dir.path()).unwrap_err().to_string();
            assert!(message.contains("unsafe permissions"), "{message}");
        }
        for mode in [0o720, 0o702, 0o1777] {
            let (dir, _) = fixture(ONE_APP);
            chmod(dir.path(), mode);
            let message = load(dir.path()).unwrap_err().to_string();
            assert!(message.contains("unsafe permissions"), "{message}");
            chmod(dir.path(), 0o700);
        }
        // Readable by others is fine: it holds no secrets.
        let (dir, _) = fixture(ONE_APP);
        chmod(&dir.path().join(FILE_NAME), 0o644);
        chmod(dir.path(), 0o755);
        load(dir.path()).unwrap();
    }

    #[test]
    fn owned_by_someone_else_is_refused() {
        // Giving a file away needs root; elsewhere use a file root already owns.
        let (dir, _) = fixture(ONE_APP);
        if fsutil::euid() == 0 {
            std::os::unix::fs::chown(dir.path().join(FILE_NAME), Some(65_534), None).unwrap();
        } else {
            std::fs::remove_file(dir.path().join(FILE_NAME)).unwrap();
            std::os::unix::fs::symlink("/etc/hostname", dir.path().join(FILE_NAME)).unwrap();
        }
        let message = load(dir.path()).unwrap_err().to_string();
        assert!(message.contains("owned by another user"), "{message}");
    }

    #[test]
    fn a_named_pipe_is_refused_without_hanging() {
        let dir = TempDir::new();
        let made = std::process::Command::new("mkfifo")
            .arg(dir.path().join(FILE_NAME))
            .status()
            .unwrap();
        assert!(made.success());
        let message = load(dir.path()).unwrap_err().to_string();
        assert!(message.contains("not a regular file"), "{message}");
    }

    #[test]
    fn oversized_file_is_refused() {
        let text = format!("# {}\n", "x".repeat(MAX_FILE_BYTES as usize));
        assert!(error(&text).contains("larger than"));
    }
}
