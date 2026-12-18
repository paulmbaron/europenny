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
//! did not yet have) gets the next free ordinal and is imported.
//!
//! # Schema versions
//! `schema_migrations` lists applied migrations. Opening a store applies the
//! missing ones in one transaction and refuses a store from a newer build.
//! Version 2 adds the `acknowledgements` table and recomputes the stored
//! normalized payee with the current rules.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;

use crate::date::Date;
use crate::error::{BankError, Result};
use crate::findings::{Acknowledgement, Finding};
use crate::model::{ParsedRow, Transaction, TxKind};
use crate::normalize::normalize_payee;
use crate::profile::Profile;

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
];

/// The schema version this build writes.
pub const SCHEMA_VERSION: i64 = 2;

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
    /// Earliest booking date in the file.
    pub first_date: Option<Date>,
    /// Latest booking date in the file.
    pub last_date: Option<Date>,
    /// Type labels the profile does not map, with their row counts.
    pub unknown_kinds: BTreeMap<String, usize>,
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
}

impl Store {
    /// Open or create the store at `path` and bring the schema up to date.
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
        Store::init(conn)
    }

    /// Open an existing store for reading only: no file is created, no
    /// schema is made or migrated, nothing is written. `None` for a missing
    /// or empty file: no bank data. A file without the store's schema is
    /// [`BankError::NotAStore`]. A newer schema is [`BankError::SchemaTooNew`]; an older one opens, and
    /// the caller compares [`Store::schema_version`] with [`SCHEMA_VERSION`]
    /// (a writing command brings it up to date).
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
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        if !has_schema(&conn)? {
            return Err(BankError::NotAStore(path.to_path_buf()));
        }
        let found: i64 = conn.query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |r| r.get(0),
        )?;
        if found > SCHEMA_VERSION {
            return Err(BankError::SchemaTooNew {
                found,
                supported: SCHEMA_VERSION,
            });
        }
        Ok(Some(Store { conn }))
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
        tx.commit()?;
        Ok(Store { conn })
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

    /// Acknowledge `finding` under its `ack_key` and remove any older
    /// acknowledgement of the same finding (an earlier amount change of the
    /// same series is stored under the id plus an older date).
    pub fn acknowledge_finding(
        &self,
        finding: &Finding,
        note: Option<&str>,
        at: &str,
    ) -> Result<()> {
        for old in self.acknowledgements()? {
            if old.finding_id.starts_with(&finding.id) && old.finding_id != finding.ack_key {
                self.unacknowledge(&old.finding_id)?;
            }
        }
        self.acknowledge(&finding.ack_key, note, at)
    }

    /// Recorded imports, oldest first (by import time, then insertion order).
    pub fn imports(&self) -> Result<Vec<ImportRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT source_file, imported_at, rows_read, imported, skipped, first_date, last_date
             FROM imports ORDER BY imported_at, id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(ImportRecord {
                source_file: r.get(0)?,
                imported_at: r.get(1)?,
                rows_read: r.get(2)?,
                imported: r.get(3)?,
                skipped: r.get(4)?,
                first_date: r.get(5)?,
                last_date: r.get(6)?,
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

    /// Store parsed rows from one export. `source_file` is recorded per row
    /// and `imported_at` is a timestamp chosen by the caller.
    pub fn import(
        &mut self,
        rows: &[ParsedRow],
        source_file: &str,
        imported_at: &str,
    ) -> Result<ImportReport> {
        let mut ordinals: HashMap<String, i64> = HashMap::new();
        let mut imported = 0usize;
        let tx = self.conn.transaction()?;
        {
            let mut insert = tx.prepare(
                "INSERT INTO transactions (
                    id, content_hash, ordinal, account, account_name, booking_date,
                    amount_minor, currency, payee, payee_norm, iban, purpose, kind,
                    kind_raw, category, subcategory, card_time, source_file,
                    imported_at, raw_row)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13,
                         ?14, ?15, ?16, ?17, ?18, ?19, ?20)
                 ON CONFLICT (id) DO NOTHING",
            )?;
            for row in rows {
                let hash = row.content_hash();
                let slot = ordinals.entry(hash.clone()).or_insert(0);
                let ordinal = *slot;
                *slot += 1;
                let id = format!("{hash}-{ordinal}");
                imported += insert.execute(params![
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
                ])?;
            }
        }
        let first_date = rows.iter().map(|r| r.booking_date).min();
        let last_date = rows.iter().map(|r| r.booking_date).max();
        let mut unknown_kinds: BTreeMap<String, usize> = BTreeMap::new();
        for row in rows.iter().filter(|r| r.kind == TxKind::Other) {
            if let Some(label) = row.kind_raw.as_deref().filter(|l| !l.trim().is_empty()) {
                *unknown_kinds.entry(label.trim().to_string()).or_default() += 1;
            }
        }
        let report = ImportReport {
            source_file: source_file.to_string(),
            rows_read: rows.len(),
            imported,
            skipped_duplicates: rows.len() - imported,
            first_date,
            last_date,
            unknown_kinds,
        };
        tx.execute(
            "INSERT INTO imports (source_file, imported_at, rows_read, imported, skipped,
                                  first_date, last_date)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                source_file,
                imported_at,
                i64::try_from(report.rows_read).unwrap_or(i64::MAX),
                i64::try_from(report.imported).unwrap_or(i64::MAX),
                i64::try_from(report.skipped_duplicates).unwrap_or(i64::MAX),
                first_date.map(|d| d.to_string()),
                last_date.map(|d| d.to_string()),
            ],
        )?;
        tx.commit()?;
        Ok(report)
    }

    /// Re-apply a profile's label mapping to stored rows that were imported
    /// as `other` (for example before the profile knew their label).
    /// Returns the number of rows changed.
    pub fn apply_kind_mapping(&self, profile: &Profile) -> Result<usize> {
        let mut changed = 0;
        for (label, kind) in &profile.kinds {
            changed += self.conn.execute(
                "UPDATE transactions SET kind = ?1 WHERE kind = 'other' AND TRIM(kind_raw) = ?2",
                params![kind.as_str(), label.trim()],
            )?;
        }
        Ok(changed)
    }

    /// Transactions with a booking date in `[from, to]` (either bound
    /// optional), oldest first.
    pub fn transactions(&self, from: Option<Date>, to: Option<Date>) -> Result<Vec<Transaction>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, account, account_name, booking_date, amount_minor, currency, payee,
                    payee_norm, iban, purpose, kind, category, subcategory, card_time,
                    source_file, imported_at, raw_row
             FROM transactions
             WHERE (?1 IS NULL OR booking_date >= ?1) AND (?2 IS NULL OR booking_date <= ?2)
             ORDER BY booking_date, id",
        )?;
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

    /// Number of stored transactions.
    pub fn count(&self) -> Result<usize> {
        let n: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM transactions", [], |r| r.get(0))?;
        usize::try_from(n).map_err(|_| BankError::Corrupt("negative count".to_string()))
    }

    /// One transaction by id.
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
mod tests {
    use super::*;
    use crate::csv_import::parse_csv;
    use crate::profile::Profile;

    const HEADER: &str = "Transaktionstyp,Buchungsdatum,Karteneinsatz,Betrag,Zahlungsempfänger,IBAN,BIC,Verwendungszweck,Beschreibung,Kontonummer,Kontoname,Kategorie,Unterkategorie,Bargeldabhebung";

    fn rows(lines: &[&str]) -> Vec<ParsedRow> {
        let mut s = format!("\u{feff}{HEADER}\n");
        for l in lines {
            s.push_str(l);
            s.push('\n');
        }
        parse_csv(s.as_bytes(), &Profile::builtin("c24").unwrap()).unwrap()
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
        let mut profile = Profile::builtin("c24").unwrap();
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
    fn acknowledge_finding_replaces_an_older_ack_of_the_same_finding() {
        use crate::findings::{FindingKind, Severity};
        use crate::model::Direction;
        let finding = |ack_key: &str| Finding {
            id: "0123456789abcdef".into(),
            ack_key: ack_key.into(),
            kind: FindingKind::AmountChange,
            severity: Severity::Warning,
            historic: false,
            acknowledged: None,
            series_id: "s".into(),
            counterparty: "C".into(),
            direction: Direction::Debit,
            cadence: None,
            initiator: None,
            currency: "EUR".into(),
            dates: vec![],
            amounts_minor: vec![],
            expected_date: None,
            outstanding_count: None,
            outstanding_total_minor: None,
            old_amount_minor: None,
            new_amount_minor: None,
            returned_to_usual: None,
            old_day: None,
            new_day: None,
            message: "m".into(),
        };
        let store = Store::open_in_memory().unwrap();
        store.acknowledge("unrelated", None, "t0").unwrap();
        store
            .acknowledge_finding(&finding("0123456789abcdef@2026-09-01"), Some("a"), "t1")
            .unwrap();
        store
            .acknowledge_finding(&finding("0123456789abcdef@2026-10-01"), Some("b"), "t2")
            .unwrap();
        let acks = store.acknowledgements().unwrap();
        let ids: Vec<&str> = acks.iter().map(|a| a.finding_id.as_str()).collect();
        assert_eq!(ids, ["unrelated", "0123456789abcdef@2026-10-01"]);
        assert_eq!(acks[1].note.as_deref(), Some("b"));
    }

    #[test]
    fn migration_two_refreshes_payee_norm() {
        let mut store = Store::open_in_memory().unwrap();
        store.import(&rows(&[GYM_OCT]), "a.csv", "t1").unwrap();
        // Pretend the store was written by version 1 with older normalization.
        store
            .conn
            .execute_batch(
                "UPDATE transactions SET payee_norm = 'stale';
                 DROP TABLE acknowledgements;
                 DELETE FROM schema_migrations WHERE version = 2;",
            )
            .unwrap();
        let store = Store::init(store.conn).unwrap();
        assert_eq!(store.schema_version().unwrap(), 2);
        let t = &store.transactions(None, None).unwrap()[0];
        assert_eq!(t.payee_norm, "beispiel fitness");
        store.acknowledge("x", None, "t").unwrap();
    }

    #[test]
    fn file_store_reopens_and_rejects_newer_schema() {
        let dir = std::env::temp_dir().join(format!("europenny-bank-store-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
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
        assert!(matches!(
            Store::open(&path),
            Err(BankError::SchemaTooNew { found: 99, .. })
        ));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Reading never creates, grows or migrates a store.
    #[test]
    fn read_only_open_never_writes() {
        let dir = std::env::temp_dir().join(format!("europenny-bank-ro-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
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
                .execute_batch("DELETE FROM schema_migrations WHERE version = 2;")
                .unwrap();
        }
        let before = std::fs::read(&path).unwrap();
        let old = Store::open_read_only(&path).unwrap().unwrap();
        assert_eq!(old.schema_version().unwrap(), 1);
        assert_eq!(old.count().unwrap(), 1);
        assert!(old.acknowledge("x", None, "t").is_err());
        drop(old);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        std::fs::remove_dir_all(&dir).unwrap();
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
