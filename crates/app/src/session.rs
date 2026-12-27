//! Running tasks: put the configured desktop, model, terminal and audit log
//! around `run_task`.

use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use deskhand_core::PlannerError;
use deskhand_core::agent::{Finish, Limits, run_task};
use deskhand_core::policy::Policy;
use deskhand_desktop::AtspiDesktop;
use deskhand_planner::{ClaudeConfig, ClaudePlanner, Login, find_claude};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::flag;

use crate::audit::AuditLog;
use crate::commands::{config_dir, fail, state_dir};
use crate::config;
use crate::render::{guttered, indented};
use crate::terminal::{Terminal, Tty};
use crate::user::{self, MODEL_GUTTER, TerminalUser};
use crate::{exit, repl};

struct Session {
    policy: Policy,
    limits: Limits,
    desktop: AtspiDesktop,
    planner: ClaudePlanner,
    state_dir: PathBuf,
    stop: Arc<AtomicBool>,
}

/// Makes Ctrl+C, a hang-up or a termination request set `stop`. A second Ctrl+C
/// while it is still set exits at once, in case something does not respond.
pub fn watch_signals(stop: &Arc<AtomicBool>) -> std::io::Result<()> {
    // Registered first, so that it sees the flag as it was before this signal.
    flag::register_conditional_shutdown(SIGINT, i32::from(exit::STOPPED), Arc::clone(stop))?;
    for signal in [SIGINT, SIGTERM, SIGHUP] {
        flag::register(signal, Arc::clone(stop))?;
    }
    Ok(())
}

/// How Deskhand describes a sign-in that is not a subscription.
pub fn billed_warning(method: &str) -> String {
    let method = if method.is_empty() {
        "another method".to_owned()
    } else {
        format!("\"{method}\"")
    };
    format!(
        "Claude Code is signed in with {method}, not a Claude subscription. \
         Each step of a task may be billed to you per use."
    )
}

/// Deskhand uses whatever Claude Code is signed in with. Anything that is not a
/// subscription may cost money for every step, so it takes a yes.
fn check_login(
    login: Result<Login, PlannerError>,
    allow_billed: bool,
    terminal: Option<&mut dyn Terminal>,
    stop: &AtomicBool,
) -> Result<(), (u8, String)> {
    let stopped = (exit::STOPPED, "stopped".to_owned());
    if stop.load(Ordering::SeqCst) {
        return Err(stopped);
    }
    let method = match login {
        Ok(Login::Subscription) => return Ok(()),
        Ok(Login::Other(method)) => method,
        Ok(Login::SignedOut) => {
            return Err((
                exit::USAGE,
                "Claude Code is not signed in: run `claude` and use /login".to_owned(),
            ));
        }
        Err(e) => {
            return Err((
                exit::USAGE,
                format!("cannot tell how Claude Code is signed in: {e}"),
            ));
        }
    };
    if allow_billed {
        return Ok(());
    }
    let warning = billed_warning(&method);
    let no_terminal = || {
        (
            exit::USAGE,
            format!(
                "{warning}\nThere is no terminal to confirm this on. To accept it, set \
                 allow_billed_login = true under [claude] in the config."
            ),
        )
    };
    let terminal = terminal.ok_or_else(no_terminal)?;
    let text = indented("", &warning);
    terminal.write(&text).map_err(|_| no_terminal())?;
    match user::confirm(terminal, "Continue?", stop) {
        Some(true) => Ok(()),
        Some(false) => Err((exit::STOPPED, "not started".to_owned())),
        None => Err(stopped),
    }
}

/// Loads and connects everything a task needs. Errors carry the exit code.
/// The terminal is only used to confirm a sign-in that may cost money.
fn prepare(terminal: Option<&mut dyn Terminal>) -> Result<Session, u8> {
    let usage = |why: String| fail(exit::USAGE, &why);
    let dir = config_dir()?;
    let config = config::load(&dir).map_err(|e| usage(e.to_string()))?;
    config.require_apps().map_err(|e| usage(e.to_string()))?;
    let policy = Policy::new(config.apps.clone())
        .map_err(|e| usage(format!("{}: {e}", config.path.display())))?;
    if let Some(warning) = config.auto_approval_warning() {
        let _ = std::io::stderr().write_all(indented("", &warning).as_bytes());
    }

    let mut limits = Limits::default();
    if let Some(steps) = config.max_steps {
        limits.max_steps = usize::try_from(steps).unwrap_or(limits.max_steps);
    }

    let program = config.program.clone().or_else(find_claude).ok_or_else(|| {
        usage("the claude CLI was not found on PATH; install it or set [claude] program".to_owned())
    })?;
    let stop = Arc::new(AtomicBool::new(false));
    let claude = ClaudeConfig {
        program,
        model: config.model.clone(),
        effort: Some(config.effort.clone()),
        timeout: config.timeout,
    };
    let planner = ClaudePlanner::new(claude, Arc::clone(&stop))
        .map_err(|e| fail(exit::FAILED, &e.to_string()))?;
    // From here on Ctrl+C is noticed rather than killing us, which would leave
    // a running claude process behind.
    watch_signals(&stop).map_err(|e| fail(exit::FAILED, &format!("cannot handle signals: {e}")))?;
    check_login(planner.login(), config.allow_billed_login, terminal, &stop)
        .map_err(|(code, why)| fail(code, &why))?;

    let desktop = AtspiDesktop::connect(config.apps).map_err(|e| {
        fail(
            exit::FAILED,
            &format!("{e}\nRun `deskhand doctor` to find out why."),
        )
    })?;
    let state_dir = state_dir()?;
    if stop.load(Ordering::SeqCst) {
        return Err(exit::STOPPED);
    }
    Ok(Session {
        policy,
        limits,
        desktop,
        planner,
        state_dir,
        stop,
    })
}

impl Session {
    fn run_goal(
        &mut self,
        goal: &str,
        terminal: Option<&mut dyn Terminal>,
        out: &mut dyn Write,
    ) -> u8 {
        // Taking the log also takes the lock that allows one task at a time.
        let mut audit = match AuditLog::start(&self.state_dir) {
            Ok(audit) => audit,
            Err(e) => return fail(exit::FAILED, &e),
        };
        // Reborrowed one by one so that both borrows end with the task.
        let terminal = terminal.map(|terminal| &mut *terminal as &mut dyn Terminal);
        let mut user = TerminalUser::new(terminal, &mut *out, &self.stop);
        let finish = run_task(
            goal,
            &self.policy,
            &self.limits,
            &mut self.desktop,
            &mut self.planner,
            &mut user,
            &mut audit,
            &mut std::thread::sleep,
        );
        report(&finish, out)
    }
}

/// Says how a task ended and picks the exit code.
fn report(finish: &Finish, out: &mut dyn Write) -> u8 {
    let (text, code) = match finish {
        Finish::Done(summary) => (
            format!(
                "\nDone. The model's summary (its words, not verified):\n{}",
                guttered(MODEL_GUTTER, summary, 80)
            ),
            exit::DONE,
        ),
        Finish::Stopped => ("\nStopped.\n".to_owned(), exit::STOPPED),
        Finish::StepLimit => (
            "\nThe step limit was reached before the task was done.\n".to_owned(),
            exit::FAILED,
        ),
        Finish::Failed(why) => (
            format!("\nFailed:\n{}", guttered("  ", why, 80)),
            exit::FAILED,
        ),
    };
    let _ = out.write_all(text.as_bytes());
    let _ = out.flush();
    code
}

/// `deskhand run`. Without a terminal it still runs, but nothing that needs
/// approval can happen.
pub fn run(goal: &str, out: &mut dyn Write) -> u8 {
    let mut tty = Tty::open().ok();
    let mut session = match prepare(tty.as_mut().map(|t| t as &mut dyn Terminal)) {
        Ok(session) => session,
        Err(code) => return code,
    };
    session.run_goal(goal, tty.as_mut().map(|t| t as &mut dyn Terminal), out)
}

/// `deskhand` with no arguments.
pub fn interactive(out: &mut dyn Write) -> u8 {
    let tty = std::io::stdin()
        .is_terminal()
        .then(Tty::open)
        .and_then(Result::ok);
    let Some(mut tty) = tty else {
        return fail(
            exit::USAGE,
            "the interactive prompt needs a terminal; use: deskhand run \"<goal>\"",
        );
    };
    let mut session = match prepare(Some(&mut tty)) {
        Ok(session) => session,
        Err(code) => return code,
    };
    let names: Vec<&str> = session
        .policy
        .apps()
        .iter()
        .map(|a| a.name.as_str())
        .collect();
    let _ = writeln!(
        out,
        "Deskhand. Allowed applications: {}.\n\
         Type a goal, or `quit`. Ctrl+C stops the running task.",
        names.join(", ")
    );
    let stop = Arc::clone(&session.stop);
    repl::interactive(&mut tty, &stop, &mut |goal, terminal| {
        session.run_goal(goal, Some(terminal), out);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::testing::FakeTerminal;
    use deskhand_core::{
        Action, AllowedApp, Audit, AuditEvent, Desktop, DesktopError, Element, Handle, Plan,
        PlanRequest, Planner, PlannerError, Role, Snapshot, Verb,
    };

    #[test]
    fn exit_codes_and_attribution() {
        let cases = [
            (Finish::Done("it is 4".to_owned()), exit::DONE),
            (Finish::Stopped, exit::STOPPED),
            (Finish::StepLimit, exit::FAILED),
            (Finish::Failed("no".to_owned()), exit::FAILED),
        ];
        for (finish, code) in cases {
            let mut out = Vec::new();
            assert_eq!(report(&finish, &mut out), code, "{finish:?}");
            let text = String::from_utf8(out).unwrap();
            if let Finish::Done(_) = finish {
                assert!(text.contains("  model> it is 4"), "{text}");
            }
        }
    }

    fn login(
        login: Login,
        allow_billed: bool,
        terminal: Option<&mut FakeTerminal>,
    ) -> Result<(), u8> {
        check_login(
            Ok(login),
            allow_billed,
            terminal.map(|t| t as &mut dyn Terminal),
            &AtomicBool::new(false),
        )
        .map_err(|(code, _)| code)
    }

    #[test]
    fn a_subscription_starts_without_a_word() {
        let mut terminal = FakeTerminal::default();
        assert_eq!(
            login(Login::Subscription, false, Some(&mut terminal)),
            Ok(())
        );
        assert!(terminal.events.is_empty());
        assert_eq!(login(Login::Subscription, false, None), Ok(()));
    }

    #[test]
    fn a_billed_sign_in_needs_a_yes_or_the_config() {
        let other = || Login::Other("api_key".to_owned());
        assert_eq!(login(other(), false, None), Err(exit::USAGE));
        assert_eq!(login(other(), true, None), Ok(()));

        let mut terminal = FakeTerminal::typing(&["y"]);
        assert_eq!(login(other(), false, Some(&mut terminal)), Ok(()));
        let asked = terminal.output();
        assert!(asked.contains("billed"), "{asked}");
        assert!(asked.contains("\"api_key\""), "{asked}");
        assert!(asked.contains("[y/N]"), "{asked}");

        for answer in ["", "n", "Y", "sure"] {
            let mut terminal = FakeTerminal::typing(&[answer]);
            let result = login(other(), false, Some(&mut terminal));
            assert_eq!(result, Err(exit::STOPPED), "{answer:?}");
        }
        let mut closed = FakeTerminal::default();
        assert_eq!(login(other(), false, Some(&mut closed)), Err(exit::STOPPED));
    }

    #[test]
    fn signed_out_or_unknown_does_not_start() {
        let mut terminal = FakeTerminal::typing(&["y"]);
        assert_eq!(
            login(Login::SignedOut, true, Some(&mut terminal)),
            Err(exit::USAGE)
        );
        let stop = AtomicBool::new(false);
        let failed = Err(PlannerError::Timeout);
        let result = check_login(failed, true, Some(&mut terminal), &stop);
        assert_eq!(result.unwrap_err().0, exit::USAGE);
        assert_eq!(terminal.reads(), 0);

        stop.store(true, Ordering::SeqCst);
        let result = check_login(Ok(Login::Subscription), true, None, &stop);
        assert_eq!(result.unwrap_err().0, exit::STOPPED);
    }

    /// One Ctrl+C asks; a second one, while the first is unheeded, exits.
    #[test]
    fn a_second_ctrl_c_exits_at_once() {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};

        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "session::tests::deaf_child"])
            .args(["--ignored", "--nocapture"])
            .env("DESKHAND_DEAF_CHILD", "1")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let pid = rustix::process::Pid::from_child(&child);
        for marker in ["listening", "noticed"] {
            assert!(lines.any(|l| l.unwrap().ends_with(marker)), "{marker}");
            rustix::process::kill_process(pid, rustix::process::Signal::INT).unwrap();
        }
        assert_eq!(child.wait().unwrap().code(), Some(i32::from(exit::STOPPED)));
    }

    /// Notes the stop request and then does not act on it.
    #[test]
    #[ignore = "run by a_second_ctrl_c_exits_at_once"]
    fn deaf_child() {
        if std::env::var_os("DESKHAND_DEAF_CHILD").is_none() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        watch_signals(&stop).unwrap();
        let say = |text: &str| {
            let mut out = std::io::stdout();
            writeln!(out, "{text}").unwrap();
            out.flush().unwrap();
        };
        say("listening");
        let mut noticed = false;
        for _ in 0..1_000 {
            if !noticed && stop.load(Ordering::SeqCst) {
                noticed = true;
                say("noticed");
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    struct OneField {
        written: Vec<String>,
    }

    impl Desktop for OneField {
        fn snapshot(&mut self) -> Result<Snapshot, DesktopError> {
            let field = Element {
                id: "e1".to_owned(),
                app: "notes".to_owned(),
                role: Role::Text,
                label: "Body".to_owned(),
                value: Some(String::new()),
                verbs: Vec::new(),
                editable: true,
                enabled: true,
                focused: false,
                checked: None,
                depth: 1,
                window: "Notes".to_owned(),
                handle: Handle {
                    bus_name: ":1.1".to_owned(),
                    path: "/e1".to_owned(),
                },
            };
            Ok(Snapshot {
                elements: vec![field],
                truncated: false,
            })
        }
        fn control(&mut self, _: &Element, _: Verb) -> Result<(), DesktopError> {
            Ok(())
        }
        fn set_text(&mut self, _: &Element, text: &str) -> Result<(), DesktopError> {
            self.written.push(text.to_owned());
            Ok(())
        }
        fn launch(&mut self, _: &AllowedApp) -> Result<(), DesktopError> {
            Ok(())
        }
        fn open_url(&mut self, _: &str) -> Result<(), DesktopError> {
            Ok(())
        }
    }

    struct Script(Vec<Plan>);

    impl Planner for Script {
        fn plan(&mut self, _: &PlanRequest) -> Result<Plan, PlannerError> {
            Ok(self.0.remove(0))
        }
    }

    struct Memory(Vec<AuditEvent>);

    impl Audit for Memory {
        fn record(&mut self, event: &AuditEvent) -> Result<(), String> {
            self.0.push(event.clone());
            Ok(())
        }
    }

    /// Core escapes what it shows; escaping it again would misstate the text.
    #[test]
    fn text_from_core_is_shown_without_escaping_it_twice() {
        let typed = "one\ntwo \\ three\u{202e}";
        let plan = |action| Plan {
            note: "first\nsecond".to_owned(),
            actions: vec![action],
        };
        let mut planner = Script(vec![
            plan(Action::SetText {
                element: "e1".to_owned(),
                text: typed.to_owned(),
            }),
            plan(Action::Done {
                summary: "line\nnext".to_owned(),
            }),
        ]);
        let policy = Policy::new(vec![AllowedApp {
            name: "notes".to_owned(),
            exe: "/opt/notes".into(),
            launch: vec!["/opt/notes".to_owned()],
            auto_press: Vec::new(),
            auto_text: false,
        }])
        .unwrap();
        let mut desktop = OneField {
            written: Vec::new(),
        };
        let mut terminal = FakeTerminal::typing(&["y"]);
        let mut progress = Vec::new();
        let stop = AtomicBool::new(false);
        let finish = run_task(
            "write it",
            &policy,
            &Limits::default(),
            &mut desktop,
            &mut planner,
            &mut TerminalUser::new(Some(&mut terminal), &mut progress, &stop),
            &mut Memory(Vec::new()),
            &mut |_| {},
        );
        assert_eq!(desktop.written, [typed]);
        report(&finish, &mut progress);

        // Screen text with the margins and wrapping taken out again.
        let unwrapped = |text: &str| {
            text.lines()
                .map(|l| {
                    ["  | ", "  model> ", "  "]
                        .iter()
                        .find_map(|margin| l.strip_prefix(margin))
                        .unwrap_or(l)
                })
                .collect::<String>()
        };
        let asked = unwrapped(&terminal.output());
        assert!(asked.contains(r#""one\ntwo \\ three\u{202e}""#), "{asked}");
        let shown = unwrapped(&String::from_utf8(progress).unwrap());
        assert!(shown.contains(r"(note) first\nsecond"), "{shown}");
        assert!(shown.contains(r"line\nnext"), "{shown}");
        for text in [asked, shown] {
            assert!(!text.contains(r"\\n"), "{text}");
            assert!(!text.contains('\u{202e}'), "{text}");
        }
    }
}
