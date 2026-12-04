//! `kontor bank ...`: import bank exports, list recurring series, report
//! findings and answer counterparty questions.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use kontor_bank::{
    BUILTIN_PROFILES, CounterpartyQuery, Date, Detection, Direction, Finding, FindingsConfig,
    ImportReport, Profile, Store, counterparty_report, detect_series, findings, format_minor,
    parse_csv,
};
use serde_json::json;

#[derive(Parser, Debug)]
#[command(
    name = "kontor bank",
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
    /// List recurring series and two-booking candidates.
    Recurring {
        /// The SQLite store.
        #[arg(long)]
        db: PathBuf,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Report missing payments, stopped series, amount changes, new series and duplicates.
    Findings {
        /// The SQLite store.
        #[arg(long)]
        db: PathBuf,
        /// Evaluate as of this date (YYYY-MM-DD); defaults to today (UTC).
        #[arg(long, value_name = "YYYY-MM-DD")]
        as_of: Option<String>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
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
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
}

/// Entry point for `kontor bank`; `args` are the arguments after `bank`.
pub fn run(args: &[String]) -> i32 {
    let argv = std::iter::once("kontor bank".to_string()).chain(args.iter().cloned());
    let parsed = match BankArgs::try_parse_from(argv) {
        Ok(p) => p,
        Err(e) => {
            let code = if e.use_stderr() { 2 } else { 0 };
            let _ = e.print();
            return code;
        }
    };
    let today = today_utc();
    let mut out = std::io::stdout().lock();
    match execute(parsed.command, today, &now_utc_timestamp(), &mut out) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("kontor bank: {e:#}");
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

fn open_existing(db: &Path) -> Result<Store> {
    if !db.exists() {
        bail!(
            "no store at {}; run `kontor bank import` first",
            db.display()
        );
    }
    Store::open(db).with_context(|| format!("opening {}", db.display()))
}

fn money(minor: i64) -> String {
    format_minor(minor, 2)
}

fn execute(cmd: Command, today: Date, now: &str, out: &mut dyn Write) -> Result<()> {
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
            let mut store =
                Store::open(&db).with_context(|| format!("opening {}", db.display()))?;
            let report = store.import(&rows, &name, now)?;
            print_import(&report, &profile.name, json, out)
        }
        Command::Recurring { db, json } => {
            let store = open_existing(&db)?;
            let detection = detect_series(&store.transactions(None, None)?);
            print_recurring(&detection, json, out)
        }
        Command::Findings { db, as_of, json } => {
            let as_of = match as_of {
                Some(s) => parse_date(&s, "--as-of")?,
                None => today,
            };
            let store = open_existing(&db)?;
            let list = findings(
                &store.transactions(None, None)?,
                as_of,
                &FindingsConfig::default(),
            );
            print_findings(&list, as_of, json, out)
        }
        Command::Counterparty {
            text,
            db,
            from,
            to,
            in_purpose,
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
                writeln!(out, "{}", serde_json::to_string_pretty(&report)?)?;
                return Ok(());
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
            Ok(())
        }
    }
}

fn print_import(
    report: &ImportReport,
    profile: &str,
    json: bool,
    out: &mut dyn Write,
) -> Result<()> {
    if json {
        let value = json!({ "profile": profile, "report": report });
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
            "{:<6}  {:<11}  {:>10}  {:<8}  {:<10}  {:<10}  {:>3}  {:<10}  COUNTERPARTY",
            "DIR", "CADENCE", "AMOUNT", "KIND", "FIRST", "LAST", "N", "NEXT"
        )?;
        for s in &d.series {
            writeln!(
                out,
                "{:<6}  {:<11}  {:>10}  {:<8}  {}  {}  {:>3}  {}  {}",
                s.direction.as_str(),
                s.cadence.as_str(),
                money(s.typical_amount_minor),
                s.amount_kind.as_str(),
                s.first_date,
                s.last_date,
                s.count,
                s.expected_next,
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

fn print_findings(list: &[Finding], as_of: Date, json: bool, out: &mut dyn Write) -> Result<()> {
    if json {
        let value = json!({ "as_of": as_of, "findings": list });
        writeln!(out, "{}", serde_json::to_string_pretty(&value)?)?;
        return Ok(());
    }
    writeln!(out, "Findings as of {as_of}: {}", list.len())?;
    if !list.is_empty() {
        writeln!(out)?;
    }
    for f in list {
        writeln!(
            out,
            "{:<8} {:<17} {}",
            f.severity.as_str().to_uppercase(),
            f.kind.as_str(),
            f.message
        )?;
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
            std::env::temp_dir().join(format!("kontor-cli-bank-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("bank.db");
        let _ = std::fs::remove_file(&db);
        db
    }

    fn exec(args: &[&str]) -> String {
        let argv = std::iter::once("kontor bank").chain(args.iter().copied());
        let parsed = BankArgs::try_parse_from(argv).unwrap();
        let mut buf = Vec::new();
        execute(
            parsed.command,
            Date::parse_iso("2026-12-04").unwrap(),
            "2026-12-04T08:00:00Z",
            &mut buf,
        )
        .unwrap();
        String::from_utf8(buf).unwrap()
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
    }

    #[test]
    fn findings_and_counterparty_commands() {
        let db = temp_db("findings");
        import_both(&db);
        let db = db.to_str().unwrap();
        let text = exec(&["findings", "--db", db, "--as-of", "2026-09-29"]);
        assert!(text.contains("ALERT    missing_payment"), "{text}");
        assert!(text.contains("Vermietung Lindenhof GbR"), "{text}");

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
    }

    #[test]
    fn profile_and_date_helpers() {
        assert_eq!(load_profile("c24").unwrap().name, "c24");
        assert!(load_profile("no-such-profile.toml").is_err());
        assert!(parse_date("04.12.2026", "--as-of").is_err());
        assert_eq!(timestamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(timestamp(1_796_382_245), "2026-12-04T11:04:05Z");
        assert!(today_utc() > Date::parse_iso("2026-01-01").unwrap());
        assert!(now_utc_timestamp().ends_with('Z'));
    }
}
