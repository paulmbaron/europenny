//! Text normalization for grouping bookings by counterparty and purpose.

/// Legal-form and filler tokens dropped from payee names.
const LEGAL_FORMS: &[&str] = &[
    "ag",
    "co",
    "eg",
    "ek",
    "gbr",
    "gmbh",
    "haftungsbeschraenkt",
    "inc",
    "kg",
    "kgaa",
    "llc",
    "ltd",
    "limited",
    "mbh",
    "nv",
    "ohg",
    "plc",
    "sa",
    "sarl",
    "se",
    "ug",
    "bv",
];

/// Month names (German and English, full and short, folded) by month, from
/// January. Dropped from purposes, so that "Miete Oktober" and "Miete
/// November" share one shape; read as a period by [`crate::period`].
const MONTHS: [&[&str]; 12] = [
    &["januar", "january", "jan"],
    &["februar", "february", "feb"],
    &["maerz", "march", "mar", "mrz"],
    &["april", "apr"],
    &["mai", "may"],
    &["juni", "june", "jun"],
    &["juli", "july", "jul"],
    &["august", "aug"],
    &["september", "sept", "sep"],
    &["oktober", "october", "okt", "oct"],
    &["november", "nov"],
    &["dezember", "december", "dez", "dec"],
];

/// The month (1 to 12) a folded word names.
pub(crate) fn month_number(word: &str) -> Option<i64> {
    (1..)
        .zip(MONTHS)
        .find(|(_, m)| m.contains(&word))
        .map(|(n, _)| n)
}

/// Lowercase, fold German umlauts and sharp s, and turn everything that is
/// not a letter or digit into a space.
fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(char::to_lowercase) {
        match c {
            'ä' => out.push_str("ae"),
            'ö' => out.push_str("oe"),
            'ü' => out.push_str("ue"),
            'ß' => out.push_str("ss"),
            c if c.is_alphanumeric() => out.push(c),
            _ => out.push(' '),
        }
    }
    out
}

/// Normalize a payee name: the base name, without any token that contains a
/// digit.
///
/// Drops everything after `//` (card exports often append a city), folds case
/// and umlauts, removes punctuation, legal forms (GmbH, AG, Ltd and so on),
/// single letters and every token that contains a digit. When nothing is
/// left, the folded text is kept whole.
///
/// This is the stored, searchable name. Grouping into counterparties adds
/// back the digit tokens that recur (see the recurring module): a customer
/// number that stays the same is part of who the counterparty is, a
/// reference that changes with every booking is not.
pub fn normalize_payee(payee: &str) -> String {
    payee_parts(payee).0
}

/// The base name (as [`normalize_payee`]) and the tokens that contain a
/// digit, in order of appearance.
pub(crate) fn payee_parts(payee: &str) -> (String, Vec<String>) {
    let head = payee.split("//").next().unwrap_or(payee);
    let folded = fold(head);
    let mut base: Vec<&str> = Vec::new();
    let mut digits: Vec<String> = Vec::new();
    for t in folded.split_whitespace() {
        if t.chars().any(|c| c.is_ascii_digit()) {
            digits.push(t.to_string());
        } else if t.chars().count() > 1 && !LEGAL_FORMS.contains(&t) {
            base.push(t);
        }
    }
    if base.is_empty() {
        (
            folded.split_whitespace().collect::<Vec<_>>().join(" "),
            Vec::new(),
        )
    } else {
        (base.join(" "), digits)
    }
}

/// True when `query` holds a token with a digit (such as "Parkhaus 1").
pub(crate) fn has_digit_token(query: &str) -> bool {
    query.chars().any(|c| c.is_ascii_digit())
}

/// True when the folded tokens of `query` appear, in order and next to each
/// other, among the folded tokens of `text` (the part before `//`): "Parkhaus
/// 1" matches "PARKHAUS 1 // Musterstadt" but not "Parkhaus 10" or
/// "Parkhaus 2".
pub(crate) fn tokens_match(query: &str, text: &str) -> bool {
    let q = fold(query);
    let q: Vec<&str> = q.split_whitespace().collect();
    let head = text.split("//").next().unwrap_or(text);
    let t = fold(head);
    let t: Vec<&str> = t.split_whitespace().collect();
    !q.is_empty() && t.windows(q.len()).any(|w| w == q.as_slice())
}

/// The shape of a purpose text: words without digits, month names or single
/// letters. Reference numbers and dates vary per booking; the shape does not.
pub(crate) fn purpose_shape(purpose: &str) -> String {
    let folded = fold(purpose);
    folded
        .split_whitespace()
        .filter(|t| t.chars().count() > 1)
        .filter(|t| !t.chars().any(|c| c.is_ascii_digit()))
        .filter(|t| month_number(t).is_none())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The folded words of `s` (lowercase, umlauts folded, punctuation as
/// spaces), in order.
pub(crate) fn fold_tokens(s: &str) -> Vec<String> {
    fold(s).split_whitespace().map(str::to_string).collect()
}

/// Remove spaces and uppercase an IBAN. Returns `None` for an empty value.
pub fn normalize_iban(iban: &str) -> Option<String> {
    let s: String = iban
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_uppercase)
        .collect();
    if s.is_empty() { None } else { Some(s) }
}

/// Collapse runs of whitespace into one space and trim.
pub(crate) fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payee_drops_legal_forms_and_noise() {
        assert_eq!(normalize_payee("Beispiel Fitness GmbH"), "beispiel fitness");
        assert_eq!(
            normalize_payee("BEISPIEL FITNESS GMBH "),
            "beispiel fitness"
        );
        assert_eq!(
            normalize_payee("Streamflix Digital S.a.r.l."),
            "streamflix digital"
        );
        assert_eq!(
            normalize_payee("Bäckerei Größe 0815//Musterstadt/DE"),
            "baeckerei groesse"
        );
        assert_eq!(normalize_payee("Verein e.V."), "verein");
        assert_eq!(
            normalize_payee("Streamflix KD1X Digital  Ltd"),
            normalize_payee("STREAMFLIX DIGITAL LTD")
        );
        assert_eq!(normalize_payee("Musikdienst 4F2A9"), "musikdienst");
    }

    #[test]
    fn payee_parts_keep_digit_tokens_apart() {
        assert_eq!(
            payee_parts("MERCHANT* KD 12345678"),
            ("merchant kd".to_string(), vec!["12345678".to_string()])
        );
        assert_eq!(
            payee_parts("Wohnung 3"),
            ("wohnung".to_string(), vec!["3".to_string()])
        );
        assert_eq!(payee_parts("1234"), ("1234".to_string(), vec![]));
    }

    #[test]
    fn digit_queries_match_whole_tokens() {
        assert!(has_digit_token("Parkhaus 1"));
        assert!(!has_digit_token("Parkhaus"));
        assert!(tokens_match("Parkhaus 1", "PARKHAUS 1 // Musterstadt"));
        assert!(!tokens_match("Parkhaus 1", "Parkhaus 10"));
        assert!(!tokens_match("Parkhaus 1", "Parkhaus 2"));
        assert!(tokens_match("kd 4711", "Versand KD 4711 GmbH"));
        assert!(!tokens_match("", "x"));
    }

    #[test]
    fn payee_falls_back_when_everything_is_dropped() {
        assert_eq!(normalize_payee("GmbH"), "gmbh");
        assert_eq!(normalize_payee("  "), "");
    }

    #[test]
    fn month_names_give_their_number() {
        assert_eq!(month_number("januar"), Some(1));
        assert_eq!(month_number("maerz"), Some(3));
        assert_eq!(month_number("dec"), Some(12));
        assert_eq!(month_number("miete"), None);
    }

    #[test]
    fn purpose_shape_ignores_numbers_and_months() {
        assert_eq!(purpose_shape("Miete Oktober 2026, Whg. 3"), "miete whg");
        assert_eq!(purpose_shape("MIETE 11/2026 Whg 3"), "miete whg");
        assert_eq!(purpose_shape("Ref. 111/222 BEITRAG 10.2026"), "ref beitrag");
    }

    #[test]
    fn iban_normalization() {
        assert_eq!(
            normalize_iban("de00 1234 5678 0000 0000 01").as_deref(),
            Some("DE00123456780000000001")
        );
        assert_eq!(normalize_iban(" "), None);
    }

    #[test]
    fn tokens_fold() {
        assert_eq!(
            fold_tokens("Miete 10/2026, Größe"),
            ["miete", "10", "2026", "groesse"]
        );
        assert!(fold_tokens(" .,").is_empty());
    }

    #[test]
    fn whitespace_collapses() {
        assert_eq!(collapse_ws("  a \t b  c "), "a b c");
    }
}
