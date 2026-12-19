//! Coverage: for which periods an account's bookings are known, and how
//! firmly. Every import records one row per account it brought; the store
//! keeps them in the `coverage` table ([`crate::Store::coverage`]).
//!
//! | Firmness | Source | What it says |
//! |---|---|---|
//! | `balance_checked` | a statement booking list whose bookings add up to the printed balances | the stored bookings of the period add up to the printed balances |
//! | `export` | a CSV export | the bookings the export held for the account, from its first to its last row; nothing is known after the last row. Days strictly inside a stretch whose running balance fits carry `running_balance_consistent`: a fact about the file, not a proof about the store, until anchors exist |
//! | `not_balance_checked` | a statement booking list without printed balances | the bookings read, with no proof none is missing |
//!
//! A CSV import covers, for every account in the file, that account's own
//! first to last booking date in the file. The last day may be partial (the
//! export can be made before the day's bookings are all in), so it is
//! recorded with `last_day_partial` and left out when rows are merged. A
//! day inside the covered range without a booking on the account is a day
//! without bookings.
//!
//! Days are whole: a row covers the start of its first day to the end of
//! its last. A statement's opening balance is the balance at the start of
//! its first day, its closing balance the one at the end of its last day,
//! so two statements whose periods meet join without a gap, whichever was
//! recorded first.
//!
//! [`merge_coverage`] turns the rows of one account into disjoint intervals,
//! each with the firmest source covering it; adjacent and overlapping rows
//! of the same firmness become one interval. [`coverage_state`] answers for
//! one day, and says `legacy` for an account whose bookings were stored
//! before coverage was recorded. The findings do not use coverage yet.

use serde::{Deserialize, Serialize};

use crate::date::Date;
use crate::matching::same_account;

/// How firmly a source proves the bookings of its period complete. Ordered:
/// a firmer source wins where sources overlap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Firmness {
    /// A statement without printed balances.
    NotBalanceChecked,
    /// A CSV export, between its first and last row.
    Export,
    /// A statement whose printed balances add up.
    BalanceChecked,
}

impl Firmness {
    /// The name stored and shown: `balance_checked`, `export`,
    /// `not_balance_checked`.
    pub fn as_str(self) -> &'static str {
        match self {
            Firmness::NotBalanceChecked => "not_balance_checked",
            Firmness::Export => "export",
            Firmness::BalanceChecked => "balance_checked",
        }
    }

    /// The firmness of a stored name.
    pub fn parse(s: &str) -> Option<Firmness> {
        [
            Firmness::NotBalanceChecked,
            Firmness::Export,
            Firmness::BalanceChecked,
        ]
        .into_iter()
        .find(|f| f.as_str() == s)
    }
}

/// One row of the `coverage` table: one account in one import.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CoverageRow {
    /// The row's id.
    pub id: i64,
    /// The account as stored with its bookings (never shown in full).
    #[serde(skip)]
    pub account: String,
    /// First day covered.
    pub from: Date,
    /// Last day covered.
    pub to: Date,
    /// How firm.
    pub firmness: Firmness,
    /// The export or statement file.
    pub source_file: String,
    /// The profile of a CSV import.
    pub profile: Option<String>,
    /// The statement of a booking list.
    pub statement_id: Option<i64>,
    /// The `imports` row.
    pub import_id: Option<i64>,
    /// When it was recorded.
    pub recorded_at: String,
    /// The last day may hold bookings the source did not have yet.
    pub last_day_partial: bool,
    /// An export's own running balance was consistent over these days. A
    /// fact about the file, not a proof about the store: the row's
    /// firmness stays `export` until anchors tie it to a printed balance.
    pub running_balance_consistent: bool,
}

impl CoverageRow {
    /// The last day the row covers in full: its last day, or the day
    /// before when the last day may be partial.
    pub fn last_full_day(&self) -> Date {
        if self.last_day_partial {
            self.to.add_days(-1)
        } else {
            self.to
        }
    }
}

/// Disjoint covered days of one account with the firmest source over them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CoverageInterval {
    /// First day.
    pub from: Date,
    /// Last day.
    pub to: Date,
    /// The firmest source covering every day of it.
    pub firmness: Firmness,
    /// The files of the sources of that firmness, in order of recording.
    pub sources: Vec<String>,
    /// An export's running balance was consistent over every day of it
    /// (shown as "running balance consistent in the export").
    pub running_balance_consistent: bool,
}

impl CoverageInterval {
    /// Whether `date` lies in it.
    pub fn contains(&self, date: Date) -> bool {
        self.from <= date && date <= self.to
    }
}

/// The rows of `account` (same account by [`same_account`], so an IBAN and
/// the account number inside it are one) as disjoint intervals, oldest
/// first. Where rows overlap the firmest wins; adjacent or overlapping
/// pieces of the same firmness are joined. Days no row covers are gaps.
pub fn merge_coverage(rows: &[CoverageRow], account: &str) -> Vec<CoverageInterval> {
    let mine: Vec<&CoverageRow> = rows
        .iter()
        .filter(|r| r.from <= r.last_full_day() && same_account(&r.account, account))
        .collect();
    let mut points: Vec<Date> = mine
        .iter()
        .flat_map(|r| [r.from, r.last_full_day().add_days(1)])
        .collect();
    points.sort_unstable();
    points.dedup();
    let mut out: Vec<CoverageInterval> = Vec::new();
    for pair in points.windows(2) {
        let (start, end) = (pair[0], pair[1].add_days(-1));
        let over: Vec<&&CoverageRow> = mine
            .iter()
            .filter(|r| r.from <= start && r.last_full_day() >= start)
            .collect();
        let Some(firmness) = over.iter().map(|r| r.firmness).max() else {
            continue;
        };
        let consistent = over
            .iter()
            .any(|r| r.firmness == firmness && r.running_balance_consistent);
        let mut sources: Vec<String> = Vec::new();
        for r in over.iter().filter(|r| r.firmness == firmness) {
            if !sources.contains(&r.source_file) {
                sources.push(r.source_file.clone());
            }
        }
        match out.last_mut() {
            Some(last)
                if last.firmness == firmness
                    && last.running_balance_consistent == consistent
                    && last.to.add_days(1) == start =>
            {
                last.to = end;
                for s in sources {
                    if !last.sources.contains(&s) {
                        last.sources.push(s);
                    }
                }
            }
            _ => out.push(CoverageInterval {
                from: start,
                to: end,
                firmness,
                sources,
                running_balance_consistent: consistent,
            }),
        }
    }
    out
}

/// What is known about one day of one account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CoverageState {
    /// A source covers the day.
    Covered {
        /// The merged interval holding the day.
        interval: CoverageInterval,
    },
    /// The account has bookings but no coverage was recorded for it (they
    /// were stored before coverage was kept): unknown, not a gap.
    Legacy,
    /// Nothing covers the day.
    NotCovered,
}

/// The state of `date` for `account`: covered by an interval of the
/// merged `rows`; `legacy` when the account has no row at all but
/// `has_bookings`; else not covered.
pub fn coverage_state(
    rows: &[CoverageRow],
    account: &str,
    has_bookings: bool,
    date: Date,
) -> CoverageState {
    if !rows.iter().any(|r| same_account(&r.account, account)) {
        return if has_bookings {
            CoverageState::Legacy
        } else {
            CoverageState::NotCovered
        };
    }
    match coverage_on(&merge_coverage(rows, account), date) {
        Some(i) => CoverageState::Covered {
            interval: i.clone(),
        },
        None => CoverageState::NotCovered,
    }
}

/// The interval of `intervals` (from [`merge_coverage`]) that covers
/// `date`; none when the day is not covered.
pub fn coverage_on(intervals: &[CoverageInterval], date: Date) -> Option<&CoverageInterval> {
    intervals.iter().find(|i| i.contains(date))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Date {
        Date::parse_iso(s).unwrap()
    }

    fn row(account: &str, from: &str, to: &str, firmness: Firmness, file: &str) -> CoverageRow {
        CoverageRow {
            id: 0,
            account: account.into(),
            from: d(from),
            to: d(to),
            firmness,
            source_file: file.into(),
            profile: None,
            statement_id: None,
            import_id: None,
            recorded_at: "t".into(),
            last_day_partial: false,
            running_balance_consistent: false,
        }
    }

    #[test]
    fn a_partial_last_day_is_not_covered() {
        use Firmness::{BalanceChecked, Export};
        let mut export = row("1234567890", "2026-10-01", "2026-10-15", Export, "a.csv");
        export.last_day_partial = true;
        assert_eq!(export.last_full_day(), d("2026-10-14"));
        let m = merge_coverage(std::slice::from_ref(&export), "1234567890");
        assert_eq!(
            spans(&m),
            [("2026-10-01".into(), "2026-10-14".into(), "export")]
        );
        // A one-day export with a partial day covers nothing.
        let mut one = row("1234567890", "2026-10-20", "2026-10-20", Export, "b.csv");
        one.last_day_partial = true;
        assert!(merge_coverage(&[one], "1234567890").is_empty());
        // A source covering the day in full fills it.
        let stmt = row(
            "1234567890",
            "2026-10-15",
            "2026-10-31",
            BalanceChecked,
            "oct.pdf",
        );
        let m = merge_coverage(&[export, stmt], "1234567890");
        assert_eq!(m.len(), 2);
        assert_eq!(m[1].from, d("2026-10-15"));
    }

    #[test]
    fn adjacent_statements_join_whichever_comes_first() {
        use Firmness::BalanceChecked;
        let oct = row(
            "1234567890",
            "2026-10-01",
            "2026-10-31",
            BalanceChecked,
            "oct.pdf",
        );
        let nov = row(
            "1234567890",
            "2026-11-01",
            "2026-11-30",
            BalanceChecked,
            "nov.pdf",
        );
        for rows in [[oct.clone(), nov.clone()], [nov, oct]] {
            assert_eq!(
                spans(&merge_coverage(&rows, "1234567890")),
                [("2026-10-01".into(), "2026-11-30".into(), "balance_checked")]
            );
        }
    }

    #[test]
    fn states_of_a_day() {
        use Firmness::Export;
        let rows = [row(
            "1234567890",
            "2026-10-01",
            "2026-10-31",
            Export,
            "a.csv",
        )];
        let state =
            |account: &str, has: bool, day: &str| coverage_state(&rows, account, has, d(day));
        assert!(matches!(
            state("1234567890", true, "2026-10-05"),
            CoverageState::Covered { .. }
        ));
        assert_eq!(
            state("1234567890", true, "2026-11-05"),
            CoverageState::NotCovered
        );
        assert_eq!(
            state("5555666677", true, "2026-10-05"),
            CoverageState::Legacy
        );
        assert_eq!(
            state("5555666677", false, "2026-10-05"),
            CoverageState::NotCovered
        );
    }

    fn spans(list: &[CoverageInterval]) -> Vec<(String, String, &'static str)> {
        list.iter()
            .map(|i| (i.from.to_string(), i.to.to_string(), i.firmness.as_str()))
            .collect()
    }

    #[test]
    fn firmness_orders_and_names() {
        assert!(Firmness::BalanceChecked > Firmness::Export);
        assert!(Firmness::Export > Firmness::NotBalanceChecked);
        for f in [
            Firmness::BalanceChecked,
            Firmness::Export,
            Firmness::NotBalanceChecked,
        ] {
            assert_eq!(Firmness::parse(f.as_str()), Some(f));
        }
        assert_eq!(Firmness::parse("firm"), None);
    }

    #[test]
    fn adjacent_and_overlapping_rows_of_one_firmness_join() {
        use Firmness::Export;
        let rows = [
            row("1234567890", "2026-01-01", "2026-03-31", Export, "a.csv"),
            row("1234567890", "2026-03-01", "2026-05-31", Export, "b.csv"),
            row("1234567890", "2026-06-01", "2026-06-30", Export, "c.csv"),
            row(
                "5555666677",
                "2026-01-01",
                "2026-12-31",
                Export,
                "other.csv",
            ),
        ];
        let m = merge_coverage(&rows, "1234567890");
        assert_eq!(
            spans(&m),
            [("2026-01-01".into(), "2026-06-30".into(), "export")]
        );
        assert_eq!(m[0].sources, ["a.csv", "b.csv", "c.csv"]);
        // The IBAN of the account is the same account.
        assert_eq!(merge_coverage(&rows, "DE00100000001234567890"), m);
        assert!(merge_coverage(&rows, "9999999999").is_empty());
    }

    #[test]
    fn the_firmest_source_wins_where_rows_overlap() {
        use Firmness::{BalanceChecked, Export, NotBalanceChecked};
        let rows = [
            row("1234567890", "2026-01-05", "2026-02-20", Export, "a.csv"),
            row(
                "1234567890",
                "2026-02-01",
                "2026-02-28",
                BalanceChecked,
                "feb.pdf",
            ),
            row(
                "1234567890",
                "2026-02-15",
                "2026-03-31",
                NotBalanceChecked,
                "mar.png",
            ),
        ];
        let m = merge_coverage(&rows, "1234567890");
        assert_eq!(
            spans(&m),
            [
                ("2026-01-05".into(), "2026-01-31".into(), "export"),
                ("2026-02-01".into(), "2026-02-28".into(), "balance_checked"),
                (
                    "2026-03-01".into(),
                    "2026-03-31".into(),
                    "not_balance_checked"
                ),
            ]
        );
        assert_eq!(m[1].sources, ["feb.pdf"]);
        let on = |s: &str| coverage_on(&m, d(s)).map(|i| i.firmness);
        assert_eq!(on("2026-02-10"), Some(BalanceChecked));
        assert_eq!(on("2026-01-05"), Some(Export));
        assert_eq!(on("2026-03-31"), Some(NotBalanceChecked));
        assert_eq!(on("2026-01-04"), None);
        assert_eq!(on("2026-04-01"), None);
    }

    #[test]
    fn a_gap_between_two_statements_stays_a_gap() {
        use Firmness::BalanceChecked;
        let rows = [
            row(
                "1234567890",
                "2026-01-01",
                "2026-01-31",
                BalanceChecked,
                "jan.pdf",
            ),
            row(
                "1234567890",
                "2026-03-01",
                "2026-03-31",
                BalanceChecked,
                "mar.pdf",
            ),
            row(
                "1234567890",
                "2026-02-01",
                "2026-01-15",
                BalanceChecked,
                "reversed.pdf",
            ),
        ];
        let m = merge_coverage(&rows, "1234567890");
        assert_eq!(m.len(), 2, "{m:?}");
        assert_eq!(m[0].to, d("2026-01-31"));
        assert_eq!(m[1].from, d("2026-03-01"));
        assert!(coverage_on(&m, d("2026-02-14")).is_none());
        assert!(m[0].contains(d("2026-01-31")) && !m[0].contains(d("2026-02-01")));
        // A single day.
        let one = [row(
            "1234567890",
            "2026-05-05",
            "2026-05-05",
            BalanceChecked,
            "x",
        )];
        assert_eq!(
            spans(&merge_coverage(&one, "1234567890")),
            [("2026-05-05".into(), "2026-05-05".into(), "balance_checked")]
        );
    }
}
