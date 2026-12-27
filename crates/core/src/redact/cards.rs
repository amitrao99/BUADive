//! Payment card numbers: Luhn-valid, with a plausible issuer prefix and grouping.

use super::{Span, char_before, run_end};

const MIN_DIGITS: usize = 13;
const MAX_DIGITS: usize = 19;

pub(super) fn card_numbers(text: &[char], spans: &mut Vec<Span>) {
    let groups = digit_groups(text);
    for first in 0..groups.len() {
        numbers_from(text, &groups, first, spans);
    }
}

fn digit_groups(text: &[char]) -> Vec<Span> {
    let mut groups = Vec::new();
    let mut at = 0;
    while at < text.len() {
        let end = run_end(text, at, |c| c.is_ascii_digit());
        if end == at {
            at += 1;
        } else {
            groups.push((at, end));
            at = end;
        }
    }
    groups
}

fn is_separator(c: char) -> bool {
    matches!(
        c,
        ' ' | '-' | '\u{a0}' | '\u{2007}' | '\u{2009}' | '\u{202f}' | '\u{2010}' | '\u{2011}'
    )
}

/// Every card number that starts with group `first`. Looks at no more than
/// `MAX_DIGITS` groups, so the whole scan stays linear.
fn numbers_from(text: &[char], groups: &[Span], first: usize, spans: &mut Vec<Span>) {
    let mut digits: Vec<u32> = Vec::with_capacity(MAX_DIGITS);
    let mut previous: Option<Span> = None;
    let mut number_start = 0;
    for (index, &(start, end)) in groups.iter().skip(first).enumerate() {
        match previous {
            None => number_start = start,
            Some((before_start, before_end)) => {
                let joined = start == before_end + 1
                    && text.get(before_end).is_some_and(|&c| is_separator(c));
                // Cards are printed as 4-4-4-4, 4-6-5 and the like.
                let size = before_end - before_start;
                let fits = if index == 1 {
                    size == 4
                } else {
                    size == 4 || size == 6
                };
                if !joined || !fits || end - start > 7 {
                    return;
                }
            }
        }
        if digits.len() + (end - start) > MAX_DIGITS {
            return;
        }
        let group = text.get(start..end).unwrap_or_default();
        digits.extend(group.iter().filter_map(|c| c.to_digit(10)));
        previous = Some((start, end));
        if digits.len() >= MIN_DIGITS
            && has_issuer_prefix(&digits)
            && luhn(&digits)
            && !inside_decimal(text, number_start, end)
        {
            spans.push((number_start, end));
        }
    }
}

/// Excludes leading digits no issuer uses, which spares timestamps and padding.
fn has_issuer_prefix(digits: &[u32]) -> bool {
    let number = |len: usize| digits.iter().take(len).fold(0, |n, d| n * 10 + d);
    match number(1) {
        4..=6 => true,
        3 => !matches!(number(2), 31..=33),
        2 => (2200..=2720).contains(&number(4)),
        8 => matches!(number(2), 81 | 82),
        9 => number(4) == 9792,
        _ => false,
    }
}

fn luhn(digits: &[u32]) -> bool {
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(i, &d)| match (i % 2, d * 2) {
            (0, _) => d,
            (_, twice) if twice > 9 => twice - 9,
            (_, twice) => twice,
        })
        .sum();
    sum.is_multiple_of(10)
}

/// Digits of a decimal number, such as a calculator result.
fn inside_decimal(text: &[char], start: usize, end: usize) -> bool {
    let digit_at = |i: Option<usize>| {
        i.and_then(|i| text.get(i))
            .is_some_and(|c| c.is_ascii_digit())
    };
    let fraction = match char_before(text, start) {
        Some('.') => digit_at(start.checked_sub(2)),
        // A following comma means a list of values rather than a decimal comma.
        Some(',') => digit_at(start.checked_sub(2)) && text.get(end) != Some(&','),
        _ => false,
    };
    fraction || (text.get(end) == Some(&'.') && digit_at(Some(end + 1)))
}
