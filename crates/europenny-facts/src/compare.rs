//! When two stated values are one value, for every place that compares two
//! papers: the check, the card, the index and the search. See "Comparison"
//! in docs/SCHEMA.md.
//!
//! The test is what a good adviser would bother the person with. A cent
//! between two rates changes nothing; another number, date, identifier or
//! flag does. Whether two wordings mean the same is for the session to
//! judge: they are no conflict, and every place says that they differ.

use std::collections::BTreeSet;

use rust_decimal::Decimal;

use crate::model::Value;
use crate::vocab::{Cadence, KeyDef, KeyKind};
use crate::vocab_check::is_currency_unit;

/// Two amounts of money at most this far apart, in the currency's unit, are
/// one amount: two cents, what rounding net, VAT and gross in another order
/// gives.
pub const ROUNDING: Decimal = Decimal::from_parts(2, 0, 0, false, 2);

/// Below this amount a cent is not rounding: a price per kilometre is often
/// written with a plain `EUR`.
const ROUNDING_FROM: Decimal = Decimal::from_parts(5, 0, 0, false, 0);

/// True for two amounts of money of one currency that differ by rounding at
/// most ([`ROUNDING`], from [`ROUNDING_FROM`] on).
pub fn within_rounding(a: &Decimal, b: &Decimal) -> bool {
    a.abs().min(b.abs()) >= ROUNDING_FROM && a.checked_sub(*b).is_some_and(|d| d.abs() <= ROUNDING)
}

/// How two stated values of one key relate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agreement {
    /// The same value; a unit, or the period of an amount, may be missing on
    /// one side.
    Same,
    /// Two amounts of money within [`ROUNDING`].
    Rounding,
    /// Texts that read differently without a sign that they contradict:
    /// said, never raised as a conflict.
    Wording,
    Differs,
}

impl Agreement {
    /// Anything but a difference someone has to look at.
    pub fn agrees(self) -> bool {
        self != Agreement::Differs
    }

    /// One value for every purpose: nothing to say about it.
    pub fn same_value(self) -> bool {
        matches!(self, Agreement::Same | Agreement::Rounding)
    }
}

/// Compare two values of one key with their units; `def` is the key's
/// vocabulary entry, `None` for a key outside it.
pub fn compare(
    def: Option<&KeyDef>,
    a: &Value,
    a_unit: Option<&str>,
    b: &Value,
    b_unit: Option<&str>,
) -> Agreement {
    let kind = def.map(|d| d.kind);
    let units = match (a_unit, b_unit) {
        (Some(x), Some(y)) => x == y || same_money(def, x, y),
        _ => true,
    };
    match (a, b) {
        _ if a == b => {
            if units {
                Agreement::Same
            } else {
                Agreement::Differs
            }
        }
        (Value::Number(x), Value::Number(y)) => {
            let money = |u: Option<&str>| u.and_then(money_unit).is_some();
            if units && money(a_unit) && money(b_unit) && within_rounding(x, y) {
                Agreement::Rounding
            } else {
                Agreement::Differs
            }
        }
        (Value::Text(x), Value::Text(y)) => texts(kind, x, y),
        // `3` with the unit months against `3 months to the end of a month`.
        (Value::Text(x), Value::Number(y)) => typed_and_text(kind, &y.to_string(), x),
        (Value::Number(x), Value::Text(y)) => typed_and_text(kind, &x.to_string(), y),
        (Value::Text(x), Value::Date(y)) => typed_and_text(kind, &y.to_string(), x),
        (Value::Date(x), Value::Text(y)) => typed_and_text(kind, &x.to_string(), y),
        _ => Agreement::Differs,
    }
}

/// The period an amount is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Period {
    Month,
    Quarter,
    Year,
    /// Paid once: another thing than any period.
    Once,
}

/// The currency of an amount of money and the period its unit names. `None`
/// for a price per kilometre or kWh, for cents and for any other unit.
fn money_unit(unit: &str) -> Option<(String, Option<Period>)> {
    let u = unit.trim();
    let (first, rest) = u.split_at(u.find(['/', ' ']).unwrap_or(u.len()));
    let currency = match first {
        "€" => "EUR".to_string(),
        c if c.len() == 3 && is_currency_unit(c) => c.to_uppercase(),
        _ => return None,
    };
    let rest = rest.to_lowercase().replace('.', "");
    let rest = rest.trim_matches(['/', ' ']);
    let word = ["per ", "pro ", "im ", "je "]
        .iter()
        .find_map(|p| rest.strip_prefix(p))
        .unwrap_or(rest)
        .trim();
    let period = match word {
        "" => None,
        "month" | "monthly" | "mo" | "mon" | "monat" | "monatlich" | "mtl" => Some(Period::Month),
        "quarter" | "quarterly" | "quartal" | "vierteljahr" => Some(Period::Quarter),
        "year" | "yearly" | "annum" | "a" | "pa" | "p a" | "jahr" | "jährlich" | "jaehrlich" => {
            Some(Period::Year)
        }
        _ => return None,
    };
    Some((currency, period))
}

/// The currency of a unit of money and how often its period comes round:
/// `EUR/month` is `EUR`, monthly; `EUR` names no period.
pub fn unit_currency(unit: &str) -> Option<(String, Option<Cadence>)> {
    let (currency, period) = money_unit(unit)?;
    let cadence = period.and_then(|p| match p {
        Period::Month => Some(Cadence::Monthly),
        Period::Quarter => Some(Cadence::Quarterly),
        Period::Year => Some(Cadence::Yearly),
        Period::Once => None,
    });
    Some((currency, cadence))
}

/// True when `unit` is money for a named period (`EUR/month`).
pub(crate) fn names_period(unit: &str) -> bool {
    money_unit(unit).is_some_and(|(_, p)| p.is_some())
}

/// True for two units of one currency whose periods do not contradict: a
/// period one side leaves out is the key's own cadence, else unsaid.
fn same_money(def: Option<&KeyDef>, a: &str, b: &str) -> bool {
    let (Some((ca, pa)), Some((cb, pb))) = (money_unit(a), money_unit(b)) else {
        return false;
    };
    let of_key = match def.and_then(|d| d.cadence) {
        Some(Cadence::Monthly) => Some(Period::Month),
        Some(Cadence::Quarterly) => Some(Period::Quarter),
        Some(Cadence::Yearly) => Some(Period::Year),
        Some(Cadence::OneOff) => Some(Period::Once),
        _ => None,
    };
    ca == cb
        && match (pa.or(of_key), pb.or(of_key)) {
            (Some(x), Some(y)) => x == y,
            _ => true,
        }
}

/// A number or date on one side, text on the other: they contradict when
/// the text has no number or another one.
fn typed_and_text(kind: Option<KeyKind>, typed: &str, text: &str) -> Agreement {
    if matches!(kind, Some(KeyKind::Identifier | KeyKind::Class)) || numbers(text).is_empty() {
        return Agreement::Differs;
    }
    texts(kind, typed, text)
}

/// Two texts of one key. Spaces and case never tell two apart (an IBAN in
/// groups of four). An identifier, flag or class must be equal otherwise.
/// Elsewhere texts contradict when each has a number the other lacks (`X
/// 430` and `X 430 Coupé` share theirs), when one number has another unit of
/// time, or when only one of them denies or excludes something; a typed key
/// also when a side has no number. All else is wording.
fn texts(kind: Option<KeyKind>, a: &str, b: &str) -> Agreement {
    let squeeze = |s: &str| -> String {
        s.chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect()
    };
    if squeeze(a) == squeeze(b) {
        return Agreement::Same;
    }
    let (na, nb) = (numbers(a), numbers(b));
    let typed = match kind {
        Some(KeyKind::Identifier | KeyKind::Class | KeyKind::Flag) => return Agreement::Differs,
        Some(KeyKind::Text) | None => false,
        Some(_) => true,
    };
    let lacks = |x: &BTreeSet<Token>, y: &BTreeSet<Token>| {
        x.iter().any(|t| !y.iter().any(|u| t.matches(u)))
    };
    if (lacks(&na, &nb) && lacks(&nb, &na))
        || (typed && (na.is_empty() || nb.is_empty()))
        || other_time(a, b)
        || denies(a) != denies(b)
    {
        Agreement::Differs
    } else {
        Agreement::Wording
    }
}

/// The words of a text, lowercase, without punctuation around them.
fn words(s: &str) -> Vec<String> {
    s.split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
        })
        .filter(|w| !w.is_empty())
        .collect()
}

fn has_digit(s: &str) -> bool {
    s.chars().any(|c| c.is_ascii_digit())
}

/// A word with a digit: a number or date in one notation, or a code.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Token {
    text: String,
    /// The digits with their separators, when letters stand around them
    /// (`430d`, `kd-4711`).
    digits: String,
    letters: bool,
}

impl Token {
    fn of(word: &str) -> Self {
        let text = in_one_notation(word);
        let digits = in_one_notation(text.trim_matches(|c: char| !c.is_ascii_digit()));
        let letters = text.chars().any(char::is_alphabetic);
        Token {
            text,
            digits,
            letters,
        }
    }

    /// The same, or one names only the number of the other (`430` and
    /// `430d`); two codes with other letters are two.
    fn matches(&self, o: &Token) -> bool {
        self.text == o.text || (self.letters != o.letters && self.digits == o.digits)
    }
}

/// `1.500,00` and `1500` as one number, `17.04.2029` as `2029-04-17`.
fn in_one_notation(word: &str) -> String {
    if let Ok(d) = chrono::NaiveDate::parse_from_str(word, "%d.%m.%Y") {
        return d.to_string();
    }
    if word.is_empty() || !word.chars().all(|c| c.is_ascii_digit() || ".,".contains(c)) {
        return word.to_string();
    }
    // The last separator is the decimal one, unless three digits follow it
    // alone or it repeats.
    let decimal = word.rfind(['.', ',']).filter(|i| {
        let sep = &word[*i..=*i];
        word.matches(sep).count() == 1
            && (word.len() - i - 1 != 3 || word[..*i].contains(['.', ',']))
    });
    let digits = |s: &str| -> String { s.chars().filter(char::is_ascii_digit).collect() };
    let plain = match decimal {
        Some(i) => format!("{}.{}", digits(&word[..i]), digits(&word[i..])),
        None => digits(word),
    };
    plain
        .parse::<Decimal>()
        .map_or(plain, |d| d.normalize().to_string())
}

fn numbers(s: &str) -> BTreeSet<Token> {
    let words = words(s);
    let with_digit = words.iter().filter(|w| has_digit(w));
    with_digit.map(|w| Token::of(w)).collect()
}

/// The unit of time a word names, in English or German.
fn time_unit(word: &str) -> Option<u8> {
    const UNITS: &[&[&str]] = &[
        &["day", "days", "tag", "tage", "tagen"],
        &["week", "weeks", "woche", "wochen"],
        &["month", "months", "monat", "monate", "monaten"],
        &["quarter", "quarters", "quartal", "quartale", "quartalen"],
        &["year", "years", "jahr", "jahre", "jahren"],
    ];
    let at = UNITS.iter().position(|u| u.contains(&word))?;
    u8::try_from(at).ok()
}

/// True when one number is followed by another unit of time in each text:
/// `3 months` against `3 weeks`.
fn other_time(a: &str, b: &str) -> bool {
    let spans = |s: &str| -> BTreeSet<(Token, u8)> {
        let w = words(s);
        w.iter()
            .zip(w.iter().skip(1))
            .filter(|(n, _)| has_digit(n))
            .filter_map(|(n, u)| Some((Token::of(n), time_unit(u)?)))
            .collect()
    };
    let (x, y) = (spans(a), spans(b));
    x.iter().any(|(n, u)| {
        let mut same = y.iter().filter(|(m, _)| m == n).peekable();
        same.peek().is_some() && same.all(|(_, v)| v != u)
    })
}

/// True when the text denies or excludes something, in English or German.
fn denies(s: &str) -> bool {
    const WORDS: &[&str] = &[
        "no",
        "not",
        "none",
        "never",
        "neither",
        "nor",
        "without",
        "waived",
        "cannot",
        "impossible",
        "nein",
        "nicht",
        "nie",
        "niemals",
        "ohne",
        "weder",
        "noch",
        "unmöglich",
        "entfällt",
        "entfallen",
    ];
    const STEMS: &[&str] = &["exclu", "kein", "ausgeschl", "ausschl", "ausgenommen"];
    let w = words(s);
    w.iter().enumerate().any(|(i, x)| {
        // `Contract No. 4711` denies nothing; `noch` does only with `weder`.
        let number_sign = x == "no" && w.get(i + 1).is_some_and(|n| has_digit(n));
        let still = x == "noch" && !w.iter().any(|v| v == "weder");
        !number_sign
            && !still
            && (WORDS.contains(&x.as_str())
                || x.ends_with("n't")
                || STEMS.iter().any(|t| x.starts_with(t)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vocab::Vocabulary;

    fn num(s: &str) -> Value {
        Value::Number(s.parse().unwrap())
    }

    fn text(s: &str) -> Value {
        Value::Text(s.into())
    }

    fn cmp(key: &str, a: (Value, &str), b: (Value, &str)) -> Agreement {
        let v = Vocabulary::standard().unwrap();
        let given = |u| Some(u).filter(|u: &&str| !u.is_empty());
        let (ua, ub) = (given(a.1), given(b.1));
        let one = compare(v.key(key), &a.0, ua, &b.0, ub);
        let two = compare(v.key(key), &b.0, ub, &a.0, ua);
        assert_eq!(one, two, "the order of the papers decides nothing");
        one
    }

    fn txt(key: &str, a: &str, b: &str) -> Agreement {
        cmp(key, (text(a), ""), (text(b), ""))
    }

    #[test]
    fn cents_of_rounding_are_one_amount() {
        let m = |a: &str, b: &str, u: &'static str| cmp("monthly_rate", (num(a), u), (num(b), u));
        assert_eq!(m("271.30", "271.31", "EUR"), Agreement::Rounding);
        assert_eq!(m("271.30", "271.32", "EUR"), Agreement::Rounding);
        assert_eq!(m("271.30", "271.33", "EUR"), Agreement::Differs);
        assert_eq!(m("271.30", "271.30", "EUR"), Agreement::Same);
        // Small amounts, prices per unit, cents, other units, no unit.
        assert_eq!(m("0.31", "0.32", "EUR"), Agreement::Differs);
        assert_eq!(m("7.31", "7.32", "EUR/km"), Agreement::Differs);
        assert_eq!(m("7.31", "7.32", "ct/kWh"), Agreement::Differs);
        assert_eq!(m("31.31", "31.32", "ct"), Agreement::Differs);
        assert_eq!(m("48.01", "48.02", "kWh"), Agreement::Differs);
        assert_eq!(m("7.31", "7.32", ""), Agreement::Differs);
        assert_eq!(
            cmp("nominal_rate", (num("5.01"), "%"), (num("5.02"), "%")),
            Agreement::Differs
        );
        assert_eq!(
            cmp("monthly_rate", (num("9.01"), "EUR"), (num("9.02"), "CHF")),
            Agreement::Differs
        );
    }

    #[test]
    fn a_period_only_one_side_names_is_no_difference() {
        let y = |a: &'static str, b: &'static str| cmp("pay", (num("90000"), a), (num("90000"), b));
        assert_eq!(y("EUR/year", "EUR"), Agreement::Same);
        assert_eq!(y("EUR p.a.", "EUR/Jahr"), Agreement::Same);
        assert_eq!(y("€", "EUR per month"), Agreement::Same);
        assert_eq!(y("EUR/year", "EUR/month"), Agreement::Differs);
        assert_eq!(y("EUR/km", "EUR"), Agreement::Differs);
        assert_eq!(y("EUR/year", "CHF"), Agreement::Differs);
        // The key names the period the unit leaves out.
        assert_eq!(
            cmp(
                "monthly_rate",
                (num("300"), "EUR"),
                (num("300"), "EUR/year")
            ),
            Agreement::Differs
        );
        assert_eq!(
            cmp(
                "yearly_salary_gross",
                (num("90000"), "EUR"),
                (num("90000.00"), "EUR/year")
            ),
            Agreement::Same
        );
    }

    #[test]
    fn other_words_are_wording_and_said() {
        for (key, a, b) in [
            ("vehicle_model", "Q 510 Kombi (used)", "Q 510"),
            ("vehicle_model", "Q 510d Kombi", "Q 510"),
            (
                "withdrawal_right",
                "Fourteen days from signature, in writing",
                "Within 14 days of receiving the confirmation",
            ),
            (
                "notice_terms",
                "3 months",
                "3 months, but only after the minimum term",
            ),
            ("notice_terms", "up to 1.500,00 EUR", "at most 1500 EUR"),
            ("notice_terms", "ends 17.04.2029", "until 2029-04-17"),
            ("notice_terms", "Contract No. 4711", "contract 4711"),
            ("notice_terms", "noch 3 Monate", "3 Monate"),
            (
                "notice_terms",
                "excluded for used cars",
                "nicht für Gebrauchtwagen",
            ),
        ] {
            assert_eq!(txt(key, a, b), Agreement::Wording, "{a} / {b}");
        }
        assert_eq!(
            cmp("notice_terms", (num("3"), "months"), (text("3 months"), "")),
            Agreement::Wording
        );
    }

    #[test]
    fn texts_that_contradict_are_conflicts() {
        for (key, a, b) in [
            // Another number, another unit of time, a denial on one side.
            ("vehicle_model", "Q 510", "Q 530 Kombi"),
            ("discount_terms", "10 % on the list price", "5 %"),
            ("notice_terms", "3 months", "3 weeks"),
            ("notice_terms", "3 Monate", "3 Jahre zum Monatsende"),
            ("early_exit", "possible at any time", "excluded"),
            ("early_exit", "jederzeit möglich", "ausgeschlossen"),
            ("early_exit", "possible", "not possible"),
            ("early_exit", "möglich", "Eine Kündigung ist nicht möglich"),
            (
                "withdrawal_right",
                "14 days from the day the contract was signed, in text form",
                "none for a contract signed at the dealer's premises",
            ),
            // One word of a fixed list, whatever its case.
            ("payment_frequency", "monthly", "yearly"),
            ("lease_type", "kilometre lease", "residual value lease"),
            ("energy_type", "electricity", "gas"),
        ] {
            assert_eq!(txt(key, a, b), Agreement::Differs, "{a} / {b}");
        }
        assert_eq!(
            txt("payment_frequency", "Monthly", "monthly"),
            Agreement::Same
        );
        // Typed values are compared as such under any key.
        for key in ["vehicle_model", "some_term"] {
            assert_eq!(
                cmp(key, (num("10"), "%"), (num("5"), "%")),
                Agreement::Differs
            );
            let day = |s| Value::Date(crate::parse_iso_date(s).unwrap());
            assert_eq!(
                cmp(key, (day("2027-01-01"), ""), (day("2027-01-02"), "")),
                Agreement::Differs
            );
            assert_eq!(
                cmp(key, (num("300.00"), "EUR"), (num("300.01"), "EUR")),
                Agreement::Rounding
            );
            assert_eq!(
                cmp(key, (num("3"), "months"), (text("6 months"), "")),
                Agreement::Differs
            );
        }
    }

    #[test]
    fn once_is_no_period() {
        let c = |a, b| cmp("setup_fee", (num("90"), a), (num("90"), b));
        assert_eq!(c("EUR", "EUR/month"), Agreement::Differs);
        assert_eq!(c("EUR", "EUR/year"), Agreement::Differs);
        assert_eq!(c("EUR", "€"), Agreement::Same);
        assert!(names_period("EUR/month") && !names_period("EUR"));
        assert_eq!(
            unit_currency("€ pro Monat"),
            Some(("EUR".into(), Some(Cadence::Monthly)))
        );
        assert_eq!(unit_currency("EUR"), Some(("EUR".into(), None)));
        assert_eq!(unit_currency("EUR/km"), None);
    }

    #[test]
    fn codes_flags_and_classes_still_contradict() {
        assert_eq!(
            txt("contract_number", "BL-4711", "BL-4712"),
            Agreement::Differs
        );
        assert_eq!(txt("my_ref", "KD-4711", "KD-4712"), Agreement::Differs);
        assert_eq!(
            txt("my_ref", "KD-4711 (old)", "KD-4712"),
            Agreement::Differs
        );
        assert_eq!(
            txt("my_ref", "KD-4711 (old)", "KD-4711"),
            Agreement::Wording
        );
        assert_eq!(txt("my_term", "3 months", "3 weeks"), Agreement::Differs);
        assert_eq!(txt("my_flag", "yes", "No"), Agreement::Differs);
        assert_eq!(
            txt("gap_cover", "included", "not included"),
            Agreement::Differs
        );
        assert_eq!(txt("steuerklasse", "I", "III"), Agreement::Differs);
        assert_eq!(txt("sf_klasse", "SF 12", "SF 11"), Agreement::Differs);
        assert_eq!(
            txt(
                "notice_period",
                "3 months",
                "3 months to the end of a month"
            ),
            Agreement::Wording
        );
        assert_eq!(
            txt("notice_period", "3 months", "6 months"),
            Agreement::Differs
        );
        assert_eq!(
            txt(
                "counterparty_iban",
                "DE00 1234 5678 9012 3456 78",
                "DE00123456789012345678"
            ),
            Agreement::Same
        );
        assert_eq!(
            cmp(
                "gap_cover",
                (Value::Bool(true), ""),
                (Value::Bool(false), "")
            ),
            Agreement::Differs
        );
    }
}
