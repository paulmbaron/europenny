//! Calendar dates without time of day or time zone.
//!
//! Bank exports carry booking dates only, so a small proleptic Gregorian
//! date type is all the crate needs. Conversions to and from a day count use
//! the civil-calendar algorithms by Howard Hinnant.

use std::fmt;
use std::str::FromStr;

use serde::{Serialize, Serializer};

use crate::error::{BankError, Result};

/// A calendar date. Ordering is chronological.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    year: i32,
    month: u8,
    day: u8,
}

/// True for Gregorian leap years.
fn is_leap(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// Number of days in a month, or 0 for a month outside 1..=12.
pub fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        2 => 28,
        _ => 0,
    }
}

impl Date {
    /// A valid date in the years 1 to 9999, or `None`.
    pub fn new(year: i32, month: u8, day: u8) -> Option<Date> {
        if !(1..=9999).contains(&year) || day == 0 || day > days_in_month(year, month) {
            return None;
        }
        Some(Date { year, month, day })
    }

    /// The date with the day clamped to the length of the month. `month_index`
    /// counts months as `year * 12 + (month - 1)`.
    pub(crate) fn from_month_index(month_index: i64, day: u8) -> Date {
        let year = i32::try_from(month_index.div_euclid(12)).unwrap_or(i32::MAX);
        let month = u8::try_from(month_index.rem_euclid(12) + 1).unwrap_or(1);
        let day = day.clamp(1, days_in_month(year, month).max(1));
        Date { year, month, day }
    }

    /// Months counted as `year * 12 + (month - 1)`.
    pub(crate) fn month_index(self) -> i64 {
        i64::from(self.year) * 12 + i64::from(self.month) - 1
    }

    /// Year.
    pub fn year(self) -> i32 {
        self.year
    }

    /// Month, 1 to 12.
    pub fn month(self) -> u8 {
        self.month
    }

    /// Day of month, 1 to 31.
    pub fn day(self) -> u8 {
        self.day
    }

    /// Days since 1970-01-01 (negative before).
    pub fn epoch_days(self) -> i64 {
        let m = i64::from(self.month);
        let d = i64::from(self.day);
        let y = i64::from(self.year) - i64::from(m <= 2);
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let mp = if m > 2 { m - 3 } else { m + 9 };
        let doy = (153 * mp + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    /// The date `days` after 1970-01-01.
    pub fn from_epoch_days(days: i64) -> Date {
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = yoe + era * 400 + i64::from(m <= 2);
        Date {
            year: i32::try_from(y).unwrap_or(i32::MAX),
            month: u8::try_from(m).unwrap_or(1),
            day: u8::try_from(d).unwrap_or(1),
        }
    }

    /// The date `n` days later (earlier for negative `n`).
    pub fn add_days(self, n: i64) -> Date {
        Date::from_epoch_days(self.epoch_days() + n)
    }

    /// Signed number of days from `other` to `self`.
    pub fn days_since(self, other: Date) -> i64 {
        self.epoch_days() - other.epoch_days()
    }

    /// Day of week, 0 = Monday to 6 = Sunday.
    pub fn weekday(self) -> u8 {
        u8::try_from((self.epoch_days() + 3).rem_euclid(7)).unwrap_or(0)
    }

    /// The date itself on Monday to Friday, else the following Monday.
    /// Bank holidays are not considered.
    pub fn next_business_day(self) -> Date {
        match self.weekday() {
            5 => self.add_days(2),
            6 => self.add_days(1),
            _ => self,
        }
    }

    /// Parse `YYYY-MM-DD`.
    pub fn parse_iso(s: &str) -> Result<Date> {
        Date::parse_with(s, "yyyy-mm-dd")
    }

    /// Parse with a pattern made of `dd`, `mm`, `yyyy` and literal characters,
    /// for example `dd.mm.yyyy`. Day and month accept one or two digits; the
    /// year needs four. Surrounding whitespace is ignored.
    pub fn parse_with(s: &str, pattern: &str) -> Result<Date> {
        let err = |reason: &str| BankError::Date {
            input: s.to_string(),
            reason: reason.to_string(),
        };
        let pat: Vec<char> = pattern.chars().collect();
        let text: Vec<char> = s.trim().chars().collect();
        let (mut i, mut j) = (0usize, 0usize);
        let (mut year, mut month, mut day) = (None, None, None);
        let token_at = |i: usize, tok: &str| -> bool {
            let t: Vec<char> = tok.chars().collect();
            pat.len() >= i + t.len() && pat[i..i + t.len()] == t[..]
        };
        let read_digits = |j: &mut usize, min: usize, max: usize| -> Option<u32> {
            let start = *j;
            let mut value = 0u32;
            while *j < text.len() && *j - start < max {
                let Some(digit) = text[*j].to_digit(10) else {
                    break;
                };
                value = value * 10 + digit;
                *j += 1;
            }
            if *j - start < min { None } else { Some(value) }
        };
        while i < pat.len() {
            if token_at(i, "yyyy") {
                let v = read_digits(&mut j, 4, 4).ok_or_else(|| err("expected a 4-digit year"))?;
                year = Some(i32::try_from(v).map_err(|_| err("year out of range"))?);
                i += 4;
            } else if token_at(i, "mm") {
                let v = read_digits(&mut j, 1, 2).ok_or_else(|| err("expected a month"))?;
                month = Some(u8::try_from(v).map_err(|_| err("month out of range"))?);
                i += 2;
            } else if token_at(i, "dd") {
                let v = read_digits(&mut j, 1, 2).ok_or_else(|| err("expected a day"))?;
                day = Some(u8::try_from(v).map_err(|_| err("day out of range"))?);
                i += 2;
            } else {
                if text.get(j) != Some(&pat[i]) {
                    return Err(err(&format!("does not match pattern {pattern:?}")));
                }
                i += 1;
                j += 1;
            }
        }
        if j != text.len() {
            return Err(err(&format!("trailing text after pattern {pattern:?}")));
        }
        match (year, month, day) {
            (Some(y), Some(m), Some(d)) => {
                Date::new(y, m, d).ok_or_else(|| err("no such calendar day"))
            }
            _ => Err(err(&format!("pattern {pattern:?} needs dd, mm and yyyy"))),
        }
    }

    /// Check that a pattern contains `dd`, `mm` and `yyyy`.
    pub(crate) fn validate_pattern(pattern: &str) -> bool {
        pattern.contains("yyyy") && pattern.contains("mm") && pattern.contains("dd")
    }
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

impl FromStr for Date {
    type Err = BankError;

    fn from_str(s: &str) -> Result<Date> {
        Date::parse_iso(s)
    }
}

impl Serialize for Date {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Date {
        Date::parse_iso(s).unwrap()
    }

    #[test]
    fn new_validates_calendar() {
        assert!(Date::new(2024, 2, 29).is_some());
        assert!(Date::new(2026, 2, 29).is_none());
        assert!(Date::new(1900, 2, 29).is_none());
        assert!(Date::new(2000, 2, 29).is_some());
        assert!(Date::new(2026, 4, 31).is_none());
        assert!(Date::new(2026, 13, 1).is_none());
        assert!(Date::new(2026, 1, 0).is_none());
    }

    #[test]
    fn epoch_round_trip() {
        assert_eq!(d("1970-01-01").epoch_days(), 0);
        assert_eq!(d("2000-03-01").epoch_days(), 11_017);
        for n in [-800_000, -1, 0, 1, 59, 60, 10_000, 20_819, 2_000_000] {
            assert_eq!(Date::from_epoch_days(n).epoch_days(), n);
        }
        assert_eq!(Date::from_epoch_days(20_819), d("2027-01-01"));
    }

    #[test]
    fn add_days_and_difference() {
        assert_eq!(d("2026-02-27").add_days(2), d("2026-03-01"));
        assert_eq!(d("2026-03-01").add_days(-1), d("2026-02-28"));
        assert_eq!(d("2026-03-01").days_since(d("2026-01-31")), 29);
    }

    #[test]
    fn weekday_and_business_day() {
        // 2026-10-03 is a Saturday.
        assert_eq!(d("2026-10-03").weekday(), 5);
        assert_eq!(d("2026-10-03").next_business_day(), d("2026-10-05"));
        assert_eq!(d("2026-10-04").next_business_day(), d("2026-10-05"));
        assert_eq!(d("2026-10-05").next_business_day(), d("2026-10-05"));
        assert_eq!(d("1970-01-01").weekday(), 3);
    }

    #[test]
    fn parse_german_format() {
        assert_eq!(
            Date::parse_with("01.10.2026", "dd.mm.yyyy").unwrap(),
            d("2026-10-01")
        );
        assert_eq!(
            Date::parse_with(" 1.2.2026 ", "dd.mm.yyyy").unwrap(),
            d("2026-02-01")
        );
        assert!(Date::parse_with("31.09.2026", "dd.mm.yyyy").is_err());
        assert!(Date::parse_with("01.10.26", "dd.mm.yyyy").is_err());
        assert!(Date::parse_with("01-10-2026", "dd.mm.yyyy").is_err());
        assert!(Date::parse_with("01.10.2026 12:30", "dd.mm.yyyy").is_err());
        assert!(Date::parse_with("", "dd.mm.yyyy").is_err());
    }

    #[test]
    fn parse_iso_and_display() {
        let date: Date = "2026-12-04".parse().unwrap();
        assert_eq!(date.to_string(), "2026-12-04");
        assert_eq!((date.year(), date.month(), date.day()), (2026, 12, 4));
        assert!(Date::parse_iso("2026-1-4x").is_err());
        assert!(Date::parse_with("2026-01-04", "yyyy-mm").is_err());
    }

    #[test]
    fn month_index_clamps_day() {
        let jan31 = d("2026-01-31");
        let feb = Date::from_month_index(jan31.month_index() + 1, 31);
        assert_eq!(feb, d("2026-02-28"));
        assert_eq!(
            Date::from_month_index(jan31.month_index() + 2, 31),
            d("2026-03-31")
        );
        assert_eq!(days_in_month(2026, 13), 0);
    }

    #[test]
    fn pattern_validation() {
        assert!(Date::validate_pattern("dd.mm.yyyy"));
        assert!(!Date::validate_pattern("dd.mm.yy"));
    }

    #[test]
    fn serializes_as_iso_string() {
        let json = serde_json::to_string(&d("2026-01-05")).unwrap();
        assert_eq!(json, "\"2026-01-05\"");
    }
}
