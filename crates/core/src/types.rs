//! Types and traits shared by every crate. This file is the contract between them.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// An application the user has explicitly allowed. Identity is the executable the
/// kernel reports for the process, never the name an application gives itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowedApp {
    /// Short name chosen by the user, unique, `[a-z0-9_-]+`. The planner uses it.
    pub name: String,
    /// Canonical absolute path compared with `/proc/<pid>/exe`.
    pub exe: PathBuf,
    /// Argument vector used to start it. Never passed through a shell. The first
    /// element is always `exe`; the planner cannot add arguments.
    pub launch: Vec<String>,
    /// Exact control labels that may be pressed without asking.
    pub auto_press: Vec<String>,
    /// Whether text may be entered without asking.
    pub auto_text: bool,
}

/// Semantic operation on a control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verb {
    /// Press, click, activate, toggle or select.
    Press,
    /// Open the control's menu or drop-down.
    ShowMenu,
    Increase,
    Decrease,
}

/// Coarse role. Desktop code maps anything it does not know to `Other`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Window,
    Dialog,
    Button,
    CheckBox,
    RadioButton,
    ComboBox,
    MenuItem,
    Menu,
    Tab,
    ListItem,
    Link,
    /// Editable or read-only text.
    Text,
    /// A password or other secret entry. Its value must never be read.
    Secret,
    Label,
    Slider,
    Heading,
    Document,
    Other,
}

/// Opaque handle understood only by the desktop backend that produced it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Handle {
    pub bus_name: String,
    pub path: String,
}

/// One control as seen on screen. All strings come from applications: UNTRUSTED.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Element {
    /// `e1`, `e2`, ... Valid only for the snapshot that contains it.
    pub id: String,
    /// `AllowedApp::name` of the owning application.
    pub app: String,
    pub role: Role,
    pub label: String,
    /// Current text or value. Always `None` for `Role::Secret`.
    pub value: Option<String>,
    pub verbs: Vec<Verb>,
    pub editable: bool,
    pub enabled: bool,
    pub focused: bool,
    /// `None` for controls without a checked state.
    pub checked: Option<bool>,
    /// Nesting depth, for presentation only.
    pub depth: u16,
    /// Label of the containing window.
    pub window: String,
    pub handle: Handle,
}

impl Element {
    /// Whether the value is part of what the user approves when `verb` is used:
    /// it tells an unlabelled control apart, or says what pressing would act on.
    /// Then it is shown in the approval and must still hold when the action runs.
    /// It is not for a labelled control being stepped up or down, whose value
    /// changes with every step.
    pub fn approval_covers_value(&self, verb: Verb) -> bool {
        let stepped = matches!(verb, Verb::Increase | Verb::Decrease);
        let telling = matches!(self.role, Role::Slider | Role::ComboBox | Role::Other);
        self.label.is_empty() || (telling && !stepped)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub elements: Vec<Element>,
    /// True when limits cut the tree short; the planner is told.
    pub truncated: bool,
}

impl Snapshot {
    pub fn get(&self, id: &str) -> Option<&Element> {
        self.elements.iter().find(|e| e.id == id)
    }
}

/// Everything a planner can ask for. Closed set: there is deliberately no shell,
/// file, clipboard, raw key, raw pointer or screenshot action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    /// Operate a control.
    Control { element: String, verb: Verb },
    /// Replace the full contents of an editable text control.
    SetText { element: String, text: String },
    /// Start an allowed application by its configured name.
    Launch { app: String },
    /// Open an https address in the default browser.
    OpenUrl { url: String },
    /// Let the screen settle, at most `MAX_WAIT_MS`.
    Wait { ms: u32 },
    /// Ask the user something and wait for the answer.
    Ask { question: String },
    /// Finish the task.
    Done { summary: String },
}

/// One planner reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    /// Short note shown to the user. UNTRUSTED.
    pub note: String,
    /// Between 1 and `MAX_ACTIONS_PER_PLAN` actions, run in order.
    pub actions: Vec<Action>,
}

pub const MAX_ACTIONS_PER_PLAN: usize = 12;
pub const MAX_WAIT_MS: u32 = 5_000;
pub const MAX_TEXT_CHARS: usize = 20_000;

/// What happened to an action, fed back to the planner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StepRecord {
    pub action: String,
    pub outcome: String,
}

/// Everything the planner may see. Already redacted.
#[derive(Debug, Clone)]
pub struct PlanRequest {
    /// The user's own words: the only source of instructions.
    pub goal: String,
    /// Names of allowed applications.
    pub apps: Vec<String>,
    pub snapshot: Snapshot,
    /// Oldest first.
    pub history: Vec<StepRecord>,
}

#[derive(Debug, thiserror::Error)]
pub enum DesktopError {
    /// The control changed, vanished or changed owner since the snapshot.
    #[error("the control is no longer the one that was approved: {0}")]
    Stale(String),
    #[error("not supported by this control: {0}")]
    Unsupported(String),
    #[error("desktop accessibility is unavailable: {0}")]
    Unavailable(String),
    #[error("desktop error: {0}")]
    Other(String),
}

#[derive(Debug, thiserror::Error)]
pub enum PlannerError {
    /// Reply did not match the contract. The loop may retry a limited number of times.
    #[error("the model's reply was not valid: {0}")]
    Invalid(String),
    #[error("not signed in: {0}")]
    Auth(String),
    #[error("usage limit reached: {0}")]
    Limit(String),
    #[error("the model declined the request: {0}")]
    Refused(String),
    #[error("the model timed out")]
    Timeout,
    #[error("planner error: {0}")]
    Other(String),
}

/// Access to the desktop. Implementations see only allowed applications.
pub trait Desktop {
    /// Reads allowed applications only. Must not touch any other application's content.
    fn snapshot(&mut self) -> Result<Snapshot, DesktopError>;

    /// Operates a control. Immediately before acting the implementation MUST re-read
    /// owner executable, role, label, enabled and showing state from the live desktop
    /// and return `Stale` unless they equal `expected`.
    fn control(&mut self, expected: &Element, verb: Verb) -> Result<(), DesktopError>;

    /// Replaces the control's text, with the same re-check. MUST refuse secret fields.
    fn set_text(&mut self, expected: &Element, text: &str) -> Result<(), DesktopError>;

    /// Starts an allowed application, without a shell.
    fn launch(&mut self, app: &AllowedApp) -> Result<(), DesktopError>;

    /// Opens an address already validated by the policy, without a shell.
    fn open_url(&mut self, url: &str) -> Result<(), DesktopError>;
}

pub trait Planner {
    fn plan(&mut self, request: &PlanRequest) -> Result<Plan, PlannerError>;
}

/// The question put to the user before an action runs. Display-safe text only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRequest {
    /// Complete description of exactly what will happen, nothing elided.
    pub description: String,
    pub reasons: Vec<String>,
    /// Whether "allow for this session" may be offered.
    pub may_remember: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approval {
    Once,
    /// This same control, in this same application, for the rest of the task.
    Session,
    Deny,
    /// Deny and stop the whole task.
    Stop,
}

/// Talks to the human. Implementations must fail closed: any error means `Stop`.
/// Every string passed in is already `display_safe`; escaping it again would
/// double its backslashes and misstate it.
pub trait User {
    fn approve(&mut self, request: &ApprovalRequest) -> Approval;
    /// `None` when the user declines to answer.
    fn ask(&mut self, question: &str) -> Option<String>;
    /// Deskhand's own words about what is happening.
    fn show(&mut self, message: &str);
    /// The model's words. Must look different from anything Deskhand says.
    fn show_model_note(&mut self, note: &str);
    /// True once the user has asked to stop (for example with Ctrl+C).
    fn stop_requested(&self) -> bool;
}

/// Append-only record of what was asked, decided and done.
pub trait Audit {
    /// An error stops the task: nothing runs unrecorded.
    fn record(&mut self, event: &AuditEvent) -> Result<(), String>;
}

/// Never contains typed text, only its length.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AuditEvent {
    TaskStarted {
        goal: String,
    },
    Decision {
        action: String,
        decision: String,
        reasons: Vec<String>,
    },
    Approval {
        action: String,
        answer: String,
    },
    /// Written before the action runs.
    Executing {
        action: String,
    },
    Outcome {
        action: String,
        ok: bool,
        detail: String,
    },
    TaskFinished {
        outcome: String,
    },
}
