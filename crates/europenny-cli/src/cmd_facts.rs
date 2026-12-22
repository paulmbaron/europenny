//! `europenny facts ...`: check, subjects, card, deadlines, vocab.

use std::path::PathBuf;

use anyhow::{Context, Result};
use chrono::NaiveDate;
use clap::{Args, Parser, Subcommand};
use europenny_facts::{
    Config, FactBase, FactsError, KeyDef, LoadState, SubjectSummary, TypeDef, TypeReading,
    Vocabulary, one_line,
};

#[derive(Parser)]
#[command(
    name = "europenny facts",
    about = "Fact sheets: check, subjects, cards, deadlines, vocabulary"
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
        /// Also list the ones closed by the person's words or a booking
        #[arg(long)]
        closed: bool,
    },
    /// Show the vocabulary: subject and document types, or the keys of one
    /// subject type with kind, cadence, aliases and meaning. Keys and types
    /// outside it are allowed.
    Vocab {
        /// Subject type, for example lease; any other value shows the generic keys
        subject_type: Option<String>,
        /// Data folder whose `_europenny/vocab.toml` extends the standard set
        #[arg(long = "data", value_name = "DIR")]
        data_dir: Option<PathBuf>,
        /// Machine-readable output
        #[arg(long)]
        json: bool,
    },
}

/// `kind` or `kind/cadence`.
fn kind_text(k: &KeyDef) -> String {
    match k.cadence {
        Some(c) => format!("{}/{c}", k.kind),
        None => k.kind.to_string(),
    }
}

fn key_lines(out: &mut String, keys: &[&KeyDef]) {
    use std::fmt::Write as _;
    for k in keys {
        let aliases = if k.aliases.is_empty() {
            String::new()
        } else {
            format!(" (aliases: {})", k.aliases.join(", "))
        };
        let _ = writeln!(out, "  {} {}: {}{aliases}", k.key, kind_text(k), k.meaning);
    }
}

fn type_lines(out: &mut String, types: &[TypeDef]) {
    use std::fmt::Write as _;
    for t in types {
        let aliases = if t.aliases.is_empty() {
            String::new()
        } else {
            format!(" (aliases: {})", t.aliases.join(", "))
        };
        let _ = writeln!(out, "  {}: {}{aliases}", t.name, t.meaning);
    }
}

/// The vocabulary as text: the types without `subject_type`, else the keys
/// of that type (its own, then the generic ones).
fn vocab_text(vocab: &Vocabulary, subject_type: Option<&str>) -> String {
    use std::fmt::Write as _;
    let mut s = String::new();
    let _ = writeln!(s, "vocabulary from {}", vocab.sources().join(", "));
    let Some(written) = subject_type.map(str::trim).filter(|t| !t.is_empty()) else {
        let _ = writeln!(s, "subject types:");
        type_lines(&mut s, vocab.subject_types());
        let _ = writeln!(s, "document types:");
        type_lines(&mut s, vocab.document_types());
        let _ = writeln!(
            s,
            "{} keys; `europenny facts vocab <subject-type>` lists them. Keys and types outside the vocabulary are allowed.",
            vocab.keys().len()
        );
        return s;
    };
    let reading = vocab.read_subject_type(written);
    let name = reading.name(&written.to_lowercase());
    match &reading {
        TypeReading::Alias { canonical } => {
            let _ = writeln!(s, "`{written}` is read as subject type `{canonical}`");
        }
        TypeReading::Freeform => {
            let near = vocab.suggest_subject_types(written, 3);
            let near = if near.is_empty() {
                String::new()
            } else {
                format!(" (nearest: {})", near.join(", "))
            };
            let _ = writeln!(
                s,
                "subject type `{name}` is not in the standard list{near}; allowed, with the generic keys"
            );
        }
        _ => {}
    }
    let own: Vec<&KeyDef> = vocab
        .keys()
        .iter()
        .filter(|k| k.types.contains(&name))
        .collect();
    if !own.is_empty() {
        let _ = writeln!(s, "{name} keys:");
        key_lines(&mut s, &own);
    }
    let generic: Vec<&KeyDef> = vocab.keys().iter().filter(|k| k.is_generic()).collect();
    let _ = writeln!(s, "generic keys:");
    key_lines(&mut s, &generic);
    s
}

/// The same as JSON: the whole vocabulary, or one type's keys.
fn vocab_json(vocab: &Vocabulary, subject_type: Option<&str>) -> serde_json::Value {
    let Some(written) = subject_type.map(str::trim).filter(|t| !t.is_empty()) else {
        return serde_json::to_value(vocab).unwrap_or_default();
    };
    let reading = vocab.read_subject_type(written);
    let name = reading.name(&written.to_lowercase());
    let own: Vec<&KeyDef> = vocab
        .keys()
        .iter()
        .filter(|k| k.types.contains(&name))
        .collect();
    let generic: Vec<&KeyDef> = vocab.keys().iter().filter(|k| k.is_generic()).collect();
    serde_json::json!({
        "subject_type": name,
        "written": written,
        "type_reading": reading,
        "standard": vocab.is_subject_type(&name),
        "keys": own,
        "generic_keys": generic,
        "sources": vocab.sources(),
    })
}

fn load(c: &Common) -> Result<FactBase> {
    let names = europenny_intake::Folders::of(&c.data_dir, None, c.sheets_dir.as_deref())?;
    let mut cfg = Config::default().with_sheets_dir(&names.sheets);
    for a in &c.user_alias {
        cfg = cfg.with_user_alias(a);
    }
    let cfg = cfg.with_aliases_of(&c.data_dir);
    FactBase::load(&c.data_dir, &cfg).with_context(|| format!("loading {}", c.data_dir.display()))
}

/// One line of `europenny facts subjects`: subject and counterparties come
/// from sheets, so they pass through `one_line`.
fn subject_line(s: &SubjectSummary) -> String {
    one_line(&format!(
        "{}  {}  sheets={} open_deadlines={} conflicts={} issues={}",
        s.subject,
        s.counterparties.join(", "),
        s.sheets,
        s.open_deadlines,
        s.unresolved_conflicts,
        s.issues
    ))
}

/// The MCP `deadlines` tool over every area, as text or pretty JSON.
/// Run `f` as a server tool on the data folder runs.
fn with_ctx<T>(c: &Common, today: NaiveDate, f: impl FnOnce(&europenny_mcp::Ctx<'_>) -> T) -> T {
    use europenny_mcp::{BankCache, Ctx, ServerRun, Settings};
    let mut settings = Settings::new(&c.data_dir).with_folders(None, c.sheets_dir.as_deref());
    settings.user_aliases = c.user_alias.clone();
    let cache = BankCache::new();
    let run = ServerRun::new();
    f(&Ctx {
        settings: &settings,
        today,
        now: chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        cache: &cache,
        run: &run,
    })
}

/// The sheets as every tool reads them: a deadline that the person's words
/// or a booking settle is closed.
fn load_settled(c: &Common) -> Result<std::sync::Arc<europenny_mcp::Facts>> {
    load(c)?;
    with_ctx(c, chrono::Local::now().date_naive(), |ctx| ctx.facts()).map_err(anyhow::Error::msg)
}

fn deadlines_via_tool(
    c: &Common,
    as_of: NaiveDate,
    within: i64,
    closed: bool,
) -> Result<String, String> {
    let mut args = serde_json::Map::new();
    args.insert("all_areas".into(), serde_json::json!(true));
    args.insert("as_of".into(), serde_json::json!(as_of.to_string()));
    args.insert("within_days".into(), serde_json::json!(within));
    args.insert("closed".into(), serde_json::json!(closed));
    if c.json {
        args.insert("format".into(), serde_json::json!("json"));
    }
    let out = with_ctx(c, as_of, |ctx| {
        europenny_mcp::call_tool(ctx, "deadlines", Some(&args))
    });
    if out.is_error {
        return Err(out.text.trim_end().to_string());
    }
    if c.json {
        let v: serde_json::Value = serde_json::from_str(&out.text).map_err(|e| e.to_string())?;
        return serde_json::to_string_pretty(&v)
            .map(|s| format!("{s}\n"))
            .map_err(|e| e.to_string());
    }
    Ok(out.text)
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
            let base = load_settled(&c)?;
            let subjects = base.subjects();
            if let Some(msg) = base.load_state_message() {
                // Nothing loaded is not "all clear": say so (stderr keeps `--json` output clean).
                eprintln!("europenny facts: {msg}");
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
                    println!("{}", subject_line(s));
                }
            }
            Ok(0)
        }
        Cmd::Card { common, subject } => {
            let card = load_settled(&common)?.card(&subject)?;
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
            closed,
        } => {
            let as_of = as_of.unwrap_or_else(|| chrono::Local::now().date_naive());
            let report = load_settled(&common)?.deadline_report(as_of, within);
            // The list and its scope line come from the MCP `deadlines` tool,
            // every area: the same list the server and the digest give. When
            // the tool cannot answer (no data folder to walk), the sheets'
            // report is shown with the reason.
            match deadlines_via_tool(&common, as_of, within, closed) {
                Ok(out) => print!("{out}"),
                Err(e) if common.json => {
                    let mut v = serde_json::to_value(&report)?;
                    v["scope"] =
                        serde_json::json!({ "line": format!("scope: not determined: {e}") });
                    print_json(&v)?;
                }
                Err(e) => {
                    print!("{}", report.render_text());
                    println!("scope: not determined: {}", one_line(&e));
                }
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
        Cmd::Vocab {
            subject_type,
            data_dir,
            json,
        } => {
            let vocab = match &data_dir {
                Some(d) => Vocabulary::load(d)?,
                None => Vocabulary::standard()?,
            };
            if json {
                print_json(&vocab_json(&vocab, subject_type.as_deref()))?;
            } else {
                print!("{}", vocab_text(&vocab, subject_type.as_deref()));
            }
            Ok(0)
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
        eprintln!("europenny facts: {e:#}");
        for i in &issues {
            eprintln!("  {}", i.render());
        }
    }
}

pub fn run(args: &[String]) -> i32 {
    let json = args.iter().any(|a| a == "--json");
    let argv = std::iter::once("europenny facts".to_string()).chain(args.iter().cloned());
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

    /// `facts deadlines` gives the MCP tool's list over every area, with
    /// the scope line and the answer (docs/COVERAGE.md).
    #[test]
    fn deadlines_carry_the_scope_line() {
        let tmp = folder(SHEET);
        let mut common = Common {
            data_dir: tmp.path().to_path_buf(),
            sheets_dir: Some("akten".into()),
            user_alias: Vec::new(),
            json: false,
        };
        let as_of = NaiveDate::from_ymd_opt(2026, 12, 4).expect("date");
        let text = deadlines_via_tool(&common, as_of, 30, false).expect("text");
        assert!(text.contains("2026-12-10"), "{text}");
        assert!(
            text.contains("\nscope: all areas: 1 sheet, 0 index entries"),
            "{text}"
        );
        // The sheet has no reading record: never taken as read.
        assert!(text.contains("1 source with no reading record"), "{text}");
        common.json = true;
        let v: serde_json::Value =
            serde_json::from_str(&deadlines_via_tool(&common, as_of, 30, false).expect("json"))
                .expect("parse");
        assert_eq!(v["answer"], "found");
        assert!(v["items"].as_array().is_some_and(|a| a.len() == 1), "{v}");
        assert!(v["scope"]["line"].as_str().is_some(), "{v}");
        // A window the tool refuses is an error the command reports.
        assert!(deadlines_via_tool(&common, as_of, 100_000, false).is_err());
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
        std::fs::create_dir_all(tmp.path().join("_europenny/index")).expect("used");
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
        std::fs::create_dir_all(tmp.path().join("_europenny/index")).expect("used");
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
        let hash = europenny_facts::sha256_hex(b"letter");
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
        let s = SubjectSummary {
            subject: "s\neuropenny: forged".into(),
            counterparties: vec!["A\u{2029}B".into()],
            sheets: 1,
            open_deadlines: 0,
            unresolved_conflicts: 0,
            issues: 0,
        };
        assert_eq!(
            subject_line(&s),
            "s / europenny: forged  A / B  sheets=1 open_deadlines=0 conflicts=0 issues=0"
        );
    }

    #[test]
    fn vocab_lists_types_and_keys() {
        let v = Vocabulary::standard().unwrap();
        let all = vocab_text(&v, None);
        assert!(
            all.starts_with("vocabulary from packs/core.toml, packs/de.toml\nsubject types:\n")
        );
        assert!(all.contains("\n  lease: "), "{all}");
        assert!(all.contains("document types:\n"));
        assert!(all.contains("Keys and types outside the vocabulary are allowed."));
        let lease = vocab_text(&v, Some("lease"));
        assert!(lease.contains("lease keys:\n"));
        assert!(
            lease.contains("\n  monthly_rate money/monthly: "),
            "{lease}"
        );
        assert!(lease.contains("leasingrate"), "aliases are listed: {lease}");
        assert!(lease.contains("generic keys:\n  amount_due "));
        let alias = vocab_text(&v, Some("Leasing"));
        assert!(
            alias.contains("`Leasing` is read as subject type `lease`\n"),
            "{alias}"
        );
        let free = vocab_text(&v, Some("private pension"));
        assert!(
            free.contains("subject type `private pension` is not in the standard list"),
            "{free}"
        );
        assert!(!free.contains("private pension keys:"));
        assert!(free.contains("generic keys:\n"));
        assert!(!all.contains('\u{2014}') && !lease.contains('\u{2013}'));
        let j = vocab_json(&v, Some("lease"));
        assert_eq!(j["subject_type"], "lease");
        assert_eq!(j["standard"], true);
        assert!(
            j["keys"]
                .as_array()
                .unwrap()
                .iter()
                .any(|k| k["key"] == "monthly_rate")
        );
        let j = vocab_json(&v, None);
        assert!(j["keys"].as_array().unwrap().len() >= 120);
        let j = vocab_json(&v, Some("private pension"));
        assert_eq!(j["standard"], false);
        assert_eq!(j["type_reading"]["reading"], "freeform");
    }

    #[test]
    fn vocab_command_uses_the_data_folder_and_reports_bad_files() {
        assert_eq!(run(&args(&["vocab"])), 0);
        assert_eq!(run(&args(&["vocab", "lease", "--json"])), 0);
        assert_eq!(run(&args(&["vocab", "private pension"])), 0);
        let tmp = tempfile::tempdir().expect("tempdir");
        let p = tmp.path().to_string_lossy().into_owned();
        // No vocab file: the standard set.
        assert_eq!(run(&args(&["vocab", "--data", &p])), 0);
        std::fs::create_dir_all(tmp.path().join("_europenny")).expect("mkdir");
        std::fs::write(
            tmp.path().join("_europenny/vocab.toml"),
            "[subject_types.pension]\nmeaning = \"Private pension plan\"\n",
        )
        .expect("write");
        assert_eq!(run(&args(&["vocab", "pension", "--data", &p])), 0);
        let v = Vocabulary::load(tmp.path()).unwrap();
        assert!(vocab_text(&v, Some("pension")).contains("_europenny/vocab.toml"));
        assert!(!vocab_text(&v, Some("pension")).contains("not in the standard list"));
        std::fs::write(tmp.path().join("_europenny/vocab.toml"), "[keys\n").expect("write");
        assert_eq!(run(&args(&["vocab", "--data", &p])), 2);
        assert_eq!(run(&args(&["vocab", "--data", &p, "--json"])), 2);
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
