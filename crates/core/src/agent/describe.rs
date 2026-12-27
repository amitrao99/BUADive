//! Words for an action: exact ones for the user, redacted ones for the record.

use crate::policy::{Policy, host_of, twins};
use crate::redact::redact;
use crate::sanitize::{display_safe, truncate_chars};
use crate::types::{Action, Element, Role, Snapshot, Verb};

/// Longest application string kept in the record.
const LOGGED_CHARS: usize = 200;
/// Enough of a control's current value to recognise it by.
const SHOWN_VALUE_CHARS: usize = 200;
const LOGGED_URL_CHARS: usize = 2_048;
/// Longest unknown name, chosen by the model, that is repeated.
const UNKNOWN_CHARS: usize = 40;

/// Both are safe to print.
pub(super) struct Described {
    /// Complete and unredacted: it only goes to the user's own terminal.
    pub(super) shown: String,
    /// Redacted, without typed text, for the audit log and the planner.
    pub(super) logged: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Audience {
    User,
    Record,
}

pub(super) fn describe(policy: &Policy, snapshot: &Snapshot, action: &Action) -> Described {
    Described {
        shown: words(policy, snapshot, action, Audience::User),
        logged: words(policy, snapshot, action, Audience::Record),
    }
}

/// Quotes a string so that nothing inside it can pass for the closing quote.
fn quoted(text: &str) -> String {
    format!("\"{}\"", display_safe(text).replace('"', "\\\""))
}

impl Audience {
    fn quote(self, text: &str) -> String {
        match self {
            Audience::User => quoted(text),
            // Redact first: shortening could cut a secret in two and hide it.
            Audience::Record => quoted(&truncate_chars(&redact(text), LOGGED_CHARS)),
        }
    }
}

fn words(policy: &Policy, snapshot: &Snapshot, action: &Action, audience: Audience) -> String {
    let user = audience == Audience::User;
    let target = |id: &str| match snapshot.get(id) {
        Some(element) => {
            let mut words = target_words(element, audience);
            words.push_str(&which_twin(snapshot, element));
            words
        }
        None => "a control that does not exist".to_owned(),
    };
    match action {
        Action::Control { element, verb } => {
            let verb = match verb {
                Verb::Press => "press",
                Verb::ShowMenu => "open the menu of",
                Verb::Increase => "increase",
                Verb::Decrease => "decrease",
            };
            format!("{verb} {}", target(element))
        }
        Action::SetText { element, text } => {
            let count = text.chars().count();
            let target = target(element);
            if user {
                format!(
                    "replace the whole text of {target} with these {count} characters: {}",
                    quoted(text)
                )
            } else {
                format!("replace the text of {target} with {count} characters")
            }
        }
        Action::Launch { app } => match policy.app(app) {
            Some(app) => {
                let command: Vec<String> = app.launch.iter().map(|a| audience.quote(a)).collect();
                format!("start the application {}: {}", app.name, command.join(" "))
            }
            None => format!(
                "start {}, which is not an allowed application",
                audience.quote(&truncate_chars(&redact(app), UNKNOWN_CHARS))
            ),
        },
        Action::OpenUrl { url } if user => match host_of(url) {
            Ok(host) => format!(
                "open in the default browser, on the site {}: {}",
                quoted(host),
                quoted(url)
            ),
            Err(_) => format!("open the address {}", quoted(url)),
        },
        Action::OpenUrl { url } => {
            let url = truncate_chars(&redact(url), LOGGED_URL_CHARS);
            format!("open the address {}", quoted(&url))
        }
        Action::Wait { ms } => format!("wait {ms} ms"),
        Action::Ask { question } if user => format!("ask you: {}", quoted(question)),
        Action::Ask { question } => {
            let count = question.chars().count();
            format!("ask the user a question of {count} characters")
        }
        Action::Done { .. } => "finish the task".to_owned(),
    }
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::Window => "window",
        Role::Dialog => "dialog",
        Role::Button => "button",
        Role::CheckBox => "check box",
        Role::RadioButton => "radio button",
        Role::ComboBox => "combo box",
        Role::MenuItem => "menu item",
        Role::Menu => "menu",
        Role::Tab => "tab",
        Role::ListItem => "list item",
        Role::Link => "link",
        Role::Text => "text field",
        Role::Secret => "secret field",
        Role::Label => "label",
        Role::Slider => "slider",
        Role::Heading => "heading",
        Role::Document => "document",
        Role::Other => "control",
    }
}

fn target_words(element: &Element, audience: Audience) -> String {
    let role = role_name(element.role);
    let name = if element.label.is_empty() {
        format!("an unlabelled {role}")
    } else {
        format!("the {role} {}", audience.quote(&element.label))
    };
    let mut words = format!(
        "{name} in window {} of application {}",
        audience.quote(&element.window),
        audience.quote(&element.app)
    );
    if audience == Audience::User {
        match element.checked {
            Some(true) => words.push_str(" (now checked)"),
            Some(false) => words.push_str(" (now not checked)"),
            None => {}
        }
        // What an unnamed or adjustable control holds helps to tell which it is.
        let telling = element.label.is_empty()
            || matches!(element.role, Role::Slider | Role::ComboBox | Role::Other);
        if let Some(value) = element.value.as_deref().filter(|_| telling) {
            let value = truncate_chars(value, SHOWN_VALUE_CHARS);
            words.push_str(&format!(" (now {})", quoted(&value)));
        }
    }
    words
}

/// Says which one is meant when several controls read the same.
fn which_twin(snapshot: &Snapshot, element: &Element) -> String {
    let count = twins(snapshot, element).count();
    match twins(snapshot, element).position(|e| e.id == element.id) {
        Some(position) if count > 1 => {
            format!(" (number {} of {count} that read the same)", position + 1)
        }
        _ => String::new(),
    }
}
