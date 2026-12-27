//! Printing text that applications or the model wrote.
//!
//! Every line of it, including each wrapped continuation, starts with a gutter,
//! so it can never be mistaken for something Deskhand itself is saying.

use deskhand_core::sanitize::display_safe;

const MAX_WIDTH: usize = 100;
const MIN_WIDTH: usize = 20;

/// Sanitised for use inside one line of our own output.
///
/// Everything `deskhand_core` hands to the user is already `display_safe`, which
/// doubles backslashes; running it again would misstate the text. So this leaves
/// text with no unsafe character exactly as it is, and escapes only characters
/// that are unsafe (control, reordering, invisible), as defence in depth.
pub fn one_line(text: &str) -> String {
    let mut parts = text.split('\\');
    let first = display_safe(parts.next().unwrap_or_default());
    parts.fold(first, |mut out, part| {
        // `display_safe` escapes a combining mark that starts a string. After a
        // backslash it starts nothing, so give it something to follow.
        let safe = display_safe(&format!("x{part}"));
        out.push('\\');
        out.push_str(safe.strip_prefix('x').unwrap_or(&safe));
        out
    })
}

/// Sanitises and hard-wraps `text`, putting `gutter` before every screen line.
/// Nothing is left out. Always ends with a newline.
pub fn guttered(gutter: &str, text: &str, terminal_width: usize) -> String {
    let room = terminal_width
        .clamp(MIN_WIDTH, MAX_WIDTH)
        .saturating_sub(gutter.len() + 1);
    let mut out = String::new();
    for line in text.split('\n') {
        out.push_str(gutter);
        let mut used = 0;
        for c in one_line(line).chars() {
            // Anything outside ASCII might be double width; assume so, which
            // only ever wraps early.
            let cells = if c.is_ascii() { 1 } else { 2 };
            if used + cells > room {
                out.push('\n');
                out.push_str(gutter);
                used = 0;
            }
            out.push(c);
            used += cells;
        }
        out.push('\n');
    }
    out
}

/// For Deskhand's own messages, which may quote paths and errors: sanitised and
/// indented, but left for the terminal to wrap, so words are not cut up.
pub fn indented(indent: &str, text: &str) -> String {
    text.split('\n')
        .map(|line| format!("{indent}{}\n", one_line(line)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_screen_line_has_the_gutter_and_nothing_is_lost() {
        let text = format!("first\n{}[y] once", " ".repeat(500));
        let out = guttered("  | ", &text, 80);
        assert!(out.lines().all(|l| l.starts_with("  | ")), "{out}");
        assert!(out.lines().all(|l| l.len() <= 79));
        let joined: String = out
            .lines()
            .map(|l| l.strip_prefix("  | ").unwrap())
            .collect();
        assert_eq!(joined, text.replace('\n', ""));
    }

    #[test]
    fn wide_characters_wrap_early() {
        let out = guttered("| ", &"界".repeat(100), 40);
        assert!(out.lines().all(|l| l.chars().count() <= 2 + 18), "{out}");
        assert_eq!(out.matches('界').count(), 100);
    }

    #[test]
    fn silly_widths_are_clamped() {
        for width in [0, 1, 10_000] {
            let out = guttered("| ", &"a".repeat(300), width);
            assert!(out.lines().all(|l| l.len() < MAX_WIDTH));
            assert_eq!(out.matches('a').count(), 300);
        }
    }

    #[test]
    fn own_messages_are_indented_not_cut() {
        let long = "word ".repeat(60);
        assert_eq!(indented("  ", &long), format!("  {long}\n"));
        assert_eq!(indented("> ", "a\n\u{1b}b"), "> a\n> \\u{1b}b\n");
    }

    #[test]
    fn one_line_never_breaks() {
        let out = one_line("/tmp/a\nallowed\t\u{1b}[31m");
        assert!(!out.contains(['\n', '\t', '\u{1b}']), "{out}");
    }

    #[test]
    fn text_that_is_already_safe_is_not_escaped_again() {
        for raw in [
            "a\\b \u{202e} c\nd",
            "\u{301}x",
            "plain \"text\"",
            "\\n",
            "\\\u{301}",
        ] {
            let safe = display_safe(raw);
            assert_eq!(one_line(&safe), safe);
        }
        assert_eq!(one_line("a\u{1b}\\b\n"), "a\\u{1b}\\b\\n");
    }

    #[test]
    fn control_characters_are_made_visible() {
        let out = guttered("| ", "a\u{1b}[2J\rb\u{202e}c\td", 80);
        assert!(!out.contains(['\u{1b}', '\r', '\u{202e}', '\t']), "{out}");
    }
}
