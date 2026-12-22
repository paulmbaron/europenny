//! Careful matching of party names and reference numbers, shared by the MCP
//! server (cross-check of subjects against bank series) and the intake
//! (which subject a new document belongs to).
//!
//! The rules lean towards a missed match over a false one: digit tokens
//! count ("Parkhaus 1" is not "Parkhaus 2"), a differing legal form names
//! another party, and sharing one word is never "the same name".

/// Edit distance between two strings, by characters.
pub fn edit_distance(a: &str, b: &str) -> usize {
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
pub fn tokens(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

/// The tokens of a reference number worth matching: at least five letters
/// or digits, at least one of them a digit. Short or purely alphabetic
/// values (`A`, `none`) give `None`: they would match by accident.
pub fn ref_tokens(s: &str) -> Option<Vec<String>> {
    let alnum = s.chars().filter(|c| c.is_alphanumeric()).count();
    let digit = s.chars().any(|c| c.is_ascii_digit());
    (alnum >= 5 && digit).then(|| tokens(s))
}

/// True when the tokens of a ref appear next to each other in `text` as a
/// whole: not joined by a hyphen to a letter or digit before or after it.
/// `1234567` is in `Vertrag 1234567/02` but not in `Vertrag 1234567-02`,
/// which names another number.
pub fn ref_in_text(text: &str, needle: &[String]) -> bool {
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
pub fn fold(s: &str) -> String {
    if s.is_ascii() {
        return s.to_ascii_lowercase();
    }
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
pub fn name_parts(name: &str) -> (Vec<String>, Vec<String>) {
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
pub fn same_party(a: &str, b: &str) -> bool {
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
/// a legal form, not a generic business word. Banks abbreviate and
/// truncate payee names, so one shared distinctive word is a fair hint
/// ("BW Mitarbeiter Fahrzeuge" and "Beispiel-Werke Mitarbeiter-Fahrzeuge
/// Leasing GmbH" share "mitarbeiter").
pub fn shared_name_token(a: &str, b: &str) -> Option<String> {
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
pub fn similar_party(a: &str, b: &str) -> bool {
    let (na, _) = name_parts(a);
    let (nb, _) = name_parts(b);
    let common = na.iter().filter(|t| nb.contains(t)).count();
    common > 0 && common * 2 > na.len().max(nb.len()) && !same_party(a, b)
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn ref_tokens_need_length_and_a_digit() {
        assert_eq!(
            ref_tokens("BL-4711"),
            Some(vec!["bl".into(), "4711".into()])
        );
        assert_eq!(ref_tokens("4711"), None);
        assert_eq!(ref_tokens("abcdef"), None);
        assert_eq!(ref_tokens("XX-AB 123").map(|t| t.len()), Some(3));
    }

    #[test]
    fn folding_and_party_names() {
        assert_eq!(fold("Prämie Größe ÜBER"), "praemie groesse ueber");
        let (name, legal) = name_parts("Sportverein Beispiel e. V.");
        assert_eq!(name, ["sportverein", "beispiel"]);
        assert_eq!(legal, ["ev"]);
        let (name, legal) = name_parts("Muster GmbH & Co. KG//Musterstadt");
        assert_eq!(name, ["muster"]);
        assert_eq!(legal, ["gmbh", "co", "kg"]);
        assert!(same_party("Beispiel Fitness GmbH", "BEISPIEL FITNESS"));
        assert!(same_party("Bäckerei Muster", "Baeckerei Muster GmbH"));
        assert!(!same_party(
            "Parkhaus 1 Beispielstadt",
            "Parkhaus 2 Beispielstadt"
        ));
        assert!(!same_party("Beispiel Sport AG", "Beispiel Sport GmbH"));
        assert!(!same_party("GmbH", "GmbH"));
        assert!(similar_party(
            "Beispiel Leasing GmbH",
            "Beispiel Auto Leasing GmbH"
        ));
        assert!(!similar_party(
            "Beispiel Fitness GmbH",
            "Beispiel Versicherung AG"
        ));
        assert!(!similar_party("Beispiel Fitness GmbH", "Beispiel Fitness"));
    }

    #[test]
    fn refs_in_text_are_whole() {
        let r = tokens("1234567");
        assert!(ref_in_text("Vertrag 1234567", &r));
        assert!(!ref_in_text("Vertrag 1234567-02", &r));
        assert!(!ref_in_text("Vertrag 12345678", &r));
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
        assert_eq!(
            shared_name_token("Muster Leasing GmbH", "Other Leasing GmbH"),
            None
        );
    }
}
