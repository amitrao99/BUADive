//! Making untrusted text safe to print on a terminal.

/// Code points that move the cursor, reorder text, show nothing or look like an
/// ordinary space, or have no agreed glyph. Sorted, inclusive.
const HIDDEN: &[(u32, u32)] = &[
    (0x0000, 0x001F),
    (0x007F, 0x00A0),
    (0x00AD, 0x00AD),
    (0x034F, 0x034F),
    (0x0600, 0x0605),
    (0x061C, 0x061C),
    (0x06DD, 0x06DD),
    (0x070F, 0x070F),
    (0x0890, 0x0891),
    (0x08E2, 0x08E2),
    (0x115F, 0x1160),
    (0x1680, 0x1680),
    (0x17B4, 0x17B5),
    (0x180B, 0x180F),
    (0x2000, 0x200F),
    (0x2028, 0x202F),
    (0x205F, 0x206F),
    (0x2800, 0x2800),
    (0x3000, 0x3000),
    (0x3164, 0x3164),
    (0xE000, 0xF8FF),
    (0xFDD0, 0xFDEF),
    (0xFE00, 0xFE0F),
    (0xFEFF, 0xFEFF),
    (0xFFA0, 0xFFA0),
    (0xFFF0, 0xFFFC),
    (0x110BD, 0x110BD),
    (0x110CD, 0x110CD),
    (0x13430, 0x13440),
    (0x16FE4, 0x16FE4),
    (0x1BCA0, 0x1BCA3),
    (0x1D173, 0x1D17A),
    // Unassigned planes, tag characters, supplementary selectors, private use.
    (0x40000, 0x10FFFF),
];

/// Marks that attach to the character before them.
const COMBINING: &[(u32, u32)] = &[
    (0x0300, 0x036F),
    (0x0483, 0x0489),
    (0x0591, 0x05BD),
    (0x0610, 0x061A),
    (0x064B, 0x065F),
    (0x1AB0, 0x1AFF),
    (0x1DC0, 0x1DFF),
    (0x20D0, 0x20FF),
    (0xFE20, 0xFE2F),
];

const TRUNCATION_MARK: &str = "…[truncated]";

fn in_ranges(c: char, ranges: &[(u32, u32)]) -> bool {
    let point = u32::from(c);
    ranges.iter().any(|&(lo, hi)| (lo..=hi).contains(&point))
}

/// Whether a character must never reach the terminal as it is.
pub(crate) fn is_hidden(c: char) -> bool {
    // The last two code points of every plane are permanent non-characters.
    u32::from(c) & 0xFFFE == 0xFFFE || in_ranges(c, HIDDEN)
}

pub(crate) fn is_combining_mark(c: char) -> bool {
    in_ranges(c, COMBINING)
}

/// Makes untrusted text safe for a terminal. Invisible, control and reordering
/// characters become visible escapes, and backslashes are doubled so that the
/// result cannot be confused with text that merely looks like an escape.
pub fn display_safe(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for (position, c) in s.chars().enumerate() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            // A leading mark would attach to whatever was printed before this string.
            c if is_hidden(c) || (position == 0 && is_combining_mark(c)) => {
                out.extend(c.escape_unicode());
            }
            c => out.push(c),
        }
    }
    out
}

/// Keeps at most `max` characters and says so when something was cut off.
pub fn truncate_chars(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        None => s.to_owned(),
        Some((end, _)) => {
            let kept = s.get(..end).unwrap_or_default();
            format!("{kept}{TRUNCATION_MARK}")
        }
    }
}

#[cfg(test)]
pub(crate) mod testing;

#[cfg(test)]
mod tests {
    use super::testing::Rng;
    use super::*;

    #[test]
    fn escapes_terminal_control_sequences() {
        assert_eq!(display_safe("\x1b[2J\x07"), "\\u{1b}[2J\\u{7}");
        assert_eq!(display_safe("a\u{9b}31m"), "a\\u{9b}31m");
        assert_eq!(display_safe("a\nb\rc\td"), "a\\nb\\rc\\td");
        assert_eq!(display_safe("\0\u{7f}\u{85}"), "\\u{0}\\u{7f}\\u{85}");
    }

    #[test]
    fn escapes_bidi_and_invisible_characters() {
        for c in [
            '\u{202a}',
            '\u{202b}',
            '\u{202c}',
            '\u{202d}',
            '\u{202e}',
            '\u{2066}',
            '\u{2067}',
            '\u{2068}',
            '\u{2069}',
            '\u{200b}',
            '\u{200c}',
            '\u{200d}',
            '\u{200e}',
            '\u{200f}',
            '\u{2060}',
            '\u{feff}',
            '\u{ad}',
            '\u{61c}',
            '\u{2028}',
            '\u{2029}',
            '\u{a0}',
            '\u{202f}',
            '\u{3000}',
            '\u{3164}',
            '\u{ffa0}',
            '\u{fe0f}',
            '\u{e0100}',
            '\u{e0041}',
            '\u{e0001}',
            '\u{180e}',
            '\u{34f}',
            '\u{2800}',
            '\u{fffe}',
            '\u{e000}',
            '\u{10fffd}',
        ] {
            let shown = display_safe(&format!("a{c}b"));
            assert_eq!(
                shown,
                format!("a{}b", c.escape_unicode()),
                "{:x}",
                u32::from(c)
            );
        }
    }

    #[test]
    fn backslashes_cannot_fake_an_escape() {
        assert_eq!(display_safe("\\u{202e}"), "\\\\u{202e}");
        assert_ne!(display_safe("\\n"), display_safe("\n"));
    }

    #[test]
    fn ordinary_unicode_is_unchanged() {
        for s in [
            "Send",
            "Löschen…",
            "e\u{301}t\u{e9}",
            "Ελληνικά",
            "Привет",
            "日本語のテキスト",
            "עברית",
            "emoji 🙂 ™ € — “quotes”",
        ] {
            assert_eq!(display_safe(s), s);
        }
    }

    #[test]
    fn a_leading_combining_mark_is_escaped() {
        assert_eq!(display_safe("\u{338}x"), "\\u{338}x");
    }

    #[test]
    fn truncation_respects_characters_and_is_visible() {
        assert_eq!(truncate_chars("héllo", 5), "héllo");
        assert_eq!(truncate_chars("héllo", 2), "hé…[truncated]");
        assert_eq!(truncate_chars("🙂🙂", 1), "🙂…[truncated]");
        assert_eq!(truncate_chars("abc", 0), "…[truncated]");
        assert_eq!(truncate_chars("", 0), "");
    }

    #[test]
    fn random_input_never_leaks_a_hidden_character() {
        let mut rng = Rng::new(1);
        for _ in 0..4_000 {
            let input = rng.unicode(40);
            let shown = display_safe(&input);
            assert!(!shown.chars().any(is_hidden), "{input:?} -> {shown:?}");
            let max = rng.below(30);
            truncate_chars(&input, max);
        }
    }
}
