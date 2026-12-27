//! What the loop remembers between steps.

use std::collections::VecDeque;

use crate::sanitize::truncate_chars;
use crate::types::{Action, Element, Handle, Role, Snapshot, StepRecord, Verb};

const MAX_RECORDS: usize = 40;
const ACTION_CHARS: usize = 600;
const OUTCOME_CHARS: usize = 2_100;

/// The most recent steps, oldest first. Callers redact what they push.
#[derive(Default)]
pub(super) struct History(VecDeque<StepRecord>);

impl History {
    pub(super) fn push(&mut self, action: &str, outcome: &str) {
        if self.0.len() == MAX_RECORDS {
            self.0.pop_front();
        }
        self.0.push_back(StepRecord {
            action: truncate_chars(action, ACTION_CHARS),
            outcome: truncate_chars(outcome, OUTCOME_CHARS),
        });
    }

    pub(super) fn records(&self) -> Vec<StepRecord> {
        self.0.iter().cloned().collect()
    }
}

/// A control as the user knows it. Ids change between snapshots, so they play
/// no part.
#[derive(PartialEq, Eq)]
pub(super) struct Target {
    app: String,
    window: String,
    role: Role,
    label: String,
    /// Tells unlabelled controls apart.
    handle: Option<Handle>,
}

impl Target {
    fn of(element: &Element) -> Self {
        Self {
            app: element.app.clone(),
            window: element.window.clone(),
            role: element.role,
            label: element.label.clone(),
            handle: element.label.is_empty().then(|| element.handle.clone()),
        }
    }
}

/// What makes two requests "the very same action" to the user.
#[derive(PartialEq, Eq)]
pub(super) enum Identity {
    Control(Target, Verb),
    SetText(Target, String),
    Launch(String),
    OpenUrl(String),
    Ask(String),
}

impl Identity {
    pub(super) fn of(snapshot: &Snapshot, action: &Action) -> Option<Self> {
        let target = |id: &str| snapshot.get(id).map(Target::of);
        match action {
            Action::Control { element, verb } => {
                target(element).map(|t| Identity::Control(t, *verb))
            }
            Action::SetText { element, text } => {
                target(element).map(|t| Identity::SetText(t, text.clone()))
            }
            Action::Launch { app } => Some(Identity::Launch(app.clone())),
            Action::OpenUrl { url } => Some(Identity::OpenUrl(url.clone())),
            Action::Ask { question } => Some(Identity::Ask(question.clone())),
            Action::Wait { .. } | Action::Done { .. } => None,
        }
    }
}
