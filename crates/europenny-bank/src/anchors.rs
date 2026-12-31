//! Anchors and proven intervals: what the store can prove complete.
//!
//! An anchor is a balance the bank printed or exported: a statement's
//! opening balance (as of the start of its first day) and closing balance
//! (as of the end of its last day), and the day boundaries of a CSV export
//! whose profile maps a running-balance column. Two anchors of one account
//! and currency bound an interval; when the earlier balance plus the live
//! stored bookings between them equals the later balance, the interval is
//! **proven**: no booking of those days is missing from the store, up to
//! errors that cancel out. When it does not close it is **broken**, with the
//! difference, and nothing in it is called proven.
//!
//! Proof is never stored: it is computed from the anchors and the live
//! bookings each time it is read, so retiring a booking, accepting a held
//! row or a late booking inside a proven interval re-evaluates it.
//!
//! Coverage per account then reads, per stretch of days ([`Basis`]):
//! `proven`, `exported` (a CSV export without balances that prove it),
//! `unproven` (a statement without printed balances, or days inside an
//! interval whose balances do not close), `legacy` (bookings imported before coverage was
//! recorded) or `gap` (no source covers the days). Only `proven` and
//! `exported` support the absence of a payment ([`Coverage::support`]).
//! Stretches do not tell an account's currencies apart: one that holds
//! several supports no absence at all.
//!
//! A CSV export gives anchors from its running balance. Rows of one day
//! carry no time, so the balance chain says their order: oldest first or
//! newest first, whichever chains. Per account and day of the file, the
//! balance before its first row (the row's balance minus its amount) is the
//! start of the day; the balance after its last row is the end of the day,
//! except on the file's last day, which may be partial. A day whose balances
//! chain in neither order gives no anchor, with a note.
//!
//! Two anchors at the same moment that agree are one; two that disagree
//! name both sources, that day is unproven and the intervals around it run
//! from the anchors before and after it. Whatever the order they come in,
//! the verdict is the same. An interval sums by booking date unless both of
//! its anchors' sources say they balance by value date, and records which.
//! Days inside an interval that does not close are `unproven` whatever the
//! source, an export too: an absence there cannot be checked.

use std::collections::{BTreeSet, HashMap};

use serde::Serialize;

use crate::coverage::{CoverageRow, Firmness};
use crate::date::Date;
use crate::matching::same_account;
use crate::model::{ParsedRow, Transaction};
use crate::profile::RowOrder;

/// Whether a balance is as of the start or the end of its day.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AnchorAt {
    /// Before the day's first booking.
    Start,
    /// After the day's last booking.
    End,
}

impl AnchorAt {
    /// `start` or `end`.
    pub fn as_str(self) -> &'static str {
        match self {
            AnchorAt::Start => "start",
            AnchorAt::End => "end",
        }
    }

    /// The value of a stored name.
    pub fn parse(s: &str) -> Option<AnchorAt> {
        [AnchorAt::Start, AnchorAt::End]
            .into_iter()
            .find(|a| a.as_str() == s)
    }
}

/// Where an anchor comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AnchorSource {
    /// A statement's printed opening or closing balance.
    Statement,
    /// A row of a CSV export with a running-balance column.
    Import,
}

impl AnchorSource {
    /// `statement` or `import`.
    pub fn as_str(self) -> &'static str {
        match self {
            AnchorSource::Statement => "statement",
            AnchorSource::Import => "import",
        }
    }

    /// The value of a stored name.
    pub fn parse(s: &str) -> Option<AnchorSource> {
        [AnchorSource::Statement, AnchorSource::Import]
            .into_iter()
            .find(|a| a.as_str() == s)
    }
}

/// One balance the bank stated.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Anchor {
    /// The account (never shown in full).
    #[serde(skip)]
    pub account: String,
    /// The day.
    pub date: Date,
    /// The balance in minor units.
    pub balance_minor: i64,
    /// ISO currency code.
    pub currency: String,
    /// As of the start or the end of the day.
    pub at: AnchorAt,
    /// The statement sums by value date (an export never does).
    pub by_value_date: bool,
    /// Statement or import.
    pub source: AnchorSource,
    /// The statement or export file.
    pub source_file: String,
    /// Where in it: `opening balance`, `closing balance` or `line N`.
    pub source_row: String,
}

impl Anchor {
    /// The last day whose bookings the balance includes: its day for an
    /// end-of-day balance, the day before for a start-of-day one.
    pub fn includes_until(&self) -> Date {
        match self.at {
            AnchorAt::End => self.date,
            AnchorAt::Start => self.date.add_days(-1),
        }
    }
}

/// The anchors a CSV export gives, and why some days give none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CsvAnchors {
    /// The anchors, per account and day.
    pub anchors: Vec<Anchor>,
    /// Days whose balances chain in neither order: no anchor, no proof.
    pub notes: Vec<String>,
}

/// True when each row's balance is the previous row's plus its amount.
fn chains(rows: &[&ParsedRow]) -> bool {
    rows.windows(2).all(|w| {
        matches!((w[0].balance_minor, w[1].balance_minor), (Some(a), Some(b)) if a.checked_add(w[1].amount_minor) == Some(b))
    })
}

/// The anchors a CSV export gives, for every account of `rows`. Rows of one
/// day carry no time, so the balance chain says their order: oldest first
/// or newest first in the file, whichever chains (the declared `order`
/// decides only when both do). Per account and day, the balance before its
/// first row (the row's balance minus its amount) is the start of the day
/// and the balance after its last row the end of the day, except on the
/// account's last day in the file (it may be partial). A day whose rows
/// lack a balance gives none; a day whose balances chain in neither order
/// gives none either (not a broken one), with a note.
pub fn csv_anchors(rows: &[ParsedRow], order: Option<RowOrder>, source_file: &str) -> CsvAnchors {
    let mut accounts: Vec<&str> = Vec::new();
    for r in rows {
        if !accounts.iter().any(|a| same_account(a, &r.account)) {
            accounts.push(&r.account);
        }
    }
    let mut out = CsvAnchors::default();
    for account in accounts {
        let mine: Vec<&ParsedRow> = rows
            .iter()
            .filter(|r| same_account(&r.account, account))
            .collect();
        let Some(last_day) = mine.iter().map(|r| r.booking_date).max() else {
            continue;
        };
        let mut days: Vec<Date> = mine.iter().map(|r| r.booking_date).collect();
        days.sort_unstable();
        days.dedup();
        for day in days {
            let in_file: Vec<&ParsedRow> = mine
                .iter()
                .copied()
                .filter(|r| r.booking_date == day)
                .collect();
            if in_file.iter().any(|r| r.balance_minor.is_none()) {
                continue;
            }
            let n = in_file.len();
            let mut reversed = in_file.clone();
            reversed.reverse();
            let both = chains(&in_file) && chains(&reversed);
            let seq = match (chains(&in_file), chains(&reversed)) {
                (true, false) => Some(in_file),
                (false, true) => Some(reversed),
                (true, true) if in_file.len() == 1 => Some(in_file),
                (true, true) => match order {
                    Some(RowOrder::OldestFirst) => Some(in_file),
                    Some(RowOrder::NewestFirst) => Some(reversed),
                    None => None,
                },
                (false, false) => None,
            };
            let Some(seq) = seq else {
                out.notes.push(format!(
                    "no balance anchor for account {}, {day}: the balances of its {n} rows chain {}",
                    crate::findings::masked_account(account),
                    if both {
                        "in both orders and the profile declares none"
                    } else {
                        "in neither order"
                    }
                ));
                continue;
            };
            let anchor = |r: &ParsedRow, balance: i64, at: AnchorAt| Anchor {
                account: account.to_string(),
                date: day,
                balance_minor: balance,
                currency: r.currency.clone(),
                at,
                by_value_date: false,
                source: AnchorSource::Import,
                source_file: source_file.to_string(),
                source_row: format!("line {}", r.line),
            };
            let (first, last) = (seq[0], seq[seq.len() - 1]);
            if let Some(b) = first.balance_minor {
                out.anchors.push(anchor(
                    first,
                    b.saturating_sub(first.amount_minor),
                    AnchorAt::Start,
                ));
            }
            if day < last_day
                && let Some(b) = last.balance_minor
            {
                out.anchors.push(anchor(last, b, AnchorAt::End));
            }
        }
    }
    out
}

/// The interval between two consecutive anchors of one account and
/// currency, with its arithmetic.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProofInterval {
    /// The account (never shown in full).
    #[serde(skip)]
    pub account: String,
    /// ISO currency code.
    pub currency: String,
    /// First day whose bookings it sums.
    pub from: Date,
    /// Last day whose bookings it sums.
    pub to: Date,
    /// The earlier balance.
    pub opening_minor: i64,
    /// The later balance.
    pub closing_minor: i64,
    /// The live stored bookings of the days in between.
    pub bookings_minor: i64,
    /// Closing minus (opening plus bookings): zero when proven.
    pub difference_minor: i64,
    /// The arithmetic closes.
    pub proven: bool,
    /// The bookings were summed by value date (both anchors' sources say
    /// they balance by it); otherwise by booking date.
    pub by_value_date: bool,
    /// Two balances for the same moment that differ: a broken day, no
    /// interval of bookings.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub same_moment: bool,
    /// Where the earlier balance comes from: file and row.
    pub opening_source: String,
    /// Where the later balance comes from: file and row.
    pub closing_source: String,
}

impl ProofInterval {
    /// "2026-10-01 to 2026-10-31: proven" or "...: broken, the balances
    /// differ from the stored bookings by -20.00 EUR (nothing in it is
    /// proven)".
    pub fn sentence(&self) -> String {
        let by = if self.by_value_date {
            " (summed by value date)"
        } else {
            ""
        };
        if self.proven {
            format!("{} to {}: proven{by}", self.from, self.to)
        } else if self.same_moment {
            format!(
                "{}: broken, two balances for the same moment ({} and {}) differ by {} {} (the day is unproven)",
                self.from,
                self.opening_source,
                self.closing_source,
                crate::amount::format_amount(self.difference_minor, &self.currency),
                self.currency
            )
        } else {
            format!(
                "{} to {}: broken, the balances ({} and {}) differ from the stored bookings by {} {}{by} (nothing in it is proven)",
                self.from,
                self.to,
                self.opening_source,
                self.closing_source,
                crate::amount::format_amount(self.difference_minor, &self.currency),
                self.currency
            )
        }
    }
}

/// A booking as the proof needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProofBooking {
    /// The account.
    pub account: String,
    /// Booking date.
    pub date: Date,
    /// Value date, when known.
    pub value_date: Option<Date>,
    /// Signed amount in minor units.
    pub amount_minor: i64,
    /// ISO currency code.
    pub currency: String,
}

impl ProofBooking {
    /// The proof's view of a stored transaction (no value date).
    pub fn of(t: &Transaction) -> ProofBooking {
        ProofBooking {
            account: t.account.clone(),
            date: t.booking_date,
            value_date: None,
            amount_minor: t.amount_minor,
            currency: t.currency.clone(),
        }
    }
}

/// Every interval between consecutive anchors of each account and currency,
/// oldest first per account, with whether its arithmetic closes over the
/// live `bookings`. Anchors that include the same days (the same moment)
/// and state the same balance are one. Anchors of one moment that state
/// different balances are a broken interval of that day naming every
/// source, and that moment bounds no interval: the intervals around it run
/// from the moments before and after it. The verdict does not depend on
/// the order of `anchors`. An interval sums by value date only when both
/// of its anchors are by value date, and records which.
pub fn prove(anchors: &[Anchor], bookings: &[ProofBooking]) -> Vec<ProofInterval> {
    let mut groups: Vec<(&str, &str)> = Vec::new();
    for a in anchors {
        if !groups
            .iter()
            .any(|(acc, cur)| same_account(acc, &a.account) && *cur == a.currency)
        {
            groups.push((&a.account, &a.currency));
        }
    }
    let label = |x: &Anchor| format!("{} {}", x.source_file, x.source_row);
    let mut out = Vec::new();
    for (account, currency) in groups {
        let mut mine: Vec<&Anchor> = anchors
            .iter()
            .filter(|a| same_account(&a.account, account) && a.currency == currency)
            .collect();
        // A total order: the same anchors in any order give the same result.
        mine.sort_by(|a, b| {
            (
                a.includes_until(),
                a.balance_minor,
                a.at == AnchorAt::End,
                label(a),
            )
                .cmp(&(
                    b.includes_until(),
                    b.balance_minor,
                    b.at == AnchorAt::End,
                    label(b),
                ))
        });
        let mut by_booking: Vec<(Date, i64)> = bookings
            .iter()
            .filter(|b| same_account(&b.account, account) && b.currency == currency)
            .map(|b| (b.date, b.amount_minor))
            .collect();
        by_booking.sort_unstable();
        let mut cumulative: Vec<i64> = Vec::with_capacity(by_booking.len() + 1);
        cumulative.push(0);
        for (_, a) in &by_booking {
            let last = cumulative.last().copied().unwrap_or(0);
            cumulative.push(last.saturating_add(*a));
        }
        // The sum of the booking-dated bookings of days `from..=to`.
        let sum_booking = |from: Date, to: Date| -> i64 {
            let lo = by_booking.partition_point(|(d, _)| *d < from);
            let hi = by_booking.partition_point(|(d, _)| *d <= to);
            if hi <= lo {
                return 0;
            }
            cumulative[hi].saturating_sub(cumulative[lo])
        };
        let sum_value = |from: Date, to: Date| -> i64 {
            bookings
                .iter()
                .filter(|b| same_account(&b.account, account) && b.currency == currency)
                .filter(|b| {
                    let d = b.value_date.unwrap_or(b.date);
                    from <= d && d <= to
                })
                .map(|b| b.amount_minor)
                .fold(0i64, i64::saturating_add)
        };
        // One anchor per moment whose anchors agree; a moment whose
        // anchors disagree is a broken day and bounds nothing.
        let mut moments: Vec<&Anchor> = Vec::new();
        let mut i = 0;
        while i < mine.len() {
            let until = mine[i].includes_until();
            let mut j = i;
            while j < mine.len() && mine[j].includes_until() == until {
                j += 1;
            }
            let same = &mine[i..j];
            let (low, high) = (same[0], same[same.len() - 1]);
            if low.balance_minor == high.balance_minor {
                // Agreeing: one, the value-date one when any is.
                moments.push(
                    same.iter()
                        .find(|a| a.by_value_date)
                        .copied()
                        .unwrap_or(low),
                );
            } else {
                let named = |balance: i64| {
                    same.iter()
                        .filter(|a| a.balance_minor == balance)
                        .map(|a| label(a))
                        .collect::<Vec<_>>()
                        .join("; ")
                };
                let others: Vec<String> = same
                    .iter()
                    .filter(|a| a.balance_minor != low.balance_minor)
                    .map(|a| label(a))
                    .collect();
                out.push(ProofInterval {
                    account: account.to_string(),
                    currency: currency.to_string(),
                    from: until,
                    to: until,
                    opening_minor: low.balance_minor,
                    closing_minor: high.balance_minor,
                    bookings_minor: 0,
                    difference_minor: high.balance_minor.saturating_sub(low.balance_minor),
                    proven: false,
                    by_value_date: false,
                    same_moment: true,
                    opening_source: named(low.balance_minor),
                    closing_source: others.join("; "),
                });
            }
            i = j;
        }
        for pair in moments.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let (from, to) = (a.includes_until().add_days(1), b.includes_until());
            let by_value_date = a.by_value_date && b.by_value_date;
            let sum = if by_value_date {
                sum_value(from, to)
            } else {
                sum_booking(from, to)
            };
            let difference = b
                .balance_minor
                .saturating_sub(a.balance_minor.saturating_add(sum));
            out.push(ProofInterval {
                account: account.to_string(),
                currency: currency.to_string(),
                from,
                to,
                opening_minor: a.balance_minor,
                closing_minor: b.balance_minor,
                bookings_minor: sum,
                difference_minor: difference,
                proven: difference == 0,
                by_value_date,
                same_moment: false,
                opening_source: label(a),
                closing_source: label(b),
            });
        }
    }
    out.sort_by(|a, b| (&a.account, a.from, a.to).cmp(&(&b.account, b.from, b.to)));
    out
}

/// What is known about a stretch of days of one account.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Basis {
    /// No source covers the days.
    Gap,
    /// Bookings stored before coverage was recorded.
    Legacy,
    /// A statement without printed balances, or days inside an interval
    /// whose balances do not close (an export's too): bookings read,
    /// completeness not proven.
    Unproven,
    /// A CSV export: its first to last full day, outside an interval whose
    /// balances do not close.
    Exported,
    /// Between two anchors whose arithmetic closes over the stored bookings.
    Proven,
}

impl Basis {
    /// `proven`, `exported`, `unproven`, `legacy`, `gap`.
    pub fn as_str(self) -> &'static str {
        match self {
            Basis::Proven => "proven",
            Basis::Exported => "exported",
            Basis::Unproven => "unproven",
            Basis::Legacy => "legacy",
            Basis::Gap => "gap",
        }
    }

    /// Whether the absence of a booking in such a stretch is a fact: proven
    /// or exported.
    pub fn supports_absence(self) -> bool {
        matches!(self, Basis::Proven | Basis::Exported)
    }
}

/// Consecutive days of one account with one [`Basis`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Stretch {
    /// First day.
    pub from: Date,
    /// Last day.
    pub to: Date,
    /// What is known about them.
    pub basis: Basis,
}

/// The coverage of one account as stretches.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AccountCoverage {
    /// The account (never shown in full).
    #[serde(skip)]
    pub account: String,
    /// The account as shown: its name, else the end of its number.
    pub account_shown: String,
    /// Disjoint stretches, oldest first, from the first covered day to the
    /// last; a day before the first or after the last has no data.
    pub stretches: Vec<Stretch>,
    /// Intervals between anchors that do not close.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub broken: Vec<ProofInterval>,
    /// The person said the account is closed from this day.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_from: Option<Date>,
    /// The person's words for the closing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_words: Option<String>,
    /// The day after the last stretch when the account has bookings on it
    /// that no stretch counts: an export's last day, possibly partial.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partial_day: Option<Date>,
    /// The currencies it holds, when several: the stretches do not say which
    /// of them a source covers, so no day supports an absence.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub currencies: Vec<String>,
}

impl AccountCoverage {
    /// Why no day of it supports an absence, whatever its stretches say:
    /// it holds several currencies. Names the account as `shown`.
    pub fn several_currencies(&self, shown: &str) -> Option<Shortfall> {
        (!self.currencies.is_empty()).then(|| Shortfall::SeveralCurrencies {
            account: shown.to_string(),
            currencies: self.currencies.clone(),
        })
    }

    /// The last day of data: the end of the last stretch.
    pub fn data_ends(&self) -> Option<Date> {
        self.stretches.last().map(|s| s.to)
    }

    /// The basis of `day`; `None` when it lies outside every stretch.
    pub fn basis_on(&self, day: Date) -> Option<Basis> {
        self.stretches
            .iter()
            .find(|s| s.from <= day && day <= s.to)
            .map(|s| s.basis)
    }

    /// How far the data that supports an absence reaches, for the reader:
    /// the last proven or exported day, or the partial day right after it
    /// when that is the last day with bookings.
    /// An account whose only bookings are on one day reaches that day.
    pub fn checked_until(&self) -> Option<Date> {
        match (self.supported_until(), self.partial_day) {
            (Some(u), Some(p)) if self.data_ends() == Some(u) && p == u.add_days(1) => Some(p),
            (Some(u), _) => Some(u),
            (None, p) if self.stretches.is_empty() && self.currencies.is_empty() => p,
            (None, _) => None,
        }
    }

    /// The last day any data reaches: the partial day right after the last
    /// stretch, else the end of the last stretch.
    pub fn reaches(&self) -> Option<Date> {
        match (self.data_ends(), self.partial_day) {
            (Some(e), Some(p)) if p == e.add_days(1) => Some(p),
            (None, p) => p,
            (e, _) => e,
        }
    }

    /// Where its data ends, for the reader: [`Self::checked_until`], or with
    /// several currencies the last day any data reaches, true for each.
    pub fn ends_for_reader(&self) -> Option<Date> {
        if self.currencies.is_empty() {
            self.checked_until()
        } else {
            self.reaches()
        }
    }

    /// The last day that supports an absence.
    pub fn supported_until(&self) -> Option<Date> {
        self.stretches
            .iter()
            .rev()
            .find(|s| s.basis.supports_absence() && self.currencies.is_empty())
            .map(|s| s.to)
    }
}

/// Why the days of an expected payment cannot support its absence on one
/// account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum Shortfall {
    /// The account's data ends before the days asked about.
    DataEnds {
        /// The account as shown.
        account: String,
        /// Its last day of data (`None`: it has none).
        #[serde(skip_serializing_if = "Option::is_none")]
        data_ends: Option<Date>,
    },
    /// Some of the days are a gap, legacy or unproven.
    NotCovered {
        /// The account as shown.
        account: String,
        /// The first such day.
        from: Date,
        /// The last such day.
        to: Date,
        /// What is known about them.
        basis: Basis,
    },
    /// The days are inside an interval whose balances do not close: they
    /// are unproven whatever the source.
    NotClosing {
        /// The account as shown.
        account: String,
        /// The interval's first day.
        from: Date,
        /// Its last day.
        to: Date,
        /// Closing minus (opening plus bookings).
        difference_minor: i64,
        /// ISO currency code.
        currency: String,
    },
    /// The account holds several currencies: no import tells them apart.
    SeveralCurrencies {
        /// The account as shown.
        account: String,
        /// The currencies, in alphabetical order.
        currencies: Vec<String>,
    },
}

impl Shortfall {
    /// The account as shown.
    pub fn account(&self) -> &str {
        match self {
            Shortfall::DataEnds { account, .. }
            | Shortfall::NotCovered { account, .. }
            | Shortfall::NotClosing { account, .. }
            | Shortfall::SeveralCurrencies { account, .. } => account,
        }
    }

    /// One phrase: "account ending 7766 has data only up to 2026-09-30",
    /// "only legacy imports cover account ending 7766 from ... to ...:
    /// import the export or statement covering ... to ... again" or "the
    /// balances of account ending 7766 from ... to ... do not close
    /// (difference -12.00 EUR): ...". A stretch that is not proven or
    /// exported says what to do.
    pub fn phrase(&self) -> String {
        match self {
            Shortfall::DataEnds {
                account,
                data_ends: Some(d),
            } => format!("account {account} has data only up to {d}"),
            Shortfall::DataEnds {
                account,
                data_ends: None,
            } => format!("account {account} has no data"),
            Shortfall::NotCovered {
                account,
                from,
                to,
                basis,
            } => {
                let what = match basis {
                    Basis::Gap => "no source covers",
                    Basis::Legacy => "only legacy imports cover",
                    Basis::Unproven => "only a statement without balances covers",
                    Basis::Exported | Basis::Proven => "nothing proves",
                };
                let todo = if *basis == Basis::Gap {
                    format!("import an export or statement covering {from} to {to}")
                } else {
                    import_again(*from, *to)
                };
                format!("{what} account {account} from {from} to {to}: {todo}")
            }
            Shortfall::NotClosing {
                account,
                from,
                to,
                difference_minor,
                currency,
            } => format!(
                "the balances of account {account} from {from} to {to} do not close (difference {} {currency}): {}",
                crate::amount::format_amount(*difference_minor, currency),
                import_again(*from, *to)
            ),
            Shortfall::SeveralCurrencies {
                account,
                currencies,
            } => format!(
                "account {account} holds {}, and its covered days do not tell them apart",
                currencies.join(" and ")
            ),
        }
    }
}

/// What to do about a legacy or unproven stretch.
pub(crate) fn import_again(from: Date, to: Date) -> String {
    format!("import the export or statement covering {from} to {to} again")
}

/// The coverage of every account: what an assessment of expected payments
/// rests on.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Coverage {
    /// Per account.
    pub accounts: Vec<AccountCoverage>,
}

impl Coverage {
    /// Coverage as a caller without a store asserts it: every account of
    /// `txns` exported from its first booking to the day before its last
    /// (the last day may be partial). For analyses of bookings that came
    /// from complete exports; a store gives its real coverage
    /// ([`crate::Store::coverage_view`]).
    pub fn assumed(txns: &[Transaction]) -> Coverage {
        let mut spans: Vec<(&str, Option<&str>, Date, Date)> = Vec::new();
        for t in txns {
            match spans.iter_mut().find(|s| s.0 == t.account) {
                Some(s) => {
                    s.2 = s.2.min(t.booking_date);
                    s.3 = s.3.max(t.booking_date);
                    if s.1.is_none() {
                        s.1 = t.account_name.as_deref();
                    }
                }
                None => spans.push((
                    &t.account,
                    t.account_name.as_deref(),
                    t.booking_date,
                    t.booking_date,
                )),
            }
        }
        let mut coverage = Coverage {
            accounts: spans
                .into_iter()
                .map(|(account, name, from, to)| {
                    let last_full = to.add_days(-1);
                    AccountCoverage {
                        account: account.to_string(),
                        account_shown: shown(account, name),
                        stretches: if from <= last_full {
                            vec![Stretch {
                                from,
                                to: last_full,
                                basis: Basis::Exported,
                            }]
                        } else {
                            Vec::new()
                        },
                        broken: Vec::new(),
                        closed_from: None,
                        closed_words: None,
                        partial_day: Some(to),
                        currencies: Vec::new(),
                    }
                })
                .collect(),
        };
        coverage.note_currencies(txns.iter().map(|t| (&*t.account, &*t.currency)));
        coverage
    }

    /// Note which accounts hold several currencies, from the account and
    /// currency of everything held (live bookings, stored statements).
    pub fn note_currencies<'a>(&mut self, held: impl Iterator<Item = (&'a str, &'a str)>) {
        let held: BTreeSet<(&str, &str)> = held.collect();
        for a in &mut self.accounts {
            let mine = held
                .iter()
                .filter(|h| h.0 == a.account || same_account(h.0, &a.account));
            let named: BTreeSet<&str> = mine.map(|h| h.1).collect();
            let several = named.iter().filter(|_| named.len() > 1);
            a.currencies = several.map(|c| (*c).to_string()).collect();
        }
    }

    /// The coverage of `account`.
    pub fn account(&self, account: &str) -> Option<&AccountCoverage> {
        self.accounts
            .iter()
            .find(|a| a.account == account)
            .or_else(|| {
                self.accounts
                    .iter()
                    .find(|a| same_account(&a.account, account))
            })
    }

    /// Whether every day of `from..=to` on `account` supports an absence;
    /// otherwise why not. The weakest basis among the days decides
    /// (`proven` only when every day is proven). An account that holds
    /// several currencies supports none.
    pub fn support(&self, account: &str, from: Date, to: Date) -> Result<Basis, Shortfall> {
        let Some(a) = self.account(account) else {
            return Err(Shortfall::DataEnds {
                account: crate::findings::masked_account(account),
                data_ends: None,
            });
        };
        if a.data_ends().is_none_or(|end| end < to) {
            return Err(Shortfall::DataEnds {
                account: a.account_shown.clone(),
                data_ends: a.reaches(),
            });
        }
        let mut weakest = Basis::Proven;
        let mut day = from;
        while day <= to {
            let stretch = a.stretches.iter().find(|s| s.from <= day && day <= s.to);
            let (basis, until) = match stretch {
                Some(s) => (s.basis, s.to.min(to)),
                None => {
                    // Before the first stretch, or between two: a gap up to
                    // the next stretch.
                    let next = a
                        .stretches
                        .iter()
                        .find(|s| s.from > day)
                        .map_or(to, |s| s.from.add_days(-1).min(to));
                    (Basis::Gap, next)
                }
            };
            if !basis.supports_absence() {
                if basis == Basis::Unproven
                    && let Some(b) = a.broken.iter().find(|b| b.from <= day && day <= b.to)
                {
                    return Err(Shortfall::NotClosing {
                        account: a.account_shown.clone(),
                        from: b.from,
                        to: b.to,
                        difference_minor: b.difference_minor,
                        currency: b.currency.clone(),
                    });
                }
                return Err(Shortfall::NotCovered {
                    account: a.account_shown.clone(),
                    from: day,
                    to: until,
                    basis,
                });
            }
            weakest = weakest.min(basis);
            day = until.add_days(1);
        }
        // Last: an end of data or a gap is true of every currency, and
        // balances that do not close name theirs.
        match a.several_currencies(&a.account_shown) {
            Some(several) => Err(several),
            None => Ok(weakest),
        }
    }

    /// The coverage as known on the day after `last`: every stretch ends on
    /// `last` at the latest. A stretch that went on makes the day after
    /// `last` the partial day (the data of that day may be partial).
    pub fn until(&self, last: Date) -> Coverage {
        Coverage {
            accounts: self
                .accounts
                .iter()
                .map(|a| {
                    let clipped = a.stretches.iter().any(|s| s.to > last);
                    AccountCoverage {
                        stretches: a
                            .stretches
                            .iter()
                            .filter(|s| s.from <= last)
                            .map(|s| Stretch {
                                to: s.to.min(last),
                                ..s.clone()
                            })
                            .collect(),
                        broken: a
                            .broken
                            .iter()
                            .filter(|b| b.from <= last)
                            .cloned()
                            .collect(),
                        partial_day: if clipped {
                            Some(last.add_days(1))
                        } else {
                            a.partial_day.filter(|d| *d <= last.add_days(1))
                        },
                        ..a.clone()
                    }
                })
                .collect(),
        }
    }

    /// The newest day of data over all accounts.
    pub fn data_ends(&self) -> Option<Date> {
        self.accounts.iter().filter_map(|a| a.data_ends()).max()
    }
}

/// How an account is shown: its name, else "ending" and its last four
/// characters.
pub(crate) fn shown(account: &str, name: Option<&str>) -> String {
    match name.filter(|n| !n.trim().is_empty()) {
        Some(n) => n.to_string(),
        None => crate::findings::masked_account(account),
    }
}

/// The stretches of one account from its coverage rows, the proof
/// intervals and its booking dates: per day the strongest of proven (inside
/// a proven interval), exported (an export covers it in full), unproven (a
/// statement covers it), legacy (a stretch of bookings no row covers) and
/// gap, from the first to the last day any of them reaches.
pub fn account_stretches(
    rows: &[CoverageRow],
    proofs: &[ProofInterval],
    booking_dates: &[Date],
    account: &str,
) -> Vec<Stretch> {
    let mine: Vec<&CoverageRow> = rows
        .iter()
        .filter(|r| same_account(&r.account, account) && r.from <= r.last_full_day())
        .collect();
    let proven: Vec<&ProofInterval> = proofs
        .iter()
        .filter(|p| p.proven && same_account(&p.account, account))
        .collect();
    let broken: Vec<&ProofInterval> = proofs
        .iter()
        .filter(|p| !p.proven && same_account(&p.account, account))
        .collect();
    let covered: Vec<(Date, Date)> = rows
        .iter()
        .filter(|r| same_account(&r.account, account))
        .map(|r| (r.from, r.to))
        .collect();
    let legacy = crate::store::legacy_stretches(booking_dates, &covered);
    // Every boundary: a stretch starts at a `from` and after a `to`.
    let mut points: Vec<Date> = Vec::new();
    for r in &mine {
        points.push(r.from);
        points.push(r.last_full_day().add_days(1));
    }
    for p in proven.iter().chain(&broken) {
        points.push(p.from);
        points.push(p.to.add_days(1));
    }
    for l in &legacy {
        points.push(l.from);
        points.push(l.to.add_days(1));
    }
    points.sort_unstable();
    points.dedup();
    let mut out: Vec<Stretch> = Vec::new();
    for pair in points.windows(2) {
        let (start, end) = (pair[0], pair[1].add_days(-1));
        let basis = if proven.iter().any(|p| p.from <= start && end <= p.to) {
            Basis::Proven
        } else if mine
            .iter()
            .any(|r| r.firmness == Firmness::Export && r.from <= start && end <= r.last_full_day())
        {
            Basis::Exported
        } else if mine
            .iter()
            .any(|r| r.from <= start && end <= r.last_full_day())
        {
            Basis::Unproven
        } else if legacy.iter().any(|l| l.from <= start && end <= l.to) {
            Basis::Legacy
        } else {
            Basis::Gap
        };
        // Inside an interval that does not close nothing is more than
        // unproven, whatever the source: one rule for statement and export.
        let basis = if broken.iter().any(|p| p.from <= start && end <= p.to) {
            basis.min(Basis::Unproven)
        } else {
            basis
        };
        match out.last_mut() {
            Some(last) if last.basis == basis && last.to.add_days(1) == start => last.to = end,
            _ => out.push(Stretch {
                from: start,
                to: end,
                basis,
            }),
        }
    }
    // A gap at either end is no data, not a gap.
    while out.last().is_some_and(|s| s.basis == Basis::Gap) {
        out.pop();
    }
    while out.first().is_some_and(|s| s.basis == Basis::Gap) {
        out.remove(0);
    }
    out
}

/// The coverage of every account from the store's parts: coverage rows,
/// anchors, live bookings (with value dates for the proof), each account
/// with its display name (accounts of `rows` without bookings are added)
/// and the accounts the person closed (account, closed from, words; the
/// latest per account holds). It does not say which accounts hold several
/// currencies: [`Coverage::note_currencies`] does.
pub fn coverage_from(
    rows: &[CoverageRow],
    anchors: &[Anchor],
    bookings: &[ProofBooking],
    names: &[(String, Option<String>)],
    closures: &[(String, Date, String)],
) -> Coverage {
    let proofs = prove(anchors, bookings);
    let mut accounts: Vec<(String, Option<String>)> = names.to_vec();
    for b in bookings {
        if !accounts.iter().any(|(a, _)| *a == b.account) {
            accounts.push((b.account.clone(), None));
        }
    }
    for r in rows {
        if !accounts.iter().any(|(a, _)| same_account(a, &r.account)) {
            accounts.push((r.account.clone(), None));
        }
    }
    let mut dates: HashMap<&str, Vec<Date>> = HashMap::new();
    for b in bookings {
        dates.entry(&b.account).or_default().push(b.date);
    }
    Coverage {
        accounts: accounts
            .into_iter()
            .map(|(account, name)| {
                let mine: Vec<Date> = dates
                    .iter()
                    .filter(|(a, _)| same_account(a, &account))
                    .flat_map(|(_, d)| d.iter().copied())
                    .collect();
                let stretches = account_stretches(rows, &proofs, &mine, &account);
                let after = stretches.last().map(|s| s.to.add_days(1));
                let partial_day = after.filter(|d| mine.contains(d));
                // The person's latest statement holds.
                let closing = closures.iter().rfind(|(a, _, _)| same_account(a, &account));
                AccountCoverage {
                    stretches,
                    partial_day,
                    closed_words: closing.map(|(_, _, w)| w.clone()),
                    broken: proofs
                        .iter()
                        .filter(|p| !p.proven && same_account(&p.account, &account))
                        .cloned()
                        .collect(),
                    closed_from: closing.map(|(_, d, _)| *d),
                    account_shown: shown(&account, name.as_deref()),
                    account,
                    currencies: Vec::new(),
                }
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::TxKind;

    fn d(s: &str) -> Date {
        Date::parse_iso(s).unwrap()
    }

    fn anchor(date: &str, balance: i64, at: AnchorAt, row: &str) -> Anchor {
        Anchor {
            account: "1234567890".into(),
            date: d(date),
            balance_minor: balance,
            currency: "EUR".into(),
            at,
            by_value_date: false,
            source: AnchorSource::Statement,
            source_file: "s.pdf".into(),
            source_row: row.into(),
        }
    }

    fn booking(date: &str, amount: i64) -> ProofBooking {
        ProofBooking {
            account: "1234567890".into(),
            date: d(date),
            value_date: None,
            amount_minor: amount,
            currency: "EUR".into(),
        }
    }

    fn row(line: u64, date: &str, amount: i64, balance: Option<i64>) -> ParsedRow {
        ParsedRow {
            line,
            account: "1234567890".into(),
            account_name: None,
            booking_date: d(date),
            value_date: None,
            amount_minor: amount,
            currency: "EUR".into(),
            payee: "Beispiel".into(),
            iban: None,
            purpose: None,
            kind: TxKind::Transfer,
            kind_raw: None,
            category: None,
            subcategory: None,
            card_time: None,
            balance_minor: balance,
            bank_id: None,
            raw: String::new(),
        }
    }

    #[test]
    fn names_round_trip() {
        for a in [AnchorAt::Start, AnchorAt::End] {
            assert_eq!(AnchorAt::parse(a.as_str()), Some(a));
        }
        for s in [AnchorSource::Statement, AnchorSource::Import] {
            assert_eq!(AnchorSource::parse(s.as_str()), Some(s));
        }
        assert_eq!(AnchorAt::parse("noon"), None);
        assert_eq!(AnchorSource::parse("guess"), None);
        assert_eq!(Basis::Proven.as_str(), "proven");
        assert!(Basis::Exported.supports_absence() && !Basis::Legacy.supports_absence());
    }

    #[test]
    fn an_interval_that_closes_is_proven_and_one_that_does_not_is_broken() {
        let anchors = [
            anchor("2026-10-01", 100_000, AnchorAt::Start, "opening balance"),
            anchor("2026-10-31", 50_000, AnchorAt::End, "closing balance"),
        ];
        assert_eq!(anchors[0].includes_until(), d("2026-09-30"));
        let books = [
            booking("2026-10-01", -30_000),
            booking("2026-10-31", -20_000),
        ];
        let p = prove(&anchors, &books);
        assert_eq!(p.len(), 1);
        assert!(p[0].proven);
        assert_eq!((p[0].from, p[0].to), (d("2026-10-01"), d("2026-10-31")));
        // One booking less: broken by its amount.
        let p = prove(&anchors, &books[..1]);
        assert!(!p[0].proven);
        assert_eq!(p[0].difference_minor, -20_000);
        // A booking of another account or currency does not count.
        let mut other = booking("2026-10-15", -1);
        other.currency = "USD".into();
        let mut books2 = books.to_vec();
        books2.push(other);
        assert!(prove(&anchors, &books2)[0].proven);
    }

    /// Reviewer's case (item 10): rows of one day whose balances chain in
    /// neither order give no anchor for that day, and a note; the other
    /// days still do.
    #[test]
    fn a_day_whose_balances_chain_in_neither_order_gives_no_anchor() {
        let rows = [
            row(2, "2026-10-01", -1_000, Some(9_000)),
            row(3, "2026-10-02", -500, Some(8_000)),
            row(4, "2026-10-02", -200, Some(8_400)),
            row(5, "2026-10-03", 100, Some(8_500)),
        ];
        let got = csv_anchors(&rows, Some(RowOrder::OldestFirst), "a.csv");
        assert!(
            got.anchors.iter().all(|a| a.date != d("2026-10-02")),
            "{got:?}"
        );
        assert_eq!(
            got.notes,
            [
                "no balance anchor for account ending 7890, 2026-10-02: the balances of its 2 rows chain in neither order"
            ]
        );
        assert!(got.anchors.iter().any(|a| a.date == d("2026-10-01")));
        // Both orders chain (amounts that cancel) and none is declared: no
        // anchor either, said so.
        let both = [
            row(2, "2026-10-01", 500, Some(1_500)),
            row(3, "2026-10-01", -500, Some(1_000)),
            row(4, "2026-10-02", 1, Some(1_001)),
        ];
        let got = csv_anchors(&both, None, "a.csv");
        assert!(got.anchors.iter().all(|a| a.date != d("2026-10-01")));
        assert!(got.notes[0].ends_with("chain in both orders and the profile declares none"));
        // Declared, the order decides.
        let got = csv_anchors(&both, Some(RowOrder::OldestFirst), "a.csv");
        assert!(got.anchors.iter().any(|a| a.date == d("2026-10-01")
            && a.at == AnchorAt::End
            && a.balance_minor == 1_000));
    }

    /// Reviewer's case (item 10): anchors of one moment give the same
    /// verdict in any order. Agreeing ones are one; disagreeing ones name
    /// both sources, the day is unproven, and the interval around it runs
    /// from the moments before and after.
    #[test]
    fn same_moment_anchors_give_one_verdict_in_any_order() {
        let set = [
            anchor("2026-10-01", 1_000, AnchorAt::Start, "opening balance"),
            anchor("2026-10-15", 900, AnchorAt::End, "line 7"),
            anchor("2026-10-16", 950, AnchorAt::Start, "opening balance b"),
            anchor("2026-10-31", 900, AnchorAt::End, "closing balance"),
        ];
        let books = [booking("2026-10-05", -100)];
        let first = prove(&set, &books);
        let mut perm = set.to_vec();
        for _ in 0..4 {
            perm.rotate_left(1);
            assert_eq!(prove(&perm, &books), first);
            perm.reverse();
            assert_eq!(prove(&perm, &books), first);
        }
        let conflict = first.iter().find(|p| p.same_moment).unwrap();
        assert_eq!(
            (conflict.from, conflict.to),
            (d("2026-10-15"), d("2026-10-15"))
        );
        assert_eq!(
            conflict.sentence(),
            "2026-10-15: broken, two balances for the same moment (s.pdf line 7 and s.pdf opening balance b) differ by 0.50 EUR (the day is unproven)"
        );
        // Around it: one interval from the 1st to the 31st, which closes.
        let around = first.iter().find(|p| !p.same_moment).unwrap();
        assert_eq!((around.from, around.to), (d("2026-10-01"), d("2026-10-31")));
        assert!(around.proven);
        // The day itself is unproven in the stretches, and an absence there
        // names both balances' failure to close.
        let rows = [cov_row("2026-10-01", "2026-10-31", Firmness::Export, false)];
        let s = account_stretches(&rows, &first, &[], "1234567890");
        assert!(
            s.iter().any(|x| x.from == d("2026-10-15")
                && x.to == d("2026-10-15")
                && x.basis == Basis::Unproven),
            "{s:?}"
        );
    }

    #[test]
    fn same_moment_anchors_agree_or_conflict() {
        let agree = [
            anchor("2026-10-31", 5, AnchorAt::End, "closing balance"),
            anchor("2026-11-01", 5, AnchorAt::Start, "opening balance"),
        ];
        assert!(prove(&agree, &[]).is_empty());
        let conflict = [
            anchor("2026-10-31", 5, AnchorAt::End, "closing balance"),
            anchor("2026-11-01", 7, AnchorAt::Start, "opening balance"),
        ];
        let p = prove(&conflict, &[]);
        assert_eq!(p.len(), 1);
        assert!(!p[0].proven && p[0].difference_minor.abs() == 2);
        assert!(p[0].same_moment);
    }

    /// Item 10: an interval sums by the date its anchors' sources state and
    /// records which.
    #[test]
    fn an_interval_records_whether_it_summed_by_value_date() {
        let mut a = anchor("2026-10-01", 1_000, AnchorAt::Start, "opening balance");
        let mut b = anchor("2026-10-31", 900, AnchorAt::End, "closing balance");
        // Booked on the 31st, valued on 1 November: in by booking date, out
        // by value date.
        let mut late = booking("2026-10-31", -100);
        late.value_date = Some(d("2026-11-01"));
        let p = prove(&[a.clone(), b.clone()], std::slice::from_ref(&late));
        assert!(p[0].proven && !p[0].by_value_date);
        a.by_value_date = true;
        b.by_value_date = true;
        let p = prove(&[a, b], &[late]);
        assert!(!p[0].proven && p[0].by_value_date);
        assert!(
            p[0].sentence().contains("(summed by value date)"),
            "{}",
            p[0].sentence()
        );
        assert_eq!(serde_json::to_value(&p[0]).unwrap()["by_value_date"], true);
    }

    /// Reviewer's case (item 4): an export whose balances do not close over
    /// an interval is unproven there, like a statement; an absence there
    /// cannot be checked and says why and what to do.
    #[test]
    fn a_broken_interval_of_an_export_is_unproven() {
        let rows = [cov_row("2026-10-01", "2026-10-31", Firmness::Export, false)];
        let anchors = [
            anchor("2026-10-10", 1_000, AnchorAt::Start, "line 4"),
            anchor("2026-10-20", 1_000, AnchorAt::End, "line 9"),
        ];
        let books = [booking("2026-10-12", -1_200)];
        let c = coverage_from(&rows, &anchors, &books, &[], &[]);
        let a = &c.accounts[0];
        let got: Vec<(String, String, &str)> = a
            .stretches
            .iter()
            .map(|x| (x.from.to_string(), x.to.to_string(), x.basis.as_str()))
            .collect();
        let e = |a: &str, b: &str, c: &'static str| (a.to_string(), b.to_string(), c);
        assert_eq!(
            got,
            [
                e("2026-10-01", "2026-10-09", "exported"),
                e("2026-10-10", "2026-10-20", "unproven"),
                e("2026-10-21", "2026-10-31", "exported"),
            ]
        );
        let sf = c
            .support("1234567890", d("2026-10-14"), d("2026-10-16"))
            .unwrap_err();
        assert_eq!(
            sf.phrase(),
            "the balances of account ending 7890 from 2026-10-10 to 2026-10-20 do not close (difference 12.00 EUR): import the export or statement covering 2026-10-10 to 2026-10-20 again"
        );
        assert_eq!(serde_json::to_value(&sf).unwrap()["reason"], "not_closing");
        // Outside it, the export still supports an absence.
        assert_eq!(
            c.support("1234567890", d("2026-10-02"), d("2026-10-05")),
            Ok(Basis::Exported)
        );
    }

    /// Item 8: a legacy or unproven stretch says what to do.
    #[test]
    fn a_stretch_that_cannot_support_an_absence_says_what_to_do() {
        for (basis, start) in [
            (Basis::Legacy, "only legacy imports cover"),
            (Basis::Unproven, "only a statement without balances covers"),
        ] {
            let sf = Shortfall::NotCovered {
                account: "Girokonto".into(),
                from: d("2026-03-01"),
                to: d("2026-03-31"),
                basis,
            };
            assert_eq!(
                sf.phrase(),
                format!(
                    "{start} account Girokonto from 2026-03-01 to 2026-03-31: import the export or statement covering 2026-03-01 to 2026-03-31 again"
                )
            );
        }
    }

    #[test]
    fn csv_rows_give_day_boundaries_except_the_last_end() {
        let rows = [
            row(2, "2026-10-01", -1_000, Some(9_000)),
            row(3, "2026-10-01", -500, Some(8_500)),
            row(4, "2026-10-03", 2_000, Some(10_500)),
        ];
        let a = csv_anchors(&rows, Some(RowOrder::OldestFirst), "a.csv").anchors;
        let got: Vec<(String, i64, AnchorAt)> = a
            .iter()
            .map(|x| (x.date.to_string(), x.balance_minor, x.at))
            .collect();
        assert_eq!(
            got,
            [
                ("2026-10-01".to_string(), 10_000, AnchorAt::Start),
                ("2026-10-01".to_string(), 8_500, AnchorAt::End),
                ("2026-10-03".to_string(), 8_500, AnchorAt::Start),
            ]
        );
        assert_eq!(a[1].source_row, "line 3");
        // The balance chain gives the row order of a day, whatever the
        // profile declares or leaves out: newest first in the file, the
        // same anchors.
        let mut rev = rows.to_vec();
        rev.reverse();
        for order in [
            None,
            Some(RowOrder::NewestFirst),
            Some(RowOrder::OldestFirst),
        ] {
            assert_eq!(csv_anchors(&rev, order, "a.csv").anchors, a);
            assert_eq!(csv_anchors(&rows, order, "a.csv").anchors, a);
        }
        // The whole export proves its first day to the day before its last.
        let books: Vec<ProofBooking> = rows
            .iter()
            .map(|r| booking(&r.booking_date.to_string(), r.amount_minor))
            .collect();
        let p = prove(&a, &books);
        assert!(p.iter().all(|i| i.proven), "{p:?}");
        assert_eq!(p.first().map(|i| i.from), Some(d("2026-10-01")));
        assert_eq!(p.last().map(|i| i.to), Some(d("2026-10-02")));
    }

    fn cov_row(from: &str, to: &str, firmness: Firmness, partial: bool) -> CoverageRow {
        CoverageRow {
            id: 0,
            account: "1234567890".into(),
            from: d(from),
            to: d(to),
            firmness,
            source_file: "x".into(),
            profile: None,
            statement_id: None,
            import_id: None,
            recorded_at: "t".into(),
            last_day_partial: partial,
            running_balance_consistent: false,
        }
    }

    #[test]
    fn stretches_read_proven_exported_unproven_legacy_and_gap() {
        let rows = [
            cov_row("2026-03-01", "2026-03-31", Firmness::Export, true),
            cov_row(
                "2026-05-01",
                "2026-05-31",
                Firmness::NotBalanceChecked,
                false,
            ),
        ];
        let proofs = prove(
            &[
                anchor("2026-03-10", 0, AnchorAt::Start, "a"),
                anchor("2026-03-20", 0, AnchorAt::End, "b"),
            ],
            &[],
        );
        let dates = [d("2026-01-05"), d("2026-01-20")];
        let s = account_stretches(&rows, &proofs, &dates, "1234567890");
        let got: Vec<(String, String, &str)> = s
            .iter()
            .map(|x| (x.from.to_string(), x.to.to_string(), x.basis.as_str()))
            .collect();
        let e = |a: &str, b: &str, c: &'static str| (a.to_string(), b.to_string(), c);
        assert_eq!(
            got,
            [
                e("2026-01-05", "2026-01-20", "legacy"),
                e("2026-01-21", "2026-02-28", "gap"),
                e("2026-03-01", "2026-03-09", "exported"),
                e("2026-03-10", "2026-03-20", "proven"),
                e("2026-03-21", "2026-03-30", "exported"),
                e("2026-03-31", "2026-04-30", "gap"),
                e("2026-05-01", "2026-05-31", "unproven"),
            ]
        );
    }

    #[test]
    fn support_names_the_shortfall() {
        let cov = Coverage {
            accounts: vec![AccountCoverage {
                account: "1234567890".into(),
                account_shown: "ending 7890".into(),
                stretches: vec![
                    Stretch {
                        from: d("2026-01-01"),
                        to: d("2026-01-31"),
                        basis: Basis::Proven,
                    },
                    Stretch {
                        from: d("2026-02-01"),
                        to: d("2026-02-28"),
                        basis: Basis::Exported,
                    },
                    Stretch {
                        from: d("2026-04-01"),
                        to: d("2026-04-30"),
                        basis: Basis::Exported,
                    },
                ],
                broken: Vec::new(),
                closed_from: None,
                closed_words: None,
                partial_day: None,
                currencies: Vec::new(),
            }],
        };
        let s = |a: &str, b: &str| cov.support("1234567890", d(a), d(b));
        assert_eq!(s("2026-01-05", "2026-01-20"), Ok(Basis::Proven));
        assert_eq!(s("2026-01-25", "2026-02-05"), Ok(Basis::Exported));
        let gap = s("2026-02-25", "2026-04-05").unwrap_err();
        assert_eq!(
            gap,
            Shortfall::NotCovered {
                account: "ending 7890".into(),
                from: d("2026-03-01"),
                to: d("2026-03-31"),
                basis: Basis::Gap
            }
        );
        assert_eq!(
            gap.phrase(),
            "no source covers account ending 7890 from 2026-03-01 to 2026-03-31: import an export or statement covering 2026-03-01 to 2026-03-31"
        );
        let ends = s("2026-04-25", "2026-05-05").unwrap_err();
        assert_eq!(
            ends.phrase(),
            "account ending 7890 has data only up to 2026-04-30"
        );
        assert_eq!(ends.account(), "ending 7890");
        assert!(matches!(
            cov.support("5555", d("2026-01-01"), d("2026-01-02")),
            Err(Shortfall::DataEnds {
                data_ends: None,
                ..
            })
        ));
        assert_eq!(cov.data_ends(), Some(d("2026-04-30")));
        let a = cov.account("DE001234567890").unwrap();
        assert_eq!(a.supported_until(), Some(d("2026-04-30")));
        assert_eq!(a.basis_on(d("2026-03-15")), None);
        assert_eq!(a.basis_on(d("2026-01-15")), Some(Basis::Proven));
    }

    #[test]
    fn an_account_with_several_currencies_supports_no_absence() {
        let t = |on: &str, account: &str, currency: &str| {
            let mut t = crate::testutil::tx(on, -100, "A", None, "x");
            (t.account, t.currency) = (account.into(), currency.into());
            t
        };
        // One account by its IBAN and its number, and another in EUR.
        let txns = [
            t("2026-01-01", "1234567890", "EUR"),
            t("2026-03-01", "1234567890", "EUR"),
            t("2026-02-01", "DE00100000001234567890", "USD"),
            t("2026-01-01", "7777888899", "EUR"),
            t("2026-02-10", "7777888899", "EUR"),
        ];
        let books: Vec<ProofBooking> = txns.iter().map(ProofBooking::of).collect();
        let rows = [cov_row("2026-01-01", "2026-03-01", Firmness::Export, false)];
        let day = d("2026-01-15");
        let mut stored = coverage_from(&rows, &[], &books, &[], &[]);
        stored.note_currencies(books.iter().map(|b| (&*b.account, &*b.currency)));
        for c in [Coverage::assumed(&txns), stored] {
            let sf = c.support("1234567890", day, day).unwrap_err();
            assert_eq!(
                sf.phrase(),
                "account ending 7890 holds EUR and USD, and its covered days do not tell them apart"
            );
            assert_eq!(sf.account(), "ending 7890");
            let json = serde_json::to_value(&sf).unwrap();
            assert_eq!(json["reason"], "several_currencies");
            assert_eq!(json["currencies"], serde_json::json!(["EUR", "USD"]));
            // The days stay as they are; none of them supports an absence.
            let a = c.account("1234567890").unwrap();
            assert_eq!(a.basis_on(day), Some(Basis::Exported));
            assert_eq!((a.supported_until(), a.checked_until()), (None, None));
            assert_eq!(a.ends_for_reader(), Some(d("2026-03-01")));
            assert_eq!(a.several_currencies("ending 7890").as_ref(), Some(&sf));
            // After its last day there is no data in any currency.
            assert_eq!(
                c.support("1234567890", day, d("2027-01-02")),
                Err(Shortfall::DataEnds {
                    account: "ending 7890".into(),
                    data_ends: Some(d("2026-03-01")),
                })
            );
            assert!(
                c.account("7777888899")
                    .unwrap()
                    .several_currencies("x")
                    .is_none()
            );
        }
        // What is held decides, each time anew.
        let mut c = Coverage::assumed(&txns);
        c.note_currencies([("1234567890", "EUR")].into_iter());
        assert_eq!(c.support("1234567890", day, day), Ok(Basis::Exported));
        assert_eq!(c.support("7777888899", day, day), Ok(Basis::Exported));
        let one = c.account("7777888899").unwrap();
        assert_eq!(one.ends_for_reader(), one.checked_until());
    }

    #[test]
    fn assumed_coverage_is_an_export_to_the_day_before_the_last_booking() {
        let t = |on: &str| crate::testutil::tx(on, -100, "A", None, "x");
        let txns = [t("2026-01-01"), t("2026-03-01")];
        let c = Coverage::assumed(&txns);
        assert_eq!(c.accounts.len(), 1);
        assert_eq!(c.accounts[0].data_ends(), Some(d("2026-02-28")));
        assert_eq!(c.accounts[0].account_shown, "ending 3210");
        // One booking day only: nothing is covered in full.
        assert!(
            Coverage::assumed(&txns[..1]).accounts[0]
                .stretches
                .is_empty()
        );
    }

    #[test]
    fn coverage_from_store_parts_names_broken_intervals_and_closures() {
        let t = crate::testutil::tx("2026-10-05", -100, "A", None, "x");
        let mut t = t;
        t.account = "1234567890".into();
        let rows = [cov_row("2026-10-01", "2026-10-31", Firmness::Export, false)];
        let anchors = [
            anchor("2026-10-01", 1_000, AnchorAt::Start, "a"),
            anchor("2026-10-31", 1_000, AnchorAt::End, "b"),
        ];
        let books = [ProofBooking::of(&t)];
        let c = coverage_from(
            &rows,
            &anchors,
            &books,
            &[(t.account.clone(), None)],
            &[("1234567890".into(), d("2026-11-01"), "closed".into())],
        );
        let a = &c.accounts[0];
        assert_eq!(a.broken.len(), 1);
        assert_eq!(a.broken[0].difference_minor, 100);
        // Inside the interval that does not close the export is unproven.
        assert_eq!(a.stretches.len(), 1);
        assert_eq!(a.stretches[0].basis, Basis::Unproven);
        assert_eq!(a.closed_from, Some(d("2026-11-01")));
    }
}
