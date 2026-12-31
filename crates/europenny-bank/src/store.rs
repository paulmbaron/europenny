//! The transaction store: SQLite at a path the caller chooses.
//!
//! # Identity and dedupe
//! A transaction's id is `<content hash>-<ordinal>`. The content hash covers
//! the fields that identify a booking (see [`ParsedRow::content_hash`]); it
//! includes the booking date. The ordinal counts identical rows within one
//! import, in file order: two identical transfers on the same day become
//! `...-0` and `...-1`. A later export that overlaps the first produces the
//! same ids for the same bookings, so they are skipped, and a booking that
//! appears only in the later export (a second identical row the first export
//! did not yet have) gets the next free ordinal and is imported. When the
//! profile maps the bank's own transaction id, the hash covers the account
//! and that id only.
//!
//! # Schema versions
//! `schema_migrations` lists applied migrations. [`Store::open`] (writing
//! commands only, under the write lock) applies the missing ones in one
//! transaction and refuses a store from a newer build;
//! [`Store::open_read_only`] never changes the file and reads an older
//! store as it is. Version 2 adds the `acknowledgements` table and
//! recomputes the stored normalized payee with the current rules. Version
//! 3 adds the `statements` table (with the draft as written and which date
//! its balances follow); to `transactions` the columns `statement_id`,
//! `value_date`, `bank_id`, `superseded_by` and `superseded_reason`; the
//! `coverage` table ([`crate::coverage`]); and `booking_sources`, every
//! source that stated a booking. Existing bookings, imports and
//! acknowledgements stay as they are; each existing booking gets one
//! source of origin `legacy` from what it kept (its file and original
//! line). The coverage of earlier imports is not filled in: an `imports`
//! row names neither the accounts of its file nor the profile. Such an
//! account reads as `legacy` ([`crate::CoverageState`]) until the next
//! import.
//!
//! # Statements
//! A booking list read from a statement ([`Store::write_statement`]) is
//! checked against everything stored ([`crate::check_statement`]) and its
//! new bookings are stored with the statement as their source, all or
//! nothing. A balance-checked statement is complete for its period, account
//! and currency: after the write, the bookings it states add up to the
//! printed balances and no other live booking of the account in its
//! currency lies in the period, or nothing is written. A statement never
//! retires a booking; only the person does ([`Store::retire`], undone by
//! [`Store::restore`]).
//!
//! # Held rows
//! An export row that falls into a balance-checked period and is none of
//! its bookings, or that is probably a booking stored from a statement, is
//! held: not stored, kept with its full text in `held_rows`, until the
//! person accepts it ([`Store::accept_held`]), which takes the
//! balance-checked mark off the period.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, params};
use serde::Serialize;

use crate::anchors::{
    Anchor, AnchorAt, AnchorSource, Coverage, ProofBooking, ProofInterval, Stretch, coverage_from,
    csv_anchors,
};
use crate::answers::{Answer, FindingState};
use crate::coverage::{
    CoverageInterval, CoverageRow, CoverageState, Firmness, coverage_on, coverage_state,
    merge_coverage,
};
use crate::date::Date;
use crate::error::{BankError, Result};
use crate::findings::{Acknowledgement, Finding, Severity, UncheckedPeriod};
use crate::matching::{
    BookingKey, NEAR_DAYS, Pairing, near, pair_by_date_and_amount, pair_carefully, same_account,
};
use crate::model::{ParsedRow, Transaction, TxKind};
use crate::normalize::normalize_payee;
use crate::probe::mask_numbers;
use crate::profile::Profile;
use crate::running::{RunningBalance, check_running_balance};
use crate::statement::{
    BalanceBy, ProvenBy, StatementCheck, StatementDraft, StatementRecord, StoredBooking,
    account_shown, check_statement,
};

/// Migrations in order. Never edit a released entry; append a new one.
const MIGRATIONS: &[(i64, &str, &str)] = &[
    (
        1,
        "initial",
        "CREATE TABLE transactions (
        id            TEXT PRIMARY KEY,
        content_hash  TEXT NOT NULL,
        ordinal       INTEGER NOT NULL,
        account       TEXT NOT NULL,
        account_name  TEXT,
        booking_date  TEXT NOT NULL,
        amount_minor  INTEGER NOT NULL,
        currency      TEXT NOT NULL,
        payee         TEXT NOT NULL,
        payee_norm    TEXT NOT NULL,
        iban          TEXT,
        purpose       TEXT,
        kind          TEXT NOT NULL,
        kind_raw      TEXT,
        category      TEXT,
        subcategory   TEXT,
        card_time     TEXT,
        source_file   TEXT NOT NULL,
        imported_at   TEXT NOT NULL,
        raw_row       TEXT NOT NULL,
        UNIQUE (content_hash, ordinal)
    );
    CREATE INDEX transactions_date ON transactions (booking_date);
    CREATE INDEX transactions_payee ON transactions (payee_norm);
    CREATE INDEX transactions_iban ON transactions (iban);
    CREATE TABLE imports (
        id            INTEGER PRIMARY KEY AUTOINCREMENT,
        source_file   TEXT NOT NULL,
        imported_at   TEXT NOT NULL,
        rows_read     INTEGER NOT NULL,
        imported      INTEGER NOT NULL,
        skipped       INTEGER NOT NULL,
        first_date    TEXT,
        last_date     TEXT
    );",
    ),
    (
        2,
        "acknowledgements",
        "CREATE TABLE acknowledgements (
        finding_id      TEXT PRIMARY KEY,
        note            TEXT,
        acknowledged_at TEXT NOT NULL
    );",
    ),
    (
        3,
        "statements",
        "CREATE TABLE statements (
        id              INTEGER PRIMARY KEY AUTOINCREMENT,
        account         TEXT NOT NULL,
        account_name    TEXT NOT NULL,
        period_from     TEXT NOT NULL,
        period_to       TEXT NOT NULL,
        currency        TEXT NOT NULL,
        opening_minor   INTEGER,
        closing_minor   INTEGER,
        balance_checked INTEGER NOT NULL,
        source_file     TEXT NOT NULL,
        source_sha256   TEXT,
        written_at      TEXT NOT NULL,
        bookings        INTEGER NOT NULL,
        imported        INTEGER NOT NULL,
        balance_by      TEXT,
        draft           TEXT,
        proof_broken_at TEXT,
        proof_broken_reason TEXT
    );
    ALTER TABLE transactions ADD COLUMN statement_id INTEGER REFERENCES statements (id);
    ALTER TABLE transactions ADD COLUMN value_date TEXT;
    ALTER TABLE transactions ADD COLUMN bank_id TEXT;
    ALTER TABLE transactions ADD COLUMN retired_at TEXT;
    ALTER TABLE transactions ADD COLUMN retired_reason TEXT;
    ALTER TABLE imports ADD COLUMN source_sha256 TEXT;
    CREATE INDEX transactions_statement ON transactions (statement_id);
    CREATE TABLE coverage (
        id            INTEGER PRIMARY KEY AUTOINCREMENT,
        account       TEXT NOT NULL,
        period_from   TEXT NOT NULL,
        period_to     TEXT NOT NULL,
        firmness      TEXT NOT NULL,
        source_file   TEXT NOT NULL,
        profile       TEXT,
        statement_id  INTEGER REFERENCES statements (id),
        import_id     INTEGER REFERENCES imports (id),
        recorded_at   TEXT NOT NULL,
        last_day_partial INTEGER NOT NULL DEFAULT 0,
        running_balance_consistent INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX coverage_account ON coverage (account);
    CREATE TABLE booking_sources (
        id             INTEGER PRIMARY KEY AUTOINCREMENT,
        transaction_id TEXT REFERENCES transactions (id),
        origin         TEXT NOT NULL,
        import_id      INTEGER REFERENCES imports (id),
        statement_id   INTEGER REFERENCES statements (id),
        line           INTEGER,
        source_file    TEXT NOT NULL,
        booking_date   TEXT NOT NULL,
        value_date     TEXT,
        amount_minor   INTEGER NOT NULL,
        currency       TEXT NOT NULL,
        counterparty   TEXT NOT NULL,
        purpose        TEXT,
        raw            TEXT NOT NULL,
        note           TEXT,
        recorded_at    TEXT NOT NULL
    );
    CREATE INDEX booking_sources_transaction ON booking_sources (transaction_id);
    CREATE TABLE held_rows (
        id             INTEGER PRIMARY KEY AUTOINCREMENT,
        import_id      INTEGER REFERENCES imports (id),
        source_id      INTEGER REFERENCES booking_sources (id),
        source_file    TEXT NOT NULL,
        line           INTEGER NOT NULL,
        account        TEXT NOT NULL,
        account_name   TEXT,
        booking_date   TEXT NOT NULL,
        value_date     TEXT,
        amount_minor   INTEGER NOT NULL,
        currency       TEXT NOT NULL,
        payee          TEXT NOT NULL,
        iban           TEXT,
        purpose        TEXT,
        kind           TEXT NOT NULL,
        kind_raw       TEXT,
        category       TEXT,
        subcategory    TEXT,
        card_time      TEXT,
        bank_id        TEXT,
        raw            TEXT NOT NULL,
        reason         TEXT NOT NULL,
        candidates     TEXT NOT NULL,
        statement_id   INTEGER REFERENCES statements (id),
        held_at        TEXT NOT NULL,
        accepted_at    TEXT,
        transaction_id TEXT REFERENCES transactions (id)
    );
    INSERT INTO booking_sources (transaction_id, origin, source_file, booking_date,
        amount_minor, currency, counterparty, purpose, raw, note, recorded_at)
    SELECT id, 'legacy', source_file, booking_date, amount_minor, currency, payee, purpose,
        raw_row, 'the first source, as kept before sources were recorded', imported_at
    FROM transactions;",
    ),
    (
        4,
        "anchors",
        "CREATE TABLE anchors (
        id            INTEGER PRIMARY KEY AUTOINCREMENT,
        account       TEXT NOT NULL,
        date          TEXT NOT NULL,
        balance_minor INTEGER NOT NULL,
        currency      TEXT NOT NULL,
        at            TEXT NOT NULL,
        by_value_date INTEGER NOT NULL DEFAULT 0,
        source        TEXT NOT NULL,
        source_file   TEXT NOT NULL,
        source_row    TEXT NOT NULL,
        statement_id  INTEGER REFERENCES statements (id),
        import_id     INTEGER REFERENCES imports (id),
        recorded_at   TEXT NOT NULL
    );
    CREATE INDEX anchors_account ON anchors (account);
    CREATE TABLE finding_answers (
        id            INTEGER PRIMARY KEY AUTOINCREMENT,
        finding_key   TEXT NOT NULL,
        finding_id    TEXT NOT NULL,
        series_id     TEXT,
        kind          TEXT,
        expected_date TEXT,
        state         TEXT NOT NULL,
        words         TEXT,
        severity      TEXT,
        outstanding   INTEGER,
        payments      TEXT,
        answered_at   TEXT NOT NULL,
        migrated      INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX finding_answers_key ON finding_answers (finding_key);
    CREATE TABLE account_closures (
        id            INTEGER PRIMARY KEY AUTOINCREMENT,
        account       TEXT NOT NULL,
        closed_from   TEXT,
        reopened      INTEGER NOT NULL DEFAULT 0,
        words         TEXT NOT NULL,
        recorded_at   TEXT NOT NULL
    );
    CREATE TABLE notices (
        name          TEXT PRIMARY KEY,
        shown_at      TEXT NOT NULL
    );
    INSERT INTO anchors (account, date, balance_minor, currency, at, by_value_date, source,
        source_file, source_row, statement_id, import_id, recorded_at)
    SELECT account, period_from, opening_minor, currency, 'start', COALESCE(balance_by = 'value_date', 0),
        'statement', source_file, 'opening balance', id, NULL, written_at
    FROM statements WHERE opening_minor IS NOT NULL;
    INSERT INTO anchors (account, date, balance_minor, currency, at, by_value_date, source,
        source_file, source_row, statement_id, import_id, recorded_at)
    SELECT account, period_to, closing_minor, currency, 'end', COALESCE(balance_by = 'value_date', 0),
        'statement', source_file, 'closing balance', id, NULL, written_at
    FROM statements WHERE closing_minor IS NOT NULL;
    INSERT INTO finding_answers (finding_key, finding_id, state, words, answered_at, migrated)
    SELECT finding_id, substr(finding_id, 1, 16), 'seen', note, acknowledged_at, 1
    FROM acknowledgements WHERE finding_id NOT LIKE 'keep-both:%';",
    ),
];

/// The schema version this build writes.
pub const SCHEMA_VERSION: i64 = 4;

/// The notice that acknowledgements were migrated as `seen`.
const MIGRATION_NOTICE: &str = "migrated_acknowledgements";

impl ImportReport {
    /// What the import found beyond its counts, one line each: late
    /// bookings, a partial export, filled account cells, date doubts and
    /// an accepted mismatch. Plain text, numbers masked.
    pub fn notes(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.late_rows > 0 {
            out.push(format!(
                "{} rows dated inside a range that was already imported (late bookings, stored)",
                self.late_rows
            ));
        }
        for o in self
            .overlaps
            .iter()
            .filter(|o| o.missing > 0 && !o.disagrees())
        {
            out.push(format!(
                "the file lacks {} of its own date range (a filtered or partial export); nothing in that range was changed: {}",
                stored_bookings_count(o.missing),
                o.missing_shown.join("; ")
            ));
        }
        out.extend(self.twins.iter().map(Twin::sentence));
        if self.accounts_filled > 0 {
            out.push(format!(
                "{} rows had an empty account cell and took the one account the file names",
                self.accounts_filled
            ));
        }
        if self.pending_skipped > 0 {
            out.push(format!(
                "{} pending rows not stored; they arrive when booked",
                self.pending_skipped
            ));
        }
        out.extend(self.pairing_notes.iter().cloned());
        out.extend(self.date_notes.iter().cloned());
        out.extend(self.anchor_notes.iter().cloned());
        if self.mismatch_accepted {
            for o in self.overlaps.iter().filter(|o| o.disagrees()) {
                out.push(format!("accepted by the person: {}", o.sentence()));
                out.push(o.to_check());
            }
        }
        for o in &self.overlaps {
            out.push(format!("overlap: {}", o.sentence()));
        }
        out
    }
}

/// What one import did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ImportReport {
    /// File name recorded as the source.
    pub source_file: String,
    /// Rows parsed from the file.
    pub rows_read: usize,
    /// Rows newly stored.
    pub imported: usize,
    /// Rows already in the store.
    pub skipped_duplicates: usize,
    /// Of those, rows that are bookings stored from a statement (left out
    /// of the JSON when zero).
    #[serde(skip_serializing_if = "is_zero")]
    pub from_statements: usize,
    /// Earliest booking date in the file.
    pub first_date: Option<Date>,
    /// Latest booking date in the file.
    pub last_date: Option<Date>,
    /// Type labels the profile does not map, with their row counts.
    pub unknown_kinds: BTreeMap<String, usize>,
    /// Of those, rows that are a stored booking under another form (a
    /// changed id, a bank id now mapped, a reworded label; left out of the
    /// JSON when zero).
    #[serde(skip_serializing_if = "is_zero")]
    pub another_form: usize,
    /// Rows held, not stored, until the person decides (left out of the
    /// JSON when none).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub held: Vec<HeldRow>,
    /// The running-balance check, when the export has a balance column.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub running_balance: Option<RunningBalance>,
    /// Stored rows of kind `other` the profile's label mapping changed
    /// (left out of the JSON when zero).
    #[serde(skip_serializing_if = "is_zero")]
    pub kinds_mapped: usize,
    /// Rows of bookings the person retired: not stored again, not counted
    /// as already there.
    #[serde(skip_serializing_if = "is_zero")]
    pub retired_not_stored: usize,
    /// Rows dated inside a range already imported, where every stored
    /// booking of that range is in the file too: late bookings, stored.
    #[serde(skip_serializing_if = "is_zero")]
    pub late_rows: usize,
    /// Stored bookings of the file's own date range the file does not
    /// have (a filtered or partial export).
    #[serde(skip_serializing_if = "is_zero")]
    pub missing_in_file: usize,
    /// Empty account cells that took the file's one account.
    #[serde(skip_serializing_if = "is_zero")]
    pub accounts_filled: usize,
    /// Rows the profile's status column marks as pending: not stored.
    #[serde(skip_serializing_if = "is_zero")]
    pub pending_skipped: usize,
    /// Notes from pairing rows with stored bookings (a bank id whose
    /// booking reads another counterparty).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pairing_notes: Vec<String>,
    /// Doubts about the dates (no order, too wide a span): the date
    /// format may have day and month swapped.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub date_notes: Vec<String>,
    /// Days of a running balance that give no anchor: their balances chain
    /// in neither row order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub anchor_notes: Vec<String>,
    /// Stored bookings the file lacks beside one it confirms: probably an
    /// earlier pending form, for the person to retire ([`Twin`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub twins: Vec<Twin>,
    /// The person accepted readings that disagree (`--accept-mismatch`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub mismatch_accepted: bool,
    /// Per account, the file against the store over their common range.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub overlaps: Vec<Overlap>,
    /// Per account of the file, what became of its rows.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<AccountTally>,
    /// Why the import stores nothing (the account in another form, dates
    /// after tomorrow, readings that disagree); empty when it stores.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub refusals: Vec<String>,
    /// The dates read with day and month swapped are far more plausible
    /// ([`crate::profile_check::DateCheck::swap_likely`]).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub date_swap_likely: bool,
    /// The coverage recorded, one line per period: firmness, account
    /// (masked) and dates.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub firmness: Vec<String>,
}

/// What became of the rows of one account of an import.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct AccountTally {
    /// The account (never shown in full).
    #[serde(skip)]
    pub account: String,
    /// The account, masked.
    pub account_shown: String,
    /// Rows of the account in the file.
    pub read: usize,
    /// Rows that are a stored booking (also one the person retired).
    pub already_stored: usize,
    /// Rows that are a stored booking under another form.
    pub another_form: usize,
    /// Rows that are a booking stored from a statement.
    pub from_statements: usize,
    /// Rows stored now.
    pub new: usize,
    /// Rows held, by reason class ([`held_class`]).
    pub held: BTreeMap<String, usize>,
    /// Of the new rows, those dated inside a range already imported where
    /// the file lacks nothing (late bookings).
    pub late: usize,
}

/// Per account of `rows`, in order of first appearance: what became of
/// its rows.
fn account_tallies(
    rows: &[ParsedRow],
    fates: &[RowFate],
    overlaps: &[Overlap],
) -> Vec<AccountTally> {
    let mut out: Vec<AccountTally> = Vec::new();
    for (row, fate) in rows.iter().zip(fates) {
        let i = match out.iter().position(|t| t.account == row.account) {
            Some(i) => i,
            None => {
                out.push(AccountTally {
                    account: row.account.clone(),
                    account_shown: crate::findings::masked_account(&row.account),
                    ..AccountTally::default()
                });
                out.len() - 1
            }
        };
        let t = &mut out[i];
        t.read += 1;
        match fate {
            RowFate::Exists(_) => t.already_stored += 1,
            RowFate::Statement(_) => t.from_statements += 1,
            RowFate::AnotherForm(_) => t.another_form += 1,
            RowFate::New { .. } => t.new += 1,
            RowFate::Held {
                reason,
                statement_id,
                ..
            } => {
                *t.held
                    .entry(held_class(reason, *statement_id).to_string())
                    .or_default() += 1;
            }
        }
    }
    for t in &mut out {
        let shown = &t.account_shown;
        t.late = overlaps
            .iter()
            .filter(|o| &o.account == shown && o.missing == 0)
            .map(|o| o.unmatched_rows)
            .sum();
    }
    out
}

/// The class of a held row's reason, for the import report: `statement`
/// (inside a balance-checked statement period), `statement_booking`
/// (probably a booking stored from a statement) or `redate` (probably a
/// stored booking under another date or wording).
pub fn held_class(reason: &str, statement_id: Option<i64>) -> &'static str {
    if statement_id.is_some() || reason.starts_with("inside ") {
        "statement"
    } else if reason.starts_with("probably the booking") {
        "statement_booking"
    } else {
        "redate"
    }
}

/// One recorded import, as kept in the store's `imports` table.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ImportRecord {
    /// File name recorded as the source.
    pub source_file: String,
    /// When it was imported, as given by the caller.
    pub imported_at: String,
    /// Rows parsed from the file.
    pub rows_read: i64,
    /// Rows newly stored.
    pub imported: i64,
    /// Rows already in the store.
    pub skipped: i64,
    /// Earliest booking date in the file, as stored.
    pub first_date: Option<String>,
    /// Latest booking date in the file, as stored.
    pub last_date: Option<String>,
    /// SHA-256 of the file, where the import recorded it: two exports of
    /// one name are told apart by it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_sha256: Option<String>,
}

/// True when the database has the store's `schema_migrations` table.
fn has_schema(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'schema_migrations')",
        [],
        |r| r.get(0),
    )?)
}

/// The file SQLite keeps beside the store: its name with `suffix` added.
fn sibling(path: &Path, suffix: &str) -> std::path::PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    s.into()
}

/// Kept in step with `write_through_problem` in europenny-intake's
/// `safety.rs`: the bank crate cannot depend on the intake crate (intake
/// depends on bank), so the decision exists twice.
/// Why a store file may not be written through: a link, not a regular
/// file, or one with more than one name (a hard link, whose other name may
/// be a paper). `links` is `None` when the count cannot be read. A pure
/// decision.
pub(crate) fn write_refusal(is_link: bool, is_file: bool, links: Option<u64>) -> Option<String> {
    if is_link {
        Some("is a link".into())
    } else if !is_file {
        Some("is not a regular file".into())
    } else {
        match links {
            Some(1) => None,
            Some(n) => Some(format!("has {n} names (hard links)")),
            None => Some("has a number of names that cannot be read".into()),
        }
    }
}

/// The number of names of an open file.
fn link_count(f: &std::fs::File) -> Option<u64> {
    #[cfg(windows)]
    {
        winapi_util::file::information(f)
            .ok()
            .map(|i| i.number_of_links())
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        f.metadata().ok().map(|m| m.nlink())
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = f;
        None
    }
}

/// Refuse a store file (or its journal) at `path` that may not be written
/// through; a missing one is fine.
///
/// The check is by path, and SQLite then opens the file again by path; it
/// also creates its `-journal` at each write without a new check. Accepted:
/// the store is written only under the data folder's write lock, inside
/// the data folder, and a `--db` outside a data folder takes no lock.
fn check_writable(path: &Path) -> Result<()> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => {
            return Err(BankError::Io {
                path: path.to_path_buf(),
                source: e,
            });
        }
    };
    let is_link = meta.file_type().is_symlink();
    let links = if !is_link && meta.is_file() {
        std::fs::File::open(path).ok().and_then(|f| link_count(&f))
    } else {
        Some(1)
    };
    match write_refusal(is_link, meta.is_file(), links) {
        Some(reason) => Err(BankError::Unsafe {
            path: path.to_path_buf(),
            reason,
        }),
        None => Ok(()),
    }
}

/// Handle to the SQLite store.
pub struct Store {
    conn: Connection,
    /// The schema version of the open store.
    version: i64,
    /// The version the store had before this open upgraded it, when it did.
    migrated_from: Option<i64>,
    /// The copy of the file made before that upgrade.
    backup: Option<PathBuf>,
}

impl Store {
    /// Open or create the store at `path` and bring the schema up to date.
    /// Only writing commands call this, under the write lock;
    /// [`Store::migrated_from`] says whether it upgraded an older store.
    /// Refused when the file or its journal (`-journal`, `-wal`) is a link,
    /// not a regular file or has another name (a hard link), so the store
    /// never writes through to another file; and when the file is another
    /// program's database ([`BankError::NotAStore`]).
    pub fn open(path: &Path) -> Result<Store> {
        for p in [
            path.to_path_buf(),
            sibling(path, "-journal"),
            sibling(path, "-wal"),
        ] {
            check_writable(&p)?;
        }
        let conn = Connection::open(path)?;
        if !has_schema(&conn)? {
            let tables: i64 = conn.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'",
                [],
                |r| r.get(0),
            )?;
            if tables > 0 {
                return Err(BankError::NotAStore(path.to_path_buf()));
            }
        }
        // Before an older store is upgraded, its file is copied beside it;
        // a copy that fails stops the upgrade.
        let backup = if has_schema(&conn)? {
            let current: i64 = conn.query_row(
                "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
                [],
                |r| r.get(0),
            )?;
            (current > 0 && current < SCHEMA_VERSION)
                .then(|| backup_store(path, current))
                .transpose()?
        } else {
            None
        };
        let mut store = Store::init(conn)?;
        store.backup = backup;
        Ok(store)
    }

    /// The copy of the store file made before this open upgraded it
    /// (`<name>.v<old>.bak` beside it), when it did.
    pub fn backup_path(&self) -> Option<&Path> {
        self.backup.as_deref()
    }

    /// Open an existing store for reading only: no file is created, no
    /// schema is made or migrated, nothing is written. `None` for a missing
    /// or empty file: no bank data. A file without the store's schema is
    /// [`BankError::NotAStore`]. A newer schema is
    /// [`BankError::SchemaTooNew`]; an older one opens as it is, and the
    /// caller compares [`Store::schema_version`] with [`SCHEMA_VERSION`]
    /// ([`Store::upgrade_note`] says what it lacks; a writing command
    /// brings it up to date). A store that records version 3 without its
    /// final tables is refused, as is one with no migration applied.
    pub fn open_read_only(path: &Path) -> Result<Option<Store>> {
        match std::fs::metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(BankError::Io {
                    path: path.to_path_buf(),
                    source: e,
                });
            }
            Ok(m) if m.len() == 0 => return Ok(None),
            Ok(_) => {}
        }
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        if !has_schema(&conn)? {
            return Err(BankError::NotAStore(path.to_path_buf()));
        }
        let version: i64 = conn.query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |r| r.get(0),
        )?;
        if version > SCHEMA_VERSION {
            return Err(BankError::SchemaTooNew {
                found: version,
                supported: SCHEMA_VERSION,
            });
        }
        if version < 1 {
            return Err(BankError::Corrupt(
                "the bank store has no tables yet".to_string(),
            ));
        }
        if version >= 3 {
            check_schema_3_shape(&conn)?;
        }
        if version >= 4 {
            check_schema_4_shape(&conn)?;
        }
        Ok(Some(Store {
            conn,
            version,
            migrated_from: None,
            backup: None,
        }))
    }

    /// Create a store at `path` as an older build wrote it: only the
    /// first `version` migrations. For the tests of other crates that check
    /// how an older store is read and upgraded; an existing file is refused.
    #[doc(hidden)]
    #[cfg(any(test, feature = "test-support"))]
    pub fn create_at_version(path: &Path, version: i64) -> Result<()> {
        if path.exists() {
            return Err(BankError::Refused(format!(
                "{} exists; an older store is only created new",
                path.display()
            )));
        }
        check_writable(path)?;
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "CREATE TABLE schema_migrations (
                version INTEGER PRIMARY KEY,
                name    TEXT NOT NULL
            );",
        )?;
        for (v, name, sql) in MIGRATIONS.iter().filter(|m| m.0 <= version) {
            conn.execute_batch(sql)?;
            conn.execute(
                "INSERT INTO schema_migrations (version, name) VALUES (?1, ?2)",
                params![v, name],
            )?;
        }
        Ok(())
    }

    /// A store in memory, for tests and one-off analysis.
    pub fn open_in_memory() -> Result<Store> {
        Store::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Store> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                version INTEGER PRIMARY KEY,
                name    TEXT NOT NULL
            );",
        )?;
        let current: i64 = conn.query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |r| r.get(0),
        )?;
        if current > SCHEMA_VERSION {
            return Err(BankError::SchemaTooNew {
                found: current,
                supported: SCHEMA_VERSION,
            });
        }
        let tx = conn.transaction()?;
        // A store that records schema 3 must have its tables before a later
        // migration builds on them.
        if current >= 3 {
            check_schema_3_shape(&tx)?;
        }
        for (version, name, sql) in MIGRATIONS.iter().filter(|m| m.0 > current) {
            tx.execute_batch(sql)?;
            tx.execute(
                "INSERT INTO schema_migrations (version, name) VALUES (?1, ?2)",
                params![version, name],
            )?;
        }
        if current < 2 {
            refresh_payee_norm(&tx)?;
        }
        check_schema_3_shape(&tx)?;
        check_schema_4_shape(&tx)?;
        // A writing command on a store that was already current: the
        // migration notice has been there to read since the upgrade, and
        // is recorded as shown (a read never records it).
        if current == SCHEMA_VERSION {
            tx.execute(
                "INSERT OR IGNORE INTO notices (name, shown_at)
                 SELECT ?1, datetime('now') WHERE EXISTS (
                     SELECT 1 FROM finding_answers WHERE migrated = 1)",
                params![MIGRATION_NOTICE],
            )?;
        }
        tx.commit()?;
        Ok(Store {
            conn,
            version: SCHEMA_VERSION,
            migrated_from: (current > 0 && current < SCHEMA_VERSION).then_some(current),
            backup: None,
        })
    }

    /// The version an existing store had before this open upgraded it;
    /// none for a new store or one that was current. A writing command
    /// records the upgrade in the journal.
    pub fn migrated_from(&self) -> Option<i64> {
        self.migrated_from
    }

    /// For a store opened read-only at an older version: one line saying
    /// what is not shown and which writing command upgrades it. None for a
    /// current store.
    pub fn upgrade_note(&self) -> Option<String> {
        (self.version < SCHEMA_VERSION).then(|| upgrade_note_text(self.version))
    }

    /// Whether the notice that acknowledgements were migrated as `seen`
    /// was recorded as shown: by the first writing command after the
    /// upgrade. Until then every read shows it ([`crate::Assessment`]'s
    /// `notice`); false before schema 4.
    pub fn migration_notice_shown(&self) -> Result<bool> {
        if self.version < 4 {
            return Ok(false);
        }
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM notices WHERE name = ?1)",
            params![MIGRATION_NOTICE],
            |r| r.get(0),
        )?)
    }

    /// True when the store has the statement tables (schema 3 or later).
    fn has_statements(&self) -> bool {
        self.version >= 3
    }

    /// Record that the person acknowledged a finding (replaces an earlier note).
    pub fn acknowledge(&self, finding_id: &str, note: Option<&str>, at: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO acknowledgements (finding_id, note, acknowledged_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (finding_id) DO UPDATE SET note = ?2, acknowledged_at = ?3",
            params![finding_id, note, at],
        )?;
        Ok(())
    }

    /// Remove an acknowledgement; false when there was none.
    pub fn unacknowledge(&self, finding_id: &str) -> Result<bool> {
        let n = self.conn.execute(
            "DELETE FROM acknowledgements WHERE finding_id = ?1",
            params![finding_id],
        )?;
        Ok(n > 0)
    }

    /// Record the person's answer to `finding`: `seen`, `explained` (with
    /// words), `skip_once` or `not_applicable`. `resolved_by_evidence` is
    /// the tool's and refused, as is `explained` without words, and any
    /// state but `seen` and `explained` on a `stale_account`. The answer
    /// keeps the finding's severity and payments, so a later change opens
    /// the finding again.
    pub fn answer(
        &self,
        finding: &Finding,
        state: FindingState,
        words: Option<&str>,
        at: &str,
    ) -> Result<Answer> {
        if !FindingState::PERSON.contains(&state) {
            return Err(BankError::Refused(format!(
                "a person answers seen, explained, skip_once or not_applicable, not {}",
                state.as_str()
            )));
        }
        if let Some(why) = state.refused_for(finding.kind) {
            return Err(BankError::Refused(why));
        }
        let a = Answer::to(finding, state, words, at);
        if state.needs_words() && a.words.is_none() {
            return Err(BankError::Refused(
                "explained needs the person's words; nothing was recorded".to_string(),
            ));
        }
        self.conn.execute(
            "INSERT INTO finding_answers (finding_key, finding_id, series_id, kind, expected_date,
                 state, words, severity, outstanding, payments, answered_at, migrated)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 0)",
            params![
                a.finding_key,
                a.finding_id,
                a.series_id,
                a.kind,
                a.expected_date.map(|d| d.to_string()),
                a.state.as_str(),
                a.words,
                a.severity.map(Severity::as_str),
                a.outstanding.and_then(|n| i64::try_from(n).ok()),
                a.payments.join(","),
                a.answered_at,
            ],
        )?;
        Ok(a)
    }

    /// Remove every answer to the finding `finding_id` (an answer given by
    /// mistake); how many there were.
    pub fn unanswer(&self, finding_id: &str) -> Result<usize> {
        if self.version < 4 {
            return Err(BankError::Refused(
                "this store has no answers yet; a writing command upgrades it".to_string(),
            ));
        }
        Ok(self.conn.execute(
            "DELETE FROM finding_answers WHERE finding_id = ?1",
            params![finding_id],
        )?)
    }

    /// The person's answers, oldest first. A store before schema 4 reads
    /// its acknowledgements as `seen` (keep-both decisions are no answers).
    pub fn answers(&self) -> Result<Vec<Answer>> {
        if self.version < 4 {
            return Ok(self
                .acknowledgements()?
                .into_iter()
                .filter(|a| !a.finding_id.starts_with("keep-both:"))
                .map(|a| Answer::migrated(&a.finding_id, a.note, &a.acknowledged_at))
                .collect());
        }
        let mut stmt = self.conn.prepare(
            "SELECT finding_key, finding_id, series_id, kind, expected_date, state, words,
                    severity, outstanding, payments, answered_at, migrated
             FROM finding_answers ORDER BY id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, Option<i64>>(8)?,
                r.get::<_, Option<String>>(9)?,
                r.get::<_, String>(10)?,
                r.get::<_, i64>(11)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (key, id, series, kind, expected, state, words, severity, n, payments, at, m) =
                row?;
            out.push(Answer {
                finding_key: key,
                finding_id: id,
                series_id: series.unwrap_or_default(),
                kind: kind.unwrap_or_default(),
                expected_date: expected.and_then(|d| Date::parse_iso(&d).ok()),
                state: FindingState::parse(&state)
                    .ok_or_else(|| BankError::Corrupt(format!("answer state {state:?}")))?,
                words,
                severity: severity.as_deref().and_then(Severity::parse),
                outstanding: n.and_then(|n| usize::try_from(n).ok()),
                payments: payments
                    .unwrap_or_default()
                    .split(',')
                    .filter(|p| !p.is_empty())
                    .map(str::to_string)
                    .collect(),
                answered_at: at,
                migrated: m != 0,
            });
        }
        Ok(out)
    }

    /// Recorded imports, oldest first (by import time, then insertion order).
    pub fn imports(&self) -> Result<Vec<ImportRecord>> {
        // A store older than schema 3 has no file hashes.
        let sha = if self.has_statements() {
            "source_sha256"
        } else {
            "NULL"
        };
        let mut stmt = self.conn.prepare(&format!(
            "SELECT source_file, imported_at, rows_read, imported, skipped, first_date, last_date,
                    {sha}
             FROM imports ORDER BY imported_at, id"
        ))?;
        let rows = stmt.query_map([], |r| {
            Ok(ImportRecord {
                source_file: r.get(0)?,
                imported_at: r.get(1)?,
                rows_read: r.get(2)?,
                imported: r.get(3)?,
                skipped: r.get(4)?,
                first_date: r.get(5)?,
                last_date: r.get(6)?,
                source_sha256: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// All acknowledgements, oldest first.
    pub fn acknowledgements(&self) -> Result<Vec<Acknowledgement>> {
        let mut stmt = self.conn.prepare(
            "SELECT finding_id, note, acknowledged_at FROM acknowledgements
             ORDER BY acknowledged_at, finding_id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Acknowledgement {
                finding_id: r.get(0)?,
                note: r.get(1)?,
                acknowledged_at: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// The highest applied migration.
    pub fn schema_version(&self) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |r| r.get(0),
        )?)
    }

    /// Store parsed rows from one export without a profile; see
    /// [`Store::import_with_profile`].
    pub fn import(
        &mut self,
        rows: &[ParsedRow],
        source_file: &str,
        imported_at: &str,
    ) -> Result<ImportReport> {
        self.import_with_profile(rows, source_file, None, imported_at)
    }

    /// Store parsed rows from one export, all or nothing, in one
    /// transaction. Per row, in this order:
    /// - its id (content hash and ordinal) is stored: skipped;
    /// - a live stored booking of the account has the same bank id, or,
    ///   counted, the same booking date, amount, currency and normalized
    ///   payee: it is that booking under another form, one more source;
    /// - it lies in the period of a balance-checked statement of its
    ///   account (by the date that statement balances by): it is the stored
    ///   booking of that date and amount, counted; with none left it is
    ///   held, not stored (the period adds up without it);
    /// - it is certainly a booking stored from a statement elsewhere
    ///   ([`crate::matching::pair_carefully`]): that booking; probably one
    ///   (same day and amount, or the same amount at most
    ///   [`NEAR_DAYS`] days apart): held;
    /// - else it is stored.
    ///
    /// Every row's text is kept in `booking_sources`, linked to its booking.
    /// A held row is kept in `held_rows` with its full text, for the person
    /// to accept ([`Store::accept_held`]); importing the file again holds it
    /// once. A value date the row brings is copied to its booking when that
    /// has none. With `profile`: its name is recorded with the coverage,
    /// its label mapping is applied to stored rows of kind `other` in the
    /// same transaction, and a running balance in its declared order is
    /// checked; the days inside fitting stretches are recorded as `export`
    /// marked `running_balance_consistent`. Coverage per account: its own first to last
    /// booking date in the file, the last day possibly partial.
    pub fn import_with_profile(
        &mut self,
        rows: &[ParsedRow],
        source_file: &str,
        profile: Option<&Profile>,
        imported_at: &str,
    ) -> Result<ImportReport> {
        self.import_rows(
            rows,
            source_file,
            None,
            profile,
            imported_at,
            ImportRun {
                today: None,
                accept_mismatch: false,
                dry: false,
                ..ImportRun::default()
            },
        )
    }

    /// [`Store::import_file`] where the person accepted that the file and
    /// the store read the same date range differently (the command line's
    /// `--accept-mismatch`; never offered to a session).
    pub fn import_file_accepting_mismatch(
        &mut self,
        rows: &[ParsedRow],
        source_file: &str,
        source_sha256: &str,
        profile: Option<&Profile>,
        imported_at: &str,
        today: Option<Date>,
    ) -> Result<ImportReport> {
        self.import_rows(
            rows,
            source_file,
            Some(source_sha256),
            profile,
            imported_at,
            ImportRun {
                today,
                accept_mismatch: true,
                dry: false,
                ..ImportRun::default()
            },
        )
    }

    /// [`Store::import_with_profile`] for a file read whole: its SHA-256 is
    /// recorded with the import, so two exports of one name are told
    /// apart. `today` is the person's local date (a row dated more than a
    /// day after it is refused); without it the date of `imported_at`.
    pub fn import_file(
        &mut self,
        rows: &[ParsedRow],
        source_file: &str,
        source_sha256: &str,
        profile: Option<&Profile>,
        imported_at: &str,
        today: Option<Date>,
    ) -> Result<ImportReport> {
        self.import_rows(
            rows,
            source_file,
            Some(source_sha256),
            profile,
            imported_at,
            ImportRun {
                today,
                accept_mismatch: false,
                dry: false,
                ..ImportRun::default()
            },
        )
    }

    /// What [`Store::import_file`] would do, without writing: the very
    /// import runs on a copy of this store in memory (upgraded there when
    /// the store is older, as the real import upgrades the file first) and
    /// the copy is thrown away. Every refusal the real import would raise
    /// is in the report's `refusals`, with the same text. A store larger
    /// than [`DRY_RUN_COPY_LIMIT`] is not copied unless `allow_large`.
    #[allow(clippy::too_many_arguments)]
    pub fn dry_run_import(
        &self,
        rows: &[ParsedRow],
        source_file: &str,
        source_sha256: &str,
        profile: Option<&Profile>,
        imported_at: &str,
        today: Option<Date>,
        allow_large: bool,
    ) -> Result<ImportReport> {
        let mut copy = self.copy_in_memory(allow_large)?;
        copy.import_rows(
            rows,
            source_file,
            Some(source_sha256),
            profile,
            imported_at,
            ImportRun {
                today,
                accept_mismatch: false,
                dry: true,
                ..ImportRun::default()
            },
        )
    }

    /// Import a CSV export read leniently. Rows the profile refused refuse
    /// the import (in the words of [`crate::report::read_refusal`]),
    /// beside every other refusal; then nothing is stored and the error
    /// is [`BankError::ImportRefused`] with the whole report.
    pub fn import_read(&mut self, i: &ReadImport<'_>) -> Result<ImportReport> {
        self.import_rows(
            &i.read.rows,
            i.file,
            Some(i.sha256),
            Some(i.profile),
            i.now,
            read_run(i, false),
        )
    }

    /// The dry run of [`Store::import_read`]: the same import on a copy of
    /// the store in memory (see [`Store::dry_run_import`]); every refusal
    /// is in the report.
    pub fn dry_run_read(&self, i: &ReadImport<'_>, allow_large: bool) -> Result<ImportReport> {
        let mut copy = self.copy_in_memory(allow_large)?;
        copy.import_rows(
            &i.read.rows,
            i.file,
            Some(i.sha256),
            Some(i.profile),
            i.now,
            read_run(i, true),
        )
    }

    /// The store's size in bytes (pages times page size).
    pub fn size_bytes(&self) -> Result<u64> {
        let pages: i64 = self.conn.query_row("PRAGMA page_count", [], |r| r.get(0))?;
        let size: i64 = self.conn.query_row("PRAGMA page_size", [], |r| r.get(0))?;
        Ok(u64::try_from(pages.saturating_mul(size)).unwrap_or(0))
    }

    /// What [`Store::dry_run_statement`] would do, without writing: the
    /// real write runs on a copy of this store in memory, which is thrown
    /// away. The check of the copy comes back with it; when the write
    /// would be refused, its reason is the error.
    pub fn dry_run_statement(
        &self,
        draft: &StatementDraft,
        source_sha256: Option<&str>,
        written_at: &str,
        allow_large: bool,
    ) -> Result<(
        StatementCheck,
        std::result::Result<StatementWritten, String>,
    )> {
        let mut copy = self.copy_in_memory(allow_large)?;
        let check = copy.check_statement(draft)?;
        let written = copy
            .write_statement(draft, source_sha256, written_at)
            .map_err(|e| e.to_string());
        Ok((check, written))
    }

    /// A copy of this store in memory, at the current schema; nothing
    /// done to it reaches the file. A store larger than
    /// [`DRY_RUN_COPY_LIMIT`] is refused unless `allow_large`.
    pub fn copy_in_memory(&self, allow_large: bool) -> Result<Store> {
        if let Some(p) = copy_size_problem(self.size_bytes()?, allow_large) {
            return Err(BankError::Refused(p));
        }
        let mut mem = Connection::open_in_memory()?;
        {
            let backup = rusqlite::backup::Backup::new(&self.conn, &mut mem)?;
            backup.run_to_completion(256, std::time::Duration::ZERO, None)?;
        }
        Store::init(mem)
    }

    fn import_rows(
        &mut self,
        rows: &[ParsedRow],
        source_file: &str,
        source_sha256: Option<&str>,
        profile: Option<&Profile>,
        imported_at: &str,
        run: ImportRun,
    ) -> Result<ImportReport> {
        let ImportRun {
            today,
            accept_mismatch,
            dry,
            read_refusals,
            accounts_filled,
            pending,
        } = run;
        let tx = self.conn.transaction()?;
        // Every refusal is collected; the import runs on to its report and
        // is rolled back when there is one (a dry run reports them).
        let mut refusals: Vec<String> = read_refusals;
        refusals.extend(account_problems_of(&tx, rows)?);
        // A date more than a day after the local today is a date format
        // read the wrong way round: refused. Other doubts are notes.
        let today = today.or_else(|| imported_at.get(..10).and_then(|d| Date::parse_iso(d).ok()));
        let dates = crate::profile_check::date_check(rows, today);
        if let Some(first) = dates.future.first() {
            refusals.push(format!(
                "{} row(s) are dated after {}, first line {first}; check the profile's date_format (day and month swapped?)",
                dates.future.len(),
                today.map(|d| d.add_days(1).to_string()).unwrap_or_default()
            ));
        }
        let mut pairing_notes = Vec::new();
        let redate_days =
            profile.map_or(crate::profile::DEFAULT_REDATE_DAYS, Profile::redate_window);
        let fates = plan_rows(&tx, rows, true, redate_days, &mut pairing_notes)?;
        // An export must contain what is stored for its own date range: two
        // readings that disagree there are refused before anything is
        // stored (the person may accept them on the command line).
        let overlaps = overlaps_of(&tx, rows, &fates)?;
        if !accept_mismatch {
            refusals.extend(
                overlaps
                    .iter()
                    .filter(|o| o.disagrees())
                    .map(Overlap::sentence),
            );
        }
        let mut imported = 0usize;
        let mut ids: Vec<Option<String>> = Vec::with_capacity(rows.len());
        for (row, fate) in rows.iter().zip(&fates) {
            ids.push(match fate {
                RowFate::Exists(id) | RowFate::Statement(id) | RowFate::AnotherForm(id) => {
                    copy_value_date(&tx, id, row.value_date)?;
                    Some(id.clone())
                }
                RowFate::New { hash, ordinal } => {
                    imported +=
                        insert_row(&tx, row, hash, *ordinal, source_file, imported_at, None)?;
                    Some(format!("{hash}-{ordinal}"))
                }
                RowFate::Held { .. } => None,
            });
        }
        let count = |f: fn(&RowFate) -> bool| fates.iter().filter(|x| f(x)).count();
        let from_statements = count(|f| matches!(f, RowFate::Statement(_)));
        let mut report = import_report(rows, source_file, imported, from_statements);
        report.another_form = count(|f| matches!(f, RowFate::AnotherForm(_)));
        report.running_balance = profile.and_then(|p| check_running_balance(rows, p.order));
        if let Some(p) = profile {
            report.kinds_mapped = apply_kinds(&tx, p)?;
        }
        let held_count = count(|f| matches!(f, RowFate::Held { .. }));
        // A row of a booking the person retired stays retired: counted on
        // its own, not as "already there".
        let mut retired = 0usize;
        for f in &fates {
            if let RowFate::Exists(id) = f
                && is_retired(&tx, id)?
            {
                retired += 1;
            }
        }
        report.retired_not_stored = retired;
        report.date_notes = dates.notes;
        report.date_swap_likely = dates.swap_likely;
        report.accounts_filled = accounts_filled;
        report.pending_skipped = pending;
        report.pairing_notes = pairing_notes;
        report.late_rows = overlaps
            .iter()
            .filter(|o| o.missing == 0)
            .map(|o| o.unmatched_rows)
            .sum();
        report.missing_in_file = overlaps.iter().map(|o| o.missing).sum();
        report.mismatch_accepted = accept_mismatch && overlaps.iter().any(Overlap::disagrees);
        report.overlaps = overlaps;
        report.skipped_duplicates = rows.len() - imported - held_count - retired;
        report.accounts = account_tallies(rows, &fates, &report.overlaps);
        let import_id = record_import(&tx, &report, source_sha256, imported_at)?;
        let mut held_taken: Vec<i64> = Vec::new();
        for ((row, fate), id) in rows.iter().zip(&fates).zip(&ids) {
            let note = match fate {
                RowFate::Held { reason, .. } => Some(format!("held: {reason}")),
                RowFate::AnotherForm(_) => {
                    Some("the same booking under another form (id, bank id or label)".to_string())
                }
                _ => None,
            };
            let source_id = record_source(
                &tx,
                &NewSource {
                    transaction_id: id.as_deref(),
                    origin: "csv",
                    import_id: Some(import_id),
                    statement_id: None,
                    line: Some(row.line),
                    source_file,
                    booking_date: row.booking_date,
                    value_date: row.value_date,
                    amount_minor: row.amount_minor,
                    currency: &row.currency,
                    counterparty: &row.payee,
                    purpose: row.purpose.as_deref(),
                    raw: &row.raw,
                    note: note.as_deref(),
                },
                imported_at,
            )?;
            if let RowFate::Held {
                reason,
                candidates,
                statement_id,
                ..
            } = fate
            {
                let held = hold_row(
                    &tx,
                    &NewHeld {
                        row,
                        source_file,
                        import_id,
                        source_id,
                        reason,
                        candidates,
                        statement_id: *statement_id,
                    },
                    imported_at,
                    &mut held_taken,
                )?;
                report.held.push(held);
            }
        }
        let name = profile.map(|p| p.name.as_str());
        let spans = account_spans(rows);
        for (account, from, to) in &spans {
            let (account, from, to) = (account.as_str(), *from, *to);
            record_coverage(
                &tx,
                &NewCoverage {
                    account,
                    from,
                    to,
                    firmness: Firmness::Export,
                    source_file,
                    profile: name,
                    statement_id: None,
                    import_id,
                    last_day_partial: true,
                    running_balance_consistent: false,
                },
                imported_at,
            )?;
        }
        // A consistent running balance describes the file, not the store:
        // until anchors tie it to a printed balance its days are `export`,
        // with the fact that the file's balance was consistent over them.
        if let Some(rb) = &report.running_balance {
            for s in &rb.stretches {
                if let Some((from, to)) = s.proven_days() {
                    record_coverage(
                        &tx,
                        &NewCoverage {
                            account: &s.account,
                            from,
                            to,
                            firmness: Firmness::Export,
                            source_file,
                            profile: name,
                            statement_id: None,
                            import_id,
                            last_day_partial: false,
                            running_balance_consistent: true,
                        },
                        imported_at,
                    )?;
                }
            }
        }
        // Each day boundary of a running balance, in the order its chain
        // gives, is an anchor; the firmness field then reads what the store
        // can prove over the file's range, after this import.
        let found = csv_anchors(rows, profile.and_then(|p| p.order), source_file);
        for a in &found.anchors {
            record_anchor(&tx, a, None, Some(import_id), imported_at)?;
        }
        report.anchor_notes = found.notes;
        report.firmness = firmness_lines(&coverage_view_of(&tx, SCHEMA_VERSION)?, &spans);
        // A stored booking the file lacks beside one it confirms: probably
        // an earlier pending form of it, for the person to retire.
        let confirmed: Vec<&str> = ids.iter().flatten().map(String::as_str).collect();
        report.twins = possible_twins_of(&tx)?
            .into_iter()
            .filter(|t| {
                confirmed.contains(&t.confirmed.as_str())
                    && !confirmed.contains(&t.phantom.as_str())
            })
            .collect();
        report.refusals = refusals;
        if !report.refusals.is_empty() {
            // Dropped, not committed: nothing of it reaches the store.
            drop(tx);
            return if dry {
                Ok(report)
            } else {
                Err(BankError::ImportRefused(Box::new(report)))
            };
        }
        tx.commit()?;
        Ok(report)
    }

    /// Pairs of live bookings where one may be an earlier pending form of
    /// the other, or a second real payment ([`Twin`]), until one is retired or the person
    /// keeps both ([`Store::keep_both`]). None in a store older than schema
    /// 3.
    pub fn possible_twins(&self) -> Result<Vec<Twin>> {
        if !self.has_statements() {
            return Ok(Vec::new());
        }
        possible_twins_of(&self.conn)
    }

    /// The person's word that the live bookings `a` and `b` are both real:
    /// they are no longer offered as possible twins. Recorded with the time
    /// (as an acknowledgement under `keep-both:<a>:<b>`, the ids in order);
    /// nothing is retired or changed.
    pub fn keep_both(&self, a: &str, b: &str, at: &str) -> Result<String> {
        let (ra, rb) = (self.resolve_booking(a)?, self.resolve_booking(b)?);
        let (a, b) = (ra.as_str(), rb.as_str());
        let live = stored_bookings(&self.conn, false, self.has_statements())?;
        for id in [a, b] {
            if !live.iter().any(|s| s.id == id) {
                return Err(BankError::Refused(format!(
                    "{id} is no live stored booking; nothing was recorded"
                )));
            }
        }
        if a == b {
            return Err(BankError::Refused(
                "give two different bookings; nothing was recorded".to_string(),
            ));
        }
        let key = keep_both_key(a, b);
        self.acknowledge(&key, Some("the person keeps both bookings"), at)?;
        Ok(key)
    }

    /// Accounts of `rows` that are no stored account but look like one in
    /// another form ([`crate::matching::account_resembles`]), one sentence
    /// each, masked. An import refuses them: the profile must name the
    /// account as it is stored.
    pub fn account_problems(&self, rows: &[ParsedRow]) -> Result<Vec<String>> {
        account_problems_of(&self.conn, rows)
    }

    /// Every coverage row, in order of recording (none in a store older
    /// than schema 3).
    pub fn coverage_rows(&self) -> Result<Vec<CoverageRow>> {
        if !self.has_statements() {
            return Ok(Vec::new());
        }
        coverage_rows_of(&self.conn)
    }

    /// Every anchor, oldest first ([`crate::anchors`]); none before schema 4.
    pub fn anchors(&self) -> Result<Vec<Anchor>> {
        if self.version < 4 {
            return Ok(Vec::new());
        }
        anchors_of(&self.conn)
    }

    /// The coverage of every account as stretches (proven, exported,
    /// unproven, legacy, gap), with the intervals between anchors that do
    /// not close and the accounts the person closed: what every assessment
    /// of expected payments rests on. Computed from the anchors and the
    /// live bookings each time, so it follows every retirement, accepted
    /// held row and late booking. A store older than schema 4 reads
    /// without anchors (nothing proven).
    pub fn coverage_view(&self) -> Result<Coverage> {
        coverage_view_of(&self.conn, self.version)
    }
}

/// [`Store::coverage_view`] on a connection of a store at `version`.
fn coverage_view_of(conn: &Connection, version: i64) -> Result<Coverage> {
    let rows = if version >= 3 {
        coverage_rows_of(conn)?
    } else {
        Vec::new()
    };
    let anchors = if version >= 4 {
        anchors_of(conn)?
    } else {
        Vec::new()
    };
    let bookings = proof_bookings_of(conn, version >= 3)?;
    let names = account_names_of(conn, version >= 3)?;
    let closures = if version >= 4 {
        closures_holding(closures_of(conn)?)
    } else {
        Vec::new()
    };
    let mut coverage = coverage_from(&rows, &anchors, &bookings, &names, &closures);
    // A statement holds its currency also when it has no booking.
    let statements = if version >= 3 {
        statements_of(conn)?
    } else {
        Vec::new()
    };
    let booked = bookings.iter().map(|b| (&*b.account, &*b.currency));
    let stated = statements.iter().map(|s| (&*s.account, &*s.currency));
    coverage.note_currencies(booked.chain(stated));
    Ok(coverage)
}

/// Every account of a live booking with the first display name it carries.
fn account_names_of(conn: &Connection, current: bool) -> Result<Vec<(String, Option<String>)>> {
    let live = if current {
        "retired_at IS NULL"
    } else {
        "1 = 1"
    };
    let mut stmt = conn.prepare(&format!(
        "SELECT account, account_name FROM transactions WHERE {live} ORDER BY booking_date, id"
    ))?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
    })?;
    let mut out: Vec<(String, Option<String>)> = Vec::new();
    for row in rows {
        let (account, name) = row?;
        match out.iter_mut().find(|(a, _)| *a == account) {
            Some((_, n)) => {
                if n.is_none() {
                    *n = name.filter(|x| !x.trim().is_empty());
                }
            }
            None => out.push((account, name.filter(|x| !x.trim().is_empty()))),
        }
    }
    Ok(out)
}

/// Every coverage row, in order of recording.
fn coverage_rows_of(conn: &Connection) -> Result<Vec<CoverageRow>> {
    {
        let mut stmt = conn.prepare(
            "SELECT id, account, period_from, period_to, firmness, source_file, profile,
                    statement_id, import_id, recorded_at, last_day_partial,
                    running_balance_consistent
             FROM coverage ORDER BY id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                (
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                ),
                (
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, Option<i64>>(7)?,
                    r.get::<_, Option<i64>>(8)?,
                    r.get::<_, String>(9)?,
                    r.get::<_, bool>(10)?,
                    r.get::<_, bool>(11)?,
                ),
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (
                (id, account, from, to, firmness, source_file),
                (profile, statement_id, import_id, at, partial, consistent),
            ) = row?;
            let date = |s: &str| {
                Date::parse_iso(s).map_err(|_| BankError::Corrupt(format!("coverage date {s:?}")))
            };
            out.push(CoverageRow {
                id,
                account,
                from: date(&from)?,
                to: date(&to)?,
                firmness: Firmness::parse(&firmness)
                    .ok_or_else(|| BankError::Corrupt(format!("coverage firmness {firmness:?}")))?,
                source_file,
                profile,
                statement_id,
                import_id,
                recorded_at: at,
                last_day_partial: partial,
                running_balance_consistent: consistent,
            });
        }
        Ok(out)
    }
}

impl Store {
    /// The covered periods of `account`, merged ([`merge_coverage`]):
    /// disjoint intervals with the firmest source over each, oldest first.
    pub fn coverage(&self, account: &str) -> Result<Vec<CoverageInterval>> {
        Ok(merge_coverage(&self.coverage_rows()?, account))
    }

    /// Whether `date` is covered for `account`, and by what; none when no
    /// import covers that day.
    pub fn covered_on(&self, account: &str, date: Date) -> Result<Option<CoverageInterval>> {
        Ok(coverage_on(&self.coverage(account)?, date).cloned())
    }

    /// What is known about `date` on `account` ([`coverage_state`]):
    /// covered, not covered, or `legacy` (bookings stored before coverage
    /// was recorded).
    pub fn coverage_state(&self, account: &str, date: Date) -> Result<CoverageState> {
        let has_bookings = self
            .stored_bookings()?
            .iter()
            .any(|b| same_account(&b.key.account, account));
        Ok(coverage_state(
            &self.coverage_rows()?,
            account,
            has_bookings,
            date,
        ))
    }

    /// Every live stored booking (not retired), as the statement check
    /// compares it.
    pub fn stored_bookings(&self) -> Result<Vec<StoredBooking>> {
        stored_bookings(&self.conn, false, self.has_statements())
    }

    /// The stored statements, oldest period first (none in a store older
    /// than schema 3).
    pub fn statements(&self) -> Result<Vec<StatementRecord>> {
        if !self.has_statements() {
            return Ok(Vec::new());
        }
        statements_of(&self.conn)
    }

    /// Check a statement draft against the store. Writes nothing.
    pub fn check_statement(&self, draft: &StatementDraft) -> Result<StatementCheck> {
        Ok(check_statement(
            draft,
            &self.stored_bookings()?,
            &self.statements()?,
        ))
    }

    /// Every source kept for one booking, oldest first.
    pub fn sources_of(&self, transaction_id: &str) -> Result<Vec<BookingSource>> {
        if !self.has_statements() {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "SELECT origin, source_file, line, statement_id, import_id, booking_date, value_date,
                    amount_minor, counterparty, purpose, raw, note
             FROM booking_sources WHERE transaction_id = ?1 ORDER BY id",
        )?;
        let rows = stmt.query_map(params![transaction_id], |r| {
            Ok(BookingSource {
                origin: r.get(0)?,
                source_file: r.get(1)?,
                line: r.get(2)?,
                statement_id: r.get(3)?,
                import_id: r.get(4)?,
                booking_date: r.get(5)?,
                value_date: r.get(6)?,
                amount_minor: r.get(7)?,
                counterparty: r.get(8)?,
                purpose: r.get(9)?,
                raw: r.get(10)?,
                note: r.get(11)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

/// The stored statements, oldest period first.
fn statements_of(conn: &Connection) -> Result<Vec<StatementRecord>> {
    let mut stmt = conn.prepare(
        "SELECT id, account, account_name, period_from, period_to, currency, opening_minor,
                closing_minor, balance_checked, source_file, written_at, bookings, imported,
                balance_by, proof_broken_reason
         FROM statements ORDER BY period_from, id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, Option<i64>>(6)?,
            r.get::<_, Option<i64>>(7)?,
            r.get::<_, bool>(8)?,
            r.get::<_, String>(9)?,
            r.get::<_, String>(10)?,
            r.get::<_, i64>(11)?,
            r.get::<_, i64>(12)?,
            r.get::<_, Option<String>>(13)?,
            r.get::<_, Option<String>>(14)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (
            id,
            account,
            name,
            from,
            to,
            currency,
            open,
            close,
            checked,
            source,
            at,
            n,
            new,
            by,
            broken,
        ) = row?;
        let date = |s: &str| {
            Date::parse_iso(s).map_err(|_| BankError::Corrupt(format!("statement date {s:?}")))
        };
        out.push(StatementRecord {
            id,
            account_shown: account_shown(&name, &account),
            account,
            from: date(&from)?,
            to: date(&to)?,
            currency,
            opening_minor: open,
            closing_minor: close,
            balance_checked: checked,
            balance_by: if by.as_deref() == Some("value_date") {
                BalanceBy::ValueDate
            } else {
                BalanceBy::BookingDate
            },
            proof_broken: broken,
            source_file: source,
            written_at: at,
            bookings: n,
            imported: new,
        });
    }
    Ok(out)
}

impl Store {
    /// Store a statement draft: checked again inside one transaction, then
    /// the statement (with the draft text), its new bookings (with the
    /// statement as their source, `source_sha256` the file's hash when
    /// known), a source row per line linking it to its booking, the value
    /// date of a line copied to its booking when that has none, an import
    /// record and the coverage, all or nothing. For a balance-checked
    /// statement the store itself is checked before committing: the
    /// bookings the statement states add up to the printed balances and no
    /// other live booking of the account in the statement's currency lies in
    /// the period (one that a balance-checked statement of another period
    /// has as its line is proven there); otherwise nothing is written. The
    /// caller holds the data folder's write lock.
    pub fn write_statement(
        &mut self,
        draft: &StatementDraft,
        source_sha256: Option<&str>,
        written_at: &str,
    ) -> Result<StatementWritten> {
        let tx = self.conn.transaction()?;
        let stored = stored_bookings(&tx, false, true)?;
        let statements = statements_of(&tx)?;
        let check = check_statement(draft, &stored, &statements);
        if !check.can_write() {
            return Err(BankError::Refused(format!(
                "the booking list was not stored: {}",
                check.errors.join("; ")
            )));
        }
        let rows = draft.new_rows(&check);
        let balance_checked = check.balance_checked();
        // The same statement again: nothing new to store, and the stored
        // one proves as much as this one.
        if rows.is_empty()
            && let Some(same) = statements.iter().find(|s| {
                s.speaks_for(&check.account, &draft.currency)
                    && s.from == draft.from
                    && s.to == draft.to
                    && (s.balance_checked || !balance_checked)
            })
        {
            let firmness = firmness_lines(
                &coverage_view_of(&tx, SCHEMA_VERSION)?,
                &[(check.account.clone(), draft.from, draft.to)],
            );
            return Ok(StatementWritten {
                statement_id: same.id,
                imported: 0,
                already_stored: draft.bookings.len(),
                balance_checked: same.balance_checked,
                firmness,
                check,
            });
        }
        tx.execute(
            "INSERT INTO statements (account, account_name, period_from, period_to, currency,
                 opening_minor, closing_minor, balance_checked, source_file, source_sha256,
                 written_at, bookings, imported, balance_by, draft)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                check.account,
                draft.account_label,
                draft.from.to_string(),
                draft.to.to_string(),
                draft.currency,
                draft.opening_minor,
                draft.closing_minor,
                balance_checked,
                draft.source,
                source_sha256,
                written_at,
                i64::try_from(draft.bookings.len()).unwrap_or(i64::MAX),
                i64::try_from(rows.len()).unwrap_or(i64::MAX),
                check.balance_by.as_str(),
                draft.text,
            ],
        )?;
        let statement_id = tx.last_insert_rowid();
        let mut imported = 0usize;
        let mut line_ids: Vec<String> = Vec::with_capacity(draft.bookings.len());
        let mut new_rows = rows.iter();
        for m in &check.matched {
            let id = match m {
                Some(id) => {
                    copy_value_date(&tx, id, draft.bookings[line_ids.len()].value_date)?;
                    id.clone()
                }
                None => {
                    let Some((row, _)) = new_rows.next() else {
                        return Err(BankError::Refused(
                            "the booking list was not stored: its new lines do not match the check"
                                .to_string(),
                        ));
                    };
                    let hash = row.content_hash();
                    let ordinal = free_ordinal(&tx, &hash)?;
                    imported += insert_row(
                        &tx,
                        row,
                        &hash,
                        ordinal,
                        &draft.source,
                        written_at,
                        Some(statement_id),
                    )?;
                    format!("{hash}-{ordinal}")
                }
            };
            line_ids.push(id);
        }
        let parsed: Vec<ParsedRow> = rows.into_iter().map(|(r, _)| r).collect();
        let mut report = import_report(&parsed, &draft.source, imported, 0);
        report.rows_read = draft.bookings.len();
        report.skipped_duplicates = draft.bookings.len() - imported;
        report.first_date = Some(draft.from);
        report.last_date = Some(draft.to);
        let import_id = record_import(&tx, &report, source_sha256, written_at)?;
        for (b, id) in draft.bookings.iter().zip(&line_ids) {
            record_source(
                &tx,
                &NewSource {
                    transaction_id: Some(id),
                    origin: "statement",
                    import_id: Some(import_id),
                    statement_id: Some(statement_id),
                    line: u64::try_from(b.n).ok(),
                    source_file: &draft.source,
                    booking_date: b.date,
                    value_date: b.value_date,
                    amount_minor: b.amount_minor,
                    currency: &draft.currency,
                    counterparty: &b.counterparty,
                    purpose: b.purpose.as_deref(),
                    raw: &draft.line_text(b),
                    note: None,
                },
                written_at,
            )?;
        }
        record_coverage(
            &tx,
            &NewCoverage {
                account: &check.account,
                from: draft.from,
                to: draft.to,
                firmness: if balance_checked {
                    Firmness::BalanceChecked
                } else {
                    Firmness::NotBalanceChecked
                },
                source_file: &draft.source,
                profile: None,
                statement_id: Some(statement_id),
                import_id,
                last_day_partial: false,
                running_balance_consistent: false,
            },
            written_at,
        )?;
        // The printed balances are anchors: the store proves the period as
        // long as its live bookings close between them.
        for (balance, day, at, row) in [
            (
                draft.opening_minor,
                draft.from,
                AnchorAt::Start,
                "opening balance",
            ),
            (
                draft.closing_minor,
                draft.to,
                AnchorAt::End,
                "closing balance",
            ),
        ] {
            if let Some(balance_minor) = balance {
                record_anchor(
                    &tx,
                    &Anchor {
                        account: check.account.clone(),
                        date: day,
                        balance_minor,
                        currency: draft.currency.clone(),
                        at,
                        by_value_date: check.balance_by == BalanceBy::ValueDate,
                        source: AnchorSource::Statement,
                        source_file: draft.source.clone(),
                        source_row: row.to_string(),
                    },
                    Some(statement_id),
                    Some(import_id),
                    written_at,
                )?;
            }
        }
        if balance_checked {
            reconcile_store(&tx, draft, &check, statement_id)?;
        }
        let firmness = firmness_lines(
            &coverage_view_of(&tx, SCHEMA_VERSION)?,
            &[(check.account.clone(), draft.from, draft.to)],
        );
        tx.commit()?;
        Ok(StatementWritten {
            statement_id,
            imported,
            already_stored: draft.bookings.len() - imported,
            balance_checked,
            firmness,
            check,
        })
    }

    /// The periods of statements stored without printed balances, per
    /// account, oldest first. A period that a balance-checked statement of
    /// the same account and currency covers is left out.
    pub fn unchecked_periods(&self) -> Result<Vec<UncheckedPeriod>> {
        let all = self.statements()?;
        Ok(all
            .iter()
            .filter(|s| !s.balance_checked)
            .filter(|s| {
                !all.iter().any(|c| {
                    c.balance_checked
                        && c.speaks_for(&s.account, &s.currency)
                        && c.from <= s.from
                        && c.to >= s.to
                })
            })
            .map(|s| UncheckedPeriod {
                account: s.account.clone(),
                from: s.from,
                to: s.to,
            })
            .collect())
    }

    /// Re-apply a profile's label mapping to stored rows that were imported
    /// as `other` (for example before the profile knew their label).
    /// Returns the number of rows changed. [`Store::import_with_profile`]
    /// does this inside its own transaction.
    pub fn apply_kind_mapping(&self, profile: &Profile) -> Result<usize> {
        apply_kinds(&self.conn, profile)
    }

    /// Transactions with a booking date in `[from, to]` (either bound
    /// optional), oldest first. Retired bookings are left out.
    pub fn transactions(&self, from: Option<Date>, to: Option<Date>) -> Result<Vec<Transaction>> {
        let live = if self.has_statements() {
            "retired_at IS NULL"
        } else {
            "1 = 1"
        };
        let mut stmt = self.conn.prepare(&format!(
            "SELECT id, account, account_name, booking_date, amount_minor, currency, payee,
                    payee_norm, iban, purpose, kind, category, subcategory, card_time,
                    source_file, imported_at, raw_row
             FROM transactions
             WHERE (?1 IS NULL OR booking_date >= ?1) AND (?2 IS NULL OR booking_date <= ?2)
               AND {live}
             ORDER BY booking_date, id"
        ))?;
        let rows = stmt.query_map(
            params![from.map(|d| d.to_string()), to.map(|d| d.to_string())],
            raw_transaction,
        )?;
        let mut out = Vec::new();
        for raw in rows {
            out.push(raw?.into_transaction()?);
        }
        Ok(out)
    }

    /// Number of stored transactions, retired ones included.
    pub fn count(&self) -> Result<usize> {
        let n: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM transactions", [], |r| r.get(0))?;
        usize::try_from(n).map_err(|_| BankError::Corrupt("negative count".to_string()))
    }

    /// One transaction by id (also a retired one).
    pub fn get(&self, id: &str) -> Result<Option<Transaction>> {
        let raw = self
            .conn
            .query_row(
                "SELECT id, account, account_name, booking_date, amount_minor, currency, payee,
                        payee_norm, iban, purpose, kind, category, subcategory, card_time,
                        source_file, imported_at, raw_row
                 FROM transactions WHERE id = ?1",
                params![id],
                raw_transaction,
            )
            .optional()?;
        raw.map(RawTransaction::into_transaction).transpose()
    }
}

/// Recompute the stored normalized payee with the current rules.
fn refresh_payee_norm(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    let rows: Vec<(String, String)> = {
        let mut stmt = tx.prepare("SELECT id, payee FROM transactions")?;
        let mapped = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut update = tx.prepare("UPDATE transactions SET payee_norm = ?1 WHERE id = ?2")?;
    for (id, payee) in rows {
        update.execute(params![normalize_payee(&payee), id])?;
    }
    Ok(())
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// One source of a booking: a CSV row or a statement line that stated it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BookingSource {
    /// `csv`, `statement`, or `legacy` (the one source kept before
    /// sources were recorded).
    pub origin: String,
    /// The export or statement file.
    pub source_file: String,
    /// Line in the file, or position in the statement list.
    pub line: Option<i64>,
    /// The statement, for a statement line.
    pub statement_id: Option<i64>,
    /// The `imports` row.
    pub import_id: Option<i64>,
    /// Booking date as the source gave it.
    pub booking_date: String,
    /// Value date as the source gave it.
    pub value_date: Option<String>,
    /// Amount as the source gave it.
    pub amount_minor: i64,
    /// Counterparty as the source gave it.
    pub counterparty: String,
    /// Purpose as the source gave it.
    pub purpose: Option<String>,
    /// The original text.
    pub raw: String,
    /// A note, for example why a row was not stored.
    pub note: Option<String>,
}

/// What [`Store::write_statement`] did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StatementWritten {
    /// The statement's row id.
    pub statement_id: i64,
    /// Bookings newly stored.
    pub imported: usize,
    /// Bookings that were stored already.
    pub already_stored: usize,
    /// Whether the bookings add up to the printed balances.
    pub balance_checked: bool,
    /// The check the write was made under.
    pub check: StatementCheck,
    /// What the store proves over the statement period after the write,
    /// one line per stretch, as the import report reads it.
    pub firmness: Vec<String>,
}

/// What happens to one row of an import.
#[derive(Clone, Debug, PartialEq, Eq)]
enum RowFate {
    /// A row with this id is stored.
    Exists(String),
    /// The same booking is stored under another form (the bank changed
    /// its id, the profile maps a bank id now, a label was reworded): the
    /// row is one more source of it.
    AnotherForm(String),
    /// It is this booking stored from a statement.
    Statement(String),
    /// New, under this content hash and ordinal.
    New { hash: String, ordinal: i64 },
    /// Not stored and not lost: kept with its full text until the person
    /// decides ([`Store::accept_held`]).
    Held {
        reason: String,
        candidates: Vec<String>,
        statement_id: Option<i64>,
        /// A probable re-date: the stored booking it probably is.
        same_as: Option<String>,
    },
}

impl RowFate {
    fn is_new(&self) -> bool {
        matches!(self, RowFate::New { .. })
    }
}

/// The key of a CSV row for the match rules.
fn row_key(r: &ParsedRow) -> BookingKey {
    BookingKey {
        account: r.account.clone(),
        date: r.booking_date,
        value_date: r.value_date,
        amount_minor: r.amount_minor,
        currency: r.currency.clone(),
        payee: r.payee.clone(),
        purpose: r.purpose.clone(),
    }
}

/// The fate of each row (see [`Store::import_with_profile`]). Without
/// `current` (a store older than schema 3) only the content hash decides.
fn plan_rows(
    conn: &Connection,
    rows: &[ParsedRow],
    current: bool,
    redate_days: i64,
    notes: &mut Vec<String>,
) -> Result<Vec<RowFate>> {
    let mut ordinals: HashMap<String, i64> = HashMap::new();
    let mut stored_as = conn.prepare(
        "SELECT amount_minor, currency, booking_date, payee FROM transactions WHERE id = ?1",
    )?;
    let mut fates = Vec::with_capacity(rows.len());
    for row in rows {
        let hash = row.content_hash();
        let ordinal = if row.bank_id.is_some() {
            0
        } else {
            let slot = ordinals.entry(hash.clone()).or_insert(0);
            let ordinal = *slot;
            *slot += 1;
            ordinal
        };
        let id = format!("{hash}-{ordinal}");
        let found: Option<(i64, String, String, String)> = stored_as
            .query_row(params![id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()?;
        if let Some((amount, currency, date, payee)) = found {
            if let Some(bid) = &row.bank_id {
                let date = Date::parse_iso(&date)
                    .map_err(|_| BankError::Corrupt(format!("booking date {date:?}")))?;
                notes.extend(bank_id_agrees(row, bid, amount, &currency, date, &payee)?);
            }
            fates.push(RowFate::Exists(id));
        } else {
            fates.push(RowFate::New { hash, ordinal });
        }
    }
    if !current {
        return Ok(fates);
    }
    let stored = stored_bookings(conn, false, true)?;
    let mut claimed: Vec<bool> = stored
        .iter()
        .map(|s| {
            fates
                .iter()
                .any(|f| matches!(f, RowFate::Exists(id) if *id == s.id))
        })
        .collect();
    let bank_ids = stored_bank_ids(conn)?;
    let same_one = |s: &StoredBooking| {
        if s.from_statement {
            RowFate::Statement(s.id.clone())
        } else {
            RowFate::AnotherForm(s.id.clone())
        }
    };
    // The bank's own id, where both carry one.
    for (i, r) in rows.iter().enumerate() {
        let Some(bid) = &r.bank_id else { continue };
        if !fates[i].is_new() {
            continue;
        }
        if let Some(k) = (0..stored.len()).find(|k| {
            !claimed[*k]
                && same_account(&stored[*k].key.account, &r.account)
                && bank_ids.get(&stored[*k].id) == Some(bid)
        }) {
            let s = &stored[k].key;
            notes.extend(bank_id_agrees(
                r,
                bid,
                s.amount_minor,
                &s.currency,
                s.date,
                &s.payee,
            )?);
            claimed[k] = true;
            fates[i] = same_one(&stored[k]);
        }
    }
    // Counted: account, booking date, amount, currency, normalized payee.
    for (i, r) in rows.iter().enumerate() {
        if !fates[i].is_new() {
            continue;
        }
        let payee = normalize_payee(&r.payee);
        if let Some(k) = (0..stored.len()).find(|k| {
            let s = &stored[*k].key;
            !claimed[*k]
                && s.date == r.booking_date
                && s.amount_minor == r.amount_minor
                && s.currency == r.currency
                && same_account(&s.account, &r.account)
                && normalize_payee(&s.payee) == payee
        }) {
            claimed[k] = true;
            fates[i] = same_one(&stored[k]);
        }
    }
    // A booking the person retired, in another form (bank id, or counted
    // by date, amount, currency and payee): it stays retired; the row is
    // counted as "retired, not stored", never stored anew.
    let retired = retired_keys(conn)?;
    let mut retired_claimed = vec![false; retired.len()];
    for (i, r) in rows.iter().enumerate() {
        if !fates[i].is_new() {
            continue;
        }
        let payee = normalize_payee(&r.payee);
        if let Some(k) = (0..retired.len()).find(|k| {
            let (_, key, bid) = &retired[*k];
            !retired_claimed[*k]
                && same_account(&key.account, &r.account)
                && key.amount_minor == r.amount_minor
                && key.currency == r.currency
                && match (bid, &r.bank_id) {
                    (Some(a), Some(b)) => a == b,
                    _ => key.date == r.booking_date && normalize_payee(&key.payee) == payee,
                }
        }) {
            retired_claimed[k] = true;
            fates[i] = RowFate::Exists(retired[k].0.clone());
        }
    }
    // Inside a balance-checked period, for rows in the statement's
    // currency: date (as the statement balances) and amount decide; a row
    // left over is held.
    for st in statements_of(conn)?.iter().filter(|s| s.balance_checked) {
        let date_of = |k: &BookingKey| st.balance_by.date_of(k.date, k.value_date);
        let inside = |k: &BookingKey| {
            st.speaks_for(&k.account, &k.currency) && st.from <= date_of(k) && date_of(k) <= st.to
        };
        let lines: Vec<usize> = (0..rows.len())
            .filter(|i| fates[*i].is_new() && inside(&row_key(&rows[*i])))
            .collect();
        if lines.is_empty() {
            continue;
        }
        let cands: Vec<usize> = (0..stored.len())
            .filter(|k| !claimed[*k] && inside(&stored[*k].key))
            .collect();
        let keys: Vec<BookingKey> = lines.iter().map(|i| row_key(&rows[*i])).collect();
        let cand_keys: Vec<BookingKey> = cands.iter().map(|k| stored[*k].key.clone()).collect();
        let pairs = pair_by_date_and_amount(&keys, &cand_keys, &date_of);
        for (i, p) in pairs.iter().enumerate() {
            if let Some(c) = p {
                claimed[cands[*c]] = true;
                fates[lines[i]] = same_one(&stored[cands[*c]]);
            }
        }
        for (i, p) in pairs.iter().enumerate() {
            if p.is_some() {
                continue;
            }
            let near_ones: Vec<String> = (0..stored.len())
                .filter(|k| !claimed[*k] && near(&keys[i], &stored[*k].key))
                .map(|k| stored[k].id.clone())
                .collect();
            fates[lines[i]] = RowFate::Held {
                reason: format!(
                    "inside {} to {}, where the stored bookings add up to the printed balances of statement {}, and no stored booking there has this date and amount",
                    st.from, st.to, st.source_file
                ),
                candidates: near_ones,
                statement_id: Some(st.id),
                same_as: None,
            };
        }
    }
    // Outside proven periods: only what is certain pairs with a statement
    // booking; anything that could be one is held.
    let open: Vec<usize> = (0..rows.len()).filter(|i| fates[*i].is_new()).collect();
    let from_statements: Vec<usize> = (0..stored.len())
        .filter(|k| !claimed[*k] && stored[*k].from_statement)
        .collect();
    if !open.is_empty() && !from_statements.is_empty() {
        let keys: Vec<BookingKey> = open.iter().map(|i| row_key(&rows[*i])).collect();
        let st_keys: Vec<BookingKey> = from_statements
            .iter()
            .map(|k| stored[*k].key.clone())
            .collect();
        for (j, p) in pair_carefully(&keys, &st_keys).into_iter().enumerate() {
            let i = open[j];
            match p {
                Pairing::Paired(c) => {
                    claimed[from_statements[c]] = true;
                    fates[i] = same_one(&stored[from_statements[c]]);
                }
                Pairing::Undecided(cs) => {
                    let s = &stored[from_statements[cs[0]]];
                    fates[i] = RowFate::Held {
                        reason: format!(
                            "probably the booking {} stored from statement {} (same day and amount, the texts are not certainly the same)",
                            crate::ids::mark(&s.id),
                            s.source_file
                        ),
                        candidates: cs
                            .iter()
                            .map(|c| stored[from_statements[*c]].id.clone())
                            .collect(),
                        statement_id: None,
                        same_as: None,
                    };
                }
                Pairing::New => {
                    let near_ones: Vec<String> = from_statements
                        .iter()
                        .filter(|k| !claimed[**k] && near(&keys[j], &stored[**k].key))
                        .map(|k| stored[*k].id.clone())
                        .collect();
                    if let Some(first) = near_ones.first() {
                        fates[i] = RowFate::Held {
                            reason: format!(
                                "probably the booking {first} stored from a statement (same amount, at most {NEAR_DAYS} days apart)"
                            ),
                            candidates: near_ones,
                            statement_id: None,
                            same_as: None,
                        };
                    }
                }
            }
        }
    }
    hold_redates(rows, &stored, redate_days, &mut claimed, &mut fates);
    Ok(fates)
}

/// The re-date window of two bookings of the same amount: `same_payee`
/// days (the profile's `redate_days`, by default
/// [`crate::profile::DEFAULT_REDATE_DAYS`]) with the same normalised
/// payee, [`NEAR_DAYS`] with another wording.
fn redate_window(a: &str, b: &str, same_payee: i64) -> i64 {
    if normalize_payee(a) == normalize_payee(b) {
        same_payee
    } else {
        NEAR_DAYS
    }
}

/// A probable re-date: a row of the file that pairs with nothing and a
/// live stored booking of its account, inside the file's own date range,
/// that no row pairs with, of the same amount and currency, at most
/// `redate_days` apart with the same normalised payee (the profile's, by
/// default [`crate::profile::DEFAULT_REDATE_DAYS`]) or
/// [`NEAR_DAYS`] with another (the kind may differ), matched one to one (a
/// row with two such bookings, or a booking with two such rows, is
/// matched to none). Such a row is held, never stored and never a
/// refusal: a pending card payment booked under another date, a reworded
/// payee.
fn hold_redates(
    rows: &[ParsedRow],
    stored: &[StoredBooking],
    redate_days: i64,
    claimed: &mut [bool],
    fates: &mut [RowFate],
) {
    let spans = account_spans(rows);
    let inside = |account: &str, d: Date| {
        spans
            .iter()
            .any(|(a, from, to)| a == account && *from <= d && d <= *to)
    };
    let cands: Vec<Vec<usize>> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            if !fates[i].is_new() {
                return Vec::new();
            }
            (0..stored.len())
                .filter(|k| {
                    let s = &stored[*k].key;
                    !claimed[*k]
                        && same_account(&s.account, &r.account)
                        && s.amount_minor == r.amount_minor
                        && s.currency == r.currency
                        && s.date.days_since(r.booking_date).abs()
                            <= redate_window(&s.payee, &r.payee, redate_days)
                        && inside(&r.account, s.date)
                })
                .collect()
        })
        .collect();
    for i in 0..rows.len() {
        let [k] = cands[i].as_slice() else { continue };
        let k = *k;
        if cands.iter().filter(|c| c.contains(&k)).count() != 1 {
            continue;
        }
        let s = &stored[k];
        claimed[k] = true;
        fates[i] = RowFate::Held {
            reason: format!(
                "probably the stored booking {} under another date or wording (stored: {} {} {}; file: {} {} {})",
                crate::ids::mark(&s.id),
                s.key.date,
                crate::amount::format_amount(s.key.amount_minor, &s.key.currency),
                crate::probe::mask_numbers(&s.key.payee),
                rows[i].booking_date,
                crate::amount::format_amount(rows[i].amount_minor, &rows[i].currency),
                crate::probe::mask_numbers(&rows[i].payee)
            ),
            candidates: vec![s.id.clone()],
            statement_id: None,
            same_as: Some(s.id.clone()),
        };
    }
}

/// A row and a stored booking with the same bank id are one booking when
/// amount and currency agree and the dates are at most [`NEAR_DAYS`]
/// apart, whatever the payee (another wording is a note). The same id and
/// amount further apart is a column that repeats across bookings, and the
/// same id with another amount is no booking id: both refuse the import,
/// never paired or skipped.
fn bank_id_agrees(
    row: &ParsedRow,
    bank_id: &str,
    amount: i64,
    currency: &str,
    date: Date,
    payee: &str,
) -> Result<Option<String>> {
    let days = row.booking_date.days_since(date).abs();
    if row.amount_minor == amount && row.currency == currency {
        if days <= NEAR_DAYS {
            let same_payee = normalize_payee(&row.payee) == normalize_payee(payee)
                || crate::matching::counterparty_match(&row.payee, payee);
            return Ok((!same_payee).then(|| {
                format!(
                    "line {}: the bank id {:?} names the stored booking of {date} whose counterparty reads {:?}, here {:?}; taken as the same booking",
                    row.line,
                    crate::probe::mask_numbers(bank_id),
                    crate::probe::mask_numbers(payee),
                    crate::probe::mask_numbers(&row.payee)
                )
            }));
        }
        // The same amount on another date or for another payee: the
        // column repeats across bookings (a mandate reference, a monthly
        // fee), so it is not a booking id.
        return Err(BankError::Refused(format!(
            "nothing was imported: line {} ({}, {}) has the bank id {:?} of a stored booking of {date} ({}) with the same amount; a bank id names one booking, and this column repeats across bookings (a mandate reference or a monthly fee, for example), so it is no booking id: remove bank_id from the profile",
            row.line,
            row.booking_date,
            crate::probe::mask_numbers(&row.payee),
            crate::probe::mask_numbers(bank_id),
            crate::probe::mask_numbers(payee)
        )));
    }
    Err(BankError::Refused(format!(
        "nothing was imported: line {} has the bank id {:?} of a stored booking of {} {currency}, but {} {}; a bank id names one booking, so the profile's bank_id column is not the bank's own id: map no bank_id, or a column that names each booking once",
        row.line,
        crate::probe::mask_numbers(bank_id),
        crate::amount::format_amount(amount, currency),
        crate::amount::format_amount(row.amount_minor, &row.currency),
        row.currency
    )))
}

/// See [`Store::account_problems`].
fn account_problems_of(conn: &Connection, rows: &[ParsedRow]) -> Result<Vec<String>> {
    let stored: Vec<String> = {
        let mut stmt = conn.prepare("SELECT DISTINCT account FROM transactions")?;
        let found = stmt.query_map([], |r| r.get(0))?;
        found.collect::<rusqlite::Result<Vec<String>>>()?
    };
    let mut out = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for r in rows {
        if seen.contains(&r.account.as_str()) {
            continue;
        }
        seen.push(&r.account);
        if stored.iter().any(|s| same_account(s, &r.account)) {
            continue;
        }
        let like: Vec<String> = stored
            .iter()
            .filter(|s| crate::matching::account_resembles(&r.account, s))
            .map(|s| crate::findings::masked_account(s))
            .collect();
        if !like.is_empty() {
            out.push(format!(
                "the account {} of the file is no stored account but looks like the stored account {} (its digits end that number): name the account in the profile as it is stored (default_account or the account column), so it does not become a second account",
                crate::probe::mask_numbers(&r.account),
                like.join(", ")
            ));
        }
    }
    Ok(out)
}

/// What an import is told besides its rows: the person's local date
/// and whether they accepted readings that disagree.
/// The largest store a dry run copies into memory without
/// `--allow-large`: 256 MB.
pub const DRY_RUN_COPY_LIMIT: u64 = 256 * 1024 * 1024;

/// Whether a store of `bytes` may be copied into memory for a dry run: a
/// pure decision on the size.
pub fn copy_size_problem(bytes: u64, allow_large: bool) -> Option<String> {
    (bytes > DRY_RUN_COPY_LIMIT && !allow_large).then(|| {
        format!(
            "the store is {} MB; a dry run copies it into memory and would need about that much; above {} MB it does not run: `--allow-large` on the command line runs it anyway (the import itself needs no copy)",
            bytes.div_ceil(1024 * 1024),
            DRY_RUN_COPY_LIMIT / (1024 * 1024)
        )
    })
}

#[derive(Default)]
struct ImportRun {
    today: Option<Date>,
    accept_mismatch: bool,
    /// A dry run on a copy of the store: the refusals are in the report,
    /// not raised, so that the copy shows every count.
    dry: bool,
    /// Refusals raised before the rows (rows the profile refused).
    read_refusals: Vec<String>,
    /// Rows that took the file's one account.
    accounts_filled: usize,
    /// Pending rows not stored.
    pending: usize,
}

/// A CSV export read leniently, for [`Store::import_read`] and
/// [`Store::dry_run_read`]: the one import of the command line and of a
/// session, and its dry run.
#[derive(Clone, Copy, Debug)]
pub struct ReadImport<'a> {
    /// The read.
    pub read: &'a crate::csv_import::CsvRead,
    /// The file's name.
    pub file: &'a str,
    /// The file's SHA-256.
    pub sha256: &'a str,
    /// The profile that read it.
    pub profile: &'a Profile,
    /// The time of the import.
    pub now: &'a str,
    /// The local today (rows after tomorrow refuse the import).
    pub today: Option<Date>,
    /// The person accepted readings that disagree (command line only).
    pub accept_mismatch: bool,
}

fn read_run(i: &ReadImport<'_>, dry: bool) -> ImportRun {
    ImportRun {
        today: i.today,
        accept_mismatch: i.accept_mismatch,
        dry,
        read_refusals: crate::report::read_refusal(i.read).into_iter().collect(),
        accounts_filled: i.read.accounts_filled,
        pending: i.read.pending,
    }
}

/// Days left out at the end of the stored range: the last export may not
/// have had them all.
const STORED_TAIL_DAYS: i64 = 3;

/// One account of a file against the store over their common date range:
/// the file's own range without its first and last day, and the stored
/// live bookings' range without its last [`STORED_TAIL_DAYS`] days (tails
/// are partial).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Overlap {
    /// The account, masked.
    pub account: String,
    /// Whether the file and the store could be compared.
    pub state: OverlapState,
    /// First day compared (when compared).
    pub from: Option<Date>,
    /// Last day compared (when compared).
    pub to: Option<Date>,
    /// Stored live bookings in the range.
    pub stored: usize,
    /// Of them, the ones a row of the file is (by content, bank id or
    /// another form).
    pub matched: usize,
    /// Stored bookings in the range no row of the file is.
    pub missing: usize,
    /// Rows of the file in the range that are no stored booking.
    pub unmatched_rows: usize,
    /// The file's currency and that of the stored bookings, when they differ:
    /// none is in the file's, the likely reason that nothing matches, or
    /// [`OverlapState::WrongCurrency`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currencies: Option<[String; 2]>,
    /// Up to five stored bookings beside the closest row of the file
    /// (same amount or its opposite within two days, or same date and
    /// payee with another amount).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub closest: Vec<String>,
    /// Up to five of the stored bookings no row pairs with: id, date,
    /// amount and payee (masked).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing_shown: Vec<String>,
    /// The ids of the stored bookings no row pairs with (for "check for
    /// twins" after the person accepted a mismatch); in the wrong currency
    /// those that rows of the file equal.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing_ids: Vec<String>,
}

/// Whether an account of a file could be compared with the store.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum OverlapState {
    /// The account has no stored booking yet.
    NothingStored,
    /// The file's dates and the stored ones do not meet.
    NoOverlap,
    /// They meet on `days` days, all inside the tails left out.
    TooShort { days: i64 },
    /// Most rows equal stored bookings in another currency: the file or
    /// those bookings were probably read with the wrong profile.
    WrongCurrency,
    /// Compared over `from` to `to`.
    Compared,
}

impl Overlap {
    /// The two readings disagree: the file has rows the store lacks and
    /// lacks bookings the store has, inside the same range (never on an
    /// older store's dry run), or it was read in the wrong currency.
    pub fn disagrees(&self) -> bool {
        self.state == OverlapState::WrongCurrency
            || self.state == OverlapState::Compared && self.unmatched_rows > 0 && self.missing > 0
    }

    /// What the person checks after accepting a mismatch, with the ids.
    pub(crate) fn to_check(&self) -> String {
        let ids: Vec<String> = self
            .missing_ids
            .iter()
            .map(|id| crate::ids::mark(id))
            .collect();
        let what = match (&self.currencies, self.state) {
            (Some([file, stored]), OverlapState::WrongCurrency) => format!(
                "check the currency: these stored bookings in {stored} equal rows of the file now stored in {file}; the person checks which currency is right"
            ),
            _ => "check for twins: retire the one that is wrong; stored bookings without a matching row".to_string(),
        };
        format!("{what}: {}", ids.join(", "))
    }

    /// What the comparison found, in one sentence (with the closest pairs
    /// when the readings disagree).
    pub fn sentence(&self) -> String {
        self.sentence_with(true)
    }

    /// [`Overlap::sentence`] without what the import report has fields
    /// of its own for (what the file lacks, late bookings).
    pub fn comparison(&self) -> String {
        self.sentence_with(false)
    }

    fn sentence_with(&self, tails: bool) -> String {
        let [file, held] = self.currencies.clone().unwrap_or_default();
        let (from, to) = match (self.state, self.from, self.to) {
            (OverlapState::NothingStored, _, _) => {
                return format!(
                    "account {}: nothing stored yet for this account",
                    self.account
                );
            }
            (OverlapState::NoOverlap, _, _) => {
                return format!(
                    "account {}: overlap with stored bookings: none",
                    self.account
                );
            }
            (OverlapState::TooShort { days }, _, _) => {
                return format!(
                    "account {}: overlap with stored bookings too short to compare ({days} days)",
                    self.account
                );
            }
            (OverlapState::WrongCurrency, _, _) => {
                return format!(
                    "account {}: {} rows of the file equal stored bookings in {held}, the file is read as {file}: either the profile or the stored bookings have the wrong currency, or both are real (a monthly fee, for example)",
                    self.account,
                    self.missing_ids.len()
                );
            }
            (OverlapState::Compared, Some(f), Some(t)) => (f, t),
            (OverlapState::Compared, _, _) => return format!("account {}", self.account),
        };
        let mut s = format!(
            "account {}, {from} to {to}: of {} stored bookings in the file's range, {} are matched by rows of the file; {} rows of the file match nothing",
            self.account, self.stored, self.matched, self.unmatched_rows
        );
        if self.disagrees() {
            s.push_str("; the file and the store read this range differently");
            let currency = if self.currencies.is_some() {
                let _ = write!(
                    s,
                    ": the file is in {file}, the stored bookings of this account are in {held}"
                );
                "currency, the "
            } else {
                ""
            };
            let _ = write!(
                s,
                " (check the {currency}sign, the date format and the payee column of the profile)"
            );
            if !self.closest.is_empty() {
                let _ = write!(s, "; stored against file: {}", self.closest.join("; "));
            }
        } else if !tails {
        } else if self.missing > 0 {
            let _ = write!(
                s,
                "; the file lacks {} of its own date range (a filtered or partial export); nothing of it is changed: {}",
                stored_bookings_count(self.missing),
                self.missing_shown.join("; ")
            );
        } else if self.unmatched_rows > 0 {
            let _ = write!(
                s,
                "; {} rows dated inside a range that was already imported (late bookings) are stored",
                self.unmatched_rows
            );
        }
        s
    }
}

/// See [`Overlap`]. `fates` are the rows' fates from [`plan_rows`]; a
/// held probable re-date counts on neither side.
fn overlaps_of(conn: &Connection, rows: &[ParsedRow], fates: &[RowFate]) -> Result<Vec<Overlap>> {
    let stored = stored_bookings(conn, false, has_current_schema(conn)?)?;
    let referenced: Vec<&str> = fates
        .iter()
        .filter_map(|f| match f {
            RowFate::Exists(id) | RowFate::AnotherForm(id) | RowFate::Statement(id) => {
                Some(id.as_str())
            }
            RowFate::Held {
                same_as: Some(id), ..
            } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    let mut out = Vec::new();
    for (account, file_from, file_to) in account_spans(rows) {
        let mut mine: Vec<&StoredBooking> = stored
            .iter()
            .filter(|s| same_account(&s.key.account, &account))
            .collect();
        // A file has one currency and is compared with the bookings in it.
        // When the account has none, it is compared with all of them: that
        // refuses a profile with the wrong currency.
        let of_file = rows.iter().find(|r| r.account == account);
        let of_file = of_file.map_or("", |r| r.currency.as_str());
        let held: BTreeSet<&str> = mine.iter().map(|s| s.key.currency.as_str()).collect();
        let foreign = !held.contains(of_file);
        if !foreign {
            mine.retain(|s| s.key.currency == of_file);
        }
        let empty = |state| Overlap {
            account: crate::findings::masked_account(&account),
            state,
            from: None,
            to: None,
            stored: 0,
            matched: 0,
            missing: 0,
            unmatched_rows: 0,
            currencies: None,
            closest: Vec::new(),
            missing_shown: Vec::new(),
            missing_ids: Vec::new(),
        };
        // A bank's files look alike in every currency: rows that equal bookings
        // in another were read with its profile, or these were. A few may be a
        // monthly fee in both: it takes most of those dated in their range.
        let own = mine.iter().filter(|s| referenced.contains(&s.id.as_str()));
        let own = own.count();
        let digits = crate::amount::currency_minor_digits;
        let others = held
            .iter()
            .filter(|c| **c != of_file && digits(c).is_some() && digits(c) == digits(of_file));
        let equal = others.filter_map(|c| {
            let mut left: Vec<&StoredBooking> = stored.iter().collect();
            left.retain(|s| s.key.currency == *c && same_account(&s.key.account, &account));
            let ours = rows.iter().filter(|r| r.account == account);
            let from = left.iter().map(|s| s.key.date).min()?;
            let to = left.iter().map(|s| s.key.date).max()?;
            let dated = |r: &&ParsedRow| from <= r.booking_date && r.booking_date <= to;
            let inside = ours.clone().filter(dated).count();
            let ids = ours.filter_map(|r| {
                let at = left.iter().position(|s| {
                    s.key.date == r.booking_date
                        && s.key.amount_minor == r.amount_minor
                        && normalize_payee(&s.key.payee) == normalize_payee(&r.payee)
                })?;
                Some(left.swap_remove(at).id.clone())
            });
            let ids: Vec<String> = ids.collect();
            (ids.len() > own.max(1) && 2 * ids.len() > inside).then_some((ids, c))
        });
        if let Some((ids, c)) = equal.max_by_key(|(ids, _)| ids.len()) {
            let mut o = empty(OverlapState::WrongCurrency);
            o.currencies = Some([of_file.to_string(), c.to_string()]);
            o.missing_ids = ids;
            out.push(o);
            continue;
        }
        let (Some(s_from), Some(s_to)) = (
            mine.iter().map(|s| s.key.date).min(),
            mine.iter().map(|s| s.key.date).max(),
        ) else {
            out.push(empty(OverlapState::NothingStored));
            continue;
        };
        let (meet_from, meet_to) = (file_from.max(s_from), file_to.min(s_to));
        if meet_from > meet_to {
            out.push(empty(OverlapState::NoOverlap));
            continue;
        }
        let from = file_from.add_days(1).max(s_from);
        let to = file_to.add_days(-1).min(s_to.add_days(-STORED_TAIL_DAYS));
        if from > to {
            out.push(empty(OverlapState::TooShort {
                days: meet_to.days_since(meet_from) + 1,
            }));
            continue;
        }
        let inside = |d: Date| from <= d && d <= to;
        let in_range: Vec<&&StoredBooking> = mine.iter().filter(|s| inside(s.key.date)).collect();
        let missing: Vec<&&StoredBooking> = in_range
            .iter()
            .copied()
            .filter(|s| !referenced.contains(&s.id.as_str()))
            .collect();
        let new_rows: Vec<&ParsedRow> = rows
            .iter()
            .zip(fates)
            .filter(|(r, f)| r.account == account && f.is_new() && inside(r.booking_date))
            .map(|(r, _)| r)
            .collect();
        let mut closest = Vec::new();
        if !new_rows.is_empty() {
            for s in missing.iter().take(5) {
                let k = &s.key;
                let near = new_rows.iter().find(|r| {
                    (r.amount_minor.abs() == k.amount_minor.abs()
                        && r.booking_date.days_since(k.date).abs() <= NEAR_DAYS)
                        || (r.booking_date == k.date
                            && normalize_payee(&r.payee) == normalize_payee(&k.payee))
                });
                if let Some(r) = near {
                    closest.push(format!(
                        "{} {} {} | line {} {} {} {}",
                        k.date,
                        amount_shown(k.amount_minor, &k.currency, foreign),
                        crate::probe::mask_numbers(&k.payee),
                        r.line,
                        r.booking_date,
                        amount_shown(r.amount_minor, &r.currency, foreign),
                        crate::probe::mask_numbers(&r.payee)
                    ));
                }
            }
        }
        out.push(Overlap {
            account: crate::findings::masked_account(&account),
            state: OverlapState::Compared,
            from: Some(from),
            to: Some(to),
            stored: in_range.len(),
            matched: in_range.len() - missing.len(),
            missing: missing.len(),
            unmatched_rows: new_rows.len(),
            currencies: foreign.then(|| {
                let held: Vec<&str> = held.into_iter().collect();
                [of_file.to_string(), held.join(" and ")]
            }),
            closest,
            missing_shown: missing
                .iter()
                .take(5)
                .map(|s| booking_shown(s, foreign))
                .collect(),
            missing_ids: missing.iter().map(|s| s.id.clone()).collect(),
        });
    }
    Ok(out)
}

/// Two live bookings of one account with the same amount, currency and
/// normalised payee at most [`crate::profile::DEFAULT_REDATE_DAYS`] days apart, where an
/// import confirms `confirmed` and covers the date of `phantom` without
/// having it: `phantom` may be an earlier pending form of `confirmed`, or
/// a second real payment. A lead, not a claim: only named; the person
/// checks, then keeps both or retires one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Twin {
    /// The booking the export lacks.
    pub phantom: String,
    /// It in one phrase: id (date, amount, payee masked).
    pub phantom_shown: String,
    /// The booking the export confirms.
    pub confirmed: String,
    /// It in one phrase.
    pub confirmed_shown: String,
    /// The latest import that confirms `confirmed` and lacks `phantom`.
    pub import_id: i64,
}

impl Twin {
    /// What it may be and what the person can do, in one sentence.
    pub fn sentence(&self) -> String {
        format!(
            "{} may be an earlier pending form of {}, or a second real payment: check, then keep both: `europenny bank keep-both {} {}`, or retire it on the person's word: `europenny bank retire {} --reason ...`",
            self.phantom_shown,
            self.confirmed_shown,
            crate::ids::mark(&self.phantom),
            crate::ids::mark(&self.confirmed),
            crate::ids::mark(&self.phantom)
        )
    }
}

/// The acknowledgement key under which the person kept two bookings.
fn keep_both_key(a: &str, b: &str) -> String {
    let (x, y) = if a <= b { (a, b) } else { (b, a) };
    format!("keep-both:{x}:{y}")
}

/// See [`Twin`].
fn possible_twins_of(conn: &Connection) -> Result<Vec<Twin>> {
    let live = stored_bookings(conn, false, true)?;
    let mut imports_of: HashMap<String, Vec<i64>> = HashMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT transaction_id, import_id FROM booking_sources
             WHERE transaction_id IS NOT NULL AND import_id IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        for row in rows {
            let (id, import) = row?;
            imports_of.entry(id).or_default().push(import);
        }
    }
    let mut covered: Vec<(i64, String, Date, Date)> = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT import_id, account, period_from, period_to FROM coverage
             WHERE import_id IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            let (import, account, from, to) = row?;
            let parse = |d: &str| {
                Date::parse_iso(d).map_err(|_| BankError::Corrupt(format!("coverage date {d:?}")))
            };
            covered.push((import, account, parse(&from)?, parse(&to)?));
        }
    }
    let kept: HashSet<String> = {
        let mut stmt = conn.prepare(
            "SELECT finding_id FROM acknowledgements WHERE finding_id LIKE 'keep-both:%'",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<HashSet<String>>>()?
    };
    // Only bookings of one amount, currency and payee can be twins: they
    // are grouped first, and pairs are compared inside a group only.
    let mut groups: HashMap<(i64, &str, String), Vec<usize>> = HashMap::new();
    let mut group_of: Vec<(i64, &str, String)> = Vec::with_capacity(live.len());
    for (i, b) in live.iter().enumerate() {
        let key = (
            b.key.amount_minor,
            b.key.currency.as_str(),
            normalize_payee(&b.key.payee),
        );
        groups.entry(key.clone()).or_default().push(i);
        group_of.push(key);
    }
    let none = Vec::new();
    let mut out = Vec::new();
    for (i, a) in live.iter().enumerate() {
        let Some(group) = groups.get(&group_of[i]) else {
            continue;
        };
        if group.len() < 2 {
            continue;
        }
        for &j in group {
            let b = &live[j];
            let (ka, kb) = (&a.key, &b.key);
            if i == j
                || ka.date.days_since(kb.date).abs() > crate::profile::DEFAULT_REDATE_DAYS
                || !same_account(&ka.account, &kb.account)
                || kept.contains(&keep_both_key(&a.id, &b.id))
            {
                continue;
            }
            let of_a = imports_of.get(&a.id).unwrap_or(&none);
            let confirming = imports_of
                .get(&b.id)
                .unwrap_or(&none)
                .iter()
                .filter(|i| !of_a.contains(i))
                .filter(|i| {
                    covered.iter().any(|(import, account, from, to)| {
                        import == *i
                            && same_account(account, &ka.account)
                            && *from <= ka.date
                            && ka.date <= *to
                    })
                })
                .max();
            if let Some(import_id) = confirming {
                let several = live.iter().any(|o| {
                    o.key.currency != ka.currency && same_account(&o.key.account, &ka.account)
                });
                out.push(Twin {
                    phantom: a.id.clone(),
                    phantom_shown: booking_shown(a, several),
                    confirmed: b.id.clone(),
                    confirmed_shown: booking_shown(b, several),
                    import_id: *import_id,
                });
            }
        }
    }
    Ok(out)
}

/// "1 stored booking", "N stored bookings".
fn stored_bookings_count(n: usize) -> String {
    if n == 1 {
        "1 stored booking".to_string()
    } else {
        format!("{n} stored bookings")
    }
}

/// An amount, with its currency when `named`: where more than one may be
/// meant.
fn amount_shown(minor: i64, currency: &str, named: bool) -> String {
    let amount = crate::amount::format_amount(minor, currency);
    if named {
        format!("{amount} {currency}")
    } else {
        amount
    }
}

/// A stored booking in one phrase: id (date, amount, payee masked), the
/// amount with its currency when `named`.
fn booking_shown(s: &StoredBooking, named: bool) -> String {
    format!(
        "{} ({}, {}, {})",
        crate::ids::mark(&s.id),
        s.key.date,
        amount_shown(s.key.amount_minor, &s.key.currency, named),
        crate::probe::mask_numbers(&s.key.payee)
    )
}

/// Whether the store has its current schema's tables (retired, statements).
fn has_current_schema(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM pragma_table_info('transactions') WHERE name = 'retired_at')",
        [],
        |r| r.get(0),
    )?)
}

/// The bookings the person retired: id, match key and bank id.
fn retired_keys(conn: &Connection) -> Result<Vec<(String, BookingKey, Option<String>)>> {
    let mut stmt = conn.prepare(
        "SELECT id, account, booking_date, amount_minor, currency, payee, bank_id
         FROM transactions WHERE retired_at IS NOT NULL ORDER BY booking_date, id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, Option<String>>(6)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, account, date, amount_minor, currency, payee, bid) = row?;
        let date = Date::parse_iso(&date)
            .map_err(|_| BankError::Corrupt(format!("booking date {date:?}")))?;
        out.push((
            id,
            BookingKey {
                account,
                date,
                value_date: None,
                amount_minor,
                currency,
                payee,
                purpose: None,
            },
            bid,
        ));
    }
    Ok(out)
}

/// The bank ids of live stored bookings, by booking id.
fn stored_bank_ids(conn: &Connection) -> Result<HashMap<String, String>> {
    let mut stmt = conn.prepare(
        "SELECT id, bank_id FROM transactions WHERE bank_id IS NOT NULL AND retired_at IS NULL",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<HashMap<_, _>>>()?)
}

/// Per account, in file order: its first and last booking date.
fn account_spans(rows: &[ParsedRow]) -> Vec<(String, Date, Date)> {
    let mut out: Vec<(String, Date, Date)> = Vec::new();
    for r in rows {
        match out.iter_mut().find(|(a, _, _)| *a == r.account) {
            Some((_, from, to)) => {
                *from = (*from).min(r.booking_date);
                *to = (*to).max(r.booking_date);
            }
            None => out.push((r.account.clone(), r.booking_date, r.booking_date)),
        }
    }
    out
}

/// The first ordinal under `hash` that no stored row uses.
fn free_ordinal(conn: &Connection, hash: &str) -> Result<i64> {
    let mut exists = conn.prepare_cached("SELECT 1 FROM transactions WHERE id = ?1")?;
    let mut ordinal = 0;
    while exists.exists(params![format!("{hash}-{ordinal}")])? {
        ordinal += 1;
    }
    Ok(ordinal)
}

/// A profile's label mapping applied to stored rows of kind `other`.
fn apply_kinds(conn: &Connection, profile: &Profile) -> Result<usize> {
    let mut changed = 0;
    for (label, kind) in &profile.kinds {
        changed += conn.execute(
            "UPDATE transactions SET kind = ?1 WHERE kind = 'other' AND TRIM(kind_raw) = ?2",
            params![kind.as_str(), label.trim()],
        )?;
    }
    Ok(changed)
}

/// The store after writing a balance-checked statement, before commit: the
/// live bookings linked to the statement add up to closing minus opening,
/// and every other live booking of the account in the statement's currency
/// in the period (by the date the statement balances by) is one of them,
/// unless a balance-checked statement of a period that does not overlap
/// this one has it as a line.
fn reconcile_store(
    conn: &Connection,
    draft: &StatementDraft,
    check: &StatementCheck,
    statement_id: i64,
) -> Result<()> {
    let linked: Vec<(String, i64)> = {
        let mut stmt = conn.prepare(
            "SELECT DISTINCT t.id, t.amount_minor FROM transactions t
             JOIN booking_sources s ON s.transaction_id = t.id
             WHERE s.statement_id = ?1 AND t.retired_at IS NULL",
        )?;
        let rows = stmt.query_map(params![statement_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    if let (Some(open), Some(close)) = (draft.opening_minor, draft.closing_minor) {
        let sum = linked
            .iter()
            .map(|(_, a)| *a)
            .fold(0i64, i64::saturating_add);
        let want = close.saturating_sub(open);
        if sum != want {
            return Err(BankError::Refused(format!(
                "the booking list was not stored: the stored bookings of the statement would add up to {sum} minor units, the printed balances to {want}"
            )));
        }
    }
    // Each linked booking is this statement's alone, unless it lies in the
    // period of every balance-checked statement that has it as a line; one
    // dated outside this period (a `same_as` across the edge) may not lie
    // in the period of another balance-checked statement of its currency.
    let others: Vec<StatementRecord> = statements_of(conn)?
        .into_iter()
        .filter(|s| {
            s.balance_checked
                && s.id != statement_id
                && s.speaks_for(&check.account, &draft.currency)
        })
        .collect();
    for (id, _) in &linked {
        let Some(b) = live_booking(conn, id)? else {
            continue;
        };
        let at = check.balance_by.date_of(b.key.date, b.key.value_date);
        let inside = at >= draft.from && at <= draft.to;
        let links = linked_statements(conn, id)?;
        for o in &others {
            let at_o = o.balance_by.date_of(b.key.date, b.key.value_date);
            let in_o = o.from <= at_o && at_o <= o.to;
            if links.contains(&o.id) && !(inside && in_o) {
                return Err(BankError::Refused(format!(
                    "the booking list was not stored: the booking {id} is a line of the balance-checked statement {} ({} to {}) already; one booking is the line of two statements only where it lies in both periods",
                    o.source_file, o.from, o.to
                )));
            }
            if !inside && in_o {
                return Err(BankError::Refused(format!(
                    "the booking list was not stored: the booking {id} is dated {at}, outside this statement's period and inside the period of the balance-checked statement {} ({} to {}); a same_as across the period edge needs the neighbouring period to be unproven",
                    o.source_file, o.from, o.to
                )));
            }
        }
    }
    let stray: Vec<String> = stored_bookings(conn, false, true)?
        .into_iter()
        .filter(|b| same_account(&b.key.account, &check.account))
        .filter(|b| b.key.currency == draft.currency)
        .filter(|b| {
            let at = check.balance_by.date_of(b.key.date, b.key.value_date);
            at >= draft.from && at <= draft.to
        })
        .filter(|b| !linked.iter().any(|(id, _)| *id == b.id))
        .filter(|b| {
            !b.proven_by.as_ref().is_some_and(|p| {
                p.statement_id != statement_id && (p.to < draft.from || p.from > draft.to)
            })
        })
        .map(|b| b.id)
        .collect();
    if let Some(first) = stray.first() {
        return Err(BankError::Refused(format!(
            "the booking list was not stored: {} stored booking(s) in the period would not be on the statement, first {first}",
            stray.len()
        )));
    }
    Ok(())
}

/// Insert one row planned as new; 1 when stored. A row whose id is stored
/// already is an error, so the whole transaction rolls back: a row planned
/// as new is never skipped silently. `statement` is the statement id for a
/// statement booking.
fn insert_row(
    conn: &Connection,
    row: &ParsedRow,
    hash: &str,
    ordinal: i64,
    source_file: &str,
    imported_at: &str,
    statement: Option<i64>,
) -> Result<usize> {
    let id = format!("{hash}-{ordinal}");
    let mut insert = conn.prepare_cached(
        "INSERT INTO transactions (
            id, content_hash, ordinal, account, account_name, booking_date,
            amount_minor, currency, payee, payee_norm, iban, purpose, kind,
            kind_raw, category, subcategory, card_time, source_file,
            imported_at, raw_row, statement_id, value_date, bank_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13,
                 ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23)
         ON CONFLICT (id) DO NOTHING",
    )?;
    let stored = insert.execute(params![
        id,
        hash,
        ordinal,
        row.account,
        row.account_name,
        row.booking_date.to_string(),
        row.amount_minor,
        row.currency,
        row.payee,
        normalize_payee(&row.payee),
        row.iban,
        row.purpose,
        row.kind.as_str(),
        row.kind_raw,
        row.category,
        row.subcategory,
        row.card_time,
        source_file,
        imported_at,
        row.raw,
        statement,
        row.value_date.map(|d| d.to_string()),
        row.bank_id,
    ])?;
    if stored == 0 {
        return Err(BankError::Refused(format!(
            "nothing was written: line {} was planned as a new booking, but the booking {id} is stored already",
            row.line
        )));
    }
    Ok(stored)
}

fn import_report(
    rows: &[ParsedRow],
    source_file: &str,
    imported: usize,
    from_statements: usize,
) -> ImportReport {
    let mut unknown_kinds: BTreeMap<String, usize> = BTreeMap::new();
    for row in rows.iter().filter(|r| r.kind == TxKind::Other) {
        if let Some(label) = row.kind_raw.as_deref().filter(|l| !l.trim().is_empty()) {
            *unknown_kinds.entry(label.trim().to_string()).or_default() += 1;
        }
    }
    ImportReport {
        source_file: source_file.to_string(),
        rows_read: rows.len(),
        imported,
        skipped_duplicates: rows.len() - imported,
        from_statements,
        first_date: rows.iter().map(|r| r.booking_date).min(),
        last_date: rows.iter().map(|r| r.booking_date).max(),
        unknown_kinds,
        another_form: 0,
        held: Vec::new(),
        running_balance: None,
        kinds_mapped: 0,
        retired_not_stored: 0,
        late_rows: 0,
        missing_in_file: 0,
        accounts_filled: 0,
        pending_skipped: 0,
        pairing_notes: Vec::new(),
        twins: Vec::new(),
        date_notes: Vec::new(),
        anchor_notes: Vec::new(),
        mismatch_accepted: false,
        overlaps: Vec::new(),
        accounts: Vec::new(),
        firmness: Vec::new(),
        refusals: Vec::new(),
        date_swap_likely: false,
    }
}

fn record_import(
    conn: &Connection,
    report: &ImportReport,
    source_sha256: Option<&str>,
    imported_at: &str,
) -> Result<i64> {
    conn.execute(
        "INSERT INTO imports (source_file, imported_at, rows_read, imported, skipped,
                              first_date, last_date, source_sha256)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            report.source_file,
            imported_at,
            i64::try_from(report.rows_read).unwrap_or(i64::MAX),
            i64::try_from(report.imported).unwrap_or(i64::MAX),
            i64::try_from(report.skipped_duplicates).unwrap_or(i64::MAX),
            report.first_date.map(|d| d.to_string()),
            report.last_date.map(|d| d.to_string()),
            source_sha256,
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

/// A coverage row to record.
struct NewCoverage<'a> {
    account: &'a str,
    from: Date,
    to: Date,
    firmness: Firmness,
    source_file: &'a str,
    profile: Option<&'a str>,
    statement_id: Option<i64>,
    import_id: i64,
    last_day_partial: bool,
    running_balance_consistent: bool,
}

fn record_coverage(conn: &Connection, c: &NewCoverage<'_>, recorded_at: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO coverage (account, period_from, period_to, firmness, source_file, profile,
                               statement_id, import_id, recorded_at, last_day_partial,
                               running_balance_consistent)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            c.account,
            c.from.to_string(),
            c.to.to_string(),
            c.firmness.as_str(),
            c.source_file,
            c.profile,
            c.statement_id,
            c.import_id,
            recorded_at,
            c.last_day_partial,
            c.running_balance_consistent,
        ],
    )?;
    Ok(())
}

/// Keep an anchor; the same balance of the same moment from the same file
/// and row is kept once, so importing a file again adds nothing.
fn record_anchor(
    conn: &Connection,
    a: &Anchor,
    statement_id: Option<i64>,
    import_id: Option<i64>,
    recorded_at: &str,
) -> Result<()> {
    conn.prepare_cached(
        "INSERT INTO anchors (account, date, balance_minor, currency, at, by_value_date, source,
             source_file, source_row, statement_id, import_id, recorded_at)
         SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12
         WHERE NOT EXISTS (
             SELECT 1 FROM anchors WHERE account = ?1 AND date = ?2 AND balance_minor = ?3
               AND currency = ?4 AND at = ?5 AND source_file = ?8 AND source_row = ?9)",
    )?
    .execute(params![
        a.account,
        a.date.to_string(),
        a.balance_minor,
        a.currency,
        a.at.as_str(),
        a.by_value_date,
        a.source.as_str(),
        a.source_file,
        a.source_row,
        statement_id,
        import_id,
        recorded_at,
    ])?;
    Ok(())
}

/// Every anchor, oldest first (none before schema 4).
fn anchors_of(conn: &Connection) -> Result<Vec<Anchor>> {
    let mut stmt = conn.prepare(
        "SELECT account, date, balance_minor, currency, at, by_value_date, source, source_file,
                source_row
         FROM anchors ORDER BY date, id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, bool>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, String>(7)?,
            r.get::<_, String>(8)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (account, date, balance_minor, currency, at, by_value_date, source, file, src_row) =
            row?;
        out.push(Anchor {
            account,
            date: Date::parse_iso(&date)
                .map_err(|_| BankError::Corrupt(format!("anchor date {date:?}")))?,
            balance_minor,
            currency,
            at: AnchorAt::parse(&at)
                .ok_or_else(|| BankError::Corrupt(format!("anchor at {at:?}")))?,
            by_value_date,
            source: AnchorSource::parse(&source)
                .ok_or_else(|| BankError::Corrupt(format!("anchor source {source:?}")))?,
            source_file: file,
            source_row: src_row,
        });
    }
    Ok(out)
}

/// Every live booking as the proof needs it, with its value date (none
/// before schema 3).
fn proof_bookings_of(conn: &Connection, current: bool) -> Result<Vec<ProofBooking>> {
    let sql = if current {
        "SELECT account, booking_date, value_date, amount_minor, currency FROM transactions
         WHERE retired_at IS NULL"
    } else {
        "SELECT account, booking_date, NULL, amount_minor, currency FROM transactions"
    };
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, String>(4)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (account, date, value, amount_minor, currency) = row?;
        let parse = |s: &str| {
            Date::parse_iso(s).map_err(|_| BankError::Corrupt(format!("booking date {s:?}")))
        };
        out.push(ProofBooking {
            account,
            date: parse(&date)?,
            value_date: value.as_deref().map(parse).transpose()?,
            amount_minor,
            currency,
        });
    }
    Ok(out)
}

/// The lines of the import report's firmness field for `accounts` over
/// `from..=to`: the stretches as the store reads them after the import,
/// and the intervals between anchors that do not close.
fn firmness_lines(coverage: &Coverage, spans: &[(String, Date, Date)]) -> Vec<String> {
    let mut out = Vec::new();
    for (account, from, to) in spans {
        let Some(a) = coverage.account(account) else {
            continue;
        };
        // The report names an account masked, the same for every source.
        let shown = crate::findings::masked_account(account);
        for s in a
            .stretches
            .iter()
            .filter(|s| s.to >= *from && s.from <= *to)
        {
            out.push(format!(
                "{}, account {}, {} to {}",
                s.basis.as_str(),
                shown,
                s.from.max(*from),
                s.to.min(*to)
            ));
        }
        for b in a.broken.iter().filter(|b| b.to >= *from && b.from <= *to) {
            out.push(broken_line(&shown, b));
        }
        if a.basis_on(*to).is_none() {
            out.push(format!(
                "not counted, account {}, {to}: the file's last day may be partial; it counts once a later source covers it",
                shown
            ));
        }
        out.extend(a.several_currencies(&shown).map(|s| s.phrase()));
    }
    out
}

/// One line for an interval between anchors that does not close.
pub fn broken_line(account_shown: &str, b: &ProofInterval) -> String {
    format!("account {account_shown}, {}", b.sentence())
}

/// A source row to record.
struct NewSource<'a> {
    transaction_id: Option<&'a str>,
    origin: &'a str,
    import_id: Option<i64>,
    statement_id: Option<i64>,
    line: Option<u64>,
    source_file: &'a str,
    booking_date: Date,
    value_date: Option<Date>,
    amount_minor: i64,
    currency: &'a str,
    counterparty: &'a str,
    purpose: Option<&'a str>,
    raw: &'a str,
    note: Option<&'a str>,
}

/// Keep one source of a booking; the same text from the same file (and
/// statement) is kept once, so importing a file again adds nothing.
/// Returns the source row's id.
fn record_source(conn: &Connection, s: &NewSource<'_>, recorded_at: &str) -> Result<i64> {
    let line = s.line.and_then(|l| i64::try_from(l).ok());
    conn.prepare_cached(
        "INSERT INTO booking_sources (transaction_id, origin, import_id, statement_id, line,
             source_file, booking_date, value_date, amount_minor, currency, counterparty,
             purpose, raw, note, recorded_at)
         SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15
         WHERE NOT EXISTS (
             SELECT 1 FROM booking_sources
             WHERE transaction_id IS ?1 AND origin = ?2 AND statement_id IS ?4 AND line IS ?5
               AND source_file = ?6 AND raw = ?13)",
    )?
    .execute(params![
        s.transaction_id,
        s.origin,
        s.import_id,
        s.statement_id,
        line,
        s.source_file,
        s.booking_date.to_string(),
        s.value_date.map(|d| d.to_string()),
        s.amount_minor,
        s.currency,
        s.counterparty,
        s.purpose,
        s.raw,
        s.note,
        recorded_at,
    ])?;
    Ok(conn
        .prepare_cached(
            "SELECT id FROM booking_sources
             WHERE transaction_id IS ?1 AND origin = ?2 AND statement_id IS ?3 AND line IS ?4
               AND source_file = ?5 AND raw = ?6
             ORDER BY id LIMIT 1",
        )?
        .query_row(
            params![
                s.transaction_id,
                s.origin,
                s.statement_id,
                line,
                s.source_file,
                s.raw
            ],
            |r| r.get(0),
        )?)
}

/// Live stored bookings for the match rules (retired ones left out), each
/// with the balance-checked statement that has it as a line; with
/// `statements_only`, only those read from a statement. `current` is false
/// for a store older than schema 3 (no statements, nothing retired).
fn stored_bookings(
    conn: &Connection,
    statements_only: bool,
    current: bool,
) -> Result<Vec<StoredBooking>> {
    let sql = if current {
        "SELECT id, account, account_name, booking_date, value_date, amount_minor, currency,
                payee, purpose, source_file, statement_id
         FROM transactions
         WHERE (?1 = 0 OR statement_id IS NOT NULL) AND retired_at IS NULL
         ORDER BY booking_date, id"
    } else {
        "SELECT id, account, account_name, booking_date, NULL, amount_minor, currency,
                payee, purpose, source_file, NULL
         FROM transactions WHERE ?1 = 0
         ORDER BY booking_date, id"
    };
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map(params![statements_only], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, i64>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, String>(7)?,
            r.get::<_, Option<String>>(8)?,
            r.get::<_, String>(9)?,
            r.get::<_, Option<i64>>(10)?,
        ))
    })?;
    let proving: Vec<StatementRecord> = if current {
        statements_of(conn)?
            .into_iter()
            .filter(|s| s.balance_checked)
            .collect()
    } else {
        Vec::new()
    };
    let mut links: HashMap<String, Vec<i64>> = HashMap::new();
    if current && !proving.is_empty() {
        let mut stmt = conn.prepare(
            "SELECT DISTINCT transaction_id, statement_id FROM booking_sources
             WHERE transaction_id IS NOT NULL AND statement_id IS NOT NULL",
        )?;
        let pairs = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        for p in pairs {
            let (t, s) = p?;
            links.entry(t).or_default().push(s);
        }
    }
    let mut out = Vec::new();
    for row in rows {
        let (id, account, name, date, value, amount, currency, payee, purpose, source, sid) = row?;
        let proven_by = links.get(&id).and_then(|ss| {
            proving
                .iter()
                .filter(|p| ss.contains(&p.id))
                .min_by_key(|p| p.id)
                .map(|p| ProvenBy {
                    statement_id: p.id,
                    from: p.from,
                    to: p.to,
                    source_file: p.source_file.clone(),
                })
        });
        let parse = |s: &str| {
            Date::parse_iso(s).map_err(|_| BankError::Corrupt(format!("booking date {s:?}")))
        };
        out.push(StoredBooking {
            id,
            key: BookingKey {
                account,
                date: parse(&date)?,
                value_date: value.as_deref().map(parse).transpose()?,
                amount_minor: amount,
                currency,
                payee,
                purpose,
            },
            account_name: name,
            source_file: source,
            from_statement: sid.is_some(),
            proven_by,
        });
    }
    Ok(out)
}

/// A row of an export that is held: not stored, kept with its full text
/// until the person decides.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HeldRow {
    /// Its id, for [`Store::accept_held`].
    pub id: i64,
    /// The export file.
    pub source_file: String,
    /// Line in the file.
    pub line: u64,
    /// Account identifier (never shown in full).
    #[serde(skip)]
    pub account: String,
    /// The account as shown.
    pub account_shown: String,
    /// Booking date.
    pub date: Date,
    /// Value date, when the export has one.
    pub value_date: Option<Date>,
    /// Signed amount in minor units.
    pub amount_minor: i64,
    /// ISO currency code.
    pub currency: String,
    /// Counterparty, long numbers masked.
    pub counterparty: String,
    /// Purpose, long numbers masked.
    pub purpose: Option<String>,
    /// Why it is held.
    pub reason: String,
    /// Stored bookings it could be.
    pub candidates: Vec<String>,
    /// The balance-checked statement whose period it falls in.
    pub statement_id: Option<i64>,
    /// When it was held.
    pub held_at: String,
}

/// A booking the person retired: kept, no longer counted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RetiredBooking {
    /// The booking's id.
    pub id: String,
    /// The account as shown.
    pub account_shown: String,
    /// Booking date.
    pub date: Date,
    /// Signed amount in minor units.
    pub amount_minor: i64,
    /// ISO currency code.
    pub currency: String,
    /// Counterparty, long numbers masked.
    pub counterparty: String,
    /// The person's reason.
    pub reason: String,
    /// When it was retired.
    pub retired_at: String,
}

/// What [`Store::accept_held`] did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HeldAccepted {
    /// The booking now stored.
    pub transaction_id: String,
    /// Balance-checked statements in its currency whose period it falls
    /// in: they are no longer balance-checked.
    pub proof_broken: Vec<StatementRecord>,
}

/// One account in [`BankStatus`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AccountStatus {
    /// Account identifier (never shown in full).
    #[serde(skip)]
    pub account: String,
    /// The account as shown.
    pub account_shown: String,
    /// Live bookings.
    pub bookings: usize,
    /// Its latest live booking: where its data ends.
    pub data_ends: Option<Date>,
    /// Covered intervals with their firmness.
    pub coverage: Vec<CoverageInterval>,
    /// Bookings stored before coverage was recorded and nothing recorded
    /// since: its coverage is `legacy`.
    pub legacy: bool,
    /// Date ranges that hold bookings but no coverage row (imported before
    /// coverage was recorded), beside the covered intervals.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub legacy_stretches: Vec<LegacyStretch>,
    /// What the store can tell per stretch of days: proven, exported,
    /// unproven, legacy or gap ([`crate::anchors::Basis`]).
    pub stretches: Vec<Stretch>,
    /// Intervals between anchors whose arithmetic does not close.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub broken: Vec<ProofInterval>,
    /// Balances the bank stated for the account (anchors).
    pub anchors: usize,
    /// The person said the account is closed from this day.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_from: Option<Date>,
    /// Said when it holds several currencies its stretches do not tell apart.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currency_note: Option<String>,
}

/// Bookings of an account that no coverage row covers, from the first to
/// the last of them with no covered interval in between.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LegacyStretch {
    /// First booking date.
    pub from: Date,
    /// Last booking date.
    pub to: Date,
    /// Bookings in it.
    pub bookings: usize,
}

/// The stretches of `dates` (an account's booking dates) that no range of
/// `covered` (first and last day of each coverage row, a partial last day
/// included) covers, split wherever a covered range lies between two of
/// them. A pure function.
pub fn legacy_stretches(dates: &[Date], covered: &[(Date, Date)]) -> Vec<LegacyStretch> {
    let mut loose: Vec<Date> = dates
        .iter()
        .copied()
        .filter(|d| !covered.iter().any(|(f, t)| f <= d && d <= t))
        .collect();
    loose.sort_unstable();
    let mut out: Vec<LegacyStretch> = Vec::new();
    for d in loose {
        match out.last_mut() {
            Some(s) if !covered.iter().any(|(f, _)| s.to < *f && *f < d) => {
                s.to = d;
                s.bookings += 1;
            }
            _ => out.push(LegacyStretch {
                from: d,
                to: d,
                bookings: 1,
            }),
        }
    }
    out
}

/// What the store holds and how firmly: per account its coverage and
/// where its data ends, held rows, retired bookings and statements.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BankStatus {
    /// Per account, by its shown name.
    pub accounts: Vec<AccountStatus>,
    /// Rows held, oldest first.
    pub held: Vec<HeldRow>,
    /// Bookings retired by the person, oldest first.
    pub retired: Vec<RetiredBooking>,
    /// Stored statements, oldest period first.
    pub statements: Vec<StatementRecord>,
    /// For an older store: what is not shown until it is upgraded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upgrade_note: Option<String>,
    /// Possible twins: a booking an export lacks beside one it confirms.
    pub twins: Vec<Twin>,
}

/// One booking with everything kept about it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BookingDetail {
    /// The booking's id.
    pub id: String,
    /// The account as shown.
    pub account_shown: String,
    /// Booking date.
    pub date: Date,
    /// Its value date, when known.
    pub value_date: Option<Date>,
    /// Signed amount in minor units.
    pub amount_minor: i64,
    /// ISO currency code.
    pub currency: String,
    /// Counterparty, long numbers masked.
    pub counterparty: String,
    /// Purpose, long numbers masked.
    pub purpose: Option<String>,
    /// The kind.
    pub kind: TxKind,
    /// Retired: when and why.
    pub retired: Option<(String, String)>,
    /// The balance-checked statement that has it as a line.
    pub proven_by: Option<ProvenBy>,
    /// Every source that stated it, oldest first.
    pub sources: Vec<BookingSource>,
}

impl Store {
    /// Retire a booking on the person's explicit word: it is kept, with the
    /// reason and the time, and no longer counted anywhere. Refused for a
    /// retired booking, without a reason, and for a line of a
    /// balance-checked statement (that statement proves it). The caller
    /// holds the write lock and logs the change.
    pub fn retire(&mut self, id: &str, reason: &str, at: &str) -> Result<RetiredBooking> {
        let reason = crate::normalize::collapse_ws(reason);
        if reason.is_empty() {
            return Err(BankError::Refused(
                "the reason is empty: give the person's words for why this booking is wrong"
                    .to_string(),
            ));
        }
        let resolved = self.resolve_booking(id)?;
        let id = resolved.as_str();
        let tx = self.conn.transaction()?;
        let Some(b) = live_booking(&tx, id)? else {
            return Err(BankError::Refused(format!(
                "{id} is no live booking (unknown, or retired already)"
            )));
        };
        if let Some(p) = proven_by_of(&tx, id)? {
            return Err(BankError::Refused(format!(
                "{id} is a line of {}, which proves it; it cannot be retired. If that statement was misread, the booking list is what needs correcting",
                p.label()
            )));
        }
        tx.execute(
            "UPDATE transactions SET retired_at = ?1, retired_reason = ?2 WHERE id = ?3",
            params![at, reason, id],
        )?;
        tx.commit()?;
        Ok(RetiredBooking {
            id: b.id,
            account_shown: account_shown(b.account_name.as_deref().unwrap_or(""), &b.key.account),
            date: b.key.date,
            amount_minor: b.key.amount_minor,
            currency: b.key.currency,
            counterparty: mask_numbers(&b.key.payee),
            reason,
            retired_at: at.to_string(),
        })
    }

    /// Undo [`Store::retire`]. Refused when the booking would fall into the
    /// period of a balance-checked statement of its account and currency
    /// without being one of its lines: that statement adds up without it.
    pub fn restore(&mut self, id: &str) -> Result<RetiredBooking> {
        let resolved = self.resolve_booking(id)?;
        let id = resolved.as_str();
        let tx = self.conn.transaction()?;
        let Some(r) = retired_of(&tx)?.into_iter().find(|r| r.id == id) else {
            return Err(BankError::Refused(format!("{id} is no retired booking")));
        };
        let (account, value_date): (String, Option<String>) = tx.query_row(
            "SELECT account, value_date FROM transactions WHERE id = ?1",
            params![id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let value_date = value_date.as_deref().and_then(|v| Date::parse_iso(v).ok());
        let linked = linked_statements(&tx, id)?;
        for s in statements_of(&tx)?.iter().filter(|s| s.balance_checked) {
            let at = s.balance_by.date_of(r.date, value_date);
            if s.speaks_for(&account, &r.currency)
                && s.from <= at
                && at <= s.to
                && !linked.contains(&s.id)
            {
                return Err(BankError::Refused(format!(
                    "restoring {id} would put a booking into {} to {}, where the balance-checked statement {} adds up without it",
                    s.from, s.to, s.source_file
                )));
            }
        }
        tx.execute(
            "UPDATE transactions SET retired_at = NULL, retired_reason = NULL WHERE id = ?1",
            params![id],
        )?;
        tx.commit()?;
        Ok(r)
    }

    /// The bookings the person retired, oldest first.
    pub fn retired(&self) -> Result<Vec<RetiredBooking>> {
        if !self.has_statements() {
            return Ok(Vec::new());
        }
        retired_of(&self.conn)
    }

    /// The rows held and not yet accepted, oldest first.
    pub fn held(&self) -> Result<Vec<HeldRow>> {
        if !self.has_statements() {
            return Ok(Vec::new());
        }
        held_of(&self.conn, None)
    }

    /// Store a held row on the person's word: the booking is stored with
    /// its source, and every balance-checked statement in its currency whose
    /// period it falls in loses that mark ("the proven sum no longer
    /// holds"): its period becomes not balance-checked. The caller holds the
    /// write lock and logs the change.
    pub fn accept_held(&mut self, held_id: i64, at: &str) -> Result<HeldAccepted> {
        let tx = self.conn.transaction()?;
        let Some(row) = held_row_as_parsed(&tx, held_id)? else {
            return Err(BankError::Refused(format!(
                "{held_id} is no held row (unknown, or accepted already)"
            )));
        };
        let (row, source_file, source_id) = row;
        // An equal live booking (account, date, amount, currency, payee)
        // means the row is stored already: a second accept would count it
        // twice.
        let payee = normalize_payee(&row.payee);
        if let Some(equal) = stored_bookings(&tx, false, true)?.into_iter().find(|b| {
            same_account(&b.key.account, &row.account)
                && b.key.date == row.booking_date
                && b.key.amount_minor == row.amount_minor
                && b.key.currency == row.currency
                && normalize_payee(&b.key.payee) == payee
        }) {
            return Err(BankError::Refused(format!(
                "the held row {held_id} was not stored: the equal booking {} is stored already (same account, date, amount and counterparty); nothing was changed",
                crate::ids::mark(&equal.id)
            )));
        }
        let hash = row.content_hash();
        let ordinal = free_ordinal(&tx, &hash)?;
        insert_row(&tx, &row, &hash, ordinal, &source_file, at, None)?;
        let id = format!("{hash}-{ordinal}");
        tx.execute(
            "UPDATE held_rows SET accepted_at = ?1, transaction_id = ?2 WHERE id = ?3",
            params![at, id, held_id],
        )?;
        tx.execute(
            "UPDATE booking_sources SET transaction_id = ?1, note = 'held, accepted by the person'
             WHERE id = ?2",
            params![id, source_id],
        )?;
        let mut broken = Vec::new();
        for s in statements_of(&tx)?
            .into_iter()
            .filter(|s| s.balance_checked)
        {
            let date = s.balance_by.date_of(row.booking_date, row.value_date);
            if s.speaks_for(&row.account, &row.currency) && s.from <= date && date <= s.to {
                let why = format!(
                    "the proven sum no longer holds: a held row ({source_file} line {}, {} {}) was accepted into its period on {at}",
                    row.line,
                    row.booking_date,
                    crate::amount::format_amount(row.amount_minor, &row.currency)
                );
                tx.execute(
                    "UPDATE statements SET balance_checked = 0, proof_broken_at = ?1,
                         proof_broken_reason = ?2 WHERE id = ?3",
                    params![at, why, s.id],
                )?;
                tx.execute(
                    "UPDATE coverage SET firmness = 'not_balance_checked' WHERE statement_id = ?1",
                    params![s.id],
                )?;
                broken.push(StatementRecord {
                    balance_checked: false,
                    proof_broken: Some(why),
                    ..s
                });
            }
        }
        tx.commit()?;
        Ok(HeldAccepted {
            transaction_id: id,
            proof_broken: broken,
        })
    }

    /// The person's word that the held row `held_id` is the live stored
    /// booking `booking_id` (a probable re-date): the row becomes one more
    /// source of that booking and nothing new is stored, so no proven sum
    /// changes. Refused when the booking is not live or differs in
    /// account, amount or currency.
    pub fn link_held(&mut self, held_id: i64, booking_id: &str, at: &str) -> Result<HeldAccepted> {
        let resolved = self.resolve_booking(booking_id)?;
        let booking_id = resolved.as_str();
        let tx = self.conn.transaction()?;
        let Some((row, _, source_id)) = held_row_as_parsed(&tx, held_id)? else {
            return Err(BankError::Refused(format!(
                "{held_id} is no held row (unknown, or accepted already)"
            )));
        };
        let Some(b) = stored_bookings(&tx, false, true)?
            .into_iter()
            .find(|b| b.id == booking_id)
        else {
            return Err(BankError::Refused(format!(
                "{booking_id} is no live stored booking; nothing was changed"
            )));
        };
        if !same_account(&b.key.account, &row.account)
            || b.key.amount_minor != row.amount_minor
            || b.key.currency != row.currency
        {
            return Err(BankError::Refused(format!(
                "the held row {held_id} ({} {}) is not the booking {booking_id} ({} {}): account, amount and currency must agree; nothing was changed",
                row.booking_date,
                crate::amount::format_amount(row.amount_minor, &row.currency),
                b.key.date,
                crate::amount::format_amount(b.key.amount_minor, &b.key.currency)
            )));
        }
        tx.execute(
            "UPDATE held_rows SET accepted_at = ?1, transaction_id = ?2 WHERE id = ?3",
            params![at, booking_id, held_id],
        )?;
        tx.execute(
            "UPDATE booking_sources SET transaction_id = ?1,
                 note = 'held, linked by the person to this stored booking'
             WHERE id = ?2",
            params![booking_id, source_id],
        )?;
        tx.commit()?;
        Ok(HeldAccepted {
            transaction_id: booking_id.to_string(),
            proof_broken: Vec::new(),
        })
    }

    /// Per account its coverage and where its data ends, the held rows,
    /// the retired bookings and the statements. Reads only.
    pub fn status(&self) -> Result<BankStatus> {
        let txns = self.transactions(None, None)?;
        let rows = self.coverage_rows()?;
        let view = self.coverage_view()?;
        let anchors = self.anchors()?;
        let mut accounts: Vec<AccountStatus> = Vec::new();
        let mut names: Vec<(String, Option<String>)> = Vec::new();
        // The account's name from the first booking that carries one
        // (exports often have none, statements do).
        for t in &txns {
            match names.iter_mut().find(|(a, _)| *a == t.account) {
                Some((_, name)) => {
                    if name.is_none() {
                        name.clone_from(&t.account_name);
                    }
                }
                None => names.push((t.account.clone(), t.account_name.clone())),
            }
        }
        for r in &rows {
            if !names.iter().any(|(a, _)| same_account(a, &r.account)) {
                names.push((r.account.clone(), None));
            }
        }
        for (account, name) in names {
            let mine: Vec<&Transaction> = txns.iter().filter(|t| t.account == account).collect();
            let has_rows = rows.iter().any(|r| same_account(&r.account, &account));
            let coverage = merge_coverage(&rows, &account);
            let dates: Vec<Date> = mine.iter().map(|t| t.booking_date).collect();
            let seen = view.account(&account);
            accounts.push(AccountStatus {
                stretches: seen.map(|a| a.stretches.clone()).unwrap_or_default(),
                broken: seen.map(|a| a.broken.clone()).unwrap_or_default(),
                closed_from: seen.and_then(|a| a.closed_from),
                currency_note: seen
                    .and_then(|a| a.several_currencies(&a.account_shown))
                    .map(|s| s.phrase()),
                anchors: anchors
                    .iter()
                    .filter(|a| same_account(&a.account, &account))
                    .count(),
                account_shown: account_shown(name.as_deref().unwrap_or(""), &account),
                bookings: mine.len(),
                data_ends: mine.iter().map(|t| t.booking_date).max(),
                legacy_stretches: legacy_stretches(
                    &dates,
                    &rows
                        .iter()
                        .filter(|r| same_account(&r.account, &account))
                        .map(|r| (r.from, r.to))
                        .collect::<Vec<_>>(),
                ),
                coverage,
                legacy: !mine.is_empty() && !has_rows,
                account,
            });
        }
        accounts.sort_by(|a, b| a.account_shown.cmp(&b.account_shown));
        Ok(BankStatus {
            accounts,
            held: self.held()?,
            retired: self.retired()?,
            statements: self.statements()?,
            upgrade_note: self.upgrade_note(),
            twins: self.possible_twins()?,
        })
    }

    /// Every stored booking id, live and retired.
    pub fn booking_ids(&self) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare("SELECT id FROM transactions")?;
        let ids = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(ids)
    }

    /// The stored booking `given` names: its full id, its shown form or a
    /// unique prefix of either ([`crate::ids::resolve`]). Refused when it
    /// names none or several, naming the candidates.
    pub fn resolve_booking(&self, given: &str) -> Result<String> {
        let ids = self.booking_ids()?;
        crate::ids::resolve(given, ids.iter().map(String::as_str))
    }

    /// The shown form of every stored booking id: ten hex digits and the
    /// ordinal, lengthened until unique in the store.
    pub fn short_booking_ids(&self) -> Result<HashMap<String, String>> {
        let ids = self.booking_ids()?;
        Ok(crate::ids::short_ids(ids.iter().map(String::as_str)))
    }

    /// A command's output as shown ([`crate::ids::show`]): the marked ids
    /// this store holds in their shown form, a `short_id` beside each
    /// stored booking `id` of JSON. Nothing else changes.
    pub fn shorten_ids(&self, output: &str) -> Result<String> {
        if !crate::ids::needs_showing(output) {
            return Ok(output.to_string());
        }
        Ok(crate::ids::show(output, &self.short_booking_ids()?))
    }

    /// One booking with its sources, retirement and proving statement;
    /// none for an unknown id. The id may be its shown form or a unique
    /// prefix.
    pub fn booking(&self, id: &str) -> Result<Option<BookingDetail>> {
        let id = match self.resolve_booking(id) {
            Ok(full) => full,
            Err(BankError::Refused(m)) if m.starts_with("no stored booking id") => {
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        let id = id.as_str();
        let Some(booking) = self.get(id)? else {
            return Ok(None);
        };
        let (value_date, retired) = if self.has_statements() {
            self.conn.query_row(
                "SELECT value_date, retired_at, retired_reason FROM transactions WHERE id = ?1",
                params![id],
                |r| {
                    let v: Option<String> = r.get(0)?;
                    let at: Option<String> = r.get(1)?;
                    let why: Option<String> = r.get(2)?;
                    Ok((v, at.map(|a| (a, why.unwrap_or_default()))))
                },
            )?
        } else {
            (None, None)
        };
        let proven_by = if self.has_statements() {
            proven_by_of(&self.conn, id)?
        } else {
            None
        };
        // Source texts carry account numbers: masked.
        let sources = self
            .sources_of(id)?
            .into_iter()
            .map(|s| BookingSource {
                counterparty: mask_numbers(&s.counterparty),
                purpose: s.purpose.as_deref().map(mask_numbers),
                raw: mask_numbers(&s.raw),
                ..s
            })
            .collect();
        Ok(Some(BookingDetail {
            id: booking.id.clone(),
            account_shown: account_shown(
                booking.account_name.as_deref().unwrap_or(""),
                &booking.account,
            ),
            date: booking.booking_date,
            value_date: value_date.as_deref().and_then(|v| Date::parse_iso(v).ok()),
            amount_minor: booking.amount_minor,
            currency: booking.currency.clone(),
            counterparty: mask_numbers(&booking.payee),
            purpose: booking.purpose.as_deref().map(mask_numbers),
            kind: booking.kind,
            retired,
            proven_by,
            sources,
        }))
    }

    /// Lines for the findings: held rows and retired bookings, counted, and
    /// every statement whose proven sum no longer holds. Empty when there
    /// is nothing to say.
    pub fn status_lines(&self) -> Result<Vec<String>> {
        let mut out = Vec::new();
        let held = self.held()?.len();
        if held > 0 {
            out.push(held_line(held));
        }
        let retired = self.retired()?.len();
        if retired > 0 {
            out.push(format!(
                "{retired} booking(s) retired by the person, kept but not counted (see bank_status)."
            ));
        }
        out.extend(self.broken_proof_line()?);
        Ok(out)
    }

    /// The lines the overview shows of the store: held rows and broken
    /// proofs, at most one line each, with a count. Retired bookings are
    /// settled decisions: `bank_status` and the findings name them, the
    /// overview does not.
    pub fn overview_lines(&self) -> Result<Vec<String>> {
        let mut out = Vec::new();
        let held = self.held()?.len();
        if held > 0 {
            out.push(held_line(held));
        }
        out.extend(self.broken_proof_line()?);
        Ok(out)
    }

    /// One line for the statements whose proven sum no longer holds, with
    /// their count; none when there are none.
    fn broken_proof_line(&self) -> Result<Option<String>> {
        let broken: Vec<StatementRecord> = self
            .statements()?
            .into_iter()
            .filter(|s| s.proof_broken.is_some())
            .collect();
        Ok(broken
            .first()
            .map(|first| broken_proof_text(broken.len(), &first.source_file, first.from, first.to)))
    }
}

/// The person's statement that an account is closed, or open again:
/// recorded on the account with their words, not as an answer to a
/// finding. Every statement is kept; the latest per account holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AccountClosure {
    /// The account (never shown in full).
    #[serde(skip)]
    pub account: String,
    /// The account as shown.
    pub account_shown: String,
    /// Closed from this day: payments expected on it from then on are not
    /// expected. None for a reopening.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_from: Option<Date>,
    /// The person said the account is open again: an earlier closing no
    /// longer holds.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub reopened: bool,
    /// The person's words.
    pub words: String,
    /// When it was recorded.
    pub recorded_at: String,
}

impl AccountClosure {
    /// "account Girokonto closed from 2026-12-01 (moved banks)" or "account
    /// Girokonto open again (closed by mistake)".
    pub fn sentence(&self) -> String {
        match self.closed_from {
            Some(d) if !self.reopened => format!(
                "account {} closed from {d} ({})",
                self.account_shown, self.words
            ),
            _ => format!("account {} open again ({})", self.account_shown, self.words),
        }
    }
}

/// Every closing and reopening, oldest first.
fn closures_of(conn: &Connection) -> Result<Vec<AccountClosure>> {
    let mut stmt = conn.prepare(
        "SELECT account, closed_from, reopened, words, recorded_at FROM account_closures ORDER BY id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, bool>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
        ))
    })?;
    let names = account_names_of(conn, true)?;
    let mut out = Vec::new();
    for row in rows {
        let (account, from, reopened, words, recorded_at) = row?;
        let closed_from = match from {
            Some(f) => Some(
                Date::parse_iso(&f)
                    .map_err(|_| BankError::Corrupt(format!("closure date {f:?}")))?,
            ),
            None => None,
        };
        let name = names
            .iter()
            .find(|(a, _)| *a == account)
            .and_then(|(_, n)| n.clone());
        out.push(AccountClosure {
            account_shown: crate::anchors::shown(&account, name.as_deref()),
            closed_from,
            reopened,
            account,
            words,
            recorded_at,
        });
    }
    Ok(out)
}

/// Per account, the closing that holds: the person's latest statement,
/// unless it reopened the account.
fn closures_holding(all: Vec<AccountClosure>) -> Vec<(String, Date, String)> {
    let mut latest: Vec<AccountClosure> = Vec::new();
    for c in all {
        latest.retain(|l| l.account != c.account);
        latest.push(c);
    }
    latest
        .into_iter()
        .filter(|c| !c.reopened)
        .filter_map(|c| c.closed_from.map(|d| (c.account, d, c.words)))
        .collect()
}

impl Store {
    /// Every closing and reopening the person stated, oldest first (none
    /// before schema 4). The latest per account holds.
    pub fn account_closures(&self) -> Result<Vec<AccountClosure>> {
        if self.version < 4 {
            return Ok(Vec::new());
        }
        closures_of(&self.conn)
    }

    /// Record the person's word that the stored account whose number ends
    /// with `account_end` (at least four characters of it; one account
    /// must match) is closed from `closed_from`. It replaces an earlier
    /// closing of the account (kept in the history). Refused: empty
    /// `words`, and a date on or before a live booking of the account,
    /// naming the newest one. The caller holds the write lock and logs it.
    pub fn close_account(
        &self,
        account_end: &str,
        closed_from: Date,
        words: &str,
        at: &str,
    ) -> Result<AccountClosure> {
        let words = crate::normalize::collapse_ws(words);
        if words.is_empty() {
            return Err(BankError::Refused(
                "give the person's words for the closure; nothing was recorded".to_string(),
            ));
        }
        let account = self.account_by_end(account_end)?;
        let shown = self.account_shown(&account)?;
        let newest: Option<(String, String, String, i64, String)> = self
            .conn
            .query_row(
                "SELECT id, booking_date, payee, amount_minor, currency FROM transactions
                 WHERE account = ?1 AND booking_date >= ?2 AND retired_at IS NULL
                 ORDER BY booking_date DESC, id LIMIT 1",
                params![account, closed_from.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        if let Some((id, date, payee, amount, currency)) = newest {
            let short = self.short_booking_ids()?.get(&id).cloned().unwrap_or(id);
            return Err(BankError::Refused(format!(
                "account {shown} has bookings on or after {closed_from}; the newest is {date} {payee} {} {currency} (booking {short}). A closing date must come after the account's last booking; nothing was recorded",
                crate::amount::format_amount(amount, &currency)
            )));
        }
        self.conn.execute(
            "INSERT INTO account_closures (account, closed_from, reopened, words, recorded_at)
             VALUES (?1, ?2, 0, ?3, ?4)",
            params![account, closed_from.to_string(), words, at],
        )?;
        Ok(AccountClosure {
            account_shown: shown,
            account,
            closed_from: Some(closed_from),
            reopened: false,
            words,
            recorded_at: at.to_string(),
        })
    }

    /// Record the person's word that the account ending with `account_end`
    /// is open again: its closing no longer holds (it stays in the
    /// history). Refused: empty `words`, and an account not recorded as
    /// closed. The caller holds the write lock and logs it.
    pub fn reopen_account(
        &self,
        account_end: &str,
        words: &str,
        at: &str,
    ) -> Result<AccountClosure> {
        let words = crate::normalize::collapse_ws(words);
        if words.is_empty() {
            return Err(BankError::Refused(
                "give the person's words for the reopening; nothing was recorded".to_string(),
            ));
        }
        let account = self.account_by_end(account_end)?;
        let shown = self.account_shown(&account)?;
        if !closures_holding(self.account_closures()?)
            .iter()
            .any(|(a, _, _)| *a == account)
        {
            return Err(BankError::Refused(format!(
                "account {shown} is not recorded as closed; nothing was recorded"
            )));
        }
        self.conn.execute(
            "INSERT INTO account_closures (account, closed_from, reopened, words, recorded_at)
             VALUES (?1, NULL, 1, ?2, ?3)",
            params![account, words, at],
        )?;
        Ok(AccountClosure {
            account_shown: shown,
            account,
            closed_from: None,
            reopened: true,
            words,
            recorded_at: at.to_string(),
        })
    }

    /// How `account` is shown: its name, else the end of its number.
    fn account_shown(&self, account: &str) -> Result<String> {
        let names = account_names_of(&self.conn, self.has_statements())?;
        let name = names
            .iter()
            .find(|(a, _)| a == account)
            .and_then(|(_, n)| n.clone());
        Ok(crate::anchors::shown(account, name.as_deref()))
    }

    /// The one stored account whose identifier ends with `end` (spaces
    /// ignored, at least four characters); refused naming the matches,
    /// masked, when none or several do.
    pub fn account_by_end(&self, end: &str) -> Result<String> {
        let end: String = end.chars().filter(|c| !c.is_whitespace()).collect();
        let end = end.trim_start_matches("ending").to_uppercase();
        if end.chars().count() < 4 {
            return Err(BankError::Refused(
                "give at least the last four characters of the account".to_string(),
            ));
        }
        let names = account_names_of(&self.conn, self.has_statements())?;
        let found: Vec<&String> = names
            .iter()
            .map(|(a, _)| a)
            .filter(|a| a.to_uppercase().ends_with(&end))
            .collect();
        match found.as_slice() {
            [one] => Ok((*one).clone()),
            [] => Err(BankError::Refused(format!(
                "no stored account ends with {end}; stored: {}",
                names
                    .iter()
                    .map(|(a, _)| crate::findings::masked_account(a))
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
            many => Err(BankError::Refused(format!(
                "{} stored accounts end with {end}; give more characters",
                many.len()
            ))),
        }
    }
}

/// The line about held export rows (findings and overview).
pub fn held_line(count: usize) -> String {
    format!("{count} export row(s) held, not stored, until the person decides (see bank_status).")
}

/// The line about statements whose proven sum no longer holds, naming
/// the first.
pub fn broken_proof_text(count: usize, first_file: &str, from: Date, to: Date) -> String {
    format!(
        "{count} statement(s) no longer balance-checked: the proven sum no longer holds, first {first_file} ({from} to {to}) (see bank_status)."
    )
}

/// The note on a store older than this build's schema.
pub fn upgrade_note_text(version: i64) -> String {
    let what = if version < 3 {
        "statement periods, coverage, booking sources, held rows, retired bookings, balance anchors, proven intervals, answers to findings beyond seen and closed accounts are"
    } else {
        "balance anchors and proven intervals (no stretch reads proven), answers to findings beyond seen (old acknowledgements read as seen) and closed accounts are"
    };
    format!(
        "The bank store has schema version {version} (this build writes {SCHEMA_VERSION}): {what} not shown until a writing command upgrades it (`europenny bank import`, or the bank_import tool)."
    )
}

/// Whether the stored booking `id` is retired.
fn is_retired(conn: &Connection, id: &str) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT retired_at IS NOT NULL FROM transactions WHERE id = ?1",
            params![id],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(false))
}

/// The name of the `n`-th copy of the store file `name` made before an
/// upgrade from schema `old`: `<name>.v<old>.bak`, then
/// `<name>.v<old>-2.bak` and so on. A pure function on the strings.
pub fn backup_name(name: &str, old: i64, n: u32) -> String {
    if n <= 1 {
        format!("{name}.v{old}.bak")
    } else {
        format!("{name}.v{old}-{n}.bak")
    }
}

/// Copy the store file beside it before an upgrade from schema `old`, by
/// exclusive create: a name that exists is never written, the next
/// numbered one is tried. A failed copy is an error, and the upgrade does
/// not happen. Nothing is deleted.
fn backup_store(path: &Path, old: i64) -> Result<PathBuf> {
    let name = path
        .file_name()
        .map_or_else(|| "store".to_string(), |n| n.to_string_lossy().into_owned());
    let io = |p: &Path, source: std::io::Error| BankError::Io {
        path: p.to_path_buf(),
        source,
    };
    for n in 1..=99 {
        let target = path.with_file_name(backup_name(&name, old, n));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(mut out) => {
                let mut src = std::fs::File::open(path).map_err(|e| io(path, e))?;
                std::io::copy(&mut src, &mut out).map_err(|e| io(&target, e))?;
                out.sync_all().map_err(|e| io(&target, e))?;
                return Ok(target);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(io(&target, e)),
        }
    }
    Err(BankError::Refused(format!(
        "the bank store {} was not upgraded: 99 copies named {} exist beside it",
        path.display(),
        backup_name(&name, old, 1)
    )))
}

/// A live booking by id.
fn live_booking(conn: &Connection, id: &str) -> Result<Option<StoredBooking>> {
    Ok(stored_bookings(conn, false, true)?
        .into_iter()
        .find(|b| b.id == id))
}

/// The statements that have `id` as a line.
fn linked_statements(conn: &Connection, id: &str) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT statement_id FROM booking_sources
         WHERE transaction_id = ?1 AND statement_id IS NOT NULL",
    )?;
    let rows = stmt.query_map(params![id], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<i64>>>()?)
}

/// The first balance-checked statement that has `id` as a line.
fn proven_by_of(conn: &Connection, id: &str) -> Result<Option<ProvenBy>> {
    let linked = linked_statements(conn, id)?;
    Ok(statements_of(conn)?
        .into_iter()
        .filter(|s| s.balance_checked && linked.contains(&s.id))
        .min_by_key(|s| s.id)
        .map(|s| ProvenBy {
            statement_id: s.id,
            from: s.from,
            to: s.to,
            source_file: s.source_file,
        }))
}

fn retired_of(conn: &Connection) -> Result<Vec<RetiredBooking>> {
    let mut stmt = conn.prepare(
        "SELECT id, account, account_name, booking_date, amount_minor, payee, retired_reason,
                retired_at, currency
         FROM transactions WHERE retired_at IS NOT NULL ORDER BY retired_at, id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, Option<String>>(6)?,
            r.get::<_, String>(7)?,
            r.get::<_, String>(8)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, account, name, date, amount, payee, reason, at, currency) = row?;
        out.push(RetiredBooking {
            id,
            account_shown: account_shown(name.as_deref().unwrap_or(""), &account),
            date: Date::parse_iso(&date)
                .map_err(|_| BankError::Corrupt(format!("booking date {date:?}")))?,
            amount_minor: amount,
            currency,
            counterparty: mask_numbers(&payee),
            reason: reason.unwrap_or_default(),
            retired_at: at,
        });
    }
    Ok(out)
}

/// A row to hold.
struct NewHeld<'a> {
    row: &'a ParsedRow,
    source_file: &'a str,
    import_id: i64,
    source_id: i64,
    reason: &'a str,
    candidates: &'a [String],
    statement_id: Option<i64>,
}

/// Hold a row; the same row of the same file, still held, is held once.
///
/// The same booking is held once, whatever file or line brings it: a row
/// is the held row of the same account and content (its content hash)
/// that this import has not taken yet (`taken`), so two exports of one
/// period, of one name or two, hold each booking once, and two equal
/// bookings of one file stay two.
fn hold_row(conn: &Connection, h: &NewHeld<'_>, at: &str, taken: &mut Vec<i64>) -> Result<HeldRow> {
    let line = i64::try_from(h.row.line).unwrap_or(i64::MAX);
    let content = h.row.content_hash();
    let mut existing: Option<i64> = None;
    for held in held_of(conn, None)? {
        if taken.contains(&held.id) {
            continue;
        }
        if let Some((same, _, _)) = held_row_as_parsed(conn, held.id)?
            && same.account == h.row.account
            && same.content_hash() == content
        {
            existing = Some(held.id);
            break;
        }
    }
    let id = match existing {
        Some(id) => id,
        None => {
            let r = h.row;
            conn.execute(
                "INSERT INTO held_rows (import_id, source_id, source_file, line, account,
                     account_name, booking_date, value_date, amount_minor, currency, payee, iban,
                     purpose, kind, kind_raw, category, subcategory, card_time, bank_id, raw,
                     reason, candidates, statement_id, held_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                         ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24)",
                params![
                    h.import_id,
                    h.source_id,
                    h.source_file,
                    line,
                    r.account,
                    r.account_name,
                    r.booking_date.to_string(),
                    r.value_date.map(|d| d.to_string()),
                    r.amount_minor,
                    r.currency,
                    r.payee,
                    r.iban,
                    r.purpose,
                    r.kind.as_str(),
                    r.kind_raw,
                    r.category,
                    r.subcategory,
                    r.card_time,
                    r.bank_id,
                    r.raw,
                    h.reason,
                    h.candidates.join(","),
                    h.statement_id,
                    at,
                ],
            )?;
            conn.last_insert_rowid()
        }
    };
    taken.push(id);
    held_of(conn, Some(id))?
        .into_iter()
        .next()
        .ok_or_else(|| BankError::Corrupt(format!("held row {id} vanished")))
}

/// Held rows not accepted, oldest first; with `only`, that one.
fn held_of(conn: &Connection, only: Option<i64>) -> Result<Vec<HeldRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, source_file, line, account, account_name, booking_date, value_date,
                amount_minor, currency, payee, purpose, reason, candidates, statement_id, held_at
         FROM held_rows WHERE accepted_at IS NULL AND (?1 IS NULL OR id = ?1) ORDER BY id",
    )?;
    let rows = stmt.query_map(params![only], |r| {
        Ok((
            (
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, Option<String>>(6)?,
            ),
            (
                r.get::<_, i64>(7)?,
                r.get::<_, String>(8)?,
                r.get::<_, String>(9)?,
                r.get::<_, Option<String>>(10)?,
                r.get::<_, String>(11)?,
                r.get::<_, String>(12)?,
                r.get::<_, Option<i64>>(13)?,
                r.get::<_, String>(14)?,
            ),
        ))
    })?;
    let parse = |s: &str| Date::parse_iso(s).map_err(|_| BankError::Corrupt(format!("date {s:?}")));
    let mut out = Vec::new();
    for row in rows {
        let (
            (id, source_file, line, account, name, date, value),
            (amount, currency, payee, purpose, reason, candidates, statement_id, at),
        ) = row?;
        out.push(HeldRow {
            id,
            source_file,
            line: u64::try_from(line).unwrap_or(0),
            account_shown: account_shown(name.as_deref().unwrap_or(""), &account),
            account,
            date: parse(&date)?,
            value_date: value.as_deref().map(parse).transpose()?,
            amount_minor: amount,
            currency,
            counterparty: mask_numbers(&payee),
            purpose: purpose.as_deref().map(mask_numbers),
            reason,
            candidates: candidates
                .split(',')
                .filter(|c| !c.is_empty())
                .map(str::to_string)
                .collect(),
            statement_id,
            held_at: at,
        });
    }
    Ok(out)
}

/// A held row, not accepted, as the row to store, with its file and its
/// source row.
fn held_row_as_parsed(conn: &Connection, id: i64) -> Result<Option<(ParsedRow, String, i64)>> {
    let found = conn
        .query_row(
            "SELECT line, account, account_name, booking_date, value_date, amount_minor,
                    currency, payee, iban, purpose, kind, kind_raw, category, subcategory,
                    card_time, bank_id, raw, source_file, source_id
             FROM held_rows WHERE id = ?1 AND accepted_at IS NULL",
            params![id],
            |r| {
                Ok((
                    (
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, i64>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, Option<String>>(8)?,
                        r.get::<_, Option<String>>(9)?,
                    ),
                    (
                        r.get::<_, String>(10)?,
                        r.get::<_, Option<String>>(11)?,
                        r.get::<_, Option<String>>(12)?,
                        r.get::<_, Option<String>>(13)?,
                        r.get::<_, Option<String>>(14)?,
                        r.get::<_, Option<String>>(15)?,
                        r.get::<_, String>(16)?,
                        r.get::<_, String>(17)?,
                        r.get::<_, i64>(18)?,
                    ),
                ))
            },
        )
        .optional()?;
    let Some((
        (line, account, name, date, value, amount, currency, payee, iban, purpose),
        (kind, kind_raw, category, subcategory, card_time, bank_id, raw, source_file, source_id),
    )) = found
    else {
        return Ok(None);
    };
    let parse = |s: &str| Date::parse_iso(s).map_err(|_| BankError::Corrupt(format!("date {s:?}")));
    let row = ParsedRow {
        line: u64::try_from(line).unwrap_or(0),
        account,
        account_name: name,
        booking_date: parse(&date)?,
        value_date: value.as_deref().map(parse).transpose()?,
        amount_minor: amount,
        currency,
        payee,
        iban,
        purpose,
        kind: TxKind::parse(&kind).ok_or_else(|| BankError::Corrupt(format!("kind {kind:?}")))?,
        kind_raw,
        category,
        subcategory,
        card_time,
        balance_minor: None,
        bank_id,
        raw,
    };
    Ok(Some((row, source_file, source_id)))
}

/// Copy a value date onto a stored booking that has none.
///
/// A booking that a balance-checked statement has as a line keeps its
/// dates when the value date would move it out of that statement's period
/// (by the date the statement balances by): the proof stays as written.
fn copy_value_date(conn: &Connection, id: &str, value_date: Option<Date>) -> Result<()> {
    let Some(v) = value_date else {
        return Ok(());
    };
    let links = linked_statements(conn, id)?;
    if !links.is_empty() {
        let booked: Option<String> = conn
            .query_row(
                "SELECT booking_date FROM transactions WHERE id = ?1 AND value_date IS NULL",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(booked) = booked else {
            return Ok(());
        };
        let booked = Date::parse_iso(&booked)
            .map_err(|_| BankError::Corrupt(format!("booking date {booked:?}")))?;
        let moves_out = statements_of(conn)?
            .iter()
            .filter(|s| s.balance_checked && links.contains(&s.id))
            .any(|s| {
                let at = s.balance_by.date_of(booked, Some(v));
                at < s.from || at > s.to
            });
        if moves_out {
            return Ok(());
        }
    }
    conn.prepare_cached(
        "UPDATE transactions SET value_date = ?1 WHERE id = ?2 AND value_date IS NULL",
    )?
    .execute(params![v.to_string(), id])?;
    Ok(())
}

/// What a schema-4 store must have beside schema 3's.
const SCHEMA_4_SHAPE: &[(&str, Option<&str>)] = &[
    ("anchors", Some("source_row")),
    ("finding_answers", Some("migrated")),
    ("account_closures", Some("words")),
    ("account_closures", Some("reopened")),
    ("notices", Some("shown_at")),
];

/// Refuse a store that records schema 4 but lacks part of it.
fn check_schema_4_shape(conn: &Connection) -> Result<()> {
    for (table, column) in SCHEMA_4_SHAPE {
        let present: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)",
            params![table, column.unwrap_or("id")],
            |r| r.get(0),
        )?;
        if !present {
            return Err(BankError::Corrupt(format!(
                "the bank store records schema version 4 but lacks {table}: it was written by an earlier development build. Move the file aside and import the exports and statements again into a new store"
            )));
        }
    }
    Ok(())
}

/// What a schema-3 store must have; an earlier development form of
/// migration 3 lacks some of it.
const SCHEMA_3_SHAPE: &[(&str, Option<&str>)] = &[
    ("booking_sources", None),
    ("held_rows", None),
    ("transactions", Some("retired_at")),
    ("statements", Some("proof_broken_at")),
    ("statements", Some("balance_by")),
    ("coverage", Some("last_day_partial")),
    ("coverage", Some("running_balance_consistent")),
    ("imports", Some("source_sha256")),
];

/// Refuse a store that records schema 3 but lacks part of it, with a clear
/// error instead of a failed query later.
fn check_schema_3_shape(conn: &Connection) -> Result<()> {
    for (table, column) in SCHEMA_3_SHAPE {
        let present: bool = match column {
            None => conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
                params![table],
                |r| r.get(0),
            )?,
            Some(c) => conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)",
                params![table, c],
                |r| r.get(0),
            )?,
        };
        if !present {
            let what = match column {
                None => format!("the table {table}"),
                Some(c) => format!("the column {table}.{c}"),
            };
            return Err(BankError::Corrupt(format!(
                "the bank store records schema version 3 lacks {what}: it was written by an earlier development build of schema 3. Move the file aside and import the exports and statements again into a new store"
            )));
        }
    }
    Ok(())
}

/// A row as read from SQLite, before date and kind are checked.
struct RawTransaction {
    t: Transaction,
    date: String,
    kind: String,
}

fn raw_transaction(r: &Row<'_>) -> rusqlite::Result<RawTransaction> {
    Ok(RawTransaction {
        date: r.get(3)?,
        kind: r.get(10)?,
        t: Transaction {
            id: r.get(0)?,
            account: r.get(1)?,
            account_name: r.get(2)?,
            booking_date: Date::from_epoch_days(0),
            amount_minor: r.get(4)?,
            currency: r.get(5)?,
            payee: r.get(6)?,
            payee_norm: r.get(7)?,
            iban: r.get(8)?,
            purpose: r.get(9)?,
            kind: TxKind::Other,
            category: r.get(11)?,
            subcategory: r.get(12)?,
            card_time: r.get(13)?,
            source_file: r.get(14)?,
            imported_at: r.get(15)?,
            raw_row: r.get(16)?,
        },
    })
}

impl RawTransaction {
    fn into_transaction(self) -> Result<Transaction> {
        let mut t = self.t;
        t.booking_date = Date::parse_iso(&self.date)
            .map_err(|_| BankError::Corrupt(format!("booking date {:?}", self.date)))?;
        t.kind = TxKind::parse(&self.kind)
            .ok_or_else(|| BankError::Corrupt(format!("kind {:?}", self.kind)))?;
        Ok(t)
    }
}

#[cfg(test)]
#[path = "store_scenarios.rs"]
mod scenarios;

#[cfg(test)]
#[path = "store_anchors.rs"]
mod anchor_tests;

#[cfg(test)]
#[path = "store_answers.rs"]
mod answer_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::csv_import::parse_csv;
    use crate::profile::Profile;

    const HEADER: &str = "Vorgang,Datum,Kartenzeit,Betrag,Gegenseite,IBAN,BIC,Zweck,Notiz,Konto,Kontobezeichnung,Rubrik,Unterrubrik,Bargeld";

    fn rows(lines: &[&str]) -> Vec<ParsedRow> {
        let mut s = format!("\u{feff}{HEADER}\n");
        for l in lines {
            s.push_str(l);
            s.push('\n');
        }
        parse_csv(s.as_bytes(), &crate::testutil::fixture_profile()).unwrap()
    }

    const GYM_OCT: &str = "SEPA-Lastschrift,01.10.2026,,\"-49,90 €\",Beispiel Fitness GmbH,DE00123456780000000001,TESTDEFFXXX,Beitrag 10/2026,,1234567890,Girokonto,Freizeit,Sport,";
    const GYM_SEP: &str = "SEPA-Lastschrift,01.09.2026,,\"-49,90 €\",Beispiel Fitness GmbH,DE00123456780000000001,TESTDEFFXXX,Beitrag 09/2026,,1234567890,Girokonto,Freizeit,Sport,";
    const GYM_AUG: &str = "SEPA-Lastschrift,03.08.2026,,\"-49,90 €\",Beispiel Fitness GmbH,DE00123456780000000001,TESTDEFFXXX,Beitrag 08/2026,,1234567890,Girokonto,Freizeit,Sport,";
    const LOAN: &str = "SEPA-Überweisung,15.09.2026,,\"-150,00 €\",Tilda Beispiel,DE00999900000000000009,,Darlehen,,1234567890,Girokonto,,,";

    #[test]
    fn fresh_store_has_current_schema() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        assert_eq!(store.count().unwrap(), 0);
    }

    #[test]
    fn import_and_read_back() {
        let mut store = Store::open_in_memory().unwrap();
        let report = store
            .import(&rows(&[GYM_OCT, GYM_SEP]), "a.csv", "2026-10-02T08:00:00Z")
            .unwrap();
        assert_eq!(report.rows_read, 2);
        assert_eq!(report.imported, 2);
        assert_eq!(report.skipped_duplicates, 0);
        assert_eq!(report.first_date, Date::new(2026, 9, 1));
        assert_eq!(report.last_date, Date::new(2026, 10, 1));

        let all = store.transactions(None, None).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].booking_date, Date::new(2026, 9, 1).unwrap());
        assert_eq!(all[0].payee_norm, "beispiel fitness");
        assert_eq!(all[0].kind, TxKind::DirectDebit);
        assert_eq!(all[0].source_file, "a.csv");
        assert!(all[0].id.ends_with("-0"));
        assert_eq!(store.get(&all[1].id).unwrap().unwrap(), all[1]);
        assert_eq!(store.get("nope").unwrap(), None);

        let oct = store
            .transactions(Date::new(2026, 9, 2), Date::new(2026, 12, 31))
            .unwrap();
        assert_eq!(oct.len(), 1);
    }

    #[test]
    fn identical_rows_on_one_day_are_both_kept() {
        let mut store = Store::open_in_memory().unwrap();
        let report = store.import(&rows(&[LOAN, LOAN]), "a.csv", "t1").unwrap();
        assert_eq!(report.imported, 2);
        let ids: Vec<String> = store
            .transactions(None, None)
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1]);
        assert_eq!(ids[0][..64], ids[1][..64]);
    }

    #[test]
    fn overlapping_reimport_does_not_duplicate() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .import(&rows(&[GYM_SEP, LOAN, LOAN, GYM_AUG]), "a.csv", "t1")
            .unwrap();
        // The later export overlaps September, including both identical transfers.
        let report = store
            .import(&rows(&[GYM_OCT, GYM_SEP, LOAN, LOAN]), "b.csv", "t2")
            .unwrap();
        assert_eq!(report.rows_read, 4);
        assert_eq!(report.imported, 1);
        assert_eq!(report.skipped_duplicates, 3);
        assert_eq!(store.count().unwrap(), 5);
        // Importing the same file again changes nothing.
        let again = store
            .import(&rows(&[GYM_OCT, GYM_SEP, LOAN, LOAN]), "b.csv", "t3")
            .unwrap();
        assert_eq!(again.imported, 0);
        assert_eq!(store.count().unwrap(), 5);
    }

    #[test]
    fn later_export_with_an_extra_identical_row_adds_it() {
        let mut store = Store::open_in_memory().unwrap();
        store.import(&rows(&[LOAN]), "a.csv", "t1").unwrap();
        let report = store.import(&rows(&[LOAN, LOAN]), "b.csv", "t2").unwrap();
        assert_eq!(report.imported, 1);
        assert_eq!(report.skipped_duplicates, 1);
        assert_eq!(store.count().unwrap(), 2);
    }

    #[test]
    fn category_change_between_exports_is_not_a_new_booking() {
        let mut store = Store::open_in_memory().unwrap();
        store.import(&rows(&[GYM_OCT]), "a.csv", "t1").unwrap();
        let recat = GYM_OCT.replace("Freizeit,Sport", "Gesundheit,Fitness");
        let report = store.import(&rows(&[&recat]), "b.csv", "t2").unwrap();
        assert_eq!(report.imported, 0);
    }

    #[test]
    fn unknown_labels_are_counted_and_later_mapped() {
        let lines = [
            GYM_OCT.replacen("SEPA-Lastschrift", "Sonderbuchung", 1),
            GYM_SEP.replacen("SEPA-Lastschrift", "Sonderbuchung", 1),
            GYM_AUG.replacen("SEPA-Lastschrift", "Neuer Typ", 1),
            LOAN.to_string(),
        ];
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let mut store = Store::open_in_memory().unwrap();
        let report = store.import(&rows(&refs), "a.csv", "t").unwrap();
        assert_eq!(
            report.unknown_kinds.into_iter().collect::<Vec<_>>(),
            [
                ("Neuer Typ".to_string(), 1),
                ("Sonderbuchung".to_string(), 2)
            ]
        );
        let kinds = |s: &Store| -> Vec<TxKind> {
            s.transactions(None, None)
                .unwrap()
                .iter()
                .map(|t| t.kind)
                .collect()
        };
        assert_eq!(
            kinds(&store)
                .iter()
                .filter(|k| **k == TxKind::Other)
                .count(),
            3
        );
        // The profile learns the label: stored rows follow.
        let mut profile = crate::testutil::fixture_profile();
        profile
            .kinds
            .insert("Sonderbuchung".to_string(), TxKind::DirectDebit);
        assert_eq!(store.apply_kind_mapping(&profile).unwrap(), 2);
        assert_eq!(
            kinds(&store)
                .iter()
                .filter(|k| **k == TxKind::Other)
                .count(),
            1
        );
        assert_eq!(store.apply_kind_mapping(&profile).unwrap(), 0);
    }

    #[test]
    fn acknowledgements_round_trip() {
        let store = Store::open_in_memory().unwrap();
        assert!(store.acknowledgements().unwrap().is_empty());
        store.acknowledge("abc", Some("known"), "t1").unwrap();
        store.acknowledge("abc", None, "t2").unwrap();
        store.acknowledge("def", Some("x"), "t3").unwrap();
        let acks = store.acknowledgements().unwrap();
        assert_eq!(acks.len(), 2);
        assert_eq!(acks[0].finding_id, "abc");
        assert_eq!(acks[0].note, None);
        assert_eq!(acks[0].acknowledged_at, "t2");
        assert!(store.unacknowledge("abc").unwrap());
        assert!(!store.unacknowledge("abc").unwrap());
        assert_eq!(store.acknowledgements().unwrap().len(), 1);
    }

    #[test]
    fn imports_are_recorded_in_order() {
        let mut store = Store::open_in_memory().unwrap();
        assert!(store.imports().unwrap().is_empty());
        store
            .import(&rows(&[GYM_SEP, GYM_OCT]), "a.csv", "2026-10-02T08:00:00Z")
            .unwrap();
        store
            .import(&rows(&[GYM_OCT]), "b.csv", "2026-10-05T08:00:00Z")
            .unwrap();
        let imports = store.imports().unwrap();
        assert_eq!(imports.len(), 2);
        assert_eq!(imports[0].source_file, "a.csv");
        assert_eq!(imports[0].rows_read, 2);
        assert_eq!(imports[0].first_date.as_deref(), Some("2026-09-01"));
        assert_eq!(imports[0].last_date.as_deref(), Some("2026-10-01"));
        assert_eq!(imports[1].imported_at, "2026-10-05T08:00:00Z");
        assert_eq!((imports[1].imported, imports[1].skipped), (0, 1));
    }

    #[test]
    fn answers_are_stored_with_their_snapshot_and_refused_without_words() {
        use crate::findings::{FindingKind, Severity};
        use crate::model::Direction;
        let finding = |ack_key: &str| Finding {
            id: "0123456789abcdef".into(),
            ack_key: ack_key.into(),
            kind: FindingKind::MissingPayment,
            severity: Severity::Warning,
            historic: false,
            state: FindingState::Open,
            answered: None,
            changed: None,
            evidence: None,
            coverage: None,
            payments: vec!["s@2026-10-01".into()],
            series_id: "s".into(),
            counterparty: "C".into(),
            direction: Direction::Debit,
            cadence: None,
            initiator: None,
            currency: "EUR".into(),
            dates: vec![],
            amounts_minor: vec![],
            expected_date: Date::parse_iso("2026-10-01").ok(),
            outstanding_count: Some(1),
            outstanding_total_minor: None,
            old_amount_minor: None,
            new_amount_minor: None,
            returned_to_usual: None,
            old_day: None,
            new_day: None,
            message: "m".into(),
        };
        let store = Store::open_in_memory().unwrap();
        let f = finding("0123456789abcdef");
        assert!(
            store
                .answer(&f, FindingState::Explained, Some("  "), "t0")
                .is_err()
        );
        assert!(
            store
                .answer(&f, FindingState::ResolvedByEvidence, None, "t0")
                .is_err()
        );
        store.answer(&f, FindingState::Seen, None, "t1").unwrap();
        store
            .answer(&f, FindingState::Explained, Some("paid in cash"), "t2")
            .unwrap();
        let answers = store.answers().unwrap();
        assert_eq!(answers.len(), 2);
        assert_eq!(answers[1].state, FindingState::Explained);
        assert_eq!(answers[1].words.as_deref(), Some("paid in cash"));
        assert_eq!(answers[1].severity, Some(Severity::Warning));
        assert_eq!(answers[1].payments, ["s@2026-10-01"]);
        assert_eq!(answers[1].expected_date, f.expected_date);
        assert!(!answers[1].migrated);
        assert_eq!(store.unanswer("0123456789abcdef").unwrap(), 2);
        assert!(store.answers().unwrap().is_empty());
        // Keep-both decisions stay acknowledgements and are no answers.
        store.acknowledge("keep-both:a:b", None, "t0").unwrap();
        assert!(store.answers().unwrap().is_empty());
    }

    /// A store as the build of `version` wrote it: its migrations only, one
    /// booking imported through that build's columns (with the payee
    /// normalized by older rules) and, from version 2, an acknowledgement.
    fn legacy_store(conn: Connection, version: i64) -> Connection {
        conn.execute_batch(
            "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL);",
        )
        .unwrap();
        for (v, name, sql) in MIGRATIONS.iter().filter(|m| m.0 <= version) {
            conn.execute_batch(sql).unwrap();
            conn.execute(
                "INSERT INTO schema_migrations (version, name) VALUES (?1, ?2)",
                params![v, name],
            )
            .unwrap();
        }
        let row = &rows(&[GYM_OCT])[0];
        let hash = row.content_hash();
        conn.execute(
            "INSERT INTO transactions (
                id, content_hash, ordinal, account, account_name, booking_date,
                amount_minor, currency, payee, payee_norm, iban, purpose, kind,
                kind_raw, category, subcategory, card_time, source_file,
                imported_at, raw_row)
             VALUES (?1, ?2, 0, ?3, ?4, ?5, ?6, ?7, ?8, 'stale', ?9, ?10, ?11,
                     ?12, NULL, NULL, NULL, 'a.csv', 't1', ?13)",
            params![
                format!("{hash}-0"),
                hash,
                row.account,
                row.account_name,
                row.booking_date.to_string(),
                row.amount_minor,
                row.currency,
                row.payee,
                row.iban,
                row.purpose,
                row.kind.as_str(),
                row.kind_raw,
                row.raw,
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO imports (source_file, imported_at, rows_read, imported, skipped,
                                  first_date, last_date)
             VALUES ('a.csv', 't1', 1, 1, 0, '2026-10-01', '2026-10-01')",
            [],
        )
        .unwrap();
        if version >= 2 {
            conn.execute(
                "INSERT INTO acknowledgements (finding_id, note, acknowledged_at)
                 VALUES ('0123456789abcdef', 'known', 't2')",
                [],
            )
            .unwrap();
        }
        conn
    }

    #[test]
    fn migration_two_refreshes_payee_norm() {
        // A store written by version 1 with older normalization.
        let conn = legacy_store(Connection::open_in_memory().unwrap(), 1);
        let store = Store::init(conn).unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        let t = &store.transactions(None, None).unwrap()[0];
        assert_eq!(t.payee_norm, "beispiel fitness");
        store.acknowledge("x", None, "t").unwrap();
    }

    /// Review item 1: on a store at schema 2 the dry run upgrades a copy
    /// in memory and refuses what the real import (which upgrades the
    /// file first) refuses, with the same reason text.
    #[test]
    fn a_dry_run_on_an_older_store_refuses_what_the_import_refuses() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("bank.db");
        drop(legacy_store(Connection::open(&path).unwrap(), 2));
        // The stored account 1234567890 in a masked form: refused.
        let masked = GYM_SEP.replace(",1234567890,", ",****4567890,");
        let file = rows(&[&masked]);
        let dry_refusals = {
            let ro = Store::open_read_only(&path).unwrap().unwrap();
            assert_eq!(ro.schema_version().unwrap(), 2);
            let d = ro
                .dry_run_import(
                    &file,
                    "b.csv",
                    "0",
                    None,
                    "2026-12-18T08:00:00Z",
                    None,
                    false,
                )
                .unwrap();
            assert_eq!(ro.schema_version().unwrap(), 2);
            d.refusals
        };
        assert_eq!(dry_refusals.len(), 1, "{dry_refusals:?}");
        assert!(dry_refusals[0].contains("ending 7890"), "{dry_refusals:?}");
        let mut store = Store::open(&path).unwrap();
        let e = store
            .import_file(&file, "b.csv", "0", None, "2026-12-18T08:00:00Z", None)
            .unwrap_err();
        assert_eq!(
            e.to_string(),
            format!("nothing was imported: {}", dry_refusals[0])
        );
        match e {
            BankError::ImportRefused(r) => assert_eq!(r.refusals, dry_refusals),
            other => panic!("{other:?}"),
        }
        assert_eq!(store.transactions(None, None).unwrap().len(), 1);
    }

    /// Review item 3: a store above the limit is not copied for a dry
    /// run unless the person allows it; a pure decision on the size.
    #[test]
    fn the_copy_of_a_dry_run_has_a_size_limit() {
        assert_eq!(copy_size_problem(DRY_RUN_COPY_LIMIT, false), None);
        let p = copy_size_problem(DRY_RUN_COPY_LIMIT + 1, false).unwrap();
        assert!(
            p.contains("257 MB") && p.contains("above 256 MB") && p.contains("--allow-large"),
            "{p}"
        );
        assert_eq!(copy_size_problem(DRY_RUN_COPY_LIMIT * 4, true), None);
        let store = Store::open_in_memory().unwrap();
        let size = store.size_bytes().unwrap();
        assert!(size > 0 && size < DRY_RUN_COPY_LIMIT, "{size}");
        assert!(store.copy_in_memory(false).is_ok());
    }

    #[test]
    fn migration_three_keeps_bookings_imports_and_acknowledgements() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let path = dir.join("bank.db");
        // The file as the build before statements left it (schema 2).
        drop(legacy_store(Connection::open(&path).unwrap(), 2));
        let before = {
            let conn = Connection::open(&path).unwrap();
            let n: i64 = conn
                .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
                    r.get(0)
                })
                .unwrap();
            assert_eq!(n, 2);
            let id: String = conn
                .query_row("SELECT id FROM transactions", [], |r| r.get(0))
                .unwrap();
            id
        };
        // Read-only: answered as it is, nothing upgraded.
        {
            let ro = Store::open_read_only(&path).unwrap().unwrap();
            assert_eq!(ro.schema_version().unwrap(), 2);
            assert_eq!(ro.transactions(None, None).unwrap().len(), 1);
            assert_eq!(ro.stored_bookings().unwrap().len(), 1);
            assert!(ro.statements().unwrap().is_empty());
            assert!(ro.unchecked_periods().unwrap().is_empty());
            assert!(ro.coverage_rows().unwrap().is_empty());
            assert_eq!(ro.acknowledgements().unwrap().len(), 1);
            // The dry run upgrades a copy in memory: exact counts.
            let plan = ro
                .dry_run_import(
                    &rows(&[GYM_OCT, GYM_SEP]),
                    "dry.csv",
                    "0",
                    None,
                    "2026-12-18T08:00:00Z",
                    None,
                    false,
                )
                .unwrap();
            assert_eq!((plan.skipped_duplicates, plan.imported), (1, 1));
            assert_eq!(ro.transactions(None, None).unwrap().len(), 1);
            let note = ro.upgrade_note().unwrap();
            assert!(
                note.contains("schema version 2") && note.contains("europenny bank import"),
                "{note}"
            );
            // A write through the read-only handle fails.
            assert!(ro.acknowledge("x", None, "t").is_err());
        }
        assert_eq!(
            Connection::open(&path)
                .unwrap()
                .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
                    r.get::<_, i64>(0)
                })
                .unwrap(),
            2
        );
        let mut store = Store::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        assert_eq!(store.migrated_from(), Some(2));
        assert_eq!(store.upgrade_note(), None);
        // The booking keeps its one known source, marked legacy.
        let sources = store.sources_of(&before).unwrap();
        assert_eq!(sources.len(), 1);
        assert_eq!(
            (sources[0].origin.as_str(), sources[0].source_file.as_str()),
            ("legacy", "a.csv")
        );
        assert_eq!(
            store
                .coverage_state("1234567890", Date::parse_iso("2026-10-01").unwrap())
                .unwrap(),
            CoverageState::Legacy
        );
        let all = store.transactions(None, None).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].id, before);
        assert_eq!(all[0].amount_minor, -4_990);
        assert_eq!(store.imports().unwrap().len(), 1);
        let acks = store.acknowledgements().unwrap();
        assert_eq!(acks.len(), 1);
        assert_eq!(acks[0].note.as_deref(), Some("known"));
        assert!(store.statements().unwrap().is_empty());
        assert!(store.unchecked_periods().unwrap().is_empty());
        // Coverage is not invented for the earlier import.
        assert!(store.coverage_rows().unwrap().is_empty());
        let stored = store.stored_bookings().unwrap();
        assert!(!stored[0].from_statement && stored[0].key.value_date.is_none());
        // The same export again is still recognised by content.
        let again = store.import(&rows(&[GYM_OCT]), "a.csv", "t3").unwrap();
        assert_eq!((again.imported, again.from_statements), (0, 0));
        drop(store);
        // Reopening applies nothing twice.
        let reopened = Store::open(&path).unwrap();
        assert_eq!(reopened.schema_version().unwrap(), SCHEMA_VERSION);
        assert_eq!(reopened.migrated_from(), None);
        drop(reopened);
        // A missing and an empty file are no bank data when read (the
        // agreed semantics of main's S1): nothing is created or written.
        assert!(
            Store::open_read_only(&dir.join("none.db"))
                .unwrap()
                .is_none()
        );
        assert!(!dir.join("none.db").exists());
        let blank = dir.join("blank.db");
        std::fs::write(&blank, b"").unwrap();
        assert!(Store::open_read_only(&blank).unwrap().is_none());
        assert_eq!(std::fs::metadata(&blank).unwrap().len(), 0);
    }

    /// October on the account of the fixture rows (number 1234567890): the gym
    /// debit of GYM_OCT and one card payment.
    const STATEMENT: &str = r#"
account = "Girokonto"
account_id = "DE00 1000 0000 1234 5678 90"
from = "2026-10-01"
to = "2026-10-31"
opening_balance = 100000
closing_balance = 91510
balances_at = "Seite 1: alter und neuer Kontostand"
balance_by = "booking_date"
source = "finanzen/akten/2026-10-31-beispielbank-auszug.pdf"
bookings = [
  { date = "2026-10-01", amount = -4990, counterparty = "BEISPIEL FITNESS", purpose = "Beitrag 10/2026", kind = "direct_debit" },
  { date = "2026-10-07", amount = -3500, counterparty = "Beispielmarkt", kind = "card" },
]
"#;

    fn draft(text: &str) -> StatementDraft {
        crate::statement::parse_statement_draft(text).unwrap()
    }

    #[test]
    fn statement_after_csv_stores_only_the_new_booking() {
        let mut store = Store::open_in_memory().unwrap();
        store.import(&rows(&[GYM_OCT]), "a.csv", "t1").unwrap();
        let check = store.check_statement(&draft(STATEMENT)).unwrap();
        assert_eq!((check.already_stored_count, check.new_count), (1, 1));
        assert_eq!(check.account, "1234567890");
        let w = store
            .write_statement(&draft(STATEMENT), Some("ab12"), "2026-11-02T08:00:00Z")
            .unwrap();
        assert_eq!(
            (w.imported, w.already_stored, w.balance_checked),
            (1, 1, true)
        );
        assert_eq!(store.count().unwrap(), 2);
        let card = store
            .transactions(None, None)
            .unwrap()
            .into_iter()
            .find(|t| t.payee == "Beispielmarkt")
            .unwrap();
        assert_eq!(card.account, "1234567890");
        assert_eq!(
            card.source_file,
            "finanzen/akten/2026-10-31-beispielbank-auszug.pdf"
        );
        assert_eq!(card.kind, TxKind::Card);
        let st = store.statements().unwrap();
        assert_eq!(st.len(), 1);
        assert_eq!((st[0].bookings, st[0].imported), (2, 1));
        assert_eq!(st[0].account_shown, "Girokonto (ending 7890)");
        assert!(store.unchecked_periods().unwrap().is_empty());
        // Writing it again stores nothing: no booking, statement or record.
        let again = store
            .write_statement(&draft(STATEMENT), None, "2026-11-03T08:00:00Z")
            .unwrap();
        assert_eq!((again.imported, again.statement_id), (0, st[0].id));
        assert_eq!(store.count().unwrap(), 2);
        assert_eq!(store.imports().unwrap().len(), 2);
        assert_eq!(store.statements().unwrap().len(), 1);
    }

    #[test]
    fn csv_after_statement_is_one_booking() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .write_statement(&draft(STATEMENT), None, "2026-11-02T08:00:00Z")
            .unwrap();
        assert_eq!(store.count().unwrap(), 2);
        let plan = store
            .dry_run_import(
                &rows(&[GYM_OCT, GYM_SEP]),
                "dry.csv",
                "0",
                None,
                "2026-12-18T08:00:00Z",
                None,
                false,
            )
            .unwrap();
        assert_eq!(
            (
                plan.from_statements,
                plan.imported,
                plan.skipped_duplicates - plan.from_statements
            ),
            (1, 1, 0)
        );
        let report = store
            .import(&rows(&[GYM_OCT, GYM_SEP]), "b.csv", "t2")
            .unwrap();
        assert_eq!((report.imported, report.from_statements), (1, 1));
        assert_eq!(report.skipped_duplicates, 1);
        assert_eq!(store.count().unwrap(), 3);
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["from_statements"], 1);
        // Without statements the field stays out of the JSON, as before.
        let mut plain = Store::open_in_memory().unwrap();
        let r = plain.import(&rows(&[GYM_OCT]), "a.csv", "t").unwrap();
        assert!(
            serde_json::to_value(&r)
                .unwrap()
                .get("from_statements")
                .is_none()
        );
    }

    #[test]
    fn a_draft_that_does_not_add_up_changes_nothing() {
        let mut store = Store::open_in_memory().unwrap();
        let off = STATEMENT.replace("closing_balance = 91510", "closing_balance = 91500");
        let err = store
            .write_statement(&draft(&off), None, "t")
            .unwrap_err()
            .to_string();
        assert!(err.contains("difference -10 minor units"), "{err}");
        assert_eq!(store.count().unwrap(), 0);
        assert!(store.statements().unwrap().is_empty());
        assert!(store.imports().unwrap().is_empty());
    }

    #[test]
    fn unbalanced_statements_mark_their_period_until_a_checked_one_covers_it() {
        let mut store = Store::open_in_memory().unwrap();
        let unchecked = STATEMENT
            .replace("opening_balance = 100000\n", "")
            .replace("closing_balance = 91510\n", "");
        let w = store
            .write_statement(&draft(&unchecked), None, "t1")
            .unwrap();
        assert!(!w.balance_checked);
        let periods = store.unchecked_periods().unwrap();
        assert_eq!(periods.len(), 1);
        assert_eq!(periods[0].account, "DE00100000001234567890");
        assert_eq!(periods[0].from.to_string(), "2026-10-01");
        // The same month with printed balances proves it complete.
        store
            .write_statement(&draft(STATEMENT), None, "t2")
            .unwrap();
        assert!(store.unchecked_periods().unwrap().is_empty());
        assert_eq!(store.count().unwrap(), 2);
        // Both statements are recorded as coverage; the firmer one wins.
        let firm: Vec<Firmness> = store
            .coverage_rows()
            .unwrap()
            .iter()
            .map(|r| r.firmness)
            .collect();
        assert_eq!(
            firm,
            [Firmness::NotBalanceChecked, Firmness::BalanceChecked]
        );
        let merged = store.coverage("1234567890").unwrap();
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].firmness, Firmness::BalanceChecked);
    }

    #[test]
    fn imports_record_coverage_per_account() {
        let mut store = Store::open_in_memory().unwrap();
        let other = GYM_OCT
            .replace("1234567890,Girokonto", "5555666677,Tagesgeld")
            .replace("01.10.2026", "15.10.2026");
        let west = crate::testutil::fixture_profile();
        store
            .import_with_profile(
                &rows(&[GYM_SEP, GYM_OCT, &other]),
                "a.csv",
                Some(&west),
                "t1",
            )
            .unwrap();
        let cov = store.coverage_rows().unwrap();
        assert_eq!(cov.len(), 2);
        // Every account gets its own first to last booking, firmness
        // export, the last day possibly partial.
        let spans: Vec<(String, String, String)> = cov
            .iter()
            .map(|r| (r.account.clone(), r.from.to_string(), r.to.to_string()))
            .collect();
        assert_eq!(
            spans,
            [
                (
                    "1234567890".to_string(),
                    "2026-09-01".to_string(),
                    "2026-10-01".to_string()
                ),
                (
                    "5555666677".to_string(),
                    "2026-10-15".to_string(),
                    "2026-10-15".to_string()
                ),
            ]
        );
        for r in &cov {
            assert_eq!(r.firmness, Firmness::Export);
            assert!(r.last_day_partial);
            assert_eq!(r.profile.as_deref(), Some("musterbank-west"));
            assert!(r.import_id.is_some() && r.statement_id.is_none());
        }
        // The one-day export of the second account proves no full day.
        assert!(store.coverage("5555666677").unwrap().is_empty());
        // A statement for November, then the answer per day.
        let november = STATEMENT
            .replace("2026-10-31", "2026-11-30")
            .replace("from = \"2026-10-01\"", "from = \"2026-11-01\"")
            .replace(
                "2026-10-01\", amount = -4990",
                "2026-11-02\", amount = -4990",
            )
            .replace("2026-10-07", "2026-11-07")
            .replace("Beitrag 10/2026", "Beitrag 11/2026");
        store
            .write_statement(&draft(&november), None, "t2")
            .unwrap();
        let date = |s: &str| Date::parse_iso(s).unwrap();
        let on = |s: &str| {
            store
                .covered_on("1234567890", date(s))
                .unwrap()
                .map(|i| i.firmness)
        };
        assert_eq!(on("2026-09-20"), Some(Firmness::Export));
        assert_eq!(on("2026-09-30"), Some(Firmness::Export));
        assert_eq!(on("2026-10-01"), None);
        assert_eq!(on("2026-10-20"), None);
        // An account with bookings but no coverage rows reads as legacy.
        assert!(matches!(
            store
                .coverage_state("1234567890", date("2026-09-20"))
                .unwrap(),
            CoverageState::Covered { .. }
        ));
        assert_eq!(
            store
                .coverage_state("7777888899", date("2026-09-20"))
                .unwrap(),
            CoverageState::NotCovered
        );
        assert_eq!(on("2026-11-20"), Some(Firmness::BalanceChecked));
        assert_eq!(store.coverage("1234567890").unwrap().len(), 2);
        // An empty export covers nothing.
        store.import(&[], "empty.csv", "t3").unwrap();
        assert_eq!(store.coverage_rows().unwrap().len(), 3);
        let json = serde_json::to_string(&store.coverage_rows().unwrap()).unwrap();
        assert!(!json.contains("1234567890"), "{json}");
    }

    #[test]
    fn file_store_reopens_and_rejects_newer_schema() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let path = dir.join("bank.db");
        {
            let mut store = Store::open(&path).unwrap();
            store.import(&rows(&[GYM_OCT]), "a.csv", "t1").unwrap();
        }
        {
            let store = Store::open(&path).unwrap();
            assert_eq!(store.count().unwrap(), 1);
            store
                .conn
                .execute(
                    "INSERT INTO schema_migrations (version, name) VALUES (99, 'future')",
                    [],
                )
                .unwrap();
        }
        let before = std::fs::read(&path).unwrap();
        let e = Store::open(&path).err().unwrap();
        assert!(matches!(e, BankError::SchemaTooNew { found: 99, .. }));
        assert!(
            e.to_string().starts_with(crate::NEWER_VERSION) && e.to_string().contains("99"),
            "{e}"
        );
        assert!(Store::open_read_only(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    const PENDING: &str =
        "Kartenzahlung,05.10.2026,,\"-12,00 €\",Kiosk Beispiel,,,,,1234567890,Girokonto,,,";
    const CARD_FUZZY: &str = "Kartenzahlung,07.10.2026,,\"-35,00 €\",VISA BEISPIELMARKT 4711//MUSTERSTADT,,,,,1234567890,Girokonto,,,";
    const COFFEE: &str =
        "Kartenzahlung,03.10.2026,,\"-3,50 €\",Cafe Beispiel,,,,,1234567890,Girokonto,,,";

    fn id_of(store: &Store, payee: &str) -> String {
        store
            .stored_bookings()
            .unwrap()
            .into_iter()
            .find(|b| b.key.payee == payee)
            .map(|b| b.id)
            .unwrap()
    }

    #[test]
    fn a_stored_booking_the_statement_does_not_show_blocks_until_the_person_retires_it() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .import(&rows(&[GYM_OCT, PENDING]), "a.csv", "t1")
            .unwrap();
        let err = store
            .write_statement(&draft(STATEMENT), None, "t2")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("in the store but not on the statement"),
            "{err}"
        );
        assert_eq!(store.count().unwrap(), 2);
        assert!(store.statements().unwrap().is_empty());
        let kiosk = id_of(&store, "Kiosk Beispiel");
        let gym = id_of(&store, "Beispiel Fitness GmbH");
        // The person retires it; the statement then goes in.
        store
            .retire(&kiosk, "Vormerkung, nie gebucht", "t3")
            .unwrap();
        let w = store
            .write_statement(&draft(STATEMENT), None, "t4")
            .unwrap();
        assert_eq!((w.imported, w.already_stored), (1, 1));
        // Kept, not counted.
        assert_eq!(store.count().unwrap(), 3);
        assert!(store.get(&kiosk).unwrap().is_some());
        let live: Vec<String> = store
            .transactions(None, None)
            .unwrap()
            .into_iter()
            .map(|t| t.payee)
            .collect();
        assert_eq!(live, ["Beispiel Fitness GmbH", "Beispielmarkt"]);
        // The gym debit keeps both its sources; the draft is kept.
        let origins: Vec<String> = store
            .sources_of(&gym)
            .unwrap()
            .into_iter()
            .map(|s| s.origin)
            .collect();
        assert_eq!(origins, ["csv", "statement"]);
        let kept: String = store
            .conn
            .query_row("SELECT draft FROM statements", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kept, STATEMENT);
        // Restoring it now would break the proven period: refused.
        let e = store.restore(&kiosk).unwrap_err().to_string();
        assert!(e.contains("adds up without it"), "{e}");
    }

    #[test]
    fn texts_decide_only_where_nothing_is_proven() {
        // Proven: the same date and amount is the booking, whatever the text.
        let mut store = Store::open_in_memory().unwrap();
        store
            .import(&rows(&[GYM_OCT, CARD_FUZZY]), "a.csv", "t1")
            .unwrap();
        let card = id_of(&store, "VISA BEISPIELMARKT 4711//MUSTERSTADT");
        let c = store.check_statement(&draft(STATEMENT)).unwrap();
        assert!(c.can_write(), "{:?}", c.errors);
        assert_eq!(c.already_stored_count, 2);
        let w = store
            .write_statement(&draft(STATEMENT), None, "t2")
            .unwrap();
        assert_eq!((w.imported, w.already_stored), (0, 2));
        assert_eq!(store.sources_of(&card).unwrap().len(), 2);
        // Not proven: a similar text pairs; a text with nothing alike is
        // undecided and the draft decides.
        let loose = STATEMENT
            .replace("opening_balance = 100000\n", "")
            .replace("closing_balance = 91510\n", "");
        let mut other = Store::open_in_memory().unwrap();
        other
            .import(&rows(&[GYM_OCT, CARD_FUZZY]), "a.csv", "t1")
            .unwrap();
        let c = other.check_statement(&draft(&loose)).unwrap();
        assert!(c.can_write(), "{:?}", c.errors);
        assert_eq!(c.already_stored_count, 2);
        let kiosk = loose.replace(
            "counterparty = \"Beispielmarkt\"",
            "counterparty = \"Kiosk am Markt\"",
        );
        let c = other.check_statement(&draft(&kiosk)).unwrap();
        assert!(!c.can_write());
        assert_eq!(c.undecided.len(), 1);
        assert_eq!(c.undecided[0].candidates[0].id, card);
        let decided = kiosk.replace(
            "kind = \"card\" }",
            &format!("kind = \"card\", same_as = \"{card}\" }}"),
        );
        let w = other.write_statement(&draft(&decided), None, "t2").unwrap();
        assert_eq!((w.imported, w.already_stored), (0, 2));
        // A CSV row after a proven statement: date and amount decide.
        let mut third = Store::open_in_memory().unwrap();
        third
            .write_statement(&draft(STATEMENT), None, "t1")
            .unwrap();
        let r = third.import(&rows(&[CARD_FUZZY]), "b.csv", "t2").unwrap();
        assert_eq!((r.imported, r.from_statements, r.held.len()), (0, 1, 0));
        assert_eq!(third.count().unwrap(), 2);
    }

    #[test]
    fn new_rows_inside_a_balance_checked_period_are_held_and_kept() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .write_statement(&draft(STATEMENT), None, "t1")
            .unwrap();
        let plan = store
            .dry_run_import(
                &rows(&[PENDING, GYM_SEP]),
                "dry.csv",
                "0",
                None,
                "2026-12-18T08:00:00Z",
                None,
                false,
            )
            .unwrap();
        assert_eq!((plan.imported, plan.held.len()), (1, 1));
        let r = store
            .import(&rows(&[PENDING, GYM_SEP]), "b.csv", "t2")
            .unwrap();
        assert_eq!((r.imported, r.skipped_duplicates), (1, 0));
        assert_eq!(r.held.len(), 1);
        assert_eq!(r.held[0].line, 2);
        assert!(
            r.held[0].reason.contains("add up to the printed balances"),
            "{}",
            r.held[0].reason
        );
        assert_eq!(store.count().unwrap(), 3);
        assert_eq!(store.held().unwrap().len(), 1);
        // The same file again holds it once and adds no second source.
        store
            .import(&rows(&[PENDING, GYM_SEP]), "b.csv", "t3")
            .unwrap();
        assert_eq!(store.held().unwrap().len(), 1);
        let unlinked: i64 = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM booking_sources WHERE transaction_id IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(unlinked, 1);
        let json = serde_json::to_value(&r).unwrap();
        assert_eq!(json["held"][0]["line"], 2);
    }

    #[test]
    fn equal_bookings_are_counted_across_sources() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .import(&rows(&[COFFEE, COFFEE]), "a.csv", "t1")
            .unwrap();
        assert_eq!(store.count().unwrap(), 2);
        let coffee = "  { date = \"2026-10-03\", amount = -350, counterparty = \"Cafe Beispiel\", kind = \"card\" },\n";
        let start = STATEMENT.find("bookings = [").unwrap();
        let text = format!(
            "{}bookings = [\n{coffee}{coffee}{coffee}]\n",
            &STATEMENT[..start]
        )
        .replace("closing_balance = 91510", "closing_balance = 98950");
        let c = store.check_statement(&draft(&text)).unwrap();
        assert!(c.can_write(), "{:?}", c.errors);
        assert_eq!((c.already_stored_count, c.new_count), (2, 1));
        let w = store.write_statement(&draft(&text), None, "t2").unwrap();
        assert_eq!(w.imported, 1);
        assert_eq!(store.count().unwrap(), 3);
        // The export again: both rows are known, nothing new, nothing held.
        let r = store
            .import(&rows(&[COFFEE, COFFEE]), "a.csv", "t3")
            .unwrap();
        assert_eq!((r.imported, r.skipped_duplicates, r.held.len()), (0, 2, 0));
    }

    #[test]
    fn a_running_balance_marks_the_days_inside_consistent_and_maps_kinds_in_one_go() {
        let profile = Profile::from_toml_str(
            r#"
name = "musterbank-sued-test"
delimiter = ";"
date_format = "dd.mm.yyyy"
currency = "EUR"
default_account = "DE00200000000011112222"
order = "oldest_first"
[amount]
decimal_separator = ","
thousands_separator = "."
[columns]
booking_date = "Tag"
amount = "Betrag"
payee = "Name"
kind = "Art"
balance = "Saldo"
[kinds]
"Lastschrift" = "direct_debit"
"#,
        )
        .unwrap();
        let file = "Tag;Name;Art;Betrag;Saldo\n01.10.2026;A;Lastschrift;-10,00;90,00\n04.10.2026;B;Karte;-20,00;70,00\n08.10.2026;C;Lastschrift;-5,00;65,00\n";
        let parsed = parse_csv(file.as_bytes(), &profile).unwrap();
        let mut store = Store::open_in_memory().unwrap();
        let r = store
            .import_with_profile(&parsed, "s.csv", Some(&profile), "t1")
            .unwrap();
        assert!(r.running_balance.as_ref().unwrap().consistent());
        // Third review, item 4: the stretch is `export` with the fact that
        // the file's running balance was consistent; nothing from a CSV is
        // balance-checked.
        let firm: Vec<(String, String, Firmness, bool)> = store
            .coverage_rows()
            .unwrap()
            .into_iter()
            .map(|c| {
                (
                    c.from.to_string(),
                    c.to.to_string(),
                    c.firmness,
                    c.running_balance_consistent,
                )
            })
            .collect();
        assert_eq!(
            firm,
            [
                (
                    "2026-10-01".into(),
                    "2026-10-08".into(),
                    Firmness::Export,
                    false
                ),
                (
                    "2026-10-02".into(),
                    "2026-10-07".into(),
                    Firmness::Export,
                    true
                ),
            ]
        );
        let merged: Vec<(String, String, Firmness, bool)> = store
            .coverage("DE00200000000011112222")
            .unwrap()
            .into_iter()
            .map(|c| {
                (
                    c.from.to_string(),
                    c.to.to_string(),
                    c.firmness,
                    c.running_balance_consistent,
                )
            })
            .collect();
        assert_eq!(
            merged,
            [
                (
                    "2026-10-01".into(),
                    "2026-10-01".into(),
                    Firmness::Export,
                    false
                ),
                (
                    "2026-10-02".into(),
                    "2026-10-07".into(),
                    Firmness::Export,
                    true
                ),
            ]
        );
        assert_eq!(store.transactions(None, None).unwrap().len(), 3);
        assert!(store.statements().unwrap().is_empty());
        assert_eq!(r.kinds_mapped, 0);
        // A later profile that maps the card label changes the stored rows
        // in the import's own transaction.
        let mut more = profile.clone();
        more.kinds.insert("Karte".into(), TxKind::Card);
        let r = store
            .import_with_profile(&parsed, "s.csv", Some(&more), "t2")
            .unwrap();
        assert_eq!((r.imported, r.kinds_mapped), (0, 1));
    }

    /// Reading never creates, grows or migrates a store.
    #[test]
    fn read_only_open_never_writes() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let path = dir.join("bank.db");
        assert!(Store::open_read_only(&path).unwrap().is_none());
        assert!(!path.exists());
        std::fs::File::create(&path).unwrap();
        assert!(Store::open_read_only(&path).unwrap().is_none());
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
        std::fs::remove_file(&path).unwrap();
        {
            let mut store = Store::open(&path).unwrap();
            store.import(&rows(&[GYM_OCT]), "a.csv", "t1").unwrap();
            store
                .conn
                .execute_batch("DELETE FROM schema_migrations WHERE version >= 2;")
                .unwrap();
        }
        let before = std::fs::read(&path).unwrap();
        let old = Store::open_read_only(&path).unwrap().unwrap();
        assert_eq!(old.schema_version().unwrap(), 1);
        assert_eq!(old.count().unwrap(), 1);
        assert!(old.acknowledge("x", None, "t").is_err());
        drop(old);
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    /// The store file is written through only when it is a regular file
    /// with one name: a pure decision.
    #[test]
    fn only_a_plain_store_file_with_one_name_is_opened_for_writing() {
        assert_eq!(write_refusal(false, true, Some(1)), None);
        assert!(write_refusal(true, true, Some(1)).is_some());
        assert!(write_refusal(false, false, Some(1)).is_some());
        assert!(
            write_refusal(false, true, Some(2))
                .unwrap()
                .contains("2 names")
        );
        assert!(write_refusal(false, true, None).is_some());
    }

    /// A store name or a journal beside it that is a hard link of another
    /// file is refused; the other file keeps its content. Another
    /// program's database is not a store, for reading or writing.
    #[test]
    fn a_hard_linked_store_or_journal_and_a_foreign_database_are_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let paper = tmp.path().join("model-paper");
        std::fs::write(&paper, "SYNTHETIC PAPER").unwrap();
        let db = tmp.path().join("bank.db");
        std::fs::hard_link(&paper, &db).unwrap();
        let e = Store::open(&db).err().unwrap();
        assert!(matches!(e, BankError::Unsafe { .. }), "{e}");
        assert!(e.to_string().contains("2 names"), "{e}");
        assert_eq!(std::fs::read_to_string(&paper).unwrap(), "SYNTHETIC PAPER");
        std::fs::remove_file(&db).unwrap();
        // A journal beside a new store, linked to the paper.
        std::fs::hard_link(&paper, sibling(&db, "-journal")).unwrap();
        assert!(matches!(
            Store::open(&db).err().unwrap(),
            BankError::Unsafe { .. }
        ));
        assert!(!db.exists());
        assert_eq!(std::fs::read_to_string(&paper).unwrap(), "SYNTHETIC PAPER");
        std::fs::remove_file(sibling(&db, "-journal")).unwrap();
        // Another program's database: tables, no schema_migrations.
        let other = tmp.path().join("other.db");
        Connection::open(&other)
            .unwrap()
            .execute_batch("CREATE TABLE notes (x TEXT);")
            .unwrap();
        let before = std::fs::read(&other).unwrap();
        assert!(matches!(
            Store::open(&other).err().unwrap(),
            BankError::NotAStore(_)
        ));
        assert!(matches!(
            Store::open_read_only(&other).err().unwrap(),
            BankError::NotAStore(_)
        ));
        assert_eq!(std::fs::read(&other).unwrap(), before);
        // A plain new store opens.
        assert!(Store::open(&db).is_ok());
    }
}
