//! A dry run of an import with a profile draft: what it would read from a
//! file, and what of it the store already holds. Writes nothing.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::csv_import::{RefusedRow, parse_csv_lenient};
use crate::date::Date;
use crate::error::Result;
use crate::findings::masked_account;
use crate::model::ParsedRow;
use crate::model::TxKind;
use crate::probe::mask_numbers;
use crate::profile::Profile;
use crate::running::{RunningBalance, check_running_balance};
use crate::statement::CHECK_LISTED;
use crate::store::{ImportPlan, Store};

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
    /// What an import would store; none without a store.
    pub store: Option<ImportPlan>,
    /// The first rows as read.
    pub sample: Vec<SampleRow>,
    /// The running-balance check, when the profile maps a balance column.
    pub running_balance: Option<RunningBalance>,
    /// Rows whose kind column is empty (only with a kind column).
    pub empty_kind_labels: usize,
    /// What looks wrong without stopping the import: every amount of one
    /// sign, empty kind labels, a running balance that does not fit.
    pub notes: Vec<String>,
    /// Accounts of the file that look like a stored account in another
    /// form (a suffix or a masked number): the import refuses them until
    /// the profile names the account as stored.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub account_problems: Vec<String>,
    /// Rows the profile's status column marks as pending: never stored.
    #[serde(skip_serializing_if = "crate::profile_check::is_zero")]
    pub pending_rows: usize,
    /// Rows dated after the day of the check: the import refuses them.
    #[serde(skip_serializing_if = "crate::profile_check::is_zero")]
    pub future_rows: usize,
    /// The file against the store over their common date range.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub overlaps: Vec<crate::store::Overlap>,
    /// The store is older than schema 3: the dry run matches by content
    /// only, so its count of new rows is an upper bound.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub older_store: bool,
}

pub(crate) fn is_zero(n: &usize) -> bool {
    *n == 0
}

impl ProfileCheck {
    /// True when an import with this profile would read the whole file:
    /// rows were read, none was refused and every account is clear.
    pub fn imports_cleanly(&self) -> bool {
        self.file_error.is_none()
            && self.rows_parsed > 0
            && self.refused_count == 0
            && self.account_problems.is_empty()
            && self.future_rows == 0
            && !self.overlaps.iter().any(crate::store::Overlap::disagrees)
    }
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
        let up = dates.windows(2).all(|w| w[0] <= w[1]);
        let down = dates.windows(2).all(|w| w[0] >= w[1]);
        if !up && !down {
            out.notes.push(format!(
                "the dates of account {} are in no order in the file; check date_format (day and month swapped?)",
                crate::findings::masked_account(account)
            ));
        }
        if let (Some(first), Some(last)) = (dates.iter().min(), dates.iter().max()) {
            let span = last.days_since(*first);
            let n = i64::try_from(dates.len()).unwrap_or(i64::MAX);
            if n >= 3 && span > 31 * n {
                out.notes.push(format!(
                    "the {n} rows of account {} span {span} days, more than a month per row; check date_format (day and month swapped?)",
                    crate::findings::masked_account(account)
                ));
            }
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

/// Run an import of `bytes` with `profile` dry: see [`ProfileCheck`]. With
/// a store, also how many rows it holds already and how many would be new.
pub fn check_profile(
    bytes: &[u8],
    profile: &Profile,
    store: Option<&Store>,
) -> Result<ProfileCheck> {
    check_profile_as_of(bytes, profile, store, None)
}

/// [`check_profile`] on the day `today`: a row dated after it is a note,
/// and the check does not pass (the import refuses it).
pub fn check_profile_as_of(
    bytes: &[u8],
    profile: &Profile,
    store: Option<&Store>,
    today: Option<Date>,
) -> Result<ProfileCheck> {
    let mut check = ProfileCheck {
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
        store: None,
        sample: Vec::new(),
        running_balance: None,
        empty_kind_labels: 0,
        notes: Vec::new(),
        account_problems: Vec::new(),
        future_rows: 0,
        pending_rows: 0,
        overlaps: Vec::new(),
        older_store: false,
    };
    let read = match parse_csv_lenient(bytes, profile) {
        Ok(r) => r,
        Err(e) => {
            check.file_error = Some(mask_numbers(&e.to_string()));
            return Ok(check);
        }
    };
    let rows = read.rows;
    check.rows_parsed = rows.len();
    let dates = date_check(&rows, today);
    check.notes.extend(dates.notes);
    check.future_rows = dates.future.len();
    if crate::amount::currency_minor_digits(&profile.currency).is_none() {
        check.notes.push(format!(
            "the currency {} is not in europenny's table; one unit has {} minor digits as the profile says",
            profile.currency, profile.amount.minor_digits
        ));
    }
    check.pending_rows = read.pending;
    if read.pending > 0 {
        check.notes.push(format!(
            "{} pending rows not stored; they arrive when booked",
            read.pending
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
    if read.accounts_filled > 0 {
        check.notes.push(format!(
            "{} row(s) have an empty account cell and take the one account the other rows name",
            read.accounts_filled
        ));
    }
    check.refused_count = read.refused.len();
    check.refused = read
        .refused
        .into_iter()
        .take(CHECK_LISTED)
        .map(|r| RefusedRow {
            line: r.line,
            reason: mask_numbers(&r.reason),
        })
        .collect();
    check.first_date = rows.iter().map(|r| r.booking_date).min();
    check.last_date = rows.iter().map(|r| r.booking_date).max();
    for r in &rows {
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
    for r in &rows {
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
        check.running_balance = check_running_balance(&rows, profile.order);
        match &check.running_balance {
            Some(rb) if !rb.consistent() => check.notes.push(rb.note.clone()),
            None => check.notes.push(
                "the balance column is mapped but no row has a balance that parses".to_string(),
            ),
            Some(_) => {}
        }
    }
    if let Some(store) = store {
        check.account_problems = store.account_problems(&rows)?;
        check.overlaps = store.overlaps(&rows)?;
        check.older_store = store.schema_version()? < crate::store::SCHEMA_VERSION;
        let plan = store.import_plan(&rows)?;
        if plan.another_form > 0 {
            check.notes.push(format!(
                "{} rows already in the store under another form (a changed id, a newly mapped bank id or a reworded label); they are not stored again",
                plan.another_form
            ));
        }
        if plan.held > 0 {
            check.notes.push(format!(
                "{} rows would be held, not stored: they fall into a balance-checked period and are none of its bookings, or are probably a booking stored from a statement",
                plan.held
            ));
        }
        check.store = Some(plan);
    }
    Ok(check)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROFILE: &str = r#"
name = "musterbank-nord"
delimiter = ";"
skip_lines = 1
date_format = "dd.mm.yyyy"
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

    /// Verification round, items 3 and 4: sample rows show the raw cells;
    /// dates in no order, too wide a span or in the future are notes, and
    /// a future date fails the check.
    #[test]
    fn dates_in_no_order_or_the_future_are_named() {
        let profile = Profile::from_toml_str(PROFILE).unwrap();
        // Read as dd.mm, 01.02 / 01.03 / 02.01 is in no order and spans
        // two months over three rows: day and month swapped.
        let swapped = "Export\nBuchungstag;Name;Zweck;Art;Umsatz\n02.01.2026;A;x;Karte;-1,00\n03.01.2026;B;x;Karte;-2,00\n01.02.2026;C;x;Karte;-3,00\n02.03.2026;D;x;Karte;-4,00\n02.12.2026;E;x;Karte;-5,00\n";
        let c = check_profile_as_of(
            swapped.as_bytes(),
            &profile,
            None,
            Date::parse_iso("2026-11-30").ok(),
        )
        .unwrap();
        assert_eq!(c.future_rows, 1);
        assert!(!c.imports_cleanly());
        assert!(c.notes.iter().any(|n| n.contains("dated after 2026-12-01")));
        assert!(
            c.sample[0].raw.contains("02.01.2026;A;x;Karte;-1,00"),
            "{}",
            c.sample[0].raw
        );
        let unordered = "Export\nBuchungstag;Name;Zweck;Art;Umsatz\n01.02.2026;A;x;Karte;-1,00\n01.03.2026;B;x;Karte;-2,00\n02.01.2026;C;x;Karte;-3,00\n";
        let c = check_profile(unordered.as_bytes(), &profile, None).unwrap();
        assert!(
            c.notes.iter().any(|n| n.contains("in no order")),
            "{:?}",
            c.notes
        );
        let rows = crate::parse_csv(unordered.as_bytes(), &profile).unwrap();
        let d = date_check(&rows, None);
        assert_eq!((d.notes.len(), d.future.len()), (1, 0));
        let wide = "Export\nBuchungstag;Name;Zweck;Art;Umsatz\n01.01.2026;A;x;Karte;-1,00\n01.02.2026;B;x;Karte;-2,00\n12.12.2026;C;x;Karte;-3,00\n";
        let rows = crate::parse_csv(wide.as_bytes(), &profile).unwrap();
        assert!(date_check(&rows, None).notes[0].contains("more than a month per row"));
    }

    #[test]
    fn dry_run_reports_counts_sums_labels_and_refusals() {
        let profile = Profile::from_toml_str(PROFILE).unwrap();
        let c = check_profile(FILE.as_bytes(), &profile, None).unwrap();
        assert_eq!(c.file_error, None);
        assert_eq!(c.rows_parsed, 2);
        assert_eq!(c.refused_count, 1);
        assert_eq!(c.refused[0].line, 5);
        assert!(!c.imports_cleanly());
        assert_eq!((c.debits, c.debits_minor), (1, -4_990));
        assert_eq!((c.credits, c.credits_minor), (1, 250_000));
        assert_eq!(c.unmapped_labels.get("Gutschrift"), Some(&1));
        assert_eq!(c.accounts[0].account, "ending 7766");
        assert_eq!(c.accounts[0].rows, 2);
        assert_eq!(c.first_date, Date::parse_iso("2026-10-01").ok());
        assert_eq!(c.sample[1].amount_minor, 250_000);
        assert!(c.store.is_none());
        let json = serde_json::to_string(&c).unwrap();
        assert!(!json.contains("99887766"), "{json}");
    }

    const WITH_BALANCE: &str = "Export\nBuchungstag;Name;Zweck;Art;Umsatz;Saldo\n01.10.2026;A;x;Lastschrift;-10,00;90,00\n03.10.2026;B;x;;-20,00;70,00\n05.10.2026;C;x;Lastschrift;-5,00;65,00\n07.10.2026;D;x;Lastschrift;-5,00;60,00\n09.10.2026;E;x;Lastschrift;-1,00;58,00\n";

    #[test]
    fn notes_on_balance_sign_and_empty_labels() {
        let text = PROFILE.replace("kind = \"Art\"", "kind = \"Art\"\nbalance = \"Saldo\"");
        let no_order = Profile::from_toml_str(&text).unwrap();
        let c = check_profile(WITH_BALANCE.as_bytes(), &no_order, None).unwrap();
        assert!(c.imports_cleanly());
        assert_eq!(c.empty_kind_labels, 1);
        assert!(
            c.notes.iter().any(|n| n.contains("empty kind column")),
            "{:?}",
            c.notes
        );
        assert!(
            c.notes.iter().any(|n| n.contains("all 5 rows are debits")),
            "{:?}",
            c.notes
        );
        assert!(
            c.notes.iter().any(|n| n.contains("declares no row order")),
            "{:?}",
            c.notes
        );
        let ordered = Profile::from_toml_str(&format!("order = \"oldest_first\"\n{text}")).unwrap();
        let c = check_profile(WITH_BALANCE.as_bytes(), &ordered, None).unwrap();
        let rb = c.running_balance.unwrap();
        assert_eq!(rb.break_count, 1);
        assert_eq!(rb.breaks[0].line, 7);
        assert_eq!(rb.breaks[0].difference_minor, -100);
        assert!(
            c.notes
                .iter()
                .any(|n| n.starts_with("running balance breaks at line 7")),
            "{:?}",
            c.notes
        );
    }

    #[test]
    fn a_wrong_profile_reports_the_file_error() {
        let profile = Profile::from_toml_str(&PROFILE.replace("\"Umsatz\"", "\"Betrag\"")).unwrap();
        let c = check_profile(FILE.as_bytes(), &profile, None).unwrap();
        assert!(
            c.file_error.as_deref().unwrap_or("").contains("Betrag"),
            "{c:?}"
        );
        assert_eq!(c.rows_parsed, 0);
        assert!(!c.imports_cleanly());
    }

    #[test]
    fn with_a_store_it_counts_what_is_there() {
        let profile = Profile::from_toml_str(PROFILE).unwrap();
        let clean = FILE.replace("Summe;;;;2.450,10\n", "");
        let mut store = Store::open_in_memory().unwrap();
        let c = check_profile(clean.as_bytes(), &profile, Some(&store)).unwrap();
        assert!(c.imports_cleanly());
        assert_eq!(
            c.store,
            Some(ImportPlan {
                already_stored: 0,
                another_form: 0,
                from_statements: 0,
                new: 2,
                held: 0
            })
        );
        let rows = crate::parse_csv(clean.as_bytes(), &profile).unwrap();
        store.import(&rows[..1], "a.csv", "t").unwrap();
        let c = check_profile(clean.as_bytes(), &profile, Some(&store)).unwrap();
        assert_eq!(c.store.map(|p| (p.already_stored, p.new)), Some((1, 1)));
        // The same row with the name spelled otherwise is still the same
        // booking: counted under another form, with a note.
        let reworded = clean.replace("Beispiel Fitness", "BEISPIEL FITNESS");
        let c = check_profile(reworded.as_bytes(), &profile, Some(&store)).unwrap();
        let plan = c.store.unwrap();
        assert_eq!((plan.another_form, plan.new), (1, 1), "{:?}", c.notes);
        assert!(
            c.notes
                .iter()
                .any(|n| n.contains("1 rows already in the store under another form"))
        );
        // The dry run wrote nothing.
        assert_eq!(store.count().unwrap(), 1);
    }
}
