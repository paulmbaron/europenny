//! The one month a booking's purpose names, if it reliably names one.
//!
//! Read conservatively: a period is only taken when nothing about it is
//! doubtful, so "no period" is the normal answer. Recognised, in German and
//! English:
//!
//! - the full name of a month as a whole word, with or without a year
//!   ("Miete Oktober", "Rent November 2026");
//! - a common abbreviation, and the names that are also ordinary words or
//!   surnames ("Mai", "May", "March"), only next to a four-digit year
//!   ("Okt 2026", "Mai 2026");
//! - `MM/YYYY`, `MM.YYYY`, `MM-YYYY` and `YYYY-MM` standing alone between
//!   spaces.
//!
//! Without a year it is the period nearest to the booking date. A full date
//! names no period. Not a period either, because it may be something else:
//! a numeric form right after a word for a number ("Rechnung 10/2026") or
//! beside another number. Nothing is taken from the whole text when it
//! names two months, when a month's name stands beside a day or a two-digit
//! number ("3. November", "Oktober 26"), after a word for an open range
//! ("ab", "since"), or when the period is more than a year from the booking.

use crate::date::Date;

/// Farthest a named period may be from the booking's month, in months.
const MAX_MONTHS: i64 = 12;

/// Words after which a number is a reference, not a period (besides words
/// ending in "nr", "nummer" or "number").
const NUMBER_WORDS: [&str; 24] = [
    "rechnung",
    "rg",
    "re",
    "rn",
    "beleg",
    "vertrag",
    "kunde",
    "kunden",
    "auftrag",
    "order",
    "mandat",
    "ref",
    "referenz",
    "reference",
    "az",
    "id",
    "no",
    "invoice",
    "inv",
    "contract",
    "customer",
    "account",
    "konto",
    "police",
];

/// Words that open or close a range.
const RANGE_WORDS: [&str; 9] = [
    "ab", "seit", "bis", "since", "from", "until", "till", "through", "starting",
];

/// One piece of a purpose.
enum Item {
    /// `MM/YYYY` or another numeric form, as a month index.
    Period(i64),
    /// A full date.
    Date,
    /// Digits only.
    Number(String),
    /// Any other word, lower case.
    Word(String),
}

/// The month `purpose` names, as a month index
/// (see [`Date::from_month_index`]), for a booking on `booked`.
pub(crate) fn named_period(purpose: &str, booked: Date) -> Option<i64> {
    let items = items(purpose);
    // Every month named (1 to 12), and the periods that are certain.
    let mut months: Vec<i64> = Vec::new();
    let mut periods: Vec<i64> = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let before = i.checked_sub(1).and_then(|j| items.get(j));
        let after = items.get(i + 1);
        let period = match item {
            Item::Period(p) => {
                let reference = matches!(before, Some(Item::Word(w)) if is_number_word(w));
                if reference || is_number(before) || is_number(after) {
                    continue;
                }
                Some(*p)
            }
            Item::Word(w) => {
                let Some((month, needs_year)) = month_word(w) else {
                    continue;
                };
                if is_short(before) || is_short(after) {
                    return None;
                }
                let nearest = nearest(month, booked);
                let period = match (year(before), year(after)) {
                    (_, Some(y)) => Some(y * 12 + month - 1),
                    // "2026 Oktober": the number may be anything, unless it
                    // agrees with the booking date.
                    (Some(y), None) if nearest.div_euclid(12) == y => Some(nearest),
                    (Some(_), None) => return None,
                    (None, None) => (!needs_year).then_some(nearest),
                };
                months.push(month);
                period
            }
            Item::Date | Item::Number(_) => continue,
        };
        if matches!(before, Some(Item::Word(w)) if RANGE_WORDS.contains(&w.as_str())) {
            return None;
        }
        periods.extend(period);
    }
    let named = *periods.first()?;
    let one = periods.iter().all(|p| *p == named)
        && months.iter().all(|m| *m == named.rem_euclid(12) + 1)
        && (named - booked.month_index()).abs() <= MAX_MONTHS;
    one.then_some(named)
}

fn items(purpose: &str) -> Vec<Item> {
    let mut out = Vec::new();
    for run in purpose.split_whitespace() {
        let bare = run.trim_matches(|c: char| ",;:.()[]!?\"'".contains(c));
        if let Some(item) = numeric(bare) {
            out.push(item);
            continue;
        }
        for w in run.split(|c: char| !c.is_alphanumeric()) {
            if w.is_empty() {
                continue;
            }
            out.push(if w.chars().all(|c| c.is_ascii_digit()) {
                Item::Number(w.to_string())
            } else {
                Item::Word(w.to_lowercase())
            });
        }
    }
    out
}

/// A numeric period or a full date, when `run` is exactly one.
fn numeric(run: &str) -> Option<Item> {
    let sep = run.chars().find(|c| !c.is_ascii_digit())?;
    if !matches!(sep, '/' | '.' | '-') {
        return None;
    }
    let parts: Vec<&str> = run.split(sep).collect();
    if !parts
        .iter()
        .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
    {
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

fn is_number(item: Option<&Item>) -> bool {
    matches!(item, Some(Item::Number(_)))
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

fn is_number_word(w: &str) -> bool {
    NUMBER_WORDS.contains(&w) || ["nr", "nummer", "number"].iter().any(|e| w.ends_with(e))
}

/// The month a lower-case word names, and whether it only counts next to a
/// year.
fn month_word(w: &str) -> Option<(i64, bool)> {
    Some(match w {
        "januar" | "jänner" | "january" => (1, false),
        "jan" => (1, true),
        "februar" | "february" => (2, false),
        "feb" => (2, true),
        "märz" | "maerz" => (3, false),
        "march" | "mär" | "mrz" | "mar" => (3, true),
        "april" => (4, false),
        "apr" => (4, true),
        "mai" | "may" => (5, true),
        "juni" | "june" => (6, false),
        "jun" => (6, true),
        "juli" | "july" => (7, false),
        "jul" => (7, true),
        "august" => (8, false),
        "aug" => (8, true),
        "september" => (9, false),
        "sep" | "sept" => (9, true),
        "oktober" | "october" => (10, false),
        "okt" | "oct" => (10, true),
        "november" => (11, false),
        "nov" => (11, true),
        "dezember" | "december" => (12, false),
        "dez" | "dec" => (12, true),
        _ => return None,
    })
}

/// The period of `month` nearest to `booked`, counted in days to its first
/// or last day.
fn nearest(month: i64, booked: Date) -> i64 {
    let year = i64::from(booked.year());
    let days = |p: &i64| {
        let to_first = Date::from_month_index(*p, 1).days_since(booked);
        let to_last = booked.days_since(Date::from_month_index(*p, 31));
        to_first.max(to_last).max(0)
    };
    [year - 1, year, year + 1]
        .map(|y| y * 12 + month - 1)
        .into_iter()
        .min_by_key(days)
        .unwrap_or(year * 12 + month - 1)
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
            "Miete Oktober 2026 (10/2026)",
            "Miete Oktober, Datum 02.11.2026",
            "Rechnung Oktober 2026",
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
            "Rent since 05/2026",
            // Not a whole word, or an abbreviation without a year.
            "Oktobermiete",
            "Miete Okt",
            "Jan Beispiel",
            // Too far away to be what is paid.
            "Mietvertrag Oktober 2019",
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
