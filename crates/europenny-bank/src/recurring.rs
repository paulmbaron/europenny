//! Recurring series detection.
//!
//! # Grouping
//! Bookings are grouped by counterparty, direction and currency. The
//! counterparty is the IBAN when the booking has one, else the payee
//! identity: the normalized payee name (see [`crate::normalize_payee`]) plus
//! every token with a digit that recurs, unchanged, in at least two bookings
//! with the same normalized name. A customer number that stays the same
//! ("KD 12345678" and "KD 87654321") separates two counterparties; a
//! reference that changes with every booking ("Ref 100231", "Ref 100232") is
//! dropped. Zero amounts are ignored, and so are refunds, cash and returned
//! direct debits: they never form or join a series.
//!
//! A customer number printed on only some bookings ("Versand" for three
//! months, then "Versand 4711") would split one counterparty in two: a payee
//! group whose name has no digit merges into the single payee group named
//! the same plus digit tokens, when the two do not overlap in time and fit
//! one schedule together.
//!
//! A payee group without IBAN is merged into an IBAN group of the same
//! direction and currency whose most common payee identity is the same, when
//! the combined bookings fit one schedule (the two follow each other or
//! interleave). When several IBAN groups qualify, only those whose most
//! common raw payee name equals the payee group's stay; unless exactly one
//! remains, nothing merges.
//!
//! # Schedules instead of gaps
//! A cadence is tested by fitting a schedule of expected dates, not by
//! averaging gaps. A monthly schedule is "day `d` of every month", with `d`
//! clamped to the month's length (a series on the 31st expects 28 February
//! and 31 March). Bi-monthly, quarterly, half-yearly and yearly schedules add
//! a month phase; a weekly schedule is a fixed weekday. Every combination of
//! phase and day is tried; the one with the lowest cost wins, where each
//! booking costs its deviation in days, capped at the tolerance plus one (so a
//! single one-off booking cannot drag the schedule). Each booking is assigned
//! to its nearest expected date (its slot). Because slots come from the
//! calendar, February's short gap, a booking that slips over a weekend and a
//! manual transfer that drifts by a week all stay in their own slot, and a
//! skipped month shows up as an empty slot rather than as a long gap.
//!
//! | Cadence | Tolerance per booking | Max median deviation | Base grace |
//! |---|---|---|---|
//! | weekly | 2 days | 1 day | 3 days |
//! | monthly | 12 days | 4 days | 7 days |
//! | bi-monthly | 15 days | 5 days | 8 days |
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
//! # Paid within the month
//! Some payers wander within the month (days 1, 5, 10, 28, 30 ...). A
//! within-month schedule takes the calendar month as the slot. It is accepted
//! with at least 3 occupied months, 75 percent coverage and never two bookings
//! in one month, and it replaces a monthly day schedule only when it has
//! fewer flaws (empty slots plus double slots). Its due date is the last day
//! of the month.
//!
//! # Splitting a counterparty
//! When a counterparty's bookings do not fit as one series (for example a
//! payment provider that collects for several merchants, or two contracts
//! with one insurer), they are split, first by purpose shape (the purpose
//! without digits and month names), then the rest by exact amount. Every part
//! that fits on its own becomes a series with a stream key (`shape:...` or
//! `amount:...`); the rest is left alone. An amount stream needs at least 4
//! bookings and a weekly or monthly cadence (so three equal amounts half a
//! year apart at a busy merchant are not a series). A price change does not split a series,
//! because the old and the new amount follow each other in time and fit one
//! schedule together.
//!
//! # When the whole history does not fit
//! When no day-based schedule fits the whole history, the current run comes
//! first and the split only after it. These are tried in order and the
//! first that works is used:
//! 1. a regular core followed by zero, one or two bookings paid off the
//!    schedule (see below). The core is the whole history before those
//!    bookings, or a confirmed change of payment day: the longest recent
//!    suffix (searched within the last 36 bookings) that fits a day-based
//!    schedule with at least 3 occupied slots, starting with a booking
//!    within the cadence's median deviation of its expected date, where the
//!    three bookings before it fit on their own (all within tolerance) on
//!    another day: more than 3 days away for month-based cadences, another
//!    weekday for weekly ones. That series is the suffix and carries a
//!    confirmed [`ScheduleChange`]. A second move is found the same way;
//! 2. unless the whole history fits the within-month schedule, the same
//!    recent suffix without the condition on earlier bookings, so a series
//!    that became regular lately stays alive. Amount changes inside the run
//!    are allowed;
//! 3. split into streams (above);
//! 4. the within-month schedule over the whole history.
//!
//! Older runs are history and do not block the current one: the suffix
//! search moves on to a shorter suffix whenever a longer one, reaching back
//! over a pause or an earlier price regime, does not fit. When most of a
//! group's bookings are card payments, a run in steps 1 and 2 counts only
//! when its amounts are fixed, so random shopping at one merchant never
//! forms a run.
//!
//! # Paid off the schedule
//! For month-based day schedules, a booking outside the tolerance still pays
//! a slot when its amount is in the series' amount class (exact for fixed,
//! within 30 percent for variable), it lies inside the slot's interval (its
//! calendar month for monthly series), and the slot is empty and not before
//! the first one. It is marked `off_schedule`. When such a booking comes
//! after the last regular slot, the series carries an unconfirmed
//! [`ScheduleChange`] from the first of them, and the next slots are expected
//! on the new day until the change is confirmed or disproved.
//!
//! # Amounts
//! Within a slot holding several bookings, the booking closest to the
//! series' median amount is the primary one; the others are extras. Amount
//! statistics use primaries only. Fixed amounts are exact: any difference is a
//! change. A series is `fixed` when its consecutive primary amounts change at
//! most `max(1, (n - 1) / 4)` times (a one-off that returns to the previous
//! amount counts once); otherwise it is `variable`. Variable series compare
//! with a relative tolerance of 30 percent. The typical amount of a fixed
//! series is the most common of the last three primaries (ties to the
//! latest); of a variable series, the median of the last six. It is signed:
//! negative for debits.
//!
//! # Obligations and habits
//! A series is an `obligation` when most of its bookings are direct debits,
//! transfers, standing orders or unmapped kinds, or when it is a card series
//! with a fixed amount at a monthly or longer cadence. A card stream found
//! by splitting on the amount (its amount is exact by construction) is an
//! obligation only when it is monthly and has at least 4 consecutive slots
//! paid on the schedule with a median deviation within the cadence's limit:
//! two subscriptions at one streaming service, or a fixed monthly charge at
//! a marketplace among one-off purchases. Everything else (card or cash
//! spending with variable amounts, weekly card payments, an amount stream
//! with gaps) is a `habit`. Habits are listed but never produce series
//! findings.
//!
//! # Initiator
//! Who starts a payment: `incoming` for credits; for debits `user` when most
//! bookings are transfers or standing orders (the person sends it),
//! `creditor` when most are direct debits or card payments (the payee
//! collects), else `unknown` (labels the profile does not map), which never
//! raises an alert. The series also carries its most common booking kind;
//! interest series never produce findings.
//!
//! [`Series::matches_counterparty`] matches a text with a digit ("Parkhaus
//! 1") against whole words of the name, so it does not find "Parkhaus 2".
//!
//! # Expected date, due date and grace
//! The expected next date is the slot after the last booking's slot. The due
//! date is the expected date moved to Monday when it falls on a weekend (the
//! last day of the month for within-month series). The grace period is the
//! base grace for the cadence, or the 75th percentile of how late the last
//! six bookings were plus two days if that is more, capped at the tolerance.
//! Off-schedule bookings do not count towards it. Within-month series use the
//! base grace.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::Serialize;

use crate::date::{Date, days_in_month};
use crate::model::{Direction, Transaction, TxKind};
use crate::normalize::{
    has_digit_token, normalize_iban, normalize_payee, payee_parts, purpose_shape, tokens_match,
};
use crate::period::named_period;

/// Fewest occupied slots that make a series.
pub const MIN_OCCURRENCES: usize = 3;

/// Most recent bookings searched for a schedule that changed.
const SUFFIX_MAX: usize = 36;

/// How often a series repeats.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Cadence {
    /// Every week.
    Weekly,
    /// Every month.
    Monthly,
    /// Every two months.
    BiMonthly,
    /// Every three months.
    Quarterly,
    /// Every six months.
    HalfYearly,
    /// Every year.
    Yearly,
}

impl Cadence {
    /// All cadences, shortest first.
    pub const ALL: [Cadence; 6] = [
        Cadence::Weekly,
        Cadence::Monthly,
        Cadence::BiMonthly,
        Cadence::Quarterly,
        Cadence::HalfYearly,
        Cadence::Yearly,
    ];

    /// Lowercase name, for example `half-yearly`.
    pub fn as_str(self) -> &'static str {
        match self {
            Cadence::Weekly => "weekly",
            Cadence::Monthly => "monthly",
            Cadence::BiMonthly => "bi-monthly",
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
            Cadence::BiMonthly => 61,
            Cadence::Quarterly => 91,
            Cadence::HalfYearly => 182,
            Cadence::Yearly => 365,
        }
    }

    fn months(self) -> Option<i64> {
        match self {
            Cadence::Weekly => None,
            Cadence::Monthly => Some(1),
            Cadence::BiMonthly => Some(2),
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
            Cadence::BiMonthly => 15,
            Cadence::Quarterly => 20,
            Cadence::HalfYearly => 25,
            Cadence::Yearly => 30,
        }
    }

    fn max_median_deviation(self) -> i64 {
        match self {
            Cadence::Weekly => 1,
            Cadence::Monthly => 4,
            Cadence::BiMonthly => 5,
            Cadence::Quarterly => 7,
            Cadence::HalfYearly => 9,
            Cadence::Yearly => 10,
        }
    }

    /// Days after the due date before a booking counts as missing, at least.
    pub fn base_grace_days(self) -> i64 {
        match self {
            Cadence::Weekly => 3,
            Cadence::Monthly => 7,
            Cadence::BiMonthly => 8,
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
    /// Slot is the calendar month, whatever the day.
    within_month: bool,
}

impl Schedule {
    /// Expected date of slot `k`.
    pub(crate) fn slot_date(&self, k: i64) -> Date {
        match self.cadence.months() {
            None => Date::from_epoch_days(k * 7 + self.phase),
            Some(p) => Date::from_month_index(k * p + self.phase, self.day),
        }
    }

    /// Date after which slot `k` counts as late (before grace).
    pub(crate) fn due_date(&self, k: i64) -> Date {
        if self.within_month {
            Date::from_month_index(k, 31)
        } else {
            self.slot_date(k).next_business_day()
        }
    }

    /// The slot whose interval holds `d`, for month-based day schedules:
    /// slot `k` covers the months from its own up to the next slot's.
    fn interval_slot(&self, d: Date) -> Option<i64> {
        if self.within_month {
            return None;
        }
        let p = self.cadence.months()?;
        Some((d.month_index() - self.phase).div_euclid(p))
    }

    /// Day of month, or weekday (0 = Monday) for weekly schedules.
    fn day_label(&self) -> u8 {
        match self.cadence.months() {
            None => Date::from_epoch_days(self.phase).weekday(),
            Some(_) => self.day,
        }
    }

    /// Nearest slot to `d` and the deviation in days (positive means late).
    /// On a tie the earlier slot wins, reading the booking as late.
    fn nearest(&self, d: Date) -> (i64, i64) {
        if self.within_month {
            let k = d.month_index();
            return (k, d.days_since(self.slot_date(k)));
        }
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
                    within_month: false,
                })
                .collect(),
            Some(p) => (0..p)
                .flat_map(|phase| {
                    (1..=31u8).map(move |day| Schedule {
                        cadence,
                        phase,
                        day,
                        within_month: false,
                    })
                })
                .collect(),
        }
    }
}

/// Day numbers of a set of booking dates and of the first day of every
/// month a schedule can put a slot in, so that scoring a schedule needs no
/// calendar arithmetic. Gives the same deviations as [`Schedule::nearest`].
struct DayTable {
    /// Per date: days since the epoch and month index.
    days: Vec<(i64, i64)>,
    /// Month index of the first entry of `months`.
    first_month: i64,
    /// Per month from `first_month`: epoch day of the 1st and month length.
    months: Vec<(i64, i64)>,
}

/// Months a slot can lie before or after the month of a booking: a slot of a
/// period of `p` months is at most `2p - 1` months before and `p` after.
const TABLE_MARGIN: i64 = 24;

impl DayTable {
    fn new(dates: &[Date]) -> DayTable {
        let days: Vec<(i64, i64)> = dates
            .iter()
            .map(|d| (d.epoch_days(), d.month_index()))
            .collect();
        let lo = days.iter().map(|d| d.1).min().unwrap_or(0) - TABLE_MARGIN;
        let hi = days.iter().map(|d| d.1).max().unwrap_or(0) + TABLE_MARGIN;
        let months = (lo..=hi)
            .map(|m| {
                let first = Date::from_month_index(m, 1);
                let len = i64::from(days_in_month(first.year(), first.month()));
                (first.epoch_days(), len)
            })
            .collect();
        DayTable {
            days,
            first_month: lo,
            months,
        }
    }

    /// Epoch day of the slot in month `m` on day `day` (clamped to the month).
    fn month_day(&self, m: i64, day: u8) -> i64 {
        let cached = usize::try_from(m - self.first_month)
            .ok()
            .and_then(|i| self.months.get(i));
        match cached {
            Some((first, len)) => first + i64::from(day).clamp(1, (*len).max(1)) - 1,
            None => Date::from_month_index(m, day).epoch_days(),
        }
    }

    /// Epoch day of slot `k` of `s`, as [`Schedule::slot_date`].
    fn slot_day(&self, s: &Schedule, k: i64) -> i64 {
        match s.cadence.months() {
            None => k * 7 + s.phase,
            Some(p) => self.month_day(k * p + s.phase, s.day),
        }
    }

    /// Deviation of a booking from its nearest slot, as [`Schedule::nearest`].
    fn deviation(&self, s: &Schedule, epoch: i64, month: i64) -> i64 {
        if s.within_month {
            return epoch - self.slot_day(s, month);
        }
        let base = match s.cadence.months() {
            None => (epoch - s.phase).div_euclid(7),
            Some(p) => (month - s.phase).div_euclid(p),
        };
        let mut best = i64::MAX;
        for k in [base - 1, base, base + 1] {
            let dev = epoch - self.slot_day(s, k);
            if dev.abs() < best.abs() {
                best = dev;
            }
        }
        best
    }

    /// `(cost, inliers)` of `s`, as `Fit::with` computes them; `None` as
    /// soon as the cost passes `bound`.
    fn score(&self, s: &Schedule, bound: Option<i64>) -> Option<(i64, usize)> {
        let tol = if s.within_month {
            i64::MAX - 1
        } else {
            s.cadence.tolerance_days()
        };
        let mut cost = 0i64;
        let mut inliers = 0usize;
        for (epoch, month) in &self.days {
            let dev = self.deviation(s, *epoch, *month).abs();
            cost += dev.min(tol + 1);
            if dev <= tol {
                inliers += 1;
            }
            if bound.is_some_and(|b| cost > b) {
                return None;
            }
        }
        Some((cost, inliers))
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
    /// Kept as the reference definition: [`Fit::pick`] ranks schedules with
    /// [`DayTable::score`], which a test holds to this value.
    #[cfg_attr(not(test), allow(dead_code))]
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

impl FitStats {
    /// Empty slots plus slots with more than one booking.
    fn flaws(&self) -> usize {
        self.span - self.occupied + self.dup_slots
    }
}

impl Fit {
    fn with(dates: &[Date], schedule: Schedule) -> Fit {
        let tol = if schedule.within_month {
            i64::MAX - 1
        } else {
            schedule.cadence.tolerance_days()
        };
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

    /// The schedule with the lowest cost (more inliers on a tie, the first
    /// one on a full tie), as a fit. Schedules are scored on precomputed day
    /// numbers and a schedule stops being scored once its cost passes the
    /// best so far; only the winner is built as a [`Fit`]. The result is the
    /// one `Fit::with` per schedule would give.
    fn pick(dates: &[Date], schedules: impl Iterator<Item = Schedule>) -> Option<Fit> {
        let table = DayTable::new(dates);
        let mut best: Option<(Schedule, i64, usize)> = None;
        for schedule in schedules {
            let Some((cost, inliers)) = table.score(&schedule, best.map(|b| b.1)) else {
                continue;
            };
            let better = match best {
                None => true,
                Some((_, c, i)) => cost < c || (cost == c && inliers > i),
            };
            if better {
                best = Some((schedule, cost, inliers));
            }
        }
        best.map(|(schedule, _, _)| Fit::with(dates, schedule))
    }

    fn best(dates: &[Date], cadence: Cadence) -> Option<Fit> {
        Fit::pick(dates, Schedule::candidates(cadence).into_iter())
    }

    fn best_within_month(dates: &[Date]) -> Option<Fit> {
        Fit::pick(
            dates,
            (1..=31u8).map(|day| Schedule {
                cadence: Cadence::Monthly,
                phase: 0,
                day,
                within_month: true,
            }),
        )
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
    accepted_with(fit, MIN_OCCURRENCES)
}

fn accepted_with(fit: &Fit, min_occupied: usize) -> bool {
    let s = fit.stats();
    if fit.schedule.within_month {
        return s.occupied >= min_occupied && s.dup_slots == 0 && s.occupied * 4 >= s.span * 3;
    }
    let outliers = s.n - fit.inliers;
    let cadence = fit.schedule.cadence;
    s.occupied >= min_occupied
        && outliers * 100 <= s.n * 15
        && s.occupied * 4 >= s.span * 3
        && s.dup_slots * 4 <= s.occupied
        && s.median_dev <= cadence.max_median_deviation()
}

/// The best accepted fit over all cadences, then the within-month schedule
/// when it has fewer flaws than a monthly one.
fn choose(dates: &[Date]) -> Option<Fit> {
    choose_with(dates, choose_regular(dates))
}

/// [`choose`] given the result of [`choose_regular`] for the same dates.
fn choose_with(dates: &[Date], regular: Option<(Fit, FitStats)>) -> Option<Fit> {
    let mut best = regular;
    if let Some(w) = Fit::best_within_month(dates).filter(accepted) {
        let ws = w.stats();
        let take = match &best {
            None => true,
            Some((b, bs)) => b.schedule.cadence == Cadence::Monthly && bs.flaws() > ws.flaws(),
        };
        if take {
            best = Some((w, ws));
        }
    }
    best.map(|(f, _)| f)
}

/// The best accepted fit over the day-based cadences.
fn choose_regular(dates: &[Date]) -> Option<(Fit, FitStats)> {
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
    best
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
    /// amount, relative to `reference`: 0 for fixed series (amounts are
    /// exact), 30 percent for variable series.
    pub fn tolerance(self, reference: i64) -> i64 {
        match self {
            AmountKind::Fixed => 0,
            AmountKind::Variable => reference.saturating_abs().saturating_mul(3) / 10,
        }
    }

    /// True when `a` and `b` differ by more than the tolerance around `reference`.
    pub fn differs(self, a: i64, b: i64, reference: i64) -> bool {
        (a.saturating_abs() - b.saturating_abs()).saturating_abs() > self.tolerance(reference)
    }
}

/// Whether a series is something owed or a spending habit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SeriesClass {
    /// Debits, transfers, standing orders, or fixed card payments at a
    /// monthly or longer cadence. Produces findings.
    Obligation,
    /// Variable card spending or weekly card payments. Listed, never alerts.
    Habit,
}

impl SeriesClass {
    /// `obligation` or `habit`.
    pub fn as_str(self) -> &'static str {
        match self {
            SeriesClass::Obligation => "obligation",
            SeriesClass::Habit => "habit",
        }
    }
}

/// Who starts a payment, which decides how urgent a missing one is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Initiator {
    /// The account holder sends it: transfers, standing orders, cash.
    User,
    /// The payee collects it: direct debits and card payments.
    Creditor,
    /// Money coming in.
    Incoming,
    /// Debits whose bank label the profile does not map.
    Unknown,
}

impl Initiator {
    /// `user`, `creditor`, `incoming` or `unknown`.
    pub fn as_str(self) -> &'static str {
        match self {
            Initiator::User => "user",
            Initiator::Creditor => "creditor",
            Initiator::Incoming => "incoming",
            Initiator::Unknown => "unknown",
        }
    }
}

/// A move of the payment day.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ScheduleChange {
    /// Day of month (weekday 0 = Monday for weekly series) before the change.
    pub previous_day: u8,
    /// Day after the change.
    pub new_day: u8,
    /// First booking on the new day.
    pub since: Date,
    /// True when at least 3 bookings follow the new day; false for a
    /// candidate seen in one or two bookings.
    pub confirmed: bool,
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
    /// Outside the tolerance but inside the slot's interval: it pays the slot.
    pub off_schedule: bool,
    #[serde(skip)]
    pub(crate) slot: i64,
    /// The month its purpose names (a month index), for monthly series.
    #[serde(skip)]
    pub(crate) names: Option<i64>,
}

/// A detected recurring series.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Series {
    /// Stable id: counterparty key, direction, currency and, for split
    /// streams, the stream key. Importing older history does not change it.
    pub id: String,
    /// Counterparty name from the latest booking.
    pub counterparty: String,
    /// `iban:<IBAN>` or `payee:<payee identity>` (see the module docs).
    pub counterparty_key: String,
    /// Counterparty IBAN, when grouped by IBAN.
    pub iban: Option<String>,
    /// Debit or credit.
    pub direction: Direction,
    /// Currency of all bookings.
    pub currency: String,
    /// Obligation or habit.
    pub class: SeriesClass,
    /// Who starts the payments.
    pub initiator: Initiator,
    /// The most common booking kind.
    pub kind: TxKind,
    /// Detected cadence.
    pub cadence: Cadence,
    /// Day of month of the schedule, for month-based cadences.
    pub schedule_day: Option<u8>,
    /// Weekday of the schedule (0 = Monday), for weekly series.
    pub schedule_weekday: Option<u8>,
    /// Paid on varying days within each calendar month.
    pub within_month: bool,
    /// Typical amount in minor units, signed: negative for debits, positive
    /// for credits.
    pub typical_amount_minor: i64,
    /// Fixed or variable.
    pub amount_kind: AmountKind,
    /// First booking.
    pub first_date: Date,
    /// Latest booking.
    pub last_date: Date,
    /// Bookings in the series, extras included.
    pub count: usize,
    /// Next expected booking date, as the schedule has it.
    pub expected_next: Date,
    /// Next due date: the expected date moved off a weekend (the month's
    /// last day for within-month series). Grace counts from here.
    pub next_due: Date,
    /// Days of grace after a due date before it counts as missed.
    pub grace_days: i64,
    /// Stream key when the counterparty was split, for example `amount:-1230`.
    pub stream: Option<String>,
    /// Set when the payment day moved (or, unconfirmed, seems to have moved).
    pub schedule_change: Option<ScheduleChange>,
    /// The bookings, oldest first.
    pub occurrences: Vec<Occurrence>,
    #[serde(skip)]
    pub(crate) schedule: Schedule,
    /// Schedule for slots after the last booking, when an unconfirmed day
    /// change says the next payment comes on the new day.
    #[serde(skip)]
    pub(crate) next_schedule: Option<Schedule>,
}

impl Series {
    fn schedule_for(&self, k: i64) -> &Schedule {
        match &self.next_schedule {
            Some(next) if k > self.last_slot() => next,
            _ => &self.schedule,
        }
    }

    /// Expected date of slot `k` of this series.
    pub(crate) fn slot_date(&self, k: i64) -> Date {
        self.schedule_for(k).slot_date(k)
    }

    /// Due date of slot `k` of this series.
    pub(crate) fn due_date(&self, k: i64) -> Date {
        self.schedule_for(k).due_date(k)
    }

    /// The calendar month of slot `k`, `YYYY-MM`: the stable name of a slot
    /// of a within-month series.
    pub(crate) fn slot_month(&self, k: i64) -> String {
        let d = self.slot_date(k);
        format!("{:04}-{:02}", d.year(), d.month())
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

    /// True when `text` names this series' counterparty: a case-insensitive
    /// part of the name, the normalized name, or a part of the IBAN.
    pub fn matches_counterparty(&self, text: &str) -> bool {
        text_matches(
            text,
            &self.counterparty,
            &self.counterparty_key,
            self.iban.as_deref(),
        )
    }
}

fn text_matches(text: &str, name: &str, key: &str, iban: Option<&str>) -> bool {
    let lower = text.trim().to_lowercase();
    if lower.is_empty() {
        return false;
    }
    if has_digit_token(text) {
        // "Parkhaus 1" must not find "Parkhaus 2": match whole tokens.
        let in_key = key
            .strip_prefix("payee:")
            .is_some_and(|p| tokens_match(text, p));
        let in_iban = normalize_iban(text)
            .zip(iban)
            .is_some_and(|(q, i)| q.len() >= 4 && i.contains(&q));
        return tokens_match(text, name) || in_key || in_iban;
    }
    if name.to_lowercase().contains(&lower) {
        return true;
    }
    let norm = normalize_payee(text);
    if !norm.is_empty()
        && (normalize_payee(name).contains(&norm)
            || key
                .strip_prefix("payee:")
                .is_some_and(|p| p.contains(&norm)))
    {
        return true;
    }
    match (normalize_iban(text), iban) {
        (Some(q), Some(i)) => q.len() >= 4 && i.contains(&q),
        _ => false,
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

/// How well a series matches a document's amount and counterparty.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchQuality {
    /// Counterparty matches and the typical amount is exactly the amount.
    Exact,
    /// Counterparty matches and the typical or an earlier amount is within the tolerance.
    Close,
    /// Counterparty matches, amount does not.
    NameOnly,
    /// Amount within the tolerance, counterparty does not match.
    AmountOnly,
}

/// One candidate from [`Detection::match_series`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SeriesMatch {
    /// The series.
    pub series_id: String,
    /// Its counterparty name.
    pub counterparty: String,
    /// Match quality, best first when sorted.
    pub quality: MatchQuality,
    /// The series amount (typical or earlier primary) closest to the
    /// requested amount, signed.
    pub matched_amount_minor: i64,
    /// Absolute difference between that amount and the requested one.
    pub amount_difference_minor: i64,
}

/// Result of [`detect_series`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Detection {
    /// Asserted series.
    pub series: Vec<Series>,
    /// Two-booking candidates.
    pub candidates: Vec<Candidate>,
}

impl Detection {
    /// The series with this id.
    pub fn series_by_id(&self, id: &str) -> Option<&Series> {
        self.series.iter().find(|s| s.id == id)
    }

    /// Series whose counterparty matches `text` (name, normalized name or IBAN).
    pub fn series_for_counterparty(&self, text: &str) -> Vec<&Series> {
        self.series
            .iter()
            .filter(|s| s.matches_counterparty(text))
            .collect()
    }

    /// Series that could be the one a document describes: `amount_minor_abs`
    /// is the unsigned amount from the document, `name_or_iban` the
    /// counterparty (may be empty), `tolerance_minor` the allowed amount
    /// difference. Compared amounts are the typical amount and every earlier
    /// primary amount. Best matches first.
    pub fn match_series(
        &self,
        amount_minor_abs: i64,
        name_or_iban: &str,
        tolerance_minor: i64,
    ) -> Vec<SeriesMatch> {
        let want = amount_minor_abs.saturating_abs();
        let tol = tolerance_minor.saturating_abs();
        let mut out = Vec::new();
        for s in &self.series {
            let name = s.matches_counterparty(name_or_iban);
            let (matched, diff) = std::iter::once(s.typical_amount_minor)
                .chain(s.primaries().map(|o| o.amount_minor))
                .map(|a| (a, (a.saturating_abs() - want).saturating_abs()))
                .min_by_key(|(_, d)| *d)
                .unwrap_or((s.typical_amount_minor, i64::MAX));
            let typical_exact = s.typical_amount_minor.saturating_abs() == want;
            let quality = match (name, diff <= tol) {
                (true, _) if typical_exact => MatchQuality::Exact,
                (true, true) => MatchQuality::Close,
                (true, false) => MatchQuality::NameOnly,
                (false, true) => MatchQuality::AmountOnly,
                (false, false) => continue,
            };
            out.push(SeriesMatch {
                series_id: s.id.clone(),
                counterparty: s.counterparty.clone(),
                quality,
                matched_amount_minor: matched,
                amount_difference_minor: diff,
            });
        }
        out.sort_by(|a, b| {
            (a.quality, a.amount_difference_minor).cmp(&(b.quality, b.amount_difference_minor))
        });
        out
    }
}

/// Grouping key of a booking on its own, or `None` when it has neither IBAN
/// nor payee. Detection adds recurring digit tokens to payee keys, which
/// needs all bookings (see the module docs).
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

/// Counterparty key, direction and currency.
pub(crate) type GroupKey = (String, Direction, String);

/// Bookings per counterparty, oldest first.
pub(crate) type Groups<'a> = BTreeMap<GroupKey, Vec<&'a Transaction>>;

fn sort_members(members: &mut [&Transaction]) {
    members.sort_by(|a, b| (a.booking_date, &a.id).cmp(&(b.booking_date, &b.id)));
}

/// Payee identity per transaction id: the base name plus every digit token
/// that recurs in at least two bookings with the same base name.
fn payee_identities<'a>(txns: &[&'a Transaction]) -> HashMap<&'a str, String> {
    let parts: Vec<(&str, String, Vec<String>)> = txns
        .iter()
        .map(|t| {
            let (base, digits) = payee_parts(&t.payee);
            (t.id.as_str(), base, digits)
        })
        .collect();
    let mut counts: HashMap<(&str, &str), usize> = HashMap::new();
    for (_, base, digits) in &parts {
        let unique: HashSet<&String> = digits.iter().collect();
        for d in unique {
            *counts.entry((base.as_str(), d.as_str())).or_default() += 1;
        }
    }
    parts
        .iter()
        .map(|(id, base, digits)| {
            let mut name = base.clone();
            for d in digits {
                if counts
                    .get(&(base.as_str(), d.as_str()))
                    .copied()
                    .unwrap_or(0)
                    >= 2
                {
                    name.push(' ');
                    name.push_str(d);
                }
            }
            (*id, name)
        })
        .collect()
}

/// Most common value of `f` over a group; `None` on a tie.
fn most_common<'a>(
    members: &[&'a Transaction],
    f: impl Fn(&'a Transaction) -> &'a str,
) -> Option<&'a str> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for t in members {
        *counts.entry(f(t)).or_default() += 1;
    }
    let top = counts.values().copied().max()?;
    let mut best = counts.into_iter().filter(|(_, c)| *c == top);
    let first = best.next().map(|(v, _)| v);
    if best.next().is_some() { None } else { first }
}

/// Merge payee groups without IBAN into the IBAN group of the same payee
/// identity, when the combined bookings fit one schedule. Several fitting
/// IBAN groups are narrowed to those whose usual raw payee name equals the
/// payee group's; if still more than one (or none) remains, nothing merges.
fn merge_payee_groups(groups: &mut Groups<'_>, identity: &HashMap<&str, String>) {
    let ident =
        |t: &Transaction| -> String { identity.get(t.id.as_str()).cloned().unwrap_or_default() };
    let payee_keys: Vec<GroupKey> = groups
        .keys()
        .filter(|k| k.0.starts_with("payee:"))
        .cloned()
        .collect();
    for pk in payee_keys {
        let name = pk.0.trim_start_matches("payee:").to_string();
        let Some(extra) = groups.get(&pk).cloned() else {
            continue;
        };
        let raw = most_common(&extra, |t| t.payee.as_str());
        let mut fitting: Vec<(GroupKey, Vec<&Transaction>, bool)> = Vec::new();
        for (k, v) in groups.iter() {
            if !k.0.starts_with("iban:") || k.1 != pk.1 || k.2 != pk.2 {
                continue;
            }
            let idents: Vec<String> = v.iter().map(|t| ident(t)).collect();
            let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
            for i in &idents {
                *counts.entry(i.as_str()).or_default() += 1;
            }
            let top = counts.iter().max_by_key(|(_, c)| **c).map(|(i, _)| *i);
            if top != Some(name.as_str()) {
                continue;
            }
            let mut combined: Vec<&Transaction> = v.iter().chain(&extra).copied().collect();
            sort_members(&mut combined);
            if choose(&dates_of(&combined)).is_some() {
                let exact = raw.is_some() && most_common(v, |t| t.payee.as_str()) == raw;
                fitting.push((k.clone(), combined, exact));
            }
        }
        if fitting.len() > 1 {
            fitting.retain(|f| f.2);
        }
        if let [(ik, combined, _)] = fitting.as_slice() {
            groups.insert(ik.clone(), combined.clone());
            groups.remove(&pk);
        }
    }
}

/// Group bookings by counterparty: the IBAN when there is one, else the
/// payee identity; then merge payee groups into IBAN groups.
pub(crate) fn group_refs<'a>(txns: &[&'a Transaction]) -> Groups<'a> {
    let identity = payee_identities(txns);
    let mut groups: Groups<'a> = BTreeMap::new();
    for t in txns.iter().copied() {
        if t.amount_minor == 0 || !t.kind.is_series_kind() {
            continue;
        }
        let key = match &t.iban {
            Some(iban) if !iban.is_empty() => format!("iban:{iban}"),
            _ => match identity.get(t.id.as_str()) {
                Some(name) if !name.is_empty() => format!("payee:{name}"),
                _ => continue,
            },
        };
        groups
            .entry((key, t.direction(), t.currency.clone()))
            .or_default()
            .push(t);
    }
    for members in groups.values_mut() {
        sort_members(members);
    }
    merge_customer_numbers(&mut groups);
    merge_payee_groups(&mut groups, &identity);
    groups
}

/// A customer number printed on only some bookings: merge the payee group
/// of the bare name into the one group whose name is the bare name plus
/// digit tokens, when the two do not overlap in time and fit one schedule.
fn merge_customer_numbers(groups: &mut Groups<'_>) {
    let bare_keys: Vec<GroupKey> = groups
        .keys()
        .filter(|k| {
            k.0.strip_prefix("payee:")
                .is_some_and(|n| !n.chars().any(|c| c.is_ascii_digit()))
        })
        .cloned()
        .collect();
    for bk in bare_keys {
        let prefix = format!("{} ", bk.0);
        let numbered: Vec<GroupKey> = groups
            .keys()
            .filter(|k| {
                k.1 == bk.1
                    && k.2 == bk.2
                    && k.0.strip_prefix(&prefix).is_some_and(|rest| {
                        rest.split(' ')
                            .all(|tok| tok.chars().any(|c| c.is_ascii_digit()))
                    })
            })
            .cloned()
            .collect();
        let [nk] = numbered.as_slice() else {
            continue;
        };
        let (Some(bare), Some(num)) = (groups.get(&bk), groups.get(nk)) else {
            continue;
        };
        let span = |v: &[&Transaction]| {
            (
                v.first().map(|t| t.booking_date),
                v.last().map(|t| t.booking_date),
            )
        };
        let (bf, bl) = span(bare);
        let (nf, nl) = span(num);
        let apart = bl < nf || nl < bf;
        let mut combined: Vec<&Transaction> = bare.iter().chain(num).copied().collect();
        sort_members(&mut combined);
        if apart && choose(&dates_of(&combined)).is_some() {
            groups.insert(nk.clone(), combined);
            groups.remove(&bk);
        }
    }
}

/// The id of a whole counterparty group (a series id without stream).
pub(crate) fn group_id(key: &GroupKey) -> String {
    series_id(key, None)
}

pub(crate) fn detect_refs(txns: &[&Transaction]) -> Detection {
    detect_groups(&group_refs(txns))
}

pub(crate) fn detect_groups(groups: &Groups<'_>) -> Detection {
    let mut out = Detection::default();
    for (key, members) in groups {
        analyse_group(key, members, &mut out);
    }
    out.series.sort_by(|a, b| {
        (a.direction, a.counterparty.to_lowercase(), &a.id).cmp(&(
            b.direction,
            b.counterparty.to_lowercase(),
            &b.id,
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

fn is_card_like(t: &Transaction) -> bool {
    matches!(t.kind, TxKind::Card | TxKind::Cash)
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
    let dates = dates_of(members);
    if let Some(regular) = choose_regular(&dates) {
        if let Some(fit) = choose_with(&dates, Some(regular)) {
            out.series
                .push(build_series(key, members, &fit, None, None));
        }
        return;
    }

    // A recent run that fits a schedule comes before any split: older runs
    // are history and must not hide the current one. For card groups the
    // run's amounts must be fixed, so random shopping stays quiet.
    let card_like = members.iter().filter(|t| is_card_like(t)).count();
    let fixed_only = card_like * 2 > members.len();
    if let Some(series) = recent_run(key, members, fixed_only) {
        out.series.push(series);
        return;
    }

    // Split into distinct streams: purpose shape first, then exact amount.
    let before = out.series.len();
    let mut taken: HashSet<&str> = HashSet::new();
    let by_shape = partition(members, |t| {
        purpose_shape(t.purpose.as_deref().unwrap_or(""))
    });
    if by_shape.len() >= 2 {
        for (shape, part) in &by_shape {
            try_part(key, part, &format!("shape:{shape}"), false, &mut taken, out);
        }
    }
    let rest: Vec<&Transaction> = members
        .iter()
        .copied()
        .filter(|t| !taken.contains(t.id.as_str()))
        .collect();
    let by_amount = partition(&rest, |t| t.amount_minor);
    if by_amount.len() >= 2 {
        for (amount, part) in &by_amount {
            try_part(
                key,
                part,
                &format!("amount:{amount}"),
                true,
                &mut taken,
                out,
            );
        }
    }
    if out.series.len() > before {
        return;
    }

    // A payer who wanders within the month.
    if let Some(fit) = Fit::best_within_month(&dates).filter(accepted) {
        out.series
            .push(build_series(key, members, &fit, None, None));
    }
}

/// The current run of a group whose whole history fits no day-based
/// schedule, tried in this order:
/// 1. a regular core (the whole history, or a confirmed new payment day)
///    followed by zero, one or two bookings off the schedule that still pay
///    their slot;
/// 2. the longest recent suffix that fits on its own, unless the whole
///    history fits a within-month schedule (that one is used instead, after
///    the split).
///
/// With `fixed_only` (card groups) a run counts only when its amounts are
/// fixed.
///
/// Called only for a group whose whole history fits no day-based schedule,
/// so for the whole group the core can only be a suffix after a move of the
/// payment day, and that suffix search is done once for both uses.
fn recent_run(key: &GroupKey, members: &[&Transaction], fixed_only: bool) -> Option<Series> {
    let n = members.len();
    let mut whole_suffix: Option<Option<(usize, Fit)>> = None;
    for k in 0..MIN_OCCURRENCES {
        let Some(head) = members.get(..n - k).filter(|h| h.len() >= MIN_OCCURRENCES) else {
            break;
        };
        let core = if k == 0 {
            let suffix = recent_suffix(head, fixed_only);
            whole_suffix = Some(suffix.clone());
            suffix.and_then(|(start, fit)| suffix_core(head, start, fit))
        } else {
            core_fit(head, fixed_only)
        };
        let Some((start, fit, change)) = core else {
            continue;
        };
        let all = members.get(start..).unwrap_or_default();
        let fit_all = Fit::with(&dates_of(all), fit.schedule);
        let series = build_series(key, all, &fit_all, None, change);
        // Each trailing booking must pay its slot off the schedule; one that
        // fits the schedule would have to pass the whole-history fit.
        let tail_paid = members.get(n - k..).unwrap_or_default().iter().all(|t| {
            series
                .occurrences
                .iter()
                .any(|o| o.transaction_id == t.id && o.off_schedule)
        });
        if tail_paid {
            return Some(series);
        }
    }
    if Fit::best_within_month(&dates_of(members))
        .filter(accepted)
        .is_some()
    {
        return None;
    }
    let (start, fit) = match whole_suffix {
        Some(found) => found,
        None => recent_suffix(members, fixed_only),
    }?;
    let suffix = members.get(start..).unwrap_or_default();
    Some(build_series(key, suffix, &fit, None, None))
}

/// Whether the amounts of the bookings a fit assigns are fixed.
fn fixed_amounts(members: &[&Transaction], fit: &Fit) -> bool {
    let amounts: Vec<i64> = members
        .iter()
        .zip(&fit.assign)
        .filter(|(_, a)| a.is_some())
        .map(|(t, _)| t.amount_minor)
        .collect();
    classify(&amounts) == AmountKind::Fixed
}

/// The longest recent run of bookings that fits a day-based schedule on its
/// own, starting with a booking close to its expected date (and with fixed
/// amounts when `fixed_only`). Runs before it are not in the way: a shorter
/// suffix is tried when a longer one does not fit.
fn recent_suffix(members: &[&Transaction], fixed_only: bool) -> Option<(usize, Fit)> {
    let n = members.len();
    let lo = n.saturating_sub(SUFFIX_MAX).max(1);
    for start in lo..=n.saturating_sub(MIN_OCCURRENCES) {
        let suffix = members.get(start..).unwrap_or_default();
        if fixed_only && !fixed_possible(suffix) {
            continue;
        }
        let Some((fit, _)) = choose_regular(&dates_of(suffix)) else {
            continue;
        };
        let max_dev = fit.schedule.cadence.max_median_deviation();
        let close_start =
            matches!(fit.assign.first(), Some(Some((_, dev))) if dev.abs() <= max_dev);
        if close_start && (!fixed_only || fixed_amounts(suffix, &fit)) {
            return Some((start, fit));
        }
    }
    None
}

/// A regular schedule for the whole of `members`, or for a recent suffix
/// after a confirmed move of the payment day: `(start, fit, change)`.
fn core_fit(
    members: &[&Transaction],
    fixed_only: bool,
) -> Option<(usize, Fit, Option<ScheduleChange>)> {
    if (!fixed_only || fixed_possible(members))
        && let Some((fit, _)) = choose_regular(&dates_of(members))
        && (!fixed_only || fixed_amounts(members, &fit))
    {
        return Some((0, fit, None));
    }
    let (start, fit) = recent_suffix(members, fixed_only)?;
    suffix_core(members, start, fit)
}

/// The core made of the suffix of `members` from `start`, when it follows a
/// confirmed move of the payment day.
fn suffix_core(
    members: &[&Transaction],
    start: usize,
    fit: Fit,
) -> Option<(usize, Fit, Option<ScheduleChange>)> {
    let (prefix, suffix) = members.split_at_checked(start)?;
    let change = schedule_change(prefix, suffix, &fit)?;
    Some((start, fit, Some(change)))
}

/// Days between two days of month (or weekdays), the short way round.
fn day_distance(a: u8, b: u8, weekly: bool) -> i32 {
    let modulus = if weekly { 7 } else { 31 };
    let raw = (i32::from(a) - i32::from(b)).abs();
    raw.min(modulus - raw)
}

/// The move of the payment day, when the three bookings just before the
/// suffix were regular on their own (all within tolerance, small median
/// deviation) on a different day. A second move is found the same way as
/// the first.
fn schedule_change(
    prefix: &[&Transaction],
    suffix: &[&Transaction],
    fit: &Fit,
) -> Option<ScheduleChange> {
    let since = suffix.first()?.booking_date;
    let new_day = fit.schedule.day_label();
    let cadence = fit.schedule.cadence;
    let weekly = cadence == Cadence::Weekly;
    let run = prefix.get(prefix.len().checked_sub(MIN_OCCURRENCES)?..)?;
    let old =
        Fit::best(&dates_of(run), cadence).filter(|f| f.inliers == run.len() && accepted(f))?;
    let previous_day = old.schedule.day_label();
    let min_diff = if weekly { 1 } else { 4 };
    (day_distance(previous_day, new_day, weekly) >= min_diff).then_some(ScheduleChange {
        previous_day,
        new_day,
        since,
        confirmed: true,
    })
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

/// Fewest bookings of a stream found by splitting on the exact amount.
const MIN_AMOUNT_STREAM: usize = 4;

fn try_part<'a>(
    key: &GroupKey,
    part: &[&'a Transaction],
    stream: &str,
    by_amount: bool,
    taken: &mut HashSet<&'a str>,
    out: &mut Detection,
) {
    let min = if by_amount {
        MIN_AMOUNT_STREAM
    } else {
        MIN_OCCURRENCES
    };
    if part.len() < min {
        return;
    }
    let fit =
        choose(&dates_of(part)).filter(|f| !by_amount || f.schedule.cadence <= Cadence::Monthly);
    if let Some(fit) = fit {
        let series = build_series(key, part, &fit, Some(stream.to_string()), None);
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
    for cadence in Cadence::ALL.into_iter().skip(1) {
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

pub(crate) fn median(values: &mut [i64]) -> i64 {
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

/// Amount changes in a run of bookings. A return to the level of two
/// bookings back closes a one-off and is not counted as a second change.
fn amount_changes(amounts: &[i64]) -> usize {
    let same = |a: i64, b: i64| !AmountKind::Fixed.differs(a, b, b);
    (1..amounts.len())
        .filter(|&i| !same(amounts[i], amounts[i - 1]))
        .filter(|&i| !(i >= 2 && same(amounts[i], amounts[i - 2])))
        .count()
}

/// Changes [`classify`] still calls fixed for `len` amounts.
fn allowed_changes(len: usize) -> usize {
    (len.saturating_sub(1) / 4).max(1)
}

/// False when no accepted day-based fit of `members` can assign bookings
/// whose amounts [`classify`] calls fixed, so [`fixed_amounts`] would fail
/// for any fit [`choose_regular`] returns. An accepted fit leaves at most 15
/// percent of the bookings out, and leaving out one booking lowers
/// [`amount_changes`] by at most 3 (only the counts at its own position and
/// the two after it depend on it).
fn fixed_possible(members: &[&Transaction]) -> bool {
    let amounts: Vec<i64> = members.iter().map(|t| t.amount_minor).collect();
    let removable = amounts.len() * 15 / 100;
    amount_changes(&amounts) <= allowed_changes(amounts.len()) + 3 * removable
}

fn classify(amounts: &[i64]) -> AmountKind {
    let changes = amount_changes(amounts);
    let allowed = allowed_changes(amounts.len());
    if changes <= allowed {
        AmountKind::Fixed
    } else {
        AmountKind::Variable
    }
}

fn series_id(key: &GroupKey, stream: Option<&str>) -> String {
    let base = format!("{}/{}/{}", key.0, key.1.as_str(), key.2);
    match stream {
        Some(s) => format!("{base}/{s}"),
        None => base,
    }
}

/// The longest run of consecutive slots paid on the schedule whose median
/// deviation is within the cadence's limit.
fn regular_run(occurrences: &[Occurrence], cadence: Cadence) -> usize {
    let mut paid: Vec<(i64, i64)> = occurrences
        .iter()
        .filter(|o| o.primary && !o.off_schedule)
        .map(|o| (o.slot, o.deviation_days.abs()))
        .collect();
    paid.sort_unstable();
    let regular = |run: &[(i64, i64)]| {
        let mut devs: Vec<i64> = run.iter().map(|p| p.1).collect();
        median(&mut devs) <= cadence.max_median_deviation()
    };
    let mut best = 0;
    let mut start = 0;
    for i in 1..=paid.len() {
        let ends = paid.get(i).is_none_or(|p| p.0 != paid[i - 1].0 + 1);
        if ends {
            let run = &paid[start..i];
            if run.len() > best && regular(run) {
                best = run.len();
            }
            start = i;
        }
    }
    best
}

/// 75th percentile of lateness (deviation, negative counted as 0).
fn lateness_p75(devs: &[i64]) -> i64 {
    let mut late: Vec<i64> = devs.iter().map(|d| (*d).max(0)).collect();
    late.sort_unstable();
    if late.is_empty() {
        return 0;
    }
    let idx = (late.len() * 3).div_ceil(4).saturating_sub(1);
    late.get(idx).copied().unwrap_or(0)
}

fn build_series(
    key: &GroupKey,
    members: &[&Transaction],
    fit: &Fit,
    stream: Option<String>,
    schedule_change: Option<ScheduleChange>,
) -> Series {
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
    let names = |t: &Transaction| {
        let purpose = t.purpose.as_deref()?;
        (cadence == Cadence::Monthly)
            .then(|| named_period(purpose, t.booking_date))
            .flatten()
    };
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
    let mut occurrences: Vec<Occurrence> = inliers
        .iter()
        .zip(&primary)
        .map(|((t, k, dev), p)| Occurrence {
            transaction_id: t.id.clone(),
            date: t.booking_date,
            amount_minor: t.amount_minor,
            expected_date: schedule.slot_date(*k),
            deviation_days: *dev,
            primary: *p,
            off_schedule: false,
            slot: *k,
            names: names(t),
        })
        .collect();

    let prim: Vec<&Occurrence> = occurrences.iter().filter(|o| o.primary).collect();
    let prim_amounts: Vec<i64> = prim.iter().map(|o| o.amount_minor).collect();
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
    let base = cadence.base_grace_days();
    let grace_days = if schedule.within_month {
        base
    } else {
        let recent: Vec<i64> = prim[prim.len().saturating_sub(6)..]
            .iter()
            .map(|o| o.deviation_days)
            .collect();
        base.max(lateness_p75(&recent) + 2)
            .min(cadence.tolerance_days().max(base))
    };

    // Bookings outside the tolerance that still pay an empty slot: same
    // amount class, inside the slot's interval, not before the first slot.
    let regular_last = occurrences.iter().map(|o| o.slot).max().unwrap_or(0);
    let regular_first = occurrences.iter().map(|o| o.slot).min().unwrap_or(0);
    let mut occupied: HashSet<i64> = occurrences.iter().map(|o| o.slot).collect();
    for (t, a) in members.iter().zip(&fit.assign) {
        if a.is_some()
            || amount_kind.differs(t.amount_minor, typical_amount_minor, typical_amount_minor)
        {
            continue;
        }
        let Some(k) = schedule.interval_slot(t.booking_date) else {
            continue;
        };
        if k < regular_first || !occupied.insert(k) {
            continue;
        }
        occurrences.push(Occurrence {
            transaction_id: t.id.clone(),
            date: t.booking_date,
            amount_minor: t.amount_minor,
            expected_date: schedule.slot_date(k),
            deviation_days: t.booking_date.days_since(schedule.slot_date(k)),
            primary: true,
            off_schedule: true,
            slot: k,
            names: names(t),
        });
    }
    occurrences.sort_by_key(|o| (o.date, o.slot));

    // Paid off the schedule after the last regular slot: the payment day may
    // have moved. Until confirmed, the next slots follow the new day.
    let mut schedule_change = schedule_change;
    let mut next_schedule = None;
    if let Some(first_off) = occurrences
        .iter()
        .find(|o| o.off_schedule && o.slot > regular_last)
    {
        let new_day = first_off.date.day();
        schedule_change = Some(ScheduleChange {
            previous_day: schedule.day_label(),
            new_day,
            since: first_off.date,
            confirmed: false,
        });
        next_schedule = Some(Schedule {
            day: new_day,
            ..schedule
        });
    }

    let card_like = inliers.iter().filter(|(t, _, _)| is_card_like(t)).count();
    let mostly_card = card_like * 2 > inliers.len();
    let amount_stream = stream.as_deref().is_some_and(|s| s.starts_with("amount:"));
    let subscription = if amount_stream {
        cadence == Cadence::Monthly && regular_run(&occurrences, cadence) >= MIN_AMOUNT_STREAM
    } else {
        amount_kind == AmountKind::Fixed && cadence >= Cadence::Monthly
    };
    let class = if !mostly_card || subscription {
        SeriesClass::Obligation
    } else {
        SeriesClass::Habit
    };
    let count_kinds = |f: fn(TxKind) -> bool| inliers.iter().filter(|(t, _, _)| f(t.kind)).count();
    let user_kinds = count_kinds(|k| matches!(k, TxKind::Transfer | TxKind::StandingOrder));
    let creditor_kinds = count_kinds(|k| matches!(k, TxKind::DirectDebit | TxKind::Card));
    let initiator = match key.1 {
        Direction::Credit => Initiator::Incoming,
        Direction::Debit if user_kinds * 2 > inliers.len() => Initiator::User,
        Direction::Debit if creditor_kinds * 2 > inliers.len() => Initiator::Creditor,
        Direction::Debit => Initiator::Unknown,
    };
    let mut kind_counts: BTreeMap<TxKind, usize> = BTreeMap::new();
    for (t, _, _) in &inliers {
        *kind_counts.entry(t.kind).or_default() += 1;
    }
    let kind = kind_counts
        .into_iter()
        .max_by_key(|(_, c)| *c)
        .map_or(TxKind::Other, |(k, _)| k);

    let first_date = occurrences
        .first()
        .map_or(Date::from_epoch_days(0), |o| o.date);
    let last_date = occurrences
        .iter()
        .map(|o| o.date)
        .max()
        .unwrap_or(first_date);
    let last_slot = occurrences.iter().map(|o| o.slot).max().unwrap_or(0);
    let latest = members
        .iter()
        .rev()
        .find(|t| occurrences.iter().any(|o| o.transaction_id == t.id));
    let next = next_schedule.unwrap_or(schedule);
    let weekly = cadence == Cadence::Weekly;
    Series {
        id: series_id(key, stream.as_deref()),
        counterparty: latest.map(|t| t.payee.clone()).unwrap_or_default(),
        counterparty_key: key.0.clone(),
        iban: key.0.strip_prefix("iban:").map(str::to_string),
        direction: key.1,
        currency: key.2.clone(),
        class,
        initiator,
        kind,
        cadence,
        schedule_day: (!weekly).then_some(next.day_label()),
        schedule_weekday: weekly.then_some(next.day_label()),
        within_month: schedule.within_month,
        typical_amount_minor,
        amount_kind,
        first_date,
        last_date,
        count: occurrences.len(),
        expected_next: next.slot_date(last_slot + 1),
        next_due: next.due_date(last_slot + 1),
        grace_days,
        stream,
        schedule_change,
        occurrences,
        schedule,
        next_schedule,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{date, monthly, refs, series, tx, with_kind};

    const IBAN: &str = "DE00123400000000000001";

    #[test]
    fn fixed_possible_never_rules_out_a_fixed_subsequence() {
        // Every subsequence an accepted fit could keep (at most 15 percent
        // left out) is tried; whenever one classifies as fixed, the cheap
        // test must say possible.
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut ruled_out = 0;
        for round in 0..400 {
            let len = 3 + (round % 12);
            let levels = 1 + next() % 4;
            let amounts: Vec<i64> = (0..len)
                .map(|_| -100 * i64::try_from(1 + next() % levels).unwrap())
                .collect();
            let txns: Vec<Transaction> = amounts
                .iter()
                .map(|a| tx("2026-01-01", *a, "Shop", None, ""))
                .collect();
            let members: Vec<&Transaction> = txns.iter().collect();
            let removable = len * 15 / 100;
            let any_fixed = (0u32..1 << len).any(|mask| {
                let kept: Vec<i64> = (0..len)
                    .filter(|i| mask & (1 << i) != 0)
                    .map(|i| amounts[i])
                    .collect();
                len - kept.len() <= removable && classify(&kept) == AmountKind::Fixed
            });
            let possible = fixed_possible(&members);
            assert!(possible || !any_fixed, "{amounts:?}");
            if !possible {
                ruled_out += 1;
            }
        }
        assert!(ruled_out > 20, "the test should rule out some: {ruled_out}");
    }

    #[test]
    fn day_table_scores_like_fit_with() {
        // Month ends, leap days, weekends and a spread over years.
        let sets: Vec<Vec<Date>> = vec![
            Vec::new(),
            ["2024-01-31", "2024-02-29", "2024-03-31", "2024-04-30"]
                .iter()
                .map(|d| date(d))
                .collect(),
            (0..40)
                .map(|i| date("2023-11-03").add_days(i * 37 % 900))
                .collect(),
            (0..25)
                .map(|i| date("2025-01-06").add_days(i * 7 + i % 3))
                .collect(),
            ["2020-12-31", "2021-03-01", "2026-02-28", "2026-03-02"]
                .iter()
                .map(|d| date(d))
                .collect(),
        ];
        for dates in &sets {
            let table = DayTable::new(dates);
            let mut schedules: Vec<Schedule> = Cadence::ALL
                .into_iter()
                .flat_map(Schedule::candidates)
                .collect();
            schedules.extend((1..=31u8).map(|day| Schedule {
                cadence: Cadence::Monthly,
                phase: 0,
                day,
                within_month: true,
            }));
            for s in schedules {
                let fit = Fit::with(dates, s);
                assert_eq!(
                    table.score(&s, None),
                    Some((fit.cost, fit.inliers)),
                    "{s:?} on {dates:?}"
                );
                // A bound below the cost stops the scoring.
                if fit.cost > 0 {
                    assert_eq!(table.score(&s, Some(fit.cost - 1)), None);
                }
                assert!(table.score(&s, Some(fit.cost)).is_some());
            }
        }
    }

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
        assert_eq!(s.class, SeriesClass::Obligation);
        assert_eq!(s.typical_amount_minor, -4_990);
        assert_eq!(s.direction, Direction::Debit);
        assert_eq!(s.first_date, date("2025-10-01"));
        assert_eq!(s.schedule_day, Some(1));
        assert_eq!(s.schedule_weekday, None);
        assert!(!s.within_month);
        assert_eq!(s.expected_next, date("2026-12-01"));
        assert_eq!(s.next_due, date("2026-12-01"));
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
    fn due_date_rolls_off_the_weekend() {
        // Last booking in July 2026; 2026-08-01 is a Saturday.
        let dates = monthly(2025, 10, 1, 10);
        let s = only_series(&series(&refs(&dates), -4_990, "Fitness", IBAN));
        assert_eq!(s.expected_next, date("2026-08-01"));
        assert_eq!(s.next_due, date("2026-08-03"));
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
        assert!(!s.within_month);
        assert_eq!(s.count, 11);
        // Lateness of the last six: 0, 0, 2, 0, 7, 1; 75th percentile 2.
        assert_eq!(s.grace_days, Cadence::Monthly.base_grace_days());
    }

    #[test]
    fn grace_follows_the_75th_percentile_of_recent_lateness() {
        assert_eq!(lateness_p75(&[0, -1, 2, 0, 7, 1]), 2);
        assert_eq!(lateness_p75(&[9, 9, 9, 9, 0, 0]), 9);
        assert_eq!(lateness_p75(&[]), 0);
        // A payer who is regularly 8 days late gets 10 days of grace.
        let dates: Vec<String> = monthly(2025, 10, 1, 10)
            .iter()
            .map(|d| date(d).add_days(8).to_string())
            .collect();
        let s = only_series(&series(&refs(&dates), -50_000, "Spaet", IBAN));
        assert!(s.grace_days >= Cadence::Monthly.base_grace_days());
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
        assert_eq!(s.schedule_weekday, Some(4));
        assert_eq!(s.schedule_day, None);
    }

    #[test]
    fn bi_monthly_cadence() {
        let dates = [
            "2025-11-10",
            "2026-01-12",
            "2026-03-10",
            "2026-05-11",
            "2026-07-10",
        ];
        let s = only_series(&series(&dates, -4_200, "Wasserwerk", IBAN));
        assert_eq!(s.cadence, Cadence::BiMonthly);
        assert_eq!(s.expected_next, date("2026-09-10"));
        assert_eq!(Cadence::BiMonthly.as_str(), "bi-monthly");
        assert_eq!(serde_json::to_value(s.cadence).unwrap(), "bi-monthly");
        // A monthly series is not read as bi-monthly.
        let m = monthly(2026, 1, 10, 6);
        assert_eq!(
            only_series(&series(&refs(&m), -4_200, "M", IBAN)).cadence,
            Cadence::Monthly
        );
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
    fn weekly_card_shopping_is_a_habit() {
        let dates: Vec<String> = (0..10)
            .map(|i| date("2026-01-03").add_days(7 * i).to_string())
            .collect();
        let txns: Vec<Transaction> = dates
            .iter()
            .enumerate()
            .map(|(i, d)| tx(d, -4_000 - 517 * i as i64, "Beispielmarkt", None, ""))
            .collect();
        let s = only_series(&txns);
        assert_eq!(s.class, SeriesClass::Habit);
        // A fixed monthly card subscription is an obligation.
        let m = monthly(2026, 1, 9, 6);
        let card: Vec<Transaction> = m
            .iter()
            .map(|d| tx(d, -1_299, "Musikdienst", None, ""))
            .collect();
        let s = only_series(&card);
        assert_eq!(s.class, SeriesClass::Obligation);
        assert_eq!(SeriesClass::Habit.as_str(), "habit");
    }

    #[test]
    fn price_change_does_not_split_the_series() {
        let dates = monthly(2026, 4, 12, 6);
        let mut txns = series(&refs(&dates[..3]), -99, "Streamflix Digital Ltd", IBAN);
        txns.extend(series(
            &refs(&dates[3..]),
            -2_749,
            "Streamflix Digital Ltd",
            IBAN,
        ));
        let s = only_series(&txns);
        assert_eq!(s.count, 6);
        assert_eq!(s.amount_kind, AmountKind::Fixed);
        assert_eq!(s.typical_amount_minor, -2_749);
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
        let mut ids: Vec<&str> = d.series.iter().map(|s| s.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(
            ids,
            [
                format!("iban:{IBAN}/debit/EUR/amount:-1230"),
                format!("iban:{IBAN}/debit/EUR/amount:-4560"),
            ]
        );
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
        assert_eq!(s.stream.as_deref(), Some("shape:pb streamdienst abo"));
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
        assert_eq!(s.class, SeriesClass::Obligation);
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
    fn permanent_change_of_payment_day_keeps_the_series() {
        let mut dates = monthly(2026, 1, 1, 6);
        dates.extend(monthly(2026, 7, 15, 3));
        let s = only_series(&series(&refs(&dates), -115_000, "Vermietung", IBAN));
        assert_eq!(s.count, 3);
        assert_eq!(s.schedule_day, Some(15));
        assert_eq!(s.first_date, date("2026-07-15"));
        assert_eq!(s.expected_next, date("2026-10-15"));
        let change = s.schedule_change.as_ref().unwrap();
        assert_eq!(
            (change.previous_day, change.new_day, change.since),
            (1, 15, date("2026-07-15"))
        );
    }

    #[test]
    fn wandering_payer_is_paid_within_the_month() {
        let dates = [
            "2026-01-01",
            "2026-02-05",
            "2026-03-10",
            "2026-04-28",
            "2026-05-30",
            "2026-06-02",
            "2026-07-19",
            "2026-08-27",
            "2026-09-03",
        ];
        let s = only_series(&series(&dates, -20_000, "Sparplan", IBAN));
        assert!(s.within_month);
        assert_eq!(s.cadence, Cadence::Monthly);
        assert_eq!(s.count, 9);
        assert!(s.occurrences.iter().all(|o| o.primary));
        assert_eq!(s.last_slot() - s.first_slot() + 1, 9);
        assert_eq!(s.next_due, date("2026-10-31"));
        assert_eq!(s.grace_days, Cadence::Monthly.base_grace_days());
    }

    #[test]
    fn payee_without_iban_merges_into_its_iban_group() {
        let dates = monthly(2025, 10, 3, 10);
        let mut txns = series(&refs(&dates[..6]), -2_999, "Funknetz Beispiel GmbH", IBAN);
        // Later the bank stopped exporting the IBAN for this payee.
        for d in &dates[6..] {
            txns.push(tx(d, -2_999, "FUNKNETZ BEISPIEL GMBH", None, "Rechnung"));
        }
        let s = only_series(&txns);
        assert_eq!(s.count, 10);
        assert_eq!(s.counterparty_key, format!("iban:{IBAN}"));

        // A different payee without IBAN stays apart.
        let mut other = series(&refs(&dates), -2_999, "Funknetz Beispiel GmbH", IBAN);
        for d in monthly(2025, 10, 20, 10) {
            other.push(tx(&d, -1_000, "Andere Firma", None, ""));
        }
        assert_eq!(detect_series(&other).series.len(), 2);
    }

    #[test]
    fn recurring_digit_tokens_are_part_of_the_name() {
        let dates = monthly(2026, 1, 5, 6);
        let mut txns = Vec::new();
        for d in &dates {
            txns.push(tx(d, -999, "MERCHANT* KD 12345678", None, ""));
            txns.push(tx(d, -999, "MERCHANT* KD 87654321", None, ""));
            txns.push(tx(d, -5_000, "Parkhaus 1", None, ""));
            txns.push(tx(d, -5_000, "Parkhaus 2", None, ""));
        }
        // A reference that changes every month is not part of the name.
        for (i, d) in monthly(2026, 1, 20, 6).iter().enumerate() {
            txns.push(tx(
                d,
                -7_800,
                &format!("Stadtwerke Ref 10023{i}"),
                Some(IBAN),
                "",
            ));
            txns.push(tx(d, -1_200, &format!("Stadtwerke Ref 20023{i}"), None, ""));
        }
        let d = detect_series(&txns);
        let mut keys: Vec<&str> = d
            .series
            .iter()
            .map(|s| s.counterparty_key.as_str())
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                format!("iban:{IBAN}"),
                "payee:merchant kd 12345678".to_string(),
                "payee:merchant kd 87654321".to_string(),
                "payee:parkhaus 1".to_string(),
                "payee:parkhaus 2".to_string(),
                "payee:stadtwerke ref".to_string(),
            ]
        );
        assert!(d.series.iter().all(|s| s.count == 6));
        // Searching by the name finds both customer accounts.
        assert_eq!(d.series_for_counterparty("MERCHANT* KD").len(), 2);
        assert_eq!(d.series_for_counterparty("parkhaus").len(), 2);
        let one = d.series_for_counterparty("Parkhaus 1");
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].counterparty, "Parkhaus 1");
    }

    #[test]
    fn customer_number_on_some_bookings_is_one_counterparty() {
        let dates = monthly(2026, 1, 8, 8);
        let mut txns: Vec<Transaction> = dates[..3]
            .iter()
            .map(|d| tx(d, -1_499, "Versand", None, ""))
            .collect();
        for d in &dates[3..] {
            txns.push(tx(d, -1_499, "Versand 4711", None, ""));
        }
        let s = only_series(&txns);
        assert_eq!(s.count, 8);
        assert_eq!(s.counterparty_key, "payee:versand 4711");
        // Overlapping in time: two different things, not merged.
        let mut both = txns.clone();
        for d in monthly(2026, 4, 22, 5) {
            both.push(tx(&d, -700, "Versand", None, ""));
        }
        let d = detect_series(&both);
        assert!(d.series.iter().all(|s| s.count < 13), "{:#?}", d.series);
        assert!(
            d.series
                .iter()
                .any(|s| s.counterparty_key == "payee:versand 4711")
        );
    }

    #[test]
    fn refunds_cash_and_returns_never_form_a_series() {
        let dates = monthly(2026, 1, 8, 6);
        for kind in [TxKind::Refund, TxKind::Cash, TxKind::ReturnedDebit] {
            let txns = with_kind(series(&refs(&dates), 2_000, "Beispielmarkt", IBAN), kind);
            assert!(detect_series(&txns).series.is_empty(), "{kind:?}");
        }
        // A refund does not join the card series it reverses.
        let mut card: Vec<Transaction> = dates
            .iter()
            .map(|d| tx(d, -999, "Musikdienst", None, ""))
            .collect();
        let mut refund = tx("2026-03-20", -999, "Musikdienst", None, "");
        refund.kind = TxKind::Refund;
        card.push(refund);
        assert_eq!(only_series(&card).count, 6);
    }

    #[test]
    fn look_alike_payees_merge_only_into_their_own_iban() {
        let a = "DE00100000000000000003";
        let b = "DE00100000000000000007";
        let dates = monthly(2026, 1, 1, 10);
        let mut txns = series(&refs(&dates[..6]), -50_000, "Wohnung 3", a);
        txns.extend(series(&refs(&dates[..6]), -50_000, "Wohnung 7", b));
        for d in &dates[6..] {
            txns.push(tx(d, -50_000, "Wohnung 3", None, "Miete"));
        }
        let d = detect_series(&txns);
        let wohnung3 = d
            .series
            .iter()
            .find(|s| s.iban.as_deref() == Some(a))
            .unwrap();
        assert_eq!(wohnung3.count, 10);
        let wohnung7 = d
            .series
            .iter()
            .find(|s| s.iban.as_deref() == Some(b))
            .unwrap();
        assert_eq!(wohnung7.count, 6);
        assert_eq!(d.series.len(), 2);
    }

    #[test]
    fn tied_merge_candidates_prefer_the_exact_name_or_stay_apart() {
        let a = "DE00100000000000000001";
        let b = "DE00100000000000000002";
        let dates = monthly(2026, 1, 1, 10);
        let build = |b_name: &str| {
            let mut txns = series(&refs(&dates[..6]), -50_000, "Wohnung", a);
            txns.extend(series(&refs(&dates[..6]), -50_000, b_name, b));
            for d in &dates[6..] {
                txns.push(tx(d, -50_000, "Wohnung", None, "Miete"));
            }
            detect_series(&txns)
        };
        // Same raw name at both IBANs: a tie, nothing merges.
        let tie = build("Wohnung");
        assert_eq!(tie.series.len(), 3);
        assert!(tie.series.iter().all(|s| s.count == 6 || s.count == 4));
        // Only one IBAN carries the exact raw name: that one wins.
        let exact = build("WOHNUNG");
        assert_eq!(exact.series.len(), 2);
        let merged = exact
            .series
            .iter()
            .find(|s| s.iban.as_deref() == Some(a))
            .unwrap();
        assert_eq!(merged.count, 10);
    }

    #[test]
    fn amount_streams_need_four_bookings_and_a_short_cadence() {
        // A dense merchant where 19.99 recurs three times half a year apart.
        let mut txns = Vec::new();
        for d in ["2025-01-10", "2025-07-10", "2026-01-12"] {
            txns.push(tx(d, -1_999, "Beispielmarkt", None, ""));
        }
        let mut day = date("2025-01-02");
        for i in 0..60 {
            txns.push(tx(
                &day.to_string(),
                -1_000 - 173 * i,
                "Beispielmarkt",
                None,
                "",
            ));
            day = day.add_days(3 + i % 5);
        }
        assert!(detect_series(&txns).series.is_empty());
        // Four monthly 9.99 card bookings with a skipped month inside the
        // noise form a stream, but without four consecutive slots it is a
        // habit.
        let mut gapped = txns.clone();
        for d in ["2025-03-14", "2025-04-14", "2025-06-16", "2025-07-14"] {
            gapped.push(tx(d, -999, "Beispielmarkt", None, ""));
        }
        let d = detect_series(&gapped);
        assert_eq!(d.series.len(), 1, "{:#?}", d.series);
        assert_eq!(d.series[0].stream.as_deref(), Some("amount:-999"));
        assert_eq!(d.series[0].class, SeriesClass::Habit);
        // Four consecutive months on a regular day: a subscription.
        for d in monthly(2025, 3, 14, 4) {
            txns.push(tx(&d, -999, "Beispielmarkt", None, ""));
        }
        let d = detect_series(&txns);
        assert_eq!(d.series.len(), 1, "{:#?}", d.series);
        assert_eq!(d.series[0].stream.as_deref(), Some("amount:-999"));
        assert_eq!(d.series[0].class, SeriesClass::Obligation);
    }

    #[test]
    fn regular_run_needs_consecutive_slots_on_a_regular_day() {
        let occ = |slot: i64, dev: i64| Occurrence {
            transaction_id: String::new(),
            date: date("2026-01-01"),
            amount_minor: -999,
            expected_date: date("2026-01-01"),
            deviation_days: dev,
            primary: true,
            off_schedule: false,
            slot,
            names: None,
        };
        let m = Cadence::Monthly;
        assert_eq!(regular_run(&[], m), 0);
        let gapped = [occ(1, 0), occ(2, 1), occ(4, 0), occ(5, 0), occ(6, 2)];
        assert_eq!(regular_run(&gapped, m), 3);
        let wobbly = [occ(1, 9), occ(2, -8), occ(3, 10), occ(4, 0)];
        assert_eq!(regular_run(&wobbly, m), 0);
        let mut off = [occ(1, 0), occ(2, 0), occ(3, 0), occ(4, 0)];
        off[2].off_schedule = true;
        assert_eq!(regular_run(&off, m), 2);
    }

    #[test]
    fn concurrent_card_subscriptions_at_one_payee_are_obligations() {
        let mut txns: Vec<Transaction> = monthly(2025, 12, 3, 12)
            .iter()
            .map(|d| tx(d, -299, "Streamwelt", None, ""))
            .collect();
        txns.extend(
            monthly(2026, 2, 19, 9)
                .iter()
                .map(|d| tx(d, -500, "Streamwelt", None, "")),
        );
        let d = detect_series(&txns);
        assert_eq!(d.series.len(), 2, "{:#?}", d.series);
        for s in &d.series {
            assert_eq!(s.class, SeriesClass::Obligation, "{s:#?}");
            assert!(
                s.stream
                    .as_deref()
                    .is_some_and(|x| x.starts_with("amount:"))
            );
        }
    }

    #[test]
    fn fixed_card_charge_amid_one_off_purchases_is_an_obligation() {
        let mut txns: Vec<Transaction> = monthly(2025, 11, 7, 13)
            .iter()
            .map(|d| tx(d, -4_833, "Marktplatz", None, ""))
            .collect();
        let mut day = date("2025-11-01");
        for i in 0..200 {
            txns.push(tx(&day.to_string(), -500 - 61 * i, "Marktplatz", None, ""));
            day = day.add_days(1 + i % 3);
        }
        let d = detect_series(&txns);
        assert_eq!(d.series.len(), 1, "{:#?}", d.series);
        let s = &d.series[0];
        assert_eq!(s.stream.as_deref(), Some("amount:-4833"));
        assert_eq!(s.class, SeriesClass::Obligation);
        assert_eq!(s.count, 13);
    }

    #[test]
    fn card_subscription_with_a_messy_past_keeps_its_current_run() {
        let all = crate::testutil::messy_card_subscription();
        let upto = |as_of: &str| -> Vec<Transaction> {
            all.iter()
                .filter(|t| t.booking_date <= date(as_of))
                .cloned()
                .collect()
        };
        for as_of in ["2026-10-20", "2026-11-12", "2026-12-04"] {
            let s = only_series(&upto(as_of));
            assert_eq!(s.first_date, date("2026-05-15"), "{as_of}");
            assert_eq!(s.cadence, Cadence::Monthly);
            assert_eq!(s.class, SeriesClass::Obligation);
            assert_eq!(s.initiator, Initiator::Creditor);
            assert_eq!(s.amount_kind, AmountKind::Fixed);
            assert_eq!(s.schedule_day, Some(14));
        }
        let s = only_series(&upto("2026-12-04"));
        assert_eq!(s.count, 7);
        assert_eq!(s.typical_amount_minor, -1_599);
        assert_eq!(s.expected_next, date("2026-12-14"));
        // The same history without the current run: nothing current fits.
        let old: Vec<Transaction> = upto("2026-03-31");
        assert!(detect_series(&old).series.is_empty());
    }

    #[test]
    fn off_schedule_booking_pays_its_slot() {
        let mut dates = monthly(2026, 1, 1, 6);
        dates.push("2026-07-15".into());
        let txns = with_kind(
            series(&refs(&dates), -115_000, "Vermietung", IBAN),
            TxKind::Transfer,
        );
        let s = only_series(&txns);
        assert_eq!(s.count, 7);
        assert_eq!(s.initiator, Initiator::User);
        let last = s.occurrences.last().unwrap();
        assert!(last.off_schedule && last.primary);
        assert_eq!(last.expected_date, date("2026-07-01"));
        assert_eq!(s.expected_next, date("2026-08-15"));
        assert_eq!(s.next_due, date("2026-08-17"));
        assert_eq!(s.schedule_day, Some(15));
        assert_eq!(
            s.schedule_change,
            Some(ScheduleChange {
                previous_day: 1,
                new_day: 15,
                since: date("2026-07-15"),
                confirmed: false,
            })
        );
        // A different amount on the 15th is not the rent.
        let mut other = series(&refs(&dates[..6]), -115_000, "Vermietung", IBAN);
        other.push(tx(
            "2026-07-15",
            -9_900,
            "Vermietung",
            Some(IBAN),
            "Nebenkosten",
        ));
        let s = only_series(&other);
        assert_eq!(s.count, 6);
        assert_eq!(s.schedule_change, None);
    }

    #[test]
    fn initiator_follows_the_booking_kind() {
        let dates = monthly(2026, 1, 5, 4);
        let debit = only_series(&series(&refs(&dates), -999, "Abo", IBAN));
        assert_eq!(debit.initiator, Initiator::Creditor);
        let card: Vec<Transaction> = dates.iter().map(|d| tx(d, -999, "Abo", None, "")).collect();
        assert_eq!(only_series(&card).initiator, Initiator::Creditor);
        let order = with_kind(
            series(&refs(&dates), -999, "Abo", IBAN),
            TxKind::StandingOrder,
        );
        assert_eq!(only_series(&order).initiator, Initiator::User);
        let income = series(&refs(&dates), 999, "Abo", IBAN);
        assert_eq!(only_series(&income).initiator, Initiator::Incoming);
        assert_eq!(Initiator::Creditor.as_str(), "creditor");
    }

    #[test]
    fn series_id_survives_older_history() {
        let dates = monthly(2025, 1, 5, 23);
        let all = series(&refs(&dates), -4_990, "Fitness", IBAN);
        let recent = only_series(&all[12..]);
        let full = only_series(&all);
        assert_eq!(recent.id, full.id);
        assert_eq!(full.id, format!("iban:{IBAN}/debit/EUR"));

        // Split streams keep their ids too.
        let mut two = series(&refs(&dates), -1_230, "Versicherung", IBAN);
        two.extend(series(&refs(&dates), -4_560, "Versicherung", IBAN));
        let mut ids_full: Vec<String> = detect_series(&two)
            .series
            .into_iter()
            .map(|s| s.id)
            .collect();
        let late: Vec<Transaction> = two
            .iter()
            .filter(|t| t.booking_date >= date("2026-01-01"))
            .cloned()
            .collect();
        let mut ids_late: Vec<String> = detect_series(&late)
            .series
            .into_iter()
            .map(|s| s.id)
            .collect();
        ids_full.sort();
        ids_late.sort();
        assert_eq!(ids_full, ids_late);
    }

    #[test]
    fn lookup_and_matching_api() {
        let leasing = "DE00333300000000000033";
        let mut txns = series(
            &refs(&monthly(2025, 10, 15, 8)),
            -63_510,
            "Beispiel Auto Leasing GmbH",
            leasing,
        );
        txns.extend(series(
            &refs(&monthly(2025, 10, 1, 8)),
            -4_990,
            "Beispiel Fitness GmbH",
            IBAN,
        ));
        let d = detect_series(&txns);
        let id = format!("iban:{leasing}/debit/EUR");
        assert_eq!(d.series_by_id(&id).unwrap().typical_amount_minor, -63_510);
        assert!(d.series_by_id("nope").is_none());
        assert_eq!(d.series_for_counterparty("auto leasing").len(), 1);
        assert_eq!(d.series_for_counterparty("DE00 3333 0000").len(), 1);
        assert_eq!(d.series_for_counterparty("beispiel").len(), 2);
        assert!(d.series_for_counterparty("").is_empty());

        // The lease application said 512.41; the bank books 512.40.
        let m = d.match_series(63_511, "Beispiel Auto Leasing", 5);
        assert_eq!(m[0].series_id, id);
        assert_eq!(m[0].quality, MatchQuality::Close);
        assert_eq!(m[0].amount_difference_minor, 1);
        assert_eq!(m[0].matched_amount_minor, -63_510);
        let exact = d.match_series(63_510, "DE00333300000000000033", 0);
        assert_eq!(exact[0].quality, MatchQuality::Exact);
        let by_amount = d.match_series(4_990, "", 0);
        assert_eq!(by_amount.len(), 1);
        assert_eq!(by_amount[0].quality, MatchQuality::AmountOnly);
        let by_name = d.match_series(1, "Fitness", 0);
        assert_eq!(by_name[0].quality, MatchQuality::NameOnly);
        assert!(d.match_series(1, "nobody", 0).is_empty());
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
            classify(&[-99, -99, -99, -2_749, -2_749]),
            AmountKind::Fixed
        );
        assert_eq!(classify(&[100, 120, 90, 130, 95]), AmountKind::Variable);
        // Fixed amounts are exact.
        assert!(AmountKind::Fixed.differs(-63_510, -63_511, -63_511));
        assert!(AmountKind::Fixed.differs(1_000, 1_001, 1_000));
        assert!(!AmountKind::Fixed.differs(-1_000, -1_000, -1_000));
        assert!(!AmountKind::Variable.differs(330_000, 300_000, 300_000));
        assert!(AmountKind::Variable.differs(150_000, 300_000, 300_000));
        assert_eq!(AmountKind::Fixed.tolerance(5_000), 0);
        assert_eq!(AmountKind::Variable.tolerance(-1_000), 300);
        assert_eq!(AmountKind::Fixed.as_str(), "fixed");
        assert_eq!(Cadence::HalfYearly.as_str(), "half-yearly");
        assert_eq!(Cadence::Yearly.nominal_days(), 365);
    }
}
