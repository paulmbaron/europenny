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

/// True when the tokens of a ref appear next to each other in `text` as a
/// whole: not joined by a hyphen to a letter or digit before or after it.
/// `1234567` is in `Vertrag 1234567/02` but not in `Vertrag 1234567-02`,
/// which names another number.
pub(crate) fn ref_in_text(text: &str, needle: &[String]) -> bool {
    if needle.is_empty() {
        return false;
    }
    let chars: Vec<char> = text.to_lowercase().chars().collect();
    // Alphanumeric runs with their char spans, as `tokens` splits them.
    let mut spans: Vec<(String, usize, usize)> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_alphanumeric() {
            let start = i;
            while i < chars.len() && chars[i].is_alphanumeric() {
                i += 1;
            }
            spans.push((chars[start..i].iter().collect(), start, i));
        } else {
            i += 1;
        }
    }
    let joined = |hyphen: usize, other: usize| {
        chars.get(hyphen) == Some(&'-') && chars.get(other).is_some_and(|c| c.is_alphanumeric())
    };
    spans.windows(needle.len()).any(|w| {
        let equal = w.iter().zip(needle).all(|((t, _, _), n)| t == n);
        let (Some(first), Some(last)) = (w.first(), w.last()) else {
            return false;
        };
        let before = first.1 >= 2 && joined(first.1 - 1, first.1 - 2);
        let after = joined(last.2, last.2 + 1);
        equal && !before && !after
    })
}

/// Lowercase with umlauts and sharp s spelled out: `ä` and `ae` compare equal.
pub(crate) fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(char::to_lowercase) {
        match c {
            'ä' => out.push_str("ae"),
            'ö' => out.push_str("oe"),
            'ü' => out.push_str("ue"),
            'ß' => out.push_str("ss"),
            other => out.push(other),
        }
    }
    out
}

/// Legal forms, folded and without dots: a name with one of them names the
/// same party as the name without it, but not as the name with another.
const LEGAL_FORMS: &[&str] = &[
    "ag",
    "bv",
    "co",
    "corp",
    "eg",
    "ek",
    "ev",
    "gbr",
    "gmbh",
    "haftungsbeschraenkt",
    "inc",
    "kg",
    "kgaa",
    "limited",
    "llc",
    "ltd",
    "mbh",
    "nv",
    "ohg",
    "partg",
    "plc",
    "sa",
    "sarl",
    "se",
    "ug",
    "vvag",
];

/// A party name split into its name tokens and its legal forms. Folded,
/// dots dropped (`e.V.` is `ev`), the part after `//` (a city the bank
/// appends) ignored, runs of single letters joined (`e V` is `ev`). Digit
/// tokens are kept: "Parkhaus 1" is not "Parkhaus 2".
pub(crate) fn name_parts(name: &str) -> (Vec<String>, Vec<String>) {
    let head = name.split("//").next().unwrap_or(name);
    let folded = fold(head).replace('.', "");
    // (token, made of single letters)
    let mut raw: Vec<(String, bool)> = Vec::new();
    for t in folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
    {
        let letter = t.chars().count() == 1 && t.chars().all(char::is_alphabetic);
        match raw.last_mut() {
            Some((prev, true)) if letter => prev.push_str(t),
            _ => raw.push((t.to_string(), letter)),
        }
    }
    let (legal, name): (Vec<String>, Vec<String>) = raw
        .into_iter()
        .map(|(t, _)| t)
        .partition(|t| LEGAL_FORMS.contains(&t.as_str()));
    let name = name
        .into_iter()
        .filter(|t| t.chars().count() > 1 || t.chars().all(|c| c.is_ascii_digit()))
        .collect();
    (name, legal)
}

/// True when two party names name the same party: the same name tokens
/// (digit tokens included) and no conflicting legal form. A legal form
/// missing on one side is fine; two different ones are not.
pub(crate) fn same_party(a: &str, b: &str) -> bool {
    let (na, la) = name_parts(a);
    let (nb, lb) = name_parts(b);
    let mut la = la;
    let mut lb = lb;
    la.sort();
    lb.sort();
    !na.is_empty() && na == nb && (la.is_empty() || lb.is_empty() || la == lb)
}

/// Words too common in payee names to tie a payee to a party on their own,
/// folded. Short on purpose: business-type and country words only.
const GENERIC_NAME_WORDS: &[&str] = &[
    "leasing",
    "bank",
    "sparkasse",
    "versicherung",
    "versicherungen",
    "service",
    "services",
    "deutschland",
    "germany",
    "europe",
    "international",
    "holding",
    "gruppe",
    "group",
    "finance",
    "financial",
    "inkasso",
];

/// A distinctive name token both names share: at least five letters, not
/// a legal form, not a [`GENERIC_NAME_WORDS`] word. Banks abbreviate and
/// truncate payee names, so one shared distinctive word is a fair hint
/// ("BW Mitarbeiter Fahrzeuge" and "Beispiel-Werke Mitarbeiter-Fahrzeuge
/// Leasing GmbH" share "mitarbeiter").
pub(crate) fn shared_name_token(a: &str, b: &str) -> Option<String> {
    let distinctive = |name: &str| -> Vec<String> {
        name_parts(name)
            .0
            .into_iter()
            .filter(|t| t.chars().filter(|c| c.is_alphabetic()).count() >= 5)
            .filter(|t| !GENERIC_NAME_WORDS.contains(&t.as_str()))
            .collect()
    };
    let tb = distinctive(b);
    distinctive(a).into_iter().find(|t| tb.contains(t))
}

/// True when two different party names share most of their name tokens:
/// more than half of the longer one's.
pub(crate) fn similar_party(a: &str, b: &str) -> bool {
    let (na, _) = name_parts(a);
    let (nb, _) = name_parts(b);
    let common = na.iter().filter(|t| nb.contains(t)).count();
    common > 0 && common * 2 > na.len().max(nb.len()) && !same_party(a, b)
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
