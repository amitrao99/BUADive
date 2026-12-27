use std::cell::Cell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;

use super::*;
use crate::sanitize::testing::Rng;
use crate::types::{AllowedApp, Element, Handle, Role, StepRecord};

type Flag = Rc<Cell<bool>>;

#[derive(Default)]
struct FakeDesktop {
    snapshot: Snapshot,
    calls: Vec<String>,
    targets: Vec<Element>,
    /// Results of the coming operations; success when empty.
    errors: VecDeque<Option<DesktopError>>,
    broken: bool,
    /// Nothing is on screen for this many looks.
    empty_looks: usize,
    looks: usize,
    /// Raised when an operation runs.
    raise_on_call: Option<Flag>,
}

impl FakeDesktop {
    fn act(&mut self, call: String) -> Result<(), DesktopError> {
        self.calls.push(call);
        if let Some(flag) = &self.raise_on_call {
            flag.set(true);
        }
        match self.errors.pop_front().flatten() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

impl Desktop for FakeDesktop {
    fn snapshot(&mut self) -> Result<Snapshot, DesktopError> {
        if self.broken {
            return Err(DesktopError::Unavailable("no bus\x1b[2J".into()));
        }
        self.looks += 1;
        if self.looks <= self.empty_looks {
            return Ok(Snapshot::default());
        }
        Ok(self.snapshot.clone())
    }

    fn control(&mut self, expected: &Element, verb: Verb) -> Result<(), DesktopError> {
        self.targets.push(expected.clone());
        self.act(format!("control {} {verb:?}", expected.label))
    }

    fn set_text(&mut self, expected: &Element, text: &str) -> Result<(), DesktopError> {
        self.targets.push(expected.clone());
        self.act(format!("set_text {} {text}", expected.label))
    }

    fn launch(&mut self, app: &AllowedApp) -> Result<(), DesktopError> {
        self.act(format!("launch {}", app.name))
    }

    fn open_url(&mut self, url: &str) -> Result<(), DesktopError> {
        self.act(format!("open {url}"))
    }
}

#[derive(Default)]
struct FakePlanner {
    replies: VecDeque<Result<Plan, PlannerError>>,
    requests: Vec<PlanRequest>,
    raise_on_call: Option<Flag>,
}

impl Planner for FakePlanner {
    fn plan(&mut self, request: &PlanRequest) -> Result<Plan, PlannerError> {
        self.requests.push(request.clone());
        if let Some(flag) = &self.raise_on_call {
            flag.set(true);
        }
        self.replies
            .pop_front()
            .unwrap_or_else(|| Err(PlannerError::Other("script over".into())))
    }
}

#[derive(Default)]
struct FakeUser {
    approvals: VecDeque<Approval>,
    answers: VecDeque<Option<String>>,
    asked: Vec<ApprovalRequest>,
    questions: Vec<String>,
    shown: Vec<String>,
    stop: Flag,
    stop_while_approving: bool,
}

impl User for FakeUser {
    fn approve(&mut self, request: &ApprovalRequest) -> Approval {
        self.asked.push(request.clone());
        if self.stop_while_approving {
            self.stop.set(true);
        }
        self.approvals.pop_front().unwrap_or(Approval::Deny)
    }

    fn ask(&mut self, question: &str) -> Option<String> {
        self.questions.push(question.to_owned());
        self.answers.pop_front().flatten()
    }

    fn show(&mut self, message: &str) {
        self.shown.push(message.to_owned());
    }

    fn show_model_note(&mut self, note: &str) {
        self.shown.push(format!("note: {note}"));
    }

    fn stop_requested(&self) -> bool {
        self.stop.get()
    }
}

#[derive(Default)]
struct FakeAudit {
    events: Vec<AuditEvent>,
    /// Index of the first record that cannot be written.
    fail_at: Option<usize>,
}

impl Audit for FakeAudit {
    fn record(&mut self, event: &AuditEvent) -> Result<(), String> {
        if self.fail_at.is_some_and(|n| self.events.len() >= n) {
            return Err("disk full".into());
        }
        self.events.push(event.clone());
        Ok(())
    }
}

fn element(id: &str, role: Role, label: &str) -> Element {
    Element {
        id: id.into(),
        app: "calc".into(),
        role,
        label: label.into(),
        value: None,
        verbs: vec![Verb::Press, Verb::ShowMenu],
        editable: role == Role::Text,
        enabled: true,
        focused: false,
        checked: None,
        depth: 1,
        window: "Main".into(),
        handle: Handle {
            bus_name: ":1.1".into(),
            path: format!("/e/{id}"),
        },
    }
}

fn screen() -> Snapshot {
    Snapshot {
        elements: vec![
            element("e1", Role::Button, "7"),
            element("e2", Role::Button, "Send"),
            element("e3", Role::Text, "Body"),
            element("e4", Role::Secret, "Password"),
            element("e5", Role::Button, "Item"),
            element("e6", Role::Label, "Total"),
        ],
        truncated: false,
    }
}

fn policy() -> Policy {
    Policy::new(vec![AllowedApp {
        name: "calc".into(),
        exe: PathBuf::from("/usr/bin/kcalc"),
        launch: vec!["/usr/bin/kcalc".into()],
        auto_press: vec!["7".into()],
        auto_text: false,
    }])
    .unwrap()
}

fn press(id: &str) -> Action {
    Action::Control {
        element: id.into(),
        verb: Verb::Press,
    }
}

fn set(id: &str, text: &str) -> Action {
    Action::SetText {
        element: id.into(),
        text: text.into(),
    }
}

fn done() -> Action {
    Action::Done {
        summary: "finished".into(),
    }
}

fn wait() -> Action {
    Action::Wait { ms: 10 }
}

fn ask(question: &str) -> Action {
    Action::Ask {
        question: question.into(),
    }
}

fn plan(actions: Vec<Action>) -> Result<Plan, PlannerError> {
    Ok(Plan {
        note: String::new(),
        actions,
    })
}

struct World {
    policy: Policy,
    limits: Limits,
    desktop: FakeDesktop,
    planner: FakePlanner,
    user: FakeUser,
    audit: FakeAudit,
    slept: Vec<Duration>,
    goal: String,
    /// Raise the stop flag after this many sleeps.
    stop_after_sleeps: Option<usize>,
}

impl World {
    fn new(replies: Vec<Result<Plan, PlannerError>>) -> Self {
        Self {
            policy: policy(),
            limits: Limits::default(),
            desktop: FakeDesktop {
                snapshot: screen(),
                ..FakeDesktop::default()
            },
            planner: FakePlanner {
                replies: replies.into(),
                ..FakePlanner::default()
            },
            user: FakeUser::default(),
            audit: FakeAudit::default(),
            slept: Vec::new(),
            goal: "add numbers".into(),
            stop_after_sleeps: None,
        }
    }

    fn approving(mut self, approvals: &[Approval]) -> Self {
        self.user.approvals = approvals.iter().copied().collect();
        self
    }

    fn run(&mut self) -> Finish {
        let slept = &mut self.slept;
        let stop = self.user.stop.clone();
        let stop_after = self.stop_after_sleeps;
        let mut sleep = |d| {
            slept.push(d);
            if stop_after == Some(slept.len()) {
                stop.set(true);
            }
        };
        run_task(
            &self.goal,
            &self.policy,
            &self.limits,
            &mut self.desktop,
            &mut self.planner,
            &mut self.user,
            &mut self.audit,
            &mut sleep,
        )
    }

    fn history(&self) -> &[StepRecord] {
        &self.planner.requests.last().unwrap().history
    }

    fn remembered(&self, text: &str) -> bool {
        self.history()
            .iter()
            .any(|r| r.action.contains(text) || r.outcome.contains(text))
    }

    fn audited(&self) -> String {
        format!("{:?}", self.audit.events)
    }
}

fn finished() -> Finish {
    Finish::Done("finished".into())
}

#[test]
fn a_simple_task_is_recorded_in_order() {
    let mut world = World::new(vec![plan(vec![press("e1"), done()])]);
    assert_eq!(world.run(), finished());
    assert_eq!(world.desktop.calls, ["control 7 Press"]);
    assert!(world.user.asked.is_empty());
    let kinds: Vec<&str> = world
        .audit
        .events
        .iter()
        .map(|e| match e {
            AuditEvent::TaskStarted { .. } => "start",
            AuditEvent::Decision { .. } => "decision",
            AuditEvent::Approval { .. } => "approval",
            AuditEvent::Executing { .. } => "executing",
            AuditEvent::Outcome { .. } => "outcome",
            AuditEvent::TaskFinished { .. } => "finish",
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "start",
            "decision",
            "executing",
            "outcome",
            "decision",
            "finish"
        ]
    );
}

#[test]
fn approval_is_asked_with_a_full_description() {
    let text = "line one\nline \"two\"\u{202e} with token ghp_16C7e42F292c6912";
    let mut world =
        World::new(vec![plan(vec![set("e3", text), done()])]).approving(&[Approval::Once]);
    assert_eq!(world.run(), finished());
    let request = &world.user.asked[0];
    assert!(!request.may_remember);
    assert!(
        request
            .description
            .ends_with("\"line one\\nline \\\"two\\\"\\u{202e} with token ghp_16C7e42F292c6912\""),
        "{}",
        request.description
    );
    assert!(request.description.contains("\"Body\""));
    assert!(request.description.contains("\"Main\""));
    // The desktop gets exactly what was approved.
    assert_eq!(world.desktop.calls, [format!("set_text Body {text}")]);
    // Neither the record nor anything printed for it keeps the text.
    for secret in ["line one", "two", "ghp_"] {
        assert!(!world.audited().contains(secret), "{secret}");
    }
    assert!(world.audited().contains("characters"));
}

#[test]
fn a_declined_action_drops_the_batch_and_is_not_asked_again() {
    let mut world = World::new(vec![
        plan(vec![press("e2"), press("e1"), done()]),
        plan(vec![press("e2"), done()]),
        plan(vec![done()]),
    ])
    .approving(&[Approval::Deny, Approval::Once]);
    assert_eq!(world.run(), finished());
    assert!(world.desktop.calls.is_empty());
    assert_eq!(world.user.asked.len(), 1);
    assert!(world.remembered("the user declined"));
    assert!(world.remembered("already declined"));
    assert!(world.remembered("later actions"));
}

#[test]
fn declining_text_covers_only_that_text() {
    let mut world = World::new(vec![
        plan(vec![set("e3", "a")]),
        plan(vec![set("e3", "a")]),
        plan(vec![set("e3", "b"), done()]),
    ])
    .approving(&[Approval::Deny, Approval::Once]);
    assert_eq!(world.run(), finished());
    assert_eq!(world.user.asked.len(), 2);
    assert_eq!(world.desktop.calls, ["set_text Body b"]);
}

#[test]
fn a_session_grant_matches_the_same_control_only() {
    let mut world = World::new(vec![
        plan(vec![press("e5"), press("e5")]),
        plan(vec![press("e5")]),
        plan(vec![press("e5"), done()]),
    ])
    .approving(&[Approval::Session, Approval::Once]);
    let reply = world.planner.replies.pop_back().unwrap();
    assert!(matches!(world.run(), Finish::Failed(_)));
    assert_eq!(world.user.asked.len(), 1);
    assert_eq!(world.desktop.calls.len(), 3);
    assert!(world.audited().contains("allowed for this session earlier"));

    // The same label in another window is a different control.
    let mut other = World::new(vec![plan(vec![press("e5")]), reply])
        .approving(&[Approval::Session, Approval::Once]);
    let mut moved = screen();
    moved.elements[4].window = "Other".into();
    let mut desktop = Changing {
        screens: VecDeque::from([screen(), moved]),
        inner: FakeDesktop::default(),
    };
    let end = run_task(
        "g",
        &other.policy,
        &other.limits,
        &mut desktop,
        &mut other.planner,
        &mut other.user,
        &mut other.audit,
        &mut |_| {},
    );
    assert_eq!(end, finished());
    assert_eq!(other.user.asked.len(), 2);
}

/// A desktop that shows a different screen at each look.
struct Changing {
    screens: VecDeque<Snapshot>,
    inner: FakeDesktop,
}

impl Desktop for Changing {
    fn snapshot(&mut self) -> Result<Snapshot, DesktopError> {
        Ok(self.screens.pop_front().unwrap_or_default())
    }
    fn control(&mut self, expected: &Element, verb: Verb) -> Result<(), DesktopError> {
        self.inner.control(expected, verb)
    }
    fn set_text(&mut self, expected: &Element, text: &str) -> Result<(), DesktopError> {
        self.inner.set_text(expected, text)
    }
    fn launch(&mut self, app: &AllowedApp) -> Result<(), DesktopError> {
        self.inner.launch(app)
    }
    fn open_url(&mut self, url: &str) -> Result<(), DesktopError> {
        self.inner.open_url(url)
    }
}

#[test]
fn session_is_not_remembered_when_it_was_not_offered() {
    let mut world = World::new(vec![
        plan(vec![press("e2"), press("e2")]),
        plan(vec![done()]),
    ])
    .approving(&[Approval::Session, Approval::Session]);
    assert_eq!(world.run(), finished());
    assert_eq!(world.user.asked.len(), 2);
    assert!(world.user.asked.iter().all(|r| !r.may_remember));
}

#[test]
fn controls_that_read_the_same_are_told_apart() {
    let mut snapshot = screen();
    snapshot.elements.push(element("e7", Role::Button, "Send"));
    let mut world =
        World::new(vec![plan(vec![press("e7")]), plan(vec![done()])]).approving(&[Approval::Once]);
    world.desktop.snapshot = snapshot;
    assert_eq!(world.run(), finished());
    let shown = &world.user.asked[0].description;
    assert!(shown.contains("number 2 of 2"), "{shown}");
    assert_eq!(world.desktop.targets[0].id, "e7");
}

#[test]
fn stop_at_the_prompt_ends_the_task() {
    let mut world =
        World::new(vec![plan(vec![press("e2"), press("e1")])]).approving(&[Approval::Stop]);
    assert_eq!(world.run(), Finish::Stopped);
    assert!(world.desktop.calls.is_empty());
    assert!(matches!(
        world.audit.events.last(),
        Some(AuditEvent::TaskFinished { outcome }) if outcome == "stopped by the user"
    ));
}

#[test]
fn a_stop_request_wins_over_an_approval() {
    let mut world = World::new(vec![plan(vec![press("e2")])]).approving(&[Approval::Once]);
    world.user.stop_while_approving = true;
    assert_eq!(world.run(), Finish::Stopped);
    assert!(world.desktop.calls.is_empty());
}

#[test]
fn stop_during_a_batch_runs_nothing_more() {
    let mut world = World::new(vec![plan(vec![press("e1"), press("e1"), done()])]);
    world.desktop.raise_on_call = Some(world.user.stop.clone());
    assert_eq!(world.run(), Finish::Stopped);
    assert_eq!(world.desktop.calls.len(), 1);
    assert!(world.audited().contains("Outcome"));
}

#[test]
fn stop_is_noticed_during_planning_and_before_it() {
    let mut world = World::new(vec![plan(vec![press("e1")])]);
    world.planner.raise_on_call = Some(world.user.stop.clone());
    assert_eq!(world.run(), Finish::Stopped);
    assert!(world.desktop.calls.is_empty());

    let mut early = World::new(vec![plan(vec![press("e1")])]);
    early.user.stop.set(true);
    assert_eq!(early.run(), Finish::Stopped);
    assert!(early.planner.requests.is_empty());
}

#[test]
fn waiting_stays_responsive() {
    let mut world = World::new(vec![plan(vec![Action::Wait { ms: 5_000 }, done()])]);
    world.stop_after_sleeps = Some(3);
    assert_eq!(world.run(), Finish::Stopped);
    assert_eq!(world.slept.len(), 3);
    assert!(world.slept.iter().all(|d| d.as_millis() <= 100));

    let mut settle = World::new(vec![plan(vec![press("e1")]), plan(vec![done()])]);
    assert_eq!(settle.run(), finished());
    let total: Duration = settle.slept.iter().sum();
    assert_eq!(total, Duration::from_millis(300));
}

#[test]
fn nothing_runs_unrecorded() {
    let script = || {
        vec![
            plan(vec![press("e1"), press("e2"), set("e3", "x"), ask("why?")]),
            plan(vec![done()]),
        ]
    };
    let build = || {
        let mut world = World::new(script()).approving(&[Approval::Once, Approval::Once]);
        world.user.answers = VecDeque::from([Some("because".into())]);
        world
    };
    let mut whole = build();
    assert_eq!(whole.run(), finished());
    let total = whole.audit.events.len();
    for fail_at in 0..total {
        let mut world = build();
        world.audit.fail_at = Some(fail_at);
        let end = world.run();
        assert!(
            matches!(&end, Finish::Failed(m) if m.contains("audit")),
            "{fail_at}: {end:?}"
        );
        let announced = world
            .audit
            .events
            .iter()
            .filter(|e| matches!(e, AuditEvent::Executing { .. }))
            .count();
        let ran = world.desktop.calls.len() + world.user.questions.len();
        assert!(ran <= announced, "{fail_at}: {ran} > {announced}");
        if fail_at == 0 {
            assert!(world.planner.requests.is_empty());
        }
    }
}

#[test]
fn a_stale_control_drops_the_rest() {
    let mut world = World::new(vec![
        plan(vec![press("e1"), press("e1"), done()]),
        plan(vec![done()]),
    ]);
    world.desktop.errors = VecDeque::from([Some(DesktopError::Stale("label changed".into()))]);
    assert_eq!(world.run(), finished());
    assert_eq!(world.desktop.calls.len(), 1);
    assert!(world.remembered("label changed"));
    assert_eq!(world.planner.requests.len(), 2);
}

#[test]
fn errors_about_typed_text_do_not_quote_it() {
    let mut world = World::new(vec![plan(vec![set("e3", "my diary")]), plan(vec![done()])])
        .approving(&[Approval::Once]);
    world.desktop.errors =
        VecDeque::from([Some(DesktopError::Other("cannot write 'my diary'".into()))]);
    assert_eq!(world.run(), finished());
    assert!(!world.audited().contains("my diary"));
    assert!(!format!("{:?}", world.history()).contains("my diary"));
}

#[test]
fn some_actions_end_the_batch() {
    for first in [
        Action::Launch { app: "calc".into() },
        Action::OpenUrl {
            url: "https://example.com".into(),
        },
        Action::Control {
            element: "e1".into(),
            verb: Verb::ShowMenu,
        },
        ask("which?"),
    ] {
        let premature = Action::Done {
            summary: "too early".into(),
        };
        let mut world = World::new(vec![
            plan(vec![first.clone(), premature]),
            plan(vec![done()]),
        ])
        .approving(&[Approval::Once]);
        world.user.answers = VecDeque::from([Some("this".into())]);
        assert_eq!(world.run(), finished(), "{first:?}");
    }
}

#[test]
fn a_hostile_planner_gets_nowhere() {
    let attempts = [
        press("e4"),
        set("e4", "x"),
        set("e6", "x"),
        press("e99"),
        press("../../etc/passwd"),
        Action::Control {
            element: "e1".into(),
            verb: Verb::Increase,
        },
        Action::Launch { app: "bash".into() },
        Action::Launch {
            app: "/bin/sh".into(),
        },
        Action::OpenUrl {
            url: "file:///etc/shadow".into(),
        },
        Action::OpenUrl {
            url: "http://example.com".into(),
        },
        Action::OpenUrl {
            url: "https://127.0.0.1".into(),
        },
        Action::OpenUrl {
            url: "https://a@example.com".into(),
        },
    ];
    for attempt in attempts {
        let mut world = World::new(vec![
            plan(vec![attempt.clone(), done()]),
            plan(vec![attempt.clone(), done()]),
            plan(vec![attempt.clone(), done()]),
            plan(vec![done()]),
        ]);
        let end = world.run();
        assert!(matches!(end, Finish::Failed(_)), "{attempt:?}: {end:?}");
        assert!(world.desktop.calls.is_empty(), "{attempt:?}");
        assert!(world.user.asked.is_empty(), "{attempt:?}");
        assert_eq!(world.planner.requests.len(), 3, "{attempt:?}");
        assert!(world.remembered("refused by the safety policy"));
    }
}

#[test]
fn hostile_strings_are_shown_harmlessly() {
    let evil = "\x1b[2J\r\n\u{202e}\u{200b}\"";
    let mut snapshot = screen();
    snapshot.elements[1].label = evil.into();
    snapshot.elements[1].window = evil.into();
    let mut world = World::new(vec![
        Ok(Plan {
            note: evil.into(),
            actions: vec![press("e2"), ask(evil)],
        }),
        plan(vec![Action::Done {
            summary: evil.into(),
        }]),
    ])
    .approving(&[Approval::Once]);
    world.desktop.snapshot = snapshot;
    world.user.answers = VecDeque::from([Some("no".into())]);
    let end = world.run();
    let Finish::Done(summary) = end else {
        panic!("{end:?}");
    };
    let mut printed = world.user.shown.clone();
    printed.push(summary);
    printed.extend(world.user.questions.clone());
    printed.extend(world.user.asked.iter().map(|r| r.description.clone()));
    for text in printed {
        assert!(
            !text.chars().any(crate::sanitize::is_hidden),
            "{text:?} is not safe"
        );
    }
    assert_eq!(world.desktop.targets[0].label, evil);
}

#[test]
fn failures_are_printable() {
    let mut world = World::new(vec![]);
    world.desktop.broken = true;
    let Finish::Failed(message) = world.run() else {
        panic!();
    };
    assert!(!message.contains('\x1b'), "{message:?}");
}

#[test]
fn secrets_do_not_reach_the_planner_but_the_approval_is_exact() {
    let key = "ghp_16C7e42F292c6912E7710c838347Ae178B4a";
    let mut snapshot = screen();
    snapshot.elements[1].label = format!("Revoke {key}");
    snapshot.elements[2].value = Some(format!("token {key}"));
    snapshot.elements[3].value = Some("hunter2".into());
    let mut stranger = element("e7", Role::Label, "another program");
    stranger.app = "bank".into();
    snapshot.elements.push(stranger);
    let mut world =
        World::new(vec![plan(vec![press("e2")]), plan(vec![done()])]).approving(&[Approval::Once]);
    world.goal = "use password: hunter2".into();
    world.desktop.snapshot = snapshot;
    assert_eq!(world.run(), finished());
    let sent = format!("{:?}", world.planner.requests);
    for secret in [key, "hunter2", "another program"] {
        assert!(!sent.contains(secret), "{secret}");
        assert!(!world.audited().contains(secret), "{secret}");
    }
    assert!(world.user.asked[0].description.contains(key));
    assert_eq!(world.desktop.targets[0].label, format!("Revoke {key}"));
}

#[test]
fn answers_are_remembered_as_the_users_and_redacted() {
    let mut world = World::new(vec![plan(vec![ask("Which file?")]), plan(vec![done()])]);
    world.user.answers = VecDeque::from([Some("notes, password: hunter2".into())]);
    assert_eq!(world.run(), finished());
    assert!(world.remembered("the user answered: notes, password: [redacted]"));
    assert!(!world.audited().contains("notes"));
    assert!(!world.audited().contains("Which file"));
}

#[test]
fn an_unanswered_question_is_not_repeated() {
    let mut world = World::new(vec![
        plan(vec![ask("Which?")]),
        plan(vec![ask("Which?")]),
        plan(vec![ask("Which?")]),
    ]);
    assert!(matches!(world.run(), Finish::Failed(_)));
    assert_eq!(world.user.questions.len(), 1);
}

#[test]
fn invalid_replies_are_retried_a_few_times() {
    let bad = || Err(PlannerError::Invalid("not json password: hunter2".into()));
    let mut world = World::new(vec![bad(), bad(), bad(), plan(vec![done()])]);
    assert!(matches!(world.run(), Finish::Failed(_)));
    assert_eq!(world.planner.requests.len(), 3);
    assert!(world.remembered("not json"));
    assert!(!world.remembered("hunter2"));
    assert!(!world.audited().contains("not json"));

    let mut recovering = World::new(vec![
        bad(),
        bad(),
        plan(vec![press("e1")]),
        bad(),
        bad(),
        plan(vec![done()]),
    ]);
    assert_eq!(recovering.run(), finished());
}

#[test]
fn the_contract_limits_are_enforced() {
    let long = "a".repeat(crate::types::MAX_TEXT_CHARS + 1);
    for actions in [
        vec![],
        vec![press("e1"); MAX_ACTIONS_PER_PLAN + 1],
        vec![Action::Wait {
            ms: MAX_WAIT_MS + 1,
        }],
        vec![press("e1"), set("e3", &long)],
        vec![ask(&long)],
        vec![Action::Done {
            summary: long.clone(),
        }],
    ] {
        let mut world = World::new(vec![plan(actions), plan(vec![done()])]);
        assert_eq!(world.run(), finished());
        assert!(world.desktop.calls.is_empty());
        assert!(world.remembered("not valid"));
    }
}

#[test]
fn planner_errors_end_the_task() {
    for error in [
        PlannerError::Auth("x".into()),
        PlannerError::Limit("x".into()),
        PlannerError::Refused("said my diary".into()),
        PlannerError::Timeout,
        PlannerError::Other("\x1b[1m".into()),
    ] {
        let mut world = World::new(vec![Err(error)]);
        let Finish::Failed(message) = world.run() else {
            panic!();
        };
        assert!(!message.contains('\x1b'));
        assert!(!world.audited().contains("diary"));
        assert_eq!(world.planner.requests.len(), 1);
    }
}

#[test]
fn waiting_is_not_progress() {
    let mut world = World::new(vec![
        plan(vec![wait()]),
        plan(vec![wait()]),
        plan(vec![wait()]),
        plan(vec![done()]),
    ]);
    assert!(matches!(world.run(), Finish::Failed(m) if m.contains("no action")));

    let mut mixed = World::new(vec![
        plan(vec![wait()]),
        plan(vec![wait()]),
        plan(vec![press("e1")]),
        plan(vec![wait()]),
        plan(vec![wait()]),
        plan(vec![done()]),
    ]);
    assert_eq!(mixed.run(), finished());
}

#[test]
fn steps_and_history_are_bounded() {
    let mut world = World::new((0..60).map(|_| plan(vec![press("e1")])).collect());
    world.limits.max_steps = 50;
    assert_eq!(world.run(), Finish::StepLimit);
    assert_eq!(world.planner.requests.len(), 50);
    assert_eq!(world.history().len(), 40);
    let limits = Limits::default();
    assert_eq!(
        (
            limits.max_steps,
            limits.max_invalid_replies,
            limits.settle_ms
        ),
        (40, 2, 300)
    );
}

/// Each operation on the desktop must follow a record saying it may run.
fn assert_every_run_was_sanctioned(events: &[AuditEvent]) {
    let mut sanctioned = false;
    for event in events {
        match event {
            AuditEvent::Decision { decision, .. } => sanctioned = decision == "allow",
            AuditEvent::Approval { answer, .. } => {
                sanctioned = ["once", "session", "allowed for this session earlier"]
                    .contains(&answer.as_str());
            }
            AuditEvent::Executing { action } => {
                assert!(sanctioned, "{action} ran without permission");
                sanctioned = false;
            }
            _ => {}
        }
    }
}

#[test]
fn random_plans_never_bypass_the_policy() {
    let mut rng = Rng::new(5);
    let ids = ["e1", "e2", "e3", "e4", "e5", "e6", "e7"];
    let words = [
        "calc",
        "sh",
        "https://example.com",
        "http://x.test",
        "hello",
        "",
    ];
    for _ in 0..1_500 {
        let replies: Vec<_> = (0..rng.below(8))
            .map(|_| {
                if rng.chance(8) {
                    return Err(PlannerError::Invalid("?".into()));
                }
                let actions = (0..rng.below(14))
                    .map(|_| {
                        let id = (*rng.pick(&ids)).to_owned();
                        let word = (*rng.pick(&words)).to_owned();
                        match rng.below(8) {
                            0 | 1 => Action::Control {
                                element: id,
                                verb: *rng.pick(&[Verb::Press, Verb::ShowMenu, Verb::Decrease]),
                            },
                            2 => Action::SetText {
                                element: id,
                                text: word,
                            },
                            3 => Action::Launch { app: word },
                            4 => Action::OpenUrl { url: word },
                            5 => wait(),
                            6 => ask(&word),
                            _ => done(),
                        }
                    })
                    .collect();
                plan(actions)
            })
            .collect();
        let approvals: Vec<Approval> = (0..20)
            .map(|_| {
                *rng.pick(&[
                    Approval::Once,
                    Approval::Once,
                    Approval::Session,
                    Approval::Deny,
                    Approval::Stop,
                ])
            })
            .collect();
        let mut world = World::new(replies).approving(&approvals);
        if rng.chance(5) {
            world.audit.fail_at = Some(rng.below(30));
        }
        if rng.chance(5) {
            world.stop_after_sleeps = Some(rng.below(10));
        }
        world.desktop.errors = (0..10)
            .map(|_| rng.chance(4).then(|| DesktopError::Stale("gone".into())))
            .collect();
        world.run();

        assert_every_run_was_sanctioned(&world.audit.events);
        for call in &world.desktop.calls {
            // Secret fields are never touched, and only text fields are written.
            assert!(!call.contains("Password"), "{call}");
            assert!(
                !call.starts_with("set_text") || call.starts_with("set_text Body"),
                "{call}"
            );
            assert!(!call.starts_with("open http://"), "{call}");
            assert!(!call.starts_with("launch sh"), "{call}");
        }
    }
}

#[test]
fn applications_that_appear_late_are_waited_for_before_the_first_plan() {
    let mut world = World::new(vec![plan(vec![done()])]);
    world.desktop.empty_looks = 3;
    assert!(matches!(world.run(), Finish::Done(_)));
    assert_eq!(world.desktop.looks, 4);
    assert!(!world.planner.requests[0].snapshot.elements.is_empty());

    // An empty screen is not waited for forever.
    let mut world = World::new(vec![plan(vec![done()])]);
    world.desktop.empty_looks = usize::MAX;
    assert!(matches!(world.run(), Finish::Done(_)));
    assert_eq!(world.desktop.looks, FIRST_LOOKS);

    let mut world = World::new(vec![plan(vec![done()])]);
    world.desktop.empty_looks = usize::MAX;
    world.stop_after_sleeps = Some(1);
    assert_eq!(world.run(), Finish::Stopped);
    assert!(world.planner.requests.is_empty());
}

#[test]
fn an_approval_shows_a_value_exactly_when_it_must_still_hold() {
    for (role, label, verb, shown) in [
        (Role::ComboBox, "Recipient", Verb::Press, true),
        (Role::Button, "", Verb::Press, true),
        (Role::Slider, "", Verb::Increase, true),
        (Role::Slider, "Volume", Verb::Increase, false),
        (Role::Button, "Volume", Verb::Press, false),
    ] {
        let mut element = screen().elements[0].clone();
        element.role = role;
        element.label = label.into();
        element.value = Some("forty two".into());
        assert_eq!(
            element.approval_covers_value(verb),
            shown,
            "{role:?} {verb:?}"
        );
        let action = Action::Control {
            element: element.id.clone(),
            verb,
        };
        let snapshot = Snapshot {
            elements: vec![element],
            truncated: false,
        };
        let text = describe(&policy(), &snapshot, &action);
        assert_eq!(text.shown.contains("forty two"), shown, "{}", text.shown);
    }
}
