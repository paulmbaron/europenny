//! `kontor facts ...`: check, subjects, card, deadlines.

use std::path::PathBuf;

use anyhow::{Context, Result};
use chrono::NaiveDate;
use clap::{Args, Parser, Subcommand};
use kontor_facts::{Config, FactBase, FactsError, LoadState};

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
    /// Validate all sheets and look for contradictions (exit 0 clean, 1 warnings, 2 errors).
    /// Originals listed in a sheet are checked for existence; with --verify-originals
    /// also for an unchanged SHA-256 (reads every original, so it is opt-in).
    Check {
        #[command(flatten)]
        common: Common,
        /// Also hash every listed original and warn when it changed after filing
        #[arg(long)]
        verify_originals: bool,
    },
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
        Cmd::Check {
            common: c,
            verify_originals,
        } => {
            let base = load(&c)?;
            let mut report = base.check();
            report.add_findings(base.check_originals(verify_originals));
            if c.json {
                print_json(&report)?;
            } else {
                print!("{}", report.render_text());
            }
            Ok(report.exit_code())
        }
        Cmd::Subjects(c) => {
            let base = load(&c)?;
            let subjects = base.subjects();
            if let Some(msg) = base.load_state_message() {
                // Nothing loaded is not "all clear": say so (stderr keeps `--json` output clean).
                eprintln!("kontor facts: {msg}");
                if c.json {
                    print_json(&subjects)?;
                }
                // Like `check`: nothing found is a warning, nothing readable is an error.
                return Ok(if base.load_state() == LoadState::NoneFound {
                    1
                } else {
                    2
                });
            }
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
            // The list may be incomplete: 2 when sheets put deadlines at risk, 1 when
            // there was nothing to read (like `check`), never a silent 0.
            Ok(if !report.sheets_with_deadline_risk.is_empty() {
                2
            } else if report.sheets_loaded == 0 {
                1
            } else {
                0
            })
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
    fn deadlines_exit_2_only_when_deadlines_are_at_risk() {
        let dl = |p: &str| run(&args(&["deadlines", p, "--as-of", "2026-12-04"]));
        // A misspelled `deadlines` field hides the deadline: risk, exit 2.
        for typo in ["Deadlines:", "deadline:"] {
            let tmp = folder(&SHEET.replace("deadlines:", typo));
            let p = tmp.path().to_string_lossy().into_owned();
            assert_eq!(dl(&p), 2, "{typo}");
            assert_eq!(
                run(&args(&["deadlines", &p, "--as-of", "2026-12-04", "--json"])),
                2
            );
        }
        // Unrelated problems do not: a bad status fails `check` but not `deadlines`.
        let tmp = folder(&SHEET.replace("status: open", "status: Gone"));
        let p = tmp.path().to_string_lossy().into_owned();
        assert_eq!(dl(&p), 0);
        assert_eq!(run(&args(&["check", &p])), 2);
        let tmp = folder(&SHEET.replace(
            "facts: []",
            "facts:\n  - {key: g, value: 1, level: estimate}",
        ));
        let p = tmp.path().to_string_lossy().into_owned();
        assert_eq!(dl(&p), 0);
        // A sheet that did not load is a risk.
        let tmp = folder("no frontmatter");
        let p = tmp.path().to_string_lossy().into_owned();
        assert_eq!(dl(&p), 2);
    }

    #[test]
    fn empty_folder_exits_1_everywhere_that_reports() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let p = tmp.path().to_string_lossy().into_owned();
        assert_eq!(run(&args(&["check", &p])), 1);
        assert_eq!(run(&args(&["subjects", &p])), 1);
        assert_eq!(run(&args(&["subjects", &p, "--json"])), 1);
        assert_eq!(run(&args(&["deadlines", &p, "--as-of", "2026-12-04"])), 1);
    }

    #[test]
    fn nothing_readable_is_not_all_clear() {
        let tmp = folder("no frontmatter");
        let p = tmp.path().to_string_lossy().into_owned();
        assert_eq!(run(&args(&["subjects", &p])), 2);
        assert_eq!(run(&args(&["check", &p])), 2);
    }

    #[test]
    fn odd_file_names_never_panic() {
        let tmp = folder(SHEET);
        let dir = tmp.path().join("a/akten");
        for name in [
            "Notiz Gr\u{fc}\u{df}",
            "\u{fc}\u{fc}.md",
            "x.MD",
            "a",
            "\u{1F600}",
            "m\u{fc}",
        ] {
            std::fs::write(dir.join(name), "no frontmatter").expect("write");
        }
        let p = tmp.path().to_string_lossy().into_owned();
        // Exit 2 because the odd .md files are sheets without frontmatter; the point is: no panic.
        assert_eq!(run(&args(&["check", &p])), 2);
        assert_eq!(run(&args(&["subjects", &p])), 0);
        assert_eq!(run(&args(&["deadlines", &p, "--as-of", "2026-12-04"])), 2);
    }

    #[test]
    fn check_reports_missing_and_changed_originals() {
        let hash = kontor_facts::sha256_hex(b"letter");
        let text = SHEET.replace(
            "status: open\n",
            &format!("status: open\noriginals:\n  - {{file: a/akten/2026-01-01-x-one.jpg, sha256: {hash}}}\n"),
        );
        let tmp = folder(&text);
        let p = tmp.path().to_string_lossy().into_owned();
        // Missing: a warning even without hashing.
        assert_eq!(run(&args(&["check", &p])), 1);
        std::fs::write(tmp.path().join("a/akten/2026-01-01-x-one.jpg"), "letter").expect("write");
        assert_eq!(run(&args(&["check", &p])), 0);
        assert_eq!(run(&args(&["check", &p, "--verify-originals"])), 0);
        std::fs::write(tmp.path().join("a/akten/2026-01-01-x-one.jpg"), "edited").expect("write");
        assert_eq!(run(&args(&["check", &p])), 0);
        assert_eq!(run(&args(&["check", &p, "--verify-originals"])), 1);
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
