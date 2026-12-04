//! `kontor facts ...`: check, subjects, card, deadlines.

use std::path::PathBuf;

use anyhow::{Context, Result};
use chrono::NaiveDate;
use clap::{Args, Parser, Subcommand};
use kontor_facts::{Config, FactBase};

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
                        "{}  {}  sheets={} open_deadlines={} conflicts={}",
                        s.subject,
                        s.counterparties.join(", "),
                        s.sheets,
                        s.open_deadlines,
                        s.unresolved_conflicts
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
            let list = load(&common)?.deadlines(as_of, within);
            if common.json {
                print_json(&list)?;
            } else if list.is_empty() {
                println!("nothing overdue or due within {within} days of {as_of}");
            } else {
                for d in &list {
                    println!("{}", d.render_line());
                }
            }
            Ok(0)
        }
    }
}

pub fn run(args: &[String]) -> i32 {
    let argv = std::iter::once("kontor facts".to_string()).chain(args.iter().cloned());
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
            eprintln!("kontor facts: {e:#}");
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

    #[test]
    fn check_on_fixtures_exits_2() {
        assert_eq!(run(&args(&["check", &fixtures(), "--json"])), 2);
    }

    #[test]
    fn subjects_card_deadlines_exit_0() {
        let f = fixtures();
        assert_eq!(run(&args(&["subjects", &f])), 0);
        assert_eq!(run(&args(&["card", &f, "lease-4711"])), 0);
        assert_eq!(
            run(&args(&[
                "deadlines",
                &f,
                "--as-of",
                "2026-12-04",
                "--within",
                "14"
            ])),
            0
        );
    }

    #[test]
    fn bad_usage_and_unknown_subject_exit_2() {
        let f = fixtures();
        assert_eq!(run(&args(&["card", &f, "nope"])), 2);
        assert_eq!(run(&args(&["bogus"])), 2);
        assert_eq!(run(&args(&["check", "no/such/dir"])), 2);
        assert_eq!(run(&args(&["--help"])), 0);
    }
}
