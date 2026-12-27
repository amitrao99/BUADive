//! Secrets recognisable by what stands next to them: `password: x` and
//! `scheme://user:password@host`.

use super::{Span, char_before, matches_at, run_end};

/// A key whose squashed form ends in one of these names a secret.
const KEY_ENDINGS: &[&str] = &[
    "password",
    "passwd",
    "passphrase",
    "passwort",
    "kennwort",
    "contraseña",
    "motdepasse",
    "secret",
    "secretkey",
    "secretaccesskey",
    "apikey",
    "accesskey",
    "privatekey",
    "token",
    "credential",
    "credentials",
    "authorization",
    "pincode",
    "securitycode",
    "verificationcode",
    "recoverycode",
    "onetimecode",
];
/// Too short to match inside longer words.
const SHORT_KEYS: &[&str] = &["pwd", "pin", "cvv", "cvc", "otp"];
/// How far back from a separator a key may reach.
const KEY_REACH: usize = 48;
const PADDING_REACH: usize = 16;

struct Key {
    /// The value is the rest of the line (`Authorization: Basic abc`).
    whole_line: bool,
    /// The value ends at `&` (`?token=abc&next=1`).
    in_query: bool,
}

/// Values of `key: value` and `key=value` where the key names a secret.
pub(super) fn key_values(text: &[char], spans: &mut Vec<Span>) {
    let mut at = 0;
    while at < text.len() {
        if matches!(text.get(at), Some(':' | '='))
            && let Some(key) = secret_key(text, at)
            && let Some(span) = value_after(text, at, &key)
        {
            spans.push(span);
            // Separators inside the value are already covered.
            at = span.1.max(at + 1);
            continue;
        }
        at += 1;
    }
}

fn secret_key(text: &[char], separator: usize) -> Option<Key> {
    let mut end = separator;
    let floor = separator.saturating_sub(PADDING_REACH);
    while end > floor && matches!(char_before(text, end), Some(' ' | '\t' | '"' | '\'')) {
        end -= 1;
    }
    let reach = text.get(end.saturating_sub(KEY_REACH)..end)?;
    let line = reach.rsplit(|&c| c == '\n' || c == '\r').next()?;

    // `API key`, `api_key` and `apiKey` all read "apikey".
    let squashed: String = line
        .iter()
        .filter(|&&c| !matches!(c, ' ' | '_' | '-' | '.'))
        .flat_map(|c| c.to_lowercase())
        .collect();
    let word: String = line
        .rsplit(|c| !c.is_alphanumeric())
        .next()?
        .iter()
        .flat_map(|c| c.to_lowercase())
        .collect();
    let named =
        KEY_ENDINGS.iter().any(|k| squashed.ends_with(k)) || SHORT_KEYS.contains(&word.as_str());
    if !named {
        return None;
    }

    let identifier = line
        .iter()
        .rev()
        .take_while(|&&c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
        .count();
    Some(Key {
        whole_line: squashed.ends_with("authorization"),
        in_query: matches!(char_before(text, end - identifier), Some('?' | '&')),
    })
}

fn value_after(text: &[char], separator: usize, key: &Key) -> Option<Span> {
    let from = run_end(text, separator + 1, |c| matches!(c, '=' | ':' | '>'));
    let from = run_end(text, from, |c| matches!(c, ' ' | '\t' | '\u{a0}'));
    let first = *text.get(from)?;
    let (start, end) = if matches!(first, '"' | '\'' | '`') {
        let start = from + 1;
        let end = run_end(text, start, |c| c != first && c != '\n' && c != '\r');
        (start, end)
    } else if key.whole_line {
        (from, run_end(text, from, |c| c != '\n' && c != '\r'))
    } else {
        let end = run_end(text, from, |c| {
            !c.is_whitespace() && !(key.in_query && matches!(c, '&' | '#'))
        });
        (from, end)
    };
    (end > start).then_some((start, end))
}

/// The password, or a long token used as user name, in a URL.
pub(super) fn url_credentials(text: &[char], spans: &mut Vec<Span>) {
    let mut at = 0;
    while at < text.len() {
        if !matches_at(text, at, "://", false) {
            at += 1;
            continue;
        }
        let from = at + 3;
        let end = run_end(text, from, |c| {
            !c.is_whitespace() && !matches!(c, '/' | '?' | '#' | '"' | '<' | '>')
        });
        let authority = text.get(from..end).unwrap_or_default();
        if let Some(sign) = authority.iter().rposition(|&c| c == '@') {
            let userinfo = authority.get(..sign).unwrap_or_default();
            match userinfo.iter().position(|&c| c == ':') {
                Some(colon) if colon + 1 < sign => spans.push((from + colon + 1, from + sign)),
                None if sign >= 20 => spans.push((from, from + sign)),
                _ => {}
            }
        }
        at = end;
    }
}
