//! How the planner treats its child process, using small fake `claude` scripts.

#[cfg(test)]
mod tests {
    use deskhand_core::types::{
        Element, Handle, Plan, PlanRequest, Planner, PlannerError, Role, Snapshot, Verb,
    };
    use deskhand_planner::{ClaudeConfig, ClaudePlanner};
    use std::collections::BTreeMap;
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

    const PLAN: &str = r#"{"note":"ok","actions":[{"type":"wait","ms":10}]}"#;
    const HELPER_SCRIPT: &str = "DESKHAND_TEST_SCRIPT";

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let name = format!(
                "deskhand-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::SeqCst)
            );
            let path = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }

        /// Writes an executable script through another process, so that this one
        /// never holds it open for writing while a parallel test forks.
        fn script(&self, body: &str) -> PathBuf {
            let path = self.path("claude");
            let mut writer = Command::new("/bin/sh")
                .args(["-c", "cat > \"$1\" && chmod 700 \"$1\"", "write"])
                .arg(&path)
                .stdin(Stdio::piped())
                .spawn()
                .unwrap();
            let text = format!("#!/bin/sh\n{body}\n");
            writer
                .stdin
                .take()
                .unwrap()
                .write_all(text.as_bytes())
                .unwrap();
            assert!(writer.wait().unwrap().success());
            path
        }

        fn read(&self, name: &str) -> String {
            std::fs::read_to_string(self.path(name)).unwrap()
        }

        fn pid(&self, name: &str) -> u32 {
            self.read(name).trim().parse().unwrap()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Shell lines that print a successful result holding `structured`.
    fn reply(structured: &str) -> String {
        format!(
            "cat <<'END'\n{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\
             \"permission_denials\":[],\"usage\":{{\"output_tokens\":1,\"server_tool_use\":\
             {{\"web_search_requests\":0}}}},\"structured_output\":{structured}}}\nEND"
        )
    }

    fn planner(program: PathBuf, seconds: u64, stop: &Arc<AtomicBool>) -> ClaudePlanner {
        let config = ClaudeConfig {
            program,
            model: Some("sonnet".into()),
            effort: Some("low".into()),
            timeout: Duration::from_secs(seconds),
        };
        ClaudePlanner::new(config, Arc::clone(stop)).unwrap()
    }

    fn request(label: &str, count: usize) -> PlanRequest {
        let element = |n: usize| Element {
            id: format!("e{n}"),
            app: "calc".into(),
            role: Role::Button,
            label: label.into(),
            value: None,
            verbs: vec![Verb::Press],
            editable: false,
            enabled: true,
            focused: false,
            checked: None,
            depth: 0,
            window: "Calculator".into(),
            handle: Handle {
                bus_name: ":1.9".into(),
                path: "/p".into(),
            },
        };
        PlanRequest {
            goal: "GOAL-MARKER".into(),
            apps: vec!["calc".into()],
            snapshot: Snapshot {
                elements: (0..count).map(element).collect(),
                truncated: false,
            },
            history: Vec::new(),
        }
    }

    fn run(scratch: &Scratch, body: &str, seconds: u64) -> Result<Plan, PlannerError> {
        let script = scratch.script(body);
        planner(script, seconds, &Arc::default()).plan(&request("LABEL-MARKER", 1))
    }

    /// Whether the process stops running soon. A zombie waiting for init is dead.
    fn dies(pid: u32) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"));
            let running = stat.is_ok_and(|s| !s.rsplit_once(')').unwrap().1.starts_with(" Z"));
            if !running || Instant::now() > deadline {
                return !running;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn quickly(started: Instant) {
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_reply_is_returned() {
        let scratch = Scratch::new();
        let body = format!("cat >/dev/null\n{}", reply(PLAN));
        let plan = run(&scratch, &body, 20).unwrap();
        assert_eq!(plan.note, "ok");
    }

    #[test]
    fn the_prompt_is_on_stdin_and_not_in_the_arguments() {
        let scratch = Scratch::new();
        let body = format!(
            "printf '%s\\0' \"$@\" > '{}'\ncat > '{}'\n{}",
            scratch.path("argv").display(),
            scratch.path("stdin").display(),
            reply(PLAN)
        );
        run(&scratch, &body, 20).unwrap();
        let (argv, stdin) = (scratch.read("argv"), scratch.read("stdin"));
        for marker in ["GOAL-MARKER", "LABEL-MARKER"] {
            assert!(stdin.contains(marker));
            assert!(!argv.contains(marker));
        }
        let argv: Vec<&str> = argv.split_terminator('\0').collect();
        let tools = argv.iter().position(|a| *a == "--tools").unwrap();
        assert_eq!(argv[tools + 1], "");
        assert!(argv.contains(&"--restricted"));
        assert!(argv.contains(&"--json-schema"));
    }

    fn environment(dump: &str) -> BTreeMap<&str, &str> {
        dump.split_terminator('\0')
            .map(|entry| entry.split_once('=').unwrap())
            .collect()
    }

    fn assert_allowlisted(env: &BTreeMap<&str, &str>) {
        let allowed = [
            "HOME",
            "PATH",
            "USER",
            "LOGNAME",
            "LANG",
            "TMPDIR",
            "XDG_CONFIG_HOME",
            "XDG_CACHE_HOME",
            "XDG_DATA_HOME",
            "XDG_STATE_HOME",
            "XDG_RUNTIME_DIR",
            "CLAUDE_CONFIG_DIR",
            "HTTPS_PROXY",
            "HTTP_PROXY",
            "NO_PROXY",
            "https_proxy",
            "http_proxy",
            "no_proxy",
            "SSL_CERT_FILE",
            "SSL_CERT_DIR",
            "NODE_EXTRA_CA_CERTS",
            "DISABLE_AUTOUPDATER",
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
            // Added by the shell running the fake script.
            "PWD",
            "OLDPWD",
            "SHLVL",
            "_",
        ];
        for name in env.keys() {
            assert!(
                allowed.contains(name) || name.starts_with("LC_"),
                "{name} reached the child"
            );
        }
    }

    fn env_script(scratch: &Scratch) -> String {
        format!(
            "env -0 > '{}'\ncat >/dev/null\n{}",
            scratch.path("env").display(),
            reply(PLAN)
        )
    }

    #[test]
    fn only_allowlisted_variables_reach_the_child() {
        let scratch = Scratch::new();
        run(&scratch, &env_script(&scratch), 20).unwrap();
        let dump = scratch.read("env");
        assert_allowlisted(&environment(&dump));
    }

    /// Re-runs this test binary with secrets in its environment: setting them in
    /// this process would need unsafe code.
    #[test]
    fn an_api_key_is_never_passed_on() {
        let scratch = Scratch::new();
        let script = scratch.script(&env_script(&scratch));
        let path = std::env::var("PATH").unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::plan_with_the_given_script"])
            .env(HELPER_SCRIPT, script)
            .env("ANTHROPIC_API_KEY", "sk-canary")
            .env("ANTHROPIC_AUTH_TOKEN", "canary")
            .env("CLAUDE_CODE_OAUTH_TOKEN", "canary")
            .env("DBUS_SESSION_BUS_ADDRESS", "canary")
            .env("PATH", format!(".:relative:{path}"))
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        let dump = scratch.read("env");
        let env = environment(&dump);
        assert_allowlisted(&env);
        assert!(!dump.contains("canary"));
        assert!(env["PATH"].split(':').all(|entry| entry.starts_with('/')));
    }

    /// Does nothing unless started by the test above.
    #[test]
    fn plan_with_the_given_script() {
        if let Some(script) = std::env::var_os(HELPER_SCRIPT) {
            planner(script.into(), 20, &Arc::default())
                .plan(&request("x", 1))
                .unwrap();
        }
    }

    #[test]
    fn the_working_directory_is_private_empty_and_removed() {
        let scratch = Scratch::new();
        let body = format!(
            "{{ pwd; stat -c %a .; ls -A | wc -l; }} > '{}'\ntouch left-behind\n{}",
            scratch.path("cwd").display(),
            reply(PLAN)
        );
        run(&scratch, &body, 20).unwrap();
        let seen = scratch.read("cwd");
        let lines: Vec<&str> = seen.lines().map(str::trim).collect();
        assert_eq!(&lines[1..], ["700", "0"]);
        assert!(Path::new(lines[0]).is_absolute());
        assert!(!Path::new(lines[0]).exists());
    }

    #[test]
    fn a_hanging_child_times_out_and_is_reaped() {
        let scratch = Scratch::new();
        let body = format!(
            "echo $$ > '{}'\nexec sleep 300",
            scratch.path("pid").display()
        );
        let started = Instant::now();
        assert!(matches!(
            run(&scratch, &body, 1),
            Err(PlannerError::Timeout)
        ));
        quickly(started);
        // Not even a zombie is left.
        let proc = format!("/proc/{}", scratch.pid("pid"));
        assert!(!Path::new(&proc).exists());
    }

    #[test]
    fn stop_kills_the_child_promptly() {
        let scratch = Scratch::new();
        let pid = scratch.path("pid");
        let script = scratch.script(&format!("echo $$ > '{}'\nexec sleep 300", pid.display()));
        let stop = Arc::new(AtomicBool::new(false));
        let mut planner = planner(script, 300, &stop);
        let setter = thread::spawn({
            let stop = Arc::clone(&stop);
            move || {
                while std::fs::read_to_string(&pid).map_or(true, |s| !s.ends_with('\n')) {
                    thread::sleep(Duration::from_millis(10));
                }
                stop.store(true, Ordering::SeqCst);
            }
        });
        let started = Instant::now();
        let error = planner.plan(&request("x", 1)).unwrap_err();
        quickly(started);
        setter.join().unwrap();
        assert_eq!(error.to_string(), "planner error: stopped");
        assert!(dies(scratch.pid("pid")));
    }

    #[test]
    fn nothing_is_started_once_stopped() {
        let scratch = Scratch::new();
        let script = scratch.script(&format!("touch '{}'", scratch.path("ran").display()));
        let stop = Arc::new(AtomicBool::new(true));
        assert!(planner(script, 20, &stop).plan(&request("x", 1)).is_err());
        assert!(!scratch.path("ran").exists());
    }

    #[test]
    fn a_timeout_kills_grandchildren_too() {
        let scratch = Scratch::new();
        let body = format!(
            "sleep 300 &\necho $! > '{}'\nwait",
            scratch.path("pid").display()
        );
        assert!(matches!(
            run(&scratch, &body, 1),
            Err(PlannerError::Timeout)
        ));
        assert!(dies(scratch.pid("pid")));
    }

    #[test]
    fn grandchildren_left_after_a_reply_are_killed() {
        let scratch = Scratch::new();
        let body = format!(
            "cat >/dev/null\nsleep 300 &\necho $! > '{}'\n{}",
            scratch.path("pid").display(),
            reply(PLAN)
        );
        let started = Instant::now();
        run(&scratch, &body, 60).unwrap();
        quickly(started);
        assert!(dies(scratch.pid("pid")));
    }

    /// A process that leaves the group escapes the kill, but cannot stall us.
    #[test]
    fn a_detached_grandchild_cannot_stall_the_planner() {
        let scratch = Scratch::new();
        let pid = scratch.path("pid");
        let body = format!(
            "cat >/dev/null\nsetsid sh -c 'echo $$ > \"{0}\"; exec sleep 30' &\n\
             while [ ! -s '{0}' ]; do sleep 0.01; done\n{1}",
            pid.display(),
            reply(PLAN)
        );
        let started = Instant::now();
        let plan = run(&scratch, &body, 60);
        quickly(started);
        let killed = Command::new("/bin/sh")
            .args(["-c", "kill -s KILL \"$1\"", "kill"])
            .arg(scratch.pid("pid").to_string())
            .status()
            .unwrap();
        assert!(killed.success());
        plan.unwrap();
    }

    fn assert_flood_is_cut_off(body: &str) {
        let scratch = Scratch::new();
        let body = format!(
            "cat >/dev/null\necho $$ > '{}'\n{body}",
            scratch.path("pid").display()
        );
        let started = Instant::now();
        let error = run(&scratch, &body, 60).unwrap_err();
        quickly(started);
        assert!(error.to_string().contains("output limit"), "{error}");
        assert!(dies(scratch.pid("pid")));
    }

    #[test]
    fn flooding_stdout_is_cut_off() {
        assert_flood_is_cut_off("exec yes");
    }

    #[test]
    fn flooding_stderr_is_cut_off() {
        assert_flood_is_cut_off("exec yes >&2");
    }

    #[test]
    fn a_child_that_never_reads_cannot_deadlock() {
        // Far more than a pipe holds.
        let big = request(&"x".repeat(1000), 500);
        let scratch = Scratch::new();
        let script = scratch.script("exec sleep 300");
        let error = planner(script, 1, &Arc::default()).plan(&big).unwrap_err();
        assert!(matches!(error, PlannerError::Timeout));
        let other = Scratch::new();
        let script = other.script(&reply(PLAN));
        planner(script, 20, &Arc::default()).plan(&big).unwrap();
    }

    #[test]
    fn a_failing_exit_is_an_error() {
        let scratch = Scratch::new();
        let body = "cat >/dev/null\necho 'error: unknown option --x' >&2\nexit 7";
        let error = run(&scratch, body, 20).unwrap_err();
        assert!(matches!(error, PlannerError::Other(_)));
        assert!(error.to_string().contains("unknown option"), "{error}");
    }

    #[test]
    fn malformed_json_is_invalid() {
        let scratch = Scratch::new();
        let body = "cat >/dev/null\necho '{\"type\":\"result\",'";
        assert!(matches!(
            run(&scratch, body, 20),
            Err(PlannerError::Invalid(_))
        ));
    }

    #[test]
    fn extra_fields_in_the_plan_are_invalid() {
        let scratch = Scratch::new();
        let extra = r#"{"note":"n","actions":[{"type":"wait","ms":1,"then":"rm"}]}"#;
        let body = format!("cat >/dev/null\n{}", reply(extra));
        assert!(matches!(
            run(&scratch, &body, 20),
            Err(PlannerError::Invalid(_))
        ));
    }

    #[test]
    fn check_returns_a_bounded_version() {
        let scratch = Scratch::new();
        let script = scratch.script(
            "[ \"$*\" = --version ] || exit 9\nprintf '9.9.9 (Claude Code) %0999d\\nmore\\n' 0",
        );
        let version = planner(script, 20, &Arc::default()).check().unwrap();
        assert!(version.starts_with("9.9.9 (Claude Code)"));
        assert_eq!(version.len(), 200);
    }

    #[test]
    fn a_program_that_cannot_start_is_an_error() {
        let scratch = Scratch::new();
        let script = scratch.script("true");
        let mut planner = planner(script.clone(), 20, &Arc::default());
        std::fs::remove_file(script).unwrap();
        assert!(matches!(
            planner.plan(&request("x", 1)),
            Err(PlannerError::Other(_))
        ));
        assert!(planner.check().is_err());
    }
}
