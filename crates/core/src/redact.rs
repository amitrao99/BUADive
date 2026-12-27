//! Best-effort removal of secrets before text leaves this crate.
//!
//! The scanners are hand written and each walks the text a bounded number of
//! times, so hostile input stays cheap.

use crate::types::{Element, Role, Snapshot};

mod assignments;
mod cards;
mod tokens;

pub(crate) const MARK: &str = "[redacted]";
const MARK_CHARS: [char; 10] = ['[', 'r', 'e', 'd', 'a', 'c', 't', 'e', 'd', ']'];
/// "Password" in the languages of common desktops, lower case and without spaces.
/// Shared by both places that look for it, so that they cannot drift apart.
const PASSWORD_WORDS: &[&str] = &[
    "password",
    "passwd",
    "passphrase",
    "passcode",
    "passwort",
    "kennwort",
    "motdepasse",
    "contraseña",
    "contrasena",
    "senha",
    "palavrapasse",
    "parola",
    "wachtwoord",
    "hasło",
    "heslo",
    "lösenord",
    "passord",
    "adgangskode",
    "salasana",
    "jelszó",
    "şifre",
    "mậtkhẩu",
    "katasandi",
    "κωδικόςπρόσβασης",
    "пароль",
    "סיסמה",
    "كلمةالمرور",
    "密码",
    "密碼",
    "口令",
    "パスワード",
    "暗証番号",
    "비밀번호",
    "암호",
];
/// One pass nearly always suffices. Text that keeps changing is dropped whole.
const MAX_PASSES: usize = 4;

/// Half-open range of character positions.
type Span = (usize, usize);

/// Replaces likely secrets with `[redacted]`. Running it twice changes nothing more.
pub fn redact(s: &str) -> String {
    let mut current = s.to_owned();
    for _ in 0..MAX_PASSES {
        match redact_once(&current) {
            None => return current,
            Some(next) => current = next,
        }
    }
    MARK.to_owned()
}

/// Redacts everything an application contributed. Ids and handles are kept.
pub fn redact_snapshot(s: &Snapshot) -> Snapshot {
    Snapshot {
        elements: s.elements.iter().map(redact_element).collect(),
        truncated: s.truncated,
    }
}

pub(crate) fn redact_element(element: &Element) -> Element {
    let value = match element.value.as_deref() {
        _ if element.role == Role::Secret => None,
        // A "show password" toggle turns a secret field into an ordinary one.
        Some(v)
            if element.role == Role::Text && !v.is_empty() && names_a_secret(&element.label) =>
        {
            Some(MARK.to_owned())
        }
        other => other.map(redact),
    };
    Element {
        label: redact(&element.label),
        value,
        window: redact(&element.window),
        ..element.clone()
    }
}

fn names_a_secret(label: &str) -> bool {
    const NAMES: &[&str] = &[
        "apikey",
        "apitoken",
        "accesstoken",
        "secretkey",
        "clientsecret",
        "privatekey",
        "seedphrase",
        "recoveryphrase",
        "recoverycode",
        "cvv",
        "cvc",
        "pincode",
    ];
    let squashed: String = label
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    squashed == "pin"
        || PASSWORD_WORDS
            .iter()
            .chain(NAMES)
            .any(|name| squashed.contains(name))
}

/// `None` when there is nothing left to remove.
fn redact_once(s: &str) -> Option<String> {
    let text: Vec<char> = s.chars().collect();
    let mut spans = Vec::new();
    tokens::private_key_blocks(&text, &mut spans);
    tokens::prefixed_tokens(&text, &mut spans);
    tokens::bearer_values(&text, &mut spans);
    assignments::key_values(&text, &mut spans);
    assignments::url_credentials(&text, &mut spans);
    cards::card_numbers(&text, &mut spans);

    // A span holding only earlier marks would be "replaced" for ever.
    spans.retain(|&(start, end)| text.get(start..end).is_some_and(|t| !only_marks(t)));
    if spans.is_empty() {
        return None;
    }
    Some(replace(&text, spans))
}

fn replace(text: &[char], mut spans: Vec<Span>) -> String {
    spans.sort_unstable();
    let mut merged: Vec<Span> = Vec::with_capacity(spans.len());
    for (start, end) in spans {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    let mut out = String::new();
    let mut copied = 0;
    for (start, end) in merged {
        out.extend(text.get(copied..start).unwrap_or_default());
        out.push_str(MARK);
        copied = end;
    }
    out.extend(text.get(copied..).unwrap_or_default());
    out
}

fn only_marks(mut text: &[char]) -> bool {
    while let Some(rest) = text.strip_prefix(MARK_CHARS.as_slice()) {
        text = rest;
    }
    text.is_empty()
}

/// Whether `pattern` (ASCII) occurs at `at`, ignoring ASCII case if asked.
fn matches_at(text: &[char], at: usize, pattern: &str, ignore_case: bool) -> bool {
    let mut position = at;
    pattern.chars().all(|wanted| {
        let found = text.get(position).copied();
        position += 1;
        found.is_some_and(|c| c == wanted || (ignore_case && c.eq_ignore_ascii_case(&wanted)))
    })
}

/// First position at or after `from` whose character fails `keep`.
fn run_end(text: &[char], from: usize, keep: impl Fn(char) -> bool) -> usize {
    let rest = text.get(from..).unwrap_or_default();
    from + rest.iter().take_while(|&&c| keep(c)).count()
}

fn char_before(text: &[char], at: usize) -> Option<char> {
    at.checked_sub(1).and_then(|i| text.get(i)).copied()
}

#[cfg(test)]
mod tests;
