//! `moneypenny index ...`: the guide, what is left to index, check and
//! write an entry draft, prune orphan entries. See docs/INDEX.md.
//!
//! The commands call `moneypenny_intake` directly and render with the same
//! functions the MCP tools use, so both give the same text and JSON.

use std::io::Read as _;
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use moneypenny_facts::Config;
use moneypenny_intake::{
    DEFAULT_TODO_LIMIT, INDEX_GUIDE, IntakeConfig, IntakeError, PruneOptions, TodoOptions,
    check_entry, index_todo, prune_index, write_entry,
};
use serde_json::json;

#[derive(Parser)]
#[command(
    name = "moneypenny index",
    about = "The index: one entry per knowledge file that is not a fact sheet"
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
    /// Name of the inbox folder inside the data folder
    #[arg(long, default_value = "eingang")]
    inbox: String,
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
    /// The procedure, the entry fields and an example.
    Guide {
        /// Machine-readable output
        #[arg(long)]
        json: bool,
    },
    /// What is left to index: counts per state and root, the next files
    /// (stale first, then unindexed), orphan entries.
    Todo {
        #[command(flatten)]
        common: Common,
        /// Only this top-level folder
        #[arg(long)]
        root: Option<String>,
        /// Most files listed
        #[arg(long, default_value_t = DEFAULT_TODO_LIMIT)]
        limit: usize,
        /// Read and hash every indexed file instead of trusting size and time
        /// (downloads online-only cloud files)
        #[arg(long)]
        verify: bool,
    },
    /// Check an entry draft; writes nothing (exit 0 clean, 1 warnings, 2 not writable).
    Check {
        #[command(flatten)]
        common: Common,
        /// The draft file, or - for stdin
        draft: String,
    },
    /// Write an entry draft with sha256, size and indexed added (exit 0 written,
    /// 1 written with warnings to put to the person, 2 refused).
    Write {
        #[command(flatten)]
        common: Common,
        /// The draft file, or - for stdin
        draft: String,
    },
    /// Remove entries whose file is gone, and leftover temporary files. Lists
    /// them by default; --apply deletes them, only below <data>/_moneypenny/index/.
    Prune {
        #[command(flatten)]
        common: Common,
        /// Delete the orphan entries instead of listing them
        #[arg(long)]
        apply: bool,
        /// The number of orphans the dry run showed; needed when a whole folder
        /// is gone or many entries would go, and must match
        #[arg(long, requires = "apply", value_name = "N")]
        expect: Option<usize>,
    },
}

fn intake_cfg(c: &Common) -> IntakeConfig {
    let facts = c.user_alias.iter().fold(
        Config::default().with_sheets_dir(&c.sheets_dir),
        |cfg, a| cfg.with_user_alias(a),
    );
    IntakeConfig::new(&c.data)
        .with_inbox_dir(&c.inbox)
        .with_facts(facts)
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

fn print_json<T: serde::Serialize>(v: &T) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(v)?);
    Ok(())
}

fn exec(cli: Cli) -> Result<i32> {
    match cli.cmd {
        Cmd::Guide { json } => {
            if json {
                print_json(&json!({"guide": INDEX_GUIDE}))?;
            } else {
                print!("{INDEX_GUIDE}");
            }
            Ok(0)
        }
        Cmd::Todo {
            common,
            root,
            limit,
            verify,
        } => {
            let todo = index_todo(
                &intake_cfg(&common),
                &TodoOptions {
                    root: root.as_deref(),
                    limit,
                    verify,
                },
            )?;
            if common.json {
                print_json(&todo)?;
            } else {
                print!("{}", todo.render_text());
            }
            Ok(0)
        }
        Cmd::Check { common, draft } => {
            let text = read_draft(&draft)?;
            let check = check_entry(&intake_cfg(&common), &text)?;
            if common.json {
                print_json(&json!({
                    "can_write": check.can_write(),
                    "exit_code": check.exit_code(),
                    "check": check,
                }))?;
            } else {
                print!("{}", check.render_text());
            }
            Ok(check.exit_code())
        }
        Cmd::Write { common, draft } => {
            let text = read_draft(&draft)?;
            match write_entry(&intake_cfg(&common), &text) {
                Ok(out) => {
                    if common.json {
                        print_json(&out)?;
                    } else {
                        print!("{}", out.render_text());
                    }
                    Ok(out.exit_code())
                }
                Err(IntakeError::Refused(reasons)) => {
                    eprintln!("moneypenny index: refused, nothing was written:");
                    for r in reasons {
                        eprintln!("  - {}", moneypenny_facts::one_line(&r));
                    }
                    Ok(2)
                }
                Err(e) => {
                    eprintln!("moneypenny index: {e}");
                    Ok(2)
                }
            }
        }
        Cmd::Prune {
            common,
            apply,
            expect,
        } => {
            let out = prune_index(&intake_cfg(&common), &PruneOptions { apply, expect })?;
            if common.json {
                print_json(&out)?;
            } else {
                print!("{}", out.render_text());
            }
            Ok(out.exit_code())
        }
    }
}

/// Run `moneypenny index` with its arguments (after `index`); the exit code.
pub fn run(args: &[String]) -> i32 {
    let argv = std::iter::once("moneypenny index".to_string()).chain(args.iter().cloned());
    let cli = match Cli::try_parse_from(argv) {
        Ok(c) => c,
        Err(e) => {
            let _ = e.print();
            return if e.use_stderr() { 2 } else { 0 };
        }
    };
    match exec(cli) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("moneypenny index: {e:#}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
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

    fn run_args(v: &[&str]) -> i32 {
        run(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    /// Every command against a temporary copy of the synthetic data folder.
    #[test]
    fn commands_and_exit_codes() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        copy_tree(&fixtures().join("data"), &data);
        let d = data.to_string_lossy().into_owned();
        let draft = fixtures().join("intake/drafts/index-car-ledger.md");
        let draft = draft.to_string_lossy().into_owned();
        assert_eq!(run_args(&["guide"]), 0);
        assert_eq!(run_args(&["guide", "--json"]), 0);
        assert_eq!(run_args(&["todo", "--data", &d]), 0);
        assert_eq!(
            run_args(&[
                "todo", "--data", &d, "--json", "--root", "auto", "--limit", "1"
            ]),
            0
        );
        assert_eq!(run_args(&["todo", "--data", &d, "--root", "nope"]), 2);
        assert_eq!(run_args(&["check", &draft, "--data", &d]), 0);
        assert!(!data.join("_moneypenny/index/auto").exists());
        assert_eq!(run_args(&["write", &draft, "--data", &d, "--json"]), 0);
        assert!(
            data.join("_moneypenny/index/auto/CAR-LEDGER.md.md")
                .is_file()
        );
        // A refused draft: exit 2, nothing written.
        let bad = tmp.path().join("bad.md");
        std::fs::write(
            &bad,
            std::fs::read_to_string(&draft).unwrap().replace(
                "auto/CAR-LEDGER.md",
                "auto/akten/2026-03-20-beispiel-leasing-bestaetigung.md",
            ),
        )
        .unwrap();
        let b = bad.to_string_lossy().into_owned();
        assert_eq!(run_args(&["check", &b, "--data", &d]), 2);
        assert_eq!(run_args(&["write", &b, "--data", &d]), 2);
        // Prune: a dry run keeps the orphan, --apply removes it.
        let orphan = data.join("_moneypenny/index/wohnen/ALT.md.md");
        assert_eq!(run_args(&["prune", "--data", &d]), 0);
        assert!(orphan.is_file());
        // --expect needs --apply, and a wrong count deletes nothing.
        assert_eq!(run_args(&["prune", "--data", &d, "--expect", "1"]), 2);
        assert_eq!(
            run_args(&["prune", "--data", &d, "--apply", "--expect", "3"]),
            2
        );
        assert!(orphan.is_file());
        assert_eq!(run_args(&["prune", "--data", &d, "--apply", "--json"]), 0);
        assert!(!orphan.exists());
        assert!(
            data.join("_moneypenny/index/auto/CAR-LEDGER.md.md")
                .is_file()
        );
        // A missing data folder and a bad command.
        let missing = tmp.path().join("missing").to_string_lossy().into_owned();
        assert_eq!(run_args(&["todo", "--data", &missing]), 2);
        assert_eq!(run_args(&["bogus"]), 2);
    }
}
