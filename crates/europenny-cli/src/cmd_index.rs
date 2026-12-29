//! `europenny index ...`: the guide, what is left to index, the stamp of a
//! file before it is read, check and write an entry draft, list orphan
//! entries. See docs/INDEX.md.
//!
//! The commands call `europenny_intake` directly and render with the same
//! functions the MCP tools use, so both give the same text and JSON.

use std::io::Read as _;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use europenny_facts::Config;
use europenny_intake::{
    DEFAULT_TODO_LIMIT, INDEX_GUIDE, IntakeConfig, IntakeError, TodoOptions, check_entry,
    index_stat, index_todo, prune_index, write_entry,
};
use europenny_mcp::{
    BankCache, Ctx, ServerRun, Settings, call_tool, described, handed_beside, waiting_text,
};
use serde_json::{Map, Value, json};

#[derive(Parser)]
#[command(
    name = "europenny index",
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
        /// Report only: refresh no stamps, take no lock, write no run log line,
        /// read no file (a size or time that differs from the stamps counts as
        /// changed) unless --verify
        #[arg(long)]
        report_only: bool,
    },
    /// The index entries: counts per root, or the entries a filter selects
    /// (path, kind, title, date, state); --path shows one whole entry.
    /// Reads only.
    Files {
        #[command(flatten)]
        common: Common,
        /// Only entries in this folder (a root or deeper)
        #[arg(long)]
        folder: Option<String>,
        /// Only entries of this subject
        #[arg(long)]
        subject: Option<String>,
        /// Only entries of this kind
        #[arg(long)]
        kind: Option<String>,
        /// Only entries whose path, title, summary, subjects or facts hold this text
        #[arg(long)]
        query: Option<String>,
        /// One entry in full, by the path of its file
        #[arg(long)]
        path: Option<String>,
        /// Most entries listed
        #[arg(long)]
        limit: Option<usize>,
        /// Entries to skip (paging)
        #[arg(long)]
        offset: Option<usize>,
    },
    /// The stamp of a file or folder now (source_sha256 for its draft); take
    /// it before reading the file. Reads only.
    Stat {
        #[command(flatten)]
        common: Common,
        /// The path relative to the data folder (a folder ends with /)
        path: String,
    },
    /// Check an entry draft; writes nothing (exit 0 clean, 1 warnings, 2 not writable).
    /// For a path that has an entry the draft names the entry_revision that
    /// `index files --path` shows.
    Check {
        #[command(flatten)]
        common: Common,
        /// The draft file, or - for stdin
        draft: String,
    },
    /// Write an entry draft with sha256, size and indexed added (exit 0 written,
    /// 1 written with warnings to put to the person, 2 refused). Refused when the
    /// entry changed since the entry_revision the draft names.
    Write {
        #[command(flatten)]
        common: Common,
        /// The draft file, or - for stdin
        draft: String,
    },
    /// List entries whose file is gone, entries that cannot be observed, and
    /// leftover temporary files. Reads only: nothing is ever deleted.
    Prune {
        #[command(flatten)]
        common: Common,
    },
}

fn intake_cfg(c: &Common) -> Result<IntakeConfig> {
    let names =
        europenny_intake::Folders::of(&c.data, c.inbox.as_deref(), c.sheets_dir.as_deref())?;
    let facts = c.user_alias.iter().fold(
        Config::default().with_sheets_dir(&names.sheets),
        |cfg, a| cfg.with_user_alias(a),
    );
    let person = !europenny_sessions::in_reading_run();
    let facts = facts.with_aliases_of(&c.data).with_outside(person);
    Ok(IntakeConfig::new(&c.data)
        .with_inbox_dir(&names.inbox)
        .with_facts(facts)
        .with_person_present(person))
}

/// Run the MCP `files` tool, so the CLI and the server give the same text
/// and JSON.
fn files_via_tool(c: &Common, mut args: Map<String, Value>) -> Result<()> {
    let mut settings =
        Settings::new(&c.data).with_folders(c.inbox.as_deref(), c.sheets_dir.as_deref());
    settings.user_aliases = c.user_alias.clone();
    let cache = BankCache::new();
    let run = ServerRun::new();
    let ctx = Ctx {
        settings: &settings,
        today: chrono::Local::now().date_naive(),
        now: chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        cache: &cache,
        run: &run,
    };
    if c.json {
        args.insert("format".into(), json!("json"));
    }
    let out = call_tool(&ctx, "files", Some(&args));
    if out.is_error {
        bail!("{}", out.text.trim_end());
    }
    if c.json {
        let v: Value = serde_json::from_str(&out.text)?;
        print_json(&v)?;
    } else {
        print!("{}", out.text);
    }
    Ok(())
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
            report_only,
        } => {
            let mut todo = index_todo(
                &intake_cfg(&common)?,
                &TodoOptions {
                    root: root.as_deref(),
                    limit,
                    verify,
                    report_only,
                },
            )?;
            let handed = handed_beside(&mut todo, &Settings::new(&common.data));
            if common.json {
                let mut v = json!(todo);
                if !handed.is_empty() {
                    v["handed_over"] = json!(handed);
                }
                print_json(&v)?;
            } else {
                print!("{}{}", todo.render_text(), waiting_text(&handed, limit));
            }
            Ok(0)
        }
        Cmd::Files {
            common,
            folder,
            subject,
            kind,
            query,
            path,
            limit,
            offset,
        } => {
            let mut args = Map::new();
            for (k, v) in [
                ("folder", folder),
                ("subject", subject),
                ("kind", kind),
                ("query", query),
                ("path", path),
            ] {
                if let Some(v) = v {
                    args.insert(k.into(), json!(v));
                }
            }
            for (k, v) in [("limit", limit), ("offset", offset)] {
                if let Some(v) = v {
                    args.insert(k.into(), json!(v));
                }
            }
            files_via_tool(&common, args)?;
            Ok(0)
        }
        Cmd::Check { common, draft } => {
            let text = read_draft(&draft)?;
            let check = check_entry(&intake_cfg(&common)?, &text)?;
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
            crate::set_up(&common.data)?;
            match write_entry(&intake_cfg(&common)?, &text) {
                Ok(out) => {
                    described(&common.data, &out.path, false);
                    if common.json {
                        print_json(&out)?;
                    } else {
                        print!("{}", out.render_text());
                    }
                    Ok(out.exit_code())
                }
                Err(IntakeError::Refused(reasons)) => {
                    eprintln!("europenny index: refused, nothing was written:");
                    for r in reasons {
                        eprintln!("  - {}", europenny_facts::one_line(&r));
                    }
                    Ok(2)
                }
                Err(e) => {
                    eprintln!("europenny index: {e}");
                    Ok(2)
                }
            }
        }
        Cmd::Stat { common, path } => match index_stat(&intake_cfg(&common)?, &path) {
            Ok(stamp) => {
                if common.json {
                    print_json(&stamp)?;
                } else {
                    print!("{}", stamp.render_text());
                }
                Ok(0)
            }
            Err(IntakeError::Refused(reasons)) => {
                eprintln!("europenny index: no stamp:");
                for r in reasons {
                    eprintln!("  - {}", europenny_facts::one_line(&r));
                }
                Ok(2)
            }
            Err(e) => {
                eprintln!("europenny index: {e}");
                Ok(2)
            }
        },
        Cmd::Prune { common } => {
            let out = prune_index(&intake_cfg(&common)?)?;
            if common.json {
                print_json(&out)?;
            } else {
                print!("{}", out.render_text());
            }
            Ok(out.exit_code())
        }
    }
}

/// Run `europenny index` with its arguments (after `index`); the exit code.
pub fn run(args: &[String]) -> i32 {
    let argv = std::iter::once("europenny index".to_string()).chain(args.iter().cloned());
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
            eprintln!("europenny index: {e:#}");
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
        assert!(!data.join("_europenny/index/auto").exists());
        assert_eq!(run_args(&["write", &draft, "--data", &d, "--json"]), 0);
        assert!(
            data.join("_europenny/index/auto/CAR-LEDGER.md.md")
                .is_file()
        );
        // Reading: the files list, one entry, and the report-only todo,
        // which changes nothing.
        let entry = data.join("_europenny/index/auto/CAR-LEDGER.md.md");
        let written = std::fs::read(&entry).unwrap();
        assert_eq!(run_args(&["files", "--data", &d]), 0);
        assert_eq!(
            run_args(&[
                "files", "--data", &d, "--folder", "auto", "--kind", "ledger", "--limit", "1",
                "--json"
            ]),
            0
        );
        assert_eq!(
            run_args(&["files", "--data", &d, "--path", "auto/CAR-LEDGER.md"]),
            0
        );
        assert_eq!(
            run_args(&["files", "--data", &d, "--path", "auto/none.md"]),
            2
        );
        assert_eq!(run_args(&["todo", "--data", &d, "--report-only"]), 0);
        assert_eq!(std::fs::read(&entry).unwrap(), written);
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
        // Prune lists the orphan and keeps it; there is nothing to apply.
        let orphan = data.join("_europenny/index/wohnen/ALT.md.md");
        assert_eq!(run_args(&["prune", "--data", &d]), 0);
        assert_eq!(run_args(&["prune", "--data", &d, "--json"]), 0);
        assert!(orphan.is_file());
        assert_eq!(run_args(&["prune", "--data", &d, "--apply"]), 2);
        assert_eq!(run_args(&["prune", "--data", &d, "--expect", "1"]), 2);
        assert!(orphan.is_file());
        // The stamp of a file and a folder; a path that is not there is refused.
        assert_eq!(run_args(&["stat", "auto/CAR-LEDGER.md", "--data", &d]), 0);
        assert_eq!(run_args(&["stat", "auto/", "--data", &d, "--json"]), 0);
        assert_eq!(run_args(&["stat", "auto/none.md", "--data", &d]), 2);
        // A draft of another version of the file is refused.
        let other = tmp.path().join("other.md");
        std::fs::write(
            &other,
            std::fs::read_to_string(&draft)
                .unwrap()
                .replace("source_sha256: ba", "source_sha256: aa"),
        )
        .unwrap();
        let o = other.to_string_lossy().into_owned();
        assert_eq!(run_args(&["check", &o, "--data", &d]), 2);
        assert_eq!(run_args(&["write", &o, "--data", &d]), 2);
        assert!(
            data.join("_europenny/index/auto/CAR-LEDGER.md.md")
                .is_file()
        );
        // A missing data folder and a bad command.
        let missing = tmp.path().join("missing").to_string_lossy().into_owned();
        assert_eq!(run_args(&["todo", "--data", &missing]), 2);
        assert_eq!(run_args(&["bogus"]), 2);
    }
}
