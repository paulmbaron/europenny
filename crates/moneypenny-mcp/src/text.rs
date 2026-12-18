//! Small text helpers shared by the tools.
//!
//! The name and reference matching lives in `moneypenny_facts::matching`, so the
//! intake uses the same rules; it is re-exported here unchanged.

use moneypenny_bank::format_minor;

pub(crate) use moneypenny_facts::matching::{
    edit_distance, fold, ref_in_text, same_party, shared_name_token, similar_party,
};

#[cfg(test)]
pub(crate) use moneypenny_facts::matching::{name_parts, tokens};

/// Minor units as a decimal amount with two digits, for example `-49.90`.
pub(crate) fn money(minor: i64) -> String {
    format_minor(minor, 2)
}

/// One line: line breaks (CR, LF, U+0085, U+2028, U+2029) become ` / `,
/// tabs and other control characters a space, runs of whitespace one space.
/// Every text answer passes sheet and bank values through this, so a value
/// can never forge a line of output.
pub(crate) fn one_line(s: &str) -> String {
    s.split(['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}'])
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" / ")
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_and_lines() {
        assert_eq!(money(-4990), "-49.90");
        assert_eq!(money(5), "0.05");
        assert_eq!(one_line("a\r\n b\n\nc  d"), "a / b / c d");
        assert_eq!(
            one_line("a\u{2028}b\u{2029}c\u{85}d\te\u{1b}[2Jf\u{7}g"),
            "a / b / c / d e [2Jf g"
        );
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
        let hay = "Leasingrate Vertrag LV-4711/0815 11/2026";
        assert!(ref_in_text(hay, &tokens("lv 4711")));
        assert!(!ref_in_text(hay, &tokens("BL-4711")));
    }

    #[test]
    fn folding_and_party_names() {
        assert_eq!(fold("Prämie Größe ÜBER"), "praemie groesse ueber");
        assert_eq!(fold("Praemie"), "praemie");
        let (name, legal) = name_parts("Sportverein Beispiel e. V.");
        assert_eq!(name, ["sportverein", "beispiel"]);
        assert_eq!(legal, ["ev"]);
        let (name, legal) = name_parts("Muster GmbH & Co. KG//Musterstadt");
        assert_eq!(name, ["muster"]);
        assert_eq!(legal, ["gmbh", "co", "kg"]);
        assert_eq!(name_parts("Parkhaus 1 Beispielstadt").0.len(), 3);
        // Same party: case, umlauts, a missing legal form.
        assert!(same_party("Beispiel Fitness GmbH", "BEISPIEL FITNESS"));
        assert!(same_party("Bäckerei Muster", "Baeckerei Muster GmbH"));
        assert!(same_party(
            "Funknetz Beispiel GmbH",
            "Funknetz Beispiel GmbH//Musterstadt"
        ));
        // Not the same: a number, another legal form, another word.
        assert!(!same_party(
            "Parkhaus 1 Beispielstadt",
            "Parkhaus 2 Beispielstadt"
        ));
        assert!(!same_party("Beispiel Sport AG", "Beispiel Sport GmbH"));
        assert!(!same_party(
            "Beispiel Leasing GmbH",
            "Beispiel Auto Leasing GmbH"
        ));
        assert!(!same_party("GmbH", "GmbH"));
        // Similar: most tokens shared.
        assert!(similar_party(
            "Beispiel Leasing GmbH",
            "Beispiel Auto Leasing GmbH"
        ));
        assert!(similar_party(
            "Parkhaus 1 Beispielstadt",
            "Parkhaus 2 Beispielstadt"
        ));
        assert!(!similar_party(
            "Beispiel Fitness GmbH",
            "Beispiel Versicherung AG"
        ));
        assert!(!similar_party("Beispiel Fitness GmbH", "Beispiel Fitness"));
    }

    #[test]
    fn refs_in_purpose_text_are_whole() {
        let r = tokens("1234567");
        assert!(ref_in_text("Vertrag 1234567", &r));
        assert!(ref_in_text("Ref. 5550001111/1234567 RATE", &r));
        assert!(ref_in_text("Vertrag 1234567 - Rate 02", &r));
        assert!(!ref_in_text("Vertrag 1234567-02", &r));
        assert!(!ref_in_text("Vertrag 02-1234567", &r));
        assert!(!ref_in_text("Vertrag 12345678", &r));
        // A ref with its own hyphen still matches as a whole.
        let plate = tokens("XX-A 1234");
        assert!(ref_in_text("RATE XX-A 1234:01.12.2026", &plate));
        assert!(!ref_in_text("RATE XX-A 1234-B", &plate));
        assert!(!ref_in_text("anything", &[]));
    }

    #[test]
    fn distinctive_shared_name_tokens() {
        assert_eq!(
            shared_name_token(
                "BW Mitarbeiter Fahrzeuge",
                "Beispiel-Werke Mitarbeiter-Fahrzeuge Leasing GmbH"
            )
            .as_deref(),
            Some("mitarbeiter")
        );
        // Generic words, legal forms and short words do not count.
        assert_eq!(
            shared_name_token("Muster Leasing GmbH", "Other Leasing GmbH"),
            None
        );
        assert_eq!(shared_name_token("ABC Bank AG", "ABC Haus AG"), None);
        assert_eq!(
            shared_name_token("Inkasso Nord GmbH", "Funkbeispiel GmbH"),
            None
        );
        assert_eq!(
            shared_name_token("MÜLLERHAUS HV", "Muellerhaus Verwaltung").as_deref(),
            Some("muellerhaus")
        );
    }
}
