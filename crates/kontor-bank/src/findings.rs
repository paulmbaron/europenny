//! Findings: what a person would want to be told about their recurring money.
//!
//! Findings are computed as of a date the caller passes; the library never
//! reads the clock. Only bookings on or before that date are considered, so
//! running the same data "as of" an earlier date reproduces what the tool
//! would have said then.
//!
//! | Kind | When | Severity |
//! |---|---|---|
//! | `missing_payment` | The next expected date (moved to Monday if it falls on a weekend) plus the grace period has passed with no booking, and the one after has not | alert |
//! | `missing_payment` | A slot between the first and the latest booking is empty, within the history window | warning, or info when a later slot holds a catch-up double booking |
//! | `stopped_series` | Two or more expected dates have passed with no booking; one finding replaces the missing payments. Only when the last booking is inside the history window | warning |
//! | `amount_change` | Fixed series: the latest run of equal amounts started inside the change window and differs from the most common of the up to six primaries before it by more than `max(0.01, 0.1 percent)`. Variable series: the latest booking is inside the change window and differs from the median of the up to six before it (at least three) by more than 30 percent | warning for a higher debit or a lower credit, else info |
//! | `new_series` | The series' first booking is inside the new-series window | info |
//! | `duplicate_payment` | A slot holds two or more bookings whose amounts match within the series' tolerance, within the history window | warning, or info when an earlier slot is empty (a catch-up) |
//!
//! Default windows: history 365 days, amount change 90 days, new series 120
//! days.

use serde::Serialize;

use crate::amount::format_minor;
use crate::date::Date;
use crate::model::{Direction, Transaction};
use crate::recurring::{AmountKind, Cadence, Occurrence, Series, detect_refs, mode_latest};

/// Windows that bound how far back findings look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FindingsConfig {
    /// Historic gaps, duplicates and stopped series older than this are not reported.
    pub history_days: i64,
    /// A series whose first booking is this recent is new.
    pub new_series_days: i64,
    /// Amount changes older than this are not reported.
    pub amount_change_days: i64,
}

impl Default for FindingsConfig {
    fn default() -> Self {
        FindingsConfig {
            history_days: 365,
            new_series_days: 120,
            amount_change_days: 90,
        }
    }
}

/// What a finding is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    /// An expected booking did not happen.
    MissingPayment,
    /// A series ended.
    StoppedSeries,
    /// The amount of a series changed.
    AmountChange,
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
}

/// One finding about one series.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    /// What kind of finding.
    pub kind: FindingKind,
    /// How urgent.
    pub severity: Severity,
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
    /// The expected date, for missing and stopped series.
    pub expected_date: Option<Date>,
    /// Previous amount, for amount changes.
    pub old_amount_minor: Option<i64>,
    /// New amount, for amount changes.
    pub new_amount_minor: Option<i64>,
    /// One line in plain English.
    pub message: String,
}

/// Detect series in the bookings up to `as_of` and report findings, most
/// severe first.
pub fn findings(txns: &[Transaction], as_of: Date, cfg: &FindingsConfig) -> Vec<Finding> {
    let upto: Vec<&Transaction> = txns.iter().filter(|t| t.booking_date <= as_of).collect();
    let detection = detect_refs(&upto);
    let mut out: Vec<Finding> = detection
        .series
        .iter()
        .flat_map(|s| series_findings(s, as_of, cfg))
        .collect();
    out.sort_by(|a, b| {
        b.severity
            .cmp(&a.severity)
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| b.dates.last().cmp(&a.dates.last()))
            .then_with(|| a.counterparty.cmp(&b.counterparty))
    });
    out
}

fn money(minor: i64, currency: &str) -> String {
    format!("{} {currency}", format_minor(minor.saturating_abs(), 2))
}

fn what(s: &Series) -> String {
    let noun = match s.direction {
        Direction::Debit => "payment",
        Direction::Credit => "incoming payment",
    };
    format!("{} {noun}", s.cadence.as_str())
}

fn base(s: &Series, kind: FindingKind, severity: Severity, message: String) -> Finding {
    Finding {
        kind,
        severity,
        series_id: s.id.clone(),
        counterparty: s.counterparty.clone(),
        direction: s.direction,
        cadence: s.cadence,
        currency: s.currency.clone(),
        dates: Vec::new(),
        amounts_minor: Vec::new(),
        expected_date: None,
        old_amount_minor: None,
        new_amount_minor: None,
        message,
    }
}

/// Findings for one series, given that it was detected from bookings up to `as_of`.
pub fn series_findings(s: &Series, as_of: Date, cfg: &FindingsConfig) -> Vec<Finding> {
    let mut out = Vec::new();
    let history_start = as_of.add_days(-cfg.history_days);
    let first_slot = s.first_slot();
    let last_slot = s.last_slot();
    let in_slot =
        |k: i64| -> Vec<&Occurrence> { s.occurrences.iter().filter(|o| o.slot == k).collect() };
    let has_double = |k: i64| -> bool {
        let occ = in_slot(k);
        let Some(p) = occ.iter().find(|o| o.primary) else {
            return false;
        };
        occ.iter().any(|o| {
            !o.primary
                && !s
                    .amount_kind
                    .differs(o.amount_minor, p.amount_minor, p.amount_minor)
        })
    };

    // Missing now, or stopped.
    let mut missed: Vec<Date> = Vec::new();
    let mut k = last_slot + 1;
    while missed.len() < 1000 {
        let expected = s.slot_date(k);
        if expected.next_business_day().add_days(s.grace_days) < as_of {
            missed.push(expected);
            k += 1;
        } else {
            break;
        }
    }
    match missed.as_slice() {
        [] => {}
        [expected] => {
            let mut f = base(
                s,
                FindingKind::MissingPayment,
                Severity::Alert,
                format!(
                    "{}: the {} of {} expected on {} has not been booked ({} days ago); the last one was on {}.",
                    s.counterparty,
                    what(s),
                    money(s.typical_amount_minor, &s.currency),
                    expected,
                    as_of.days_since(*expected),
                    s.last_date
                ),
            );
            f.dates = vec![s.last_date];
            f.amounts_minor = vec![s.typical_amount_minor];
            f.expected_date = Some(*expected);
            out.push(f);
        }
        [expected, ..] => {
            if s.last_date >= history_start {
                let mut f = base(
                    s,
                    FindingKind::StoppedSeries,
                    Severity::Warning,
                    format!(
                        "{}: the {} of {} has stopped; the last one was on {} and {} expected dates have passed since.",
                        s.counterparty,
                        what(s),
                        money(s.typical_amount_minor, &s.currency),
                        s.last_date,
                        missed.len()
                    ),
                );
                f.dates = vec![s.last_date];
                f.amounts_minor = vec![s.typical_amount_minor];
                f.expected_date = Some(*expected);
                out.push(f);
            }
        }
    }

    // Historic gaps.
    for k in (first_slot + 1)..last_slot {
        let expected = s.slot_date(k);
        if expected < history_start || !in_slot(k).is_empty() {
            continue;
        }
        let catch_up = has_double(k + 1) || has_double(k + 2);
        let next = s.occurrences.iter().find(|o| o.slot > k);
        let mut message = format!(
            "{}: the {} expected around {} was never booked",
            s.counterparty,
            what(s),
            expected
        );
        if let Some(n) = next {
            message.push_str(&format!("; payments resumed on {}", n.date));
        }
        message.push_str(if catch_up {
            ", where a double booking may be the catch-up."
        } else {
            "."
        });
        let severity = if catch_up {
            Severity::Info
        } else {
            Severity::Warning
        };
        let mut f = base(s, FindingKind::MissingPayment, severity, message);
        f.dates = next.map(|n| vec![n.date]).unwrap_or_default();
        f.amounts_minor = vec![s.typical_amount_minor];
        f.expected_date = Some(expected);
        out.push(f);
    }

    // Duplicates.
    for k in first_slot..=last_slot {
        let occ = in_slot(k);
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
        if doubles.len() < 2 || doubles.iter().all(|o| o.date < history_start) {
            continue;
        }
        let catch_up = (k - 2..k).any(|j| j >= first_slot && in_slot(j).is_empty());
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
        let severity = if catch_up {
            Severity::Info
        } else {
            Severity::Warning
        };
        let mut f = base(s, FindingKind::DuplicatePayment, severity, message);
        f.dates = dates;
        f.amounts_minor = doubles.iter().map(|o| o.amount_minor).collect();
        f.expected_date = Some(s.slot_date(k));
        out.push(f);
    }

    if let Some(f) = amount_change(s, as_of, cfg) {
        out.push(f);
    }

    if s.first_date >= as_of.add_days(-cfg.new_series_days) {
        let mut f = base(
            s,
            FindingKind::NewSeries,
            Severity::Info,
            format!(
                "{}: new {} of {} since {}, {} bookings so far.",
                s.counterparty,
                what(s),
                money(s.typical_amount_minor, &s.currency),
                s.first_date,
                s.count
            ),
        );
        f.dates = vec![s.first_date];
        f.amounts_minor = vec![s.typical_amount_minor];
        out.push(f);
    }
    out
}

fn amount_change(s: &Series, as_of: Date, cfg: &FindingsConfig) -> Option<Finding> {
    let prims: Vec<&Occurrence> = s.primaries().collect();
    let window_start = as_of.add_days(-cfg.amount_change_days);
    let (change, old) = match s.amount_kind {
        AmountKind::Fixed => {
            // Start of the latest run of equal amounts.
            let last = prims.last()?;
            let mut start = prims.len() - 1;
            while start > 0
                && !AmountKind::Fixed.differs(
                    prims[start - 1].amount_minor,
                    last.amount_minor,
                    last.amount_minor,
                )
            {
                start -= 1;
            }
            if start == 0 {
                return None;
            }
            let before: Vec<i64> = prims[start.saturating_sub(6)..start]
                .iter()
                .map(|o| o.amount_minor)
                .collect();
            let old = mode_latest(&before)?;
            (prims[start], old)
        }
        AmountKind::Variable => {
            let n = prims.len();
            if n < 4 {
                return None;
            }
            let mut before: Vec<i64> = prims[n.saturating_sub(7)..n - 1]
                .iter()
                .map(|o| o.amount_minor)
                .collect();
            before.sort_unstable();
            let m = before.len();
            let old = if m % 2 == 1 {
                before[m / 2]
            } else {
                (before[m / 2 - 1] + before[m / 2]) / 2
            };
            (prims[n - 1], old)
        }
    };
    if change.date < window_start || !s.amount_kind.differs(change.amount_minor, old, old) {
        return None;
    }
    let up = change.amount_minor.abs() > old.abs();
    let severity = match (s.direction, up) {
        (Direction::Debit, true) | (Direction::Credit, false) => Severity::Warning,
        _ => Severity::Info,
    };
    let mut f = base(
        s,
        FindingKind::AmountChange,
        severity,
        format!(
            "{}: the {} changed from {} to {} on {}.",
            s.counterparty,
            what(s),
            money(old, &s.currency),
            money(change.amount_minor, &s.currency),
            change.date
        ),
    );
    f.dates = vec![change.date];
    f.amounts_minor = vec![old, change.amount_minor];
    f.old_amount_minor = Some(old);
    f.new_amount_minor = Some(change.amount_minor);
    Some(f)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{date, monthly, refs, series, tx};

    const IBAN: &str = "DE00123400000000000001";

    fn run(txns: &[Transaction], as_of: &str) -> Vec<Finding> {
        findings(txns, date(as_of), &FindingsConfig::default())
    }

    fn kinds(list: &[Finding]) -> Vec<(FindingKind, Severity)> {
        list.iter().map(|f| (f.kind, f.severity)).collect()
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
    fn skipped_manual_rent_is_missing_now_and_later() {
        let txns = series(&RENT, -115_000, "Vermietung Lindenhof GbR", IBAN);
        // Within the grace period nothing is reported yet.
        assert!(run(&txns, "2026-09-08").is_empty());
        // Four weeks after the due date: alert. Later bookings are ignored.
        let now = run(&txns, "2026-09-29");
        assert_eq!(
            kinds(&now),
            [(FindingKind::MissingPayment, Severity::Alert)]
        );
        assert_eq!(now[0].expected_date, Some(date("2026-09-02")));
        assert_eq!(now[0].dates, [date("2026-08-03")]);
        assert!(now[0].message.contains("1150.00 EUR"), "{}", now[0].message);
        // After the series went on, the gap is still reported, as a warning.
        let later = run(&txns, "2026-12-04");
        assert_eq!(
            kinds(&later),
            [(FindingKind::MissingPayment, Severity::Warning)]
        );
        assert_eq!(later[0].expected_date, Some(date("2026-09-02")));
    }

    #[test]
    fn weekend_slip_extends_the_due_date() {
        // Due on the 1st; 2026-08-01 is a Saturday, so the due date is Monday the 3rd.
        let dates = monthly(2025, 10, 1, 10);
        let txns = series(&refs(&dates), -4_990, "Beispiel Fitness GmbH", IBAN);
        assert!(run(&txns, "2026-08-10").is_empty());
        assert_eq!(
            kinds(&run(&txns, "2026-08-11")),
            [(FindingKind::MissingPayment, Severity::Alert)]
        );
        // The booking that did slip to Monday is not late.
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
        // End-of-month series; February's slot is the 28th, March's the 31st.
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
        // A salary that drops by half is reported.
        let mut cut = pay;
        cut[11] = 160_000;
        let list = run(&salary(&cut), "2026-10-02");
        assert_eq!(
            kinds(&list),
            [(FindingKind::AmountChange, Severity::Warning)]
        );
        assert_eq!(list[0].new_amount_minor, Some(160_000));
    }

    #[test]
    fn stopped_series_is_reported_once() {
        let dates = monthly(2025, 10, 25, 8);
        let txns = series(&refs(&dates), -990, "Beispielblatt Verlag", IBAN);
        let list = run(&txns, "2026-12-04");
        assert_eq!(
            kinds(&list),
            [(FindingKind::StoppedSeries, Severity::Warning)]
        );
        assert_eq!(list[0].dates, [date("2026-05-25")]);
        assert_eq!(list[0].expected_date, Some(date("2026-06-25")));
        // Long gone: no longer reported.
        assert!(run(&txns, "2027-08-01").is_empty());
    }

    #[test]
    fn trial_price_rolling_over_is_an_amount_change() {
        let dates = monthly(2026, 7, 12, 5);
        let mut txns = series(&refs(&dates[..3]), -100, "Streamflix Digital Ltd", IBAN);
        txns.extend(series(
            &refs(&dates[3..]),
            -3_499,
            "Streamflix Digital Ltd",
            IBAN,
        ));
        let list = run(&txns, "2026-11-20");
        assert_eq!(
            kinds(&list),
            [(FindingKind::AmountChange, Severity::Warning)]
        );
        let f = &list[0];
        assert_eq!(f.old_amount_minor, Some(-100));
        assert_eq!(f.new_amount_minor, Some(-3_499));
        assert_eq!(f.dates, [date("2026-10-12")]);
        assert!(
            f.message.contains("from 1.00 EUR to 34.99 EUR"),
            "{}",
            f.message
        );
        // Already seen at the first 34.99 booking (then also still a new series).
        assert!(
            kinds(&run(&txns[..4], "2026-10-15"))
                .contains(&(FindingKind::AmountChange, Severity::Warning))
        );
        // Outside the change window it is no longer news.
        let mut longer = txns.clone();
        let more = monthly(2026, 12, 12, 3);
        longer.extend(series(&refs(&more), -3_499, "Streamflix Digital Ltd", IBAN));
        assert!(run(&longer, "2027-02-20").is_empty());
    }

    #[test]
    fn small_or_reverted_differences_are_not_amount_changes() {
        let dates = monthly(2025, 10, 15, 8);
        let mut cent = series(&refs(&dates[..7]), -63_511, "Leasing", IBAN);
        cent.extend(series(&refs(&dates[7..]), -63_510, "Leasing", IBAN));
        assert!(run(&cent, "2026-05-20").is_empty());

        let amounts = [
            -4_990, -4_990, -4_990, -4_990, -4_990, -4_990, -5_990, -4_990,
        ];
        let txns: Vec<Transaction> = dates
            .iter()
            .zip(amounts)
            .map(|(d, a)| tx(d, a, "Fitness", Some(IBAN), "Beitrag"))
            .collect();
        assert!(run(&txns, "2026-05-20").is_empty());
        // The spike itself, while it is the latest booking, is reported.
        let spike = run(&txns[..7], "2026-04-20");
        assert_eq!(
            kinds(&spike),
            [(FindingKind::AmountChange, Severity::Warning)]
        );
    }

    #[test]
    fn new_series_only_while_recent() {
        let recent = monthly(2026, 8, 20, 4);
        let txns = series(&refs(&recent), -299, "Wolkenspeicher", IBAN);
        assert_eq!(
            kinds(&run(&txns, "2026-12-04")),
            [(FindingKind::NewSeries, Severity::Info)]
        );
        let old = monthly(2026, 1, 20, 11);
        let txns = series(&refs(&old), -299, "Wolkenspeicher", IBAN);
        assert!(run(&txns, "2026-12-04").is_empty());
    }

    #[test]
    fn double_booking_in_one_interval() {
        let dates = monthly(2025, 10, 15, 14);
        let mut txns = series(&refs(&dates), -15_000, "Tilda Beispiel", IBAN);
        txns.extend(series(&["2026-07-15"], -15_000, "Tilda Beispiel", IBAN));
        let list = run(&txns, "2026-12-04");
        assert_eq!(
            kinds(&list),
            [(FindingKind::DuplicatePayment, Severity::Warning)]
        );
        assert_eq!(list[0].dates, [date("2026-07-15"), date("2026-07-15")]);
        assert_eq!(list[0].amounts_minor, [-15_000, -15_000]);
    }

    #[test]
    fn catch_up_after_a_skip_is_info() {
        let mut dates = monthly(2025, 10, 15, 14);
        let skipped = dates.remove(5);
        assert_eq!(skipped, "2026-03-16");
        let mut txns = series(&refs(&dates), -31_245, "Leasing", IBAN);
        txns.extend(series(&["2026-04-17"], -31_245, "Leasing", IBAN));
        let mut list = run(&txns, "2026-12-04");
        list.sort_by_key(|f| f.kind);
        assert_eq!(
            kinds(&list),
            [
                (FindingKind::MissingPayment, Severity::Info),
                (FindingKind::DuplicatePayment, Severity::Info)
            ]
        );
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
        assert_eq!(FindingKind::DuplicatePayment.as_str(), "duplicate_payment");
        assert_eq!(FindingKind::StoppedSeries.as_str(), "stopped_series");
        assert_eq!(Severity::Alert.as_str(), "alert");
        assert!(Severity::Alert > Severity::Warning && Severity::Warning > Severity::Info);
        let json = serde_json::to_value(&list[0]).unwrap();
        assert_eq!(json["kind"], "new_series");
        assert_eq!(json["severity"], "info");
        assert_eq!(json["dates"][0], "2026-08-20");
    }
}
