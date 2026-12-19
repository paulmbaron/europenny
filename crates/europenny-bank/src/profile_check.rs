//! What a profile reads from a file: rows, refusals, sums, labels, sample
//! rows, the running balance. What an import would do with them is the
//! dry run of `report.rs` (one run on a copy of the store). Writes
//! nothing.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::csv_import::{CsvRead, RefusedRow, parse_csv_lenient};
use crate::date::Date;
use crate::findings::masked_account;
use crate::model::ParsedRow;
use crate::model::TxKind;
use crate::probe::mask_numbers;
use crate::profile::Profile;
use crate::running::{RunningBalance, check_running_balance};
use crate::statement::CHECK_LISTED;

/// Rows shown as they were read, so the session can see the sign and the
/// decimals came out right.
const SAMPLE_ROWS: usize = 3;

/// From this many rows on, a file whose amounts all have one sign is
/// flagged.
const ONE_SIGN_ROWS: usize = 5;

/// Rows of one account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AccountCount {
    /// The account as shown: its name, else the end of its number.
    pub account: String,
    /// Rows on it.
    pub rows: usize,
}

/// One row as the profile read it (numbers masked).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SampleRow {
    /// Line in the file.
    pub line: u64,
    /// Booking date.
    pub date: Date,
    /// Signed amount in minor units; negative is money leaving.
    pub amount_minor: i64,
    /// Counterparty.
    pub payee: String,
    /// Purpose.
    pub purpose: Option<String>,
    /// The mapped kind.
    pub kind: TxKind,
    /// The bank's label.
    pub label: Option<String>,
    /// The row as it stands in the file (numbers masked), beside the
    /// values read from it.
    pub raw: String,
}

/// What [`check_profile`] found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProfileCheck {
    /// The profile's name.
    pub profile: String,
    /// What stops the file from being read at all; then nothing else is set.
    pub file_error: Option<String>,
    /// Rows read.
    pub rows_parsed: usize,
    /// Rows refused (the first [`CHECK_LISTED`]), with line and reason.
    pub refused: Vec<RefusedRow>,
    /// How many rows were refused.
    pub refused_count: usize,
    /// Earliest booking date.
    pub first_date: Option<Date>,
    /// Latest booking date.
    pub last_date: Option<Date>,
    /// Currency of the amounts.
    pub currency: String,
    /// Sum of the debits (negative), in minor units.
    pub debits_minor: i64,
    /// Number of debits.
    pub debits: usize,
    /// Sum of the credits, in minor units.
    pub credits_minor: i64,
    /// Number of credits.
    pub credits: usize,
    /// Labels in the kind column the profile does not map, with row counts.
    pub unmapped_labels: BTreeMap<String, usize>,
    /// The accounts in the file.
    pub accounts: Vec<AccountCount>,
    /// The first rows as read.
    pub sample: Vec<SampleRow>,
    /// The running-balance check, when the profile maps a balance column.
    pub running_balance: Option<RunningBalance>,
    /// Rows whose kind column is empty (only with a kind column).
    pub empty_kind_labels: usize,
    /// What looks wrong in the reading without stopping the import: every
    /// amount of one sign, empty kind labels, a balance column that does
    /// not parse, a column that looks like a status, a currency not in
    /// the table. They become notes of the dry run's report.
    pub notes: Vec<String>,
}

/// What the dates of a file say about the date format: notes, and the
/// lines dated after `today` (which refuse an import).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DateCheck {
    /// Notes: the dates are in no order, or span more than the rows make
    /// plausible, or lie in the future.
    pub notes: Vec<String>,
    /// Lines dated after `today`.
    pub future: Vec<u64>,
    /// An account's dates read with day and month swapped span at most 31
    /// days while the given reading spans more than 62, and every date
    /// stays valid swapped: days 1 to 12 of one month written month
    /// first. A profile is stored only with `date_order_confirmed`.
    pub swap_likely: bool,
}

/// Check the dates of a file's rows, per account, for a day and month
/// read the wrong way round (it passes the parser whenever every day is
/// 12 or lower). Rules: the dates of an account are neither
/// non-decreasing nor non-increasing in file order; or they span more
/// than 31 days per row (a month per row on average; from 3 rows); or a
/// date lies after `today`. A pure function on the rows.
pub fn date_check(rows: &[ParsedRow], today: Option<Date>) -> DateCheck {
    let mut out = DateCheck::default();
    let mut accounts: Vec<&str> = rows.iter().map(|r| r.account.as_str()).collect();
    accounts.sort_unstable();
    accounts.dedup();
    for account in accounts {
        let dates: Vec<Date> = rows
            .iter()
            .filter(|r| r.account == account)
            .map(|r| r.booking_date)
            .collect();
        // Only when a swap is possible (every day at most 12) and the
        // swapped reading is more plausible: an export that is simply
        // not sorted by booking date says nothing.
        let Some(swapped) = swapped_dates(&dates) else {
            continue;
        };
        let n = i64::try_from(dates.len()).unwrap_or(i64::MAX);
        let (span, swapped_span) = (span_of(&dates), span_of(&swapped));
        let much_shorter = swapped_span * 4 <= span;
        if !ordered(&dates) && (ordered(&swapped) || much_shorter) {
            out.notes.push(format!(
                "the dates of account {} are in no order in the file, but read with day and month swapped they are {}; check date_format (day and month swapped?)",
                crate::findings::masked_account(account),
                if ordered(&swapped) {
                    "in order".to_string()
                } else {
                    format!("within {swapped_span} days")
                }
            ));
        } else if ordered(&dates) && n >= 3 && span > 31 * n && much_shorter {
            out.notes.push(format!(
                "the {n} rows of account {} span {span} days, more than a month per row, but {swapped_span} days read with day and month swapped; check date_format (day and month swapped?)",
                crate::findings::masked_account(account)
            ));
        } else if swapped_span <= SWAP_SPAN && span > 2 * SWAP_SPAN {
            out.notes.push(format!(
                "the dates of account {} span {span} days, but {swapped_span} days read with day and month swapped (days 1 to 12 of one month written month first?); check date_format against the raw rows",
                crate::findings::masked_account(account)
            ));
        }
        if swapped_span <= SWAP_SPAN && span > 2 * SWAP_SPAN {
            out.swap_likely = true;
        }
    }
    // One day of slack: a booking dated tomorrow by the bank's clock is
    // no swapped date.
    if let Some(limit) = today.map(|t| t.add_days(1)) {
        out.future = rows
            .iter()
            .filter(|r| r.booking_date > limit)
            .map(|r| r.line)
            .collect();
        if let Some(first) = out.future.first() {
            out.notes.push(format!(
                "{} row(s) are dated after {limit}, first line {first}; check date_format (day and month swapped?); the import refuses them",
                out.future.len()
            ));
        }
    }
    out
}

/// The longest span (days) of one month's export read the right way.
const SWAP_SPAN: i64 = 31;

/// The dates read with day and month swapped, when every one of them can
/// be (every day at most 12); `None` otherwise.
fn swapped_dates(dates: &[Date]) -> Option<Vec<Date>> {
    dates
        .iter()
        .map(|d| {
            (d.day() <= 12)
                .then(|| Date::new(d.year(), d.day(), d.month()))
                .flatten()
        })
        .collect()
}

/// Non-decreasing or non-increasing in file order.
fn ordered(dates: &[Date]) -> bool {
    dates.windows(2).all(|w| w[0] <= w[1]) || dates.windows(2).all(|w| w[0] >= w[1])
}

/// Days from the earliest to the latest date.
fn span_of(dates: &[Date]) -> i64 {
    match (dates.iter().min(), dates.iter().max()) {
        (Some(a), Some(b)) => b.days_since(*a),
        _ => 0,
    }
}

/// What `profile` reads from `bytes`: see [`ProfileCheck`].
pub fn check_profile(bytes: &[u8], profile: &Profile) -> ProfileCheck {
    match parse_csv_lenient(bytes, profile) {
        Ok(read) => check_of_read(&read, profile),
        Err(e) => unread(profile, &mask_numbers(&e.to_string())),
    }
}

/// A check of a file the profile does not read at all.
pub(crate) fn unread(profile: &Profile, error: &str) -> ProfileCheck {
    let mut check = empty_check(profile);
    check.file_error = Some(error.to_string());
    check
}

fn empty_check(profile: &Profile) -> ProfileCheck {
    ProfileCheck {
        profile: profile.name.clone(),
        file_error: None,
        rows_parsed: 0,
        refused: Vec::new(),
        refused_count: 0,
        first_date: None,
        last_date: None,
        currency: profile.currency.clone(),
        debits_minor: 0,
        debits: 0,
        credits_minor: 0,
        credits: 0,
        unmapped_labels: BTreeMap::new(),
        accounts: Vec::new(),
        sample: Vec::new(),
        running_balance: None,
        empty_kind_labels: 0,
        notes: Vec::new(),
    }
}

/// [`check_profile`] of a file already read.
pub(crate) fn check_of_read(read: &CsvRead, profile: &Profile) -> ProfileCheck {
    let mut check = empty_check(profile);
    let rows = &read.rows;
    check.rows_parsed = rows.len();
    if crate::amount::currency_minor_digits(&profile.currency).is_none() {
        check.notes.push(format!(
            "the currency {} is not in europenny's table; one unit has {} minor digits as the profile says",
            profile.currency, profile.amount.minor_digits
        ));
    }
    if profile.status_column.is_none() {
        for column in &read.status_like {
            check.notes.push(format!(
                "the column {:?} has few distinct values, one of them in most rows: if it says whether a row is booked yet, map it as status_column with pending_values",
                column
            ));
        }
    }
    check.refused_count = read.refused.len();
    check.refused = read
        .refused
        .iter()
        .take(CHECK_LISTED)
        .map(|r| RefusedRow {
            line: r.line,
            reason: mask_numbers(&r.reason),
        })
        .collect();
    check.first_date = rows.iter().map(|r| r.booking_date).min();
    check.last_date = rows.iter().map(|r| r.booking_date).max();
    for r in rows {
        if r.amount_minor < 0 {
            check.debits_minor = check.debits_minor.saturating_add(r.amount_minor);
            check.debits += 1;
        } else {
            check.credits_minor = check.credits_minor.saturating_add(r.amount_minor);
            check.credits += 1;
        }
        if r.kind == TxKind::Other
            && let Some(label) = r.kind_raw.as_deref().filter(|l| !l.trim().is_empty())
        {
            *check
                .unmapped_labels
                .entry(label.trim().to_string())
                .or_default() += 1;
        }
    }
    let mut accounts: Vec<(String, Option<String>, usize)> = Vec::new();
    for r in rows {
        match accounts.iter_mut().find(|a| a.0 == r.account) {
            Some(a) => {
                a.2 += 1;
                if a.1.is_none() {
                    a.1.clone_from(&r.account_name);
                }
            }
            None => accounts.push((r.account.clone(), r.account_name.clone(), 1)),
        }
    }
    check.accounts = accounts
        .into_iter()
        .map(|(a, name, rows)| AccountCount {
            account: match name {
                Some(n) => format!("{n} ({})", masked_account(&a)),
                None => masked_account(&a),
            },
            rows,
        })
        .collect();
    check.sample = rows
        .iter()
        .take(SAMPLE_ROWS)
        .map(|r| SampleRow {
            line: r.line,
            date: r.booking_date,
            amount_minor: r.amount_minor,
            payee: mask_numbers(&r.payee),
            purpose: r.purpose.as_deref().map(mask_numbers),
            kind: r.kind,
            label: r.kind_raw.clone(),
            raw: mask_numbers(&r.raw),
        })
        .collect();
    if profile.columns.kind.is_some() {
        check.empty_kind_labels = rows.iter().filter(|r| r.kind_raw.is_none()).count();
        if check.empty_kind_labels > 0 {
            check.notes.push(format!(
                "{} row(s) have an empty kind column; they are stored as other",
                check.empty_kind_labels
            ));
        }
    }
    if rows.len() >= ONE_SIGN_ROWS && (check.debits == 0 || check.credits == 0) {
        check.notes.push(format!(
            "all {} rows are {}: check the amount column and the sign convention (positive_is_debit)",
            rows.len(),
            if check.credits == 0 { "debits" } else { "credits" }
        ));
    }
    if profile.columns.balance.is_some() {
        check.running_balance = check_running_balance(rows, profile.order);
        match &check.running_balance {
            Some(_) => {}
            None => check.notes.push(
                "the balance column is mapped but no row has a balance that parses".to_string(),
            ),
        }
    }
    check
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROFILE: &str = r#"
name = "musterbank-nord"
delimiter = ";"
skip_lines = 1
date_format = "dd.mm.yyyy"
currency = "EUR"
default_account = "DE00200000000099887766"
[amount]
decimal_separator = ","
thousands_separator = "."
[columns]
booking_date = "Buchungstag"
amount = "Umsatz"
payee = "Name"
purpose = "Zweck"
kind = "Art"
[kinds]
"Lastschrift" = "direct_debit"
"#;

    const FILE: &str = "Export Musterbank Nord\nBuchungstag;Name;Zweck;Art;Umsatz\n01.10.2026;Beispiel Fitness;Beitrag;Lastschrift;-49,90\n02.10.2026;Arbeitgeber Muster;Gehalt;Gutschrift;2.500,00\nSumme;;;;2.450,10\n";

    /// The dry run of `text` on `store` (an empty one without), today
    /// being 2026-11-30.
    fn dry(
        text: &str,
        profile: &Profile,
        store: Option<&crate::store::Store>,
    ) -> crate::report::CsvDryRun {
        crate::report::csv_dry_run(
            text.as_bytes(),
            profile,
            store,
            "x.csv",
            "2026-11-30T08:00:00Z",
            Date::parse_iso("2026-11-30").ok(),
            false,
        )
        .unwrap()
    }

    fn notes(d: &crate::report::CsvDryRun) -> Vec<String> {
        d.report
            .as_ref()
            .map(|r| r.notes.clone())
            .unwrap_or_default()
    }

    /// Verification round, items 3 and 4: sample rows show the raw cells;
    /// dates in no order, too wide a span or in the future are notes, and
    /// a future date fails the check (the outcome of the one run).
    #[test]
    fn dates_in_no_order_or_the_future_are_named() {
        let profile = Profile::from_toml_str(PROFILE).unwrap();
        // Read as dd.mm, 01.02 / 01.03 / 02.01 is in no order and spans
        // two months over three rows: day and month swapped.
        let swapped = "Export\nBuchungstag;Name;Zweck;Art;Umsatz\n02.01.2026;A;x;Karte;-1,00\n03.01.2026;B;x;Karte;-2,00\n01.02.2026;C;x;Karte;-3,00\n02.03.2026;D;x;Karte;-4,00\n02.12.2026;E;x;Karte;-5,00\n";
        let d = dry(swapped, &profile, None);
        let outcome = &d.report.as_ref().unwrap().outcome;
        assert_eq!(outcome.result, "would be refused");
        assert!(
            outcome.refusals[0].contains("dated after 2026-12-01"),
            "{outcome:?}"
        );
        assert!(!d.imports_cleanly());
        assert!(
            notes(&d)
                .iter()
                .any(|n| n.contains("dated after 2026-12-01"))
        );
        assert!(
            d.check.sample[0].raw.contains("02.01.2026;A;x;Karte;-1,00"),
            "{}",
            d.check.sample[0].raw
        );
        let unordered = "Export\nBuchungstag;Name;Zweck;Art;Umsatz\n01.02.2026;A;x;Karte;-1,00\n01.03.2026;B;x;Karte;-2,00\n02.01.2026;C;x;Karte;-3,00\n";
        let d = dry(unordered, &profile, None);
        assert!(
            notes(&d).iter().any(|n| n.contains("in no order")),
            "{:?}",
            notes(&d)
        );
        let rows = crate::parse_csv(unordered.as_bytes(), &profile).unwrap();
        let dc = date_check(&rows, None);
        assert_eq!((dc.notes.len(), dc.future.len()), (1, 0));
        let wide = "Export\nBuchungstag;Name;Zweck;Art;Umsatz\n01.01.2026;A;x;Karte;-1,00\n01.06.2026;B;x;Karte;-2,00\n01.12.2026;C;x;Karte;-3,00\n";
        let rows = crate::parse_csv(wide.as_bytes(), &profile).unwrap();
        assert!(date_check(&rows, None).notes[0].contains("more than a month per row"));
        // Follow-up round, item 1: an export simply not sorted by booking
        // date says nothing: days above 12 cannot be swapped, and where
        // they can, the swapped reading is no more plausible.
        for unsorted in [
            "15.10.2026;A;x;Karte;-1,00\n03.10.2026;B;x;Karte;-2,00\n28.10.2026;C;x;Karte;-3,00\n01.10.2026;D;x;Karte;-4,00\n",
            "05.10.2026;A;x;Karte;-1,00\n02.10.2026;B;x;Karte;-2,00\n09.10.2026;C;x;Karte;-3,00\n",
        ] {
            let text = format!("Export\nBuchungstag;Name;Zweck;Art;Umsatz\n{unsorted}");
            let d = dry(&text, &profile, None);
            assert!(
                notes(&d).iter().all(|n| !n.contains("swapped")),
                "{:?}",
                notes(&d)
            );
            assert!(!d.date_swap_likely);
        }
    }

    /// Review item 7: days 1 to 12 of one month written month first read
    /// as one day in each of twelve months, ordered and nothing in the
    /// future: a note, and the dry run says the swap is likely.
    #[test]
    fn twelve_days_written_month_first_are_named() {
        let profile = Profile::from_toml_str(PROFILE).unwrap();
        let mut text = String::from("Export\nBuchungstag;Name;Zweck;Art;Umsatz\n");
        for day in 1..=12 {
            // 10/01, 10/02, ... written month first, read as dd.mm.
            text.push_str(&format!("10.{day:02}.2025;A;x;Karte;-1,00\n"));
        }
        let rows = crate::parse_csv(text.as_bytes(), &profile).unwrap();
        let dc = date_check(&rows, None);
        assert!(dc.swap_likely);
        assert!(
            dc.notes
                .iter()
                .any(|n| n.contains("days 1 to 12 of one month written month first")),
            "{:?}",
            dc.notes
        );
        let d = dry(&text, &profile, None);
        assert!(d.date_swap_likely);
        // The import itself would store it: the note only.
        assert!(d.imports_cleanly());
        // Stored as a profile only once the session confirmed the order.
        let e = d.profile_refusal(&profile, "x.csv").unwrap();
        assert!(e.contains("date_order_confirmed = true"), "{e}");
        let mut confirmed = profile.clone();
        confirmed.date_order_confirmed = true;
        assert_eq!(d.profile_refusal(&confirmed, "x.csv"), None);
        // A file the import refuses is refused as a profile too.
        let d = dry(FILE, &profile, None);
        let e = d.profile_refusal(&profile, "x.csv").unwrap();
        assert!(
            e.contains(
                "the import would be refused: the profile does not read the file completely"
            ),
            "{e}"
        );
        // A real October, read the right way, is no swap.
        let october = "Export\nBuchungstag;Name;Zweck;Art;Umsatz\n01.10.2026;A;x;Karte;-1,00\n12.10.2026;B;x;Karte;-2,00\n";
        let rows = crate::parse_csv(october.as_bytes(), &profile).unwrap();
        assert!(!date_check(&rows, None).swap_likely);
    }

    #[test]
    fn dry_run_reports_counts_sums_labels_and_refusals() {
        let profile = Profile::from_toml_str(PROFILE).unwrap();
        let c = check_profile(FILE.as_bytes(), &profile);
        assert_eq!(c.file_error, None);
        assert_eq!(c.rows_parsed, 2);
        assert_eq!(c.refused_count, 1);
        assert_eq!(c.refused[0].line, 5);
        assert_eq!((c.debits, c.debits_minor), (1, -4_990));
        assert_eq!((c.credits, c.credits_minor), (1, 250_000));
        assert_eq!(c.unmapped_labels.get("Gutschrift"), Some(&1));
        assert_eq!(c.accounts[0].account, "ending 7766");
        assert_eq!(c.accounts[0].rows, 2);
        assert_eq!(c.first_date, Date::parse_iso("2026-10-01").ok());
        assert_eq!(c.sample[1].amount_minor, 250_000);
        let json = serde_json::to_string(&c).unwrap();
        assert!(!json.contains("99887766"), "{json}");
        // The dry run refuses the file for the refused row, in the words
        // of the import.
        let d = dry(FILE, &profile, None);
        assert!(!d.imports_cleanly());
        let outcome = &d.report.as_ref().unwrap().outcome;
        assert!(
            outcome.refusals[0].starts_with(
                "the profile does not read the file completely: 1 row(s) refused, first line 5"
            ),
            "{outcome:?}"
        );
    }

    const WITH_BALANCE: &str = "Export\nBuchungstag;Name;Zweck;Art;Umsatz;Saldo\n01.10.2026;A;x;Lastschrift;-10,00;90,00\n03.10.2026;B;x;;-20,00;70,00\n05.10.2026;C;x;Lastschrift;-5,00;65,00\n07.10.2026;D;x;Lastschrift;-5,00;60,00\n09.10.2026;E;x;Lastschrift;-1,00;58,00\n";

    #[test]
    fn notes_on_balance_sign_and_empty_labels() {
        let text = PROFILE.replace("kind = \"Art\"", "kind = \"Art\"\nbalance = \"Saldo\"");
        let no_order = Profile::from_toml_str(&text).unwrap();
        let d = dry(WITH_BALANCE, &no_order, None);
        assert!(d.imports_cleanly());
        assert_eq!(d.check.empty_kind_labels, 1);
        let n = notes(&d);
        assert!(n.iter().any(|n| n.contains("empty kind column")), "{n:?}");
        assert!(
            n.iter().any(|n| n.contains("all 5 rows are debits")),
            "{n:?}"
        );
        assert!(
            n.iter().any(|n| n.contains("declares no row order")),
            "{n:?}"
        );
        let ordered = Profile::from_toml_str(&format!("order = \"oldest_first\"\n{text}")).unwrap();
        let d = dry(WITH_BALANCE, &ordered, None);
        let rb = d.check.running_balance.clone().unwrap();
        assert_eq!(rb.break_count, 1);
        assert_eq!(rb.breaks[0].line, 7);
        assert_eq!(rb.breaks[0].difference_minor, -100);
        assert!(
            notes(&d)
                .iter()
                .any(|n| n.starts_with("running balance breaks at line 7")),
            "{:?}",
            notes(&d)
        );
    }

    #[test]
    fn a_wrong_profile_reports_the_file_error() {
        let profile = Profile::from_toml_str(&PROFILE.replace("\"Umsatz\"", "\"Betrag\"")).unwrap();
        let c = check_profile(FILE.as_bytes(), &profile);
        assert!(
            c.file_error.as_deref().unwrap_or("").contains("Betrag"),
            "{c:?}"
        );
        assert_eq!(c.rows_parsed, 0);
        let d = dry(FILE, &profile, None);
        assert!(!d.imports_cleanly());
        assert!(d.report.is_none());
    }

    #[test]
    fn with_a_store_it_counts_what_is_there() {
        let profile = Profile::from_toml_str(PROFILE).unwrap();
        let clean = FILE.replace("Summe;;;;2.450,10\n", "");
        let mut store = crate::store::Store::open_in_memory().unwrap();
        let d = dry(&clean, &profile, Some(&store));
        assert!(d.imports_cleanly());
        let a = &d.report.as_ref().unwrap().accounts[0];
        assert_eq!((a.already_stored, a.new), (0, 2));
        let rows = crate::parse_csv(clean.as_bytes(), &profile).unwrap();
        store.import(&rows[..1], "a.csv", "t").unwrap();
        let d = dry(&clean, &profile, Some(&store));
        let a = &d.report.as_ref().unwrap().accounts[0];
        assert_eq!((a.already_stored, a.new), (1, 1));
        // The same row with the name spelled otherwise is still the same
        // booking: counted under another form.
        let reworded = clean.replace("Beispiel Fitness", "BEISPIEL FITNESS");
        let d = dry(&reworded, &profile, Some(&store));
        let a = &d.report.as_ref().unwrap().accounts[0];
        assert_eq!(
            (a.stored_under_another_form.clone(), a.new),
            (crate::report::Field::Value(1), 1)
        );
        // The dry run wrote nothing.
        assert_eq!(store.count().unwrap(), 1);
    }
}
