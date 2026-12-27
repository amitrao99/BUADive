//! What may happen. A pure function of the configuration, the action and the
//! snapshot: anything not explicitly recognised is denied or needs approval.

use std::path::{Component, Path};

use crate::redact::{MARK, redact_element};
use crate::types::{
    Action, AllowedApp, Element, MAX_TEXT_CHARS, MAX_WAIT_MS, Role, Snapshot, Verb,
};

mod programs;
mod url;
mod words;

pub(crate) use url::host_of;
pub use url::validate_url;

const MAX_NAME_LEN: usize = 64;
/// Values at least this long that end in an ellipsis are treated as incomplete.
const CUT_SHORT_CHARS: usize = 1_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Confirm {
        reasons: Vec<String>,
        may_remember: bool,
    },
    Deny {
        reason: String,
    },
}

fn deny(reason: impl Into<String>) -> Decision {
    Decision::Deny {
        reason: reason.into(),
    }
}

fn confirm(reason: &str, may_remember: bool) -> Decision {
    Decision::Confirm {
        reasons: vec![reason.to_owned()],
        may_remember,
    }
}

/// The validated list of applications the user has allowed.
#[derive(Debug, Clone)]
pub struct Policy {
    apps: Vec<AllowedApp>,
}

impl Policy {
    pub fn new(apps: Vec<AllowedApp>) -> Result<Policy, String> {
        for (position, app) in apps.iter().enumerate() {
            check_name(&app.name)?;
            if apps.iter().take(position).any(|a| a.name == app.name) {
                return Err(format!("application \"{}\" is listed twice", app.name));
            }
            // Otherwise it would be unclear whose permissions apply.
            if apps.iter().take(position).any(|a| a.exe == app.exe) {
                return Err(format!(
                    "application \"{}\" is a program that is already listed",
                    app.name
                ));
            }
            check_program(app).map_err(|why| format!("application \"{}\": {why}", app.name))?;
        }
        Ok(Policy { apps })
    }

    /// Why the program at `exe` can never be allowed, if it cannot.
    pub fn forbidden_reason(exe: &Path) -> Option<String> {
        forbidden_reason(exe)
    }

    pub fn apps(&self) -> &[AllowedApp] {
        &self.apps
    }

    pub fn app(&self, name: &str) -> Option<&AllowedApp> {
        self.apps.iter().find(|a| a.name == name)
    }

    pub fn decide(&self, action: &Action, snapshot: &Snapshot) -> Decision {
        match action {
            Action::Control { element, verb } => match self.target(element, snapshot) {
                Ok((app, element)) => {
                    let unique = twins(snapshot, element).nth(1).is_none();
                    decide_control(app, element, *verb, unique)
                }
                Err(reason) => deny(reason),
            },
            Action::SetText { element, text } => match self.target(element, snapshot) {
                Ok((app, element)) => decide_set_text(app, element, text),
                Err(reason) => deny(reason),
            },
            Action::Launch { app } => match self.app(app) {
                Some(_) => confirm("starts a program", false),
                None => deny("no allowed application has that name"),
            },
            Action::OpenUrl { url } => match validate_url(url) {
                Ok(()) => confirm(
                    "opens a web address; the site receives everything written in it",
                    false,
                ),
                Err(reason) => deny(reason),
            },
            Action::Wait { ms } if *ms <= MAX_WAIT_MS => Decision::Allow,
            Action::Wait { .. } => deny("the wait is too long"),
            Action::Ask { question: text } | Action::Done { summary: text } => {
                if within_text_limit(text) {
                    Decision::Allow
                } else {
                    deny("the message is too long")
                }
            }
        }
    }

    /// The one control with this id, if it may be operated at all.
    fn target<'a>(
        &'a self,
        id: &str,
        snapshot: &'a Snapshot,
    ) -> Result<(&'a AllowedApp, &'a Element), &'static str> {
        let mut found = snapshot.elements.iter().filter(|e| e.id == id);
        let element = found.next().ok_or("there is no such control")?;
        if found.next().is_some() {
            return Err("the control id is ambiguous");
        }
        let app = self
            .app(&element.app)
            .ok_or("the control belongs to an application that is not allowed")?;
        if element.role == Role::Secret {
            return Err("password and other secret fields are never operated");
        }
        if !element.enabled {
            return Err("the control is disabled");
        }
        Ok((app, element))
    }
}

/// Why the program at `exe` can never be allowed, if it cannot.
pub fn forbidden_reason(exe: &Path) -> Option<String> {
    programs::forbidden_reason(exe)
}

pub(crate) fn within_text_limit(text: &str) -> bool {
    text.chars().nth(MAX_TEXT_CHARS).is_none()
}

fn check_name(name: &str) -> Result<(), String> {
    let valid = (1..=MAX_NAME_LEN).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
    if valid {
        Ok(())
    } else {
        let shown = crate::sanitize::display_safe(name);
        Err(format!(
            "invalid application name \"{shown}\": use 1-64 of a-z, 0-9, '_' and '-'"
        ))
    }
}

fn check_program(app: &AllowedApp) -> Result<(), String> {
    let Some(exe) = app.exe.to_str() else {
        return Err("the program path is not valid text".to_owned());
    };
    let indirect = app
        .exe
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::CurDir));
    if !app.exe.is_absolute() || indirect || exe.contains("/./") || exe.ends_with('/') {
        return Err("the program path must be absolute and canonical".to_owned());
    }
    if app.launch.first().map(String::as_str) != Some(exe) {
        return Err("the launch command must start with the program path".to_owned());
    }
    if exe.contains('\0') || app.launch.iter().any(|a| a.contains('\0')) {
        return Err("the launch command contains a NUL character".to_owned());
    }
    match forbidden_reason(&app.exe) {
        Some(reason) => Err(reason),
        None => Ok(()),
    }
}

/// Everything about a control that rules out acting without a fresh approval.
fn concerns(element: &Element) -> Vec<String> {
    let (label, window) = (element.label.as_str(), element.window.as_str());
    let checks = [
        (label.trim().is_empty(), "the control has no label"),
        (window.trim().is_empty(), "the window has no title"),
        (
            words::is_suspicious_label(label),
            "the label contains hidden or look-alike characters",
        ),
        (
            words::is_suspicious_title(window),
            "the window title contains hidden or look-alike characters",
        ),
        (
            words::is_consequential(label),
            "the label suggests an action with consequences",
        ),
        (
            words::is_affirmation(label) && words::is_consequential(window),
            "it answers a window whose title suggests consequences",
        ),
    ];
    checks
        .into_iter()
        .filter(|(applies, _)| *applies)
        .map(|(_, reason)| reason.to_owned())
        .collect()
}

/// The controls the user could not tell apart from `element`, itself included.
pub(crate) fn twins<'a>(
    snapshot: &'a Snapshot,
    element: &'a Element,
) -> impl Iterator<Item = &'a Element> {
    snapshot.elements.iter().filter(|other| {
        other.app == element.app
            && other.window == element.window
            && other.role == element.role
            && other.label == element.label
    })
}

/// `unique` says that no other control reads like this one, without which
/// "allow for this session" would cover more than what was shown.
fn decide_control(app: &AllowedApp, element: &Element, verb: Verb, unique: bool) -> Decision {
    if !element.verbs.contains(&verb) {
        return deny("the control does not support that operation");
    }
    let reasons = concerns(element);
    if !reasons.is_empty() {
        return Decision::Confirm {
            reasons,
            may_remember: false,
        };
    }
    let listed = verb == Verb::Press && app.auto_press.contains(&element.label);
    if listed {
        Decision::Allow
    } else {
        confirm("operating this control needs your approval", unique)
    }
}

fn decide_set_text(app: &AllowedApp, element: &Element, text: &str) -> Decision {
    if !element.editable {
        return deny("the control is not editable");
    }
    if !within_text_limit(text) {
        return deny("the text is too long");
    }
    let mut reasons = concerns(element);
    // The model only saw a redacted copy, so replacing it would destroy the rest.
    if redact_element(element).value != element.value {
        reasons.push("it would replace content that was hidden from the model".to_owned());
    }
    if element.value.as_deref().is_some_and(looks_cut_short) {
        reasons.push("the field may hold more text than the model saw".to_owned());
    }
    if text.contains(MARK) {
        reasons.push("the new text contains a redaction placeholder".to_owned());
    }
    if app.auto_text && reasons.is_empty() {
        return Decision::Allow;
    }
    if reasons.is_empty() {
        reasons.push("entering text needs your approval".to_owned());
    }
    Decision::Confirm {
        reasons,
        may_remember: false,
    }
}

/// A long value ending in an ellipsis was probably shortened while being read.
fn looks_cut_short(value: &str) -> bool {
    value.ends_with('…') && value.chars().nth(CUT_SHORT_CHARS).is_some()
}

#[cfg(test)]
mod tests;
