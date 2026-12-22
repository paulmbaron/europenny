//! `europenny intake ...`: list the inbox, suggest a subject, check a draft,
//! file it, recover an interrupted write, mark it reviewed, mark a deadline
//! done.
//!
//! `suggest` and `check` run the MCP tools' handlers, so the CLI and the MCP
//! server give the same text and JSON (including the bank cross-check).
//! The others call `europenny_intake` directly and render with the same
//! functions the tools use.

use std::io::Read as _;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use chrono::NaiveDate;
use clap::{Args, Parser, Subcommand};
use europenny_intake::{
    DropInitOptions, PullReport, PullRun, WriteRequest, drop_init, list_inbox, mark_deadline_done,
    note_inbox_file, pull_configured, recover, review_all_clean, review_sheet,
};
use europenny_mcp::{BankCache, Ctx, ServerRun, Settings, ToolOutput, call_sheet_check, call_tool};
use serde_json::{Map, Value, json};

#[derive(Parser)]
#[command(
    name = "europenny intake",
    about = "Document intake: inbox, subject suggestion, draft check, filing, review"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Args, Clone)]
struct Common {
    /// The data folder
    #[arg(long)]
    data: PathBuf,
    /// Another bank store instead of <data>/_europenny/europenny.db (a
    /// missing store is fine); left out of the help.
    #[arg(long, value_name = "STORE", hide = true)]
    db: Option<PathBuf>,
    /// Name of the inbox folder inside the data folder
    /// (default: [folders] of the data folder's europenny.toml)
    #[arg(long)]
    inbox: Option<String>,
    /// Name of the folder inside each vault that holds the sheets
    /// (default: [folders] of the data folder's europenny.toml)
    #[arg(long)]
    sheets_dir: Option<String>,
    /// Name accepted as the `user` level (repeatable)
    #[arg(long = "user-alias", value_name = "NAME")]
    user_alias: Vec<String>,
    /// Largest original `write` files, in MB
    #[arg(long, value_name = "MB", default_value_t = europenny_intake::DEFAULT_MAX_ORIGINAL_MB)]
    max_original_mb: u64,
    /// Machine-readable output
    #[arg(long)]
    json: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// List the inbox: files with kind, size, date, SHA-256 and state.
    List(#[command(flatten)] Common),
    /// Existing subjects a document probably belongs to, and bank series at the sender.
    Suggest {
        #[command(flatten)]
        common: Common,
        /// The sender as printed
        #[arg(long, default_value = "")]
        counterparty: String,
        /// A reference number on the document (repeatable)
        #[arg(long = "ref", value_name = "REF")]
        refs: Vec<String>,
        /// A subject key you have in mind
        #[arg(long)]
        subject: Option<String>,
    },
    /// Check a drafted sheet with the arguments `write` will get; writes nothing
    /// (exit 0 clean, 1 warnings or conflicts, 2 not writable).
    Check {
        #[command(flatten)]
        common: Common,
        /// The draft file, or - for stdin
        draft: String,
        /// A file of this document, in page order (repeatable): an inbox file, or the full
        /// path of a file elsewhere, which is copied and stays where it is
        #[arg(long = "original", value_name = "FILE")]
        originals: Vec<String>,
        /// Vault; default the draft's `vault`
        #[arg(long)]
        vault: Option<String>,
        /// Allow a vault folder that does not exist yet
        #[arg(long)]
        new_vault: bool,
        /// Date for past deadlines, YYYY-MM-DD (default: today)
        #[arg(long)]
        as_of: Option<NaiveDate>,
    },
    /// File a draft with its originals, all or nothing (exit 0 written, 1 written with
    /// conflicts or warnings to put to the person, 2 refused or failed).
    Write {
        #[command(flatten)]
        common: Common,
        /// The draft file, or - for stdin
        draft: String,
        /// A file of this document, in page order (repeatable): an inbox file, or the full
        /// path of a file elsewhere, which is copied and stays where it is
        #[arg(long = "original", value_name = "FILE")]
        originals: Vec<String>,
        /// Vault; default the draft's `vault`
        #[arg(long)]
        vault: Option<String>,
        /// Create the vault folder if it does not exist
        #[arg(long)]
        new_vault: bool,
        /// The receipt `intake check` gave for this draft and these originals: the write is
        /// refused when one of them changed since
        #[arg(long, conflicts_with = "unchecked")]
        receipt: Option<String>,
        /// Write without a receipt, knowingly unchecked against what was read
        #[arg(long)]
        unchecked: bool,
    },
    /// Repair what an interrupted write left behind (every write runs this first);
    /// exit 0 repaired or nothing there, 1 something left that needs a look.
    Recover(#[command(flatten)] Common),
    /// Mark a sheet reviewed (after the person confirmed its facts), or back with --undo;
    /// --all-clean reviews the clean sheets of the last digest (after the person approved it).
    Review {
        #[command(flatten)]
        common: Common,
        /// Sheet id
        #[arg(required_unless_present = "all_clean")]
        id: Option<String>,
        /// Review date, YYYY-MM-DD (default: today)
        #[arg(long, conflicts_with = "undo")]
        date: Option<NaiveDate>,
        /// Set reviewed: false instead
        #[arg(long)]
        undo: bool,
        /// Review, today, the unreviewed sheets of the digest you approved
        /// (filed since the digest was last read, up to its cut-off, see
        /// --until) that have no error, conflict, warning or unknown value
        /// and whose originals are unchanged; list the others with the reason
        #[arg(long, conflicts_with_all = ["id", "date", "undo"])]
        all_clean: bool,
        /// With --all-clean: the read_until cut-off the digest printed;
        /// nothing filed after it is touched
        #[arg(long, value_name = "READ_UNTIL", requires = "all_clean")]
        until: Option<String>,
    },
    /// Set a folder up as a drop folder: check it, list what a pull would take
    /// from it now, write the marker .europenny-drop into it and add it to
    /// <data>/_europenny/europenny.toml. Only here, never over MCP.
    DropInit {
        #[command(flatten)]
        common: Common,
        /// The folder (absolute)
        folder: PathBuf,
        /// A short name for output and the run log (default: from the folder name)
        #[arg(long)]
        label: Option<String>,
        /// Create the folder when it is missing (its parent must exist);
        /// a new, empty folder is the intended drop folder
        #[arg(long)]
        create: bool,
        /// Set the folder up although it holds files or folders a pull
        /// would not take (they stay where they are)
        #[arg(long)]
        adopt_existing: bool,
    },
    /// Move new files from the drop folders set up with drop-init into the inbox;
    /// exit 1 when something failed or more files would move than the limit.
    Pull {
        #[command(flatten)]
        common: Common,
        /// One of the drop folders set up with drop-init (default: all)
        #[arg(long)]
        from: Option<PathBuf>,
        /// Leave duplicates in place instead of moving them to _europenny-duplicates
        #[arg(long)]
        keep_duplicates: bool,
        /// List what would be moved, set aside and skipped; change nothing
        #[arg(long)]
        dry_run: bool,
        /// Move at most N files in this run (default: [intake] max_files, 50);
        /// more than that, and nothing moves
        #[arg(long, value_name = "N")]
        max_files: Option<usize>,
    },
    /// Record why an inbox file could not be read or filed; the digest shows it.
    Note {
        #[command(flatten)]
        common: Common,
        /// The inbox file, as `list` shows it
        file: String,
        /// The note, one line
        text: String,
    },
    /// Mark one deadline of a sheet done, addressed by its date and a unique part of its text.
    Done {
        #[command(flatten)]
        common: Common,
        /// Sheet id
        id: String,
        /// The deadline's date, YYYY-MM-DD
        #[arg(long)]
        date: NaiveDate,
        /// A part of the deadline's `what` that only it has
        #[arg(long)]
        what: String,
        /// Set done: false instead
        #[arg(long)]
        undo: bool,
    },
}

fn settings(c: &Common) -> Result<Settings> {
    let mut s = Settings::new(&c.data).with_folders(c.inbox.as_deref(), c.sheets_dir.as_deref());
    if let Some(db) = &c.db {
        s.db_path = db.clone();
    }
    s.user_aliases = c.user_alias.clone();
    s.max_original_mb = c.max_original_mb;
    match &s.folders_problem {
        Some(why) => bail!("{why}"),
        None => Ok(s),
    }
}

fn read_draft(arg: &str) -> Result<String> {
    if arg == "-" {
        let mut s = String::new();
        std::io::stdin()
            .read_to_string(&mut s)
            .context("reading the draft from stdin")?;
        Ok(s)
    } else {
        std::fs::read_to_string(arg).with_context(|| format!("reading the draft {arg}"))
    }
}

fn today() -> NaiveDate {
    chrono::Local::now().date_naive()
}

/// The intake settings for drop folders. Tests put their drop folders in
/// temporary folders, which lie in AppData; a build for use always applies
/// every system folder.
fn intake_cfg(c: &Common) -> Result<europenny_intake::IntakeConfig> {
    let cfg = settings(c)?.intake();
    #[cfg(test)]
    let cfg = cfg.with_system_dirs(europenny_intake::SystemDirs::none());
    Ok(cfg)
}

fn print_json<T: serde::Serialize>(v: &T) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(v)?);
    Ok(())
}

/// Run an MCP tool handler and print its result: text as is, JSON pretty.
fn via_tool(c: &Common, today: NaiveDate, name: &str, args: Map<String, Value>) -> Result<()> {
    run_tool(c, today, args, |ctx, a| (call_tool(ctx, name, Some(a)), 0)).map(|_| ())
}

/// Run `call` (a tool handler that also gives an exit code) with the format
/// argument set from `--json`, print its result and return the code.
fn run_tool<F>(c: &Common, today: NaiveDate, mut args: Map<String, Value>, call: F) -> Result<i32>
where
    F: FnOnce(&Ctx<'_>, &Map<String, Value>) -> (ToolOutput, i32),
{
    let settings = settings(c)?;
    let cache = BankCache::new();
    let run = ServerRun::new();
    let ctx = Ctx {
        settings: &settings,
        today,
        now: chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        cache: &cache,
        run: &run,
    };
    if c.json {
        args.insert("format".into(), json!("json"));
    }
    let (out, code) = call(&ctx, &args);
    if out.is_error {
        bail!("{}", out.text.trim_end());
    }
    if c.json {
        let v: Value = serde_json::from_str(&out.text)?;
        print_json(&v)?;
    } else {
        print!("{}", out.text);
    }
    Ok(code)
}

fn exec(cli: Cli) -> Result<i32> {
    match cli.cmd {
        Cmd::List(c) => {
            let cfg = settings(&c)?.intake();
            let base = cfg.load_base()?;
            let listing = list_inbox(&cfg, &base)?;
            if c.json {
                print_json(&listing)?;
            } else {
                print!("{}", listing.render_text());
            }
            Ok(0)
        }
        Cmd::Suggest {
            common,
            counterparty,
            refs,
            subject,
        } => {
            let mut args = Map::new();
            args.insert("counterparty".into(), json!(counterparty));
            if !refs.is_empty() {
                args.insert("refs".into(), json!(refs));
            }
            if let Some(s) = subject {
                args.insert("subject".into(), json!(s));
            }
            via_tool(&common, today(), "subject_suggest", args)?;
            Ok(0)
        }
        Cmd::Check {
            common,
            draft,
            originals,
            vault,
            new_vault,
            as_of,
        } => {
            let text = read_draft(&draft)?;
            let as_of = as_of.unwrap_or_else(today);
            let mut args = Map::new();
            args.insert("draft".into(), json!(text));
            args.insert("originals".into(), json!(originals));
            args.insert("as_of".into(), json!(as_of.to_string()));
            args.insert("new_vault".into(), json!(new_vault));
            if let Some(v) = &vault {
                args.insert("vault".into(), json!(v));
            }
            // The exit code comes from the same plan the tool rendered: one read of the base.
            run_tool(&common, as_of, args, |ctx, a| {
                call_sheet_check(ctx, Some(a))
            })
        }
        Cmd::Write {
            common,
            draft,
            originals,
            vault,
            new_vault,
            receipt,
            unchecked,
        } => {
            if receipt.is_none() && !unchecked {
                eprintln!(
                    "europenny intake: refused, nothing was changed: give --receipt with the receipt europenny intake check gave for this draft and these originals, or --unchecked to write knowingly without one"
                );
                return Ok(2);
            }
            let text = read_draft(&draft)?;
            crate::set_up(&common.data)?;
            let cfg = settings(&common)?.intake();
            let req = WriteRequest {
                draft: &text,
                vault: vault.as_deref(),
                originals: &originals,
                create_vault: new_vault,
            };
            match europenny_intake::write_sheet_checked(&cfg, &req, today(), receipt.as_deref()) {
                Ok(out) => {
                    if common.json {
                        print_json(&out)?;
                    } else {
                        print!("{}", out.render_text());
                    }
                    Ok(out.exit_code())
                }
                Err(e) => {
                    eprint!("europenny intake: {}", e.render_text());
                    Ok(2)
                }
            }
        }
        Cmd::Recover(c) => {
            crate::set_up(&c.data)?;
            let report = recover(&settings(&c)?.intake())?;
            if c.json {
                print_json(&report)?;
            } else {
                print!("{}", report.render_text());
            }
            Ok(report.exit_code())
        }
        Cmd::Review {
            common,
            id,
            date,
            undo,
            all_clean,
            until,
        } => {
            crate::set_up(&common.data)?;
            let cfg = settings(&common)?.intake();
            if all_clean {
                let Some(until) = until.filter(|u| !u.trim().is_empty()) else {
                    bail!(
                        "--until is missing: run `europenny digest`, check what it lists, and give the cut-off from its read_until line; nothing was changed"
                    );
                };
                let out = review_all_clean(&cfg, today(), &until)?;
                if common.json {
                    print_json(&out)?;
                } else {
                    print!("{}", out.render_text());
                }
                return Ok(0);
            }
            let Some(id) = id else {
                bail!("give the sheet id, or --all-clean");
            };
            let on = if undo {
                None
            } else {
                Some(date.unwrap_or_else(today))
            };
            let out = review_sheet(&cfg, &id, on, today())?;
            if common.json {
                print_json(&out)?;
            } else {
                print!("{}", out.render_text());
            }
            Ok(out.exit_code())
        }
        Cmd::Done {
            common,
            id,
            date,
            what,
            undo,
        } => {
            crate::set_up(&common.data)?;
            let cfg = settings(&common)?.intake();
            let out = mark_deadline_done(&cfg, &id, date, &what, !undo)?;
            if common.json {
                print_json(&out)?;
            } else {
                print!("{}", out.render_text());
            }
            Ok(0)
        }
        Cmd::DropInit {
            common,
            folder,
            label,
            create,
            adopt_existing,
        } => {
            crate::set_up(&common.data)?;
            let out = drop_init(
                &intake_cfg(&common)?,
                &folder,
                &DropInitOptions {
                    label: label.as_deref(),
                    adopt_existing,
                    create,
                },
            )?;
            if common.json {
                print_json(&out)?;
            } else {
                print!("{}", out.render_text());
            }
            Ok(i32::from(!out.warnings.is_empty()))
        }
        Cmd::Pull {
            common,
            from,
            keep_duplicates,
            dry_run,
            max_files,
        } => {
            if !dry_run {
                crate::set_up(&common.data)?;
            }
            // `--from` obeys the same rule as the configuration: the folder
            // must have been set up with drop-init.
            let reports = pull_configured(
                &intake_cfg(&common)?,
                &PullRun {
                    from: from.as_deref(),
                    move_duplicates: !keep_duplicates,
                    dry_run,
                    max_files,
                },
            )?;
            if common.json {
                print_json(&reports)?;
            } else {
                for r in &reports {
                    print!("{}", r.render_text());
                }
            }
            Ok(reports.iter().map(PullReport::exit_code).max().unwrap_or(0))
        }
        Cmd::Note { common, file, text } => {
            crate::set_up(&common.data)?;
            let cfg = settings(&common)?.intake();
            let rel = note_inbox_file(&cfg, &file, &text)?;
            if common.json {
                print_json(&json!({"noted": rel}))?;
            } else {
                println!("noted for {rel}; it stays in the inbox and the digest shows the note");
            }
            Ok(0)
        }
    }
}

#[derive(Parser)]
#[command(
    name = "europenny digest",
    about = "What needs you, what was filed since you last read it, what waits"
)]
struct DigestCli {
    #[command(flatten)]
    common: Common,
    /// `last` (since the last digest marked read) or a date YYYY-MM-DD
    #[arg(long, default_value = "last")]
    since: String,
    /// Date for deadlines, YYYY-MM-DD (default: today)
    #[arg(long)]
    as_of: Option<NaiveDate>,
    /// Record that you have read the digest whose cut-off --until gives
    /// (its read_until line); prints a confirmation instead of a digest
    #[arg(long)]
    mark_read: bool,
    /// With --mark-read: the read_until cut-off of the digest you read
    #[arg(long, value_name = "READ_UNTIL", requires = "mark_read")]
    until: Option<String>,
}

/// Entry point for `europenny digest`; the MCP tool `digest` renders it.
pub fn run_digest(args: &[String]) -> i32 {
    let argv = std::iter::once("europenny digest".to_string()).chain(args.iter().cloned());
    let cli = match DigestCli::try_parse_from(argv) {
        Ok(c) => c,
        Err(e) => {
            let code = if e.use_stderr() { 2 } else { 0 };
            let _ = e.print();
            return code;
        }
    };
    let as_of = cli.as_of.unwrap_or_else(today);
    let mut args = Map::new();
    args.insert("since".into(), json!(cli.since));
    args.insert("as_of".into(), json!(as_of.to_string()));
    if cli.mark_read {
        args.insert("mark_read".into(), json!(true));
        let Some(until) = cli.until.filter(|u| !u.trim().is_empty()) else {
            eprintln!(
                "europenny digest: --until is missing: run `europenny digest`, read it, and give the cut-off from its read_until line with --mark-read --until; nothing was changed"
            );
            return 2;
        };
        args.insert("until".into(), json!(until));
        if let Err(e) = crate::set_up(&cli.common.data) {
            eprintln!("europenny digest: {e:#}");
            return 2;
        }
    }
    match via_tool(&cli.common, as_of, "digest", args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("europenny digest: {e:#}");
            2
        }
    }
}

/// Entry point for `europenny intake`; `args` are the arguments after `intake`.
pub fn run(args: &[String]) -> i32 {
    let argv = std::iter::once("europenny intake".to_string()).chain(args.iter().cloned());
    let cli = match Cli::try_parse_from(argv) {
        Ok(c) => c,
        Err(e) => {
            let code = if e.use_stderr() { 2 } else { 0 };
            let _ = e.print();
            return code;
        }
    };
    match exec(cli) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("europenny intake: {e:#}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn fixtures() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
    }

    fn copy_tree(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap() {
            let e = e.unwrap();
            let target = to.join(e.file_name());
            if e.file_type().unwrap().is_dir() {
                copy_tree(&e.path(), &target);
            } else {
                std::fs::copy(e.path(), &target).unwrap();
            }
        }
    }

    /// A temporary folder with no link on its path (the macOS temp folder
    /// lies under `/var`, a link, and a drop folder under a link is refused).
    fn link_free_tempdir() -> tempfile::TempDir {
        if cfg!(windows) {
            return tempfile::tempdir().unwrap();
        }
        let base = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        tempfile::tempdir_in(base).unwrap()
    }

    fn data() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        copy_tree(&fixtures().join("data"), tmp.path());
        copy_tree(
            &fixtures().join("intake/eingang"),
            &tmp.path().join("eingang"),
        );
        tmp
    }

    fn run_args(v: &[&str]) -> i32 {
        let a: Vec<String> = v.iter().map(|s| s.to_string()).collect();
        run(&a)
    }

    #[test]
    fn commands_and_exit_codes() {
        let tmp = data();
        let d = tmp.path().to_string_lossy().into_owned();
        let db = tmp.path().join("none.db").to_string_lossy().into_owned();
        let drafts = fixtures().join("intake/drafts");
        let good = drafts
            .join("gym-price-letter.md")
            .to_string_lossy()
            .into_owned();
        let broken = drafts.join("broken.md").to_string_lossy().into_owned();
        assert_eq!(run_args(&["list", "--data", &d]), 0);
        assert_eq!(run_args(&["list", "--data", &d, "--json"]), 0);
        assert_eq!(
            run_args(&[
                "suggest",
                "--data",
                &d,
                "--db",
                &db,
                "--counterparty",
                "Beispiel Fitness"
            ]),
            0
        );
        assert_eq!(run_args(&["suggest", "--data", &d, "--db", &db]), 2);
        assert_eq!(run_args(&["check", &broken, "--data", &d, "--db", &db]), 2);
        // Without originals the missing source blocks; with them the conflict remains.
        assert_eq!(run_args(&["check", &good, "--data", &d, "--db", &db]), 2);
        assert_eq!(
            run_args(&[
                "check",
                &good,
                "--data",
                &d,
                "--db",
                &db,
                "--json",
                "--original",
                "eingang/2026-11-28-fitness-brief.jpg"
            ]),
            1
        );
        assert_eq!(run_args(&["check", "missing.md", "--data", &d]), 2);
        // Refused: an original outside the inbox.
        assert_eq!(
            run_args(&[
                "write",
                &good,
                "--data",
                &d,
                "--unchecked",
                "--original",
                "../x.jpg"
            ]),
            2
        );
        // Refused: neither a receipt nor --unchecked, or a receipt that is none.
        let both = [
            "--original",
            "eingang/2026-11-28-fitness-brief.jpg",
            "--original",
            "eingang/2026-11-28-fitness-brief-2.jpg",
        ];
        let args = |extra: &[&str]| {
            let mut a = vec!["write", good.as_str(), "--data", d.as_str()];
            a.extend_from_slice(extra);
            a.extend_from_slice(&both);
            a.into_iter().map(String::from).collect::<Vec<_>>()
        };
        let run_vec = |v: Vec<String>| run_args(&v.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(run_vec(args(&[])), 2);
        assert_eq!(run_vec(args(&["--receipt", "r2-bogus"])), 2);
        assert!(
            tmp.path()
                .join("eingang/2026-11-28-fitness-brief.jpg")
                .exists()
        );
        assert_eq!(
            run_args(&[
                "write",
                &good,
                "--data",
                &d,
                "--unchecked",
                "--original",
                "eingang/2026-11-28-fitness-brief.jpg",
                "--original",
                "eingang/2026-11-28-fitness-brief-2.jpg"
            ]),
            1
        );
        assert!(
            tmp.path()
                .join("vertraege/akten/2026-11-28-beispiel-fitness-beitrag-2.jpg")
                .exists()
        );
        let id = "2026-11-28-beispiel-fitness-beitrag";
        // Open conflict: 1.
        assert_eq!(
            run_args(&["review", id, "--data", &d, "--date", "2026-12-04"]),
            1
        );
        assert_eq!(
            run_args(&["review", id, "--data", &d, "--undo", "--json"]),
            1
        );
        assert_eq!(
            run_args(&["review", id, "--data", &d, "--undo", "--date", "2026-12-04"]),
            2
        );
        assert_eq!(run_args(&["review", "nope", "--data", &d]), 2);
        assert_eq!(
            run_args(&[
                "done",
                id,
                "--data",
                &d,
                "--date",
                "2026-12-31",
                "--what",
                "termination"
            ]),
            0
        );
        let sheet =
            std::fs::read_to_string(tmp.path().join(format!("vertraege/akten/{id}.md"))).unwrap();
        assert!(
            sheet.contains("action: \"Decide whether to cancel\", done: true}"),
            "{sheet}"
        );
        assert_eq!(
            run_args(&[
                "done",
                id,
                "--data",
                &d,
                "--date",
                "2026-12-30",
                "--what",
                "termination"
            ]),
            2
        );
        assert_eq!(run_args(&["nonsense"]), 2);
        assert_eq!(run_args(&["--help"]), 0);
    }

    #[test]
    fn recover_and_the_size_limit() {
        let tmp = data();
        let d = tmp.path().to_string_lossy().into_owned();
        let good = fixtures()
            .join("intake/drafts/gym-price-letter.md")
            .to_string_lossy()
            .into_owned();
        assert_eq!(run_args(&["recover", "--data", &d]), 0);
        assert_eq!(run_args(&["recover", "--data", &d, "--json"]), 0);
        // A staging folder whose file's name is taken again: needs a look, 1.
        let st = tmp
            .path()
            .join("eingang/.europenny-staging-2026-11-28-beispiel-fitness-beitrag");
        std::fs::create_dir(&st).unwrap();
        std::fs::write(st.join("1-2026-11-28-fitness-brief.jpg"), "other bytes").unwrap();
        assert_eq!(run_args(&["recover", "--data", &d]), 1);
        assert!(st.join("1-2026-11-28-fitness-brief.jpg").exists());
        std::fs::remove_dir_all(&st).unwrap();
        // The size limit: 0 MB refuses every original, the default files it.
        let page = "eingang/2026-11-28-fitness-brief.jpg";
        assert_eq!(
            run_args(&[
                "write",
                &good,
                "--data",
                &d,
                "--max-original-mb",
                "0",
                "--unchecked",
                "--original",
                page
            ]),
            2
        );
        assert!(tmp.path().join(page).exists());
        // A future review date is refused.
        assert_eq!(
            run_args(&[
                "review",
                "2025-09-20-beispiel-fitness-mitgliedschaft",
                "--data",
                &d,
                "--date",
                "2999-01-01"
            ]),
            2
        );
    }

    #[test]
    fn pull_note_review_all_clean_and_digest() {
        let tmp = data();
        let d = tmp.path().to_string_lossy().into_owned();
        let db = tmp.path().join("none.db").to_string_lossy().into_owned();
        let drop = link_free_tempdir();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        let p = drop.path().join("scan.pdf");
        std::fs::write(&p, "%PDF synthetic").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&p)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let from = drop.path().to_string_lossy().into_owned();
        // Not set up: no pull, --from included; nothing moves.
        assert_eq!(run_args(&["pull", "--data", &d]), 2);
        assert_eq!(run_args(&["pull", "--data", &d, "--from", &from]), 2);
        assert!(p.exists());
        // drop-init sets it up; a dry run changes nothing.
        assert_eq!(
            run_args(&["drop-init", &from, "--data", &d, "--label", "scanner"]),
            0
        );
        assert!(drop.path().join(europenny_intake::DROP_MARKER).exists());
        assert_eq!(run_args(&["drop-init", &from, "--data", &d]), 2);
        assert_eq!(run_args(&["pull", "--data", &d, "--dry-run", "--json"]), 0);
        assert!(p.exists());
        // More files than --max-files: nothing moves, exit 1.
        assert_eq!(run_args(&["pull", "--data", &d, "--max-files", "0"]), 1);
        assert!(p.exists());
        assert_eq!(run_args(&["pull", "--data", &d, "--from", &from]), 0);
        assert!(!p.exists());
        let date = chrono::DateTime::<chrono::Local>::from(old).date_naive();
        let moved = format!("eingang/{date}-scan.pdf");
        assert!(tmp.path().join(&moved).exists());
        assert_eq!(
            run_args(&["note", "--data", &d, &moved, "page 2 smudged"]),
            0
        );
        assert_eq!(run_args(&["note", "--data", &d, "../x", "x"]), 2);
        // The cut-off the digest prints (here taken from the library).
        let seen = europenny_intake::digest(
            &europenny_intake::IntakeConfig::new(tmp.path()),
            &europenny_intake::DigestOptions {
                since: europenny_intake::Since::Last,
                as_of: today(),
            },
            None,
        )
        .unwrap();
        let until = seen.read_until.as_str();
        // Without --until a bulk review refuses and says where to get it.
        assert_eq!(run_args(&["review", "--data", &d, "--all-clean"]), 2);
        assert_eq!(
            run_args(&[
                "review",
                "--data",
                &d,
                "--all-clean",
                "--until",
                "1-00000000"
            ]),
            2
        );
        assert_eq!(
            run_args(&["review", "--data", &d, "--all-clean", "--until", until]),
            0
        );
        assert_eq!(run_args(&["review", "--data", &d, "x", "--all-clean"]), 2);
        assert_eq!(
            run_args(&["review", "--data", &d, "x", "--until", until]),
            2
        );
        assert_eq!(
            run_args(&[
                "review",
                "--data",
                &d,
                "--all-clean",
                "--until",
                until,
                "--json"
            ]),
            0
        );
        let digest = |extra: &[&str]| {
            let mut a: Vec<String> = ["--data", &d, "--db", &db, "--as-of", "2026-12-04"]
                .iter()
                .map(|s| s.to_string())
                .collect();
            a.extend(extra.iter().map(|s| s.to_string()));
            run_digest(&a)
        };
        assert_eq!(digest(&[]), 0);
        assert_eq!(digest(&["--json"]), 0);
        assert_eq!(digest(&["--since", "2026-11-01"]), 0);
        assert_eq!(digest(&["--since", "soon"]), 2);
        assert_eq!(digest(&["--mark-read"]), 2);
        assert_eq!(digest(&["--until", until]), 2);
        assert!(!tmp.path().join(europenny_intake::MARKER_FILE).exists());
        assert_eq!(digest(&["--mark-read", "--until", until]), 0);
        assert!(tmp.path().join(europenny_intake::MARKER_FILE).exists());
        let j = europenny_intake::read_journal(tmp.path()).unwrap();
        let ops: Vec<&str> = j.entries.iter().map(|e| e.op.as_str()).collect();
        assert!(
            ops.starts_with(&["drop_init", "pull", "inbox_note"]),
            "{ops:?}"
        );
        assert_eq!(ops.last(), Some(&"digest_mark_read"));
    }
}
