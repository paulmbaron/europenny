//! `kontor facts ...`: check, subjects, card, deadlines.

use std::path::PathBuf;

use anyhow::{Context, Result};
use chrono::NaiveDate;
use clap::{Args, Parser, Subcommand};
use kontor_facts::{Config, FactBase, FactsError};

#[derive(Parser)]
#[command(
    name = "kontor facts",
    about = "Fact sheets: check, subjects, cards, deadlines"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Args)]
struct Common {
    /// Data folder
    data_dir: PathBuf,
    /// Name of the folder inside each vault that holds the sheets
    #[arg(long, default_value = "akten")]
    sheets_dir: String,
    /// Name accepted as the `user` level (repeatable)
    #[arg(long = "user-alias", value_name = "NAME")]
    user_alias: Vec<String>,
    /// Machine-readable output
    #[arg(long)]
    json: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// Validate all sheets and look for contradictions (exit 0 clean, 1 warnings, 2 errors)
    Check(#[command(flatten)] Common),
    /// List subjects
    Subjects(#[command(flatten)] Common),
    /// Show the card of one subject
    Card {
        #[command(flatten)]
        common: Common,
        /// Subject key, for example lease-4711
        subject: String,
    },
    /// List overdue and upcoming open deadlines
    Deadlines {
        #[command(flatten)]
        common: Common,
        /// Window in days
        #[arg(long, default_value_t = 30)]
        within: i64,
        /// Reference date, YYYY-MM-DD (default: today)
        #[arg(long)]
        as_of: Option<NaiveDate>,
    },
}

fn load(c: &Common) -> Result<FactBase> {
    let mut cfg = Config::default().with_sheets_dir(&c.sheets_dir);
    for a in &c.user_alias {
        cfg = cfg.with_user_alias(a);
    }
    FactBase::load(&c.data_dir, &cfg).with_context(|| format!("loading {}", c.data_dir.display()))
}

fn print_json<T: serde::Serialize>(v: &T) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(v)?);
    Ok(())
}

fn exec(cli: Cli) -> Result<i32> {
    match cli.cmd {
        Cmd::Check(c) => {
            let report = load(&c)?.check();
            if c.json {
                print_json(&report)?;
            } else {
                print!("{}", report.render_text());
            }
            Ok(report.exit_code())
        }
        Cmd::Subjects(c) => {
            let subjects = load(&c)?.subjects();
            if c.json {
                print_json(&subjects)?;
            } else {
                for s in &subjects {
                    println!(
                        "{}  {}  sheets={} open_deadlines={} conflicts={} issues={}",
                        s.subject,
                        s.counterparties.join(", "),
                        s.sheets,
                        s.open_deadlines,
                        s.unresolved_conflicts,
                        s.issues
                    );
                }
            }
            Ok(0)
        }
        Cmd::Card { common, subject } => {
            let card = load(&common)?.card(&subject)?;
            if common.json {
                print_json(&card)?;
            } else {
                print!("{}", card.render_text());
            }
            Ok(0)
        }
        Cmd::Deadlines {
            common,
            within,
            as_of,
        } => {
            let as_of = as_of.unwrap_or_else(|| chrono::Local::now().date_naive());
            let report = load(&common)?.deadline_report(as_of, within);
            if common.json {
                print_json(&report)?;
            } else {
                print!("{}", report.render_text());
            }
            // Unreadable sheets mean the list may be incomplete: never exit 0 on that.
            Ok(if report.unreadable_sheets > 0 { 2 } else { 0 })
        }
    }
}

/// Print an error, as a JSON object when `--json` was given.
fn report_error(json: bool, e: &anyhow::Error) {
    let issues = match e.downcast_ref::<FactsError>() {
        Some(FactsError::SubjectUnreadable { issues, .. }) => issues.clone(),
        _ => Vec::new(),
    };
    if json {
        let v = serde_json::json!({ "error": format!("{e:#}"), "issues": issues });
        println!("{v}");
    } else {
        eprintln!("kontor facts: {e:#}");
        for i in &issues {
            eprintln!("  {}", i.render());
        }
    }
}

pub fn run(args: &[String]) -> i32 {
    let json = args.iter().any(|a| a == "--json");
    let argv = std::iter::once("kontor facts".to_string()).chain(args.iter().cloned());
    let cli = match Cli::try_parse_from(argv) {
        Ok(c) => c,
        Err(e) if e.use_stderr() => {
            report_error(json, &anyhow::anyhow!("{}", e.render()));
            return 2;
        }
        Err(e) => {
            let _ = e.print();
            return 0;
        }
    };
    match exec(cli) {
        Ok(code) => code,
        Err(e) => {
            report_error(json, &e);
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixtures() -> String {
        format!("{}/../../fixtures/data", env!("CARGO_MANIFEST_DIR"))
    }

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    const SHEET: &str = "---\nid: 2026-01-01-x-one\ntitle: T\nvault: a\ntype: letter\nsubject: s1\ncounterparty: C\ndoc_date: 2026-01-01\nsource: x\nstatus: open\nreviewed: 2026-01-01\nfacts: []\ndeadlines:\n  - {date: 2026-12-10, what: Pay}\n---\n";

    fn folder(text: &str) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join("a/akten");
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join("2026-01-01-x-one.md"), text).expect("write");
        tmp
    }

    #[test]
    fn check_on_fixtures_exits_2() {
        assert_eq!(run(&args(&["check", &fixtures(), "--json"])), 2);
    }

    #[test]
    fn clean_folder_exits_0_everywhere() {
        let tmp = folder(SHEET);
        let p = tmp.path().to_string_lossy().into_owned();
        assert_eq!(run(&args(&["check", &p])), 0);
        assert_eq!(run(&args(&["subjects", &p])), 0);
        assert_eq!(run(&args(&["card", &p, "s1", "--json"])), 0);
        assert_eq!(run(&args(&["deadlines", &p, "--as-of", "2026-12-04"])), 0);
    }

    #[test]
    fn deadlines_exit_nonzero_when_sheets_are_unreadable() {
        let tmp = folder(&SHEET.replace("status: open", "status: Gone"));
        let p = tmp.path().to_string_lossy().into_owned();
        assert_eq!(run(&args(&["deadlines", &p, "--as-of", "2026-12-04"])), 2);
        assert_eq!(
            run(&args(&["deadlines", &p, "--as-of", "2026-12-04", "--json"])),
            2
        );
        assert_eq!(run(&args(&["check", &p])), 2);
    }

    #[test]
    fn empty_folder_check_exits_1() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let p = tmp.path().to_string_lossy().into_owned();
        assert_eq!(run(&args(&["check", &p])), 1);
    }

    #[test]
    fn fixtures_subjects_and_card() {
        let f = fixtures();
        assert_eq!(run(&args(&["subjects", &f])), 0);
        assert_eq!(run(&args(&["card", &f, "lease-4711"])), 0);
    }

    #[test]
    fn bad_usage_and_unknown_subject_exit_2() {
        let f = fixtures();
        assert_eq!(run(&args(&["card", &f, "nope"])), 2);
        assert_eq!(run(&args(&["card", &f, "nope", "--json"])), 2);
        assert_eq!(run(&args(&["bogus"])), 2);
        assert_eq!(run(&args(&["bogus", "--json"])), 2);
        assert_eq!(run(&args(&["check", "no/such/dir"])), 2);
        assert_eq!(run(&args(&["--help"])), 0);
    }
}
