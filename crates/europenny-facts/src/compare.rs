//! When two stated values are one value, for every place that compares two
//! papers: the check, the card, the index and the search. See "Comparison"
//! in docs/SCHEMA.md.
//!
//! The test is what a good adviser would bother the person with. A cent
//! between two rates changes nothing; another number, date, identifier or
//! flag does. Whether two wordings mean the same is for the session to
//! judge: they are no conflict, and every place says that they differ.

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
    /// Texts in other words: said, never raised as a conflict.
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
        (Value::Text(_), _) | (_, Value::Text(_)) if !is_code(kind) => Agreement::Wording,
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

/// Keys whose texts stand for one of a set or one thing, not for a sentence.
fn is_code(kind: Option<KeyKind>) -> bool {
    matches!(
        kind,
        Some(KeyKind::Identifier | KeyKind::Class | KeyKind::Flag)
    )
}

/// Two texts of one key. Spaces and case never tell two apart (an IBAN in
/// groups of four). Otherwise an identifier, flag or class differs, and any
/// other text is wording: whether the words mean the same is not decided
/// here.
fn texts(kind: Option<KeyKind>, a: &str, b: &str) -> Agreement {
    let squeeze = |s: &str| -> String {
        s.chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect()
    };
    if squeeze(a) == squeeze(b) {
        Agreement::Same
    } else if is_code(kind) {
        Agreement::Differs
    } else {
        Agreement::Wording
    }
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

    /// Words are never a conflict, whatever they say; typed values are
    /// compared as such under any key.
    #[test]
    fn words_never_contradict_and_typed_values_do() {
        for (key, a, b) in [
            ("vehicle_model", "Q 510 Kombi (used)", "Q 510"),
            ("early_exit", "possible at any time", "excluded"),
            ("payment_frequency", "monthly", "yearly"),
            ("notice_period", "3 months", "3 weeks to the end of a month"),
        ] {
            assert_eq!(txt(key, a, b), Agreement::Wording, "{a} / {b}");
        }
        assert_eq!(
            txt("early_exit", "Not possible", "not  possible"),
            Agreement::Same
        );
        assert_eq!(
            cmp(
                "notice_period",
                (num("3"), "months"),
                (text("3 months"), "")
            ),
            Agreement::Wording
        );
        let day = |s| Value::Date(crate::parse_iso_date(s).unwrap());
        for key in ["vehicle_model", "some_term"] {
            for (a, b) in [
                ((num("10"), "%"), (num("5"), "%")),
                ((num("3"), "months"), (num("3"), "weeks")),
                ((day("2027-01-01"), ""), (day("2027-01-02"), "")),
                ((Value::Bool(true), ""), (Value::Bool(false), "")),
            ] {
                assert_eq!(cmp(key, a, b), Agreement::Differs);
            }
            assert_eq!(
                cmp(key, (num("300.00"), "EUR"), (num("300.01"), "EUR")),
                Agreement::Rounding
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
        assert_eq!(
            txt("gap_cover", "included", "not included"),
            Agreement::Differs
        );
        assert_eq!(txt("steuerklasse", "I", "III"), Agreement::Differs);
        assert_eq!(txt("sf_klasse", "SF 12", "SF 11"), Agreement::Differs);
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
