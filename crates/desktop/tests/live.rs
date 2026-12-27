//! Tests against real applications on a private session bus and display.
//! Run them with `crates/desktop/tests/run-live.sh`.

#[cfg(test)]
mod live {
    use std::io::{BufRead, BufReader, Write};
    use std::path::{Path, PathBuf};
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::mpsc::{self, Receiver};
    use std::sync::{Mutex, MutexGuard, PoisonError};
    use std::thread;
    use std::time::{Duration, Instant};
    use std::{env, fs};

    use deskhand_core::{AllowedApp, Desktop, DesktopError, Element, Role, Snapshot, Verb};
    use deskhand_desktop::{AtspiDesktop, enable_accessibility};

    const KCALC: &str = "/usr/bin/kcalc";
    const KWRITE: &str = "/usr/bin/kwrite";
    const PYTHON: &str = "/usr/bin/python3.12";

    static SERIAL: Mutex<()> = Mutex::new(());

    /// These tests press buttons and change settings, so they refuse to run on
    /// anything but the private session the script sets up.
    fn live() -> MutexGuard<'static, ()> {
        assert!(
            env::var_os("DESKHAND_LIVE").is_some(),
            "run these tests with crates/desktop/tests/run-live.sh"
        );
        SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A program started by a test and stopped when the test ends.
    struct Process {
        child: Child,
        stdin: Option<ChildStdin>,
        lines: Receiver<String>,
    }

    impl Process {
        fn start(mut command: Command) -> Self {
            let mut child = command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let stdin = child.stdin.take();
            let stdout = child.stdout.take().unwrap();
            let (sender, lines) = mpsc::channel();
            thread::spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    if sender.send(line).is_err() {
                        break;
                    }
                }
            });
            Self {
                child,
                stdin,
                lines,
            }
        }

        fn line(&self) -> String {
            self.lines
                .recv_timeout(Duration::from_secs(10))
                .expect("no output from the helper")
        }

        fn command(&mut self, command: &str) -> String {
            let stdin = self.stdin.as_mut().unwrap();
            writeln!(stdin, "{command}").unwrap();
            self.line()
        }
    }

    impl Drop for Process {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn program(path: &str, arguments: &[&str]) -> Process {
        let mut command = Command::new(path);
        command.args(arguments);
        Process::start(command)
    }

    /// Under Wayland a Qt application only joins an accessibility bus that appears
    /// after it has started, so give it time before anything asks for the bus.
    fn kde(path: &str, arguments: &[&str]) -> Process {
        let started = program(path, arguments);
        if env::var("DESKHAND_LIVE").is_ok_and(|mode| mode == "wayland") {
            thread::sleep(Duration::from_secs(4));
        }
        started
    }

    fn script(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join(name)
    }

    struct Fake {
        process: Process,
        name: String,
        registry: String,
        log: PathBuf,
    }

    impl Fake {
        fn start(python: &Path, scenario: &str, extra: &[&str]) -> Self {
            static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let log = env::temp_dir().join(format!("fake-{}-{serial}.log", std::process::id()));
            let _ = fs::remove_file(&log);
            let mut command = Command::new(python);
            command
                .arg("-I")
                .arg(script("fake_app.py"))
                .arg(scenario)
                .arg(&log)
                .args(extra);
            let process = Process::start(command);
            let ready = process.line();
            let mut words = ready.split(' ');
            assert_eq!(words.next(), Some("ready"), "{ready}");
            let name = words.next().unwrap().to_owned();
            let registry = words.next().unwrap().to_owned();
            Self {
                process,
                name,
                registry,
                log,
            }
        }

        /// Method calls received from anyone but the registry and the bus itself.
        fn calls(&self) -> Vec<String> {
            fs::read_to_string(&self.log)
                .unwrap_or_default()
                .lines()
                .filter(|line| {
                    let sender = line.split(' ').next().unwrap_or_default();
                    sender != self.registry && sender != "org.freedesktop.DBus"
                })
                .map(str::to_owned)
                .collect()
        }

        /// Calls made to one object.
        fn calls_to(&self, path: &str) -> Vec<String> {
            self.calls()
                .into_iter()
                .filter(|line| line.split(' ').nth(1) == Some(path))
                .collect()
        }
    }

    fn gtk() -> Process {
        let mut command = Command::new(PYTHON);
        command.arg("-I").arg(script("gtk_app.py"));
        Process::start(command)
    }

    /// An interpreter at its own path, and so a different application.
    fn copied_python(tag: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("py-{}-{tag}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let copy = dir.join("python3.12");
        let _ = fs::remove_file(&copy);
        fs::copy(PYTHON, &copy).unwrap();
        fs::canonicalize(copy).unwrap()
    }

    fn allowed(name: &str, exe: impl AsRef<Path>) -> AllowedApp {
        let exe = fs::canonicalize(exe).unwrap();
        AllowedApp {
            name: name.to_owned(),
            launch: vec![exe.to_string_lossy().into_owned()],
            exe,
            auto_press: Vec::new(),
            auto_text: false,
        }
    }

    fn connect(apps: Vec<AllowedApp>) -> AtspiDesktop {
        AtspiDesktop::connect(apps).unwrap()
    }

    fn dump(snapshot: &Snapshot) -> String {
        let mut out = format!("truncated={}\n", snapshot.truncated);
        for e in &snapshot.elements {
            out.push_str(&format!(
                "{} {}{:?} {:?} value={:?} verbs={:?} editable={} enabled={} checked={:?} window={:?}\n",
                e.id,
                "  ".repeat(usize::from(e.depth.min(20))),
                e.role,
                e.label,
                e.value,
                e.verbs,
                e.editable,
                e.enabled,
                e.checked,
                e.window,
            ));
        }
        out
    }

    fn snapshot_until(desktop: &mut AtspiDesktop, wanted: impl Fn(&Snapshot) -> bool) -> Snapshot {
        let end = Instant::now() + Duration::from_secs(15);
        loop {
            let snapshot = desktop.snapshot().unwrap();
            if wanted(&snapshot) {
                return snapshot;
            }
            assert!(
                Instant::now() < end,
                "not found in:\n{}on the bus: {:?}",
                dump(&snapshot),
                desktop.running_apps()
            );
            thread::sleep(Duration::from_millis(200));
        }
    }

    fn lookup<'a>(snapshot: &'a Snapshot, role: Role, label: &str) -> Option<&'a Element> {
        snapshot
            .elements
            .iter()
            .find(|e| e.role == role && e.label == label)
    }

    fn element(snapshot: &Snapshot, role: Role, label: &str) -> Element {
        lookup(snapshot, role, label)
            .unwrap_or_else(|| panic!("no {role:?} {label:?} in:\n{}", dump(snapshot)))
            .clone()
    }

    fn mentions(snapshot: &Snapshot, needle: &str) -> bool {
        snapshot.elements.iter().any(|e| {
            e.label.contains(needle)
                || e.window.contains(needle)
                || e.value.as_ref().is_some_and(|v| v.contains(needle))
        })
    }

    fn assert_stale(result: Result<(), DesktopError>, because: &str) {
        match result {
            Err(DesktopError::Stale(why)) => assert!(why.contains(because), "{why}"),
            other => panic!("expected Stale({because}), got {other:?}"),
        }
    }

    fn assert_unsupported(result: Result<(), DesktopError>) {
        assert!(
            matches!(result, Err(DesktopError::Unsupported(_))),
            "expected Unsupported, got {result:?}"
        );
    }

    fn accessibility_enabled(set: Option<bool>) -> bool {
        let session = zbus::block_on(zbus::Connection::session()).unwrap();
        let properties = |member: &str, set: Option<bool>| {
            let target = (Some("org.a11y.Bus"), "/org/a11y/bus");
            let interface = Some("org.freedesktop.DBus.Properties");
            match set {
                Some(value) => zbus::block_on(session.call_method(
                    target.0,
                    target.1,
                    interface,
                    member,
                    &("org.a11y.Status", "IsEnabled", zbus::Variant::from(value)),
                )),
                None => zbus::block_on(session.call_method(
                    target.0,
                    target.1,
                    interface,
                    member,
                    &("org.a11y.Status", "IsEnabled"),
                )),
            }
            .unwrap()
        };
        if set.is_some() {
            properties("Set", set);
        }
        let value: zbus::OwnedVariant = properties("Get", None).body().deserialize().unwrap();
        bool::try_from(value).unwrap()
    }

    #[test]
    #[ignore = "needs a display and a private session bus: run tests/run-live.sh"]
    fn kde_kcalc_multiplies_seven_by_eight() {
        let _serial = live();
        let _kcalc = kde(KCALC, &[]);
        let mut desktop = connect(vec![allowed("calc", KCALC)]);
        let first = snapshot_until(&mut desktop, |s| lookup(s, Role::Button, "=").is_some());
        println!("{}", dump(&first));
        for (index, e) in first.elements.iter().enumerate() {
            assert_eq!(e.id, format!("e{}", index + 1));
            assert_eq!(e.app, "calc");
        }
        // KCalc's frame has an empty title.
        assert_eq!(element(&first, Role::Button, "7").window, "calc");

        for label in ["7", "×", "8", "="] {
            let button = element(&first, Role::Button, label);
            assert_eq!(button.verbs, [Verb::Press]);
            desktop.control(&button, Verb::Press).unwrap();
        }
        let after = snapshot_until(&mut desktop, |s| s.elements.iter().any(|e| e.label == "56"));
        let result = after.elements.iter().find(|e| e.label == "56").unwrap();
        println!("the result is shown by {result:?}");
        assert!(result.verbs.is_empty());

        // The same button twice in a row must count twice.
        let clear = element(&after, Role::Button, "AC");
        desktop.control(&clear, Verb::Press).unwrap();
        let seven = element(&after, Role::Button, "7");
        desktop.control(&seven, Verb::Press).unwrap();
        desktop.control(&seven, Verb::Press).unwrap();
        snapshot_until(&mut desktop, |s| s.elements.iter().any(|e| e.label == "77"));

        let running = desktop.running_apps().unwrap();
        assert!(running.iter().any(|r| r.exe == Path::new(KCALC)));
    }

    #[test]
    #[ignore = "needs a display and a private session bus: run tests/run-live.sh"]
    fn kde_launched_application_is_found_and_reaped() {
        let _serial = live();
        let calc = allowed("calc", KCALC);
        let mut desktop = connect(vec![calc.clone()]);
        assert!(desktop.snapshot().unwrap().elements.is_empty());
        desktop.launch(&calc).unwrap();
        snapshot_until(&mut desktop, |s| lookup(s, Role::Button, "=").is_some());

        // On this private bus, the only KCalc is the one just launched.
        let pids: Vec<u32> = desktop
            .running_apps()
            .unwrap()
            .into_iter()
            .filter(|r| r.exe == calc.exe)
            .map(|r| r.pid)
            .collect();
        assert_eq!(pids.len(), 1);
        for pid in pids {
            let status = Command::new("kill").arg(pid.to_string()).status().unwrap();
            assert!(status.success());
            let end = Instant::now() + Duration::from_secs(10);
            // A zombie would keep its /proc entry.
            while Path::new(&format!("/proc/{pid}")).exists() {
                assert!(Instant::now() < end, "not reaped");
                thread::sleep(Duration::from_millis(50));
            }
        }
    }

    #[test]
    #[ignore = "needs a display and a private session bus: run tests/run-live.sh"]
    fn enabling_accessibility_sets_the_status_flag() {
        let _serial = live();
        assert!(!accessibility_enabled(Some(false)));
        enable_accessibility().unwrap();
        assert!(accessibility_enabled(None));
    }

    #[test]
    #[ignore = "needs a display and a private session bus: run tests/run-live.sh"]
    fn kde_kwrite_editor_is_readable_but_not_writable() {
        let _serial = live();
        let file = env::temp_dir().join("deskhand-note.txt");
        fs::write(&file, "first line\nsecond line\n").unwrap();
        let _kwrite = kde(KWRITE, &[file.to_str().unwrap()]);
        let mut desktop = connect(vec![allowed("write", KWRITE)]);
        let has_text = |s: &Snapshot| {
            s.elements.iter().any(|e| {
                e.role == Role::Text && e.value.as_ref().is_some_and(|v| v.contains("second line"))
            })
        };
        let snapshot = snapshot_until(&mut desktop, has_text);
        println!("{}", dump(&snapshot));
        let editor = snapshot
            .elements
            .iter()
            .find(|e| e.value.as_ref().is_some_and(|v| v.contains("second line")))
            .unwrap()
            .clone();
        assert_eq!(editor.value.as_deref(), Some("first line\nsecond line\n"));
        // KTextEditor implements Text but not EditableText.
        assert!(!editor.editable);
        assert_unsupported(desktop.set_text(&editor, "replaced"));
        snapshot_until(&mut desktop, has_text);
    }

    #[test]
    #[ignore = "needs a display and a private session bus: run tests/run-live.sh"]
    fn kde_kwrite_dialog_field_takes_text() {
        let _serial = live();
        let file = env::temp_dir().join("deskhand-dialog.txt");
        fs::write(&file, "x\n").unwrap();
        let _kwrite = kde(KWRITE, &[file.to_str().unwrap()]);
        let mut desktop = connect(vec![allowed("write", KWRITE)]);
        let snapshot = snapshot_until(&mut desktop, |s| {
            lookup(s, Role::Button, "Save As").is_some()
        });
        let save_as = element(&snapshot, Role::Button, "Save As");
        // Qt tool buttons click synchronously, so the reply is held back for as
        // long as the dialog is open. That must be reported as unconfirmed.
        match desktop.control(&save_as, Verb::Press) {
            Ok(()) => {}
            Err(DesktopError::Other(why)) => assert!(why.contains("may or may not"), "{why}"),
            Err(other) => panic!("{other:?}"),
        }

        let field = |s: &Snapshot| {
            s.elements
                .iter()
                .find(|e| e.editable && e.role == Role::Text)
                .cloned()
        };
        let dialog = snapshot_until(&mut desktop, |s| field(s).is_some());
        println!("{}", dump(&dialog));
        let name = field(&dialog).unwrap();
        // Characters outside the BMP, which Qt counts twice.
        let text = "naïve 😀 name.txt";
        desktop.set_text(&name, text).unwrap();
        let after = snapshot_until(&mut desktop, |s| {
            field(s).is_some_and(|f| f.value.as_deref() == Some(text))
        });
        assert_eq!(field(&after).unwrap().window, name.window);
    }

    #[test]
    #[ignore = "needs a display and a private session bus: run tests/run-live.sh"]
    fn gtk_password_is_secret_and_ordinary_controls_work() {
        let _serial = live();
        let mut app = gtk();
        let mut desktop = connect(vec![allowed("gtk", PYTHON)]);
        let snapshot = snapshot_until(&mut desktop, |s| lookup(s, Role::Button, "Ping").is_some());
        println!("{}", dump(&snapshot));

        let secrets: Vec<_> = snapshot
            .elements
            .iter()
            .filter(|e| e.role == Role::Secret)
            .collect();
        assert_eq!(secrets.len(), 1);
        let password = secrets.first().copied().unwrap().clone();
        assert_eq!(password.label, "Password");
        assert_eq!(password.value, None);
        assert!(password.verbs.is_empty() && !password.editable);
        assert!(!mentions(&snapshot, "hunter2"));
        assert_unsupported(desktop.set_text(&password, "guess"));
        assert_unsupported(desktop.control(&password, Verb::Press));

        let user = element(&snapshot, Role::Text, "User name");
        assert!(user.editable);
        desktop.set_text(&user, "alice 😀").unwrap();
        assert_eq!(app.command("entry"), "entry alice 😀");

        let ping = element(&snapshot, Role::Button, "Ping");
        desktop.control(&ping, Verb::Press).unwrap();
        assert_eq!(app.line(), "clicked");
        assert_unsupported(desktop.control(&ping, Verb::Increase));
        assert_eq!(
            element(&snapshot, Role::CheckBox, "Remember me").checked,
            Some(false)
        );
    }

    #[test]
    #[ignore = "needs a display and a private session bus: run tests/run-live.sh"]
    fn gtk_controls_that_changed_are_stale() {
        let _serial = live();
        let mut app = gtk();
        let mut desktop = connect(vec![allowed("gtk", PYTHON)]);
        let snapshot = snapshot_until(&mut desktop, |s| lookup(s, Role::Button, "Ping").is_some());

        let greyed = element(&snapshot, Role::Button, "Greyed out");
        assert!(!greyed.enabled);
        assert_unsupported(desktop.control(&greyed, Verb::Press));

        let before = element(&snapshot, Role::Button, "Before");
        assert_eq!(app.command("rename"), "ok");
        assert_stale(desktop.control(&before, Verb::Press), "label changed");

        let after = element(&desktop.snapshot().unwrap(), Role::Button, "After");
        assert_eq!(app.command("disable"), "ok");
        assert_stale(desktop.control(&after, Verb::Press), "disabled");
        // Neither refused press reached the button.
        assert!(app.lines.recv_timeout(Duration::from_millis(500)).is_err());

        let ping = element(&desktop.snapshot().unwrap(), Role::Button, "Ping");
        drop(app);
        assert_stale(desktop.control(&ping, Verb::Press), "application");
    }

    #[test]
    #[ignore = "needs a display and a private session bus: run tests/run-live.sh"]
    fn gtk_text_typed_since_the_snapshot_is_not_overwritten() {
        let _serial = live();
        let mut app = gtk();
        let mut desktop = connect(vec![allowed("gtk", PYTHON)]);
        let snapshot = snapshot_until(&mut desktop, |s| lookup(s, Role::Button, "Ping").is_some());
        let user = element(&snapshot, Role::Text, "User name");
        assert_eq!(user.value.as_deref(), Some(""));

        assert_eq!(app.command("type typed by the user"), "ok");
        assert_stale(desktop.set_text(&user, "from the agent"), "contents");
        assert_eq!(app.command("entry"), "entry typed by the user");

        // Seen afresh, it may be replaced.
        let user = element(&desktop.snapshot().unwrap(), Role::Text, "User name");
        desktop.set_text(&user, "from the agent").unwrap();
        assert_eq!(app.command("entry"), "entry from the agent");
    }

    #[test]
    #[ignore = "needs a display and a private session bus: run tests/run-live.sh"]
    fn long_contents_are_checked_beyond_what_is_shown() {
        let _serial = live();
        let mut fake = Fake::start(Path::new(PYTHON), "basic", &[]);
        let mut desktop = connect(vec![allowed("fake", PYTHON)]);
        let snapshot = snapshot_until(&mut desktop, |s| lookup(s, Role::Button, "Ping").is_some());
        let long = element(&snapshot, Role::Text, "Long field");
        assert_eq!(long.value.as_ref().map(|v| v.chars().count()), Some(2_000));

        // A change past the shown part: only the whole text tells them apart.
        assert_eq!(fake.process.command("edit_end"), "ok");
        assert_stale(desktop.set_text(&long, "short"), "contents");
        assert!(
            fake.calls_to("/long_field")
                .iter()
                .all(|c| !c.contains("SetTextContents"))
        );
        let now = desktop.snapshot().unwrap();
        let fresh = element(&now, Role::Text, "Long field");
        assert_eq!(fresh.value, long.value);
        desktop.set_text(&fresh, "short").unwrap();

        // Too long to check at all, so never overwritten.
        let vast = element(&now, Role::Text, "Vast field");
        assert_unsupported(desktop.set_text(&vast, "short"));
        assert!(
            fake.calls_to("/vast_field")
                .iter()
                .all(|c| !c.contains("SetTextContents"))
        );
    }

    #[test]
    #[ignore = "needs a display and a private session bus: run tests/run-live.sh"]
    fn a_value_shown_in_the_approval_must_still_hold() {
        let _serial = live();
        let mut fake = Fake::start(Path::new(PYTHON), "basic", &[]);
        let mut desktop = connect(vec![allowed("fake", PYTHON)]);
        let snapshot = snapshot_until(&mut desktop, |s| lookup(s, Role::Button, "Ping").is_some());
        let recipient = element(&snapshot, Role::ComboBox, "Recipient");
        assert_eq!(recipient.value.as_deref(), Some("Alice"));

        assert_eq!(fake.process.command("switch_recipient"), "ok");
        assert_stale(desktop.control(&recipient, Verb::Press), "value changed");
        assert!(
            fake.calls_to("/recipient")
                .iter()
                .all(|c| !c.contains("DoAction"))
        );

        let recipient = element(&desktop.snapshot().unwrap(), Role::ComboBox, "Recipient");
        assert_eq!(recipient.value.as_deref(), Some("Mallory"));
        desktop.control(&recipient, Verb::Press).unwrap();
    }

    #[test]
    #[ignore = "needs a display and a private session bus: run tests/run-live.sh"]
    fn a_terminal_is_inert() {
        let _serial = live();
        let fake = Fake::start(Path::new(PYTHON), "basic", &[]);
        let mut desktop = connect(vec![allowed("fake", PYTHON)]);
        let snapshot = snapshot_until(&mut desktop, |s| lookup(s, Role::Button, "Ping").is_some());

        let shell = element(&snapshot, Role::Other, "Shell");
        assert_eq!(shell.value, None);
        assert!(shell.verbs.is_empty() && !shell.editable);
        assert!(!mentions(&snapshot, "TERMINAL"));
        assert_unsupported(desktop.control(&shell, Verb::Press));
        assert_unsupported(desktop.set_text(&shell, "rm -rf ~"));
        // Nor does claiming that it offered something help.
        let mut forged = shell.clone();
        forged.verbs = vec![Verb::Press];
        forged.editable = true;
        assert_unsupported(desktop.control(&forged, Verb::Press));
        assert_unsupported(desktop.set_text(&forged, "rm -rf ~"));

        // Only its state, role and name were ever asked for.
        let calls = fake.calls_to("/term");
        assert!(!calls.is_empty());
        for call in &calls {
            let asked: Vec<_> = call.split(' ').skip(3).collect();
            assert!(
                matches!(
                    asked.as_slice(),
                    ["GetState"] | ["GetRole"] | ["Get", "Name"]
                ),
                "{call}"
            );
        }
        assert!(fake.calls_to("/term_child").is_empty());
        assert!(fake.calls_to("/hidden_term_child").is_empty());
    }

    #[test]
    #[ignore = "needs a display and a private session bus: run tests/run-live.sh"]
    fn awkward_controls_are_refused_and_secrets_never_requested() {
        let _serial = live();
        let mut fake = Fake::start(Path::new(PYTHON), "basic", &[]);
        let mut desktop = connect(vec![allowed("fake", PYTHON)]);
        let snapshot = snapshot_until(&mut desktop, |s| lookup(s, Role::Button, "Ping").is_some());
        println!("{}", dump(&snapshot));

        let labelled = element(&snapshot, Role::Button, "Caption from relation");
        desktop.control(&labelled, Verb::Press).unwrap();

        let refuses = element(&snapshot, Role::Button, "Refuses");
        let refused = desktop.control(&refuses, Verb::Press);
        assert!(
            matches!(&refused, Err(DesktopError::Other(why)) if why.contains("refused")),
            "{refused:?}"
        );

        let liar = element(&snapshot, Role::Text, "Liar");
        let lied = desktop.set_text(&liar, "new");
        assert!(
            matches!(&lied, Err(DesktopError::Other(why)) if why.contains("read back")),
            "{lied:?}"
        );
        let honest = element(&snapshot, Role::Text, "Honest");
        desktop.set_text(&honest, "new value").unwrap();

        for label in ["Code", "Pass"] {
            let secret = element(&snapshot, Role::Secret, label);
            assert_eq!(secret.value, None);
            assert!(secret.verbs.is_empty() && !secret.editable);
            assert_unsupported(desktop.set_text(&secret, "x"));
        }
        assert!(!mentions(&snapshot, "secret-value"));
        for path in ["/attr_secret", "/role_secret"] {
            let calls = fake.calls_to(path);
            assert!(!calls.is_empty());
            assert!(
                calls.iter().all(|c| !c.contains("atspi.Text")
                    && !c.contains("CharacterCount")
                    && !c.contains("CurrentValue")),
                "{calls:#?}"
            );
        }
        assert!(fake.calls_to("/inside").is_empty());

        let check = element(&snapshot, Role::CheckBox, "Agree");
        assert_eq!(fake.process.command("tick"), "ok");
        assert_stale(desktop.control(&check, Verb::Press), "checked");

        let mutable = element(&snapshot, Role::Button, "Mutable");
        assert_eq!(fake.process.command("rename"), "ok");
        assert_stale(desktop.control(&mutable, Verb::Press), "label changed");

        let mut unknown = element(&snapshot, Role::Button, "Ping");
        unknown.handle.path = "/nowhere".into();
        assert_stale(desktop.control(&unknown, Verb::Press), "latest snapshot");

        let mut forged = element(&snapshot, Role::Button, "Ping");
        forged.app = "other".into();
        assert_stale(
            desktop.control(&forged, Verb::Press),
            "different application",
        );

        // Only the one accepted press was ever requested of these.
        for path in ["/mutable", "/check", "/ping"] {
            assert!(fake.calls_to(path).iter().all(|c| !c.contains("DoAction")));
        }
    }

    #[test]
    #[ignore = "needs a display and a private session bus: run tests/run-live.sh"]
    fn applications_not_on_the_list_receive_no_calls() {
        let _serial = live();
        let other_python = copied_python("bystander");
        let victim = Fake::start(&other_python, "victim", &[]);
        let _basic = Fake::start(Path::new(PYTHON), "basic", &[]);

        let mut desktop = connect(vec![allowed("fake", PYTHON)]);
        for _ in 0..3 {
            let snapshot =
                snapshot_until(&mut desktop, |s| lookup(s, Role::Button, "Ping").is_some());
            assert!(!mentions(&snapshot, "VICTIM"));
            desktop
                .control(&element(&snapshot, Role::Button, "Ping"), Verb::Press)
                .unwrap();
        }
        // It is on the bus and listed by the registry, so it was considered.
        let running = desktop.running_apps().unwrap();
        assert!(running.iter().any(|r| r.exe == other_python), "{running:?}");
        assert_eq!(victim.calls(), Vec::<String>::new());

        // The same process, once allowed, is read: the log does record calls.
        let mut permitted = connect(vec![allowed("victim", &other_python)]);
        snapshot_until(&mut permitted, |s| mentions(s, "VICTIM-SECRET"));
        assert!(!victim.calls().is_empty(), "{}", victim.name);
    }

    #[test]
    #[ignore = "needs a display and a private session bus: run tests/run-live.sh"]
    fn references_into_other_connections_are_not_followed() {
        let _serial = live();
        let system = PathBuf::from(PYTHON);
        // Once towards a program that is not allowed, and once towards a process of
        // an allowed one, which still may only be reached through its own entry.
        for victim_python in [copied_python("target"), system] {
            let victim = Fake::start(&victim_python, "victim", &["--unregistered"]);
            let _evil = Fake::start(Path::new(PYTHON), "evil-ref", &[&victim.name]);
            let mut desktop = connect(vec![allowed("fake", PYTHON)]);
            let snapshot = snapshot_until(&mut desktop, |s| {
                lookup(s, Role::Button, "Own button").is_some()
            });
            println!("{}", dump(&snapshot));
            assert!(!mentions(&snapshot, "VICTIM"));
            assert_eq!(victim.calls(), Vec::<String>::new());
        }
    }

    #[test]
    #[ignore = "needs a display and a private session bus: run tests/run-live.sh"]
    fn a_hung_application_does_not_hold_up_the_others() {
        let _serial = live();
        let hung = Fake::start(Path::new(PYTHON), "hung", &[]);
        let _basic = Fake::start(Path::new(PYTHON), "basic", &[]);
        let mut desktop = connect(vec![allowed("fake", PYTHON)]);
        let start = Instant::now();
        let snapshot = desktop.snapshot().unwrap();
        let taken = start.elapsed();
        println!("snapshot with a hung application took {taken:?}");
        assert!(taken < Duration::from_secs(3), "{taken:?}");
        assert!(snapshot.truncated);
        assert!(lookup(&snapshot, Role::Button, "Ping").is_some());
        // One unanswered call, and it is left alone.
        assert_eq!(hung.calls().len(), 1, "{:#?}", hung.calls());
    }

    #[test]
    #[ignore = "needs a display and a private session bus: run tests/run-live.sh"]
    fn a_slow_application_cannot_overrun_the_deadline() {
        let _serial = live();
        let _slow = Fake::start(Path::new(PYTHON), "slow", &[]);
        let mut desktop = connect(vec![allowed("fake", PYTHON)]);
        let start = Instant::now();
        let snapshot = desktop.snapshot().unwrap();
        let taken = start.elapsed();
        println!("snapshot of a slow application took {taken:?}");
        assert!(taken < Duration::from_secs(6), "{taken:?}");
        assert!(snapshot.truncated);
    }

    #[test]
    #[ignore = "needs a display and a private session bus: run tests/run-live.sh"]
    fn hostile_trees_are_bounded() {
        let _serial = live();
        let fake = Fake::start(Path::new(PYTHON), "hostile", &[]);
        let mut desktop = connect(vec![allowed("fake", PYTHON)]);
        let start = Instant::now();
        let snapshot = desktop.snapshot().unwrap();
        let taken = start.elapsed();
        println!(
            "hostile snapshot: {taken:?}, {} elements",
            snapshot.elements.len()
        );
        assert!(taken < Duration::from_secs(7), "{taken:?}");
        assert!(snapshot.truncated);
        assert!(snapshot.elements.len() <= 600);
        for e in &snapshot.elements {
            assert!(e.label.chars().count() <= 200);
            assert!(e.value.as_ref().is_none_or(|v| v.chars().count() <= 2_000));
            assert!(e.depth <= 40);
        }
        // Replies of the wrong shape cost only the control concerned.
        for broken in ["weird state", "weird role", "weird name"] {
            assert!(!mentions(&snapshot, broken), "{broken}");
        }
        element(&snapshot, Role::Button, "weird children");
        assert!(
            element(&snapshot, Role::Button, "weird actions")
                .verbs
                .is_empty()
        );
        let count = |label: &str| {
            snapshot
                .elements
                .iter()
                .filter(|e| e.label == label)
                .count()
        };
        assert_eq!(count("cycle"), 1);
        assert_eq!(count("Hostile Window"), 1);
        assert!(
            snapshot
                .elements
                .iter()
                .any(|e| e.label.starts_with("xxx") && e.label.ends_with('…'))
        );
        let long = element(&snapshot, Role::Text, "long text");
        assert_eq!(long.value.map(|v| v.chars().count()), Some(2_000));
        assert!(mentions(&snapshot, "huge child 511"));
        assert!(!mentions(&snapshot, "huge child 512"));
        assert!(
            fake.calls_to("/huge")
                .iter()
                .all(|c| !c.contains("GetChildren"))
        );
    }

    #[test]
    #[ignore = "needs a display and a private session bus: run tests/run-live.sh"]
    fn a_very_large_application_leaves_room_for_the_next() {
        let _serial = live();
        let _wide = Fake::start(Path::new(PYTHON), "wide", &[]);
        let mut desktop = connect(vec![allowed("fake", PYTHON)]);
        let alone = desktop.snapshot().unwrap();
        assert!(alone.truncated);
        assert_eq!(alone.elements.len(), 600);
        assert_eq!(alone.elements.last().map(|e| e.id.as_str()), Some("e600"));

        let _basic = Fake::start(Path::new(PYTHON), "basic", &[]);
        let both = desktop.snapshot().unwrap();
        assert!(both.truncated);
        assert!(both.elements.len() <= 600);
        assert!(
            lookup(&both, Role::Button, "Ping").is_some(),
            "{}",
            dump(&both)
        );
    }

    #[test]
    #[ignore = "needs a display and a private session bus: run tests/run-live.sh"]
    fn a_replaced_executable_is_no_longer_trusted() {
        let _serial = live();
        let python = copied_python("replaced");
        let fake = Fake::start(&python, "victim", &[]);
        let app = allowed("victim", &python);
        let mut desktop = connect(vec![app]);
        let snapshot = snapshot_until(&mut desktop, |s| mentions(s, "VICTIM-SECRET"));
        let button = element(&snapshot, Role::Button, "VICTIM-SECRET");

        // A new file at the allowed path; the process still runs the old one.
        fs::remove_file(&python).unwrap();
        fs::copy(PYTHON, &python).unwrap();
        let heard = fake.calls().len();
        assert_stale(desktop.control(&button, Verb::Press), "application");
        assert!(desktop.snapshot().unwrap().elements.is_empty());
        assert_eq!(fake.calls().len(), heard);
    }
}
