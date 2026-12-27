//! The built binary: exit codes and refusals. Nothing here gets far enough to
//! reach a desktop or a model.
//!
//! Deskhand refuses to run as root, so as root (without the
//! `allow-root-for-tests` feature) these tests check that refusal instead.

#[cfg(test)]
mod binary {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output, Stdio};

    /// A private home directory, removed on drop.
    struct Home(PathBuf);

    impl Home {
        fn new(name: &str) -> Home {
            let path =
                std::env::temp_dir().join(format!("deskhand-cli-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&path)
                .unwrap();
            Home(path)
        }

        fn config(&self, text: &str) {
            use std::io::Write;
            let dir = self.0.join(".config/deskhand");
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&dir)
                .unwrap();
            std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(dir.join("config.toml"))
                .unwrap()
                .write_all(text.as_bytes())
                .unwrap();
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Runs the binary with no controlling terminal (`setsid`), so that it can
    /// never sit waiting for whoever is running the tests.
    fn deskhand(home: &Path, args: &[&str]) -> Output {
        Command::new("setsid")
            .args(["--wait", env!("CARGO_BIN_EXE_deskhand")])
            .args(args)
            .env_clear()
            .env("HOME", home)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn text(bytes: &[u8]) -> String {
        String::from_utf8_lossy(bytes).into_owned()
    }

    /// True when this build will not run here; the refusal has then been checked.
    fn refused_as_root(home: &Path) -> bool {
        let root = rustix::process::geteuid().is_root() || rustix::process::getuid().is_root();
        if !root || cfg!(feature = "allow-root-for-tests") {
            return false;
        }
        for args in [&[][..], &["run", "x"], &["setup"], &["doctor"], &["log"]] {
            let out = deskhand(home, args);
            assert_eq!(out.status.code(), Some(2), "{args:?}");
            assert!(text(&out.stderr).contains("root"), "{args:?}");
        }
        assert_eq!(std::fs::read_dir(home).unwrap().count(), 0);
        true
    }

    #[test]
    fn help_and_version_always_work() {
        let home = Home::new("help");
        let help = deskhand(&home.0, &["--help"]);
        assert_eq!(help.status.code(), Some(0));
        assert!(text(&help.stdout).contains("deskhand run"));
        let version = deskhand(&home.0, &["--version"]);
        assert_eq!(version.status.code(), Some(0));
        assert!(text(&version.stdout).starts_with("deskhand "));
    }

    #[test]
    fn unknown_options_are_usage_errors() {
        let home = Home::new("usage");
        for args in [&["--yes"][..], &["run", "--force", "x"], &["sudo"]] {
            let out = deskhand(&home.0, args);
            assert_eq!(out.status.code(), Some(2), "{args:?}");
            assert!(text(&out.stderr).contains("--help"), "{args:?}");
        }
    }

    #[test]
    fn a_task_needs_a_valid_config() {
        let home = Home::new("config");
        if refused_as_root(&home.0) {
            return;
        }
        let run = |needle: &str| {
            let out = deskhand(&home.0, &["run", "add 2 and 2"]);
            let errors = text(&out.stderr);
            assert_eq!(out.status.code(), Some(2), "{errors}");
            assert!(errors.contains(needle), "{needle:?} not in: {errors}");
        };
        run("deskhand setup");
        home.config("");
        run("[[app]]");
        home.config("[[app]]\nname = \"sh\"\nexe = \"/bin/bash\"\n");
        run("application \"sh\"");
        home.config("telemetry = true\n");
        run("unknown field");
        // Nothing was recorded, because no task started.
        assert!(!home.0.join(".local").exists());
    }

    #[test]
    fn the_prompt_needs_a_terminal() {
        let home = Home::new("prompt");
        if refused_as_root(&home.0) {
            return;
        }
        let out = deskhand(&home.0, &[]);
        assert_eq!(out.status.code(), Some(2));
        assert!(text(&out.stderr).contains("needs a terminal"));
    }

    /// Writes an executable through another process: were our own process to
    /// hold it open for writing, a parallel test could make starting it fail.
    fn script(path: &Path, body: &str) {
        let made = Command::new("sh")
            .args([
                "-c",
                "printf '%s\\n' '#!/bin/sh' \"$1\" > \"$2\" && chmod 700 \"$2\"",
                "sh",
                body,
            ])
            .arg(path)
            .status()
            .unwrap();
        assert!(made.success());
    }

    #[test]
    fn the_sign_in_is_checked_before_anything_is_touched() {
        let home = Home::new("login");
        if refused_as_root(&home.0) {
            return;
        }
        let claude = home.0.join("claude");
        let app = std::env::current_exe().unwrap();
        home.config(&format!(
            "[claude]\nprogram = {claude:?}\n[[app]]\nname = \"a\"\nexe = {app:?}\n"
        ));
        for (status, needle) in [
            (r#"{"loggedIn":false}"#, "/login"),
            ("not json", "signed in"),
            (
                r#"{"loggedIn":true,"authMethod":"api_key","apiProvider":"firstParty"}"#,
                "allow_billed_login",
            ),
        ] {
            script(&claude, &format!("echo '{status}'"));
            let out = deskhand(&home.0, &["run", "anything"]);
            let errors = text(&out.stderr);
            assert_eq!(out.status.code(), Some(2), "{status}: {errors}");
            assert!(errors.contains(needle), "{status}: {errors}");
        }
        assert!(!home.0.join(".local").exists());
    }

    #[test]
    fn setup_changes_nothing_without_a_terminal() {
        let home = Home::new("setup");
        if refused_as_root(&home.0) {
            return;
        }
        let out = deskhand(&home.0, &["setup"]);
        assert_eq!(out.status.code(), Some(2));
        assert!(!home.0.join(".config").exists());
    }

    #[test]
    fn an_empty_log_is_not_an_error() {
        let home = Home::new("log");
        if refused_as_root(&home.0) {
            return;
        }
        let out = deskhand(&home.0, &["log", "5"]);
        assert_eq!(out.status.code(), Some(0));
        assert!(text(&out.stdout).contains("No audit entries"));
    }
}
