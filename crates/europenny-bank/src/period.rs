//! The one month a booking's purpose names, if it reliably names one.
//!
//! Read conservatively: "no period" is the normal answer, and anything
//! doubtful is no period. Read are the month names of `normalize.rs` as
//! whole words, with or without a year, and `MM/YYYY`, `MM.YYYY`, `MM-YYYY`
//! and `YYYY-MM` between spaces. Short names, and "Mai", "May" and "March",
//! which are also ordinary words or surnames, count only next to a year.
//! Without a year it is the period nearest to the booking date. A full date
//! is passed over.
//!
//! The whole purpose names nothing when it names two months, when a month
//! stands beside a day or a short or reference number, after a word for a
//! number, a contract or an open range ("Rechnung", "Mietbeginn", "ab"), or
//! when the period is more than 11 months from the booking.

use crate::date::Date;
use crate::normalize::{fold_tokens, month_number};

/// Farthest a named period may be from the booking's month, in months.
const MAX_MONTHS: i64 = 11;

/// Words after which a month or number is a reference or an open range.
const NOT_BEFORE: [&str; 17] = [
    "ab", "seit", "bis", "vom", "since", "from", "until", "rg", "re", "ref", "id", "no", "invoice",
    "contract", "kunde", "konto", "order",
];

/// The same as the end of a compound word.
const NOT_BEFORE_ENDS: [&str; 6] = ["nr", "nummer", "number", "vertrag", "rechnung", "beginn"];

/// One piece of a purpose.
enum Item {
    /// A numeric month and year, as a month index.
    Period(i64),
    /// A full date.
    Date,
    /// Digits only.
    Number(String),
    /// Any other word, folded.
    Word(String),
}

/// The month `purpose` names, as a month index
/// (see [`Date::from_month_index`]), for a booking on `booked`.
pub(crate) fn named_period(purpose: &str, booked: Date) -> Option<i64> {
    let items = items(purpose);
    let mut named: Option<i64> = None;
    // Short names without a year name nothing, but may contradict.
    let mut bare: Vec<i64> = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let before = i.checked_sub(1).and_then(|j| items.get(j));
        let after = items.get(i + 1);
        let period = match item {
            Item::Period(p) => {
                if [before, after]
                    .iter()
                    .any(|n| matches!(n, Some(Item::Number(_))))
                {
                    return None;
                }
                *p
            }
            Item::Word(w) => {
                let Some(month) = month_number(w) else {
                    continue;
                };
                if is_short(before) || is_short(after) {
                    return None;
                }
                let needs_year = w.len() <= 3 || w == "sept" || w == "march";
                let near = nearest(month, booked);
                match (year(before), year(after)) {
                    (_, Some(y)) => y * 12 + month - 1,
                    // "2026 Oktober": the number may be anything, unless it
                    // agrees with the booking date.
                    (Some(y), None) if near.div_euclid(12) == y => near,
                    (Some(_), None) => return None,
                    (None, None) if needs_year => {
                        bare.push(month);
                        continue;
                    }
                    (None, None) => near,
                }
            }
            Item::Date | Item::Number(_) => continue,
        };
        let reference = matches!(before, Some(Item::Word(w))
            if NOT_BEFORE.contains(&w.as_str()) || NOT_BEFORE_ENDS.iter().any(|e| w.ends_with(e)));
        if reference || named.is_some_and(|n| n != period) {
            return None;
        }
        named = Some(period);
    }
    named.filter(|n| {
        bare.iter().all(|m| *m == n.rem_euclid(12) + 1)
            && (n - booked.month_index()).abs() <= MAX_MONTHS
    })
}

fn items(purpose: &str) -> Vec<Item> {
    let mut out = Vec::new();
    for run in purpose.split_whitespace() {
        let bare = run.trim_matches(|c: char| ",;:.()".contains(c));
        if let Some(item) = numeric(bare) {
            out.push(item);
            continue;
        }
        out.extend(fold_tokens(run).into_iter().map(|w| {
            if w.chars().all(|c| c.is_ascii_digit()) {
                Item::Number(w)
            } else {
                Item::Word(w)
            }
        }));
    }
    out
}

/// A numeric period or a full date, when `run` is exactly one.
fn numeric(run: &str) -> Option<Item> {
    let sep = run.chars().find(|c| matches!(c, '/' | '.' | '-'))?;
    let parts: Vec<&str> = run.split(sep).collect();
    if !parts.iter().all(|p| p.chars().all(|c| c.is_ascii_digit())) {
        return None;
    }
    let lens: Vec<usize> = parts.iter().map(|p| p.len()).collect();
    let (year, month) = match (lens.as_slice(), sep) {
        ([2, 4], _) => (parts[1], parts[0]),
        ([4, 2], '-') => (parts[0], parts[1]),
        ([1 | 2, 1 | 2, 2 | 4] | [4, 2, 2], _) => return Some(Item::Date),
        _ => return None,
    };
    let month: i64 = month.parse().ok().filter(|m| (1..=12).contains(m))?;
    let year: i64 = year.parse().ok()?;
    Some(Item::Period(year * 12 + month - 1))
}

/// A number of one or two digits: a day, or a year cut short.
fn is_short(item: Option<&Item>) -> bool {
    matches!(item, Some(Item::Number(n)) if n.len() <= 2)
}

/// A four-digit number that can be a year.
fn year(item: Option<&Item>) -> Option<i64> {
    match item {
        Some(Item::Number(n)) if n.len() == 4 => {
            n.parse().ok().filter(|y| (1900..2100).contains(y))
        }
        _ => None,
    }
}

/// The period of `month` nearest to `booked`, counted in days to its first
/// or last day.
fn nearest(month: i64, booked: Date) -> i64 {
    let this = i64::from(booked.year()) * 12 + month - 1;
    let days = |p: &i64| {
        let to_first = Date::from_month_index(*p, 1).days_since(booked);
        let to_last = booked.days_since(Date::from_month_index(*p, 31));
        to_first.max(to_last)
    };
    [this - 12, this, this + 12]
        .into_iter()
        .min_by_key(days)
        .unwrap_or(this)
}

/// `YYYY-MM`.
pub(crate) fn shown(period: i64) -> String {
    let d = Date::from_month_index(period, 1);
    format!("{:04}-{:02}", d.year(), d.month())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::date;

    fn on(booked: &str, purpose: &str) -> Option<String> {
        named_period(purpose, date(booked)).map(shown)
    }

    fn oct(purpose: &str) -> Option<String> {
        on("2026-10-05", purpose)
    }

    #[test]
    fn one_month_is_recognised() {
        for p in [
            "Miete Oktober",
            "MIETE OKTOBER 2026",
            "Rent October 2026, flat B",
            "Miete Okt. 2026",
            "Miete Okt/2026",
            "Miete 2026 Oktober",
            "Miete 10/2026",
            "Miete 10.2026.",
            "Miete (10-2026)",
            "Miete 2026-10",
            "Miete Oktober, Datum 02.11.2026",
        ] {
            assert_eq!(oct(p).as_deref(), Some("2026-10"), "{p}");
        }
        assert_eq!(oct("Miete März 2026").as_deref(), Some("2026-03"));
        assert_eq!(oct("MIETE MÄRZ 2026").as_deref(), Some("2026-03"));
        assert_eq!(oct("Miete Maerz 2026").as_deref(), Some("2026-03"));
    }

    #[test]
    fn without_a_year_it_is_the_nearest_period() {
        assert_eq!(on("2027-01-04", "Miete Dezember").unwrap(), "2026-12");
        assert_eq!(on("2026-12-30", "Miete Januar").unwrap(), "2027-01");
        assert_eq!(on("2026-10-31", "Miete November").unwrap(), "2026-11");
        assert_eq!(on("2026-10-05", "Miete Juni").unwrap(), "2026-06");
    }

    #[test]
    fn anything_doubtful_is_no_period() {
        for p in [
            "",
            "Miete",
            // A full date, a day, a short year.
            "Miete 12.05.2026",
            "Miete 2026-05-12",
            "Zahlung vom 3. November 2026",
            "Miete Oktober 26",
            // Numbers of something else.
            "Rechnung 10/2026",
            "Rechnung Oktober 2026",
            "Mietvertrag 10/2026",
            "Mietvertrag Oktober 2026",
            "Mietbeginn Oktober",
            "Stromrechnung 10/2026",
            "Rechnungsnr. 10/2026",
            "Vertrag 05-2026",
            "RE-2026-10",
            "2026-10-0042",
            "Beitrag 4711 10/2026",
            "Beitrag 10/2026 4711",
            "Beitrag 13/2026",
            "Beitrag 10/2026/7",
            // More than one period, or a range.
            "Miete Oktober und November",
            "Miete Oktober 2026 November 2026",
            "Miete Okt-Dez 2026",
            "Miete 10/2026 - 11/2026",
            "Miete 10-12/2026",
            "Miete Oktober 11/2026",
            "Miete ab Oktober 2026",
            "Miete Oktober 2026 (10/2026)",
            "Rent since 05/2026",
            // Not a whole word, or an abbreviation without a year.
            "Oktobermiete",
            "Miete Okt",
            "Jan Beispiel",
            // Too far away to be what is paid.
            "Miete Oktober 2019",
            "Miete 10/2025",
            "Kd 2020 Oktober",
        ] {
            assert_eq!(oct(p), None, "{p}");
        }
    }

    #[test]
    fn may_and_march_need_a_year() {
        let may = |p: &str| on("2026-05-04", p);
        for p in [
            "Rent, may be late",
            "May Beispiel",
            "Miete Mai",
            "March Ltd",
            "Miete an Familie Mai",
        ] {
            assert_eq!(may(p), None, "{p}");
        }
        assert_eq!(may("Miete Mai 2026").unwrap(), "2026-05");
        assert_eq!(may("Rent May 2026").unwrap(), "2026-05");
        assert_eq!(may("Rent March 2026").unwrap(), "2026-03");
        // Beside a real month the word makes the text doubtful.
        assert_eq!(may("Rent April, may be late"), None);
    }
}
