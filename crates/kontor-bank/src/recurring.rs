//! Recurring series detection.
//!
//! # Grouping
//! Bookings are grouped by counterparty and direction (and currency). The
//! counterparty is the IBAN when the booking has one, else the normalized
//! payee name (see [`crate::normalize_payee`]). Zero amounts are ignored.
//!
//! # Schedules instead of gaps
//! A cadence is tested by fitting a schedule of expected dates, not by
//! averaging gaps. A monthly schedule is "day `d` of every month", with `d`
//! clamped to the month's length (a series on the 31st expects 28 February
//! and 31 March). Quarterly, half-yearly and yearly schedules add a month
//! phase; a weekly schedule is a fixed weekday. Every combination of phase
//! and day is tried; the one with the lowest cost wins, where each booking
//! costs its deviation in days, capped at the tolerance plus one (so a single
//! one-off booking cannot drag the schedule). Each booking is assigned to its
//! nearest expected date (its slot). Because slots come from the calendar,
//! February's short gap, a booking that slips over a weekend and a manual
//! transfer that drifts by a week all stay in their own slot, and a skipped
//! month shows up as an empty slot rather than as a long gap.
//!
//! | Cadence | Tolerance per booking | Max median deviation | Base grace |
//! |---|---|---|---|
//! | weekly | 2 days | 1 day | 3 days |
//! | monthly | 12 days | 4 days | 7 days |
//! | quarterly | 20 days | 7 days | 10 days |
//! | half-yearly | 25 days | 9 days | 14 days |
//! | yearly | 30 days | 10 days | 21 days |
//!
//! A fit is accepted as a series when:
//! - at least 3 slots are occupied (two occurrences are reported as a
//!   candidate, never as a series),
//! - at most 15 percent of the bookings fall outside the tolerance (one-off
//!   extras such as an annual settlement are dropped from the series),
//! - at least 75 percent of the slots between the first and the last booking
//!   are occupied (so a quarterly stream is not read as a broken monthly one),
//! - at most 25 percent of the occupied slots hold more than one booking,
//! - the median deviation from the expected dates is small (table above), so
//!   irregular shopping does not pass as a monthly series.
//!
//! When several cadences pass, the one with the best slot coverage wins.
//!
//! # Splitting a counterparty
//! When a counterparty's bookings do not fit as one series (for example a
//! payment provider that collects for several merchants, or two contracts
//! with one insurer), they are split, first by purpose shape (the purpose
//! without digits and month names), then the rest by exact amount. Every part
//! that fits on its own becomes a series; the rest is left alone. A price
//! change does not split a series, because the old and the new amount follow
//! each other in time and fit one schedule together.
//!
//! # Amounts
//! Within a slot holding several bookings, the booking closest to the
//! series' median amount is the primary one; the others are extras. Amount
//! statistics use primaries only. A series is `fixed` when its consecutive
//! primary amounts change at most `max(1, (n - 1) / 4)` times, where a change
//! is a difference above `max(0.01, 0.1 percent)` (a one-off that returns to
//! the previous amount counts once); otherwise it is
//! `variable`. The typical amount of a fixed series is the most common of the
//! last three primaries (ties to the latest); of a variable series, the
//! median of the last six.
//!
//! # Expected next date and grace
//! The expected next date is the slot after the last booking's slot. The
//! grace period is the base grace for the cadence, or the latest the series
//! has ever been paid plus two days if that is more, capped at the tolerance.

use std::collections::{BTreeMap, HashSet};

use serde::Serialize;

use crate::date::Date;
use crate::model::{Direction, Transaction};
use crate::normalize::purpose_shape;

/// Fewest occupied slots that make a series.
pub const MIN_OCCURRENCES: usize = 3;

/// How often a series repeats.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Cadence {
    /// Every week.
    Weekly,
    /// Every month.
    Monthly,
    /// Every three months.
    Quarterly,
    /// Every six months.
    HalfYearly,
    /// Every year.
    Yearly,
}

impl Cadence {
    /// All cadences, shortest first.
    pub const ALL: [Cadence; 5] = [
        Cadence::Weekly,
        Cadence::Monthly,
        Cadence::Quarterly,
        Cadence::HalfYearly,
        Cadence::Yearly,
    ];

    /// Lowercase name, for example `half-yearly`.
    pub fn as_str(self) -> &'static str {
        match self {
            Cadence::Weekly => "weekly",
            Cadence::Monthly => "monthly",
            Cadence::Quarterly => "quarterly",
            Cadence::HalfYearly => "half-yearly",
            Cadence::Yearly => "yearly",
        }
    }

    /// Approximate interval in days.
    pub fn nominal_days(self) -> i64 {
        match self {
            Cadence::Weekly => 7,
            Cadence::Monthly => 30,
            Cadence::Quarterly => 91,
            Cadence::HalfYearly => 182,
            Cadence::Yearly => 365,
        }
    }

    fn months(self) -> Option<i64> {
        match self {
            Cadence::Weekly => None,
            Cadence::Monthly => Some(1),
            Cadence::Quarterly => Some(3),
            Cadence::HalfYearly => Some(6),
            Cadence::Yearly => Some(12),
        }
    }

    /// Largest deviation in days from an expected date that still counts.
    pub fn tolerance_days(self) -> i64 {
        match self {
            Cadence::Weekly => 2,
            Cadence::Monthly => 12,
            Cadence::Quarterly => 20,
            Cadence::HalfYearly => 25,
            Cadence::Yearly => 30,
        }
    }

    fn max_median_deviation(self) -> i64 {
        match self {
            Cadence::Weekly => 1,
            Cadence::Monthly => 4,
            Cadence::Quarterly => 7,
            Cadence::HalfYearly => 9,
            Cadence::Yearly => 10,
        }
    }

    /// Days after the expected date before a booking counts as missing.
    pub fn base_grace_days(self) -> i64 {
        match self {
            Cadence::Weekly => 3,
            Cadence::Monthly => 7,
            Cadence::Quarterly => 10,
            Cadence::HalfYearly => 14,
            Cadence::Yearly => 21,
        }
    }
}

/// A calendar of expected dates: slot `k` has one expected date.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Schedule {
    cadence: Cadence,
    /// Weekly: day offset mod 7. Others: month offset mod the period.
    phase: i64,
    /// Day of month for month-based cadences.
    day: u8,
}

impl Schedule {
    /// Expected date of slot `k`.
    pub(crate) fn slot_date(&self, k: i64) -> Date {
        match self.cadence.months() {
            None => Date::from_epoch_days(k * 7 + self.phase),
            Some(p) => Date::from_month_index(k * p + self.phase, self.day),
        }
    }

    /// Nearest slot to `d` and the deviation in days (positive means late).
    /// On a tie the earlier slot wins, reading the booking as late.
    fn nearest(&self, d: Date) -> (i64, i64) {
        let base = match self.cadence.months() {
            None => (d.epoch_days() - self.phase).div_euclid(7),
            Some(p) => (d.month_index() - self.phase).div_euclid(p),
        };
        let mut best = (base, i64::MAX);
        for k in [base - 1, base, base + 1] {
            let dev = d.days_since(self.slot_date(k));
            if dev.abs() < best.1.abs() {
                best = (k, dev);
            }
        }
        best
    }

    fn candidates(cadence: Cadence) -> Vec<Schedule> {
        match cadence.months() {
            None => (0..7)
                .map(|phase| Schedule {
                    cadence,
                    phase,
                    day: 1,
                })
                .collect(),
            Some(p) => (0..p)
                .flat_map(|phase| {
                    (1..=31u8).map(move |day| Schedule {
                        cadence,
                        phase,
                        day,
                    })
                })
                .collect(),
        }
    }
}

/// Assignment of bookings to slots under one schedule.
#[derive(Clone, Debug)]
struct Fit {
    schedule: Schedule,
    /// Per booking: `(slot, deviation)` or `None` for an outlier.
    assign: Vec<Option<(i64, i64)>>,
    inliers: usize,
    /// Sum over bookings of `min(|deviation|, tolerance + 1)`: an outlier
    /// costs a fixed amount, so one odd booking cannot drag the schedule.
    cost: i64,
}

#[derive(Clone, Copy, Debug)]
struct FitStats {
    n: usize,
    occupied: usize,
    span: usize,
    dup_slots: usize,
    median_dev: i64,
}

impl Fit {
    fn with(dates: &[Date], schedule: Schedule) -> Fit {
        let tol = schedule.cadence.tolerance_days();
        let mut cost = 0;
        let assign: Vec<Option<(i64, i64)>> = dates
            .iter()
            .map(|d| {
                let (k, dev) = schedule.nearest(*d);
                cost += dev.abs().min(tol + 1);
                (dev.abs() <= tol).then_some((k, dev))
            })
            .collect();
        let inliers = assign.iter().flatten().count();
        Fit {
            schedule,
            assign,
            inliers,
            cost,
        }
    }

    fn best(dates: &[Date], cadence: Cadence) -> Option<Fit> {
        let mut best: Option<Fit> = None;
        for schedule in Schedule::candidates(cadence) {
            let fit = Fit::with(dates, schedule);
            let better = match &best {
                None => true,
                Some(b) => fit.cost < b.cost || (fit.cost == b.cost && fit.inliers > b.inliers),
            };
            if better {
                best = Some(fit);
            }
        }
        best
    }

    fn stats(&self) -> FitStats {
        let mut per_slot: BTreeMap<i64, usize> = BTreeMap::new();
        let mut devs: Vec<i64> = Vec::new();
        for (k, dev) in self.assign.iter().flatten() {
            *per_slot.entry(*k).or_default() += 1;
            devs.push(dev.abs());
        }
        devs.sort_unstable();
        let span = match (per_slot.keys().next(), per_slot.keys().next_back()) {
            (Some(first), Some(last)) => usize::try_from(last - first + 1).unwrap_or(usize::MAX),
            _ => 0,
        };
        FitStats {
            n: self.assign.len(),
            occupied: per_slot.len(),
            span,
            dup_slots: per_slot.values().filter(|c| **c > 1).count(),
            median_dev: devs.get(devs.len() / 2).copied().unwrap_or(0),
        }
    }
}

/// True when a fit is good enough to assert a series (see the module docs).
fn accepted(fit: &Fit) -> bool {
    let s = fit.stats();
    let outliers = s.n - fit.inliers;
    let cadence = fit.schedule.cadence;
    s.occupied >= MIN_OCCURRENCES
        && outliers * 100 <= s.n * 15
        && s.occupied * 4 >= s.span * 3
        && s.dup_slots * 4 <= s.occupied
        && s.median_dev <= cadence.max_median_deviation()
}

/// The best accepted fit over all cadences.
fn choose(dates: &[Date]) -> Option<Fit> {
    let mut best: Option<(Fit, FitStats)> = None;
    for cadence in Cadence::ALL {
        let Some(fit) = Fit::best(dates, cadence) else {
            continue;
        };
        if !accepted(&fit) {
            continue;
        }
        let s = fit.stats();
        let better = match &best {
            None => true,
            Some((bf, bs)) => {
                // Higher coverage first, then fewer outliers.
                let lhs = s.occupied * bs.span;
                let rhs = bs.occupied * s.span;
                lhs > rhs || (lhs == rhs && fit.inliers > bf.inliers)
            }
        };
        if better {
            best = Some((fit, s));
        }
    }
    best.map(|(f, _)| f)
}

/// Fixed or variable amounts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AmountKind {
    /// The same amount, with at most occasional changes.
    Fixed,
    /// An amount that varies from booking to booking.
    Variable,
}

impl AmountKind {
    /// `fixed` or `variable`.
    pub fn as_str(self) -> &'static str {
        match self {
            AmountKind::Fixed => "fixed",
            AmountKind::Variable => "variable",
        }
    }

    /// Largest difference in minor units that still counts as the same
    /// amount, relative to `reference`: fixed series allow
    /// `max(1, 0.1 percent)`, variable series 30 percent.
    pub fn tolerance(self, reference: i64) -> i64 {
        let r = reference.saturating_abs();
        match self {
            AmountKind::Fixed => (r / 1000).max(1),
            AmountKind::Variable => r.saturating_mul(3) / 10,
        }
    }

    /// True when `a` and `b` differ by more than the tolerance around `reference`.
    pub fn differs(self, a: i64, b: i64, reference: i64) -> bool {
        (a.saturating_abs() - b.saturating_abs()).saturating_abs() > self.tolerance(reference)
    }
}

/// One booking of a series.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Occurrence {
    /// Transaction id in the store.
    pub transaction_id: String,
    /// Booking date.
    pub date: Date,
    /// Signed amount in minor units.
    pub amount_minor: i64,
    /// The schedule's expected date for this booking.
    pub expected_date: Date,
    /// Days from the expected date to the booking (positive is late).
    pub deviation_days: i64,
    /// False for an extra booking in a slot that already has one.
    pub primary: bool,
    #[serde(skip)]
    pub(crate) slot: i64,
}

/// A detected recurring series.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Series {
    /// Id: counterparty key, direction and the first booking's transaction
    /// id. Stable while the first booking stays in the series.
    pub id: String,
    /// Counterparty name from the latest booking.
    pub counterparty: String,
    /// `iban:<IBAN>` or `payee:<normalized name>`.
    pub counterparty_key: String,
    /// Counterparty IBAN, when grouped by IBAN.
    pub iban: Option<String>,
    /// Debit or credit.
    pub direction: Direction,
    /// Currency of all bookings.
    pub currency: String,
    /// Detected cadence.
    pub cadence: Cadence,
    /// Typical signed amount in minor units.
    pub typical_amount_minor: i64,
    /// Fixed or variable.
    pub amount_kind: AmountKind,
    /// First booking.
    pub first_date: Date,
    /// Latest booking.
    pub last_date: Date,
    /// Bookings in the series, extras included.
    pub count: usize,
    /// Next expected booking date.
    pub expected_next: Date,
    /// Days of grace after an expected date before it counts as missed.
    pub grace_days: i64,
    /// The bookings, oldest first.
    pub occurrences: Vec<Occurrence>,
    #[serde(skip)]
    pub(crate) schedule: Schedule,
}

impl Series {
    /// Expected date of slot `k` of this series.
    pub(crate) fn slot_date(&self, k: i64) -> Date {
        self.schedule.slot_date(k)
    }

    /// Primary bookings, oldest first.
    pub fn primaries(&self) -> impl Iterator<Item = &Occurrence> {
        self.occurrences.iter().filter(|o| o.primary)
    }

    pub(crate) fn first_slot(&self) -> i64 {
        self.occurrences.iter().map(|o| o.slot).min().unwrap_or(0)
    }

    pub(crate) fn last_slot(&self) -> i64 {
        self.occurrences.iter().map(|o| o.slot).max().unwrap_or(0)
    }
}

/// A counterparty with two bookings one interval apart: not enough to assert
/// a series, worth showing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Candidate {
    /// Counterparty name from the latest booking.
    pub counterparty: String,
    /// Grouping key.
    pub counterparty_key: String,
    /// Debit or credit.
    pub direction: Direction,
    /// Currency.
    pub currency: String,
    /// The cadence the two bookings would fit.
    pub cadence: Cadence,
    /// Latest signed amount in minor units.
    pub amount_minor: i64,
    /// The two booking dates.
    pub dates: Vec<Date>,
    /// When the third booking would be due.
    pub expected_next: Date,
}

/// Result of [`detect_series`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Detection {
    /// Asserted series.
    pub series: Vec<Series>,
    /// Two-booking candidates.
    pub candidates: Vec<Candidate>,
}

/// Grouping key of a booking, or `None` when it has neither IBAN nor payee.
pub fn counterparty_key(t: &Transaction) -> Option<String> {
    match &t.iban {
        Some(iban) if !iban.is_empty() => Some(format!("iban:{iban}")),
        _ if !t.payee_norm.is_empty() => Some(format!("payee:{}", t.payee_norm)),
        _ => None,
    }
}

/// Detect recurring series in a set of transactions.
pub fn detect_series(txns: &[Transaction]) -> Detection {
    let refs: Vec<&Transaction> = txns.iter().collect();
    detect_refs(&refs)
}

type GroupKey = (String, Direction, String);

pub(crate) fn detect_refs(txns: &[&Transaction]) -> Detection {
    let mut groups: BTreeMap<GroupKey, Vec<&Transaction>> = BTreeMap::new();
    for t in txns.iter().copied() {
        if t.amount_minor == 0 {
            continue;
        }
        if let Some(key) = counterparty_key(t) {
            groups
                .entry((key, t.direction(), t.currency.clone()))
                .or_default()
                .push(t);
        }
    }
    let mut out = Detection::default();
    for (key, mut members) in groups {
        members.sort_by(|a, b| (a.booking_date, &a.id).cmp(&(b.booking_date, &b.id)));
        analyse_group(&key, &members, &mut out);
    }
    out.series.sort_by(|a, b| {
        (a.direction, a.counterparty.to_lowercase(), a.first_date).cmp(&(
            b.direction,
            b.counterparty.to_lowercase(),
            b.first_date,
        ))
    });
    out.candidates.sort_by(|a, b| {
        (a.direction, a.counterparty.to_lowercase())
            .cmp(&(b.direction, b.counterparty.to_lowercase()))
    });
    out
}

fn dates_of(members: &[&Transaction]) -> Vec<Date> {
    members.iter().map(|t| t.booking_date).collect()
}

fn analyse_group(key: &GroupKey, members: &[&Transaction], out: &mut Detection) {
    if members.len() == 2 {
        if let Some(c) = candidate(key, members) {
            out.candidates.push(c);
        }
        return;
    }
    if members.len() < MIN_OCCURRENCES {
        return;
    }
    if let Some(fit) = choose(&dates_of(members)) {
        out.series.push(build_series(key, members, &fit));
        return;
    }

    // Split into distinct streams: purpose shape first, then exact amount.
    let mut taken: HashSet<&str> = HashSet::new();
    let by_shape = partition(members, |t| {
        purpose_shape(t.purpose.as_deref().unwrap_or(""))
    });
    if by_shape.len() >= 2 {
        for part in by_shape.values() {
            try_part(key, part, &mut taken, out);
        }
    }
    let rest: Vec<&Transaction> = members
        .iter()
        .copied()
        .filter(|t| !taken.contains(t.id.as_str()))
        .collect();
    let by_amount = partition(&rest, |t| t.amount_minor);
    if by_amount.len() >= 2 {
        for part in by_amount.values() {
            try_part(key, part, &mut taken, out);
        }
    }
}

fn partition<'a, K: Ord>(
    members: &[&'a Transaction],
    key: impl Fn(&Transaction) -> K,
) -> BTreeMap<K, Vec<&'a Transaction>> {
    let mut map: BTreeMap<K, Vec<&Transaction>> = BTreeMap::new();
    for t in members.iter().copied() {
        map.entry(key(t)).or_default().push(t);
    }
    map
}

fn try_part<'a>(
    key: &GroupKey,
    part: &[&'a Transaction],
    taken: &mut HashSet<&'a str>,
    out: &mut Detection,
) {
    if part.len() < MIN_OCCURRENCES {
        return;
    }
    if let Some(fit) = choose(&dates_of(part)) {
        let series = build_series(key, part, &fit);
        for o in &series.occurrences {
            if let Some(t) = part.iter().find(|t| t.id == o.transaction_id) {
                taken.insert(t.id.as_str());
            }
        }
        out.series.push(series);
    }
}

fn candidate(key: &GroupKey, members: &[&Transaction]) -> Option<Candidate> {
    let dates = dates_of(members);
    for cadence in [
        Cadence::Monthly,
        Cadence::Quarterly,
        Cadence::HalfYearly,
        Cadence::Yearly,
    ] {
        let Some(fit) = Fit::best(&dates, cadence) else {
            continue;
        };
        let s = fit.stats();
        if fit.inliers == 2
            && s.occupied == 2
            && s.span == 2
            && s.median_dev <= cadence.max_median_deviation()
        {
            let last_slot = fit.assign.iter().flatten().map(|(k, _)| *k).max()?;
            let latest = members.last()?;
            return Some(Candidate {
                counterparty: latest.payee.clone(),
                counterparty_key: key.0.clone(),
                direction: key.1,
                currency: key.2.clone(),
                cadence,
                amount_minor: latest.amount_minor,
                dates,
                expected_next: fit.schedule.slot_date(last_slot + 1),
            });
        }
    }
    None
}

fn median(values: &mut [i64]) -> i64 {
    values.sort_unstable();
    match values.len() {
        0 => 0,
        n if n % 2 == 1 => values[n / 2],
        n => (values[n / 2 - 1] + values[n / 2]) / 2,
    }
}

/// Most common value, ties going to the one that occurs latest.
pub(crate) fn mode_latest(values: &[i64]) -> Option<i64> {
    let mut best: Option<(usize, usize, i64)> = None;
    for (i, v) in values.iter().enumerate() {
        let count = values.iter().filter(|x| *x == v).count();
        let candidate = (count, i, *v);
        if best.is_none_or(|b| (candidate.0, candidate.1) > (b.0, b.1)) {
            best = Some(candidate);
        }
    }
    best.map(|b| b.2)
}

fn classify(amounts: &[i64]) -> AmountKind {
    let same = |a: i64, b: i64| !AmountKind::Fixed.differs(a, b, b);
    // A return to the level of two bookings back closes a one-off and is not
    // counted as a second change.
    let changes = (1..amounts.len())
        .filter(|&i| !same(amounts[i], amounts[i - 1]))
        .filter(|&i| !(i >= 2 && same(amounts[i], amounts[i - 2])))
        .count();
    let allowed = (amounts.len().saturating_sub(1) / 4).max(1);
    if changes <= allowed {
        AmountKind::Fixed
    } else {
        AmountKind::Variable
    }
}

fn build_series(key: &GroupKey, members: &[&Transaction], fit: &Fit) -> Series {
    let schedule = fit.schedule;
    let cadence = schedule.cadence;
    let inliers: Vec<(&Transaction, i64, i64)> = members
        .iter()
        .zip(&fit.assign)
        .filter_map(|(t, a)| a.map(|(k, dev)| (*t, k, dev)))
        .collect();
    let mut abs_amounts: Vec<i64> = inliers
        .iter()
        .map(|(t, _, _)| t.amount_minor.abs())
        .collect();
    let median_abs = median(&mut abs_amounts);

    let mut slots: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
    for (i, (_, k, _)) in inliers.iter().enumerate() {
        slots.entry(*k).or_default().push(i);
    }
    let mut primary = vec![false; inliers.len()];
    for idxs in slots.values() {
        let best = idxs
            .iter()
            .copied()
            .min_by_key(|i| ((inliers[*i].0.amount_minor.abs() - median_abs).abs(), *i));
        if let Some(b) = best {
            primary[b] = true;
        }
    }
    let occurrences: Vec<Occurrence> = inliers
        .iter()
        .zip(&primary)
        .map(|((t, k, dev), p)| Occurrence {
            transaction_id: t.id.clone(),
            date: t.booking_date,
            amount_minor: t.amount_minor,
            expected_date: schedule.slot_date(*k),
            deviation_days: *dev,
            primary: *p,
            slot: *k,
        })
        .collect();

    let prim_amounts: Vec<i64> = occurrences
        .iter()
        .filter(|o| o.primary)
        .map(|o| o.amount_minor)
        .collect();
    let amount_kind = classify(&prim_amounts);
    let typical_amount_minor = match amount_kind {
        AmountKind::Fixed => {
            let tail = &prim_amounts[prim_amounts.len().saturating_sub(3)..];
            mode_latest(tail).unwrap_or(0)
        }
        AmountKind::Variable => {
            let mut tail = prim_amounts[prim_amounts.len().saturating_sub(6)..].to_vec();
            median(&mut tail)
        }
    };
    let latest_dev = occurrences
        .iter()
        .filter(|o| o.primary)
        .map(|o| o.deviation_days)
        .max()
        .unwrap_or(0);
    let base = cadence.base_grace_days();
    let grace_days = base
        .max(latest_dev + 2)
        .min(cadence.tolerance_days().max(base));

    let first_date = occurrences
        .first()
        .map_or(Date::from_epoch_days(0), |o| o.date);
    let last_date = occurrences.last().map_or(first_date, |o| o.date);
    let last_slot = occurrences.iter().map(|o| o.slot).max().unwrap_or(0);
    let latest = inliers.last().map(|(t, _, _)| *t);
    let first_id = inliers.first().map_or("", |(t, _, _)| t.id.as_str());
    Series {
        id: format!("{}/{}/{first_id}", key.0, key.1.as_str()),
        counterparty: latest.map(|t| t.payee.clone()).unwrap_or_default(),
        counterparty_key: key.0.clone(),
        iban: key.0.strip_prefix("iban:").map(str::to_string),
        direction: key.1,
        currency: key.2.clone(),
        cadence,
        typical_amount_minor,
        amount_kind,
        first_date,
        last_date,
        count: occurrences.len(),
        expected_next: schedule.slot_date(last_slot + 1),
        grace_days,
        occurrences,
        schedule,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{date, monthly, refs, series, tx};

    const IBAN: &str = "DE00123400000000000001";

    fn only_series(txns: &[Transaction]) -> Series {
        let d = detect_series(txns);
        assert_eq!(d.series.len(), 1, "series: {:#?}", d.series);
        d.series.into_iter().next().unwrap()
    }

    #[test]
    fn monthly_with_weekend_slips() {
        // The 1st, moved to Monday when it falls on a weekend.
        let dates = monthly(2025, 10, 1, 14);
        let s = only_series(&series(
            &refs(&dates),
            -4_990,
            "Beispiel Fitness GmbH",
            IBAN,
        ));
        assert_eq!(s.cadence, Cadence::Monthly);
        assert_eq!(s.count, 14);
        assert_eq!(s.amount_kind, AmountKind::Fixed);
        assert_eq!(s.typical_amount_minor, -4_990);
        assert_eq!(s.direction, Direction::Debit);
        assert_eq!(s.first_date, date("2025-10-01"));
        assert_eq!(s.expected_next, date("2026-12-01"));
        assert_eq!(s.iban.as_deref(), Some(IBAN));
        assert_eq!(s.counterparty, "Beispiel Fitness GmbH");
        assert!(s.occurrences.iter().all(|o| o.primary));
        assert!(
            s.occurrences
                .iter()
                .all(|o| (0..=2).contains(&o.deviation_days))
        );
    }

    #[test]
    fn end_of_month_series_handles_february() {
        let dates = [
            "2025-10-31",
            "2025-11-28",
            "2025-12-31",
            "2026-01-30",
            "2026-02-27",
            "2026-03-31",
            "2026-04-30",
        ];
        let s = only_series(&series(&dates, -1_000, "Ultimo AG", IBAN));
        assert_eq!(s.cadence, Cadence::Monthly);
        assert_eq!(s.count, 7);
        assert_eq!(s.expected_next, date("2026-05-31"));
        assert_eq!(s.slot_date(s.last_slot() - 2), date("2026-02-28"));
    }

    #[test]
    fn drifting_manual_transfer_stays_monthly() {
        let dates = [
            "2025-10-01",
            "2025-10-31",
            "2025-12-02",
            "2026-01-08",
            "2026-02-02",
            "2026-03-02",
            "2026-04-01",
            "2026-05-04",
            "2026-06-01",
            "2026-07-09",
            "2026-08-03",
        ];
        let s = only_series(&series(&dates, -115_000, "Vermietung", IBAN));
        assert_eq!(s.cadence, Cadence::Monthly);
        assert_eq!(s.count, 11);
        assert!(s.grace_days > Cadence::Monthly.base_grace_days());
        assert!(s.grace_days <= Cadence::Monthly.tolerance_days());
    }

    #[test]
    fn skipped_month_leaves_an_empty_slot() {
        let mut dates = monthly(2025, 10, 15, 12);
        dates.remove(6);
        let s = only_series(&series(&refs(&dates), -31_245, "Leasing", IBAN));
        assert_eq!(s.cadence, Cadence::Monthly);
        assert_eq!(s.last_slot() - s.first_slot() + 1, 12);
        assert_eq!(s.count, 11);
    }

    #[test]
    fn quarterly_half_yearly_and_weekly() {
        let q = [
            "2025-01-15",
            "2025-04-15",
            "2025-07-15",
            "2025-10-15",
            "2026-01-15",
        ];
        assert_eq!(
            only_series(&series(&q, -9_000, "Q", IBAN)).cadence,
            Cadence::Quarterly
        );

        let h = ["2024-03-01", "2024-09-02", "2025-03-03", "2025-09-01"];
        assert_eq!(
            only_series(&series(&h, -20_000, "H", IBAN)).cadence,
            Cadence::HalfYearly
        );

        let w: Vec<String> = (0..8)
            .map(|i| date("2026-09-04").add_days(7 * i).to_string())
            .collect();
        let s = only_series(&series(&refs(&w), -1_500, "W", IBAN));
        assert_eq!(s.cadence, Cadence::Weekly);
        assert_eq!(s.expected_next, date("2026-10-30"));
    }

    #[test]
    fn yearly_needs_three_bookings() {
        let two = series(&["2025-11-03", "2026-11-02"], -38_920, "Versicherung", IBAN);
        let d = detect_series(&two);
        assert!(d.series.is_empty());
        assert_eq!(d.candidates.len(), 1);
        assert_eq!(d.candidates[0].cadence, Cadence::Yearly);
        assert_eq!(d.candidates[0].dates.len(), 2);

        let three = series(
            &["2024-11-04", "2025-11-03", "2026-11-02"],
            -38_920,
            "Versicherung",
            IBAN,
        );
        assert_eq!(only_series(&three).cadence, Cadence::Yearly);
    }

    #[test]
    fn irregular_card_payments_are_not_a_series() {
        let mut day = date("2025-10-02");
        let mut txns = Vec::new();
        let gaps = [
            3, 9, 2, 6, 4, 8, 2, 5, 7, 3, 9, 4, 2, 6, 8, 3, 5, 9, 2, 4, 7, 6, 3, 8,
        ];
        let amounts = [1_234, 4_567, 899, 7_310, 2_250, 5_115, 1_999, 3_420];
        for (i, g) in gaps.iter().cycle().take(70).enumerate() {
            let amount = -amounts[i % amounts.len()] - i as i64;
            txns.push(tx(&day.to_string(), amount, "Beispielmarkt", None, ""));
            day = day.add_days(*g);
        }
        // Fuel every two to six weeks.
        let mut day = date("2025-10-05");
        for (i, g) in [16, 37, 22, 41, 14, 29, 33, 19, 44, 25, 31, 17]
            .iter()
            .enumerate()
        {
            txns.push(tx(
                &day.to_string(),
                -5_000 - 37 * i as i64,
                "Tankstelle",
                None,
                "",
            ));
            day = day.add_days(*g);
        }
        let d = detect_series(&txns);
        assert!(d.series.is_empty(), "{:#?}", d.series);
    }

    #[test]
    fn price_change_does_not_split_the_series() {
        let dates = monthly(2026, 4, 12, 6);
        let mut txns = series(&refs(&dates[..3]), -100, "Streamflix Digital Ltd", IBAN);
        txns.extend(series(
            &refs(&dates[3..]),
            -3_499,
            "Streamflix Digital Ltd",
            IBAN,
        ));
        let s = only_series(&txns);
        assert_eq!(s.count, 6);
        assert_eq!(s.amount_kind, AmountKind::Fixed);
        assert_eq!(s.typical_amount_minor, -3_499);
    }

    #[test]
    fn concurrent_streams_at_one_counterparty_are_split() {
        let dates = monthly(2025, 10, 1, 8);
        let mut txns = series(&refs(&dates), -1_230, "Beispiel Versicherung AG", IBAN);
        txns.extend(series(
            &refs(&dates),
            -4_560,
            "Beispiel Versicherung AG",
            IBAN,
        ));
        let d = detect_series(&txns);
        let mut amounts: Vec<i64> = d.series.iter().map(|s| s.typical_amount_minor).collect();
        amounts.sort_unstable();
        assert_eq!(amounts, [-4_560, -1_230]);
        assert!(
            d.series
                .iter()
                .all(|s| s.count == 8 && s.cadence == Cadence::Monthly)
        );
        assert_ne!(d.series[0].id, d.series[1].id);
    }

    #[test]
    fn payment_provider_split_by_purpose() {
        let pp = "DE00565600000000000056";
        let mut txns: Vec<Transaction> = monthly(2026, 1, 8, 8)
            .iter()
            .map(|d| {
                tx(
                    d,
                    -1_399,
                    "PayBeispiel Europe",
                    Some(pp),
                    "1029384756 PB Streamdienst Abo",
                )
            })
            .collect();
        let shopping = [
            "2026-01-03",
            "2026-01-21",
            "2026-02-11",
            "2026-02-14",
            "2026-03-30",
            "2026-05-02",
            "2026-05-19",
            "2026-06-25",
            "2026-07-01",
        ];
        for (i, d) in shopping.iter().enumerate() {
            let purpose = format!("{i}99 PB Einkauf bei Shop{i}");
            txns.push(tx(
                d,
                -2_000 - 311 * i as i64,
                "PayBeispiel Europe",
                Some(pp),
                &purpose,
            ));
        }
        let s = only_series(&txns);
        assert_eq!(s.count, 8);
        assert_eq!(s.typical_amount_minor, -1_399);
    }

    #[test]
    fn variable_salary_is_variable() {
        let dates = monthly(2025, 10, 28, 12);
        let pay = [
            318_412, 331_077, 342_950, 309_833, 314_260, 326_118, 311_904, 329_475, 335_210,
            316_688, 322_041, 308_755,
        ];
        let txns: Vec<Transaction> = dates
            .iter()
            .zip(pay)
            .map(|(d, p)| tx(d, p, "Musterwerk Technik GmbH", Some(IBAN), "Gehalt"))
            .collect();
        let s = only_series(&txns);
        assert_eq!(s.direction, Direction::Credit);
        assert_eq!(s.amount_kind, AmountKind::Variable);
        assert!((308_755..=342_950).contains(&s.typical_amount_minor));
    }

    #[test]
    fn one_off_extra_is_dropped_not_absorbed() {
        let dates = monthly(2025, 10, 5, 14);
        let mut txns = series(&refs(&dates), -7_800, "Stadtwerke", IBAN);
        txns.push(tx(
            "2026-02-20",
            -14_237,
            "Stadtwerke",
            Some(IBAN),
            "Jahresabrechnung",
        ));
        let s = only_series(&txns);
        assert_eq!(s.count, 14);
        assert_eq!(s.expected_next, date("2026-12-05"));
    }

    #[test]
    fn same_day_double_is_an_extra() {
        let dates = monthly(2025, 10, 15, 10);
        let mut txns = series(&refs(&dates), -15_000, "Tilda Beispiel", IBAN);
        txns.push(tx(
            &dates[4],
            -15_000,
            "Tilda Beispiel",
            Some(IBAN),
            "Beitrag",
        ));
        let s = only_series(&txns);
        assert_eq!(s.count, 11);
        assert_eq!(s.primaries().count(), 10);
    }

    #[test]
    fn grouping_keys() {
        let with_iban = tx("2026-01-01", -1, "A GmbH", Some(IBAN), "");
        assert_eq!(
            counterparty_key(&with_iban).unwrap(),
            format!("iban:{IBAN}")
        );
        let card = tx(
            "2026-01-01",
            -1,
            "Baeckerei Kornfeld 12//Musterstadt",
            None,
            "",
        );
        assert_eq!(counterparty_key(&card).unwrap(), "payee:baeckerei kornfeld");
        let nameless = tx("2026-01-01", -1, "", None, "");
        assert_eq!(counterparty_key(&nameless), None);
        // Zero amounts never make a series.
        let zeros = series(&["2026-01-01", "2026-02-02", "2026-03-02"], 0, "Z", IBAN);
        assert!(detect_series(&zeros).series.is_empty());
    }

    #[test]
    fn amount_helpers() {
        assert_eq!(mode_latest(&[1, 2, 2, 1]), Some(1));
        assert_eq!(mode_latest(&[1, 2, 2]), Some(2));
        assert_eq!(mode_latest(&[]), None);
        assert_eq!(
            classify(&[-100, -100, -100, -3_499, -3_499]),
            AmountKind::Fixed
        );
        assert_eq!(classify(&[100, 120, 90, 130, 95]), AmountKind::Variable);
        assert!(!AmountKind::Fixed.differs(-63_510, -63_511, -63_511));
        assert!(AmountKind::Fixed.differs(-90_500, -90_000, -90_000));
        assert!(!AmountKind::Variable.differs(330_000, 300_000, 300_000));
        assert!(AmountKind::Variable.differs(150_000, 300_000, 300_000));
        assert_eq!(AmountKind::Fixed.tolerance(0), 1);
        assert_eq!(AmountKind::Variable.tolerance(-1_000), 300);
        assert_eq!(AmountKind::Fixed.as_str(), "fixed");
        assert_eq!(Cadence::HalfYearly.as_str(), "half-yearly");
        assert_eq!(Cadence::Yearly.nominal_days(), 365);
    }
}
