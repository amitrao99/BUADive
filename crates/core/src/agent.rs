//! The agent loop: look, plan, decide, ask, record, act.
//!
//! The planner is assumed to be hostile. It only ever chooses among [`Action`]s,
//! and every one passes the policy and the audit log before anything happens.

use std::time::Duration;

use crate::policy::{Decision, Policy, within_text_limit};
use crate::redact::{redact, redact_snapshot};
use crate::sanitize::{display_safe, truncate_chars};
use crate::types::{
    Action, Approval, ApprovalRequest, Audit, AuditEvent, Desktop, DesktopError,
    MAX_ACTIONS_PER_PLAN, MAX_WAIT_MS, Plan, PlanRequest, Planner, PlannerError, Snapshot, User,
    Verb,
};

mod describe;
mod memory;

use describe::{Described, describe};
use memory::{History, Identity};

/// Longest single sleep, so that a stop request is noticed quickly.
const SLICE_MS: u64 = 100;
/// This many steps in a row without a successful action ends the task.
const MAX_IDLE_STEPS: usize = 3;
/// How often an empty screen is looked at again before the first plan. Running
/// applications need a moment to appear after accessibility has started, and the
/// model would otherwise open a second copy of them.
const FIRST_LOOKS: usize = 6;
const FIRST_LOOK_MS: u64 = 300;
const NOTE_CHARS: usize = 500;
const MESSAGE_CHARS: usize = 500;
const ANSWER_CHARS: usize = 2_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_steps: usize,
    pub max_invalid_replies: usize,
    pub settle_ms: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_steps: 40,
            max_invalid_replies: 2,
            settle_ms: 300,
        }
    }
}

/// How a task ended. The strings are already safe to print on a terminal.
#[derive(Debug, PartialEq)]
pub enum Finish {
    Done(String),
    Stopped,
    StepLimit,
    Failed(String),
}

/// Carries out `goal` until the planner is done, the user stops it, something
/// fails or a limit is reached.
#[expect(
    clippy::too_many_arguments,
    reason = "the signature is the contract with the app crate"
)]
pub fn run_task(
    goal: &str,
    policy: &Policy,
    limits: &Limits,
    desktop: &mut dyn Desktop,
    planner: &mut dyn Planner,
    user: &mut dyn User,
    audit: &mut dyn Audit,
    sleep: &mut dyn FnMut(Duration),
) -> Finish {
    let mut task = Task {
        policy,
        limits,
        desktop,
        user,
        audit,
        sleep,
        history: History::default(),
        granted: Vec::new(),
        declined: Vec::new(),
        audit_failed: false,
    };
    let end = match task.run(goal, planner) {
        Ok(end) | Err(end) => end,
    };
    task.close(end)
}

/// How the task ends, and what the audit log says about it.
struct End {
    finish: Finish,
    logged: String,
}

impl End {
    fn done(summary: &str) -> Self {
        let length = summary.chars().count();
        Self {
            finish: Finish::Done(display_safe(summary)),
            logged: format!("done, with a summary of {length} characters"),
        }
    }

    fn stopped() -> Self {
        Self {
            finish: Finish::Stopped,
            logged: "stopped by the user".to_owned(),
        }
    }

    fn step_limit() -> Self {
        Self {
            finish: Finish::StepLimit,
            logged: "step limit reached".to_owned(),
        }
    }

    fn failed(message: impl Into<String>) -> Self {
        let message = message.into();
        Self {
            logged: format!("failed: {message}"),
            finish: Finish::Failed(message),
        }
    }
}

/// What one batch of actions achieved.
#[derive(Default)]
struct Batch {
    /// Something other than waiting succeeded.
    progressed: bool,
    /// Something was run, so the screen needs time to settle.
    acted: bool,
}

/// How one executed action turned out.
struct Outcome {
    ok: bool,
    /// For the audit log: never typed text or answers.
    logged: String,
    /// For the planner: already redacted.
    reported: String,
}

impl Outcome {
    fn ok(what: &str) -> Self {
        Self {
            ok: true,
            logged: what.to_owned(),
            reported: what.to_owned(),
        }
    }

    fn failed(why: &str) -> Self {
        Self {
            ok: false,
            logged: why.to_owned(),
            reported: format!("failed: {why}"),
        }
    }

    fn of(result: Result<(), DesktopError>, typed_text: bool) -> Self {
        let Err(error) = result else {
            return Self::ok("done");
        };
        if !typed_text {
            return Self::failed(&brief(&error.to_string()));
        }
        // The message of an error about typed text might quote it.
        Self::failed(match error {
            DesktopError::Stale(_) => "the control changed before it could be used",
            DesktopError::Unsupported(_) => "the control does not support that",
            DesktopError::Unavailable(_) => "desktop accessibility is unavailable",
            DesktopError::Other(_) => "the desktop reported an error",
        })
    }
}

struct Task<'a> {
    policy: &'a Policy,
    limits: &'a Limits,
    desktop: &'a mut dyn Desktop,
    user: &'a mut dyn User,
    audit: &'a mut dyn Audit,
    sleep: &'a mut dyn FnMut(Duration),
    history: History,
    /// Controls the user allowed for the rest of the task.
    granted: Vec<Identity>,
    /// Actions the user turned down; they are not asked about again.
    declined: Vec<Identity>,
    audit_failed: bool,
}

impl Task<'_> {
    fn run(&mut self, goal: &str, planner: &mut dyn Planner) -> Result<End, End> {
        let goal = redact(goal);
        self.record(AuditEvent::TaskStarted { goal: goal.clone() })?;
        let mut invalid_replies = 0;
        let mut idle_steps = 0;
        for step in 0..self.limits.max_steps {
            let mut snapshot = self.look()?;
            if step == 0 {
                for _ in 1..FIRST_LOOKS {
                    if !snapshot.elements.is_empty() {
                        break;
                    }
                    self.pause(FIRST_LOOK_MS)?;
                    snapshot = self.look()?;
                }
            }
            let request = self.request(&goal, &snapshot);
            let reply = planner.plan(&request);
            // Planning is slow; the user may have given up meanwhile.
            self.check_stop()?;
            let plan = match reply.and_then(checked) {
                Ok(plan) => plan,
                Err(PlannerError::Invalid(problem)) => {
                    invalid_replies += 1;
                    if invalid_replies > self.limits.max_invalid_replies {
                        return Err(planner_failure(&PlannerError::Invalid(problem)));
                    }
                    let outcome = format!("it was not valid: {}", brief(&problem));
                    self.history.push("your previous reply", &outcome);
                    continue;
                }
                Err(error) => return Err(planner_failure(&error)),
            };
            invalid_replies = 0;

            let batch = self.run_batch(&snapshot, &plan)?;
            idle_steps = if batch.progressed { 0 } else { idle_steps + 1 };
            if idle_steps >= MAX_IDLE_STEPS {
                return Err(End::failed(format!(
                    "no action succeeded in {MAX_IDLE_STEPS} consecutive steps"
                )));
            }
            if batch.acted {
                self.pause(self.limits.settle_ms)?;
            }
        }
        Ok(End::step_limit())
    }

    fn look(&mut self) -> Result<Snapshot, End> {
        self.check_stop()?;
        let snapshot = self.desktop.snapshot();
        self.check_stop()?;
        snapshot.map_err(|e| {
            End::failed(format!(
                "the desktop could not be read: {}",
                printable(&e.to_string())
            ))
        })
    }

    fn close(mut self, end: End) -> Finish {
        if self.audit_failed {
            return end.finish;
        }
        match self.record(AuditEvent::TaskFinished {
            outcome: end.logged,
        }) {
            Ok(()) => end.finish,
            Err(failure) => failure.finish,
        }
    }

    /// Everything the planner gets to see.
    fn request(&self, goal: &str, snapshot: &Snapshot) -> PlanRequest {
        let mut visible = redact_snapshot(snapshot);
        visible
            .elements
            .retain(|e| self.policy.app(&e.app).is_some());
        PlanRequest {
            goal: goal.to_owned(),
            apps: self.policy.apps().iter().map(|a| a.name.clone()).collect(),
            snapshot: visible,
            history: self.history.records(),
        }
    }

    /// Runs the actions in order, dropping the rest as soon as one does not
    /// happen or may have changed what the planner was looking at.
    fn run_batch(&mut self, snapshot: &Snapshot, plan: &Plan) -> Result<Batch, End> {
        if !plan.note.is_empty() {
            let note = display_safe(&truncate_chars(&plan.note, NOTE_CHARS));
            self.user.show_model_note(&note);
        }
        let mut batch = Batch::default();
        for (position, action) in plan.actions.iter().enumerate() {
            self.check_stop()?;
            let text = describe(self.policy, snapshot, action);
            let mut happened = self.authorize(snapshot, action, &text)?;
            if happened {
                if let Action::Done { summary } = action {
                    return Err(End::done(summary));
                }
                happened = self.perform(snapshot, action, &text)?;
                batch.acted = true;
                batch.progressed |= happened && !matches!(action, Action::Wait { .. });
            }
            if !happened || ends_batch(action) {
                let dropped = plan.actions.len() - position - 1;
                if dropped > 0 {
                    let what = format!("your {dropped} later actions");
                    self.history.push(&what, "not run; plan them again");
                }
                break;
            }
        }
        Ok(batch)
    }

    /// Applies the policy, records the decision and asks if it has to.
    /// `false` means the action must not run.
    fn authorize(
        &mut self,
        snapshot: &Snapshot,
        action: &Action,
        text: &Described,
    ) -> Result<bool, End> {
        let decision = self.policy.decide(action, snapshot);
        let (name, reasons) = match &decision {
            Decision::Allow => ("allow", Vec::new()),
            Decision::Confirm { reasons, .. } => ("confirm", reasons.clone()),
            Decision::Deny { reason } => ("deny", vec![reason.clone()]),
        };
        self.record(AuditEvent::Decision {
            action: text.logged.clone(),
            decision: name.to_owned(),
            reasons,
        })?;
        match decision {
            Decision::Allow => Ok(true),
            Decision::Confirm {
                reasons,
                may_remember,
            } => self.consent(snapshot, action, text, reasons, may_remember),
            Decision::Deny { reason } => {
                self.refuse(text, &format!("refused by the safety policy: {reason}"));
                Ok(false)
            }
        }
    }

    fn consent(
        &mut self,
        snapshot: &Snapshot,
        action: &Action,
        text: &Described,
        reasons: Vec<String>,
        may_remember: bool,
    ) -> Result<bool, End> {
        let identity = Identity::of(snapshot, action);
        let seen = |list: &[Identity]| identity.as_ref().is_some_and(|i| list.contains(i));
        if seen(&self.declined) {
            self.record_answer(text, "declined earlier")?;
            self.refuse(text, "the user already declined exactly this");
            return Ok(false);
        }
        let may_remember = may_remember && matches!(action, Action::Control { .. });
        if may_remember && seen(&self.granted) {
            self.record_answer(text, "allowed for this session earlier")?;
            return Ok(true);
        }

        let answer = self.user.approve(&ApprovalRequest {
            description: text.shown.clone(),
            reasons,
            may_remember,
        });
        let word = match answer {
            Approval::Session if may_remember => "session",
            Approval::Once | Approval::Session => "once",
            Approval::Deny => "deny",
            Approval::Stop => "stop",
        };
        self.record_answer(text, word)?;
        match answer {
            Approval::Stop => return Err(End::stopped()),
            Approval::Deny => {
                self.declined.extend(identity);
                self.refuse(text, "the user declined");
                return Ok(false);
            }
            Approval::Session if may_remember => self.granted.extend(identity),
            Approval::Once | Approval::Session => {}
        }
        self.check_stop()?;
        Ok(true)
    }

    /// Records, acts and records again. `false` when the action did not happen.
    fn perform(
        &mut self,
        snapshot: &Snapshot,
        action: &Action,
        text: &Described,
    ) -> Result<bool, End> {
        self.record(AuditEvent::Executing {
            action: text.logged.clone(),
        })?;
        if let Err(end) = self.check_stop() {
            // Otherwise the log would read as if the action had run.
            self.record(AuditEvent::Outcome {
                action: text.logged.clone(),
                ok: false,
                detail: "not run: stopped by the user".to_owned(),
            })?;
            return Err(end);
        }
        if !matches!(action, Action::Ask { .. }) {
            self.user.show(&format!("Running: {}", text.shown));
        }
        let outcome = self.execute(snapshot, action);
        self.record(AuditEvent::Outcome {
            action: text.logged.clone(),
            ok: outcome.ok,
            detail: outcome.logged,
        })?;
        match action {
            Action::Ask { question } => {
                let what = format!("you asked the user: {}", brief(question));
                self.history.push(&what, &outcome.reported);
            }
            _ => self.history.push(&text.logged, &outcome.reported),
        }
        if !outcome.ok {
            let why = display_safe(&outcome.reported);
            self.user.show(&format!("Action {why}"));
        }
        self.check_stop()?;
        Ok(outcome.ok)
    }

    /// Runs an authorised action against the snapshot it was approved on.
    fn execute(&mut self, snapshot: &Snapshot, action: &Action) -> Outcome {
        let missing = || Outcome::failed("there is no such target");
        match action {
            Action::Control { element, verb } => match snapshot.get(element) {
                Some(element) => Outcome::of(self.desktop.control(element, *verb), false),
                None => missing(),
            },
            Action::SetText { element, text } => match snapshot.get(element) {
                Some(element) => Outcome::of(self.desktop.set_text(element, text), true),
                None => missing(),
            },
            Action::Launch { app } => match self.policy.app(app) {
                Some(app) => Outcome::of(self.desktop.launch(app), false),
                None => missing(),
            },
            Action::OpenUrl { url } => Outcome::of(self.desktop.open_url(url), false),
            Action::Wait { ms } => match self.pause(u64::from(*ms)) {
                Ok(()) => Outcome::ok("waited"),
                Err(_) => Outcome::failed("stopped by the user"),
            },
            Action::Ask { question } => self.put_question(question),
            // Handled by the caller: finishing runs nothing.
            Action::Done { .. } => missing(),
        }
    }

    fn put_question(&mut self, question: &str) -> Outcome {
        let identity = Identity::Ask(question.to_owned());
        if self.declined.contains(&identity) {
            return Outcome::failed("the user already declined to answer that");
        }
        match self.user.ask(&display_safe(question)) {
            Some(answer) => {
                let length = answer.chars().count();
                let answer = truncate_chars(&redact(&answer), ANSWER_CHARS);
                Outcome {
                    ok: true,
                    logged: format!("answered with {length} characters"),
                    reported: format!("the user answered: {answer}"),
                }
            }
            None => {
                self.declined.push(identity);
                Outcome::failed("the user did not answer")
            }
        }
    }

    fn refuse(&mut self, text: &Described, why: &str) {
        self.user.show(&format!("Not done: {}: {why}", text.logged));
        self.history.push(&text.logged, why);
    }

    fn record(&mut self, event: AuditEvent) -> Result<(), End> {
        self.audit.record(&event).map_err(|why| {
            self.audit_failed = true;
            End::failed(format!(
                "the audit log could not be written: {}",
                printable(&why)
            ))
        })
    }

    fn record_answer(&mut self, text: &Described, answer: &str) -> Result<(), End> {
        self.record(AuditEvent::Approval {
            action: text.logged.clone(),
            answer: answer.to_owned(),
        })
    }

    fn check_stop(&self) -> Result<(), End> {
        if self.user.stop_requested() {
            Err(End::stopped())
        } else {
            Ok(())
        }
    }

    /// Sleeps in slices, returning early when the user asks to stop.
    fn pause(&mut self, ms: u64) -> Result<(), End> {
        let mut left = ms;
        loop {
            self.check_stop()?;
            if left == 0 {
                return Ok(());
            }
            let slice = left.min(SLICE_MS);
            (self.sleep)(Duration::from_millis(slice));
            left -= slice;
        }
    }
}

/// Whether the screen or the conversation changes enough to plan afresh.
fn ends_batch(action: &Action) -> bool {
    matches!(
        action,
        Action::Launch { .. }
            | Action::OpenUrl { .. }
            | Action::Ask { .. }
            | Action::Control {
                verb: Verb::ShowMenu,
                ..
            }
    )
}

/// Enforces the limits of the contract whatever the planner implementation did.
fn checked(plan: Plan) -> Result<Plan, PlannerError> {
    let invalid = |why: &str| Err(PlannerError::Invalid(why.to_owned()));
    if !(1..=MAX_ACTIONS_PER_PLAN).contains(&plan.actions.len()) {
        return invalid(&format!(
            "a reply needs 1 to {MAX_ACTIONS_PER_PLAN} actions, not {}",
            plan.actions.len()
        ));
    }
    if !within_text_limit(&plan.note) {
        return invalid("the note is too long");
    }
    for action in &plan.actions {
        let texts: &[&String] = match action {
            Action::Control { element, .. } => &[element],
            Action::SetText { element, text } => &[element, text],
            Action::Launch { app } => &[app],
            Action::OpenUrl { url } => &[url],
            Action::Ask { question } => &[question],
            Action::Done { summary } => &[summary],
            Action::Wait { ms } if *ms > MAX_WAIT_MS => {
                return invalid(&format!("a wait may be at most {MAX_WAIT_MS} ms"));
            }
            Action::Wait { .. } => &[],
        };
        if !texts.iter().all(|t| within_text_limit(t)) {
            return invalid("a text is too long");
        }
    }
    Ok(plan)
}

/// The message is for the local user; the audit log gets only the kind, since
/// the message may quote the model's reply.
fn planner_failure(error: &PlannerError) -> End {
    let kind = match error {
        PlannerError::Invalid(_) => "invalid replies",
        PlannerError::Auth(_) => "not signed in",
        PlannerError::Limit(_) => "usage limit reached",
        PlannerError::Refused(_) => "the model declined",
        PlannerError::Timeout => "the model timed out",
        PlannerError::Other(_) => "planner error",
    };
    End {
        finish: Finish::Failed(printable(&error.to_string())),
        logged: format!("failed: {kind}"),
    }
}

/// Redacted and shortened.
fn brief(text: &str) -> String {
    truncate_chars(&redact(text), MESSAGE_CHARS)
}

/// Redacted, shortened and safe for a terminal.
fn printable(text: &str) -> String {
    display_safe(&brief(text))
}

#[cfg(test)]
mod tests;
