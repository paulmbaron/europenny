//! `europenny bank ...`: import bank exports, list recurring series, report
//! findings, acknowledge them and answer counterparty questions. `retire`,
//! `restore` and `accept-held` are the person's own commands; `status`
//! shows what the store holds, how firmly, and what is held or retired.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use europenny_bank::ids::mark;
use europenny_bank::{
    Assessment, BankError, CounterpartyQuery, Date, Detection, Direction, Finding, FindingKind,
    FindingState, FindingsConfig, Profile, ProfileOutcome, ReadCounts, ReadImport, SCHEMA_VERSION,
    Severity, StatementDraft, Store, Transaction, assess, check_profile_text, counterparty_report,
    csv_dry_run, csv_report, detect_series, format_amount as money, import_log_detail,
    linked_folder_file, mask_numbers, named_profile, parse_csv_lenient, parse_statement_draft,
    probe, profile_folder_files, profile_name_problem, profile_write_plan, render_report,
    statement_dry_run, statement_report, stored_profile_path, stored_profiles, write_profile,
};
use europenny_mcp::{
    in_inbox, render_accepted, render_booking, render_dry_run, render_probe,
    render_statement_dry_run, render_status, render_written, reserved_path_problem,
};
use europenny_sessions::{RUN_ENV, in_reading_run};
use serde_json::{Value, json};

/// Characters of a finding id shown in text output.
const SHORT_ID: usize = 8;

#[derive(Parser, Debug)]
#[command(
    name = "europenny bank",
    about = "Bank import, recurring series and findings"
)]
struct BankArgs {
    #[command(subcommand)]
    command: Command,
}

/// Where a bank command finds the store: the data folder, with the store at
/// its standard place `<data>/_europenny/europenny.db`, like every other
/// command. `--db` names another store file instead (tests, a store kept
/// elsewhere); it is left out of the help.
#[derive(clap::Args, Debug, Clone, Default)]
struct StoreAt {
    /// The data folder; the bank store is <data>/_europenny/europenny.db.
    #[arg(long, required_unless_present = "db")]
    data: Option<PathBuf>,
    /// Another store file instead of the data folder's.
    #[arg(long, value_name = "STORE", hide = true)]
    db: Option<PathBuf>,
}

impl StoreAt {
    /// The store file: `--db`, else the data folder's standard store;
    /// both only when they agree ([`store_of`]).
    fn store(&self) -> Result<PathBuf> {
        store_of(self.data.as_deref(), self.db.as_deref())?
            .ok_or_else(|| anyhow::anyhow!("give --data <data-dir>: the data folder"))
    }

    /// The data folder: `--data`, else the one the store lies in.
    fn folder(&self) -> Option<PathBuf> {
        data_of(self.data.clone(), self.db.as_deref())
    }
}

/// The store file of a command: `db` when given, else the standard store
/// of the data folder `data`; `None` when neither is given. Both together
/// are refused unless `db` is the store inside that data folder (compared
/// part by part, case-insensitively on Windows): a store of one folder is
/// never written with another folder's profiles and sources. A pure
/// decision on the paths.
fn store_of(data: Option<&Path>, db: Option<&Path>) -> Result<Option<PathBuf>> {
    match (data, db) {
        (Some(d), Some(db)) => {
            let standard = europenny_mcp::Settings::new(d).db_path;
            if same_path(db, &standard) {
                Ok(Some(db.to_path_buf()))
            } else {
                bail!(
                    "--db {} is not the bank store of the data folder --data {} (that is {}); give --data alone for the data folder's store",
                    db.display(),
                    d.display(),
                    standard.display()
                )
            }
        }
        (_, Some(db)) => Ok(Some(db.to_path_buf())),
        (Some(d), None) => Ok(Some(europenny_mcp::Settings::new(d).db_path)),
        (None, None) => Ok(None),
    }
}

/// The same path, compared part by part (case-insensitively on Windows),
/// without touching the disk. A pure decision.
fn same_path(a: &Path, b: &Path) -> bool {
    let parts = |p: &Path| -> Vec<String> {
        p.components()
            .filter(|c| !matches!(c, std::path::Component::CurDir))
            .map(|c| {
                let s = c.as_os_str().to_string_lossy().into_owned();
                if cfg!(windows) {
                    s.to_ascii_lowercase()
                } else {
                    s
                }
            })
            .collect()
    };
    parts(a) == parts(b)
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Import a CSV export into the store; overlapping exports and bookings
    /// already stored from a statement are deduplicated.
    Import {
        /// The CSV export.
        csv: PathBuf,
        /// A profile installed in the data folder (see profile-install and
        /// profile-write) or a path to a profile TOML file.
        #[arg(long)]
        profile: String,
        #[command(flatten)]
        at: StoreAt,
        /// Print JSON.
        #[arg(long)]
        json: bool,
        /// Store the file's rows although the file and the store read the
        /// same date range differently (the import refuses that otherwise).
        /// The person's own decision; it is written to the run log.
        #[arg(long)]
        accept_mismatch: bool,
    },
    /// Look at an export before writing a profile: encoding, delimiters,
    /// header line, columns and the first lines (numbers masked).
    Probe {
        /// The export.
        file: PathBuf,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Dry-run an import with a profile: the import itself on a copy of
    /// the store in memory, its report with every refusal, then what the
    /// profile read. Writes nothing; exit 1 when the import would not
    /// store the file.
    ProfileCheck {
        /// The export.
        file: PathBuf,
        /// An installed profile name, or a path to a profile TOML file.
        #[arg(long)]
        profile: String,
        /// The data folder: its installed profiles, and its bank store for
        /// the already-stored count (a missing store is fine).
        #[arg(long)]
        data: Option<PathBuf>,
        /// Another store file instead of the data folder's.
        #[arg(long, value_name = "STORE", hide = true)]
        db: Option<PathBuf>,
        /// Copy a store above 256 MB into memory anyway.
        #[arg(long)]
        allow_large: bool,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Store a profile as <data>/_europenny/profiles/<name>.toml after
    /// checking it on an export (no row may be refused).
    ProfileWrite {
        /// The data folder.
        #[arg(long)]
        data: PathBuf,
        /// The profile's name: lowercase letters, digits, hyphens; equal to
        /// the name in the TOML.
        #[arg(long)]
        name: String,
        /// The profile TOML file.
        #[arg(long)]
        profile: PathBuf,
        /// The export to check it on.
        #[arg(long)]
        file: PathBuf,
        /// Replace a different stored profile of that name.
        #[arg(long)]
        replace: bool,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Install a contributed profile into <data>/_europenny/profiles/ under
    /// the name in its TOML, after the check of profile-write on the
    /// folder's own sample export (the import would store it). A profile
    /// folder holds profile.toml, one sample.<ext> and expected.txt, plain
    /// files (a link is refused, not followed); the repository's profiles/
    /// folder holds the contributed ones.
    ProfileInstall {
        /// A profile folder, or the name of one inside --from.
        source: String,
        /// The folder of profile folders, for a name (no default).
        #[arg(long)]
        from: Option<PathBuf>,
        /// The data folder.
        #[arg(long)]
        data: PathBuf,
        /// Replace a different installed profile of that name.
        #[arg(long)]
        replace: bool,
        /// Check and say what would be written; write nothing.
        #[arg(long)]
        dry_run: bool,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Check a booking list read from a statement (TOML): balances, period,
    /// duplicates, bookings already stored, continuity. Writes nothing; exit
    /// 1 when it cannot be stored.
    /// Not yet offered to sessions: statement bookings wait for balance
    /// anchors (docs/STATEMENTS.md, status).
    BookingsCheck {
        /// The booking list.
        draft: PathBuf,
        #[command(flatten)]
        at: StoreAt,
        /// The data folder's inbox, relative to it: a source there is not
        /// yet filed.
        /// (default: [folders] of the data folder's europenny.toml)
        #[arg(long)]
        inbox: Option<String>,
        /// Copy a store above 256 MB into memory anyway.
        #[arg(long)]
        allow_large: bool,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Store a booking list read from a statement, all or nothing.
    /// Not yet offered to sessions: statement bookings wait for balance
    /// anchors (docs/STATEMENTS.md, status).
    BookingsWrite {
        /// The booking list.
        draft: PathBuf,
        #[command(flatten)]
        at: StoreAt,
        /// The data folder's inbox, relative to it: a source there is not
        /// yet filed.
        /// (default: [folders] of the data folder's europenny.toml)
        #[arg(long)]
        inbox: Option<String>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// List recurring series (obligations and habits) and two-booking candidates.
    Recurring {
        #[command(flatten)]
        at: StoreAt,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Report missing payments, stopped series, amount and schedule changes,
    /// new series and duplicates.
    Findings {
        #[command(flatten)]
        at: StoreAt,
        /// Evaluate as of this date (YYYY-MM-DD); defaults to today (the local date).
        #[arg(long, value_name = "YYYY-MM-DD")]
        as_of: Option<String>,
        /// Also show findings past their reporting window.
        #[arg(long)]
        include_history: bool,
        /// Show everything: acknowledged and historic findings too.
        #[arg(long)]
        all: bool,
        /// Exit with 1 when a shown finding has at least this severity.
        #[arg(long, value_name = "info|warning|alert", value_parser = parse_severity)]
        fail_on: Option<Severity>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Answer a finding with the person's word: seen (no longer new),
    /// explained (with --words; closes this occurrence), skip_once (this
    /// payment is not expected) or not_applicable (never again for this
    /// series). A finding that gets worse later opens again.
    Answer {
        /// Finding id or a unique prefix of it.
        id: String,
        /// seen, explained, skip_once or not_applicable.
        state: String,
        #[command(flatten)]
        at: StoreAt,
        /// The person's words, kept with the answer (required for explained).
        #[arg(long)]
        words: Option<String>,
        /// Look the finding up as of this date (YYYY-MM-DD); defaults to today (the local date).
        #[arg(long, value_name = "YYYY-MM-DD")]
        as_of: Option<String>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Remove every answer to a finding: it is judged as new again.
    Unanswer {
        /// Finding id or a unique prefix of an answered id.
        id: String,
        #[command(flatten)]
        at: StoreAt,
    },
    /// Record that an account is closed: payments expected on it after the
    /// date are not expected; those before are judged as before.
    CloseAccount {
        /// The account's last characters (at least four), as shown.
        account: String,
        /// The first day the account no longer exists (YYYY-MM-DD).
        #[arg(long, value_name = "YYYY-MM-DD")]
        from: String,
        /// The person's words, kept with the closure.
        #[arg(long)]
        words: String,
        #[command(flatten)]
        at: StoreAt,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Record that a closed account is open again: its closing no longer
    /// holds (it stays in the history) and its payments are judged again.
    ReopenAccount {
        /// The account's last characters (at least four), as shown.
        account: String,
        /// The person's words, kept with the statement.
        #[arg(long)]
        words: String,
        #[command(flatten)]
        at: StoreAt,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// What the store holds per account (numbers masked): the periods
    /// covered and how firmly, where the data ends, held export rows,
    /// retired bookings and statements; with --booking, one booking and its
    /// sources.
    Status {
        #[command(flatten)]
        at: StoreAt,
        /// A booking id: show it with all its sources.
        #[arg(long)]
        booking: Option<String>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Retire a stored booking on the person's own word: kept with the
    /// reason, no longer counted. A line of a balance-checked statement
    /// cannot be retired.
    /// Not yet offered to sessions: statement bookings wait for balance
    /// anchors (docs/STATEMENTS.md, status).
    Retire {
        /// The booking id.
        id: String,
        /// The person's words for why it is wrong.
        #[arg(long)]
        reason: String,
        #[command(flatten)]
        at: StoreAt,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Keep two stored bookings that `status` names as possible twins:
    /// the person says both are real. Recorded; nothing is retired.
    KeepBoth {
        /// The booking the export lacks.
        id: String,
        /// The booking the export confirms.
        other: String,
        #[command(flatten)]
        at: StoreAt,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Undo `retire`: the booking counts again.
    /// Not yet offered to sessions: statement bookings wait for balance
    /// anchors (docs/STATEMENTS.md, status).
    Restore {
        /// The retired booking's id.
        id: String,
        #[command(flatten)]
        at: StoreAt,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Store a held export row (see status) on the person's word; the
    /// balance-checked statement of its period is then no longer
    /// balance-checked.
    /// Not yet offered to sessions: statement bookings wait for balance
    /// anchors (docs/STATEMENTS.md, status).
    AcceptHeld {
        /// The held row's number.
        id: i64,
        /// The stored booking this row is (a probable re-date): the row
        /// becomes one more source of it and nothing new is stored.
        #[arg(long)]
        same_as: Option<String>,
        #[command(flatten)]
        at: StoreAt,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Bookings to or from a counterparty, with count and sum per direction.
    Counterparty {
        /// Text matched against payee name and, from four characters, IBAN.
        text: String,
        #[command(flatten)]
        at: StoreAt,
        /// Earliest booking date (YYYY-MM-DD), inclusive.
        #[arg(long, value_name = "YYYY-MM-DD")]
        from: Option<String>,
        /// Latest booking date (YYYY-MM-DD), inclusive.
        #[arg(long, value_name = "YYYY-MM-DD")]
        to: Option<String>,
        /// Also match the purpose text.
        #[arg(long)]
        in_purpose: bool,
        /// Include the account number and the original CSV row.
        #[arg(long)]
        raw: bool,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
}

fn parse_severity(s: &str) -> std::result::Result<Severity, String> {
    Severity::parse(s).ok_or_else(|| format!("{s:?} is not info, warning or alert"))
}

/// Entry point for `europenny bank`; `args` are the arguments after `bank`.
pub fn run(args: &[String]) -> i32 {
    let argv = std::iter::once("europenny bank".to_string()).chain(args.iter().cloned());
    let parsed = match BankArgs::try_parse_from(argv) {
        Ok(p) => p,
        Err(e) => {
            let code = if e.use_stderr() { 2 } else { 0 };
            let _ = e.print();
            return code;
        }
    };
    let mut out = std::io::stdout().lock();
    match execute(
        parsed.command,
        today_local(),
        &now_utc_timestamp(),
        &mut out,
    ) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("europenny bank: {e:#}");
            2
        }
    }
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn today_utc() -> Date {
    Date::from_epoch_days(i64::try_from(unix_seconds() / 86_400).unwrap_or(0))
}

/// The person's date, as `europenny facts` and the MCP server use it. Falls
/// back to the UTC date if the local one cannot be read.
fn today_local() -> Date {
    let local = chrono::Local::now()
        .date_naive()
        .format("%Y-%m-%d")
        .to_string();
    Date::parse_iso(&local).unwrap_or_else(|_| today_utc())
}

fn timestamp(secs: u64) -> String {
    let day = Date::from_epoch_days(i64::try_from(secs / 86_400).unwrap_or(0));
    let rem = secs % 86_400;
    format!(
        "{day}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn now_utc_timestamp() -> String {
    timestamp(unix_seconds())
}

fn parse_date(s: &str, what: &str) -> Result<Date> {
    Date::parse_iso(s).with_context(|| format!("{what} must be YYYY-MM-DD"))
}

/// Where profile-install reads: `spec` itself when it is a folder, else
/// the folder of that name inside `from`, when the name is a plain profile
/// name (lowercase letters, digits, hyphens: no path part). A pure decision
/// on the strings and on whether `spec` is a folder.
fn install_folder(spec: &str, spec_is_dir: bool, from: Option<&Path>) -> Result<PathBuf> {
    if spec_is_dir {
        return Ok(PathBuf::from(spec));
    }
    let Some(from) = from else {
        bail!(
            "{spec:?} is no folder; profiles come from the profiles folder of the europenny repository or from a session (profile_write): give the folder's path, `europenny bank profile-install <repository>/profiles/{spec} --data <data>`, or the name with `--from <repository>/profiles`"
        );
    };
    if let Some(p) = profile_name_problem(spec) {
        bail!(
            "{spec:?} is no folder, and as the name of a folder in {}: {p}",
            from.display()
        );
    }
    Ok(from.join(spec))
}

/// Why `cmd` is refused in an unattended session run
/// (`EUROPENNY_SESSION_RUN` set): retiring, restoring, accepting a held
/// row, keeping two bookings, accepting a mismatch, answering a finding and
/// closing an account are the person's own word, from their own shell. A pure decision on the command.
fn person_only_refusal(cmd: &Command, session_run: bool) -> Option<String> {
    if !session_run {
        return None;
    }
    let what = match cmd {
        Command::Retire { .. } => "retires a booking",
        Command::Restore { .. } => "restores a booking",
        Command::AcceptHeld { same_as: None, .. } => "accepts a held row",
        Command::AcceptHeld {
            same_as: Some(_), ..
        } => "links a held row to a stored booking",
        Command::KeepBoth { .. } => "keeps two bookings as two",
        Command::Answer { .. } => "answers a finding",
        Command::Unanswer { .. } => "removes an answer",
        Command::CloseAccount { .. } => "records that an account is closed",
        Command::ReopenAccount { .. } => "records that an account is open again",
        Command::Import {
            accept_mismatch: true,
            ..
        } => "accepts readings that disagree",
        _ => return None,
    };
    Some(format!(
        "refused: {RUN_ENV} is set, which marks an unattended reading run; only the person {what}, from their own shell"
    ))
}

/// A profile installed in `data` (by its name) or a TOML file.
fn load_profile(spec: &str, data: Option<&Path>) -> Result<Profile> {
    if profile_name_problem(spec).is_none()
        && let Some(d) = data
        && stored_profile_path(d, spec).is_ok_and(|p| p.is_file())
    {
        return Ok(named_profile(spec, Some(d))?);
    }
    let path = Path::new(spec);
    if !path.exists() {
        let stored = data.map(stored_profiles).unwrap_or_default();
        bail!(
            "profile {spec:?} is not installed in the data folder (installed: {}) and is no existing file; install one with `europenny bank profile-install <folder> --data <data>` from the repository's profiles/ folder",
            if stored.is_empty() {
                "none".to_string()
            } else {
                stored.join(", ")
            }
        );
    }
    Profile::load(path).with_context(|| format!("loading profile {}", path.display()))
}

/// The data folder given, else the one the store lies in.
fn data_of(data: Option<PathBuf>, db: Option<&Path>) -> Option<PathBuf> {
    data.or_else(|| db.and_then(europenny_intake::data_dir_of_store))
}

/// The statement's `source` inside the data folder: its path relative to
/// it and its SHA-256, or why it is not there.
fn statement_source(data: &Path, source: &str) -> std::result::Result<(String, String), String> {
    let segs = europenny_intake::plain_segments(source)?;
    if let Some(p) = reserved_path_problem(&segs) {
        return Err(p);
    }
    let rel = segs.join("/");
    if europenny_facts::in_own_folder(&rel) {
        return Err(format!(
            "{rel} is in the own folder of a europenny (_europenny); nothing in one is read here"
        ));
    }
    let root = std::fs::canonicalize(data).map_err(|e| format!("{}: {e}", data.display()))?;
    let path = segs.iter().fold(data.to_path_buf(), |p, s| p.join(s));
    if !path.is_file() {
        return Err(format!("no file {source:?} in the data folder"));
    }
    let canon = europenny_intake::canonical_inside(&root, &path)?;
    let bytes = std::fs::read(&canon).map_err(|e| format!("{source}: {e}"))?;
    Ok((rel, europenny_facts::sha256_hex(&bytes)))
}

/// The inbox folder's name for the data folder `data`.
fn inbox_name(data: &Path, given: Option<&str>) -> Result<String> {
    Ok(europenny_intake::Folders::of(data, given, None)?.inbox)
}

/// The line for a statement source still in the inbox.
fn inbox_source(rel: &str, inbox: &str) -> Option<String> {
    in_inbox(rel, inbox).then(|| {
        format!("source: {rel} is still in the inbox; file it first, then give the filed path")
    })
}

/// Read and parse a booking list; errors mask account numbers.
fn read_statement(path: &Path) -> Result<StatementDraft> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    parse_statement_draft(&text).map_err(|e| anyhow::anyhow!("{}", mask_numbers(&e.to_string())))
}

/// The write lock a store's writer holds. A store at `<data>/_europenny/`
/// takes the data folder's lock and logs its changes in that folder's run
/// log; a store elsewhere takes the same lock in the folder it lies in and
/// is not logged.
struct StoreLock {
    lock: europenny_intake::JournalLock,
    logged: bool,
}

impl StoreLock {
    /// The run log, for a store in a data folder.
    fn journal(&self) -> Option<&europenny_intake::JournalLock> {
        self.logged.then_some(&self.lock)
    }
}

/// The folder whose write lock a store elsewhere takes: the one it lies in.
fn store_folder(db: &Path) -> PathBuf {
    match db.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// Take the write lock for the store at `db` (see [`StoreLock`]).
fn journal_lock(db: &Path) -> Result<StoreLock> {
    Ok(match europenny_intake::data_dir_of_store(db) {
        Some(data) => {
            crate::set_up(&data)?;
            StoreLock {
                lock: europenny_intake::JournalLock::acquire(&data)?,
                logged: true,
            }
        }
        None => StoreLock {
            lock: europenny_intake::JournalLock::beside_store(&store_folder(db))?,
            logged: false,
        },
    })
}

/// Append a run log line; a failure comes back as a warning line for the
/// output, the change stands.
fn journal_line(
    j: &europenny_intake::JournalLock,
    e: europenny_intake::JournalEntry,
) -> Option<String> {
    j.append(&e)
        .err()
        .map(|err| europenny_intake::journal_warning(&e.op, &err))
}

/// Print a warning after the result: a line of the text, or on stderr when
/// the output is JSON.
fn warn_line(w: Option<String>, json: bool, out: &mut dyn Write) -> Result<()> {
    match w {
        Some(w) if json => eprintln!("europenny bank: warning: {w}"),
        Some(w) => writeln!(out, "warning: {w}")?,
        None => {}
    }
    Ok(())
}

/// The oldest schema a reading command answers from: version 2 has the
/// acknowledgements and is read without statement periods (a warning line
/// names the command that upgrades it); version 1 is refused.
const MIN_READ_VERSION: i64 = 2;

/// Open the store for a reading command: read-only, never created,
/// initialised or migrated. A missing or empty store is "no bank data"; a
/// file without the store's schema is not a store; a schema older than
/// [`MIN_READ_VERSION`] is named with the command that upgrades it; a newer
/// one is an error.
fn open_existing(db: &Path) -> Result<Store> {
    let Some(store) =
        Store::open_read_only(db).with_context(|| format!("opening {}", db.display()))?
    else {
        bail!(
            "no bank data at {} (no store, or an empty one); run `europenny bank import` first",
            db.display()
        );
    };
    let version = store.schema_version()?;
    if version < MIN_READ_VERSION {
        bail!(
            "the bank store {} has the older schema {version} (this build: {SCHEMA_VERSION}); reading leaves it as it is: run `europenny bank import` or `europenny bank ack` to upgrade it",
            db.display()
        );
    }
    Ok(store)
}

/// Before a writing command takes the lock: the store must be there (and
/// be a store), so a refusal leaves no lock file behind.
fn require_store(db: &Path) -> Result<()> {
    match Store::open_read_only(db).with_context(|| format!("opening {}", db.display()))? {
        Some(_) => Ok(()),
        None => bail!(
            "no bank data at {} (no store, or an empty one); run `europenny bank import` first",
            db.display()
        ),
    }
}

/// Open the store for a writing command, which holds the write lock:
/// created when `create` and missing, migrated when older. A migration
/// gets its run log line (`europenny_mcp::migrate_entry`, the one place
/// that words it) when the store is in a data folder; a line not written
/// comes back in `warnings`.
fn open_for_writing(
    db: &Path,
    create: bool,
    journal: Option<&europenny_intake::JournalLock>,
    warnings: &mut Vec<String>,
) -> Result<Store> {
    if !create {
        require_store(db)?;
    }
    let store = Store::open(db).with_context(|| format!("opening {}", db.display()))?;
    if let (Some(entry), Some(j)) = (europenny_mcp::migration_of(&store), journal) {
        warnings.extend(journal_line(j, entry));
    }
    Ok(store)
}

/// What `close-account` and `reopen-account` print.
fn closure_out(
    c: &europenny_bank::AccountClosure,
    warnings: Vec<String>,
    json: bool,
    out: &mut dyn Write,
) -> Result<i32> {
    if json {
        let v = json!({
            "account": c.account_shown,
            "closed_from": c.closed_from,
            "reopened": c.reopened,
            "words": c.words,
            "warnings": warnings,
        });
        writeln!(out, "{}", serde_json::to_string_pretty(&v)?)?;
        return Ok(0);
    }
    let then = if c.reopened {
        "payments expected on it are judged again"
    } else {
        "payments expected on it after that are not expected"
    };
    writeln!(out, "{}; {then}", c.sentence())?;
    for w in warnings {
        warn_line(Some(w), false, out)?;
    }
    Ok(0)
}

/// The note for an older store that a reading command could not show in
/// full, as a warning line.
fn upgrade_line(store: &Store, json: bool, out: &mut dyn Write) -> Result<()> {
    warn_line(store.upgrade_note(), json, out)
}

/// A file as shown: its name.
fn file_label(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// The assessment as of a date: every expected payment judged against the
/// store's coverage, the findings with the person's answers applied, and
/// where the bank data ends. Series are detected once for all of it.
fn all_findings(store: &Store, as_of: Date) -> Result<Assessment> {
    let txns: Vec<Transaction> = store
        .transactions(None, None)?
        .into_iter()
        .filter(|t| t.booking_date <= as_of)
        .collect();
    let detection = detect_series(&txns);
    let cfg = FindingsConfig::default();
    let answers = store.answers()?;
    let coverage = store.coverage_view()?;
    let mut a = assess(&txns, &detection, as_of, &cfg, Some(&coverage), &answers);
    // Shown until a writing command recorded it as shown.
    if a.notice.is_some() && store.migration_notice_shown()? {
        a.notice = None;
    }
    Ok(a)
}

/// The one id among `ids` that starts with `prefix`.
fn resolve_prefix<'a>(prefix: &str, ids: impl Iterator<Item = &'a str>) -> Result<String> {
    let prefix = prefix.trim().to_lowercase();
    if prefix.is_empty() {
        bail!("finding id is empty");
    }
    let mut found: Vec<&str> = ids.filter(|id| id.starts_with(&prefix)).collect();
    found.sort_unstable();
    found.dedup();
    match found.as_slice() {
        [one] => Ok((*one).to_string()),
        [] => bail!("no finding id starts with {prefix:?}"),
        many => bail!(
            "{prefix:?} matches {} findings; give more characters",
            many.len()
        ),
    }
}

fn transaction_json(t: &europenny_bank::Transaction, raw: bool) -> Result<Value> {
    let mut v = serde_json::to_value(t)?;
    if !raw && let Some(obj) = v.as_object_mut() {
        obj.remove("raw_row");
        obj.remove("account");
    }
    Ok(v)
}

impl Command {
    /// The store the command reads or writes, if it names one.
    fn db(&self) -> Option<PathBuf> {
        match self {
            Command::Import { at, .. }
            | Command::BookingsCheck { at, .. }
            | Command::BookingsWrite { at, .. }
            | Command::Recurring { at, .. }
            | Command::Findings { at, .. }
            | Command::Answer { at, .. }
            | Command::Unanswer { at, .. }
            | Command::CloseAccount { at, .. }
            | Command::ReopenAccount { at, .. }
            | Command::Status { at, .. }
            | Command::Retire { at, .. }
            | Command::KeepBoth { at, .. }
            | Command::Restore { at, .. }
            | Command::AcceptHeld { at, .. }
            | Command::Counterparty { at, .. } => at.store().ok(),
            Command::ProfileCheck { data, db, .. } => {
                store_of(data.as_deref(), db.as_deref()).ok().flatten()
            }
            _ => None,
        }
    }
}

/// The output as shown ([`europenny_bank::ids::show`]): marked booking ids
/// the store at `db` holds in their shown form (ten hex digits and the
/// ordinal, lengthened until unique), a `short_id` beside each stored
/// booking `id` of JSON. Payees, purposes and raw lines never change.
fn shown_ids(text: &str, db: Option<&Path>) -> String {
    if !europenny_bank::ids::needs_showing(text) {
        return text.to_string();
    }
    let stored = db
        .and_then(|db| Store::open_read_only(db).ok().flatten())
        .and_then(|s| s.short_booking_ids().ok())
        .unwrap_or_default();
    europenny_bank::ids::show(text, &stored)
}

/// Run `cmd`; its output and its error show every booking id in its shown
/// form. Commands take the full id, the shown form or a unique prefix.
fn execute(cmd: Command, today: Date, now: &str, out: &mut dyn Write) -> Result<i32> {
    let db = cmd.db();
    let mut buf = Vec::new();
    let result = execute_raw(cmd, today, now, &mut buf);
    let text = String::from_utf8_lossy(&buf);
    out.write_all(shown_ids(&text, db.as_deref()).as_bytes())?;
    result.map_err(|e| anyhow::anyhow!(shown_ids(&format!("{e:#}"), db.as_deref())))
}

fn execute_raw(cmd: Command, today: Date, now: &str, out: &mut dyn Write) -> Result<i32> {
    if let Some(r) = person_only_refusal(&cmd, in_reading_run()) {
        bail!(r);
    }
    match cmd {
        Command::Import {
            csv,
            profile,
            at,
            json,
            accept_mismatch,
        } => {
            let db = at.store()?;
            let data = at.folder();
            let profile = load_profile(&profile, data.as_deref())?;
            let bytes =
                std::fs::read(&csv).with_context(|| format!("reading {}", csv.display()))?;
            // A parse error quotes the line, account number included: masked.
            let read = parse_csv_lenient(&bytes, &profile).map_err(|e| {
                anyhow::anyhow!(
                    "parsing {}: {}",
                    csv.display(),
                    mask_numbers(&e.to_string())
                )
            })?;
            let name = csv.file_name().map_or_else(
                || csv.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            let journal = journal_lock(&db)?;
            let mut warnings = Vec::new();
            let mut store = open_for_writing(&db, true, journal.journal(), &mut warnings)?;
            // Rows, sources, coverage and the profile's kind mapping of
            // stored rows: one transaction, all or nothing.
            let sha = europenny_facts::sha256_hex(&bytes);
            let result = store.import_read(&ReadImport {
                read: &read,
                file: &name,
                sha256: &sha,
                profile: &profile,
                now,
                today: Some(today),
                accept_mismatch,
            });
            let report = match result {
                Ok(r) => r,
                // Refused: the report, every refusal under its outcome.
                Err(BankError::ImportRefused(r)) => {
                    let source = csv_report(&r, ReadCounts::of(&read), &sha, &profile.name, false);
                    if json {
                        let v = json!({"report": source, "held": r.held});
                        writeln!(out, "{}", serde_json::to_string_pretty(&v)?)?;
                    } else {
                        write!(out, "{}", render_report(&source))?;
                    }
                    for w in warnings {
                        warn_line(Some(w), json, out)?;
                    }
                    return Ok(1);
                }
                Err(e) => return Err(e.into()),
            };
            let detail = import_log_detail(&report);
            // The export by its file name only: it lies outside the data folder.
            warnings.extend(journal.journal().and_then(|j| {
                journal_line(
                    j,
                    europenny_intake::JournalEntry::new("bank_import", "ok")
                        .id(name.clone())
                        .path(name.clone(), europenny_facts::sha256_hex(&bytes))
                        .detail(detail),
                )
            }));
            let source = csv_report(&report, ReadCounts::of(&read), &sha, &profile.name, false);
            if json {
                let v = json!({"report": source, "held": report.held});
                writeln!(out, "{}", serde_json::to_string_pretty(&v)?)?;
            } else {
                write!(out, "{}", render_report(&source))?;
            }
            for w in warnings {
                warn_line(Some(w), json, out)?;
            }
            Ok(0)
        }
        Command::Probe { file, json } => {
            let bytes =
                std::fs::read(&file).with_context(|| format!("reading {}", file.display()))?;
            let p = probe(&bytes);
            let shown = file_label(&file);
            if json {
                let v = json!({"file": shown, "probe": p});
                writeln!(out, "{}", serde_json::to_string_pretty(&v)?)?;
            } else {
                write!(out, "{}", render_probe(&p, &shown))?;
            }
            Ok(0)
        }
        Command::ProfileCheck {
            file,
            profile,
            data,
            db,
            allow_large,
            json,
        } => {
            let db = store_of(data.as_deref(), db.as_deref())?;
            let data = data_of(data, db.as_deref());
            let profile = load_profile(&profile, data.as_deref())?;
            let bytes =
                std::fs::read(&file).with_context(|| format!("reading {}", file.display()))?;
            let store = match &db {
                Some(db) if db.is_file() => Some(open_existing(db)?),
                _ => None,
            };
            let shown = file_label(&file);
            // One run: the import itself on a copy of the store; the
            // verdict, the exit code, the JSON and every note come from it.
            let dry = csv_dry_run(
                &bytes,
                &profile,
                store.as_ref(),
                &shown,
                now,
                Some(today),
                allow_large,
            )?;
            if json {
                let v = json!({
                    "file": shown,
                    "report": dry.report,
                    "check": dry.check,
                    "imports_cleanly": dry.imports_cleanly(),
                    "date_swap_likely": dry.date_swap_likely,
                    "profile_write_refuses": dry.profile_refusal(&profile, &shown),
                });
                writeln!(out, "{}", serde_json::to_string_pretty(&v)?)?;
            } else {
                write!(out, "{}", render_dry_run(&dry, &profile, &shown))?;
            }
            Ok(i32::from(!dry.imports_cleanly()))
        }
        Command::ProfileWrite {
            data,
            name,
            profile,
            file,
            replace,
            json,
        } => {
            let text = std::fs::read_to_string(&profile)
                .with_context(|| format!("reading {}", profile.display()))?;
            let parsed = check_profile_text(&name, &text)
                .map_err(|e| anyhow::anyhow!("{}", mask_numbers(&e.to_string())))?;
            let bytes =
                std::fs::read(&file).with_context(|| format!("reading {}", file.display()))?;
            // Every check of the import, on an empty store.
            let shown = file_label(&file);
            let dry = csv_dry_run(&bytes, &parsed, None, &shown, now, Some(today), false)?;
            if let Some(p) = dry.profile_refusal(&parsed, &shown) {
                write!(out, "{}", render_dry_run(&dry, &parsed, &shown))?;
                bail!("the profile was not stored: {p}");
            }
            let check = dry.check;
            crate::set_up(&data)?;
            let journal = europenny_intake::JournalLock::acquire(&data)?;
            let written = write_profile(&data, &name, &text, replace)?;
            let outcome = match written.outcome {
                ProfileOutcome::Created => "created",
                ProfileOutcome::Replaced => "replaced",
                ProfileOutcome::Unchanged => "unchanged",
            };
            let warning = (written.outcome != ProfileOutcome::Unchanged)
                .then(|| {
                    journal_line(
                        &journal,
                        europenny_intake::JournalEntry::new("profile_write", "ok")
                            .id(name.clone())
                            .path(written.path.clone(), written.sha256.clone())
                            .detail(format!(
                                "{outcome}; checked on {}: {} rows",
                                file_label(&file),
                                check.rows_parsed
                            )),
                    )
                })
                .flatten();
            if json {
                let v = json!({"written": written, "rows_checked": check.rows_parsed});
                writeln!(out, "{}", serde_json::to_string_pretty(&v)?)?;
            } else {
                writeln!(
                    out,
                    "profile {name} {outcome} at {}; checked on {}: {} rows",
                    written.path,
                    file_label(&file),
                    check.rows_parsed
                )?;
            }
            warn_line(warning, json, out)?;
            Ok(0)
        }
        Command::ProfileInstall {
            source,
            from,
            data,
            replace,
            dry_run,
            json,
        } => {
            let folder = install_folder(&source, Path::new(&source).is_dir(), from.as_deref())?;
            let mut entries = Vec::new();
            for entry in std::fs::read_dir(&folder).with_context(|| {
                format!(
                    "reading the profile folder {}; the repository's profiles/ folder holds the contributed ones",
                    folder.display()
                )
            })? {
                let entry = entry?;
                // The entry's own kind: a link is not followed.
                let link = entry.file_type()?.is_symlink();
                entries.push((entry.file_name().to_string_lossy().into_owned(), link));
            }
            if let Some(p) = linked_folder_file(&entries) {
                bail!("{p}; nothing was installed");
            }
            let names: Vec<String> = entries.into_iter().map(|(n, _)| n).collect();
            let files = profile_folder_files(&names).map_err(|e| anyhow::anyhow!("{e}"))?;
            let text = std::fs::read_to_string(folder.join(&files.profile))
                .with_context(|| format!("reading {}", files.profile))?;
            let name = Profile::from_toml_str(&text)
                .map_err(|e| anyhow::anyhow!("{}", mask_numbers(&e.to_string())))?
                .name;
            let parsed = check_profile_text(&name, &text)
                .map_err(|e| anyhow::anyhow!("{}", mask_numbers(&e.to_string())))?;
            let bytes = std::fs::read(folder.join(&files.sample))
                .with_context(|| format!("reading {}", files.sample))?;
            // Every check of profile-write, on an empty store.
            let dry = csv_dry_run(
                &bytes,
                &parsed,
                None,
                &files.sample,
                now,
                Some(today),
                false,
            )?;
            let refusal = dry.profile_refusal(&parsed, &files.sample);
            let check = dry.check.clone();
            if dry_run {
                // Every check of the real run, the target included; the
                // first refusal is the one the real run would raise.
                let plan = match refusal {
                    Some(p) => Err(p),
                    None => {
                        profile_write_plan(&data, &name, &text, replace).map_err(|e| e.to_string())
                    }
                };
                let (code, line) = match &plan {
                    Ok(w) => (
                        0,
                        format!(
                            "dry run: profile {name} would be {} at {}; checked on its sample: {} rows; nothing was written",
                            match w.outcome {
                                ProfileOutcome::Created => "installed",
                                ProfileOutcome::Replaced => "replaced",
                                ProfileOutcome::Unchanged => "unchanged",
                            },
                            w.path,
                            check.rows_parsed
                        ),
                    ),
                    Err(e) => (
                        1,
                        format!(
                            "dry run: profile {name} would be refused: {e}; nothing was written"
                        ),
                    ),
                };
                if json {
                    let v = json!({
                        "dry_run": true,
                        "name": name,
                        "plan": plan.as_ref().ok(),
                        "refused": plan.as_ref().err(),
                        "rows_checked": check.rows_parsed,
                    });
                    writeln!(out, "{}", serde_json::to_string_pretty(&v)?)?;
                } else {
                    if code != 0 {
                        write!(out, "{}", render_dry_run(&dry, &parsed, &files.sample))?;
                    }
                    writeln!(out, "{line}")?;
                }
                return Ok(code);
            }
            if let Some(p) = refusal {
                write!(out, "{}", render_dry_run(&dry, &parsed, &files.sample))?;
                bail!("the profile was not installed: {p}");
            }
            crate::set_up(&data)?;
            let journal = europenny_intake::JournalLock::acquire(&data)?;
            let written = write_profile(&data, &name, &text, replace)?;
            let outcome = match written.outcome {
                ProfileOutcome::Created => "installed",
                ProfileOutcome::Replaced => "replaced",
                ProfileOutcome::Unchanged => "unchanged",
            };
            let warning = (written.outcome != ProfileOutcome::Unchanged)
                .then(|| {
                    journal_line(
                        &journal,
                        europenny_intake::JournalEntry::new("profile_install", "ok")
                            .id(name.clone())
                            .path(written.path.clone(), written.sha256.clone())
                            .detail(format!(
                                "{outcome}; checked on its sample: {} rows",
                                check.rows_parsed
                            )),
                    )
                })
                .flatten();
            if json {
                let v = json!({"written": written, "rows_checked": check.rows_parsed});
                writeln!(out, "{}", serde_json::to_string_pretty(&v)?)?;
            } else {
                writeln!(
                    out,
                    "profile {name} {outcome} at {}; checked on its sample: {} rows",
                    written.path, check.rows_parsed
                )?;
            }
            warn_line(warning, json, out)?;
            Ok(0)
        }
        Command::BookingsCheck {
            draft,
            at,
            inbox,
            allow_large,
            json,
        } => {
            let db = at.store()?;
            let parsed = read_statement(&draft)?;
            let store = if db.is_file() {
                Some(open_existing(&db)?)
            } else {
                None
            };
            // The source checks bookings-write makes before the store, in
            // its words.
            let (file, sha, refusal) = match at.folder() {
                Some(d) => match statement_source(&d, &parsed.source) {
                    Err(e) => (parsed.source.clone(), None, Some(format!("source: {e}"))),
                    Ok((rel, sha)) => {
                        let refusal = inbox_source(&rel, &inbox_name(&d, inbox.as_deref())?);
                        (rel, Some(sha), refusal)
                    }
                },
                None => (
                    parsed.source.clone(),
                    None,
                    Some(format!(
                        "give --data: the folder the statement's source {:?} is relative to",
                        parsed.source
                    )),
                ),
            };
            // One run: the write itself on a copy of the store.
            let mut dry = statement_dry_run(
                &parsed,
                store.as_ref(),
                &file,
                sha.as_deref(),
                now,
                allow_large,
            )?;
            if let Some(r) = refusal {
                dry.report.add_refusal(r);
            }
            let can_write = dry.report.outcome.stores();
            if json {
                let v = json!({"report": dry.report, "check": dry.check, "can_write": can_write});
                writeln!(out, "{}", serde_json::to_string_pretty(&v)?)?;
            } else {
                write!(out, "{}", render_statement_dry_run(&dry.report, &dry.check))?;
            }
            Ok(i32::from(!can_write))
        }
        Command::BookingsWrite {
            draft,
            at,
            inbox,
            json,
        } => {
            let db = at.store()?;
            let parsed = read_statement(&draft)?;
            let Some(data) = at.folder() else {
                bail!(
                    "give --data: the folder the statement's source {:?} is relative to",
                    parsed.source
                );
            };
            let (rel, sha) = statement_source(&data, &parsed.source)
                .map_err(|e| anyhow::anyhow!("nothing was stored: source: {e}"))?;
            if let Some(e) = inbox_source(&rel, &inbox_name(&data, inbox.as_deref())?) {
                bail!("nothing was stored: {e}");
            }
            // The store's own lock: a store in a data folder logs there.
            let journal = journal_lock(&db)?;
            let mut warnings = Vec::new();
            let mut store = open_for_writing(&db, true, journal.journal(), &mut warnings)?;
            let w = store.write_statement(&parsed, Some(&sha), now)?;
            let report = statement_report(&w, &rel, Some(&sha), false);
            let warning = journal.journal().and_then(|j| {
                journal_line(
                    j,
                    europenny_intake::JournalEntry::new("bookings_write", "ok")
                        .id(format!("statement-{}", w.statement_id))
                        .path(rel, sha)
                        .detail(format!(
                            "{} {} to {}: {} new, {} already stored",
                            w.check.account_shown,
                            w.check.from,
                            w.check.to,
                            w.imported,
                            w.already_stored
                        )),
                )
            });
            if json {
                let v = json!({
                    "report": report,
                    "statement_id": w.statement_id,
                    "imported": w.imported,
                    "already_stored": w.already_stored,
                    "balance_checked": w.balance_checked,
                    "check": w.check,
                });
                writeln!(out, "{}", serde_json::to_string_pretty(&v)?)?;
            } else {
                write!(
                    out,
                    "{}{}",
                    render_report(&report),
                    render_written(&w, None)
                )?;
            }
            for w in warnings {
                warn_line(Some(w), json, out)?;
            }
            warn_line(warning, json, out)?;
            Ok(0)
        }
        Command::Recurring { at, json } => {
            let db = at.store()?;
            let store = open_existing(&db)?;
            let detection = detect_series(&store.transactions(None, None)?);
            print_recurring(&detection, json, out)?;
            Ok(0)
        }
        Command::Findings {
            at,
            as_of,
            include_history,
            all,
            fail_on,
            json,
        } => {
            let db = at.store()?;
            let as_of = match as_of {
                Some(s) => parse_date(&s, "--as-of")?,
                None => today,
            };
            let store = open_existing(&db)?;
            let assessment = all_findings(&store, as_of)?;
            let shown: Vec<&Finding> = assessment
                .findings
                .iter()
                .filter(|f| all || ((include_history || !f.historic) && !f.state.closes()))
                .collect();
            let store_lines = store.status_lines()?;
            print_findings(&assessment, &shown, &store_lines, json, out)?;
            upgrade_line(&store, json, out)?;
            let fail = fail_on.is_some_and(|min| shown.iter().any(|f| f.severity >= min));
            Ok(i32::from(fail))
        }
        Command::Answer {
            id,
            state,
            at,
            words,
            as_of,
            json,
        } => {
            let db = at.store()?;
            let as_of = match as_of {
                Some(s) => parse_date(&s, "--as-of")?,
                None => today,
            };
            let state = FindingState::person(&state).map_err(anyhow::Error::msg)?;
            // Under the write lock from the start: an older store is migrated
            // only here, with a run log line.
            require_store(&db)?;
            let journal = journal_lock(&db)?;
            let mut warnings = Vec::new();
            let store = open_for_writing(&db, false, journal.journal(), &mut warnings)?;
            let list = all_findings(&store, as_of)?.findings;
            let full = resolve_prefix(&id, list.iter().map(|f| f.id.as_str()))?;
            let Some(f) = list.iter().find(|f| f.id == full) else {
                bail!("no finding {full}");
            };
            let answer = store.answer(f, state, words.as_deref(), now)?;
            warnings.extend(journal.journal().and_then(|j| {
                journal_line(
                    j,
                    europenny_intake::JournalEntry::new("bank_answer", "ok")
                        .id(full.clone())
                        .detail(format!("{}: {}", state.as_str(), f.message)),
                )
            }));
            if json {
                let v = json!({
                    "finding": full,
                    "state": state.as_str(),
                    "words": answer.words,
                    "payments": answer.payments,
                    "message": f.message,
                    "warnings": warnings,
                });
                writeln!(out, "{}", serde_json::to_string_pretty(&v)?)?;
                return Ok(0);
            }
            writeln!(out, "{} {full}: {}", state.as_str(), f.message)?;
            for w in warnings {
                warn_line(Some(w), false, out)?;
            }
            Ok(0)
        }
        Command::Unanswer { id, at } => {
            let db = at.store()?;
            require_store(&db)?;
            let journal = journal_lock(&db)?;
            let mut warnings = Vec::new();
            let store = open_for_writing(&db, false, journal.journal(), &mut warnings)?;
            let answers = store.answers()?;
            let full = resolve_prefix(&id, answers.iter().map(|a| a.finding_id.as_str()))?;
            store.unanswer(&full)?;
            warnings.extend(journal.journal().and_then(|j| {
                journal_line(
                    j,
                    europenny_intake::JournalEntry::new("bank_unanswer", "ok").id(full.clone()),
                )
            }));
            writeln!(out, "removed the answers to {full}")?;
            for w in warnings {
                warn_line(Some(w), false, out)?;
            }
            Ok(0)
        }
        Command::CloseAccount {
            account,
            from,
            words,
            at,
            json,
        } => {
            let db = at.store()?;
            let from = parse_date(&from, "--from")?;
            require_store(&db)?;
            let journal = journal_lock(&db)?;
            let mut warnings = Vec::new();
            let store = open_for_writing(&db, false, journal.journal(), &mut warnings)?;
            let c = store.close_account(&account, from, &words, now)?;
            warnings.extend(journal.journal().and_then(|j| {
                journal_line(
                    j,
                    europenny_intake::JournalEntry::new("bank_close_account", "ok")
                        .id(c.account_shown.clone())
                        .detail(c.sentence()),
                )
            }));
            closure_out(&c, warnings, json, out)
        }
        Command::ReopenAccount {
            account,
            words,
            at,
            json,
        } => {
            let db = at.store()?;
            require_store(&db)?;
            let journal = journal_lock(&db)?;
            let mut warnings = Vec::new();
            let store = open_for_writing(&db, false, journal.journal(), &mut warnings)?;
            let c = store.reopen_account(&account, &words, now)?;
            warnings.extend(journal.journal().and_then(|j| {
                journal_line(
                    j,
                    europenny_intake::JournalEntry::new("bank_reopen_account", "ok")
                        .id(c.account_shown.clone())
                        .detail(c.sentence()),
                )
            }));
            closure_out(&c, warnings, json, out)
        }
        Command::Status { at, booking, json } => {
            let db = at.store()?;
            let store = open_existing(&db)?;
            if let Some(id) = booking {
                let Some(d) = store.booking(id.trim())? else {
                    bail!("no booking {:?}", id.trim());
                };
                if json {
                    writeln!(out, "{}", serde_json::to_string_pretty(&d)?)?;
                } else {
                    write!(out, "{}", render_booking(&d))?;
                }
                return Ok(0);
            }
            let st = store.status()?;
            if json {
                writeln!(out, "{}", serde_json::to_string_pretty(&st)?)?;
            } else {
                write!(out, "{}", render_status(&st))?;
            }
            Ok(0)
        }
        Command::Retire {
            id,
            reason,
            at,
            json,
        } => {
            let db = at.store()?;
            open_existing(&db)?;
            let journal = journal_lock(&db)?;
            let mut warnings = Vec::new();
            let mut store = open_for_writing(&db, false, journal.journal(), &mut warnings)?;
            let r = store.retire(id.trim(), &reason, now)?;
            let warning = journal.journal().and_then(|j| {
                journal_line(
                    j,
                    europenny_intake::JournalEntry::new("bank_retire", "ok")
                        .id(r.id.clone())
                        .detail(format!(
                            "{} {} - reason: {}",
                            r.date,
                            money(r.amount_minor, &r.currency),
                            r.reason
                        )),
                )
            });
            if json {
                writeln!(out, "{}", serde_json::to_string_pretty(&r)?)?;
            } else {
                writeln!(
                    out,
                    "retired {} {} {} {}: {}\nkept in the store, no longer counted; `europenny bank restore {}` undoes it",
                    mark(&r.id),
                    r.date,
                    money(r.amount_minor, &r.currency),
                    r.counterparty,
                    r.reason,
                    mark(&r.id)
                )?;
            }
            for w in warnings {
                warn_line(Some(w), json, out)?;
            }
            warn_line(warning, json, out)?;
            Ok(0)
        }
        Command::KeepBoth {
            id,
            other,
            at,
            json,
        } => {
            let db = at.store()?;
            open_existing(&db)?;
            let journal = journal_lock(&db)?;
            let mut warnings = Vec::new();
            let store = open_for_writing(&db, false, journal.journal(), &mut warnings)?;
            let key = store.keep_both(id.trim(), other.trim(), now)?;
            let warning = journal.journal().and_then(|j| {
                journal_line(
                    j,
                    europenny_intake::JournalEntry::new("bank_keep_both", "ok")
                        .id(key.clone())
                        .detail("the person keeps both bookings; no longer offered as twins"),
                )
            });
            if json {
                writeln!(
                    out,
                    "{}",
                    serde_json::to_string_pretty(&json!({"kept": [id, other], "key": key}))?
                )?;
            } else {
                writeln!(
                    out,
                    "kept both {id} and {other}; they are no longer offered as possible twins"
                )?;
            }
            for w in warnings {
                warn_line(Some(w), json, out)?;
            }
            warn_line(warning, json, out)?;
            Ok(0)
        }
        Command::Restore { id, at, json } => {
            let db = at.store()?;
            open_existing(&db)?;
            let journal = journal_lock(&db)?;
            let mut warnings = Vec::new();
            let mut store = open_for_writing(&db, false, journal.journal(), &mut warnings)?;
            let r = store.restore(id.trim())?;
            let warning = journal.journal().and_then(|j| {
                journal_line(
                    j,
                    europenny_intake::JournalEntry::new("bank_restore", "ok")
                        .id(r.id.clone())
                        .detail(format!("{} {}", r.date, money(r.amount_minor, &r.currency))),
                )
            });
            if json {
                writeln!(out, "{}", serde_json::to_string_pretty(&r)?)?;
            } else {
                writeln!(
                    out,
                    "restored {} {} {}; it counts again",
                    mark(&r.id),
                    r.date,
                    money(r.amount_minor, &r.currency)
                )?;
            }
            for w in warnings {
                warn_line(Some(w), json, out)?;
            }
            warn_line(warning, json, out)?;
            Ok(0)
        }
        Command::AcceptHeld {
            id,
            same_as,
            at,
            json,
        } => {
            let db = at.store()?;
            open_existing(&db)?;
            let journal = journal_lock(&db)?;
            let mut warnings = Vec::new();
            let mut store = open_for_writing(&db, false, journal.journal(), &mut warnings)?;
            let r = match &same_as {
                Some(b) => store.link_held(id, b, now)?,
                None => store.accept_held(id, now)?,
            };
            let warning = journal.journal().and_then(|j| {
                journal_line(
                    j,
                    europenny_intake::JournalEntry::new("bank_accept_held", "ok")
                        .id(format!("held-{id}"))
                        .detail(format!(
                            "{} {}; {} statement(s) no longer balance-checked",
                            if same_as.is_some() {
                                "linked by the person to the stored booking"
                            } else {
                                "stored as"
                            },
                            r.transaction_id,
                            r.proof_broken.len()
                        )),
                )
            });
            if json {
                writeln!(out, "{}", serde_json::to_string_pretty(&r)?)?;
            } else if same_as.is_some() {
                writeln!(
                    out,
                    "linked the held row {id} to the stored booking {}; nothing new was stored",
                    mark(&r.transaction_id)
                )?;
            } else {
                write!(out, "{}", render_accepted(&r, &[]))?;
            }
            for w in warnings {
                warn_line(Some(w), json, out)?;
            }
            warn_line(warning, json, out)?;
            Ok(0)
        }
        Command::Counterparty {
            text,
            at,
            from,
            to,
            in_purpose,
            raw,
            json,
        } => {
            let db = at.store()?;
            let query = CounterpartyQuery {
                text,
                from: from
                    .as_deref()
                    .map(|s| parse_date(s, "--from"))
                    .transpose()?,
                to: to.as_deref().map(|s| parse_date(s, "--to")).transpose()?,
                include_purpose: in_purpose,
            };
            if query.text.trim().is_empty() {
                bail!("search text is empty");
            }
            let store = open_existing(&db)?;
            let report = counterparty_report(&store.transactions(query.from, query.to)?, &query);
            if json {
                let mut v = serde_json::to_value(&report)?;
                let bookings = report
                    .bookings
                    .iter()
                    .map(|t| transaction_json(t, raw))
                    .collect::<Result<Vec<_>>>()?;
                v["bookings"] = Value::Array(bookings);
                writeln!(out, "{}", serde_json::to_string_pretty(&v)?)?;
                return Ok(0);
            }
            let range = match (report.from, report.to) {
                (None, None) => "all dates".to_string(),
                (f, t) => format!(
                    "{} to {}",
                    f.map_or("start".to_string(), |d| d.to_string()),
                    t.map_or("end".to_string(), |d| d.to_string())
                ),
            };
            writeln!(
                out,
                "Bookings matching {:?} ({range}): {}",
                report.query,
                report.bookings.len()
            )?;
            if !report.bookings.is_empty() {
                writeln!(out)?;
                writeln!(
                    out,
                    "{:<10}  {:>10}  {:<30}  PURPOSE",
                    "DATE", "AMOUNT", "PAYEE"
                )?;
                for t in &report.bookings {
                    writeln!(
                        out,
                        "{}  {:>10}  {:<30}  {}",
                        t.booking_date,
                        money(t.amount_minor, &t.currency),
                        t.payee,
                        t.purpose.as_deref().unwrap_or("")
                    )?;
                    if raw {
                        writeln!(out, "            account {}: {}", t.account, t.raw_row)?;
                    }
                }
            }
            writeln!(out)?;
            for dir in [Direction::Debit, Direction::Credit] {
                let label = match dir {
                    Direction::Debit => "debits: ",
                    Direction::Credit => "credits:",
                };
                let totals: Vec<_> = report
                    .totals
                    .iter()
                    .filter(|t| t.direction == dir)
                    .collect();
                if totals.is_empty() {
                    writeln!(out, "{label} 0")?;
                }
                for t in totals {
                    writeln!(
                        out,
                        "{label} {}, sum {} {}",
                        t.count,
                        money(t.sum_minor, &t.currency),
                        t.currency
                    )?;
                }
            }
            Ok(0)
        }
    }
}

fn print_recurring(d: &Detection, json: bool, out: &mut dyn Write) -> Result<()> {
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(d)?)?;
        return Ok(());
    }
    writeln!(out, "{} recurring series", d.series.len())?;
    if !d.series.is_empty() {
        writeln!(out)?;
        writeln!(
            out,
            "{:<6}  {:<10}  {:<11}  {:>4}  {:>10}  {:<8}  {:<10}  {:<10}  {:>3}  {:<10}  COUNTERPARTY",
            "DIR", "CLASS", "CADENCE", "DAY", "AMOUNT", "KIND", "FIRST", "LAST", "N", "DUE"
        )?;
        for s in &d.series {
            let day = match (s.within_month, s.schedule_day, s.schedule_weekday) {
                (true, _, _) => "any".to_string(),
                (_, Some(day), _) => day.to_string(),
                (_, _, Some(wd)) => ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
                    .get(usize::from(wd))
                    .copied()
                    .unwrap_or("?")
                    .to_string(),
                _ => "?".to_string(),
            };
            writeln!(
                out,
                "{:<6}  {:<10}  {:<11}  {:>4}  {:>10}  {:<8}  {}  {}  {:>3}  {}  {}",
                s.direction.as_str(),
                s.class.as_str(),
                s.cadence.as_str(),
                day,
                money(s.typical_amount_minor, &s.currency),
                s.amount_kind.as_str(),
                s.first_date,
                s.last_date,
                s.count,
                s.next_due,
                s.counterparty
            )?;
        }
    }
    if !d.candidates.is_empty() {
        writeln!(out)?;
        writeln!(
            out,
            "{} candidate(s) with two bookings, not yet a series",
            d.candidates.len()
        )?;
        for c in &d.candidates {
            let dates: Vec<String> = c.dates.iter().map(Date::to_string).collect();
            writeln!(
                out,
                "{:<6}  {:<11}  {:>10}  {}  next {}  {}",
                c.direction.as_str(),
                c.cadence.as_str(),
                money(c.amount_minor, &c.currency),
                dates.join(", "),
                c.expected_next,
                c.counterparty
            )?;
        }
    }
    Ok(())
}

fn print_findings(
    assessment: &Assessment,
    shown: &[&Finding],
    store_lines: &[String],
    json: bool,
    out: &mut dyn Write,
) -> Result<()> {
    let all = &assessment.findings;
    let horizon = &assessment.horizon;
    let as_of = horizon.as_of;
    let historic = all
        .iter()
        .filter(|f| f.historic && !f.state.closes())
        .count();
    let resolved = all
        .iter()
        .filter(|f| f.state == FindingState::ResolvedByEvidence)
        .count();
    let answered = all.iter().filter(|f| f.state.closes()).count() - resolved;
    if json {
        let mut value = json!({
            "as_of": as_of,
            "findings": shown,
            "not_shown": all.len() - shown.len(),
            "historic": historic,
            "answered": answered,
            "resolved_by_evidence": resolved,
            "horizon": horizon,
            "notice": assessment.notice,
        });
        if !store_lines.is_empty() {
            value["store"] = json!(store_lines);
        }
        writeln!(out, "{}", serde_json::to_string_pretty(&value)?)?;
        return Ok(());
    }
    let hidden = all.len() - shown.len();
    write!(out, "Findings as of {as_of}: {}", shown.len())?;
    if hidden > 0 {
        let parts: Vec<String> = [
            (historic, "in history"),
            (answered, "answered"),
            (resolved, "resolved by a booking"),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
        write!(
            out,
            " ({hidden} not shown: {}; --all shows them)",
            parts.join(", ")
        )?;
    }
    writeln!(out)?;
    if let Some(line) = horizon.line() {
        writeln!(out, "  {line}")?;
    }
    if let Some(note) = &assessment.notice {
        writeln!(out, "  {note}")?;
    }
    for line in store_lines {
        writeln!(out, "  {line}")?;
    }
    let shown_ids: Vec<&str> = shown.iter().map(|f| f.id.as_str()).collect();
    for kind in FindingKind::ALL {
        let n = all
            .iter()
            .filter(|f| f.kind == kind && f.historic && !shown_ids.contains(&f.id.as_str()))
            .count();
        if n > 0 {
            writeln!(out, "  in history: {n} {}", kind.as_str())?;
        }
    }
    if !shown.is_empty() {
        writeln!(out)?;
    }
    for f in shown {
        let mut line = format!(
            "{}  {:<8} {:<17} {}",
            f.id.get(..SHORT_ID).unwrap_or(&f.id),
            f.severity.as_str().to_uppercase(),
            f.kind.as_str(),
            f.message
        );
        if f.historic {
            line.push_str(" [history]");
        }
        if let Some(c) = &f.changed {
            line.push_str(&format!(" [{c}]"));
        } else if let Some(a) = &f.answered {
            match &a.words {
                Some(n) => line.push_str(&format!(" [{}: {n}]", a.state.as_str())),
                None => line.push_str(&format!(" [{}]", a.state.as_str())),
            }
        } else if f.state == FindingState::ResolvedByEvidence {
            line.push_str(" [resolved_by_evidence]");
        }
        writeln!(out, "{line}")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/bank")
    }

    /// The invented fixture bank's profile, as a path.
    fn west() -> String {
        fixtures()
            .join("profiles/musterbank-west.toml")
            .to_str()
            .unwrap()
            .to_string()
    }

    /// A store path inside a fresh temporary directory, removed when the
    /// guard drops.
    fn temp_db(tag: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::Builder::new()
            .prefix(&format!("europenny-cli-bank-{tag}-"))
            .tempdir()
            .unwrap();
        let db = dir.path().join("bank.db");
        (dir, db)
    }

    fn exec_code(args: &[&str]) -> (i32, String) {
        let argv = std::iter::once("europenny bank").chain(args.iter().copied());
        let parsed = BankArgs::try_parse_from(argv).unwrap();
        let mut buf = Vec::new();
        let code = execute(
            parsed.command,
            Date::parse_iso("2026-12-04").unwrap(),
            "2026-12-04T08:00:00Z",
            &mut buf,
        )
        .unwrap();
        (code, String::from_utf8(buf).unwrap())
    }

    fn exec(args: &[&str]) -> String {
        exec_code(args).1
    }

    fn import_both(db: &Path) -> (String, String) {
        let db = db.to_str().unwrap();
        let a = fixtures().join("musterbank-west-2025-10-to-2026-08.csv");
        let b = fixtures().join("musterbank-west-2026-07-to-2026-11.csv");
        (
            exec(&[
                "import",
                a.to_str().unwrap(),
                "--profile",
                west().as_str(),
                "--db",
                db,
            ]),
            exec(&[
                "import",
                b.to_str().unwrap(),
                "--profile",
                west().as_str(),
                "--db",
                db,
            ]),
        )
    }

    fn exec_err(args: &[&str]) -> String {
        let argv = std::iter::once("europenny bank").chain(args.iter().copied());
        let parsed = BankArgs::try_parse_from(argv).unwrap();
        let mut buf = Vec::new();
        let e = execute(
            parsed.command,
            Date::parse_iso("2026-12-04").unwrap(),
            "2026-12-04T08:00:00Z",
            &mut buf,
        )
        .unwrap_err();
        format!("{e:#}")
    }

    #[test]
    fn status_retire_restore_and_accept_held_by_the_person() {
        let (_dir_db, db) = temp_db("attended");
        import_both(&db);
        let d = db.to_str().unwrap();
        // A store outside a data folder is written under a lock in its own
        // folder (and not logged).
        assert!(db.parent().unwrap().join(".europenny-write.lock").is_file());
        let status = exec(&["status", "--db", d]);
        assert!(status.starts_with("bank status: 1 account(s)"), "{status}");
        assert!(status.contains(": exported ("), "{status}");
        assert!(!status.contains("1234567890"), "{status}");
        let v: Value = serde_json::from_str(&exec(&["status", "--db", d, "--json"])).unwrap();
        assert_eq!(v["accounts"].as_array().unwrap().len(), 1);
        let id = Store::open_read_only(&db)
            .unwrap()
            .unwrap()
            .transactions(None, None)
            .unwrap()[0]
            .id
            .clone();
        // Shown as ten hex digits and the ordinal; the shown form, a
        // unique prefix or the full id are accepted.
        let shown = Store::open_read_only(&db)
            .unwrap()
            .unwrap()
            .short_booking_ids()
            .unwrap()[&id]
            .clone();
        assert_eq!(shown, format!("{}-0", &id[..10]));
        let one = exec(&["status", "--db", d, "--booking", &shown]);
        assert!(one.contains("source csv"), "{one}");
        assert!(!one.contains(&id), "{one}");
        assert!(exec_err(&["status", "--db", d, "--booking", "abc"]).contains("too short"));
        let r = exec(&[
            "retire",
            &id[..12],
            "--reason",
            "doppelt, sagt die Bank",
            "--db",
            d,
        ]);
        assert!(r.starts_with(&format!("retired {shown} ")), "{r}");
        assert!(
            r.contains(&format!("`europenny bank restore {shown}` undoes it")),
            "{r}"
        );
        let f = exec(&["findings", "--db", d]);
        assert!(f.contains("1 booking(s) retired by the person"), "{f}");
        let v: Value = serde_json::from_str(&exec(&["findings", "--db", d, "--json"])).unwrap();
        assert_eq!(v["store"].as_array().unwrap().len(), 1);
        assert!(
            exec_err(&["retire", &id, "--reason", "again", "--db", d]).contains("no live booking")
        );
        assert!(exec(&["restore", &shown, "--db", d]).contains("it counts again"));
        assert!(exec_err(&["accept-held", "7", "--db", d]).contains("7 is no held row"));
        // A store with a second name is not opened for writing.
        let other = db.with_file_name("second-name.db");
        std::fs::hard_link(&db, &other).unwrap();
        let e = exec_err(&["retire", &id, "--reason", "x", "--db", d]);
        assert!(e.contains("2 names"), "{e}");
    }

    #[test]
    fn a_currency_without_cents_is_printed_in_its_own_digits() {
        let (dir, db) = temp_db("yen");
        let profile = dir.path().join("yen.toml");
        std::fs::write(
            &profile,
            "name = \"yen\"\ndate_format = \"yyyy-mm-dd\"\ncurrency = \"JPY\"\n\
             default_account = \"1234567890\"\n\
             [amount]\ndecimal_separator = \".\"\nsign = \"negative_is_debit\"\n\
             [columns]\nbooking_date = \"date\"\namount = \"amount\"\npayee = \"payee\"\n",
        )
        .unwrap();
        let csv = dir.path().join("yen.csv");
        let mut text = "date,amount,payee\n".to_string();
        for m in 3..=11 {
            text += &format!("2026-{m:02}-16,-5000,Wolkenabo Test GmbH\n");
        }
        std::fs::write(&csv, text).unwrap();
        let d = db.to_str().unwrap();
        exec(&[
            "import",
            csv.to_str().unwrap(),
            "--profile",
            profile.to_str().unwrap(),
            "--db",
            d,
        ]);
        let paid = exec(&["counterparty", "Wolkenabo", "--db", d]);
        assert!(paid.contains("sum -45000 JPY"), "{paid}");
        let series = exec(&["recurring", "--db", d]);
        assert!(series.contains(" -5000  fixed"), "{series}");
        let id = Store::open_read_only(&db)
            .unwrap()
            .unwrap()
            .transactions(None, None)
            .unwrap()[0]
            .id
            .clone();
        let gone = exec(&["retire", &id[..12], "--reason", "test", "--db", d]);
        assert!(gone.contains(" -5000 "), "{gone}");
    }

    #[test]
    fn a_closed_account_expects_nothing_after_its_closing() {
        let (_dir_db, db) = temp_db("stale");
        import_both(&db);
        // A second account without a name, last exported with September: a
        // gym debit on the 5th that was never moved to the main account.
        let csv = db.with_file_name("old-account.csv");
        let mut text = String::from(
            "Vorgang,Datum,Kartenzeit,Betrag,Gegenseite,IBAN,BIC,Zweck,Notiz,Konto,Kontobezeichnung,Rubrik,Unterrubrik,Bargeld\n",
        );
        for m in 1..=9 {
            text.push_str(&format!(
                "SEPA-Lastschrift,05.{m:02}.2026,,\"-24,00 €\",Beispiel Turnhalle e.V.,DE00454500000000000045,TESTDEFFXXX,Beitrag {m:02}/2026,,1111222233,,Freizeit,Sport,\n"
            ));
        }
        std::fs::write(&csv, text).unwrap();
        let db = db.to_str().unwrap();
        let imported = exec(&[
            "import",
            csv.to_str().unwrap(),
            "--profile",
            west().as_str(),
            "--db",
            db,
        ]);
        let text = exec(&["findings", "--db", db, "--as-of", "2026-12-04"]);
        let line = text
            .lines()
            .find(|l| l.contains("stale_account"))
            .unwrap_or_default();
        assert!(
            line.ends_with(
                "account ending 2233: no bookings since 2026-09-05; 2 expected payments cannot be checked: Beispiel Turnhalle e.V. It was not booked on any other account since. Import a newer export, or record that the account is closed: payments expected after the closing date are then not expected."
            ),
            "{imported}\n{text}"
        );
        assert!(!text.contains("1111222233"), "{text}");
        assert!(
            !text.contains("stopped_series   Beispiel Turnhalle"),
            "{imported}\n{text}"
        );
        // Recorded as closed from 2026-09-06: what was expected after it is
        // not expected; nothing stale, nothing stopped.
        Store::open(Path::new(db))
            .unwrap()
            .close_account(
                "2233",
                Date::parse_iso("2026-09-06").unwrap(),
                "closed in September",
                "t",
            )
            .unwrap();
        let text = exec(&["findings", "--db", db, "--as-of", "2026-12-04"]);
        assert!(!text.contains("stale_account"), "{text}");
        assert!(!text.contains("Beispiel Turnhalle"), "{text}");
    }

    #[test]
    fn import_lists_unknown_type_labels() {
        let (_dir_db, db) = temp_db("labels");
        let csv = db.with_file_name("labels.csv");
        let header = "Vorgang,Datum,Kartenzeit,Betrag,Gegenseite,IBAN,BIC,Zweck,Notiz,Konto,Kontobezeichnung,Rubrik,Unterrubrik,Bargeld";
        let rows = [
            "Online-Kartenzahlung,03.10.2026,,\"-9,99 €\",Musikdienst,,,,,1,Giro,,,",
            "Sonderposten,04.10.2026,,\"-1,00 €\",Bank,,,,,1,Giro,,,",
            "Sonderposten,05.10.2026,,\"-2,00 €\",Bank,,,,,1,Giro,,,",
            "Lastschriftrückgabe,06.10.2026,,\"9,99 €\",Musikdienst,,,,,1,Giro,,,",
        ];
        std::fs::write(&csv, format!("{header}\n{}\n", rows.join("\n"))).unwrap();
        let text = exec(&[
            "import",
            csv.to_str().unwrap(),
            "--profile",
            west().as_str(),
            "--db",
            db.to_str().unwrap(),
        ]);
        assert!(
            text.contains("kind labels not mapped (stored as other; add them to the profile's [kinds]): \"Sonderposten\" 2"),
            "{text}"
        );
        assert!(!text.contains("Online-Kartenzahlung"), "{text}");
        let findings = exec(&[
            "findings",
            "--db",
            db.to_str().unwrap(),
            "--as-of",
            "2026-10-10",
        ]);
        assert!(findings.contains("ALERT    returned_debit"), "{findings}");
    }

    #[test]
    fn import_reports_counts_and_skips_overlap() {
        let (_dir_db, db) = temp_db("import");
        let (first, second) = import_both(&db);
        assert!(first.contains(", already stored 0,"), "{first}");
        assert!(
            first.contains("\ndate range: 2025-10-01 to 2026-08-31\n"),
            "{first}"
        );
        assert!(!second.contains(", already stored 0,"), "{second}");
        let json = exec(&["recurring", "--db", db.to_str().unwrap(), "--json"]);
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert!(v["series"].as_array().is_some_and(|s| !s.is_empty()));
        assert!(v["series"][0]["class"].is_string());
        let text = exec(&["recurring", "--db", db.to_str().unwrap()]);
        assert!(text.contains("obligation"), "{text}");
    }

    #[test]
    fn findings_history_and_fail_on() {
        let (_dir_db, db) = temp_db("findings");
        import_both(&db);
        let db = db.to_str().unwrap();
        let text = exec(&["findings", "--db", db, "--as-of", "2026-09-29"]);
        assert!(text.contains("ALERT    missing_payment"), "{text}");
        assert!(text.contains("Vermietung Lindenhof GbR"), "{text}");

        let (code, _) = exec_code(&[
            "findings",
            "--db",
            db,
            "--as-of",
            "2026-09-29",
            "--fail-on",
            "alert",
        ]);
        assert_eq!(code, 1);
        let (code, _) = exec_code(&[
            "findings",
            "--db",
            db,
            "--as-of",
            "2026-12-04",
            "--fail-on",
            "alert",
        ]);
        assert_eq!(code, 0);
        let (code, _) = exec_code(&[
            "findings",
            "--db",
            db,
            "--as-of",
            "2026-12-04",
            "--fail-on",
            "info",
        ]);
        assert_eq!(code, 1);

        let json = exec(&["findings", "--db", db, "--as-of", "2026-12-04", "--json"]);
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["as_of"], "2026-12-04");
        let kinds: Vec<&str> = v["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|f| f["kind"].as_str())
            .collect();
        assert!(kinds.contains(&"amount_change"), "{kinds:?}");
        assert!(!kinds.contains(&"duplicate_payment"), "{kinds:?}");
        let hist = exec(&[
            "findings",
            "--db",
            db,
            "--as-of",
            "2026-12-04",
            "--include-history",
        ]);
        assert!(hist.contains("duplicate_payment"), "{hist}");
        assert!(hist.contains("[history]"), "{hist}");
        assert!(!hist.contains("in history:"), "{hist}");
        // The default view says what the history holds, one kind per line.
        // The skipped rent and lease months that nothing made up are
        // current, not history: the rent as a warning, the lease as info.
        let text = exec(&["findings", "--db", db, "--as-of", "2026-12-04"]);
        assert!(
            text.starts_with(
                "Findings as of 2026-12-04: 4 (3 not shown: 3 in history; --all shows them)\n  in history: 1 stopped_series\n  in history: 1 amount_change\n  in history: 1 duplicate_payment\n"
            ),
            "{text}"
        );
        assert!(!text.contains("missing_payment\n"), "{text}");
        assert!(
            text.contains("WARNING  missing_payment   Vermietung Lindenhof GbR"),
            "{text}"
        );
        assert!(
            text.contains("INFO     missing_payment   Beispiel Auto Leasing GmbH"),
            "{text}"
        );
        // The data ends on 2026-11-30: a month later the payments due since
        // are not missing, they cannot be checked, and the output says so.
        let text = exec(&["findings", "--db", db, "--as-of", "2027-01-15"]);
        assert!(!text.contains("ALERT"), "{text}");
        let second = text.lines().nth(1).unwrap_or_default();
        assert_eq!(
            second,
            "  bank data ends 2026-11-30; 12 payments expected since then cannot be checked.",
            "{text}"
        );
        let json = exec(&["findings", "--db", db, "--as-of", "2027-01-15", "--json"]);
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["horizon"]["data_ends"], "2026-11-30");
        assert_eq!(v["horizon"]["unchecked_count"], 12);
        assert_eq!(v["horizon"]["unchecked"].as_array().unwrap().len(), 5);
    }

    /// Review: reading commands migrated an older store. They open it
    /// read-only and name the command that upgrades it; `ack` upgrades it
    /// under the write lock with a `bank_migrate` run log line.
    /// The statement commands stay, and their help says they are not yet
    /// offered to sessions.
    #[test]
    fn the_data_folder_names_the_store() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        std::fs::create_dir_all(data.join("_europenny")).unwrap();
        let d = data.to_str().unwrap();
        let a = fixtures().join("musterbank-west-2025-10-to-2026-08.csv");
        exec(&[
            "import",
            a.to_str().unwrap(),
            "--profile",
            west().as_str(),
            "--data",
            d,
        ]);
        // The store at its standard place, read from --data alone.
        assert!(data.join("_europenny/europenny.db").is_file());
        assert!(exec(&["status", "--data", d]).contains("bookings"));
        assert!(exec(&["findings", "--data", d]).starts_with("Findings as of"));
        assert!(exec(&["recurring", "--data", d]).contains("recurring series"));
        // The store and the folder as pure decisions on the paths.
        let p = Path::new("p");
        let standard = p.join("_europenny").join("europenny.db");
        assert_eq!(store_of(Some(p), None).unwrap(), Some(standard.clone()));
        assert_eq!(
            store_of(None, Some(Path::new("x.db"))).unwrap(),
            Some(PathBuf::from("x.db"))
        );
        assert_eq!(store_of(None, None).unwrap(), None);
        // Both: only when --db is the data folder's own store.
        let e = store_of(Some(p), Some(Path::new("x.db")))
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("is not the bank store of the data folder"),
            "{e}"
        );
        assert_eq!(
            store_of(Some(p), Some(&standard)).unwrap(),
            Some(standard.clone())
        );
        assert!(store_of(Some(p), Some(Path::new("./p/_europenny/europenny.db"))).is_ok());
        assert!(same_path(Path::new("a/b"), Path::new("./a/b")));
        assert!(!same_path(Path::new("a/b"), Path::new("a/c")));
        assert_eq!(same_path(Path::new("A/b"), Path::new("a/b")), cfg!(windows));
        // On the command line: refused before anything is read or written.
        let other = tmp.path().join("other.db");
        let e = exec_err(&["status", "--data", d, "--db", other.to_str().unwrap()]);
        assert!(
            e.contains("is not the bank store of the data folder"),
            "{e}"
        );
        assert!(!other.exists());
        // One of the two is needed; --db stays out of the help.
        let parse = |v: &[&str]| {
            BankArgs::try_parse_from(std::iter::once("europenny bank").chain(v.iter().copied()))
        };
        assert!(parse(&["findings"]).is_err());
        assert!(parse(&["findings", "--db", "s.db"]).is_ok());
        use clap::CommandFactory;
        let mut cmd = BankArgs::command();
        for name in ["import", "findings", "status", "answer", "profile-check"] {
            let help = cmd
                .find_subcommand_mut(name)
                .unwrap()
                .render_long_help()
                .to_string();
            assert!(help.contains("--data"), "{name}: {help}");
            assert!(!help.contains("--db"), "{name}: {help}");
        }
    }

    #[test]
    fn the_held_back_commands_say_so_in_their_help() {
        use clap::CommandFactory;
        let cmd = BankArgs::command();
        for name in [
            "bookings-check",
            "bookings-write",
            "retire",
            "restore",
            "accept-held",
        ] {
            let sub = cmd.find_subcommand(name).unwrap();
            let help = sub.get_about().map(ToString::to_string).unwrap_or_default();
            assert!(
                help.contains("Not yet offered to sessions"),
                "{name}: {help}"
            );
        }
        let import = cmd.find_subcommand("import").unwrap();
        let help = import
            .get_about()
            .map(ToString::to_string)
            .unwrap_or_default();
        assert!(!help.contains("Not yet offered"));
    }

    #[test]
    fn reading_never_migrates_an_older_store() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("data/_europenny/bank.db");
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        // A store as the version-1 build wrote it (schema 3 added columns
        // that cannot be dropped again from a current store).
        Store::create_at_version(&db, 1).unwrap();
        let before = std::fs::read(&db).unwrap();
        let dbs = db.to_str().unwrap();
        let run = |args: &[&str]| {
            let argv = std::iter::once("europenny bank").chain(args.iter().copied());
            let parsed = BankArgs::try_parse_from(argv).unwrap();
            let mut buf = Vec::new();
            execute(
                parsed.command,
                Date::parse_iso("2026-12-04").unwrap(),
                "2026-12-04T08:00:00Z",
                &mut buf,
            )
            .map(|_| String::from_utf8(buf).unwrap())
        };
        for args in [
            vec!["findings", "--db", dbs],
            vec!["recurring", "--db", dbs],
            vec!["counterparty", "leasing", "--db", dbs],
        ] {
            let e = format!("{:#}", run(&args).unwrap_err());
            assert!(e.contains("older schema 1"), "{e}");
            assert!(e.contains("europenny bank import"), "{e}");
        }
        assert_eq!(std::fs::read(&db).unwrap(), before);
        // A writer migrates, under the lock, with a run log line.
        let e = format!(
            "{:#}",
            run(&["answer", "ffffffff", "seen", "--db", dbs]).unwrap_err()
        );
        assert!(e.contains("no finding id"), "{e}");
        let log =
            std::fs::read_to_string(tmp.path().join("data/_europenny/journal.jsonl")).unwrap();
        assert!(log.contains("bank_migrate"), "{log}");
        assert!(log.contains("schema 1 to 4"), "{log}");
        assert!(run(&["findings", "--db", dbs]).is_ok());
        // A file that is no store: refused, unchanged.
        let other = tmp.path().join("other.db");
        rusqlite::Connection::open(&other)
            .unwrap()
            .execute_batch("CREATE TABLE notes (x TEXT);")
            .unwrap();
        let o = other.to_str().unwrap();
        let e = format!("{:#}", run(&["findings", "--db", o]).unwrap_err());
        assert!(e.contains("not a europenny bank store"), "{e}");
        let e = format!("{:#}", run(&["unanswer", "ffff", "--db", o]).unwrap_err());
        assert!(e.contains("not a europenny bank store"), "{e}");
    }

    #[test]
    fn answer_and_unanswer_by_prefix() {
        let (_dir_db, db) = temp_db("answer");
        import_both(&db);
        let db = db.to_str().unwrap();
        let text = exec(&["findings", "--db", db, "--as-of", "2026-12-04"]);
        let line = text
            .lines()
            .find(|l| l.contains("amount_change") && l.contains("Streamflix"))
            .unwrap()
            .to_string();
        let prefix = &line[..SHORT_ID];
        // Explained needs the person's words; an unknown state and the
        // tool's own state are refused.
        for (state, want) in [
            ("explained", "explained needs the person's words"),
            ("resolved_by_evidence", "set by the tool only"),
            (
                "later",
                "state must be one of seen, explained, skip_once, not_applicable",
            ),
        ] {
            let e = format!(
                "{:#}",
                try_exec(&["answer", prefix, state, "--db", db, "--as-of", "2026-12-04"])
                    .unwrap_err()
            );
            assert!(e.contains(want), "{state}: {e}");
        }
        let out = exec(&[
            "answer",
            prefix,
            "explained",
            "--db",
            db,
            "--as-of",
            "2026-12-04",
            "--words",
            "cancelled",
        ]);
        assert!(out.starts_with("explained "), "{out}");
        let after = exec(&["findings", "--db", db, "--as-of", "2026-12-04"]);
        assert!(!after.contains("Streamflix"), "{after}");
        assert!(after.contains("1 answered"), "{after}");
        let all = exec(&["findings", "--db", db, "--as-of", "2026-12-04", "--all"]);
        assert!(all.contains("[explained: cancelled]"), "{all}");
        let out = exec(&["unanswer", prefix, "--db", db]);
        assert!(out.starts_with("removed the answers to "), "{out}");
        let again = exec(&["findings", "--db", db, "--as-of", "2026-12-04"]);
        assert!(again.contains("Streamflix"), "{again}");
    }

    #[test]
    fn counterparty_json_hides_raw_fields_unless_asked() {
        let (_dir_db, db) = temp_db("counterparty");
        import_both(&db);
        let db = db.to_str().unwrap();
        let text = exec(&["counterparty", "Beispiel Auto Leasing", "--db", db]);
        assert!(text.contains("debits:  13, sum -4061.85 EUR"), "{text}");
        let text = exec(&[
            "counterparty",
            "leasing",
            "--db",
            db,
            "--from",
            "2026-01-01",
            "--to",
            "2026-03-31",
        ]);
        assert!(text.contains("debits:  3, sum -937.35 EUR"), "{text}");

        let json = exec(&["counterparty", "leasing", "--db", db, "--json"]);
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        let first = &v["bookings"][0];
        assert!(first.get("raw_row").is_none() && first.get("account").is_none());
        assert!(first.get("payee").is_some());
        let json = exec(&["counterparty", "leasing", "--db", db, "--json", "--raw"]);
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["bookings"][0]["account"], "9876543210");
        assert!(v["bookings"][0]["raw_row"].is_string());
    }

    #[test]
    fn run_rejects_bad_usage() {
        assert_eq!(run(&["nonsense".to_string()]), 2);
        assert_eq!(run(&["--help".to_string()]), 0);
        let (_dir_missing, missing) = temp_db("missing");
        let args: Vec<String> = ["recurring", "--db", missing.to_str().unwrap()]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(run(&args), 2);
        assert!(!missing.exists());
        let bad: Vec<String> = ["findings", "--db", "x.db", "--fail-on", "loud"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(run(&bad), 2);
    }

    /// Item 6: every folder of the repository's profiles/ is a profile
    /// folder whose profile reads its sample with no row refused and gives
    /// exactly its expected dry run. Knows no profile by name. With
    /// EUROPENNY_PROFILES_WRITE=1 it writes expected.txt instead (say why
    /// in the commit).
    #[test]
    fn contributed_profiles_read_their_samples() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../profiles");
        let mut seen = 0;
        for entry in std::fs::read_dir(&root).unwrap() {
            let dir = entry.unwrap().path();
            if !dir.is_dir() {
                continue;
            }
            let names: Vec<String> = std::fs::read_dir(&dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            let files =
                profile_folder_files(&names).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
            let expected = dir.join(
                files
                    .expected
                    .unwrap_or_else(|| panic!("{}: no expected.txt", dir.display())),
            );
            let sample = dir.join(&files.sample);
            let profile = dir.join(&files.profile);
            let (code, text) = try_exec(&[
                "profile-check",
                sample.to_str().unwrap(),
                "--profile",
                profile.to_str().unwrap(),
            ])
            .unwrap();
            assert_eq!(code, 0, "{}: {text}", dir.display());
            assert!(text.contains(", refused 0,"), "{}: {text}", dir.display());
            if std::env::var_os("EUROPENNY_PROFILES_WRITE").is_some() {
                std::fs::write(&expected, &text).unwrap();
            }
            let want = std::fs::read_to_string(&expected)
                .unwrap()
                .replace("\r\n", "\n");
            assert_eq!(text, want, "{}", dir.display());
            seen += 1;
        }
        assert!(seen > 0, "no profile folder in {}", root.display());
    }

    #[test]
    fn install_folder_is_a_pure_decision() {
        let from = Path::new("profiles");
        assert_eq!(
            install_folder("some/folder", true, Some(from)).unwrap(),
            PathBuf::from("some/folder")
        );
        assert_eq!(
            install_folder("some/folder", true, None).unwrap(),
            PathBuf::from("some/folder")
        );
        assert_eq!(
            install_folder("musterbank-west", false, Some(from)).unwrap(),
            from.join("musterbank-west")
        );
        for bad in ["../x", "a/b", "a\\b", "C:", "", "Muster"] {
            assert!(install_folder(bad, false, Some(from)).is_err(), "{bad:?}");
        }
        // Review item 6: a bare name without --from has no default folder.
        let e = install_folder("de-c24", false, None)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("profiles folder of the europenny repository")
                && e.contains("profile_write")
                && e.contains("--from <repository>/profiles")
                && e.contains("profile-install <repository>/profiles/de-c24"),
            "{e}"
        );
    }

    /// Review item 5: in an unattended session run the person's own
    /// commands are refused; a pure decision on the parsed command.
    #[test]
    fn the_persons_own_commands_are_refused_in_a_session_run() {
        let parse = |args: &[&str]| {
            BankArgs::try_parse_from(std::iter::once("europenny bank").chain(args.iter().copied()))
                .unwrap()
                .command
        };
        for (args, what) in [
            (
                &["retire", "abc", "--reason", "x", "--db", "s.db"][..],
                "retires a booking",
            ),
            (
                &["restore", "abc", "--db", "s.db"][..],
                "restores a booking",
            ),
            (
                &["accept-held", "1", "--db", "s.db"][..],
                "accepts a held row",
            ),
            (
                &["accept-held", "1", "--same-as", "abc", "--db", "s.db"][..],
                "links a held row",
            ),
            (
                &["keep-both", "a", "b", "--db", "s.db"][..],
                "keeps two bookings",
            ),
            (
                &["answer", "abcd", "seen", "--db", "s.db"][..],
                "answers a finding",
            ),
            (
                &["unanswer", "abcd", "--db", "s.db"][..],
                "removes an answer",
            ),
            (
                &[
                    "close-account",
                    "2233",
                    "--from",
                    "2026-10-01",
                    "--words",
                    "w",
                    "--db",
                    "s.db",
                ][..],
                "records that an account is closed",
            ),
            (
                &["reopen-account", "2233", "--words", "w", "--db", "s.db"][..],
                "records that an account is open again",
            ),
            (
                &[
                    "import",
                    "x.csv",
                    "--profile",
                    "p",
                    "--db",
                    "s.db",
                    "--accept-mismatch",
                ][..],
                "accepts readings that disagree",
            ),
        ] {
            let cmd = parse(args);
            let e = person_only_refusal(&cmd, true).unwrap_or_default();
            assert!(
                e.contains("EUROPENNY_SESSION_RUN is set") && e.contains(what),
                "{args:?}: {e}"
            );
            assert_eq!(person_only_refusal(&cmd, false), None, "{args:?}");
        }
        // An import without --accept-mismatch is no person's word.
        let plain = parse(&["import", "x.csv", "--profile", "p", "--db", "s.db"]);
        assert_eq!(person_only_refusal(&plain, true), None);
    }

    /// Item 6: a profile comes from a folder like the repository's
    /// profiles/ ones, through the check of profile-write, into the data
    /// folder; a store that imported with the same profile text before
    /// keeps every booking under the same id.
    #[test]
    fn profile_install_copies_a_checked_folder_into_the_data_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let folders = tmp.path().join("profiles");
        let folder = folders.join("west");
        std::fs::create_dir_all(&folder).unwrap();
        let text = std::fs::read_to_string(west()).unwrap();
        std::fs::write(folder.join("profile.toml"), &text).unwrap();
        let sample = fixtures().join("musterbank-west-2026-07-to-2026-11.csv");
        std::fs::copy(&sample, folder.join("sample.csv")).unwrap();
        let data = tmp.path().join("data");
        std::fs::create_dir_all(data.join("_europenny")).unwrap();
        let db = data.join("_europenny/europenny.db");
        let (data_s, db_s, from_s) = (
            data.to_str().unwrap(),
            db.to_str().unwrap(),
            folders.to_str().unwrap(),
        );
        // Imported first with the profile text from a file.
        try_exec(&[
            "import",
            sample.to_str().unwrap(),
            "--profile",
            &west(),
            "--db",
            db_s,
        ])
        .unwrap();
        let before: Vec<String> = Store::open(&db)
            .unwrap()
            .transactions(None, None)
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert!(!before.is_empty());
        let installed = data.join("_europenny/profiles/musterbank-west.toml");
        let (_, dry) = try_exec(&[
            "profile-install",
            "west",
            "--from",
            from_s,
            "--data",
            data_s,
            "--dry-run",
        ])
        .unwrap();
        assert!(
            dry.starts_with("dry run: profile musterbank-west would be installed at _europenny/profiles/musterbank-west.toml"),
            "{dry}"
        );
        assert!(!installed.exists());
        // Review item 6: the dry run makes every check of the real run,
        // an installed different profile of that name included (in a data
        // folder of its own).
        let data2 = tmp.path().join("data2");
        let installed2 = data2.join("_europenny/profiles/musterbank-west.toml");
        std::fs::create_dir_all(data2.join("_europenny/profiles")).unwrap();
        let other_text = format!("{text}\n# another version\n");
        std::fs::write(&installed2, &other_text).unwrap();
        let data2_s = data2.to_str().unwrap();
        let install2 = |more: &[&str]| {
            let mut args = vec![
                "profile-install",
                "west",
                "--from",
                from_s,
                "--data",
                data2_s,
            ];
            args.extend_from_slice(more);
            try_exec(&args)
        };
        let (code, dry) = install2(&["--dry-run"]).unwrap();
        assert_eq!(code, 1);
        assert!(
            dry.contains("dry run: profile musterbank-west would be refused: a different profile \"musterbank-west\" is stored"),
            "{dry}"
        );
        let real = install2(&[]).unwrap_err().to_string();
        assert!(
            real.contains("a different profile \"musterbank-west\" is stored"),
            "{real}"
        );
        assert_eq!(std::fs::read_to_string(&installed2).unwrap(), other_text);
        let (code, dry) = install2(&["--dry-run", "--replace"]).unwrap();
        assert_eq!(code, 0);
        assert!(
            dry.starts_with("dry run: profile musterbank-west would be replaced"),
            "{dry}"
        );
        assert_eq!(std::fs::read_to_string(&installed2).unwrap(), other_text);
        let (_, w) = try_exec(&[
            "profile-install",
            "west",
            "--from",
            from_s,
            "--data",
            data_s,
        ])
        .unwrap();
        assert!(
            w.starts_with(
                "profile musterbank-west installed at _europenny/profiles/musterbank-west.toml"
            ),
            "{w}"
        );
        assert_eq!(std::fs::read_to_string(&installed).unwrap(), text);
        let (_, again) = try_exec(&[
            "profile-install",
            folder.to_str().unwrap(),
            "--data",
            data_s,
        ])
        .unwrap();
        assert!(again.contains("unchanged"), "{again}");
        // The installed profile by name: every row is stored already,
        // under the same ids.
        try_exec(&[
            "import",
            sample.to_str().unwrap(),
            "--profile",
            "musterbank-west",
            "--db",
            db_s,
            "--data",
            data_s,
        ])
        .unwrap();
        let after: Vec<String> = Store::open(&db)
            .unwrap()
            .transactions(None, None)
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(before, after);
        // A folder with anything else in it, or whose sample the profile
        // does not read, installs nothing.
        std::fs::write(folder.join("notes.txt"), "x").unwrap();
        let e = try_exec(&[
            "profile-install",
            "west",
            "--from",
            from_s,
            "--data",
            data_s,
        ])
        .unwrap_err()
        .to_string();
        assert!(e.contains("\"notes.txt\""), "{e}");
        let bad = folders.join("bad");
        std::fs::create_dir_all(&bad).unwrap();
        std::fs::write(
            bad.join("profile.toml"),
            text.replace("musterbank-west", "other-bank"),
        )
        .unwrap();
        std::fs::write(bad.join("sample.csv"), "Datum,Betrag\n").unwrap();
        assert!(try_exec(&["profile-install", "bad", "--from", from_s, "--data", data_s]).is_err());
        assert!(!data.join("_europenny/profiles/other-bank.toml").exists());
        assert!(
            try_exec(&[
                "profile-install",
                "../west",
                "--from",
                from_s,
                "--data",
                data_s
            ])
            .is_err()
        );
    }

    #[test]
    fn helpers() {
        assert_eq!(load_profile(&west(), None).unwrap().name, "musterbank-west");
        let e = load_profile("musterbank-west", None)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("is not installed")
                && e.contains("profile-install")
                && e.contains("profiles/"),
            "{e}"
        );
        assert!(load_profile("no-such-profile.toml", None).is_err());
        assert!(parse_date("04.12.2026", "--as-of").is_err());
        assert_eq!(timestamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(timestamp(1_796_382_245), "2026-12-04T11:04:05Z");
        assert!(today_utc() > Date::parse_iso("2026-01-01").unwrap());
        let local = today_local();
        assert!(local.add_days(-1) <= today_utc() && today_utc() <= local.add_days(1));
        assert!(now_utc_timestamp().ends_with('Z'));
        let ids = ["abcd1234ffff0000", "abce0000ffff0000"];
        assert_eq!(resolve_prefix("ABCD", ids.iter().copied()).unwrap(), ids[0]);
        assert!(resolve_prefix("abc", ids.iter().copied()).is_err());
        assert!(resolve_prefix("zz", ids.iter().copied()).is_err());
        assert!(resolve_prefix(" ", ids.iter().copied()).is_err());
        assert_eq!(parse_severity("alert"), Ok(Severity::Alert));
        assert!(parse_severity("loud").is_err());
    }

    /// A store at <data>/_europenny/ logs its import and acknowledgements in
    /// the data folder's run log; a store elsewhere logs nothing.
    #[test]
    fn imports_and_acks_go_into_the_run_log() {
        let data = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(data.path().join("_europenny")).unwrap();
        let db = data.path().join("_europenny").join("europenny.db");
        import_both(&db);
        let list = exec(&[
            "findings",
            "--db",
            db.to_str().unwrap(),
            "--as-of",
            "2026-12-04",
            "--json",
        ]);
        let v: serde_json::Value = serde_json::from_str(&list).unwrap();
        let id = v["findings"][0]["id"].as_str().unwrap().to_string();
        exec(&[
            "answer",
            &id,
            "seen",
            "--db",
            db.to_str().unwrap(),
            "--as-of",
            "2026-12-04",
        ]);
        let j = europenny_intake::read_journal(data.path()).unwrap();
        let ops: Vec<&str> = j.entries.iter().map(|e| e.op.as_str()).collect();
        assert_eq!(ops, ["bank_import", "bank_import", "bank_answer"]);
        assert_eq!(j.entries[0].ids, ["musterbank-west-2025-10-to-2026-08.csv"]);
        assert_eq!(j.entries[0].hashes[0].len(), 64);
        assert_eq!(j.entries[2].ids, [id]);
        let (_dir_elsewhere, elsewhere) = temp_db("nolog");
        import_both(&elsewhere);
        assert!(europenny_intake::data_dir_of_store(&elsewhere).is_none());
    }
    fn try_exec(args: &[&str]) -> Result<(i32, String)> {
        let argv = std::iter::once("europenny bank").chain(args.iter().copied());
        let parsed = BankArgs::try_parse_from(argv).unwrap();
        let mut buf = Vec::new();
        let code = execute(
            parsed.command,
            Date::parse_iso("2026-12-18").unwrap(),
            "2026-12-18T08:00:00Z",
            &mut buf,
        )?;
        let text = String::from_utf8(buf).unwrap();
        for full in ["0099887766", "0099 8877 66"] {
            assert!(!text.contains(full), "{text}");
        }
        Ok((code, text))
    }

    /// Both ways on the command line, in a temporary data folder: a profile
    /// stored and used by name, then statement booking lists.
    #[test]
    fn profiles_and_booking_lists_from_the_command_line() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        std::fs::create_dir_all(data.join("_europenny")).unwrap();
        let filed = data.join("finanzen/akten");
        std::fs::create_dir_all(&filed).unwrap();
        for f in [
            "musterbank-nord-auszug-2026-10.pdf",
            "musterbank-nord-auszug-2026-11.pdf",
            "musterbank-nord-umsaetze-2026-12.png",
        ] {
            std::fs::write(filed.join(f), "synthetic placeholder").unwrap();
        }
        let db = data.join("_europenny").join("europenny.db");
        let (db_s, data_s) = (db.to_str().unwrap(), data.to_str().unwrap());
        let csv = fixtures().join("musterbank-nord-giro-2026-10.csv");
        let csv_s = csv.to_str().unwrap();
        let profile = fixtures().join("profiles").join("musterbank-nord.toml");
        let statements = fixtures().join("../statements");
        let st = |f: &str| statements.join(f).to_str().unwrap().to_string();

        let (_, probe) = try_exec(&["probe", csv_s]).unwrap();
        assert!(
            probe.contains("header on line 4 (skip_lines = 3)"),
            "{probe}"
        );
        let (_, json) = try_exec(&["probe", csv_s, "--json"]).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["probe"]["encoding"], "windows-1252");
        let harbour = fixtures().join("profiles").join("harbour.toml");
        let (code, _) = try_exec(&[
            "profile-check",
            csv_s,
            "--profile",
            harbour.to_str().unwrap(),
        ])
        .unwrap();
        assert_eq!(code, 1);
        let (code, check) = try_exec(&[
            "profile-check",
            csv_s,
            "--profile",
            profile.to_str().unwrap(),
        ])
        .unwrap();
        assert_eq!(code, 0, "{check}");
        assert!(
            try_exec(&[
                "import",
                csv_s,
                "--profile",
                "musterbank-nord",
                "--db",
                db_s
            ])
            .is_err()
        );
        let (_, w) = try_exec(&[
            "profile-write",
            "--data",
            data_s,
            "--name",
            "musterbank-nord",
            "--profile",
            profile.to_str().unwrap(),
            "--file",
            csv_s,
        ])
        .unwrap();
        assert!(
            w.starts_with(
                "profile musterbank-nord created at _europenny/profiles/musterbank-nord.toml"
            ),
            "{w}"
        );
        // The stored profile is found by name through the store's folder.
        let (_, imp) = try_exec(&[
            "import",
            csv_s,
            "--profile",
            "musterbank-nord",
            "--db",
            db_s,
        ])
        .unwrap();
        assert!(imp.contains(", new 5,"), "{imp}");
        let (code, _) = try_exec(&[
            "profile-check",
            csv_s,
            "--profile",
            "musterbank-nord",
            "--db",
            db_s,
        ])
        .unwrap();
        assert_eq!(code, 0);

        let (code, c) = try_exec(&[
            "bookings-check",
            &st("musterbank-nord-2026-11-missing.toml"),
            "--db",
            db_s,
        ])
        .unwrap();
        assert_eq!(code, 1);
        assert!(c.contains("difference -1230 minor units"), "{c}");
        assert!(
            try_exec(&[
                "bookings-write",
                &st("musterbank-nord-2026-11-missing.toml"),
                "--db",
                db_s
            ])
            .is_err()
        );
        let (code, c) = try_exec(&[
            "bookings-check",
            &st("musterbank-nord-2026-10.toml"),
            "--db",
            db_s,
            "--json",
        ])
        .unwrap();
        assert_eq!(code, 0, "{c}");
        let v: serde_json::Value = serde_json::from_str(&c).unwrap();
        assert_eq!(v["check"]["already_stored_count"], 5);
        for f in [
            "musterbank-nord-2026-10.toml",
            "musterbank-nord-2026-11.toml",
            "musterbank-nord-2026-12-no-balances.toml",
        ] {
            try_exec(&["bookings-write", &st(f), "--db", db_s]).unwrap();
        }
        let (_, f) = try_exec(&["findings", "--db", db_s, "--as-of", "2026-12-18"]).unwrap();
        assert!(f.contains("Not proven or exported"), "{f}");
        let j = europenny_intake::read_journal(&data).unwrap();
        let ops: Vec<&str> = j.entries.iter().map(|e| e.op.as_str()).collect();
        assert_eq!(
            ops,
            [
                "profile_write",
                "bank_import",
                "bookings_write",
                "bookings_write",
                "bookings_write"
            ]
        );
        // A source outside the data folder is refused.
        let outside = std::fs::read_to_string(st("musterbank-nord-2026-11.toml"))
            .unwrap()
            .replace(
                "finanzen/akten/musterbank-nord-auszug-2026-11.pdf",
                "../outside.pdf",
            );
        let draft = tmp.path().join("outside.toml");
        std::fs::write(&draft, outside).unwrap();
        let (code, c) =
            try_exec(&["bookings-check", draft.to_str().unwrap(), "--db", db_s]).unwrap();
        assert_eq!(code, 1);
        assert!(c.contains("error: source"), "{c}");
    }
}

#[cfg(test)]
#[path = "cmd_bank_acceptance.rs"]
mod acceptance;
