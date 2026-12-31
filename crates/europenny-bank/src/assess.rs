//! One assessment of the expected payments, read by every surface.
//!
//! Principle 5: silence means checked. Each expected payment of an
//! obligation series is judged on its own, as of a date:
//!
//! - `paid`: a booking of the series is in its slot, or an extra booking
//!   of the series pays it (the allocation, below). A payment found is paid
//!   whatever the stretch it lies in.
//! - `missing`: no booking, and the absence is supported: the account the
//!   series runs on and every account it was ever paid from are proven or
//!   exported over the payment's window (the expected date less the
//!   cadence's tolerance to the due date plus grace; for within-month
//!   series the calendar month to the due date plus grace). In an exported
//!   stretch it says "exported, not balance-proven".
//! - `cannot_be_checked`: no booking and the absence is not supported; it
//!   names the account and the day its data ends, or the stretch that is a
//!   gap, legacy or unproven. Never counted as outstanding.
//! - `not_expected`: the account the series runs on was closed on or before
//!   the date (the person's words), or the person answered `skip_once` for
//!   this payment or `not_applicable` for the series.
//! - `upcoming`: its due date plus grace has not passed yet.
//!
//! An account closed before a payment's date is not asked to cover it.
//!
//! **Allocation.** An empty slot between a series' first and latest booking
//! may be paid by an extra booking of the series (the rules are in
//! `allocation.rs`). It is then `paid` by that booking, with a note that says
//! so and any doubt about it; the gap finding names the booking, and the
//! extra is not a duplicate. Only extras that pay no slot are duplicates.
//!
//! The [`Assessment`] holds the series with their expected payments, the
//! coverage behind each, the allocation and how far each account's data
//! reaches. The findings, the data horizon, the digest, the overview and
//! the subject card all read it; none judges a payment again.

use std::collections::HashSet;

use serde::Serialize;

use crate::allocation::allocate;
use crate::anchors::{Basis, Coverage, Shortfall};
use crate::answers::{
    Answer, FindingState, apply_answers, changes_expectation, day_of, migration_notice, payment_key,
};
use crate::date::Date;
use crate::findings::{
    DataHorizon, Finding, FindingsConfig, PeriodNote, UNCHECKED_LISTED, UncheckedPayment,
    finding_series, judged_again, slot_expected, sort_findings, stale_accounts,
};
use crate::model::{Direction, Transaction, TxKind};
use crate::recurring::{
    Cadence, Detection, Initiator, Series, SeriesClass, detect_groups, group_refs,
};

/// What is known about one expected payment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PaymentState {
    /// A booking pays it.
    Paid,
    /// No booking, and the data supports the absence.
    Missing,
    /// No booking, and the data does not support the absence.
    CannotBeChecked,
    /// Not expected: the account was closed, or the person said so.
    NotExpected,
    /// Its due date plus grace has not passed.
    Upcoming,
}

impl PaymentState {
    /// snake_case name, with spaces for the reader.
    pub fn as_str(self) -> &'static str {
        match self {
            PaymentState::Paid => "paid",
            PaymentState::Missing => "missing",
            PaymentState::CannotBeChecked => "cannot be checked",
            PaymentState::NotExpected => "not expected",
            PaymentState::Upcoming => "upcoming",
        }
    }
}

/// One expected payment of a series.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ExpectedPayment {
    /// The expected date (the month's last day for within-month series).
    pub expected_date: Date,
    /// What is known about it.
    pub state: PaymentState,
    /// The booking that pays it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub booking: Option<String>,
    /// For a missing payment: what the absence rests on (proven or
    /// exported).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub basis: Option<Basis>,
    /// For a payment that cannot be checked: why.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shortfall: Option<Shortfall>,
    /// For a payment not expected, or paid by an extra booking: why.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The slot of the series.
    #[serde(skip)]
    pub(crate) slot: i64,
    /// After the series' latest booking.
    #[serde(skip)]
    pub(crate) after_last: bool,
    /// The account of the shortfall, in full.
    #[serde(skip)]
    pub(crate) short_account: Option<String>,
}

impl ExpectedPayment {
    /// One phrase: "paid", "missing (exported, not balance-proven)",
    /// "cannot be checked: account ending 7766 has data only up to
    /// 2026-09-29", "not expected: ...", "upcoming".
    pub fn reads(&self) -> String {
        match self.state {
            PaymentState::Missing => match self.basis {
                Some(b) => format!("missing ({})", basis_phrase(b)),
                None => "missing".to_string(),
            },
            PaymentState::CannotBeChecked => match &self.shortfall {
                Some(s) => format!("cannot be checked: {}", s.phrase()),
                None => "cannot be checked".to_string(),
            },
            PaymentState::NotExpected | PaymentState::Paid => match &self.note {
                Some(n) => format!("{}: {n}", self.state.as_str()),
                None => self.state.as_str().to_string(),
            },
            PaymentState::Upcoming => "upcoming".to_string(),
        }
    }
}

/// "balance-proven" or "exported, not balance-proven".
pub fn basis_phrase(b: Basis) -> &'static str {
    match b {
        Basis::Proven => "balance-proven",
        Basis::Exported => "exported, not balance-proven",
        Basis::Unproven => "unproven",
        Basis::Legacy => "legacy",
        Basis::Gap => "gap",
    }
}

/// An extra booking that pays an empty slot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Allocated {
    /// The extra booking.
    pub booking: String,
    /// Its date.
    pub booked_on: Date,
    /// The expected date of the slot it pays.
    pub pays: Date,
    /// A catch-up (after the slot); else a payment in advance.
    pub catch_up: bool,
    /// Why it may not pay that slot; the payment's note says it too.
    #[serde(skip)]
    pub(crate) doubt: Option<Doubt>,
}

/// Another booking in the slot of an extra one names the same month: the two
/// may be one payment made twice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Doubt {
    /// The month both name, `YYYY-MM`.
    pub(crate) month: String,
    /// The date of the other booking.
    pub(crate) other: Date,
}

/// One obligation series as assessed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SeriesAssessment {
    /// The series.
    pub series_id: String,
    /// Counterparty name.
    pub counterparty: String,
    /// Debit or credit.
    pub direction: Direction,
    /// Cadence.
    pub cadence: Cadence,
    /// Who starts the payments.
    pub initiator: Initiator,
    /// Currency.
    pub currency: String,
    /// Typical signed amount in minor units.
    pub amount_minor: i64,
    /// The accounts it was ever paid from, as shown, the latest first.
    pub accounts: Vec<String>,
    /// Those an absence can be checked on: not one with several currencies.
    #[serde(skip)]
    pub(crate) checkable: Vec<String>,
    /// Expected payments, oldest first: those in the history window up to
    /// the latest booking, then every one after it up to the first that is
    /// not due yet.
    pub expected: Vec<ExpectedPayment>,
    /// Extra bookings that pay empty slots.
    pub allocation: Vec<Allocated>,
    /// Two or more payments after the latest booking are missing: the
    /// series has stopped and expects nothing further.
    pub stopped: bool,
}

impl SeriesAssessment {
    /// The first payment after the latest booking that is not paid: the
    /// next one the series expects.
    pub fn next(&self) -> Option<&ExpectedPayment> {
        self.expected
            .iter()
            .find(|p| p.after_last && p.state != PaymentState::Paid)
    }

    /// The payment expected on `date`.
    pub fn payment(&self, date: Date) -> Option<&ExpectedPayment> {
        self.expected.iter().find(|p| p.expected_date == date)
    }

    /// The payments after the latest booking that are judged (not
    /// upcoming).
    pub(crate) fn tail(&self) -> impl Iterator<Item = &ExpectedPayment> {
        self.expected
            .iter()
            .filter(|p| p.after_last && p.state != PaymentState::Upcoming)
    }
}

/// How far one account's data reaches.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AccountHorizon {
    /// The account (never shown in full).
    #[serde(skip)]
    pub account: String,
    /// The account as shown.
    pub account_shown: String,
    /// The last day that supports an absence (proven or exported), or the
    /// partial day right after it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_until: Option<Date>,
    /// The last day any source covers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_ends: Option<Date>,
    /// Closed from this day, in the person's words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_from: Option<Date>,
}

/// Everything the bank findings rest on, computed once as of a date.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Assessment {
    /// The date asked about.
    pub as_of: Date,
    /// Obligation series (not habits, not interest).
    pub series: Vec<SeriesAssessment>,
    /// Per account.
    pub accounts: Vec<AccountHorizon>,
    /// The findings, answers applied: current first, most severe first.
    pub findings: Vec<Finding>,
    /// Where the data ends and what cannot be checked.
    pub horizon: DataHorizon,
    /// Said once answers migrated from acknowledgements apply: they only
    /// mean seen now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

impl Assessment {
    /// The assessment of the series `series_id`.
    pub fn series(&self, series_id: &str) -> Option<&SeriesAssessment> {
        self.series.iter().find(|s| s.series_id == series_id)
    }
}

/// The inputs of one series' judgement.
struct Judge<'a> {
    coverage: &'a Coverage,
    as_of: Date,
    history_start: Date,
    /// (payment key, note) answered `skip_once`.
    skipped: Vec<(String, String)>,
    /// The series answered `not_applicable`.
    dropped: Vec<Dropped>,
}

/// A series the person set not applicable from one payment on.
struct Dropped {
    series_id: String,
    /// The first payment not expected.
    from: Date,
    /// The first booking of the series dated after the answer: the series
    /// is judged again from it on.
    until: Option<Date>,
    note: String,
}

/// The window an absence of slot `k` must be supported over.
fn window(s: &Series, k: i64) -> (Date, Date) {
    let due = s.due_date(k);
    let from = if s.within_month {
        Date::from_month_index(due.month_index(), 1)
    } else {
        s.slot_date(k).add_days(-s.cadence.tolerance_days())
    };
    (from, due.add_days(s.grace_days))
}

/// "account X closed from D (words)".
fn closed_note(shown: &str, from: Date, words: Option<&str>) -> String {
    match words {
        Some(w) => format!("account {shown} closed from {from} ({w})"),
        None => format!("account {shown} closed from {from}"),
    }
}

impl Judge<'_> {
    /// Judge the absence of slot `k` of `s`, paid from `accounts` (the
    /// latest first).
    /// Why slot `k` of `s` is not expected, when it is not: skipped once,
    /// set not applicable, or the latest account closed by then.
    fn not_expected(&self, s: &Series, k: i64, accounts: &[&str]) -> Option<String> {
        let expected = slot_expected(s, k);
        let key = payment_key(&s.id, expected);
        if let Some((_, note)) = self.skipped.iter().find(|(k, _)| *k == key) {
            return Some(note.clone());
        }
        if let Some(d) = self.dropped.iter().find(|d| {
            d.series_id == s.id && d.from <= expected && d.until.is_none_or(|u| expected < u)
        }) {
            return Some(d.note.clone());
        }
        let c = self.coverage.account(accounts.first()?)?;
        let d = c.closed_from.filter(|d| *d <= expected)?;
        Some(closed_note(&c.account_shown, d, c.closed_words.as_deref()))
    }

    fn absence(&self, s: &Series, k: i64, accounts: &[&str]) -> ExpectedPayment {
        let expected = slot_expected(s, k);
        let mut p = ExpectedPayment {
            expected_date: expected,
            state: PaymentState::NotExpected,
            booking: None,
            basis: None,
            shortfall: None,
            note: None,
            slot: k,
            after_last: k > s.last_slot(),
            short_account: None,
        };
        if let Some(note) = self.not_expected(s, k, accounts) {
            p.note = Some(note);
            return p;
        }
        let closed = |a: &str| {
            self.coverage
                .account(a)
                .and_then(|c| c.closed_from.map(|d| (c, d)))
                .filter(|(_, d)| *d <= expected)
        };
        let (from, to) = window(s, k);
        let mut weakest = Basis::Proven;
        for a in accounts.iter().filter(|a| closed(a).is_none()) {
            match self.coverage.support(a, from, to) {
                Ok(b) => weakest = weakest.min(b),
                Err(sf) => {
                    p.state = PaymentState::CannotBeChecked;
                    p.shortfall = Some(sf);
                    p.short_account = Some((*a).to_string());
                    return p;
                }
            }
        }
        p.state = PaymentState::Missing;
        p.basis = Some(weakest);
        p
    }

    /// Judge every expected payment of `s`.
    fn series(&self, s: &Series, account_of: &dyn Fn(&str) -> Option<String>) -> SeriesAssessment {
        // The accounts it was paid from, the latest first.
        let mut by_date: Vec<(Date, String)> = s
            .occurrences
            .iter()
            .filter_map(|o| account_of(&o.transaction_id).map(|a| (o.date, a)))
            .collect();
        by_date.sort_by_key(|e| std::cmp::Reverse(e.0));
        let mut accounts: Vec<String> = Vec::new();
        for (_, a) in by_date {
            if !accounts.contains(&a) {
                accounts.push(a);
            }
        }
        let refs: Vec<&str> = accounts.iter().map(String::as_str).collect();
        let allocation = allocate(s, &|k| self.not_expected(s, k, &refs).is_some());
        let first = s.first_slot();
        let last = s.last_slot();
        let mut expected = Vec::new();
        let mut k = first;
        while k <= last && slot_expected(s, k) < self.history_start {
            k += 1;
        }
        for k in k..=last {
            let in_slot = s
                .occurrences
                .iter()
                .filter(|o| o.slot == k)
                .find(|o| o.primary)
                .or_else(|| s.occurrences.iter().find(|o| o.slot == k));
            let p = if let Some(o) = in_slot {
                paid(slot_expected(s, k), k, &o.transaction_id, None)
            } else if let Some((_, a)) = allocation.iter().find(|(j, _)| *j == k) {
                let how = if a.catch_up {
                    "a catch-up"
                } else {
                    "in advance"
                };
                let mut note = format!("by the extra booking on {} ({how})", a.booked_on);
                if let Some(d) = &a.doubt {
                    note.push_str(&format!(
                        ", which is not certain: two bookings name {}",
                        d.month
                    ));
                }
                paid(slot_expected(s, k), k, &a.booking, Some(note))
            } else {
                self.absence(s, k, &refs)
            };
            expected.push(p);
        }
        let mut k = last + 1;
        let mut n = 0;
        while n < 1000 {
            if s.due_date(k).add_days(s.grace_days) >= self.as_of {
                // Not due yet: upcoming, unless it is not expected at all.
                let mut p = self.absence(s, k, &refs);
                if p.state != PaymentState::NotExpected {
                    p.state = PaymentState::Upcoming;
                    p.basis = None;
                    p.shortfall = None;
                    p.short_account = None;
                }
                expected.push(p);
                break;
            }
            expected.push(self.absence(s, k, &refs));
            k += 1;
            n += 1;
        }
        let shown: Vec<String> = refs
            .iter()
            .map(|a| {
                self.coverage.account(a).map_or_else(
                    || crate::findings::masked_account(a),
                    |c| c.account_shown.clone(),
                )
            })
            .collect();
        let coverage = refs.iter().map(|a| self.coverage.account(a));
        let checkable = shown
            .iter()
            .zip(coverage)
            .filter(|(_, c)| c.is_none_or(|c| c.currencies.is_empty()))
            .map(|(name, _)| name.clone())
            .collect();
        let stopped = expected
            .iter()
            .filter(|p| p.after_last && p.state == PaymentState::Missing)
            .count()
            >= 2;
        SeriesAssessment {
            series_id: s.id.clone(),
            counterparty: s.counterparty.clone(),
            direction: s.direction,
            cadence: s.cadence,
            initiator: s.initiator,
            currency: s.currency.clone(),
            amount_minor: s.typical_amount_minor,
            accounts: shown,
            checkable,
            expected,
            allocation: allocation.into_iter().map(|(_, a)| a).collect(),
            stopped,
        }
    }
}

fn paid(expected: Date, k: i64, booking: &str, note: Option<String>) -> ExpectedPayment {
    ExpectedPayment {
        expected_date: expected,
        state: PaymentState::Paid,
        booking: Some(booking.to_string()),
        basis: None,
        shortfall: None,
        note,
        slot: k,
        after_last: false,
        short_account: None,
    }
}

/// True for a series whose payments are judged: an obligation that is not
/// interest.
pub(crate) fn judged(s: &Series) -> bool {
    s.class != SeriesClass::Habit && s.kind != TxKind::Interest
}

/// Assess the bookings up to `as_of`. `detection` must be
/// [`detect_series`](crate::detect_series) of `txns`; when a booking lies
/// after `as_of`, series are detected again from the bookings up to it.
/// `coverage` is the store's ([`crate::Store::coverage_view`]); `None`
/// assumes each account exported from its first booking to the day before
/// its last ([`Coverage::assumed`]). `answers` are the person's answers,
/// oldest first ([`crate::Store::answers`]).
pub fn assess(
    txns: &[Transaction],
    detection: &Detection,
    as_of: Date,
    cfg: &FindingsConfig,
    coverage: Option<&Coverage>,
    answers: &[Answer],
) -> Assessment {
    let upto: Vec<&Transaction> = txns.iter().filter(|t| t.booking_date <= as_of).collect();
    let groups = group_refs(&upto);
    let again;
    let detection = if upto.len() < txns.len() {
        again = detect_groups(&groups);
        &again
    } else {
        detection
    };
    let coverage = match coverage {
        Some(c) => c.until(as_of.add_days(-1)),
        None => {
            let owned: Vec<Transaction> = upto.iter().map(|t| (*t).clone()).collect();
            Coverage::assumed(&owned)
        }
    };
    // Only answers to a missing payment or a stopped series change what is
    // expected; an answer to any other kind closes that finding only.
    let skipped = answers
        .iter()
        .filter(|a| a.state == FindingState::SkipOnce && changes_expectation(&a.kind))
        .flat_map(|a| {
            let note = answer_note("skipped once", a);
            a.payments.iter().map(move |p| (p.clone(), note.clone()))
        })
        .collect();
    // A booking of the series dated after a `not_applicable` answer lifts
    // it: the series is judged again from that booking on.
    let mut lifted: Vec<(usize, Date)> = Vec::new();
    let dropped: Vec<Dropped> = answers
        .iter()
        .enumerate()
        .filter(|(_, a)| {
            a.state == FindingState::NotApplicable
                && changes_expectation(&a.kind)
                && !a.series_id.is_empty()
        })
        .filter_map(|(i, a)| {
            let from = a
                .payments
                .iter()
                .filter_map(|p| p.rsplit('@').next())
                .filter_map(|d| Date::parse_iso(d).ok())
                .min()
                .or(a.expected_date)?;
            let until = Date::parse_iso(day_of(&a.answered_at))
                .ok()
                .and_then(|day| {
                    detection
                        .series
                        .iter()
                        .find(|s| s.id == a.series_id)?
                        .occurrences
                        .iter()
                        .map(|o| o.date)
                        .filter(|d| *d > day)
                        .min()
                });
            if let Some(u) = until {
                lifted.push((i, u));
            }
            Some(Dropped {
                series_id: a.series_id.clone(),
                from,
                until,
                note: answer_note("not applicable", a),
            })
        })
        .collect();
    let judge = Judge {
        coverage: &coverage,
        as_of,
        history_start: as_of.add_days(-cfg.history_days),
        skipped,
        dropped,
    };
    let index: std::collections::HashMap<&str, &str> = upto
        .iter()
        .map(|t| (t.id.as_str(), t.account.as_str()))
        .collect();
    let lookup = |id: &str| index.get(id).map(|a| (*a).to_string());
    let judged_series: Vec<(&Series, SeriesAssessment)> = detection
        .series
        .iter()
        .filter(|s| judged(s))
        .map(|s| (s, judge.series(s, &lookup)))
        .collect();
    let applying: Vec<Answer> = answers
        .iter()
        .enumerate()
        .filter(|(i, _)| !lifted.iter().any(|(j, _)| j == i))
        .map(|(_, a)| a.clone())
        .collect();
    let answered: HashSet<&str> = applying.iter().map(|a| a.finding_id.as_str()).collect();
    let mut findings: Vec<Finding> = Vec::new();
    stale_accounts(&judged_series, &coverage, as_of, &mut findings);
    for s in &detection.series {
        let j = judged_series
            .iter()
            .find(|(x, _)| x.id == s.id)
            .map(|(_, j)| j);
        findings.extend(finding_series(s, j, as_of, cfg, &answered));
    }
    crate::findings::other_findings(&upto, &groups, detection, as_of, cfg, &mut findings);
    // A lifted answer no longer applies; one finding says the series is
    // judged again.
    for &(i, booked) in &lifted {
        if let Some((s, _)) = judged_series
            .iter()
            .find(|(s, _)| s.id == answers[i].series_id)
        {
            findings.push(judged_again(s, &answers[i], booked, as_of, cfg));
        }
    }
    apply_answers(&mut findings, &applying);
    sort_findings(&mut findings);
    let notice = migration_notice(&findings);
    let series: Vec<SeriesAssessment> = judged_series.into_iter().map(|(_, j)| j).collect();
    let horizon = horizon_of(&series, &coverage, as_of, cfg);
    let accounts = coverage
        .accounts
        .iter()
        .map(|a| AccountHorizon {
            account: a.account.clone(),
            account_shown: a.account_shown.clone(),
            checked_until: a.checked_until(),
            data_ends: a.data_ends(),
            closed_from: a.closed_from,
        })
        .collect();
    Assessment {
        as_of,
        series,
        accounts,
        findings,
        horizon,
        notice,
    }
}

/// "skipped once (words)".
fn answer_note(what: &str, a: &Answer) -> String {
    match &a.words {
        Some(w) => format!("{what} ({w})"),
        None => what.to_string(),
    }
}

/// The day before the stretch a shortfall names, or the day the data ends.
fn shortfall_end(s: &Shortfall) -> Option<Date> {
    match s {
        Shortfall::DataEnds { data_ends, .. } => *data_ends,
        Shortfall::SeveralCurrencies { .. } => None,
        Shortfall::NotCovered { from, .. } | Shortfall::NotClosing { from, .. } => {
            Some(from.add_days(-1))
        }
    }
}

/// Where the data ends and what cannot be checked, from the assessment.
/// Payments on an account with a `stale_account` finding count too: no
/// answer to that finding makes them checked. A stopped series expects
/// nothing further.
fn horizon_of(
    series: &[SeriesAssessment],
    coverage: &Coverage,
    as_of: Date,
    cfg: &FindingsConfig,
) -> DataHorizon {
    let history_start = as_of.add_days(-cfg.history_days);
    let mut unchecked: Vec<UncheckedPayment> = Vec::new();
    // On an account with several currencies: no day its data ends.
    let mut mixed = 0;
    for j in series {
        for p in j.expected.iter().filter(|p| {
            p.state == PaymentState::CannotBeChecked
                && p.expected_date >= history_start
                && !(j.stopped && p.after_last)
        }) {
            let Some(sf) = &p.shortfall else {
                continue;
            };
            if matches!(sf, Shortfall::SeveralCurrencies { .. }) {
                mixed += 1;
                continue;
            }
            unchecked.push(UncheckedPayment {
                series_id: j.series_id.clone(),
                counterparty: j.counterparty.clone(),
                direction: j.direction,
                cadence: j.cadence,
                expected_date: p.expected_date,
                amount_minor: j.amount_minor,
                currency: j.currency.clone(),
                data_ends: shortfall_end(sf).unwrap_or(p.expected_date),
                why: sf.phrase(),
            });
        }
    }
    unchecked.sort_by(|a, b| {
        (a.expected_date, &a.counterparty, &a.series_id).cmp(&(
            b.expected_date,
            &b.counterparty,
            &b.series_id,
        ))
    });
    let unchecked_since = unchecked.iter().map(|u| u.data_ends).min();
    let unchecked_count = unchecked.len() + mixed;
    unchecked.truncate(UNCHECKED_LISTED);
    let not_supported = coverage
        .accounts
        .iter()
        .filter(|a| a.currencies.is_empty())
        .flat_map(|a| {
            a.stretches
                .iter()
                .filter(|s| !s.basis.supports_absence() && s.from <= as_of)
                .map(|s| PeriodNote {
                    account: a.account_shown.clone(),
                    from: s.from,
                    to: s.to,
                    basis: s.basis,
                })
        })
        .collect();
    DataHorizon {
        as_of,
        data_ends: coverage
            .accounts
            .iter()
            .filter_map(|a| a.checked_until())
            .max()
            .map(|d| d.min(as_of)),
        unchecked_since,
        unchecked_count,
        unchecked,
        not_supported,
        several_currencies: coverage
            .accounts
            .iter()
            .filter_map(|a| a.several_currencies(&a.account_shown))
            .map(|s| s.phrase())
            .collect(),
    }
}
