//! Small text helpers shared by the tools.

use kontor_bank::format_minor;

/// Minor units as a decimal amount with two digits, for example `-49.90`.
pub(crate) fn money(minor: i64) -> String {
    format_minor(minor, 2)
}

/// One line: line breaks become ` / `, runs of whitespace one space.
pub(crate) fn one_line(s: &str) -> String {
    s.split(['\n', '\r'])
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" / ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// At most `max` characters of one line; a cut is marked with `...`.
pub(crate) fn short(s: &str, max: usize) -> String {
    let line = one_line(s);
    if line.chars().count() <= max {
        return line;
    }
    let keep: String = line.chars().take(max.saturating_sub(3)).collect();
    format!("{}...", keep.trim_end())
}

/// Timing of a due date relative to `as_of`: `OVERDUE 14d`, `TODAY` or `in 6d`.
pub(crate) fn timing(days_until: i64) -> String {
    match days_until {
        d if d < 0 => format!("OVERDUE {}d", -d),
        0 => "TODAY".to_string(),
        d => format!("in {d}d"),
    }
}

/// Edit distance between two strings, by characters.
pub(crate) fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = Vec::with_capacity(b.len() + 1);
        cur.push(i + 1);
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != *cb);
            let best = (prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1);
            cur.push(best);
        }
        prev = cur;
    }
    prev[b.len()]
}

/// Lowercase alphanumeric tokens: `"LV-4711/0815"` gives `lv`, `4711`, `0815`.
pub(crate) fn tokens(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

/// True when the tokens of `needle` appear next to each other, in order, in `hay`.
pub(crate) fn contains_tokens(hay: &[String], needle: &[String]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_and_lines() {
        assert_eq!(money(-4990), "-49.90");
        assert_eq!(money(5), "0.05");
        assert_eq!(one_line("a\r\n b\n\nc  d"), "a / b / c d");
        assert_eq!(short("abcdef", 10), "abcdef");
        assert_eq!(short("abcdefghijkl", 8), "abcde...");
        assert_eq!(short("\u{fc}\u{fc}\u{fc}\u{fc}\u{fc}", 4), "\u{fc}...");
    }

    #[test]
    fn timing_words() {
        assert_eq!(timing(-14), "OVERDUE 14d");
        assert_eq!(timing(0), "TODAY");
        assert_eq!(timing(6), "in 6d");
    }

    #[test]
    fn distance_and_tokens() {
        assert_eq!(edit_distance("lease-4711", "lease-4711"), 0);
        assert_eq!(edit_distance("lease-4712", "lease-4711"), 1);
        assert_eq!(edit_distance("", "abc"), 3);
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        assert_eq!(tokens("LV-4711/0815 x"), ["lv", "4711", "0815", "x"]);
        let hay = tokens("Leasingrate Vertrag LV-4711/0815 11/2026");
        assert!(contains_tokens(&hay, &tokens("lv 4711")));
        assert!(!contains_tokens(&hay, &tokens("BL-4711")));
        assert!(!contains_tokens(&hay, &[]));
    }
}
