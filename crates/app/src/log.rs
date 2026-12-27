//! `deskhand log`: audit entries as one readable, harmless line each.

use std::fmt::Write as _;

use serde_json::Value;

use crate::render::one_line;

/// The log quotes applications and the model, so everything is sanitised even
/// though Deskhand wrote the file.
pub fn format_entry(line: &str) -> String {
    let Ok(Value::Object(mut entry)) = serde_json::from_str(line) else {
        return format!("unreadable entry: {}", one_line(line));
    };
    let mut take = |key: &str| {
        entry
            .remove(key)
            .and_then(|v| v.as_str().map(one_line))
            .unwrap_or_else(|| "?".to_owned())
    };
    let (ts, task, event) = (take("ts"), take("task"), take("event"));
    let mut out = format!("{ts}  {task}  {event}");
    for (key, value) in &entry {
        // JSON keeps quotes and newlines inside values unambiguous.
        let _ = write!(out, "  {}={}", one_line(key), one_line(&value.to_string()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readable_line() {
        let out = format_entry(
            r#"{"ts":"2026-01-01T00:00:00.000Z","task":"a-1-0","event":"outcome","action":"press","ok":true,"detail":"two\nlines"}"#,
        );
        assert_eq!(
            out,
            r#"2026-01-01T00:00:00.000Z  a-1-0  outcome  action="press"  detail="two\nlines"  ok=true"#
        );
    }

    #[test]
    fn hostile_content_stays_on_one_harmless_line() {
        for line in [
            "{\"ts\":\"x\",\"task\":\"t\",\"event\":\"e\",\"goal\":\"a\u{202e}b\"}",
            "not json \u{1b}[2J",
            "[1,2]",
        ] {
            let out = format_entry(line);
            assert!(!out.contains(['\n', '\u{1b}', '\u{202e}']), "{out}");
        }
    }
}
