//! Secrets recognisable by their own shape: key blocks and tokens.

use super::{Span, char_before, matches_at, run_end};

/// Longest label looked at on a `-----BEGIN ...-----` line.
const PEM_LABEL_LIMIT: usize = 80;

/// (prefix, must start a word, least number of characters after it)
const TOKEN_PREFIXES: &[(&str, bool, usize)] = &[
    ("sk-ant-", false, 8),
    ("ghp_", false, 8),
    ("gho_", false, 8),
    ("ghs_", false, 8),
    ("ghu_", false, 8),
    ("ghr_", false, 8),
    ("github_pat_", false, 8),
    ("glpat-", false, 8),
    ("xoxa-", false, 8),
    ("xoxb-", false, 8),
    ("xoxe-", false, 8),
    ("xoxo-", false, 8),
    ("xoxp-", false, 8),
    ("xoxr-", false, 8),
    ("xoxs-", false, 8),
    ("sk_live_", false, 8),
    ("sk_test_", false, 8),
    ("rk_live_", false, 8),
    ("rk_test_", false, 8),
    ("AIza", true, 20),
    ("npm_", true, 20),
    ("hf_", true, 20),
    ("pypi-AgE", true, 16),
];

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// PEM, OpenSSH and PGP private keys. A block without an end runs to the end.
pub(super) fn private_key_blocks(text: &[char], spans: &mut Vec<Span>) {
    let mut at = 0;
    while at < text.len() {
        match pem_line(text, at, "BEGIN ") {
            Some((true, body)) => {
                let start = header_start(text, at);
                let end = pem_end(text, body).unwrap_or(text.len());
                spans.push((start, end));
                at = end.max(at + 1);
            }
            _ => at += 1,
        }
    }
}

/// For a BEGIN or END line whose keyword is at `at`: whether it is about a
/// private key, and where the line's header stops.
fn pem_line(text: &[char], at: usize, keyword: &str) -> Option<(bool, usize)> {
    if !matches_at(text, at, keyword, false) || header_start(text, at) == at {
        return None;
    }
    let from = at + keyword.len();
    let mut end = from;
    while end - from < PEM_LABEL_LIMIT
        && text.get(end).is_some_and(|&c| c != '\n' && c != '\r')
        && !matches_at(text, end, "----", false)
    {
        end += 1;
    }
    let label: String = text.get(from..end).unwrap_or_default().iter().collect();
    Some((
        label.contains("PRIVATE KEY"),
        run_end(text, end, |c| c == '-'),
    ))
}

/// Where the dashes before a keyword begin, or `at` when there are too few.
fn header_start(text: &[char], at: usize) -> usize {
    let mut start = at;
    if char_before(text, start) == Some(' ') {
        start -= 1;
    }
    let mut dashes = 0;
    while dashes < 5 && char_before(text, start) == Some('-') {
        start -= 1;
        dashes += 1;
    }
    if dashes >= 4 { start } else { at }
}

fn pem_end(text: &[char], from: usize) -> Option<usize> {
    (from..text.len()).find_map(|at| match pem_line(text, at, "END ") {
        Some((true, end)) => Some(end),
        _ => None,
    })
}

/// API tokens with a known prefix, and JSON web tokens.
pub(super) fn prefixed_tokens(text: &[char], spans: &mut Vec<Span>) {
    let mut at = 0;
    while at < text.len() {
        let end = run_end(text, at, is_token_char);
        if end == at {
            at += 1;
            continue;
        }
        if let Some(start) = (at..end).find(|&p| token_starts(text, at, p, end)) {
            spans.push((start, end));
        }
        match web_token(text, at, end) {
            Some(span) => {
                spans.push(span);
                at = span.1;
            }
            None => at = end,
        }
    }
}

fn starts_word(text: &[char], run_start: usize, at: usize) -> bool {
    at == run_start || matches!(char_before(text, at), Some('_' | '-'))
}

/// Whether a token begins at `at` inside the run `run_start..end`.
fn token_starts(text: &[char], run_start: usize, at: usize, end: usize) -> bool {
    let word = starts_word(text, run_start, at);
    if word && matches_at(text, at, "sk-", false) {
        let rest = text.get(at + 3..end).unwrap_or_default();
        // The digit test only ever looks at short remainders.
        return rest.len() >= 16 || (rest.len() >= 8 && rest.iter().any(char::is_ascii_digit));
    }
    if word && (matches_at(text, at, "AKIA", false) || matches_at(text, at, "ASIA", false)) {
        return text.get(at + 4..at + 20).is_some_and(|id| {
            id.iter()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        });
    }
    TOKEN_PREFIXES
        .iter()
        .any(|&(prefix, needs_word, min_rest)| {
            (word || !needs_word)
                && matches_at(text, at, prefix, false)
                && end >= at + prefix.len() + min_rest
        })
}

/// `eyJ<header>.<payload>.<signature>`, with any further segments.
fn web_token(text: &[char], run_start: usize, header_end: usize) -> Option<Span> {
    let start = (run_start..header_end)
        .find(|&at| starts_word(text, run_start, at) && matches_at(text, at, "eyJ", false))?;
    if header_end - start < 8 || text.get(header_end) != Some(&'.') {
        return None;
    }
    let payload_end = run_end(text, header_end + 1, is_token_char);
    if payload_end - (header_end + 1) < 4 || text.get(payload_end) != Some(&'.') {
        return None;
    }
    let mut end = run_end(text, payload_end + 1, is_token_char);
    while text.get(end) == Some(&'.') {
        let next = run_end(text, end + 1, is_token_char);
        if next == end + 1 {
            break;
        }
        end = next;
    }
    Some((start, end))
}

/// The credential after the word `Bearer`.
pub(super) fn bearer_values(text: &[char], spans: &mut Vec<Span>) {
    for at in 0..text.len() {
        if !matches_at(text, at, "bearer", true)
            || char_before(text, at).is_some_and(char::is_alphanumeric)
        {
            continue;
        }
        let after = at + "bearer".len();
        let from = run_end(text, after, |c| c == ' ' || c == '\t');
        if from == after {
            continue;
        }
        let end = run_end(text, from, |c| {
            c.is_ascii_alphanumeric() || "._~+/=-".contains(c)
        });
        if text.get(from..end).is_some_and(looks_like_credential) {
            spans.push((from, end));
        }
    }
}

/// Tells a token apart from the next word of a sentence.
fn looks_like_credential(value: &[char]) -> bool {
    value.len() >= 8
        && (value.len() >= 16
            || value
                .iter()
                .any(|&c| c.is_ascii_digit() || "_~+/=".contains(c))
            || value.iter().skip(1).any(char::is_ascii_uppercase))
}
