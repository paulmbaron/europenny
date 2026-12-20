//! The one import report of every source (`docs/MONEY.md`): a CSV export
//! read through a profile and a booking list read from a statement give
//! the same fields in the same order with the same wording, in text and in
//! JSON, built by [`render_report`] from one [`SourceReport`]. A field that
//! does not apply to a source is present and says "not applicable", so
//! that two reports compare line by line. A dry run (`profile_check`,
//! `bookings_check`) is the real import or write run on a copy of the
//! store in memory, and gives the same report under the heading "dry
//! run"; its last field, the outcome, says "would be stored" or "would
//! be refused" with every refusal of the real run, word for word.

use std::fmt::Write as _;

use serde::{Serialize, Serializer};

use crate::csv_import::{CsvRead, parse_csv_lenient};
use crate::date::Date;
use crate::error::Result;
use crate::findings::masked_account;
use crate::probe::mask_numbers;
use crate::profile::Profile;
use crate::profile_check::{ProfileCheck, check_of_read, unread};
use crate::statement::StatementDraft;
use crate::statement::{BookingCandidate, StatementCheck};
use crate::store::{ImportReport, Overlap, SCHEMA_VERSION, StatementWritten, Store};

/// The words of a field that does not apply to a source.
pub const NOT_APPLICABLE: &str = "not applicable";

/// Stored bookings a report names when a source lacks them.
pub const LACKS_SHOWN: usize = 5;

/// A field of the report: a value, or "not applicable" for a source it
/// does not fit (in JSON the string "not applicable").
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Field<T> {
    /// The value.
    Value(T),
    /// The field does not apply to this source.
    NotApplicable,
}

impl<T: Serialize> Serialize for Field<T> {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            Field::Value(v) => v.serialize(s),
            Field::NotApplicable => s.serialize_str(NOT_APPLICABLE),
        }
    }
}

impl Field<usize> {
    fn text(&self) -> String {
        match self {
            Field::Value(n) => n.to_string(),
            Field::NotApplicable => NOT_APPLICABLE.to_string(),
        }
    }
}

/// Where the report's bookings came from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReportSource {
    /// `csv` or `statement`.
    pub kind: String,
    /// The file: the export, or the statement's source file.
    pub file: String,
    /// The file's SHA-256, or "unknown" when it could not be read.
    pub sha256: String,
    /// `profile <name>` or `statement <from> to <to>`.
    pub read_with: String,
}

/// Rows held, of one reason class.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HeldCount {
    /// `redate`, `statement` or `statement_booking`
    /// ([`crate::store::held_class`]).
    pub class: String,
    /// How many.
    pub rows: usize,
}

/// One account of the source.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AccountReport {
    /// The account, masked.
    pub account: String,
    /// Rows or lines read.
    pub read: usize,
    /// Rows the profile could not read.
    pub refused: Field<usize>,
    /// Rows marked as not yet booked: never stored.
    pub pending_not_stored: Field<usize>,
    /// Rows or lines that are a stored booking.
    pub already_stored: usize,
    /// Rows that are a stored booking under another form (another id,
    /// a bank id now mapped, a reworded label).
    pub stored_under_another_form: Field<usize>,
    /// Rows that are a booking stored from a statement.
    pub stored_from_a_statement: Field<usize>,
    /// Rows or lines stored (in a dry run: that would be).
    pub new: usize,
    /// Rows held for the person, by reason class.
    pub held: Field<Vec<HeldCount>>,
    /// Of the new rows, those dated inside a range already imported.
    pub late_bookings: Field<usize>,
}

/// A date range.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct DateRange {
    /// First day.
    pub from: Date,
    /// Last day.
    pub to: Date,
}

/// The import report of one source, in the order of `docs/MONEY.md`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SourceReport {
    /// A dry run: nothing was written.
    pub dry_run: bool,
    /// The file, its hash, and the profile or statement it was read with.
    pub source: ReportSource,
    /// Per account of the source.
    pub accounts: Vec<AccountReport>,
    /// The source's first and last booking date (a statement: its period).
    pub date_range: Option<DateRange>,
    /// Per account, the file against the stored bookings over their
    /// common range.
    pub overlap: Field<Vec<String>>,
    /// Stored bookings of the source's own range it does not have: a
    /// count per account and up to [`LACKS_SHOWN`] named.
    pub file_lacks: Field<Vec<String>>,
    /// Stored bookings that may be an earlier pending form of one the
    /// source confirms, or a second real payment: a lead.
    pub possible_twins: Field<Vec<String>>,
    /// The coverage recorded for the period (in a dry run: that would be).
    pub firmness: Vec<String>,
    /// Everything else, one line each.
    pub notes: Vec<String>,
    /// Stored, or nothing stored with every refusal; in a dry run "would
    /// be stored" or "would be refused".
    pub outcome: Outcome,
}

impl SourceReport {
    /// Add a refusal the caller raises itself (a statement's source file
    /// missing or still in the inbox): the outcome turns to refused.
    pub fn add_refusal(&mut self, reason: String) {
        let mut refusals = std::mem::take(&mut self.outcome.refusals);
        refusals.push(reason);
        self.outcome = Outcome::of(self.dry_run, refusals);
    }
}

/// The last field of the report.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Outcome {
    /// `stored`, `nothing stored`, `would be stored` or `would be refused`.
    pub result: String,
    /// Every refusal, in the words of the real run.
    pub refusals: Vec<String>,
}

impl Outcome {
    /// The outcome of a run with these refusals.
    pub fn of(dry_run: bool, refusals: Vec<String>) -> Outcome {
        let result = match (dry_run, refusals.is_empty()) {
            (false, true) => "stored",
            (false, false) => "nothing stored",
            (true, true) => "would be stored",
            (true, false) => "would be refused",
        };
        Outcome {
            result: result.to_string(),
            refusals,
        }
    }

    /// Nothing refuses it.
    pub fn stores(&self) -> bool {
        self.refusals.is_empty()
    }
}

/// Why an import refuses a file the profile does not read completely,
/// in the same words for the import and its dry run; none when every
/// row reads.
pub fn read_refusal(read: &CsvRead) -> Option<String> {
    let first = read.refused.first()?;
    Some(format!(
        "the profile does not read the file completely: {} row(s) refused, first line {}: {}; run profile_check",
        read.refused.len(),
        first.line,
        mask_numbers(&first.reason)
    ))
}

/// What the read of a CSV export adds to an import's own counts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReadCounts {
    /// Rows the profile could not read.
    pub refused: usize,
    /// Rows marked as pending.
    pub pending: usize,
    /// The currency of the rows read, for the amounts of the notes.
    pub currency: String,
}

impl ReadCounts {
    /// The counts of a lenient read.
    pub fn of(read: &CsvRead) -> ReadCounts {
        ReadCounts {
            refused: read.refused.len(),
            pending: read.pending,
            currency: read
                .rows
                .first()
                .map(|r| r.currency.clone())
                .unwrap_or_default(),
        }
    }
}

/// Unread rows (refused or pending) go to the file's one account; with
/// several accounts, or none read, to a line of their own.
const NO_ACCOUNT: &str = "rows without a known account";

/// The report of a CSV import (or of a dry run of one).
pub fn csv_report(
    r: &ImportReport,
    read: ReadCounts,
    sha256: &str,
    profile: &str,
    dry_run: bool,
) -> SourceReport {
    let mut accounts: Vec<AccountReport> = r
        .accounts
        .iter()
        .map(|t| AccountReport {
            account: t.account_shown.clone(),
            read: t.read,
            refused: Field::Value(0),
            pending_not_stored: Field::Value(0),
            already_stored: t.already_stored,
            stored_under_another_form: Field::Value(t.another_form),
            stored_from_a_statement: Field::Value(t.from_statements),
            new: t.new,
            held: Field::Value(
                t.held
                    .iter()
                    .map(|(class, rows)| HeldCount {
                        class: class.clone(),
                        rows: *rows,
                    })
                    .collect(),
            ),
            late_bookings: Field::Value(t.late),
        })
        .collect();
    if read.refused + read.pending > 0 {
        if accounts.len() != 1 {
            accounts.push(AccountReport {
                account: NO_ACCOUNT.to_string(),
                read: 0,
                refused: Field::Value(0),
                pending_not_stored: Field::Value(0),
                already_stored: 0,
                stored_under_another_form: Field::Value(0),
                stored_from_a_statement: Field::Value(0),
                new: 0,
                held: Field::Value(Vec::new()),
                late_bookings: Field::Value(0),
            });
        }
        if let Some(a) = accounts.last_mut() {
            a.refused = Field::Value(read.refused);
            a.pending_not_stored = Field::Value(read.pending);
        }
    }
    let lacks = r
        .overlaps
        .iter()
        .filter(|o| o.missing > 0)
        .map(|o| {
            format!(
                "account {}: {}: {}",
                o.account,
                stored_count(o.missing),
                o.missing_shown.join("; ")
            )
        })
        .collect();
    let mut notes = Vec::new();
    if r.retired_not_stored > 0 {
        notes.push(format!(
            "{} rows are bookings the person retired: counted as already stored, not stored again",
            r.retired_not_stored
        ));
    }
    if !r.unknown_kinds.is_empty() {
        let list: Vec<String> = r
            .unknown_kinds
            .iter()
            .map(|(l, n)| format!("{:?} {n}", mask_numbers(l)))
            .collect();
        notes.push(format!(
            "kind labels not mapped (stored as other; add them to the profile's [kinds]): {}",
            list.join(", ")
        ));
    }
    if r.kinds_mapped > 0 {
        notes.push(format!(
            "stored rows given their kind by the profile: {}",
            r.kinds_mapped
        ));
    }
    if r.accounts_filled > 0 {
        notes.push(format!(
            "{} rows had an empty account cell and took the one account the file names",
            r.accounts_filled
        ));
    }
    notes.extend(r.pairing_notes.iter().cloned());
    notes.extend(r.date_notes.iter().cloned());
    notes.extend(r.anchor_notes.iter().cloned());
    for x in &r.held {
        notes.push(format!(
            "held, line {}, {} {}: {}",
            x.line,
            x.date,
            crate::amount::format_amount(x.amount_minor, &x.currency),
            x.reason
        ));
    }
    if !r.held.is_empty() {
        notes.push("held rows are kept, not stored; bank_status and `europenny bank status` list them, and accepting one is the person's own command, `europenny bank accept-held <id>`, not a session's".to_string());
    }
    if let Some(rb) = &r.running_balance {
        notes.push(rb.note.clone());
        for b in &rb.breaks {
            notes.push(format!(
                "line {} ({}): expected {}, printed {}, difference {}",
                b.line,
                b.date,
                crate::amount::format_amount(b.expected_minor, &read.currency),
                crate::amount::format_amount(b.found_minor, &read.currency),
                crate::amount::format_amount(b.difference_minor, &read.currency)
            ));
        }
        if rb.break_count > rb.breaks.len() {
            notes.push(format!(
                "and {} more breaks",
                rb.break_count - rb.breaks.len()
            ));
        }
    }
    if r.mismatch_accepted {
        for o in r.overlaps.iter().filter(|o| o.disagrees()) {
            notes.push(format!("accepted by the person: {}", o.sentence()));
            notes.push(format!(
                "check for twins: retire the one that is wrong; stored bookings without a matching row: {}",
                o.missing_ids
                    .iter()
                    .map(|id| crate::ids::mark(id))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    SourceReport {
        dry_run,
        source: ReportSource {
            kind: "csv".to_string(),
            file: r.source_file.clone(),
            sha256: sha256.to_string(),
            read_with: format!("profile {profile}"),
        },
        accounts,
        date_range: match (r.first_date, r.last_date) {
            (Some(from), Some(to)) => Some(DateRange { from, to }),
            _ => None,
        },
        overlap: Field::Value(r.overlaps.iter().map(Overlap::comparison).collect()),
        file_lacks: Field::Value(lacks),
        possible_twins: Field::Value(r.twins.iter().map(|t| t.sentence()).collect()),
        firmness: r.firmness.clone(),
        notes,
        outcome: Outcome::of(dry_run, r.refusals.clone()),
    }
}

/// A dry run of a CSV import: what the profile read, and the report of
/// the very import run on a copy of the store (none when the profile does
/// not read the file at all).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CsvDryRun {
    /// What the profile read.
    pub check: ProfileCheck,
    /// The import report, under "dry run".
    pub report: Option<SourceReport>,
    /// The dates read with day and month swapped are far more plausible
    /// (a profile is stored only with `date_order_confirmed`).
    pub date_swap_likely: bool,
}

impl CsvDryRun {
    /// Why `profile` is not stored (by `profile_write` or
    /// `profile-install`) after this dry run on `file`, its sample: the
    /// import would not store the file, or the dates read with day and
    /// month swapped are far more plausible and the profile does not
    /// carry `date_order_confirmed = true`. None when it may be stored.
    pub fn profile_refusal(&self, profile: &Profile, file: &str) -> Option<String> {
        if let Some(e) = &self.check.file_error {
            return Some(format!(
                "on {file} it reads nothing ({e}); run profile_check and fix it"
            ));
        }
        if self.check.rows_parsed == 0 {
            return Some(format!(
                "on {file} it reads no row; run profile_check and fix it"
            ));
        }
        if let Some(r) = &self.report
            && !r.outcome.stores()
        {
            return Some(format!(
                "on {file} the import would be refused: {}; run profile_check and fix it",
                r.outcome.refusals.join("; ")
            ));
        }
        if self.date_swap_likely && !profile.date_order_confirmed {
            return Some(format!(
                "on {file} the dates read with day and month swapped span at most 31 days, as read more than 62 (days 1 to 12 of one month written month first?): look at the raw rows profile_check shows; fix date_format, or, when the order is right, add date_order_confirmed = true"
            ));
        }
        None
    }

    /// The import would store the file: it was read, has rows, and
    /// nothing refuses it.
    pub fn imports_cleanly(&self) -> bool {
        self.check.rows_parsed > 0 && self.report.as_ref().is_some_and(|r| r.outcome.stores())
    }
}

/// The dry run of a CSV import: the import runs on a copy of `store` in
/// memory (on an empty store without one) and is thrown away; its report
/// says what the real import would do, refusals included. A store over
/// [`crate::store::DRY_RUN_COPY_LIMIT`] is not copied unless
/// `allow_large`.
pub fn csv_dry_run(
    bytes: &[u8],
    profile: &Profile,
    store: Option<&Store>,
    file: &str,
    now: &str,
    today: Option<Date>,
    allow_large: bool,
) -> Result<CsvDryRun> {
    let read = match parse_csv_lenient(bytes, profile) {
        Ok(r) => r,
        Err(e) => {
            return Ok(CsvDryRun {
                check: unread(profile, &mask_numbers(&e.to_string())),
                report: None,
                date_swap_likely: false,
            });
        }
    };
    let check = check_of_read(&read, profile);
    let sha = sha256_hex(bytes);
    let empty;
    let store = match store {
        Some(s) => s,
        None => {
            empty = Store::open_in_memory()?;
            &empty
        }
    };
    let r = store.dry_run_read(
        &crate::store::ReadImport {
            read: &read,
            file,
            sha256: &sha,
            profile,
            now,
            today,
            accept_mismatch: false,
        },
        allow_large,
    )?;
    let mut report = csv_report(&r, ReadCounts::of(&read), &sha, &profile.name, true);
    report.notes.extend(check.notes.iter().cloned());
    let version = store.schema_version()?;
    if version < SCHEMA_VERSION {
        report.notes.push(older_store_note(version));
    }
    Ok(CsvDryRun {
        check,
        report: Some(report),
        date_swap_likely: r.date_swap_likely,
    })
}

/// The note of a dry run on a store at an older schema.
fn older_store_note(version: i64) -> String {
    format!(
        "the store is at schema {version}: the real run upgrades it first and keeps a backup copy; this dry run upgraded a copy in memory, so its counts are exact"
    )
}

/// A dry run of a statement's booking list: the check, and the report of
/// the very write run on a copy of the store.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StatementDryRun {
    /// The statement check on the copy.
    pub check: StatementCheck,
    /// The report, under "dry run".
    pub report: SourceReport,
}

/// The dry run of a statement's booking list: [`Store::write_statement`]
/// runs on a copy of `store` in memory (an empty one without a store) and
/// is thrown away. A write the real run would refuse comes back as the
/// outcome "would be refused", with its text.
pub fn statement_dry_run(
    draft: &StatementDraft,
    store: Option<&Store>,
    file: &str,
    sha256: Option<&str>,
    now: &str,
    allow_large: bool,
) -> Result<StatementDryRun> {
    let empty;
    let store = match store {
        Some(s) => s,
        None => {
            empty = Store::open_in_memory()?;
            &empty
        }
    };
    let (check, written) = store.dry_run_statement(draft, sha256, now, allow_large)?;
    let mut report = match &written {
        Ok(w) => statement_report(w, file, sha256, true),
        Err(e) => {
            let mut r = statement_check_report(&check, file, sha256, true);
            // The real refusal joins the check's errors; each is listed.
            let refusals = if check.errors.is_empty() {
                vec![e.clone()]
            } else {
                check.errors.clone()
            };
            r.outcome = Outcome::of(true, refusals);
            r
        }
    };
    let version = store.schema_version()?;
    if version < SCHEMA_VERSION {
        report.notes.push(older_store_note(version));
    }
    Ok(StatementDryRun { check, report })
}

/// One line for the run log of a CSV import, the same from the command
/// line and from a session.
pub fn import_log_detail(r: &ImportReport) -> String {
    let mut s = format!(
        "{} rows read, {} new, {} already there",
        r.rows_read, r.imported, r.skipped_duplicates
    );
    if r.from_statements > 0 {
        let _ = write!(s, " ({} from statements)", r.from_statements);
    }
    if r.retired_not_stored > 0 {
        let _ = write!(s, ", {} retired, not stored", r.retired_not_stored);
    }
    if r.another_form > 0 {
        let _ = write!(
            s,
            ", {} already in the store under another form",
            r.another_form
        );
    }
    if !r.held.is_empty() {
        let _ = write!(s, ", {} held", r.held.len());
    }
    if r.late_rows > 0 {
        let _ = write!(s, ", {} late in an imported range", r.late_rows);
    }
    if r.missing_in_file > 0 {
        let _ = write!(
            s,
            ", the file lacks {} of its range",
            stored_count(r.missing_in_file)
        );
    }
    if r.mismatch_accepted {
        s.push_str(
            ", the person accepted that file and store read an overlapping range differently (--accept-mismatch)",
        );
    }
    s
}

/// The report of a statement's booking list that was written (in a dry
/// run: on the copy).
pub fn statement_report(
    w: &StatementWritten,
    file: &str,
    sha256: Option<&str>,
    dry_run: bool,
) -> SourceReport {
    let mut r = statement_report_of(
        &w.check,
        Some((w.imported, w.already_stored)),
        file,
        sha256,
        dry_run,
    );
    if !w.firmness.is_empty() {
        r.firmness = w.firmness.clone();
    }
    r
}

/// The report of a statement's booking list from its check alone (the
/// write did not run); the outcome is set by the caller.
pub fn statement_check_report(
    c: &StatementCheck,
    file: &str,
    sha256: Option<&str>,
    dry_run: bool,
) -> SourceReport {
    statement_report_of(c, None, file, sha256, dry_run)
}

fn statement_report_of(
    c: &StatementCheck,
    written: Option<(usize, usize)>,
    file: &str,
    sha256: Option<&str>,
    dry_run: bool,
) -> SourceReport {
    let (new, already) = written.unwrap_or((c.new_count, c.already_stored_count));
    let account = masked_account(&c.account);
    let lacks = if c.not_on_statement_count == 0 {
        Vec::new()
    } else {
        vec![format!(
            "account {account}: {}: {}",
            stored_count(c.not_on_statement_count),
            c.not_on_statement
                .iter()
                .take(LACKS_SHOWN)
                .map(|k| candidate_shown(k, &c.currency))
                .collect::<Vec<_>>()
                .join("; ")
        )]
    };
    let mut notes = Vec::new();
    if !c.account_note.is_empty() {
        notes.push(format!("account: {}", c.account_note));
    }
    notes.extend(c.warnings.iter().cloned());
    // Without the store: what the statement alone shows. A written
    // statement reports what the store proves after it.
    let firmness = if c.balance_checked() {
        "proven"
    } else {
        "unproven"
    };
    SourceReport {
        dry_run,
        source: ReportSource {
            kind: "statement".to_string(),
            file: file.to_string(),
            sha256: sha256.unwrap_or("unknown").to_string(),
            read_with: format!("statement {} to {}", c.from, c.to),
        },
        accounts: vec![AccountReport {
            account: account.clone(),
            read: c.bookings,
            refused: Field::NotApplicable,
            pending_not_stored: Field::NotApplicable,
            already_stored: already,
            stored_under_another_form: Field::NotApplicable,
            stored_from_a_statement: Field::NotApplicable,
            new,
            held: Field::NotApplicable,
            late_bookings: Field::NotApplicable,
        }],
        date_range: Some(DateRange {
            from: c.from,
            to: c.to,
        }),
        overlap: Field::NotApplicable,
        file_lacks: Field::Value(lacks),
        possible_twins: Field::NotApplicable,
        firmness: vec![format!(
            "{firmness}, account {account}, {} to {}",
            c.from, c.to
        )],
        notes,
        outcome: Outcome::of(dry_run, c.errors.clone()),
    }
}

/// `1 stored booking` or `N stored bookings`.
fn stored_count(n: usize) -> String {
    if n == 1 {
        "1 stored booking".to_string()
    } else {
        format!("{n} stored bookings")
    }
}

/// A stored booking as the report names it: id, date, amount, payee
/// (masked), as the CSV path names one.
fn candidate_shown(k: &BookingCandidate, currency: &str) -> String {
    format!(
        "{} ({}, {}, {})",
        k.id,
        k.date,
        crate::amount::format_amount(k.amount_minor, currency),
        k.counterparty
    )
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// One line: no line breaks.
fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A field of lines: "not applicable", `empty` when it has none, else
/// its name (with the count when `counted`) and one indented line each.
fn list_field(s: &mut String, name: &str, f: &Field<Vec<String>>, empty: &str, counted: bool) {
    match f {
        Field::NotApplicable => {
            let _ = writeln!(s, "{name}: {NOT_APPLICABLE}");
        }
        Field::Value(v) if v.is_empty() => {
            let _ = writeln!(s, "{name}: {empty}");
        }
        Field::Value(v) => {
            if counted {
                let _ = writeln!(s, "{name}: {}", v.len());
            } else {
                let _ = writeln!(s, "{name}:");
            }
            for x in v {
                let _ = writeln!(s, "  {}", one_line(x));
            }
        }
    }
}

/// The report as text, the same for every source and for a dry run
/// (which says so in its first line).
pub fn render_report(r: &SourceReport) -> String {
    let mut s = String::new();
    s.push_str(if r.dry_run {
        "dry run: nothing was written\n"
    } else if r.outcome.stores() {
        "import: written to the store\n"
    } else {
        "import: nothing was written\n"
    });
    let _ = writeln!(
        s,
        "source: {} {}, sha256 {}, {}",
        r.source.kind,
        one_line(&r.source.file),
        r.source.sha256.get(..12).unwrap_or(&r.source.sha256),
        one_line(&r.source.read_with)
    );
    for a in &r.accounts {
        let held = match &a.held {
            Field::NotApplicable => NOT_APPLICABLE.to_string(),
            Field::Value(h) => {
                let n: usize = h.iter().map(|x| x.rows).sum();
                if h.is_empty() {
                    n.to_string()
                } else {
                    let classes: Vec<String> = h
                        .iter()
                        .map(|x| format!("{} {}", x.class, x.rows))
                        .collect();
                    format!("{n} ({})", classes.join(", "))
                }
            }
        };
        let _ = writeln!(
            s,
            "account {}: read {}, refused {}, pending not stored {}, already stored {}, stored under another form {}, stored from a statement {}, new {}, held {}, late bookings {}",
            one_line(&a.account),
            a.read,
            a.refused.text(),
            a.pending_not_stored.text(),
            a.already_stored,
            a.stored_under_another_form.text(),
            a.stored_from_a_statement.text(),
            a.new,
            held,
            a.late_bookings.text()
        );
    }
    match r.date_range {
        Some(d) => {
            let _ = writeln!(s, "date range: {} to {}", d.from, d.to);
        }
        None => s.push_str("date range: none\n"),
    }
    list_field(&mut s, "overlap", &r.overlap, "none", false);
    list_field(&mut s, "file lacks", &r.file_lacks, "nothing", false);
    list_field(&mut s, "possible twins", &r.possible_twins, "none", true);
    list_field(
        &mut s,
        "firmness",
        &Field::Value(r.firmness.clone()),
        "nothing recorded",
        false,
    );
    list_field(
        &mut s,
        "notes",
        &Field::Value(r.notes.clone()),
        "none",
        false,
    );
    if r.outcome.refusals.is_empty() {
        let _ = writeln!(s, "outcome: {}", r.outcome.result);
    } else {
        let _ = writeln!(s, "outcome: {}:", r.outcome.result);
        for x in &r.outcome.refusals {
            let _ = writeln!(s, "  {}", one_line(x));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_that_does_not_apply_says_so() {
        let na: Field<usize> = Field::NotApplicable;
        assert_eq!(serde_json::to_string(&na).unwrap(), "\"not applicable\"");
        assert_eq!(serde_json::to_string(&Field::Value(3usize)).unwrap(), "3");
        assert_eq!(na.text(), "not applicable");
        let mut s = String::new();
        list_field(&mut s, "overlap", &Field::NotApplicable, "none", false);
        list_field(
            &mut s,
            "file lacks",
            &Field::Value(Vec::new()),
            "nothing",
            false,
        );
        list_field(
            &mut s,
            "notes",
            &Field::Value(vec!["a\nb".to_string()]),
            "none",
            false,
        );
        list_field(
            &mut s,
            "possible twins",
            &Field::Value(vec!["x".to_string()]),
            "none",
            true,
        );
        assert_eq!(
            s,
            "overlap: not applicable\nfile lacks: nothing\nnotes:\n  a b\npossible twins: 1\n  x\n"
        );
        assert_eq!(stored_count(1), "1 stored booking");
        assert_eq!(stored_count(2), "2 stored bookings");
    }
}
