//! Findings: what a person should act on or confirm about recurring money.
//!
//! Findings are computed as of a date the caller passes; the library never
//! reads the clock. Only bookings on or before that date are considered, so
//! running the same data "as of" an earlier date reproduces what the tool
//! would have said then.
//!
//! Only `obligation` series produce findings; habits (variable card
//! spending) never do. A missed obligation never gets quieter while it is
//! recent. Findings past their reporting window are still returned, marked
//! `historic`; the default output leaves them out.
//!
//! | Kind | When | Severity | Historic after |
//! |---|---|---|---|
//! | `missing_payment` | The next due date (expected date moved off a weekend; month end for within-month series) plus grace has passed with no booking, and the one after has not | alert | never (becomes a gap once paid again) |
//! | `stopped_series` | Two or more due dates plus grace have passed. Says how many payments are outstanding and their total | alert while the last booking is within 3 intervals, then warning | 120 days after the last paid expected date |
//! | `missing_payment` (gap) | A slot between the first and the latest booking is empty | warning, or info when a later slot holds a catch-up double booking | 60 days after payments resumed |
//! | `duplicate_payment` | A slot holds two or more bookings with equal amounts (within 30 percent for variable series) | warning, or info when an earlier slot is empty (a catch-up) | 120 days after the later booking |
//! | `amount_change` | A booking differs from the typical amount before it (fixed: any difference; variable: more than 30 percent). Reported once per change; a one-off that the next booking reverses is reported with that note | warning for a higher debit or a lower credit, else info; always info below 2.00 | 90 days after the booking |
//! | `schedule_changed` | The payment day moved for good | info | 90 days after the first booking on the new day |
//! | `new_series` | The series' first booking is less than 120 days old (not after a schedule change) | info | not reported after |
//!
//! The typical amount before booking `i` is, for fixed series, the most
//! common of the up to six primary bookings before it (at least one); for
//! variable series, their median (at least three).
//!
//! Nothing older than the history window (365 days) is returned at all.
//!
//! Every finding has a stable id: the first 16 hex digits of a SHA-256 over
//! the series id, the kind and an anchor (the expected date for missing
//! payments and gaps, the first missed date for stopped series, the booking
//! date for amount changes, the first booking on the new day for schedule
//! changes, the first booking for new series, the expected date of the slot
//! for duplicates). A missing payment and the gap it later becomes share an
//! id, so an acknowledgement carries over.

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::amount::format_minor;
use crate::date::Date;
use crate::model::{Direction, Transaction};
use crate::recurring::{
    AmountKind, Cadence, Occurrence, Series, SeriesClass, detect_refs, median, mode_latest,
};

/// Windows and thresholds for findings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FindingsConfig {
    /// Nothing older than this is returned.
    pub history_days: i64,
    /// A series whose first booking is this recent is new.
    pub new_series_days: i64,
    /// Amount and schedule changes stay current this long.
    pub change_days: i64,
    /// A gap stays current this long after payments resumed.
    pub gap_current_days: i64,
    /// A duplicate stays current this long after the later booking.
    pub duplicate_current_days: i64,
    /// A stopped series stays current this long after its last paid expected date.
    pub stopped_current_days: i64,
    /// A stopped series keeps alert severity while its last booking is within
    /// this many intervals.
    pub stopped_alert_intervals: i64,
    /// Amount changes below this absolute difference (minor units) are info.
    pub material_minor: i64,
}

impl Default for FindingsConfig {
    fn default() -> Self {
        FindingsConfig {
            history_days: 365,
            new_series_days: 120,
            change_days: 90,
            gap_current_days: 60,
            duplicate_current_days: 120,
            stopped_current_days: 120,
            stopped_alert_intervals: 3,
            material_minor: 200,
        }
    }
}

/// What a finding is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    /// An expected booking did not happen.
    MissingPayment,
    /// A series ended or has several payments outstanding.
    StoppedSeries,
    /// The amount of a series changed.
    AmountChange,
    /// The payment day moved.
    ScheduleChanged,
    /// A series started recently.
    NewSeries,
    /// Two bookings of one series inside one interval.
    DuplicatePayment,
}

impl FindingKind {
    /// snake_case name.
    pub fn as_str(self) -> &'static str {
        match self {
            FindingKind::MissingPayment => "missing_payment",
            FindingKind::StoppedSeries => "stopped_series",
            FindingKind::AmountChange => "amount_change",
            FindingKind::ScheduleChanged => "schedule_changed",
            FindingKind::NewSeries => "new_series",
            FindingKind::DuplicatePayment => "duplicate_payment",
        }
    }
}

/// How urgent a finding is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Worth knowing.
    Info,
    /// Worth checking.
    Warning,
    /// Act now.
    Alert,
}

impl Severity {
    /// snake_case name.
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Info => "info",
            Severity::Warning => "warning",
            Severity::Alert => "alert",
        }
    }

    /// Inverse of [`Severity::as_str`].
    pub fn parse(s: &str) -> Option<Severity> {
        match s {
            "info" => Some(Severity::Info),
            "warning" => Some(Severity::Warning),
            "alert" => Some(Severity::Alert),
            _ => None,
        }
    }
}

/// A person's acknowledgement of a finding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Acknowledgement {
    /// The finding's id.
    pub finding_id: String,
    /// Optional note.
    pub note: Option<String>,
    /// When, as given by the caller.
    pub acknowledged_at: String,
}

/// One finding about one series.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    /// Stable id (16 hex digits).
    pub id: String,
    /// What kind of finding.
    pub kind: FindingKind,
    /// How urgent.
    pub severity: Severity,
    /// Past its reporting window; left out of the default output.
    pub historic: bool,
    /// Set when the person acknowledged it.
    pub acknowledged: Option<Acknowledgement>,
    /// The series it is about.
    pub series_id: String,
    /// Counterparty name.
    pub counterparty: String,
    /// Debit or credit.
    pub direction: Direction,
    /// Cadence of the series.
    pub cadence: Cadence,
    /// Currency of the amounts.
    pub currency: String,
    /// Booking dates involved.
    pub dates: Vec<Date>,
    /// Signed amounts involved, in minor units.
    pub amounts_minor: Vec<i64>,
    /// The expected date, for missing payments, gaps, stopped series and duplicates.
    pub expected_date: Option<Date>,
    /// Payments outstanding, for missing payments and stopped series.
    pub outstanding_count: Option<usize>,
    /// Their signed total in minor units.
    pub outstanding_total_minor: Option<i64>,
    /// Previous amount, for amount changes.
    pub old_amount_minor: Option<i64>,
    /// New amount, for amount changes.
    pub new_amount_minor: Option<i64>,
    /// For a one-off amount change: the next booking was back at the old amount.
    pub returned_to_usual: Option<bool>,
    /// Previous payment day, for schedule changes.
    pub old_day: Option<u8>,
    /// New payment day, for schedule changes.
    pub new_day: Option<u8>,
    /// One line in plain English.
    pub message: String,
}

impl Finding {
    /// True when the default output shows it: current and not acknowledged.
    pub fn is_default_visible(&self) -> bool {
        !self.historic && self.acknowledged.is_none()
    }
}

/// The stable id of a finding: 16 hex digits of SHA-256 over series id,
/// kind and anchor.
pub fn finding_id(series_id: &str, kind: FindingKind, anchor: &str) -> String {
    let digest = Sha256::digest(format!("v1|{series_id}|{}|{anchor}", kind.as_str()).as_bytes());
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// Detect series in the bookings up to `as_of` and report findings: current
/// ones first, most severe first. Historic findings are included and marked.
pub fn findings(txns: &[Transaction], as_of: Date, cfg: &FindingsConfig) -> Vec<Finding> {
    let upto: Vec<&Transaction> = txns.iter().filter(|t| t.booking_date <= as_of).collect();
    let detection = detect_refs(&upto);
    let mut out: Vec<Finding> = detection
        .series
        .iter()
        .flat_map(|s| series_findings(s, as_of, cfg))
        .collect();
    out.sort_by(|a, b| {
        a.historic
            .cmp(&b.historic)
            .then_with(|| b.severity.cmp(&a.severity))
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| b.dates.last().cmp(&a.dates.last()))
            .then_with(|| a.counterparty.cmp(&b.counterparty))
    });
    out
}

/// Mark findings the person acknowledged.
pub fn apply_acknowledgements(findings: &mut [Finding], acks: &[Acknowledgement]) {
    for f in findings.iter_mut() {
        f.acknowledged = acks.iter().find(|a| a.finding_id == f.id).cloned();
    }
}

fn money(minor: i64, currency: &str) -> String {
    format!("{} {currency}", format_minor(minor.saturating_abs(), 2))
}

fn noun(s: &Series) -> &'static str {
    match s.direction {
        Direction::Debit => "payment",
        Direction::Credit => "incoming payment",
    }
}

fn what(s: &Series) -> String {
    format!("{} {}", s.cadence.as_str(), noun(s))
}

fn weekday_name(d: u8) -> &'static str {
    match d {
        0 => "Monday",
        1 => "Tuesday",
        2 => "Wednesday",
        3 => "Thursday",
        4 => "Friday",
        5 => "Saturday",
        _ => "Sunday",
    }
}

struct Draft<'a> {
    s: &'a Series,
    kind: FindingKind,
    anchor: String,
    severity: Severity,
    historic: bool,
    message: String,
}

impl Draft<'_> {
    fn finish(self) -> Finding {
        let s = self.s;
        Finding {
            id: finding_id(&s.id, self.kind, &self.anchor),
            kind: self.kind,
            severity: self.severity,
            historic: self.historic,
            acknowledged: None,
            series_id: s.id.clone(),
            counterparty: s.counterparty.clone(),
            direction: s.direction,
            cadence: s.cadence,
            currency: s.currency.clone(),
            dates: Vec::new(),
            amounts_minor: Vec::new(),
            expected_date: None,
            outstanding_count: None,
            outstanding_total_minor: None,
            old_amount_minor: None,
            new_amount_minor: None,
            returned_to_usual: None,
            old_day: None,
            new_day: None,
            message: self.message,
        }
    }
}

/// Findings for one series, given that it was detected from bookings up to
/// `as_of`. Habits produce none.
pub fn series_findings(s: &Series, as_of: Date, cfg: &FindingsConfig) -> Vec<Finding> {
    if s.class == SeriesClass::Habit {
        return Vec::new();
    }
    let mut out = Vec::new();
    let history_start = as_of.add_days(-cfg.history_days);
    missing_and_stopped(s, as_of, cfg, history_start, &mut out);
    gaps(s, as_of, cfg, history_start, &mut out);
    duplicates(s, as_of, cfg, history_start, &mut out);
    amount_changes(s, as_of, cfg, history_start, &mut out);

    if let Some(c) = &s.schedule_change
        && c.since >= history_start
    {
        let (old, new) = if s.cadence == Cadence::Weekly {
            (
                weekday_name(c.previous_day).to_string(),
                weekday_name(c.new_day).to_string(),
            )
        } else {
            (
                format!("day {}", c.previous_day),
                format!("day {}", c.new_day),
            )
        };
        let mut f = Draft {
            s,
            kind: FindingKind::ScheduleChanged,
            anchor: c.since.to_string(),
            severity: Severity::Info,
            historic: c.since < as_of.add_days(-cfg.change_days),
            message: format!(
                "{}: the {} moved from {old} to {new} since {}.",
                s.counterparty,
                what(s),
                c.since
            ),
        }
        .finish();
        f.dates = vec![c.since];
        f.old_day = Some(c.previous_day);
        f.new_day = Some(c.new_day);
        out.push(f);
    }

    if s.schedule_change.is_none() && s.first_date >= as_of.add_days(-cfg.new_series_days) {
        let mut f = Draft {
            s,
            kind: FindingKind::NewSeries,
            anchor: s.first_date.to_string(),
            severity: Severity::Info,
            historic: false,
            message: format!(
                "{}: new {} of {} since {}, {} bookings so far.",
                s.counterparty,
                what(s),
                money(s.typical_amount_minor, &s.currency),
                s.first_date,
                s.count
            ),
        }
        .finish();
        f.dates = vec![s.first_date];
        f.amounts_minor = vec![s.typical_amount_minor];
        out.push(f);
    }
    out
}

fn in_slot(s: &Series, k: i64) -> Vec<&Occurrence> {
    s.occurrences.iter().filter(|o| o.slot == k).collect()
}

fn has_double(s: &Series, k: i64) -> bool {
    let occ = in_slot(s, k);
    let Some(p) = occ.iter().find(|o| o.primary) else {
        return false;
    };
    occ.iter().any(|o| {
        !o.primary
            && !s
                .amount_kind
                .differs(o.amount_minor, p.amount_minor, p.amount_minor)
    })
}

fn missing_and_stopped(
    s: &Series,
    as_of: Date,
    cfg: &FindingsConfig,
    history_start: Date,
    out: &mut Vec<Finding>,
) {
    let last_slot = s.last_slot();
    let mut missed: Vec<Date> = Vec::new();
    let mut k = last_slot + 1;
    while missed.len() < 1000 && s.due_date(k).add_days(s.grace_days) < as_of {
        missed.push(s.slot_date(k));
        k += 1;
    }
    let Some(first) = missed.first().copied() else {
        return;
    };
    let n = missed.len();
    let total = s
        .typical_amount_minor
        .saturating_mul(i64::try_from(n).unwrap_or(i64::MAX));
    let recent =
        as_of.days_since(s.last_date) <= cfg.stopped_alert_intervals * s.cadence.nominal_days();
    let mut f = if n == 1 {
        Draft {
            s,
            kind: FindingKind::MissingPayment,
            anchor: first.to_string(),
            severity: Severity::Alert,
            historic: false,
            message: format!(
                "{}: the {} of {} expected on {} has not been booked ({} days ago); the last one was on {}.",
                s.counterparty,
                what(s),
                money(s.typical_amount_minor, &s.currency),
                first,
                as_of.days_since(first),
                s.last_date
            ),
        }
        .finish()
    } else {
        if s.last_date < history_start {
            return;
        }
        let message = if recent {
            format!(
                "{}: {n} {} {}s of {} have not been booked since {}; {} outstanding, the first due on {first}.",
                s.counterparty,
                s.cadence.as_str(),
                noun(s),
                money(s.typical_amount_minor, &s.currency),
                s.last_date,
                money(total, &s.currency)
            )
        } else {
            format!(
                "{}: the {} of {} has stopped; the last one was on {} and {n} expected dates have passed since.",
                s.counterparty,
                what(s),
                money(s.typical_amount_minor, &s.currency),
                s.last_date
            )
        };
        let last_paid_expected = s.slot_date(last_slot);
        Draft {
            s,
            kind: FindingKind::StoppedSeries,
            anchor: first.to_string(),
            severity: if recent {
                Severity::Alert
            } else {
                Severity::Warning
            },
            historic: as_of > last_paid_expected.add_days(cfg.stopped_current_days),
            message,
        }
        .finish()
    };
    f.dates = vec![s.last_date];
    f.amounts_minor = vec![s.typical_amount_minor];
    f.expected_date = Some(first);
    f.outstanding_count = Some(n);
    f.outstanding_total_minor = Some(total);
    out.push(f);
}

fn gaps(
    s: &Series,
    as_of: Date,
    cfg: &FindingsConfig,
    history_start: Date,
    out: &mut Vec<Finding>,
) {
    for k in (s.first_slot() + 1)..s.last_slot() {
        let expected = s.slot_date(k);
        if expected < history_start || !in_slot(s, k).is_empty() {
            continue;
        }
        let catch_up = has_double(s, k + 1) || has_double(s, k + 2);
        let resumed = s.occurrences.iter().find(|o| o.slot > k).map(|o| o.date);
        let mut message = format!(
            "{}: the {} expected around {} was never booked",
            s.counterparty,
            what(s),
            expected
        );
        if let Some(r) = resumed {
            message.push_str(&format!("; payments resumed on {r}"));
        }
        message.push_str(if catch_up {
            ", where a double booking may be the catch-up."
        } else {
            "."
        });
        let mut f = Draft {
            s,
            kind: FindingKind::MissingPayment,
            anchor: expected.to_string(),
            severity: if catch_up {
                Severity::Info
            } else {
                Severity::Warning
            },
            historic: resumed.is_some_and(|r| as_of > r.add_days(cfg.gap_current_days)),
            message,
        }
        .finish();
        f.dates = resumed.map(|r| vec![r]).unwrap_or_default();
        f.amounts_minor = vec![s.typical_amount_minor];
        f.expected_date = Some(expected);
        out.push(f);
    }
}

fn duplicates(
    s: &Series,
    as_of: Date,
    cfg: &FindingsConfig,
    history_start: Date,
    out: &mut Vec<Finding>,
) {
    let first_slot = s.first_slot();
    for k in first_slot..=s.last_slot() {
        let occ = in_slot(s, k);
        let Some(p) = occ.iter().find(|o| o.primary) else {
            continue;
        };
        let doubles: Vec<&&Occurrence> = occ
            .iter()
            .filter(|o| {
                o.primary
                    || !s
                        .amount_kind
                        .differs(o.amount_minor, p.amount_minor, p.amount_minor)
            })
            .collect();
        let Some(latest) = doubles.iter().map(|o| o.date).max() else {
            continue;
        };
        if doubles.len() < 2 || latest < history_start {
            continue;
        }
        let catch_up = (k - 2..k).any(|j| j >= first_slot && in_slot(s, j).is_empty());
        let dates: Vec<Date> = doubles.iter().map(|o| o.date).collect();
        let listed: Vec<String> = dates.iter().map(Date::to_string).collect();
        let mut message = format!(
            "{}: {} bookings of {} within one {} interval ({})",
            s.counterparty,
            doubles.len(),
            money(p.amount_minor, &s.currency),
            s.cadence.as_str(),
            listed.join(", ")
        );
        message.push_str(if catch_up {
            "; an earlier interval is empty, so this may be a catch-up."
        } else {
            "."
        });
        let mut f = Draft {
            s,
            kind: FindingKind::DuplicatePayment,
            anchor: s.slot_date(k).to_string(),
            severity: if catch_up {
                Severity::Info
            } else {
                Severity::Warning
            },
            historic: as_of > latest.add_days(cfg.duplicate_current_days),
            message,
        }
        .finish();
        f.dates = dates;
        f.amounts_minor = doubles.iter().map(|o| o.amount_minor).collect();
        f.expected_date = Some(s.slot_date(k));
        out.push(f);
    }
}

/// The typical amount before primary `i`: mode of up to six before (fixed,
/// at least one), median of up to six before (variable, at least three).
fn typical_before(kind: AmountKind, amounts: &[i64], i: usize) -> Option<i64> {
    let before = amounts.get(i.saturating_sub(6)..i)?;
    match kind {
        AmountKind::Fixed => mode_latest(before),
        AmountKind::Variable if before.len() >= 3 => Some(median(&mut before.to_vec())),
        AmountKind::Variable => None,
    }
}

fn amount_changes(
    s: &Series,
    as_of: Date,
    cfg: &FindingsConfig,
    history_start: Date,
    out: &mut Vec<Finding>,
) {
    let prims: Vec<&Occurrence> = s.primaries().collect();
    let amounts: Vec<i64> = prims.iter().map(|o| o.amount_minor).collect();
    let kind = s.amount_kind;
    let deviant = |i: usize| -> Option<i64> {
        let tb = typical_before(kind, &amounts, i)?;
        kind.differs(*amounts.get(i)?, tb, tb).then_some(tb)
    };
    for (i, o) in prims.iter().enumerate() {
        let Some(old) = deviant(i) else {
            continue;
        };
        // Not a new change when it continues the previous booking's new level.
        if i >= 1
            && deviant(i - 1).is_some()
            && !kind.differs(o.amount_minor, amounts[i - 1], amounts[i - 1])
        {
            continue;
        }
        if o.date < history_start {
            continue;
        }
        let returned = amounts
            .get(i + 1)
            .map(|next| !kind.differs(*next, old, old));
        let diff = (o.amount_minor.saturating_abs() - old.saturating_abs()).saturating_abs();
        let up = o.amount_minor.abs() > old.abs();
        let severity = match (s.direction, up) {
            _ if diff < cfg.material_minor => Severity::Info,
            (Direction::Debit, true) | (Direction::Credit, false) => Severity::Warning,
            _ => Severity::Info,
        };
        let message = if returned == Some(true) {
            format!(
                "{}: the {} on {} was {} instead of the usual {}; the next booking returned to the usual amount.",
                s.counterparty,
                what(s),
                o.date,
                money(o.amount_minor, &s.currency),
                money(old, &s.currency)
            )
        } else {
            format!(
                "{}: the {} changed from {} to {} on {}.",
                s.counterparty,
                what(s),
                money(old, &s.currency),
                money(o.amount_minor, &s.currency),
                o.date
            )
        };
        let mut f = Draft {
            s,
            kind: FindingKind::AmountChange,
            anchor: o.date.to_string(),
            severity,
            historic: o.date < as_of.add_days(-cfg.change_days),
            message,
        }
        .finish();
        f.dates = vec![o.date];
        f.amounts_minor = vec![old, o.amount_minor];
        f.old_amount_minor = Some(old);
        f.new_amount_minor = Some(o.amount_minor);
        f.returned_to_usual = returned;
        out.push(f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{date, monthly, refs, series, tx};

    const IBAN: &str = "DE00123400000000000001";

    fn run(txns: &[Transaction], as_of: &str) -> Vec<Finding> {
        findings(txns, date(as_of), &FindingsConfig::default())
    }

    /// Kind and severity of the findings the default output shows.
    fn visible(list: &[Finding]) -> Vec<(FindingKind, Severity)> {
        list.iter()
            .filter(|f| f.is_default_visible())
            .map(|f| (f.kind, f.severity))
            .collect()
    }

    fn amounts_series(dates: &[String], amounts: &[i64]) -> Vec<Transaction> {
        dates
            .iter()
            .zip(amounts)
            .map(|(d, a)| tx(d, *a, "Beispiel Abo", Some(IBAN), "Beitrag"))
            .collect()
    }

    const RENT: [&str; 13] = [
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
        "2026-10-02",
        "2026-11-02",
    ];

    #[test]
    fn skipped_manual_rent_is_missing_now_and_a_gap_later() {
        let txns = series(&RENT, -115_000, "Vermietung Lindenhof GbR", IBAN);
        assert!(run(&txns, "2026-09-08").is_empty());
        let now = run(&txns, "2026-09-29");
        assert_eq!(
            visible(&now),
            [(FindingKind::MissingPayment, Severity::Alert)]
        );
        assert_eq!(now[0].expected_date, Some(date("2026-09-02")));
        assert_eq!(now[0].outstanding_count, Some(1));
        assert_eq!(now[0].outstanding_total_minor, Some(-115_000));
        // Paid again on 2026-10-02: a warning gap for 60 days, then history.
        let nov = run(&txns, "2026-11-20");
        assert_eq!(
            visible(&nov),
            [(FindingKind::MissingPayment, Severity::Warning)]
        );
        let dec = run(&txns, "2026-12-04");
        assert!(visible(&dec).is_empty());
        assert_eq!(dec.len(), 1);
        assert!(dec[0].historic);
        // The alert and the later gap share an id, so an acknowledgement carries over.
        assert_eq!(now[0].id, dec[0].id);
    }

    #[test]
    fn weekend_slip_extends_the_due_date() {
        let dates = monthly(2025, 10, 1, 10);
        let txns = series(&refs(&dates), -4_990, "Beispiel Fitness GmbH", IBAN);
        assert!(run(&txns, "2026-08-10").is_empty());
        assert_eq!(
            visible(&run(&txns, "2026-08-11")),
            [(FindingKind::MissingPayment, Severity::Alert)]
        );
        let mut on_monday = txns.clone();
        on_monday.extend(series(
            &["2026-08-03"],
            -4_990,
            "Beispiel Fitness GmbH",
            IBAN,
        ));
        assert!(run(&on_monday, "2026-08-20").is_empty());
    }

    #[test]
    fn february_to_march_is_not_a_missed_payment() {
        let dates = [
            "2025-10-31",
            "2025-11-28",
            "2025-12-31",
            "2026-01-30",
            "2026-02-27",
        ];
        let txns = series(&dates, -1_000, "Ultimo AG", IBAN);
        assert!(run(&txns, "2026-04-05").is_empty());
        assert_eq!(
            run(&txns, "2026-04-08")[0].expected_date,
            Some(date("2026-03-31"))
        );
    }

    fn salary(pay: &[i64]) -> Vec<Transaction> {
        monthly(2025, 10, 28, pay.len())
            .iter()
            .zip(pay)
            .map(|(d, p)| tx(d, *p, "Musterwerk Technik GmbH", Some(IBAN), "Gehalt"))
            .collect()
    }

    #[test]
    fn variable_salary_raises_no_false_alarm() {
        let pay = [
            318_412, 331_077, 342_950, 309_833, 314_260, 326_118, 311_904, 329_475, 335_210,
            316_688, 322_041, 308_755,
        ];
        let txns = salary(&pay);
        for as_of in ["2026-03-31", "2026-07-30", "2026-09-29", "2026-10-02"] {
            assert!(run(&txns, as_of).is_empty(), "as of {as_of}");
        }
        let mut cut = pay;
        cut[11] = 160_000;
        let list = run(&salary(&cut), "2026-10-02");
        assert_eq!(
            visible(&list),
            [(FindingKind::AmountChange, Severity::Warning)]
        );
        assert_eq!(list[0].new_amount_minor, Some(160_000));
    }

    #[test]
    fn unpaid_obligation_stays_an_alert_while_recent() {
        let dates = monthly(2025, 10, 25, 8);
        let txns = series(&refs(&dates), -990, "Beispielblatt Verlag", IBAN);
        // One payment missed.
        assert_eq!(
            visible(&run(&txns, "2026-07-30")),
            [(FindingKind::MissingPayment, Severity::Alert)]
        );
        // Two missed, last booking 77 days ago: still an alert, with the total.
        let two = run(&txns, "2026-08-10");
        assert_eq!(
            visible(&two),
            [(FindingKind::StoppedSeries, Severity::Alert)]
        );
        assert_eq!(two[0].outstanding_count, Some(2));
        assert_eq!(two[0].outstanding_total_minor, Some(-1_980));
        assert!(
            two[0].message.contains("19.80 EUR outstanding"),
            "{}",
            two[0].message
        );
        // Beyond three intervals: a warning, same id.
        let later = run(&txns, "2026-09-10");
        assert_eq!(
            visible(&later),
            [(FindingKind::StoppedSeries, Severity::Warning)]
        );
        assert_eq!(later[0].id, two[0].id);
        // 120 days after the last paid expected date (2026-05-25): history.
        let old = run(&txns, "2026-10-01");
        assert!(visible(&old).is_empty());
        assert!(old[0].historic);
        // Outside the history window: nothing.
        assert!(run(&txns, "2027-08-01").is_empty());
    }

    #[test]
    fn fixed_amounts_are_exact() {
        let dates = monthly(2025, 10, 15, 8);
        for (old, new) in [(-63_510, -63_560), (-1_000, -1_001), (-63_511, -63_510)] {
            let mut amounts = vec![old; 7];
            amounts.push(new);
            let list = run(&amounts_series(&dates, &amounts), "2026-05-20");
            assert_eq!(
                visible(&list),
                [(FindingKind::AmountChange, Severity::Info)],
                "{old} to {new}"
            );
            assert_eq!(list[0].old_amount_minor, Some(old));
            assert_eq!(list[0].new_amount_minor, Some(new));
        }
    }

    #[test]
    fn trial_price_rolling_over_is_an_amount_change() {
        let dates = monthly(2026, 7, 12, 5);
        let txns = amounts_series(&dates, &[-100, -100, -100, -3_499, -3_499]);
        let list = run(&txns, "2026-11-20");
        assert_eq!(
            visible(&list),
            [(FindingKind::AmountChange, Severity::Warning)]
        );
        let f = &list[0];
        assert_eq!(f.old_amount_minor, Some(-100));
        assert_eq!(f.new_amount_minor, Some(-3_499));
        assert_eq!(f.dates, [date("2026-10-12")]);
        assert_eq!(f.returned_to_usual, Some(false));
        assert!(
            f.message.contains("from 1.00 EUR to 34.99 EUR"),
            "{}",
            f.message
        );
        // Reported from the first 34.99 booking on, then history after 90 days.
        assert!(
            visible(&run(&txns[..4], "2026-10-15"))
                .contains(&(FindingKind::AmountChange, Severity::Warning))
        );
        let mut longer = txns.clone();
        let more = monthly(2026, 12, 12, 3);
        longer.extend(amounts_series(&more, &[-3_499; 3]));
        let late = run(&longer, "2027-02-20");
        assert!(visible(&late).is_empty());
        assert!(late.iter().all(|f| f.historic));
    }

    #[test]
    fn one_off_that_returns_is_reported_with_a_note() {
        let dates = monthly(2025, 10, 15, 7);
        let amounts = [-1_000, -1_000, -1_000, -1_000, -1_000, -1_500, -1_000];
        let list = run(&amounts_series(&dates, &amounts), "2026-04-20");
        assert_eq!(
            visible(&list),
            [(FindingKind::AmountChange, Severity::Warning)]
        );
        let f = &list[0];
        assert_eq!(f.returned_to_usual, Some(true));
        assert_eq!(f.new_amount_minor, Some(-1_500));
        assert!(
            f.message.contains("returned to the usual amount"),
            "{}",
            f.message
        );
    }

    #[test]
    fn small_variable_changes_are_info() {
        // Quarterly interest of a few euros.
        let dates = [
            "2025-03-31",
            "2025-06-30",
            "2025-09-30",
            "2025-12-31",
            "2026-03-31",
        ];
        let txns = amounts_series(
            &dates.iter().map(|d| d.to_string()).collect::<Vec<_>>(),
            &[310, 295, 320, 305, 490],
        );
        let list = run(&txns, "2026-04-02");
        assert_eq!(
            visible(&list),
            [(FindingKind::AmountChange, Severity::Info)]
        );
        // Within 30 percent: nothing.
        let calm = amounts_series(
            &dates.iter().map(|d| d.to_string()).collect::<Vec<_>>(),
            &[310, 295, 320, 305, 330],
        );
        assert!(run(&calm, "2026-04-02").is_empty());
    }

    #[test]
    fn habits_never_alert() {
        let dates: Vec<String> = (0..12)
            .map(|i| date("2026-01-03").add_days(7 * i).to_string())
            .collect();
        let mut txns: Vec<Transaction> = dates
            .iter()
            .enumerate()
            .map(|(i, d)| tx(d, -4_000 - 517 * i as i64, "Beispielmarkt", None, ""))
            .collect();
        txns.push(tx("2026-02-01", -40_000, "Beispielmarkt", None, ""));
        let d = crate::recurring::detect_series(&txns);
        assert_eq!(d.series[0].class, SeriesClass::Habit);
        assert!(run(&txns, "2026-06-01").is_empty());
    }

    #[test]
    fn wandering_payer_gets_no_gap_or_duplicate() {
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
        let txns = series(&dates, -20_000, "Sparplan", IBAN);
        for as_of in ["2026-09-30", "2026-10-31", "2026-11-07"] {
            assert!(run(&txns, as_of).is_empty(), "as of {as_of}");
        }
        // Nothing in October by the month end plus grace: missing.
        assert_eq!(
            visible(&run(&txns, "2026-11-08")),
            [(FindingKind::MissingPayment, Severity::Alert)]
        );
    }

    #[test]
    fn schedule_change_keeps_alerts_alive() {
        let mut dates = monthly(2026, 1, 1, 6);
        dates.extend(monthly(2026, 7, 15, 3));
        let txns = series(&refs(&dates), -115_000, "Vermietung", IBAN);
        let list = run(&txns, "2026-09-20");
        assert_eq!(
            visible(&list),
            [(FindingKind::ScheduleChanged, Severity::Info)]
        );
        assert_eq!((list[0].old_day, list[0].new_day), (Some(1), Some(15)));
        assert!(
            list[0].message.contains("from day 1 to day 15"),
            "{}",
            list[0].message
        );
        // October on the new day is skipped: alert. The day change itself is
        // more than 90 days old by now and only in the history.
        let later = run(&txns, "2026-10-30");
        assert_eq!(
            visible(&later),
            [(FindingKind::MissingPayment, Severity::Alert)]
        );
        assert_eq!(later[0].expected_date, Some(date("2026-10-15")));
        assert!(
            later
                .iter()
                .any(|f| f.kind == FindingKind::ScheduleChanged && f.historic)
        );
    }

    #[test]
    fn duplicate_payment_and_catch_up() {
        let dates = monthly(2025, 10, 15, 14);
        let mut txns = series(&refs(&dates), -15_000, "Tilda Beispiel", IBAN);
        txns.extend(series(&["2026-07-15"], -15_000, "Tilda Beispiel", IBAN));
        let list = run(&txns, "2026-08-20");
        assert_eq!(
            visible(&list),
            [(FindingKind::DuplicatePayment, Severity::Warning)]
        );
        assert_eq!(list[0].dates, [date("2026-07-15"), date("2026-07-15")]);
        // 120 days after the later booking it is history.
        assert!(visible(&run(&txns, "2026-12-04")).is_empty());

        let mut dates = monthly(2025, 10, 15, 14);
        assert_eq!(dates.remove(5), "2026-03-16");
        let mut caught = series(&refs(&dates), -31_245, "Leasing", IBAN);
        caught.extend(series(&["2026-04-17"], -31_245, "Leasing", IBAN));
        let mut kinds = visible(&run(&caught, "2026-05-01"));
        kinds.sort();
        assert_eq!(
            kinds,
            [
                (FindingKind::MissingPayment, Severity::Info),
                (FindingKind::DuplicatePayment, Severity::Info)
            ]
        );
    }

    #[test]
    fn new_series_only_while_recent() {
        let recent = monthly(2026, 8, 20, 4);
        let txns = series(&refs(&recent), -299, "Wolkenspeicher", IBAN);
        assert_eq!(
            visible(&run(&txns, "2026-12-04")),
            [(FindingKind::NewSeries, Severity::Info)]
        );
        let old = monthly(2026, 1, 20, 11);
        let txns = series(&refs(&old), -299, "Wolkenspeicher", IBAN);
        assert!(run(&txns, "2026-12-04").is_empty());
    }

    #[test]
    fn ids_and_acknowledgements() {
        let recent = monthly(2026, 8, 20, 4);
        let txns = series(&refs(&recent), -299, "Wolkenspeicher", IBAN);
        let mut list = run(&txns, "2026-12-04");
        let id = list[0].id.clone();
        assert_eq!(id.len(), 16);
        assert_eq!(id, run(&txns, "2026-12-10")[0].id);
        assert_eq!(
            id,
            finding_id(&list[0].series_id, FindingKind::NewSeries, "2026-08-20")
        );
        let ack = Acknowledgement {
            finding_id: id.clone(),
            note: Some("known".into()),
            acknowledged_at: "t".into(),
        };
        apply_acknowledgements(&mut list, std::slice::from_ref(&ack));
        assert_eq!(list[0].acknowledged.as_ref(), Some(&ack));
        assert!(!list[0].is_default_visible());
        apply_acknowledgements(&mut list, &[]);
        assert!(list[0].is_default_visible());
    }

    #[test]
    fn series_findings_and_names() {
        let dates = monthly(2026, 8, 20, 4);
        let det = crate::recurring::detect_series(&series(&refs(&dates), -299, "W", IBAN));
        let list = series_findings(
            &det.series[0],
            date("2026-12-04"),
            &FindingsConfig::default(),
        );
        assert_eq!(list.len(), 1);
        assert_eq!(FindingKind::ScheduleChanged.as_str(), "schedule_changed");
        assert_eq!(FindingKind::StoppedSeries.as_str(), "stopped_series");
        assert_eq!(Severity::parse("warning"), Some(Severity::Warning));
        assert_eq!(Severity::parse("loud"), None);
        assert_eq!(Severity::Alert.as_str(), "alert");
        assert!(Severity::Alert > Severity::Warning && Severity::Warning > Severity::Info);
        let json = serde_json::to_value(&list[0]).unwrap();
        assert_eq!(json["kind"], "new_series");
        assert_eq!(json["severity"], "info");
        assert_eq!(json["historic"], false);
        assert_eq!(json["dates"][0], "2026-08-20");
    }
}
