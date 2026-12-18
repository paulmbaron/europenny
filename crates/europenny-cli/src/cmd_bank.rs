//! `europenny bank ...`: import bank exports, list recurring series, report
//! findings, acknowledge them and answer counterparty questions.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use europenny_bank::{
    BUILTIN_PROFILES, CounterpartyQuery, DataHorizon, Date, Detection, Direction, Finding,
    FindingKind, FindingsConfig, ImportReport, Profile, SCHEMA_VERSION, Severity, Store,
    Transaction, counterparty_report, data_horizon_with, detect_series, findings_with,
    format_minor, parse_csv,
};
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

#[derive(Subcommand, Debug)]
enum Command {
    /// Import a CSV export into the store; overlapping exports are deduplicated.
    Import {
        /// The CSV export.
        csv: PathBuf,
        /// A built-in profile name (c24) or a path to a profile TOML file.
        #[arg(long)]
        profile: String,
        /// The SQLite store; created when missing.
        #[arg(long)]
        db: PathBuf,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// List recurring series (obligations and habits) and two-booking candidates.
    Recurring {
        /// The SQLite store.
        #[arg(long)]
        db: PathBuf,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Report missing payments, stopped series, amount and schedule changes,
    /// new series and duplicates.
    Findings {
        /// The SQLite store.
        #[arg(long)]
        db: PathBuf,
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
    /// Acknowledge a finding so it no longer shows by default.
    Ack {
        /// Finding id or a unique prefix of it.
        id: String,
        /// The SQLite store.
        #[arg(long)]
        db: PathBuf,
        /// A note kept with the acknowledgement.
        #[arg(long)]
        note: Option<String>,
        /// Look the finding up as of this date (YYYY-MM-DD); defaults to today (the local date).
        #[arg(long, value_name = "YYYY-MM-DD")]
        as_of: Option<String>,
    },
    /// Remove an acknowledgement.
    Unack {
        /// Finding id or a unique prefix of an acknowledged id.
        id: String,
        /// The SQLite store.
        #[arg(long)]
        db: PathBuf,
    },
    /// Bookings to or from a counterparty, with count and sum per direction.
    Counterparty {
        /// Text matched against payee name and IBAN.
        text: String,
        /// The SQLite store.
        #[arg(long)]
        db: PathBuf,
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

fn load_profile(spec: &str) -> Result<Profile> {
    if BUILTIN_PROFILES.contains(&spec) {
        return Ok(Profile::builtin(spec)?);
    }
    let path = Path::new(spec);
    if !path.exists() {
        bail!(
            "profile {spec:?} is neither a built-in profile ({}) nor an existing file",
            BUILTIN_PROFILES.join(", ")
        );
    }
    Profile::load(path).with_context(|| format!("loading profile {}", path.display()))
}

/// The data folder's write lock for a store at `<data>/_europenny/`, whose
/// changes go into that folder's run log; `None` for a store elsewhere.
fn journal_lock(db: &Path) -> Result<Option<europenny_intake::JournalLock>> {
    match europenny_intake::data_dir_of_store(db) {
        Some(data) => Ok(Some(europenny_intake::JournalLock::acquire(&data)?)),
        None => Ok(None),
    }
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

/// Open the store for a reading command: read-only, never created,
/// initialised or migrated. A missing or empty store is "no bank data"; a
/// file without the store's schema is not a store; an older schema is named
/// with the command that upgrades it; a newer one is an error.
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
    if version < SCHEMA_VERSION {
        bail!(
            "the bank store {} has the older schema {version} (this build: {SCHEMA_VERSION}); reading leaves it as it is: run `europenny bank import` or `europenny bank ack` to upgrade it",
            db.display()
        );
    }
    Ok(store)
}

/// Open the store for a writing command, which holds the write lock
/// (`journal`) when the store is in a data folder: created when `create`
/// and missing, migrated when older. A migration gets its own run log line;
/// a line not written comes back in `warnings`.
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

fn open_for_writing(
    db: &Path,
    create: bool,
    journal: Option<&europenny_intake::JournalLock>,
    warnings: &mut Vec<String>,
) -> Result<Store> {
    let before =
        match Store::open_read_only(db).with_context(|| format!("opening {}", db.display()))? {
            Some(s) => Some(s.schema_version()?),
            None if create => None,
            None => bail!(
                "no bank data at {} (no store, or an empty one); run `europenny bank import` first",
                db.display()
            ),
        };
    let store = Store::open(db).with_context(|| format!("opening {}", db.display()))?;
    if let Some(from) = before.filter(|v| *v < SCHEMA_VERSION)
        && let Some(j) = journal
    {
        warnings.extend(journal_line(
            j,
            europenny_intake::JournalEntry::new("bank_migrate", "ok")
                .detail(format!("bank store schema {from} to {SCHEMA_VERSION}")),
        ));
    }
    Ok(store)
}

fn money(minor: i64) -> String {
    format_minor(minor, 2)
}

/// All findings as of a date, with acknowledgements applied (an acknowledged
/// `stale_account` closes the account), and where the bank data ends as of
/// that date. Series are detected once for both.
fn all_findings(store: &Store, as_of: Date) -> Result<(Vec<Finding>, DataHorizon)> {
    let txns: Vec<Transaction> = store
        .transactions(None, None)?
        .into_iter()
        .filter(|t| t.booking_date <= as_of)
        .collect();
    let detection = detect_series(&txns);
    let cfg = FindingsConfig::default();
    let acks = store.acknowledgements()?;
    Ok((
        findings_with(&txns, &detection, as_of, &cfg, &acks),
        data_horizon_with(&txns, &detection, as_of, &cfg, &acks),
    ))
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

fn execute(cmd: Command, today: Date, now: &str, out: &mut dyn Write) -> Result<i32> {
    match cmd {
        Command::Import {
            csv,
            profile,
            db,
            json,
        } => {
            let profile = load_profile(&profile)?;
            let bytes =
                std::fs::read(&csv).with_context(|| format!("reading {}", csv.display()))?;
            let rows = parse_csv(&bytes, &profile)
                .with_context(|| format!("parsing {}", csv.display()))?;
            let name = csv.file_name().map_or_else(
                || csv.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            let journal = journal_lock(&db)?;
            let mut warnings = Vec::new();
            let mut store = open_for_writing(&db, true, journal.as_ref(), &mut warnings)?;
            let report = store.import(&rows, &name, now)?;
            let remapped = store.apply_kind_mapping(&profile)?;
            // The export by its file name only: it lies outside the data folder.
            warnings.extend(journal.as_ref().and_then(|j| {
                journal_line(
                    j,
                    europenny_intake::JournalEntry::new("bank_import", "ok")
                        .id(name.clone())
                        .path(name.clone(), europenny_facts::sha256_hex(&bytes))
                        .detail(format!(
                            "{} rows read, {} new, {} already there",
                            report.rows_read, report.imported, report.skipped_duplicates
                        )),
                )
            }));
            print_import(&report, &profile.name, remapped, json, out)?;
            for w in warnings {
                warn_line(Some(w), json, out)?;
            }
            Ok(0)
        }
        Command::Recurring { db, json } => {
            let store = open_existing(&db)?;
            let detection = detect_series(&store.transactions(None, None)?);
            print_recurring(&detection, json, out)?;
            Ok(0)
        }
        Command::Findings {
            db,
            as_of,
            include_history,
            all,
            fail_on,
            json,
        } => {
            let as_of = match as_of {
                Some(s) => parse_date(&s, "--as-of")?,
                None => today,
            };
            let store = open_existing(&db)?;
            let (list, horizon) = all_findings(&store, as_of)?;
            let shown: Vec<&Finding> = list
                .iter()
                .filter(|f| all || ((include_history || !f.historic) && f.acknowledged.is_none()))
                .collect();
            print_findings(&list, &shown, &horizon, json, out)?;
            let fail = fail_on.is_some_and(|min| shown.iter().any(|f| f.severity >= min));
            Ok(i32::from(fail))
        }
        Command::Ack {
            id,
            db,
            note,
            as_of,
        } => {
            let as_of = match as_of {
                Some(s) => parse_date(&s, "--as-of")?,
                None => today,
            };
            // Under the write lock from the start: an older store is migrated
            // only here, with a run log line.
            require_store(&db)?;
            let journal = journal_lock(&db)?;
            let mut warnings = Vec::new();
            let store = open_for_writing(&db, false, journal.as_ref(), &mut warnings)?;
            let (list, _) = all_findings(&store, as_of)?;
            let full = resolve_prefix(&id, list.iter().map(|f| f.id.as_str()))?;
            let Some(f) = list.iter().find(|f| f.id == full) else {
                bail!("no finding {full}");
            };
            // Stored under the ack key: for amount changes it names the
            // latest change, so a further change shows the finding again.
            // An older acknowledgement of the same finding is replaced.
            store.acknowledge_finding(f, note.as_deref(), now)?;
            warnings.extend(journal.as_ref().and_then(|j| {
                journal_line(
                    j,
                    europenny_intake::JournalEntry::new("bank_ack", "ok")
                        .id(full.clone())
                        .detail(f.message.clone()),
                )
            }));
            writeln!(out, "acknowledged {full}: {}", f.message)?;
            for w in warnings {
                warn_line(Some(w), false, out)?;
            }
            Ok(0)
        }
        Command::Unack { id, db } => {
            require_store(&db)?;
            let journal = journal_lock(&db)?;
            let mut warnings = Vec::new();
            let store = open_for_writing(&db, false, journal.as_ref(), &mut warnings)?;
            let acks = store.acknowledgements()?;
            let full = resolve_prefix(&id, acks.iter().map(|a| a.finding_id.as_str()))?;
            store.unacknowledge(&full)?;
            warnings.extend(journal.as_ref().and_then(|j| {
                journal_line(
                    j,
                    europenny_intake::JournalEntry::new("bank_unack", "ok").id(full.clone()),
                )
            }));
            writeln!(out, "removed acknowledgement {full}")?;
            for w in warnings {
                warn_line(Some(w), false, out)?;
            }
            Ok(0)
        }
        Command::Counterparty {
            text,
            db,
            from,
            to,
            in_purpose,
            raw,
            json,
        } => {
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
                        money(t.amount_minor),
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
                        money(t.sum_minor),
                        t.currency
                    )?;
                }
            }
            Ok(0)
        }
    }
}

fn print_import(
    report: &ImportReport,
    profile: &str,
    remapped: usize,
    json: bool,
    out: &mut dyn Write,
) -> Result<()> {
    if json {
        let value = json!({ "profile": profile, "report": report, "remapped_kinds": remapped });
        writeln!(out, "{}", serde_json::to_string_pretty(&value)?)?;
        return Ok(());
    }
    let range = match (report.first_date, report.last_date) {
        (Some(f), Some(l)) => format!("{f} to {l}"),
        _ => "no bookings".to_string(),
    };
    writeln!(out, "{} (profile {profile})", report.source_file)?;
    writeln!(out, "rows read:            {}", report.rows_read)?;
    writeln!(out, "imported:             {}", report.imported)?;
    writeln!(out, "skipped (duplicates): {}", report.skipped_duplicates)?;
    writeln!(out, "date range:           {range}")?;
    if remapped > 0 {
        writeln!(out, "stored rows re-typed by the profile: {remapped}")?;
    }
    if !report.unknown_kinds.is_empty() {
        writeln!(
            out,
            "unknown type labels (stored as \"other\"; add them to the profile's [kinds]):"
        )?;
        for (label, count) in &report.unknown_kinds {
            writeln!(out, "  {label:?}: {count} rows")?;
        }
    }
    Ok(())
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
                money(s.typical_amount_minor),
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
                money(c.amount_minor),
                dates.join(", "),
                c.expected_next,
                c.counterparty
            )?;
        }
    }
    Ok(())
}

fn print_findings(
    all: &[Finding],
    shown: &[&Finding],
    horizon: &DataHorizon,
    json: bool,
    out: &mut dyn Write,
) -> Result<()> {
    let as_of = horizon.as_of;
    let historic = all
        .iter()
        .filter(|f| f.historic && f.acknowledged.is_none())
        .count();
    let acknowledged = all.iter().filter(|f| f.acknowledged.is_some()).count();
    if json {
        let value = json!({
            "as_of": as_of,
            "findings": shown,
            "not_shown": all.len() - shown.len(),
            "historic": historic,
            "acknowledged": acknowledged,
            "horizon": horizon,
        });
        writeln!(out, "{}", serde_json::to_string_pretty(&value)?)?;
        return Ok(());
    }
    let hidden = all.len() - shown.len();
    write!(out, "Findings as of {as_of}: {}", shown.len())?;
    if hidden > 0 {
        write!(
            out,
            " ({hidden} not shown: {historic} in history, {acknowledged} acknowledged; --all shows them)"
        )?;
    }
    writeln!(out)?;
    if let Some(line) = horizon.line() {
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
        if let Some(a) = &f.acknowledged {
            match &a.note {
                Some(n) => line.push_str(&format!(" [acknowledged: {n}]")),
                None => line.push_str(" [acknowledged]"),
            }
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

    fn temp_db(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("europenny-cli-bank-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("bank.db");
        let _ = std::fs::remove_file(&db);
        db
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
        let a = fixtures().join("c24-2025-10-to-2026-08.csv");
        let b = fixtures().join("c24-2026-07-to-2026-11.csv");
        (
            exec(&[
                "import",
                a.to_str().unwrap(),
                "--profile",
                "c24",
                "--db",
                db,
            ]),
            exec(&[
                "import",
                b.to_str().unwrap(),
                "--profile",
                "c24",
                "--db",
                db,
            ]),
        )
    }

    #[test]
    fn a_closed_account_is_acknowledged_and_its_debits_checked() {
        let db = temp_db("stale");
        import_both(&db);
        // A second account without a name, last exported with September: a
        // gym debit on the 5th that was never moved to the main account.
        let csv = db.with_file_name("old-account.csv");
        let mut text = String::from(
            "Transaktionstyp,Buchungsdatum,Karteneinsatz,Betrag,Zahlungsempfänger,IBAN,BIC,Verwendungszweck,Beschreibung,Kontonummer,Kontoname,Kategorie,Unterkategorie,Bargeldabhebung\n",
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
            "c24",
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
                "account ending 2233: no bookings since 2026-09-05; 2 expected payments cannot be checked: Beispiel Turnhalle e.V. It was not booked on any other account since, so it may have stopped. Import a newer export, or acknowledge if the account is closed: they are then checked against the newest data."
            ),
            "{imported}\n{text}"
        );
        assert!(!text.contains("1111222233"), "{text}");
        assert!(
            !text.contains("stopped_series   Beispiel Turnhalle"),
            "{imported}\n{text}"
        );
        // Acknowledged as closed: the debit is checked against the main
        // account's data and reported as stopped.
        let prefix = line.get(..SHORT_ID).unwrap_or_default();
        exec(&[
            "ack",
            prefix,
            "--db",
            db,
            "--as-of",
            "2026-12-04",
            "--note",
            "closed",
        ]);
        let text = exec(&["findings", "--db", db, "--as-of", "2026-12-04"]);
        assert!(!text.contains("stale_account"), "{text}");
        assert!(
            text.contains("WARNING  stopped_series    Beispiel Turnhalle e.V. has not collected"),
            "{text}"
        );
    }

    #[test]
    fn import_lists_unknown_type_labels() {
        let db = temp_db("labels");
        let csv = db.with_file_name("labels.csv");
        let header = "Transaktionstyp,Buchungsdatum,Karteneinsatz,Betrag,Zahlungsempfänger,IBAN,BIC,Verwendungszweck,Beschreibung,Kontonummer,Kontoname,Kategorie,Unterkategorie,Bargeldabhebung";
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
            "c24",
            "--db",
            db.to_str().unwrap(),
        ]);
        assert!(text.contains("unknown type labels"), "{text}");
        assert!(text.contains("  \"Sonderposten\": 2 rows"), "{text}");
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
        let db = temp_db("import");
        let (first, second) = import_both(&db);
        assert!(first.contains("skipped (duplicates): 0"), "{first}");
        assert!(
            first.contains("date range:           2025-10-01 to 2026-08-31"),
            "{first}"
        );
        assert!(!second.contains("skipped (duplicates): 0"), "{second}");
        let json = exec(&["recurring", "--db", db.to_str().unwrap(), "--json"]);
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert!(v["series"].as_array().is_some_and(|s| !s.is_empty()));
        assert!(v["series"][0]["class"].is_string());
        let text = exec(&["recurring", "--db", db.to_str().unwrap()]);
        assert!(text.contains("obligation"), "{text}");
    }

    #[test]
    fn findings_history_and_fail_on() {
        let db = temp_db("findings");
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
                "Findings as of 2026-12-04: 4 (3 not shown: 3 in history, 0 acknowledged; --all shows them)\n  in history: 1 stopped_series\n  in history: 1 amount_change\n  in history: 1 duplicate_payment\n"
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
    #[test]
    fn reading_never_migrates_an_older_store() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("data/_europenny/bank.db");
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        import_both(&db);
        {
            let c = rusqlite::Connection::open(&db).unwrap();
            c.execute_batch(
                "DROP TABLE acknowledgements; DELETE FROM schema_migrations WHERE version = 2;",
            )
            .unwrap();
        }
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
        let e = format!("{:#}", run(&["ack", "ffffffff", "--db", dbs]).unwrap_err());
        assert!(e.contains("no finding id"), "{e}");
        let log =
            std::fs::read_to_string(tmp.path().join("data/_europenny/journal.jsonl")).unwrap();
        assert!(log.contains("bank_migrate"), "{log}");
        assert!(log.contains("schema 1 to 2"), "{log}");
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
        let e = format!("{:#}", run(&["unack", "ffff", "--db", o]).unwrap_err());
        assert!(e.contains("not a europenny bank store"), "{e}");
    }

    #[test]
    fn ack_and_unack_by_prefix() {
        let db = temp_db("ack");
        import_both(&db);
        let db = db.to_str().unwrap();
        let text = exec(&["findings", "--db", db, "--as-of", "2026-12-04"]);
        let line = text
            .lines()
            .find(|l| l.contains("amount_change") && l.contains("Streamflix"))
            .unwrap()
            .to_string();
        let prefix = &line[..SHORT_ID];
        let out = exec(&[
            "ack",
            prefix,
            "--db",
            db,
            "--as-of",
            "2026-12-04",
            "--note",
            "cancelled",
        ]);
        assert!(out.starts_with("acknowledged "), "{out}");
        let after = exec(&["findings", "--db", db, "--as-of", "2026-12-04"]);
        assert!(!after.contains("Streamflix"), "{after}");
        assert!(after.contains("1 acknowledged"), "{after}");
        let all = exec(&["findings", "--db", db, "--as-of", "2026-12-04", "--all"]);
        assert!(all.contains("[acknowledged: cancelled]"), "{all}");
        let out = exec(&["unack", prefix, "--db", db]);
        assert!(out.starts_with("removed acknowledgement "), "{out}");
        let again = exec(&["findings", "--db", db, "--as-of", "2026-12-04"]);
        assert!(again.contains("Streamflix"), "{again}");
    }

    #[test]
    fn counterparty_json_hides_raw_fields_unless_asked() {
        let db = temp_db("counterparty");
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
        let missing = temp_db("missing");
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

    #[test]
    fn helpers() {
        assert_eq!(load_profile("c24").unwrap().name, "c24");
        assert!(load_profile("no-such-profile.toml").is_err());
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
            "ack",
            &id,
            "--db",
            db.to_str().unwrap(),
            "--as-of",
            "2026-12-04",
        ]);
        let j = europenny_intake::read_journal(data.path()).unwrap();
        let ops: Vec<&str> = j.entries.iter().map(|e| e.op.as_str()).collect();
        assert_eq!(ops, ["bank_import", "bank_import", "bank_ack"]);
        assert_eq!(j.entries[0].ids, ["c24-2025-10-to-2026-08.csv"]);
        assert_eq!(j.entries[0].hashes[0].len(), 64);
        assert_eq!(j.entries[2].ids, [id]);
        let elsewhere = temp_db("nolog");
        import_both(&elsewhere);
        assert!(europenny_intake::data_dir_of_store(&elsewhere).is_none());
    }
}
