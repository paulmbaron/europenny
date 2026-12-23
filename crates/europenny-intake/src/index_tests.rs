//! The index commands on temporary copies of the synthetic fixtures: write,
//! stale marks, folder coverage, counts, refusals, links, case renames,
//! gaps, prune. Every path these tests touch lies inside a temporary folder
//! the test created.

use std::path::Path;
use std::time::{Duration, SystemTime};

use europenny_facts::{Config, IndexBase, MAX_ENTRY_BYTES, Severity};

use crate::config::IntakeConfig;
use crate::error::IntakeError;
use crate::index_scope::{
    EntryChecker, EntryState, IndexScope, IndexState, TodoOptions, coverage, coverage_fingerprint,
    index_todo,
};
use crate::index_write::{
    EntryCheck, EntryWritten, check_entry, index_stat, prune_index, write_entry,
};
use crate::journal::read_journal;
use crate::testutil::{data_copy, dir_link, draft, tree_digest, tree_digest_all};
use europenny_facts::Unchecked;

/// `text` with the `source_sha256` of its path as it is now, the way a
/// session takes it with `index_stat` before reading; unchanged when the
/// path cannot be stamped (the refusal cases).
fn stamped(cfg: &IntakeConfig, text: &str) -> String {
    let Some(path) = text
        .lines()
        .find_map(|l| l.strip_prefix("path: "))
        .map(str::trim)
    else {
        return text.to_string();
    };
    let Ok(stamp) = index_stat(cfg, path) else {
        return text.to_string();
    };
    // A draft says how much was read; the tests that are not about it read
    // the file in full.
    let has_read = text.lines().any(|l| l.starts_with("read:"));
    let mut out = String::new();
    for line in text.split_inclusive('\n') {
        if line.starts_with("source_sha256:") {
            continue;
        }
        out.push_str(line);
        if line.starts_with("path: ") {
            out.push_str(&format!("source_sha256: {}\n", stamp.source_sha256));
            if !has_read {
                out.push_str("read: {extent: full, deadlines: checked}\n");
            }
        }
    }
    // An update names the entry as it is now.
    let idx = index(cfg);
    let mut entries = idx.entries().iter();
    let now = entries.find(|e| e.path.to_lowercase() == path.to_lowercase());
    match now.and_then(|e| e.entry_revision.clone()) {
        Some(r) => out.replacen(
            "source_sha256:",
            &format!("entry_revision: {r}\nsource_sha256:"),
            1,
        ),
        None => out,
    }
}

/// Write a draft stamped now.
fn write(cfg: &IntakeConfig, text: &str) -> Result<EntryWritten, IntakeError> {
    write_entry(cfg, &stamped(cfg, text))
}

/// Check a draft stamped now.
fn check_now(cfg: &IntakeConfig, text: &str) -> Result<EntryCheck, IntakeError> {
    check_entry(cfg, &stamped(cfg, text))
}

const LEDGER: &str = "auto/CAR-LEDGER.md";
const LEDGER_ENTRY: &str = "_europenny/index/auto/CAR-LEDGER.md.md";

fn cfg(root: &Path) -> IntakeConfig {
    IntakeConfig::new(root)
}

fn index(cfg: &IntakeConfig) -> IndexBase {
    IndexBase::load(&cfg.data_dir, &Config::default()).unwrap()
}

fn state_of(cfg: &IntakeConfig, path: &str, verify: bool) -> IndexState {
    let scope = IndexScope::load(cfg).unwrap();
    let cov = coverage(cfg, &scope, &index(cfg), verify).unwrap();
    cov.files
        .iter()
        .find(|f| f.path == path)
        .unwrap_or_else(|| panic!("{path} not in scope"))
        .state
}

/// Set a file's modification time, `secs` from now.
fn touch(p: &Path, secs: i64) {
    let t = if secs >= 0 {
        SystemTime::now() + Duration::from_secs(secs.unsigned_abs())
    } else {
        SystemTime::now() - Duration::from_secs(secs.unsigned_abs())
    };
    set_time(p, t);
}

fn set_time(p: &Path, t: SystemTime) {
    let f = std::fs::File::options().write(true).open(p).unwrap();
    f.set_modified(t).unwrap();
}

/// Rename a folder to a spelling that differs only in case, in two steps
/// so it works on case-insensitive file systems too.
fn rename_case(from: &Path, to: &Path) {
    let mid = from.with_file_name("case-rename-step");
    std::fs::rename(from, &mid).unwrap();
    std::fs::rename(&mid, to).unwrap();
}

#[test]
fn the_fixture_folder_has_known_counts_and_one_orphan() {
    let tmp = data_copy();
    let cfg = cfg(tmp.path());
    let todo = index_todo(&cfg, &TodoOptions::default()).unwrap();
    // auto: the ledger and two offers; wohnen: the notes; and the open items.
    // Sheets folders, the inbox and the hidden folder are not in scope.
    assert_eq!(todo.total.files, 5, "{}", todo.render_text());
    assert_eq!(todo.total.unindexed, 5);
    assert!(!todo.scope.configured);
    assert!(todo.scope.roots.contains(&"auto".to_string()));
    assert!(
        !todo
            .scope
            .roots
            .iter()
            .any(|r| r == "eingang" || r.starts_with(['.', '_']))
    );
    assert_eq!(todo.orphans.len(), 1);
    assert_eq!(todo.orphans[0].path, "wohnen/ALT.md");
    assert!(todo.not_covered.is_empty(), "{:?}", todo.not_covered);
    let text = todo.render_text();
    assert!(
        text.starts_with("index: 0 of 5 files described, 0 stale, 1 orphans"),
        "{text}"
    );
    assert!(text.contains("auto/recherche/ (unindexed)"), "{text}");
    assert!(text.contains("CAR-LEDGER.md |"), "{text}");
    assert!(text.contains("--verify reads every indexed file"), "{text}");
    // One root, a limit.
    let todo = index_todo(
        &cfg,
        &TodoOptions {
            root: Some("auto"),
            limit: 2,
            verify: false,
            report_only: false,
        },
    )
    .unwrap();
    assert_eq!(todo.total.files, 3);
    assert_eq!(todo.next.iter().map(|g| g.files.len()).sum::<usize>(), 2);
    assert_eq!(todo.more, 1);
    assert_eq!(todo.per_root.len(), 1);
    assert!(
        index_todo(
            &cfg,
            &TodoOptions {
                root: Some("eingang"),
                ..TodoOptions::default()
            }
        )
        .is_err()
    );
    let json = serde_json::to_value(&todo).unwrap();
    assert_eq!(json["total"]["files"], 3);
    assert_eq!(json["next"][0]["state"], "unindexed");
    assert_eq!(json["not_covered"], serde_json::json!([]));
}

#[test]
fn write_then_a_change_marks_the_entry_stale_and_a_touch_heals() {
    let tmp = data_copy();
    let root = tmp.path();
    let cfg = cfg(root);
    // The draft as a session sends it: with the stamp taken before reading.
    let text = stamped(&cfg, &draft("index-car-ledger.md"));
    let check = check_now(&cfg, &text).unwrap();
    assert!(check.can_write(), "{}", check.render_text());
    assert_eq!(check.location.as_deref(), Some(LEDGER_ENTRY));
    assert!(!check.replaces);
    // A check writes nothing.
    assert!(!root.join(LEDGER_ENTRY).exists());

    let before = std::fs::read(root.join(LEDGER)).unwrap();
    let out = write(&cfg, &text).unwrap();
    assert!(!out.replaced);
    assert_eq!(out.size, before.len() as u64);
    assert_eq!(out.sha256, europenny_facts::sha256_hex(&before));
    assert!(out.modified.is_some());
    // The described file is untouched.
    assert_eq!(std::fs::read(root.join(LEDGER)).unwrap(), before);
    let written = std::fs::read_to_string(root.join(LEDGER_ENTRY)).unwrap();
    assert!(written.starts_with(text.split("---\nSynthetic").next().unwrap()));
    assert!(written.contains(&format!("sha256: {}\n", out.sha256)));
    assert!(written.contains(&format!("modified: {}\n", out.modified.clone().unwrap())));
    assert!(written.contains(&format!("indexed: {}\n", out.indexed)));
    assert!(written.ends_with("Synthetic entry draft.\n"));
    // No temporary file is left, and the run log has a line.
    let leftovers: Vec<_> = std::fs::read_dir(root.join("_europenny/index/auto"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(leftovers, ["CAR-LEDGER.md.md"]);
    let log = read_journal(root).unwrap();
    let line = log.entries.last().unwrap();
    assert_eq!(line.op, "index_write");
    assert_eq!(line.ids, [LEDGER]);
    assert_eq!(line.paths, [LEDGER_ENTRY]);
    assert_eq!(state_of(&cfg, LEDGER, false), IndexState::Indexed);

    // Touched (a copy, an unpacked archive, a git checkout), content the
    // same, time older or newer: hashed, still indexed, and todo refreshes
    // the stamp so the next run needs no hash.
    for secs in [-3600, 3600] {
        touch(&root.join(LEDGER), secs);
        let scope = IndexScope::load(&cfg).unwrap();
        let cov = coverage(&cfg, &scope, &index(&cfg), false).unwrap();
        assert_eq!(cov.unchanged_by_hash, [LEDGER]);
        assert_eq!(state_of(&cfg, LEDGER, false), IndexState::Indexed);
        // Report only: nothing written, no lock taken, and no file read:
        // the touched file counts as changed by size or time.
        let digest = tree_digest_all(root);
        let report = index_todo(
            &cfg,
            &TodoOptions {
                report_only: true,
                ..TodoOptions::default()
            },
        )
        .unwrap();
        assert_eq!(tree_digest_all(root), digest);
        assert!(report.report_only && report.restamped.is_empty());
        assert!(report.not_restamped.is_empty());
        assert_eq!(report.changed_by_stamp, [LEDGER]);
        assert_eq!(report.total.stale, 1);
        assert!(
            report
                .headline()
                .contains(", 1 stale (1 changed by size or time, not read), "),
            "{}",
            report.headline()
        );
        assert!(
            report
                .render_text()
                .contains("changed since indexing by size or time; not read (report only)"),
            "{}",
            report.render_text()
        );
        assert!(
            report
                .render_text()
                .contains("(by size and time only; no file read)")
        );
        // With verify it reads, and the stamps still stay as they are.
        let verified = index_todo(
            &cfg,
            &TodoOptions {
                report_only: true,
                verify: true,
                ..TodoOptions::default()
            },
        )
        .unwrap();
        assert_eq!(tree_digest_all(root), digest);
        assert_eq!(verified.not_restamped, [LEDGER]);
        assert!(verified.changed_by_stamp.is_empty() && verified.total.stale == 0);
        let todo = index_todo(&cfg, &TodoOptions::default()).unwrap();
        assert!(!todo.report_only && todo.not_restamped.is_empty());
        assert!(todo.changed_by_stamp.is_empty());
        assert_eq!(todo.total, verified.total);
        assert_eq!(todo.restamped, [LEDGER], "{}", todo.render_text());
        assert!(todo.render_text().contains("time stamps refreshed"));
        let cov = coverage(&cfg, &scope, &index(&cfg), false).unwrap();
        assert!(cov.unchanged_by_hash.is_empty());
        assert_eq!(
            read_journal(root).unwrap().entries.last().unwrap().op,
            "index_restamp"
        );
    }
    // The described file is still untouched by all this.
    assert_eq!(std::fs::read(root.join(LEDGER)).unwrap(), before);

    // Same size, other content, and the very time stamped: only --verify
    // can find it.
    let stamped = index(&cfg).get(LEDGER).unwrap().modified.unwrap();
    let mut changed = before.clone();
    changed[2] = if changed[2] == b'X' { b'Y' } else { b'X' };
    std::fs::write(root.join(LEDGER), &changed).unwrap();
    set_time(&root.join(LEDGER), SystemTime::from(stamped));
    assert_eq!(state_of(&cfg, LEDGER, false), IndexState::Indexed);
    assert_eq!(state_of(&cfg, LEDGER, true), IndexState::Stale);
    // The same change at any other time: hashed, stale.
    touch(&root.join(LEDGER), -7200);
    assert_eq!(state_of(&cfg, LEDGER, false), IndexState::Stale);

    // A real edit: stale either way, and listed first by todo.
    std::fs::write(
        root.join(LEDGER),
        [before.as_slice(), b"- one more line\n"].concat(),
    )
    .unwrap();
    assert_eq!(state_of(&cfg, LEDGER, false), IndexState::Stale);
    let todo = index_todo(&cfg, &TodoOptions::default()).unwrap();
    assert_eq!(todo.total.stale, 1);
    assert!(todo.restamped.is_empty());
    assert_eq!(todo.next[0].state, IndexState::Stale);
    assert_eq!(todo.next[0].files[0].path, LEDGER);
    assert_eq!(todo.stale_entries, [LEDGER]);

    // Refreshing replaces the entry and clears the mark.
    let again = write(&cfg, &text).unwrap();
    assert!(again.replaced);
    assert_eq!(state_of(&cfg, LEDGER, false), IndexState::Indexed);
    assert!(check_now(&cfg, &text).unwrap().replaces);
}

#[test]
fn a_folder_entry_covers_its_files_by_their_listing() {
    let tmp = data_copy();
    let root = tmp.path();
    let cfg = cfg(root);
    let out = write(&cfg, &draft("index-recherche.md")).unwrap();
    assert_eq!(out.covered_files, Some(2));
    assert!(
        root.join("_europenny/index/auto/recherche/_folder.md")
            .is_file()
    );
    let todo = index_todo(&cfg, &TodoOptions::default()).unwrap();
    assert_eq!(todo.total.covered, 2, "{}", todo.render_text());
    assert_eq!(todo.total.with_entry(), 2);
    assert_eq!(
        state_of(&cfg, "auto/recherche/angebot-a.txt", false),
        IndexState::Covered
    );
    // A new file in the folder changes the listing: the folder entry is stale.
    let new = root.join("auto/recherche/angebot-c.txt");
    std::fs::write(&new, "Synthetic offer C.\n").unwrap();
    assert_eq!(
        state_of(&cfg, "auto/recherche/angebot-a.txt", false),
        IndexState::Stale
    );
    assert_eq!(
        state_of(&cfg, "auto/recherche/angebot-c.txt", true),
        IndexState::Stale
    );
    let todo = index_todo(&cfg, &TodoOptions::default()).unwrap();
    assert_eq!(todo.stale_entries, ["auto/recherche/"]);
    // Refreshed, it covers three.
    assert_eq!(
        write(&cfg, &draft("index-recherche.md"))
            .unwrap()
            .covered_files,
        Some(3)
    );
    assert_eq!(
        state_of(&cfg, "auto/recherche/angebot-a.txt", false),
        IndexState::Covered
    );
    // A covered file modified at another time, same size: stale by time.
    touch(&root.join("auto/recherche/angebot-b.txt"), -3600);
    assert_eq!(
        state_of(&cfg, "auto/recherche/angebot-a.txt", false),
        IndexState::Stale
    );
    write(&cfg, &draft("index-recherche.md")).unwrap();
    // Removing one makes it stale again.
    std::fs::remove_file(&new).unwrap();
    assert_eq!(
        state_of(&cfg, "auto/recherche/angebot-a.txt", false),
        IndexState::Stale
    );
    // A skip folder entry counts its files as skipped.
    let skip = draft("index-recherche.md").replace(
        "generated_by: synthetic draft\n",
        "skip: generated offers, superseded by the contract\n",
    );
    write(&cfg, &skip).unwrap();
    assert_eq!(
        state_of(&cfg, "auto/recherche/angebot-b.txt", false),
        IndexState::Skipped
    );
}

/// The per-entry check I2 uses for a card: no walk of the data folder.
#[test]
fn single_entries_are_checked_on_their_own() {
    let tmp = data_copy();
    let root = tmp.path();
    let cfg = cfg(root);
    write(&cfg, &draft("index-car-ledger.md")).unwrap();
    write(&cfg, &draft("index-recherche.md")).unwrap();
    let idx = index(&cfg);
    let checker = EntryChecker::new(&cfg).unwrap();
    let ledger = idx.get(LEDGER).unwrap();
    let folder = idx.get("auto/recherche/").unwrap();
    let same = EntryChecker::with_base(&cfg, &cfg.load_base().unwrap()).unwrap();
    assert_eq!(same.state(&idx, ledger), EntryState::Unchanged);
    assert_eq!(same.state(&idx, folder), EntryState::Unchanged);
    assert_eq!(checker.state(&idx, ledger), EntryState::Unchanged);
    assert_eq!(checker.state(&idx, folder), EntryState::Unchanged);
    assert_eq!(ledger.issue, None);
    // Touched only: still unchanged.
    touch(&root.join(LEDGER), -3600);
    assert_eq!(checker.state(&idx, ledger), EntryState::Unchanged);
    std::fs::write(root.join(LEDGER), "rewritten\n").unwrap();
    assert_eq!(checker.state(&idx, ledger), EntryState::Changed);
    std::fs::write(root.join("auto/recherche/angebot-d.txt"), "d\n").unwrap();
    assert_eq!(checker.state(&idx, folder), EntryState::Changed);
    std::fs::remove_file(root.join(LEDGER)).unwrap();
    assert_eq!(checker.state(&idx, ledger), EntryState::Gone);
    // Out of scope once the roots leave auto out.
    std::fs::write(
        root.join("_europenny/europenny.toml"),
        "[index]\nroots = [\"wohnen\"]\n",
    )
    .unwrap();
    let checker = EntryChecker::new(&cfg).unwrap();
    assert_eq!(checker.state(&idx, folder), EntryState::OutOfScope);
    let scope = IndexScope::load(&cfg).unwrap();
    let cov = coverage(&cfg, &scope, &idx, false).unwrap();
    assert_eq!(cov.out_of_scope, ["auto/recherche/"]);
}

/// A path that is now of the other kind is unchecked, not changed.
#[test]
fn the_other_kind_is_unchecked_not_changed() {
    let tmp = data_copy();
    let root = tmp.path();
    let cfg = cfg(root);
    write(&cfg, &draft("index-car-ledger.md")).unwrap();
    write(&cfg, &draft("index-recherche.md")).unwrap();
    let idx = index(&cfg);
    std::fs::remove_file(root.join(LEDGER)).unwrap();
    std::fs::create_dir(root.join(LEDGER)).unwrap();
    let checker = EntryChecker::new(&cfg).unwrap();
    assert_eq!(
        checker.state(&idx, idx.get(LEDGER).unwrap()),
        EntryState::Unchecked(Unchecked::NotAFile)
    );
    let recherche = root.join("auto/recherche");
    std::fs::remove_dir_all(&recherche).unwrap();
    std::fs::write(&recherche, "now a file\n").unwrap();
    assert_eq!(
        checker.state(&idx, idx.get("auto/recherche/").unwrap()),
        EntryState::Unchecked(Unchecked::NotAFolder)
    );
    assert_eq!(
        EntryState::Unchecked(Unchecked::NotAFile).as_str(),
        "unchecked"
    );
}

/// A file behind a linked folder on its path is never checked through the
/// link: the walk does not enter links, and neither does the check.
#[test]
fn a_link_anywhere_on_the_path_leaves_the_entry_unchecked() {
    let tmp = data_copy();
    let root = tmp.path();
    let cfg = cfg(root);
    write_entry(&cfg, &draft("index-car-ledger.md")).unwrap();
    let idx = index(&cfg);
    // The top folder `auto` becomes a link to a real folder with the same
    // content, inside the test's temporary folder.
    let real = tmp.path().join("auto-real");
    std::fs::rename(root.join("auto"), &real).unwrap();
    if !dir_link(&root.join("auto"), &real) {
        eprintln!("no folder link can be made here; skipped");
        return;
    }
    assert!(
        crate::safety::is_link(&root.join("auto")),
        "the link was made"
    );
    assert!(
        root.join(LEDGER).is_file(),
        "the file is reachable through it"
    );
    let checker = EntryChecker::new(&cfg).unwrap();
    assert_eq!(
        checker.state(&idx, idx.get(LEDGER).unwrap()),
        EntryState::Unchecked(Unchecked::BehindLink)
    );
    // The walk agrees: the link is not observable, and the headline says so.
    let todo = index_todo(
        &cfg,
        &TodoOptions {
            report_only: true,
            ..TodoOptions::default()
        },
    )
    .unwrap();
    assert!(
        todo.headline().contains("not observable ("),
        "{}",
        todo.headline()
    );
}

/// The fingerprint changes with any name, size or time below the roots,
/// and with the index; reading changes nothing.
#[test]
fn the_coverage_fingerprint_is_cheap_and_moves_with_the_files() {
    let tmp = data_copy();
    let root = tmp.path();
    let cfg = cfg(root);
    let a = coverage_fingerprint(&cfg).unwrap();
    let digest = tree_digest_all(root);
    assert_eq!(coverage_fingerprint(&cfg).unwrap(), a);
    assert_eq!(tree_digest_all(root), digest);
    touch(&root.join(LEDGER), -7200);
    let b = coverage_fingerprint(&cfg).unwrap();
    assert_ne!(a, b);
    write_entry(&cfg, &draft("index-car-ledger.md")).unwrap();
    assert_ne!(coverage_fingerprint(&cfg).unwrap(), b);
}

/// The fingerprint looks where the walk looks, and nowhere else: not into
/// hidden or excluded folders, nor into a folder in no root, except its
/// sheets, which name filed originals.
#[test]
fn the_coverage_fingerprint_skips_what_the_index_never_enters() {
    let tmp = data_copy();
    let root = tmp.path();
    let put = |rel: &str| {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, rel).unwrap();
    };
    put("_europenny/europenny.toml");
    std::fs::write(
        root.join("_europenny/europenny.toml"),
        "[index]\nroots = [\"auto\"]\nexclude = [\"auto/build\"]\n",
    )
    .unwrap();
    for rel in [
        ".git/objects/a",
        "auto/.cache/a",
        "auto/build/x/a",
        "elsewhere/x/a",
        "elsewhere/akten/a.md",
        "auto/papers/a",
    ] {
        put(rel);
    }
    let cfg = cfg(root);
    let mut last = coverage_fingerprint(&cfg).unwrap();
    for (rel, seen) in [
        (".git/objects/b", false),
        ("auto/.cache/b", false),
        ("auto/build/x/b", false),
        ("elsewhere/x/b", false),
        ("elsewhere/akten/b.md", true),
        ("auto/papers/b", true),
        ("top.pdf", true),
    ] {
        put(rel);
        let now = coverage_fingerprint(&cfg).unwrap();
        assert_eq!(now != last, seen, "{rel}");
        last = now;
    }
}

/// Every refused draft leaves the folder exactly as it was.
#[test]
fn refusals_change_nothing() {
    let tmp = data_copy();
    let root = tmp.path();
    let cfg = cfg(root);
    let good = draft("index-car-ledger.md");
    let with_path = |p: &str| good.replace("path: auto/CAR-LEDGER.md", &format!("path: {p}"));
    std::fs::write(root.join("auto/desktop.ini"), "[x]\n").unwrap();
    let before = tree_digest(root);
    // Over 16 KB.
    let big = format!("{good}{}", "x".repeat(MAX_ENTRY_BYTES));
    let cases: Vec<(String, &str)> = vec![
        (
            with_path("eingang/2026-11-28-fitness-brief.jpg"),
            "out_of_scope",
        ),
        (
            with_path("auto/akten/2026-03-20-beispiel-leasing-bestaetigung.md"),
            "fact_layer",
        ),
        (with_path("../outside.md"), ""),
        (with_path("C:/Windows/win.ini"), ""),
        (with_path("_europenny/journal.jsonl"), "out_of_scope"),
        (
            with_path(".hidden/akten/2026-01-01-beispiel-ignored.md"),
            "out_of_scope",
        ),
        (with_path("auto/desktop.ini"), "out_of_scope"),
        (with_path("auto/missing.md"), "missing"),
        (with_path("auto/car-ledger.md"), "spelling"),
        (with_path("auto/recherche"), "not_a_file"),
        (with_path("auto/CAR-LEDGER.md/"), "not_a_folder"),
        (
            good.replace(
                "generated_by: synthetic draft\n",
                "sha256: 00\nsize: 1\nmodified: 2026-01-01T00:00:00Z\n",
            ),
            "stamp_given",
        ),
        (good.replace("kind: ledger\n", ""), ""),
        (big, ""),
    ];
    for (text, code) in &cases {
        let check = check_now(&cfg, text).unwrap();
        assert!(!check.can_write(), "{text}");
        assert_eq!(check.exit_code(), 2);
        if !code.is_empty() {
            assert!(
                check.problems.iter().any(|p| p.code == *code),
                "{code}: {}",
                check.render_text()
            );
        }
        match write(&cfg, text) {
            Err(IntakeError::Refused(r)) => assert!(!r.is_empty()),
            other => panic!("{other:?}"),
        }
    }
    // The limits.
    let mut many = good.replace("deadlines:\n", "");
    let facts: String = (0..61)
        .map(|i| format!("  - {{key: k{i}, value: {i}, level: user}}\n"))
        .collect();
    many = many.replace("facts:\n", &format!("facts:\n{facts}"));
    let check = check_now(&cfg, &many).unwrap();
    assert!(
        check.blocking().iter().any(|b| b.contains("at most 60")),
        "{}",
        check.render_text()
    );
    assert!(write(&cfg, &many).is_err());
    assert_eq!(tree_digest(root), before);
}

#[test]
fn a_taken_location_and_a_failed_rename_are_refused_cleanly() {
    let tmp = data_copy();
    let root = tmp.path();
    let cfg = cfg(root);
    let text = draft("index-car-ledger.md");
    std::fs::create_dir_all(root.join("_europenny/index/auto")).unwrap();
    // A folder where the entry file belongs.
    std::fs::create_dir_all(root.join(LEDGER_ENTRY)).unwrap();
    let check = check_now(&cfg, &text).unwrap();
    assert!(
        check.problems.iter().any(|p| p.code == "location_taken"),
        "{}",
        check.render_text()
    );
    std::fs::remove_dir(root.join(LEDGER_ENTRY)).unwrap();
    // An entry of another file at the location.
    std::fs::write(
        root.join(LEDGER_ENTRY),
        "---\npath: auto/OTHER.md\nkind: note\ntitle: t\nsummary: s\n---\n",
    )
    .unwrap();
    let check = check_now(&cfg, &text).unwrap();
    assert!(check.problems.iter().any(|p| p.code == "location_taken"));
    // An entry of the same file spelled in another case is replaced.
    std::fs::write(
        root.join(LEDGER_ENTRY),
        "---\npath: Auto/CAR-LEDGER.md\nkind: note\ntitle: t\nsummary: s\n---\n",
    )
    .unwrap();
    let check = check_now(&cfg, &text).unwrap();
    assert!(
        check.can_write() && check.replaces,
        "{}",
        check.render_text()
    );
    // An unreadable entry there is not overwritten blindly.
    std::fs::write(root.join(LEDGER_ENTRY), [0xff, 0xfe, 0x00, 0x80]).unwrap();
    let check = check_now(&cfg, &text).unwrap();
    assert!(
        check
            .problems
            .iter()
            .any(|p| p.code == "location_unreadable"),
        "{}",
        check.render_text()
    );
    std::fs::remove_file(root.join(LEDGER_ENTRY)).unwrap();
    // The rename fails: no entry and no temporary file are left.
    crate::write::faults::set(Some("index-rename"));
    let r = write(&cfg, &text);
    crate::write::faults::set(None);
    assert!(r.is_err());
    assert!(!root.join(LEDGER_ENTRY).exists());
    let names: Vec<String> = std::fs::read_dir(root.join("_europenny/index/auto"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(names.is_empty(), "{names:?}");
    // A second writer waits for the lock and is refused cleanly.
    let held = crate::lock::WriteLock::acquire(root, None).unwrap();
    let busy = crate::lock::WriteLock::acquire_within(root, None, Duration::ZERO);
    assert!(busy.is_err());
    drop(held);
    assert!(write(&cfg, &text).is_ok());
}

/// The person renames `auto` to `Auto`: the next write renames the index
/// folder too, so every entry below it keeps describing its file.
#[test]
fn a_folder_renamed_in_case_moves_its_index_folder() {
    let tmp = data_copy();
    let root = tmp.path();
    let cfg = cfg(root);
    write(&cfg, &draft("index-car-ledger.md")).unwrap();
    write(&cfg, &draft("index-recherche.md")).unwrap();
    rename_case(&root.join("auto"), &root.join("Auto"));
    let text = draft("index-car-ledger.md").replace("auto/CAR-LEDGER.md", "Auto/CAR-LEDGER.md");
    let check = check_now(&cfg, &text).unwrap();
    assert!(check.can_write(), "{}", check.render_text());
    let out = write(&cfg, &text).unwrap();
    assert!(out.replaced, "{}", out.render_text());
    assert_eq!(out.renamed.len(), 1, "{:?}", out.renamed);
    assert!(out.renamed[0].contains("auto -> Auto"), "{:?}", out.renamed);
    let names: Vec<String> = std::fs::read_dir(root.join("_europenny/index"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(names.contains(&"Auto".to_string()), "{names:?}");
    assert!(!names.contains(&"auto".to_string()), "{names:?}");
    let idx = index(&cfg);
    assert!(idx.get("Auto/CAR-LEDGER.md").is_some());
    // The folder entry below moved with it: a warning, not an error, until
    // it is written again.
    let folder = idx.get("Auto/recherche/").unwrap();
    assert_eq!(folder.issue, Some(Severity::Warning));
    assert!(
        idx.issues().iter().all(|f| f.severity != Severity::Error),
        "{:?}",
        idx.issues()
    );
    assert_eq!(
        state_of(&cfg, "Auto/CAR-LEDGER.md", false),
        IndexState::Indexed
    );
    // A second write changes nothing more.
    assert!(write(&cfg, &text).unwrap().renamed.is_empty());
}

/// Prune only reports: orphans and leftovers are listed, nothing is
/// deleted, with or without the file coming back.
#[test]
fn prune_only_reports_orphans_and_leftovers() {
    let tmp = data_copy();
    let root = tmp.path();
    let cfg = cfg(root);
    write(&cfg, &draft("index-car-ledger.md")).unwrap();
    let leftover = root.join("_europenny/index/auto/.CAR-LEDGER.md.md.europenny-tmp");
    std::fs::write(&leftover, "partial").unwrap();
    let before = tree_digest(root);
    let dry = prune_index(&cfg).unwrap();
    assert_eq!(dry.orphans.len(), 1);
    assert_eq!(dry.leftovers.len(), 1);
    assert_eq!(dry.exit_code(), 0);
    let text = dry.render_text();
    assert!(text.contains("nothing is deleted"), "{text}");
    assert!(!text.contains("--apply"), "{text}");
    assert_eq!(tree_digest(root), before);
    let todo = index_todo(&cfg, &TodoOptions::default()).unwrap();
    assert_eq!(todo.leftovers.len(), 1);
    assert!(todo.render_text().contains("leftover temporary files"));

    // The ledger goes away too: now it is an orphan as well, and stays.
    std::fs::remove_file(root.join(LEDGER)).unwrap();
    let out = prune_index(&cfg).unwrap();
    let mut orphans: Vec<&str> = out.orphans.iter().map(|o| o.location.as_str()).collect();
    orphans.sort_unstable();
    assert_eq!(orphans, [LEDGER_ENTRY, "_europenny/index/wohnen/ALT.md.md"]);
    assert!(root.join(LEDGER_ENTRY).is_file());
    assert!(leftover.is_file());
    // Its entry is shown as gone, one at a time too.
    let idx = index(&cfg);
    let checker = EntryChecker::new(&cfg).unwrap();
    assert_eq!(
        checker.state(&idx, idx.get(LEDGER).unwrap()),
        EntryState::Gone
    );
    assert_ne!(
        read_journal(root).unwrap().entries.last().unwrap().op,
        "index_prune"
    );
}

/// A moved or offline folder turns every entry below it into an orphan:
/// prune names the folder and deletes nothing.
#[test]
fn prune_names_a_missing_folder_and_keeps_its_entries() {
    let tmp = data_copy();
    let root = tmp.path();
    let cfg = cfg(root);
    // 25 synthetic entries of files in a folder that is gone.
    let dir = root.join("_europenny/index/reisen");
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..25 {
        std::fs::write(
            dir.join(format!("plan-{i}.md.md")),
            format!("---\npath: reisen/plan-{i}.md\nkind: note\ntitle: t\nsummary: s\n---\n"),
        )
        .unwrap();
    }
    let before = tree_digest(root);
    let dry = prune_index(&cfg).unwrap();
    assert_eq!(dry.orphans.len(), 26);
    assert_eq!(dry.missing_folders, ["reisen/ (25 entries)"]);
    assert!(dry.render_text().contains("folders that are gone"));
    assert_eq!(tree_digest(root), before);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 25);
}

/// `_europenny`, the index, or a folder inside it as a link: prune and
/// write refuse, and nothing in the link's target changes.
#[test]
fn links_in_the_index_path_are_refused() {
    for linked in ["_europenny", "index", "inner"] {
        let tmp = data_copy();
        let root = tmp.path();
        let cfg = cfg(root);
        let outside = tempfile::tempdir().unwrap();
        // The link target holds what looks like an orphan entry.
        let target = outside.path().join("t");
        let (link, entry_dir) = match linked {
            "_europenny" => {
                std::fs::remove_dir_all(root.join("_europenny")).unwrap();
                (root.join("_europenny"), target.join("index").join("notes"))
            }
            "index" => {
                std::fs::remove_dir_all(root.join("_europenny/index")).unwrap();
                (root.join("_europenny/index"), target.join("notes"))
            }
            _ => (root.join("_europenny/index/auto"), target.clone()),
        };
        std::fs::create_dir_all(&entry_dir).unwrap();
        let victim = entry_dir.join("gone.md.md");
        std::fs::write(
            &victim,
            "---\npath: notes/gone.md\nkind: note\ntitle: t\nsummary: s\n---\n",
        )
        .unwrap();
        if !dir_link(&link, &target) {
            if cfg!(windows) {
                panic!("a junction must be possible on Windows");
            }
            continue;
        }
        let digest = tree_digest(outside.path());
        if linked == "inner" {
            // A link inside the index: not followed, a warning; a write
            // below it is refused.
            let idx = index(&cfg);
            assert!(idx.issues().iter().any(|f| f.message.contains("link")));
            assert!(prune_index(&cfg).is_ok());
            let w = write(&cfg, &draft("index-car-ledger.md"));
            assert!(matches!(w, Err(IntakeError::Refused(_))), "{w:?}");
        } else {
            let idx = index(&cfg);
            assert!(idx.files().is_empty());
            assert!(idx.issues()[0].message.contains("link"));
            let p = prune_index(&cfg);
            assert!(matches!(p, Err(IntakeError::Refused(_))), "{p:?}");
            let w = write(&cfg, &draft("index-car-ledger.md"));
            assert!(matches!(w, Err(IntakeError::Refused(_))), "{w:?}");
        }
        assert!(victim.is_file(), "{linked}");
        assert_eq!(tree_digest(outside.path()), digest, "{linked}");
    }
}

#[test]
fn configured_roots_and_excludes() {
    let tmp = data_copy();
    let root = tmp.path();
    let cfg = cfg(root);
    let toml = root.join("_europenny/europenny.toml");
    std::fs::write(
        &toml,
        "[index]\nroots = [\"auto\"]\nexclude = [\"auto/recherche/**\"]\n",
    )
    .unwrap();
    let scope = IndexScope::load(&cfg).unwrap();
    assert!(scope.configured);
    assert_eq!(scope.roots, ["auto"]);
    let todo = index_todo(&cfg, &TodoOptions::default()).unwrap();
    // The ledger and the open items file.
    assert_eq!(todo.total.files, 2, "{}", todo.render_text());
    // The other top-level folders are outside the roots, and named.
    let outside = todo
        .not_covered
        .iter()
        .find(|g| g.reason == "outside_roots")
        .unwrap();
    assert!(
        outside.paths.contains(&"wohnen/".to_string()),
        "{outside:?}"
    );
    let check = check_now(&cfg, &draft("index-recherche.md")).unwrap();
    assert!(check.problems.iter().any(|p| p.code == "out_of_scope"));
    for bad in [
        "[index]\nroots = [\"../x\"]\n",
        "[index]\nroots = [\"eingang\"]\n",
        "[index]\nexclude = [\"/abs/**\"]\n",
        "[index]\nrots = [\"auto\"]\n",
        "[index\n",
        "[index]\nroots = [\"reisen\"]\n",
    ] {
        std::fs::write(&toml, bad).unwrap();
        assert!(
            matches!(IndexScope::load(&cfg), Err(IntakeError::Refused(_))),
            "{bad}"
        );
    }
    // A root in the wrong case names the spelling on disk.
    std::fs::write(&toml, "[index]\nroots = [\"Auto\"]\n").unwrap();
    match IndexScope::load(&cfg) {
        Err(IntakeError::Refused(r)) => {
            assert!(r[0].contains("spelled `auto` on disk"), "{r:?}");
        }
        other => panic!("{other:?}"),
    }
    // Other tables of the file are left to their readers.
    std::fs::write(&toml, "[intake]\nmax_files = 10\n").unwrap();
    assert!(!IndexScope::load(&cfg).unwrap().configured);
}

/// What the walk cannot see is named; clutter and filed originals are not
/// in the counts.
#[test]
fn gaps_clutter_and_filed_originals_are_reported() {
    let tmp = data_copy();
    let root = tmp.path();
    let cfg = cfg(root);
    std::fs::write(root.join("liesmich.txt"), "top level\n").unwrap();
    std::fs::create_dir_all(root.join("_privat")).unwrap();
    for clutter in [
        "desktop.ini",
        "Thumbs.db",
        "~$Vertrag.docx",
        "x.tmp",
        "y.crdownload",
    ] {
        std::fs::write(root.join("auto").join(clutter), "x").unwrap();
    }
    // Nested deeper than the walk goes.
    let mut deep = root.join("wohnen");
    for _ in 0..33 {
        deep.push("d");
    }
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::write(deep.join("tief.txt"), "deep\n").unwrap();
    // A filed original outside a sheets folder.
    std::fs::write(root.join("auto/scan.pdf"), "%PDF synthetic\n").unwrap();
    let sheet = root.join("auto/akten/2026-03-02-beispiel-leasing-antrag.md");
    let text = std::fs::read_to_string(&sheet).unwrap().replace(
        "reviewed: 2026-03-03\n",
        &format!(
            "reviewed: 2026-03-03\noriginals:\n  - {{file: auto/scan.pdf, sha256: {}}}\n",
            "a".repeat(64)
        ),
    );
    std::fs::write(&sheet, text).unwrap();
    // A link inside a root, and an entry of a file reached only through it.
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("fremd.txt"), "x").unwrap();
    let linked = dir_link(&root.join("auto/verlinkt"), outside.path());
    assert!(
        linked || !cfg!(windows),
        "a junction must be possible on Windows"
    );
    if linked {
        std::fs::create_dir_all(root.join("_europenny/index/auto/verlinkt")).unwrap();
        std::fs::write(
            root.join("_europenny/index/auto/verlinkt/fremd.txt.md"),
            "---\npath: auto/verlinkt/fremd.txt\nkind: note\ntitle: t\nsummary: s\n---\n",
        )
        .unwrap();
    }
    let todo = index_todo(&cfg, &TodoOptions::default()).unwrap();
    let text = todo.render_text();
    // The counts are those of the plain fixture.
    assert_eq!(todo.total.files, 5, "{text}");
    assert_eq!(todo.filed_originals, 1, "{text}");
    assert!(
        text.contains("1 filed originals, covered by their sheets"),
        "{text}"
    );
    let gap = |r: &str| {
        todo.not_covered
            .iter()
            .find(|g| g.reason == r)
            .unwrap_or_else(|| panic!("{r}: {text}"))
            .clone()
    };
    assert_eq!(gap("top_level_file").paths, ["liesmich.txt"]);
    assert_eq!(gap("outside_roots").paths, ["_privat/"]);
    assert_eq!(gap("too_deep").count, 1);
    if linked {
        assert_eq!(gap("link").paths, ["auto/verlinkt"]);
        assert_eq!(gap("unreached_entry").paths, ["auto/verlinkt/fremd.txt"]);
    }
    assert!(text.contains("not covered ("), "{text}");
    assert!(
        text.contains("files at the top of the data folder"),
        "{text}"
    );
    let json = serde_json::to_value(&todo).unwrap();
    assert!(json["not_covered"].as_array().unwrap().len() >= 3);
    assert_eq!(json["filed_originals"], 1);
    // The filed original is refused as an entry.
    let check = check_now(
        &cfg,
        &draft("index-car-ledger.md").replace("auto/CAR-LEDGER.md", "auto/scan.pdf"),
    )
    .unwrap();
    assert!(check.problems.iter().any(|p| p.code == "fact_layer"));
}

/// A folder deep below a root that is moved or not synced: the report
/// names the topmost folder that is gone.
#[test]
fn prune_names_missing_folders_at_any_depth() {
    let tmp = data_copy();
    let root = tmp.path();
    let cfg = cfg(root);
    let dir = root.join("_europenny/index/wohnen/alt/2025");
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..5 {
        std::fs::write(
            dir.join(format!("beleg-{i}.pdf.md")),
            format!("---\npath: wohnen/alt/2025/beleg-{i}.pdf\nkind: invoice\ntitle: t\nsummary: s\n---\n"),
        )
        .unwrap();
    }
    let dry = prune_index(&cfg).unwrap();
    assert_eq!(dry.orphans.len(), 6);
    assert_eq!(dry.missing_folders, ["wohnen/alt/ (5 entries)"]);
    assert!(dry.render_text().contains("folders that are gone"));
    assert!(dir.join("beleg-0.pdf.md").is_file());
}

/// A change in the same second as the write, same size and time: hashed,
/// so it is found without --verify. And a restamp rechecks the hash under
/// the lock: a file changed since the check keeps its entry as it was.
#[test]
fn same_second_changes_and_stale_restamps_are_caught() {
    let tmp = data_copy();
    let root = tmp.path();
    let cfg = cfg(root);
    // The file written just now: its time is within seconds of the write.
    let original = std::fs::read(root.join(LEDGER)).unwrap();
    std::fs::write(root.join(LEDGER), &original).unwrap();
    write(&cfg, &draft("index-car-ledger.md")).unwrap();
    let e = index(&cfg).get(LEDGER).unwrap().clone();
    let (m, i) = (e.modified.unwrap(), e.indexed.unwrap());
    assert!((m - i).num_seconds().abs() <= 2, "{m} {i}");
    let mut bytes = std::fs::read(root.join(LEDGER)).unwrap();
    bytes[2] = if bytes[2] == b'X' { b'Y' } else { b'X' };
    std::fs::write(root.join(LEDGER), &bytes).unwrap();
    set_time(&root.join(LEDGER), SystemTime::from(m));
    assert_eq!(state_of(&cfg, LEDGER, false), IndexState::Stale);

    // A restamp prepared for content that has changed since.
    let entry_before = std::fs::read(root.join(LEDGER_ENTRY)).unwrap();
    let meta = std::fs::metadata(root.join(LEDGER)).unwrap();
    let lock = crate::lock::WriteLock::acquire(root, None).unwrap();
    let (done, problems) = crate::index_write::restamp_entries(
        &lock,
        root,
        &cfg,
        &[crate::index_scope::Restamp {
            location: LEDGER_ENTRY.to_string(),
            path: LEDGER.to_string(),
            sha256: e.sha256.clone().unwrap(),
            size: meta.len(),
            modified: meta.modified().ok().map(crate::index_scope::stamp_time),
        }],
    );
    drop(lock);
    assert!(done.is_empty());
    assert!(problems[0].contains("changed meanwhile"), "{problems:?}");
    assert_eq!(
        std::fs::read(root.join(LEDGER_ENTRY)).unwrap(),
        entry_before
    );
}

/// A synthetic one-file draft with an amount and a deadline.
fn note_draft(p: &str) -> String {
    format!(
        "---\npath: {p}\nkind: note\ntitle: Model\nsummary: EUR 500\ndeadlines:\n  - {{ date: 2027-01-03, what: due }}\n---\n"
    )
}

/// A bare data folder inside the test's temporary folder, with room
/// beside it for files outside the data folder.
fn bare() -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path().join("data");
    std::fs::create_dir_all(r.join("a")).unwrap();
    crate::testutil::used(&r);
    (tmp, r)
}

/// Reviewer probe: a refused draft rewrote a paper hard-linked to the
/// lock's holder file, and a write appended to a paper hard-linked to the
/// run log. Now a refused draft takes no lock, and neither file is ever
/// written in place.
#[test]
fn index_writes_never_reach_a_hard_linked_paper() {
    let (tmp, r) = bare();
    let cfg = cfg(&r);
    std::fs::create_dir_all(r.join("_europenny")).unwrap();
    let paper = tmp.path().join("paper");
    std::fs::write(&paper, "SYNTHETIC PAPER").unwrap();
    std::fs::hard_link(&paper, r.join(crate::lock::HOLDER_FILE)).unwrap();
    assert!(write(&cfg, "malformed").is_err());
    assert!(!r.join(crate::lock::LOCK_FILE).exists());
    std::fs::write(r.join("a/doc"), "Model").unwrap();
    write(&cfg, &note_draft("a/doc")).unwrap();
    let log = tmp.path().join("log-paper");
    std::fs::write(&log, "SYNTHETIC PAPER").unwrap();
    std::fs::remove_file(r.join(crate::journal::JOURNAL_FILE)).unwrap();
    std::fs::hard_link(&log, r.join(crate::journal::JOURNAL_FILE)).unwrap();
    write(&cfg, &note_draft("a/doc")).unwrap();
    assert_eq!(std::fs::read_to_string(&paper).unwrap(), "SYNTHETIC PAPER");
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "SYNTHETIC PAPER");
}

/// Reviewer probe: a plain-text file at the entry location was replaced.
/// Only a file that loads as the entry of the same path is.
#[test]
fn a_file_that_is_not_the_entry_is_never_replaced() {
    let (_tmp, r) = bare();
    let cfg = cfg(&r);
    std::fs::write(r.join("a/invoice"), "EUR 500 due 2027-01-03").unwrap();
    let ent = r.join("_europenny/index/a/invoice.md");
    std::fs::create_dir_all(ent.parent().unwrap()).unwrap();
    for text in [
        "user's notes, no YAML",
        "---\nkind: note\n---\nno path",
        "---\npath: a/other\nkind: note\ntitle: t\nsummary: s\n---\n",
    ] {
        std::fs::write(&ent, text).unwrap();
        let c = check_now(&cfg, &note_draft("a/invoice")).unwrap();
        assert!(!c.can_write(), "{text}");
        let w = write(&cfg, &note_draft("a/invoice"));
        assert!(matches!(w, Err(IntakeError::Refused(_))), "{w:?}");
        assert_eq!(std::fs::read_to_string(&ent).unwrap(), text);
    }
    // The entry of the same path is replaced.
    std::fs::remove_file(&ent).unwrap();
    write(&cfg, &note_draft("a/invoice")).unwrap();
    assert!(write(&cfg, &note_draft("a/invoice")).unwrap().replaced);
}

/// Reviewer probe: an entry drafted from one version of a file was
/// stamped with another and showed as indexed. The draft carries the
/// stamp taken before reading; check and write refuse another one, and a
/// draft without it is refused with the procedure.
#[test]
fn an_entry_of_another_version_is_refused() {
    let (_tmp, r) = bare();
    let cfg = cfg(&r);
    let src = r.join("a/invoice");
    std::fs::write(&src, "EUR 500 due 2027-01-03").unwrap();
    let read = stamped(&cfg, &note_draft("a/invoice"));
    assert!(check_entry(&cfg, &read).unwrap().can_write());
    std::fs::write(&src, "EUR 600 due 2026-12-19").unwrap();
    let c = check_entry(&cfg, &read).unwrap();
    assert!(
        c.blocking().iter().any(|m| m.contains("changed since")),
        "{:?}",
        c.blocking()
    );
    let w = write_entry(&cfg, &read);
    assert!(matches!(w, Err(IntakeError::Refused(_))), "{w:?}");
    assert!(index(&cfg).get("a/invoice").is_none());
    let bare_draft = check_entry(&cfg, &note_draft("a/invoice")).unwrap();
    assert!(
        bare_draft
            .blocking()
            .iter()
            .any(|m| m.contains("index_stat")),
        "{:?}",
        bare_draft.blocking()
    );
    let bad = read.replace("source_sha256: ", "source_sha256: x");
    assert!(!check_entry(&cfg, &bad).unwrap().can_write());
    // The stamp index_stat gives is the one the entry is written with, and
    // index_todo lists it per file.
    let stat = index_stat(&cfg, "a/invoice").unwrap();
    let todo = index_todo(&cfg, &TodoOptions::default()).unwrap();
    assert_eq!(
        todo.next[0].files[0].source_sha256.as_deref(),
        Some(stat.source_sha256.as_str())
    );
    write(&cfg, &note_draft("a/invoice")).unwrap();
    let e = index(&cfg).get("a/invoice").unwrap().clone();
    assert_eq!(e.sha256.as_deref(), Some(stat.source_sha256.as_str()));
    assert_eq!(e.source_sha256, e.sha256);
    assert!(stat.render_text().contains(&stat.source_sha256));
    assert!(index_stat(&cfg, "a/missing").is_err());
    assert!(index_stat(&cfg, "../a").is_err());
}

/// Reviewer probe: an entry without a hash counted as indexed.
#[test]
fn an_entry_without_a_hash_is_stale() {
    let (_tmp, r) = bare();
    let cfg = cfg(&r);
    std::fs::write(r.join("a/doc"), "Model").unwrap();
    write(&cfg, &note_draft("a/doc")).unwrap();
    let ent = r.join("_europenny/index/a/doc.md");
    let text = std::fs::read_to_string(&ent).unwrap();
    let without: String = text
        .lines()
        .filter(|l| !l.starts_with("sha256:"))
        .map(|l| format!("{l}\n"))
        .collect();
    std::fs::write(&ent, without).unwrap();
    assert_eq!(state_of(&cfg, "a/doc", false), IndexState::Stale);
    assert_eq!(state_of(&cfg, "a/doc", true), IndexState::Stale);
}

/// Reviewer probes: a plain file in the index counted as an orphan, and an
/// entry behind a linked folder was an orphan (and pruned). Neither is.
#[test]
fn only_a_confirmed_absence_makes_an_orphan() {
    let (tmp, r) = bare();
    let cfg = cfg(&r);
    std::fs::create_dir_all(r.join("_europenny/index/a")).unwrap();
    std::fs::write(r.join("_europenny/index/a/notes.md"), "plain text").unwrap();
    std::fs::create_dir_all(r.join("a/old")).unwrap();
    std::fs::write(r.join("a/old/doc"), "Model").unwrap();
    write(&cfg, &note_draft("a/old/doc")).unwrap();
    std::fs::rename(r.join("a/old"), tmp.path().join("saved")).unwrap();
    std::fs::create_dir(tmp.path().join("other")).unwrap();
    assert!(
        dir_link(&r.join("a/old"), &tmp.path().join("other")) || !cfg!(windows),
        "a junction must be possible on Windows"
    );
    if !r.join("a/old").exists() {
        return;
    }
    let p = prune_index(&cfg).unwrap();
    assert!(p.orphans.is_empty(), "{:?}", p.orphans);
    assert_eq!(p.unobservable.len(), 1);
    assert!(p.render_text().contains("cannot be observed"));
    let todo = index_todo(&cfg, &TodoOptions::default()).unwrap();
    assert!(todo.orphans.is_empty());
    assert!(
        todo.not_covered
            .iter()
            .any(|g| g.reason == "unreached_entry" && g.paths == ["a/old/doc"]),
        "{:?}",
        todo.not_covered
    );
    let idx = index(&cfg);
    let checker = EntryChecker::new(&cfg).unwrap();
    assert_eq!(
        // Behind a link it cannot be compared: unchecked, never gone or
        // changed (the reading side's rule, the safer one).
        checker.state(&idx, idx.get("a/old/doc").unwrap()),
        EntryState::Unchecked(Unchecked::BehindLink)
    );
    assert!(r.join("_europenny/index/a/old/doc.md").is_file());
    assert!(r.join("_europenny/index/a/notes.md").is_file());
}

/// Reviewer probe: an entry 33 folders deep was written but never read.
/// The check refuses it, and the deepest allowed one reads back.
#[test]
fn nesting_depth_is_counted_alike_by_write_and_read() {
    let (_tmp, r) = bare();
    let cfg = cfg(&r);
    let too_deep = format!("a/{}doc", "b/".repeat(32));
    let deepest = format!("a/{}doc", "b/".repeat(31));
    for p in [&too_deep, &deepest] {
        std::fs::create_dir_all(r.join(p).parent().unwrap()).unwrap();
        std::fs::write(r.join(p), "Model").unwrap();
    }
    assert!(matches!(
        write(&cfg, &note_draft(&too_deep)),
        Err(IntakeError::Refused(_))
    ));
    write(&cfg, &note_draft(&deepest)).unwrap();
    assert!(index(&cfg).get(&deepest).is_some());
    assert_eq!(state_of(&cfg, &deepest, false), IndexState::Indexed);
    let todo = index_todo(&cfg, &TodoOptions::default()).unwrap();
    assert!(
        todo.not_covered.iter().any(|g| g.reason == "too_deep"),
        "{:?}",
        todo.not_covered
    );
}

/// Reviewer probe: a stale folder entry with no stale file below it did
/// not show in the headline or the work list. And the folder stamp covers
/// every file below the folder: writing a child's entry keeps the folder
/// entry unchanged.
#[test]
fn a_stale_folder_entry_shows_even_without_a_stale_file() {
    let (_tmp, r) = bare();
    let cfg = cfg(&r);
    std::fs::write(r.join("a/1"), "Model").unwrap();
    std::fs::create_dir_all(r.join("a/deep")).unwrap();
    std::fs::write(r.join("a/deep/2"), "Model").unwrap();
    write(&cfg, &note_draft("a/")).unwrap();
    let folder_before = index(&cfg).get("a/").unwrap().sha256.clone();
    write(&cfg, &note_draft("a/1")).unwrap();
    write(&cfg, &note_draft("a/deep/")).unwrap();
    write(&cfg, &note_draft("a/deep/2")).unwrap();
    let todo = index_todo(&cfg, &TodoOptions::default()).unwrap();
    assert!(todo.stale_entries.is_empty(), "{:?}", todo.stale_entries);
    assert_eq!(index(&cfg).get("a/").unwrap().sha256, folder_before);
    // A file below changes: both its entry and the folder entry are stale.
    std::fs::write(r.join("a/1"), "Model 2").unwrap();
    touch(&r.join("a/1"), -120);
    let todo = index_todo(&cfg, &TodoOptions::default()).unwrap();
    assert_eq!(todo.stale_entries, ["a/1", "a/"]);
    assert_eq!(todo.stale_entries_without_files, ["a/"]);
    assert!(todo.headline().contains("2 stale"), "{}", todo.headline());
    let listed: Vec<&str> = todo
        .next
        .iter()
        .flat_map(|g| g.files.iter().map(|f| f.path.as_str()))
        .collect();
    assert!(listed.contains(&"a/"), "{listed:?}");
    assert!(todo.render_text().contains("folder entry"));
    // No file left at all: the folder entry still shows.
    std::fs::remove_dir_all(r.join("a/deep")).unwrap();
    std::fs::remove_file(r.join("a/1")).unwrap();
    let todo = index_todo(&cfg, &TodoOptions::default()).unwrap();
    assert_eq!(todo.total.files, 0);
    assert_eq!(todo.stale_entries_without_files, ["a/"]);
    assert!(todo.headline().contains("1 stale"), "{}", todo.headline());
    assert_eq!(todo.next[0].files[0].path, "a/");
}

/// Reviewer probe: 20 orphans in a folder that exists. Nothing deletes
/// them; they are listed.
#[test]
fn many_orphans_are_listed_and_kept() {
    let (_tmp, r) = bare();
    let cfg = cfg(&r);
    let dir = r.join("_europenny/index/a/other");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(r.join("a/other")).unwrap();
    for i in 0..20 {
        std::fs::write(
            dir.join(format!("{i}.md")),
            note_draft(&format!("a/other/{i}")),
        )
        .unwrap();
    }
    let before = tree_digest(&r);
    assert_eq!(prune_index(&cfg).unwrap().orphans.len(), 20);
    assert_eq!(tree_digest(&r), before);
}

/// Review: a foreign note at the entry location in another case was
/// renamed and overwritten. It is refused, kept and keeps its name; so is
/// a folder of the index in another case that holds a non-entry file.
#[test]
fn a_foreign_file_in_another_case_is_never_renamed_or_replaced() {
    let (_tmp, r) = bare();
    let cfg = cfg(&r);
    std::fs::write(r.join("a/notes.md"), "Model").unwrap();
    let dir = r.join("_europenny/index/a");
    std::fs::create_dir_all(&dir).unwrap();
    let foreign = dir.join("Notes.md.md");
    std::fs::write(&foreign, "the person's own note").unwrap();
    let c = check_now(&cfg, &note_draft("a/notes.md")).unwrap();
    assert!(!c.can_write());
    assert!(
        c.problems.iter().any(|p| p.code == "location_not_entry"),
        "{:?}",
        c.problems
    );
    let w = write(&cfg, &note_draft("a/notes.md"));
    assert!(matches!(w, Err(IntakeError::Refused(_))), "{w:?}");
    let names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["Notes.md.md"]);
    assert_eq!(
        std::fs::read_to_string(&foreign).unwrap(),
        "the person's own note"
    );

    // An index folder `B` in another case than the data folder `b`, with a
    // non-entry file in it: not renamed, nothing written.
    std::fs::create_dir_all(r.join("b")).unwrap();
    std::fs::write(r.join("b/x.md"), "Model").unwrap();
    let other = r.join("_europenny/index/B");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("todo.txt"), "mine").unwrap();
    let w = write(&cfg, &note_draft("b/x.md"));
    assert!(matches!(w, Err(IntakeError::Refused(_))), "{w:?}");
    let top: Vec<String> = std::fs::read_dir(r.join("_europenny/index"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(top.contains(&"B".to_string()), "{top:?}");
    assert_eq!(
        std::fs::read_to_string(other.join("todo.txt")).unwrap(),
        "mine"
    );
}

/// Review: `index todo` hashed every listed file whole. Only files up to
/// the size limit get a stamp there; a larger one is never read by it and
/// is told to take `index_stat`.
#[test]
fn todo_stamps_only_small_files() {
    let (_tmp, r) = bare();
    let cfg = cfg(&r);
    std::fs::write(r.join("a/small.txt"), "Model").unwrap();
    let big = vec![b'x'; (crate::index_scope::TODO_STAMP_MAX_BYTES + 1) as usize];
    std::fs::write(r.join("a/big.bin"), &big).unwrap();
    let todo = index_todo(&cfg, &TodoOptions::default()).unwrap();
    let stamp = |p: &str| {
        todo.next
            .iter()
            .flat_map(|g| g.files.iter())
            .find(|f| f.path == p)
            .unwrap()
            .source_sha256
            .clone()
    };
    assert_eq!(
        stamp("a/small.txt"),
        Some(index_stat(&cfg, "a/small.txt").unwrap().source_sha256)
    );
    assert_eq!(stamp("a/big.bin"), None);
    let text = todo.render_text();
    assert!(text.contains("none, take index_stat"), "{text}");
    assert!(
        text.contains("stamps only for files up to 256 KB"),
        "{text}"
    );
    // Report-only reads no file and gives no stamp at all.
    let ro = index_todo(
        &cfg,
        &TodoOptions {
            report_only: true,
            ..TodoOptions::default()
        },
    )
    .unwrap();
    assert!(
        ro.next
            .iter()
            .flat_map(|g| g.files.iter())
            .all(|f| f.source_sha256.is_none())
    );
    let text = ro.render_text();
    assert!(text.contains("report only: no stamps"), "{text}");
    assert!(!text.contains("| stamp"), "{text}");
}

/// Review: a folder on an entry's path that became a file made the entry
/// `gone` for the card, while `index todo` called it not reached. Both now
/// say it cannot be reached: unchecked with its own reason, not gone.
#[test]
fn a_file_where_a_folder_was_leaves_the_entry_unchecked() {
    let (_tmp, r) = bare();
    let cfg = cfg(&r);
    std::fs::create_dir_all(r.join("a/old")).unwrap();
    std::fs::write(r.join("a/old/doc"), "Model").unwrap();
    write(&cfg, &note_draft("a/old/doc")).unwrap();
    std::fs::remove_dir_all(r.join("a/old")).unwrap();
    std::fs::write(r.join("a/old"), "now a file").unwrap();
    let idx = index(&cfg);
    let checker = EntryChecker::new(&cfg).unwrap();
    assert_eq!(
        checker.state(&idx, idx.get("a/old/doc").unwrap()),
        EntryState::Unchecked(Unchecked::PathNotFolder)
    );
    let todo = index_todo(&cfg, &TodoOptions::default()).unwrap();
    assert!(todo.orphans.is_empty(), "{:?}", todo.orphans);
    assert!(r.join("_europenny/index/a/old/doc.md").is_file());
}

/// Acceptance (C1, principle 5): an entry says how much of its file was
/// read. Without `read` it is refused with the field spelled out; a
/// five-page PDF claimed `full` with `pages 1-3` is refused; an entry at
/// 30 deadlines must say whether the file holds more.
#[test]
fn an_entry_says_how_much_was_read() {
    let (_tmp, r) = bare();
    let cfg = cfg(&r);
    std::fs::write(r.join("a/fuenf.pdf"), crate::pdf::synthetic_pdf(5, false)).unwrap();

    let without = stamped(&cfg, &note_draft("a/fuenf.pdf"))
        .replace("read: {extent: full, deadlines: checked}\n", "");
    let c = check_entry(&cfg, &without).unwrap();
    let blocking = c.blocking().join("\n");
    assert!(
        blocking.contains("read: {extent: full | partial | pointer"),
        "{blocking}"
    );
    assert!(write_entry(&cfg, &without).is_err());

    let full = without.replace(
        "kind: note\n",
        "read: {extent: full, parts: \"pages 1-3\", deadlines: checked}\nkind: note\n",
    );
    let c = check_entry(&cfg, &full).unwrap();
    let blocking = c.blocking().join("\n");
    assert!(
        blocking.contains("names 3 of the source's 5 pages"),
        "{blocking}"
    );
    assert!(write_entry(&cfg, &full).is_err());
    assert!(!r.join("_europenny/index/a/fuenf.pdf.md").exists());

    let partial = full.replace("extent: full", "extent: partial");
    write_entry(&cfg, &partial).unwrap();
    let e = index(&cfg).get("a/fuenf.pdf").unwrap().clone();
    assert_eq!(e.coverage().extent, Some(europenny_facts::Extent::Partial));

    // Thirty deadlines: the limit; the entry must say whether more exist.
    let mut many = String::from("deadlines:\n");
    for i in 0..30 {
        many.push_str(&format!(
            "  - {{ date: 2027-02-{:02}, what: due {i} }}\n",
            i % 28 + 1
        ));
    }
    let at_limit = partial.replace("deadlines:\n  - { date: 2027-01-03, what: due }\n", &many);
    let at_limit = stamped(&cfg, &at_limit);
    let c = check_entry(&cfg, &at_limit).unwrap();
    let blocking = c.blocking().join("\n");
    assert!(blocking.contains("more: true"), "{blocking}");
    // A partial read of a file whose pages the tool counted cannot say
    // there is no more; more: true can be written.
    let said = at_limit.replace("deadlines: checked}", "deadlines: checked, more: false}");
    let c = check_entry(&cfg, &said).unwrap();
    assert!(
        c.blocking().join("\n").contains("read.more: false"),
        "{:?}",
        c.blocking()
    );
    let more = at_limit.replace("deadlines: checked}", "deadlines: checked, more: true}");
    let c = check_entry(&cfg, &more).unwrap();
    assert!(c.can_write(), "{:?}", c.blocking());
    // Read in full, more: false is the reader's statement and is taken.
    let all = at_limit.replace(
        "extent: partial, parts: \"pages 1-3\", deadlines: checked}",
        "extent: full, parts: \"pages 1-5\", deadlines: checked, more: false}",
    );
    let c = check_entry(&cfg, &all).unwrap();
    assert!(c.can_write(), "{:?}", c.blocking());
}

/// A folder entry counts as a pointer unless it says otherwise, and its
/// deadlines never count as complete.
#[test]
fn a_folder_entry_is_a_pointer_by_default() {
    let (_tmp, r) = bare();
    let cfg = cfg(&r);
    std::fs::create_dir_all(r.join("a/dump")).unwrap();
    for i in 0..12 {
        std::fs::write(r.join(format!("a/dump/f{i}.txt")), format!("Model {i}")).unwrap();
    }
    let draft = "---\npath: a/dump/\nkind: research\ntitle: Dump\nsummary: twelve notes\nread: {extent: pointer, deadlines: not_checked}\n---\n";
    write(&cfg, draft).unwrap();
    let e = index(&cfg).get("a/dump/").unwrap().clone();
    let c = e.coverage();
    assert_eq!(c.extent, Some(europenny_facts::Extent::Pointer));
    assert_eq!(
        c.deadline_gap(e.is_folder()),
        Some(europenny_facts::DeadlineGap::Pointer)
    );
}

/// Review C1: an entry written before reading was recorded is listed in
/// its own bucket of `index todo`; nothing rewrites it.
#[test]
fn entries_without_a_reading_record_are_listed_not_rewritten() {
    let (_tmp, r) = bare();
    let cfg = cfg(&r);
    std::fs::write(r.join("a/alt.txt"), "Model 1").unwrap();
    std::fs::write(r.join("a/neu.txt"), "Model 2").unwrap();
    // A file modified within NEAR_SECS of its entry's write is hashed and,
    // unchanged, restamped once with a new `indexed` time (after that its
    // time lies well before the stamp). Written in the same second as the
    // entry, whether that one restamp changed the text depended on the
    // clock crossing a second. An hour back, the stamps alone decide and
    // nothing is restamped.
    touch(&r.join("a/alt.txt"), -3600);
    touch(&r.join("a/neu.txt"), -3600);
    write_entry(&cfg, &stamped(&cfg, &note_draft("a/alt.txt"))).unwrap();
    write_entry(&cfg, &stamped(&cfg, &note_draft("a/neu.txt"))).unwrap();
    let old = r.join("_europenny/index/a/alt.txt.md");
    let text: String = std::fs::read_to_string(&old)
        .unwrap()
        .lines()
        .filter(|l| !l.starts_with("read:"))
        .map(|l| format!("{l}\n"))
        .collect();
    assert!(!text.contains("read:"), "{text}");
    std::fs::write(&old, &text).unwrap();
    let todo = index_todo(&cfg, &TodoOptions::default()).unwrap();
    assert_eq!(todo.not_recorded, ["a/alt.txt"]);
    assert!(todo.restamped.is_empty(), "{:?}", todo.restamped);
    let shown = todo.render_text();
    assert!(
        shown.contains(
            "no reading record: 1 entries; refresh with index_write (stat, read, write)\n  a/alt.txt\n"
        ),
        "{shown}"
    );
    assert_eq!(std::fs::read_to_string(&old).unwrap(), text);
}

/// Another europenny's own folder below a root: not listed, not stamped, not
/// written, and an entry an earlier version wrote for it is not loaded, is
/// named by todo and by every check, and stays on disk.
#[test]
fn the_own_folder_of_another_store_is_never_indexed() {
    for name in ["_europenny", "_Europenny"] {
        let tmp = data_copy();
        let root = tmp.path();
        let raw = format!("auto/papers/{name}/sessions/raw");
        std::fs::create_dir_all(root.join(&raw)).unwrap();
        std::fs::write(root.join(&raw).join("old.jsonl"), "SECRET").unwrap();
        std::fs::write(root.join("auto/papers/plan.md"), "plan").unwrap();
        let open = format!("auto/papers/{name}/OPEN-ITEMS.md");
        std::fs::write(root.join(&open), "x").unwrap();
        let c = cfg(root);
        let secret = format!("{raw}/old.jsonl");
        let opts = TodoOptions {
            limit: 500,
            ..TodoOptions::default()
        };
        let todo = index_todo(&c, &opts).unwrap();
        let listed = format!("{:?}", todo.next);
        assert!(listed.contains("plan.md"), "{listed}");
        assert!(
            !listed.contains("old.jsonl") && !listed.contains("papers/_"),
            "{listed}"
        );
        assert!(
            todo.not_covered
                .iter()
                .any(|g| g.reason == "own_folder" && g.paths == [format!("auto/papers/{name}/")]),
            "{:?}",
            todo.not_covered
        );
        // A folder above it is stamped without what lies in it.
        assert_eq!(index_stat(&c, "auto/papers/").unwrap().files, Some(1));
        let entry = |p: &str| {
            format!(
                "---\npath: {p}\nsource_sha256: {}\nread: {{extent: full, deadlines: checked}}\nkind: note\ntitle: t\nsummary: SECRET words\n---\n",
                europenny_facts::sha256_hex(b"SECRET")
            )
        };
        for p in [secret.clone(), open, format!("auto/papers/{name}/")] {
            assert!(index_stat(&c, &p).is_err(), "{p}");
            let check = check_entry(&c, &entry(&p)).unwrap();
            assert!(!check.can_write(), "{p}");
            assert!(write_entry(&c, &entry(&p)).is_err(), "{p}");
        }
        assert!(index_stat(&c, "_europenny/OPEN-ITEMS.md").is_ok());

        let old = format!("_europenny/index/{secret}.md");
        std::fs::create_dir_all(root.join(&old).parent().unwrap()).unwrap();
        std::fs::write(root.join(&old), entry(&secret)).unwrap();
        let idx = index(&c);
        assert!(idx.get(&secret).is_none());
        assert!(!idx.entries().iter().any(|e| e.summary.contains("SECRET")));
        let todo = index_todo(&c, &opts).unwrap();
        assert!(
            todo.problems
                .iter()
                .any(|f| f.path.as_deref() == Some(old.as_str()) && f.message.contains("remove")),
            "{:?}",
            todo.problems
        );
        let check = check_now(
            &c,
            "---\npath: auto/papers/plan.md\nkind: note\ntitle: t\nsummary: s\n---\n",
        )
        .unwrap();
        assert!(check.can_write(), "{:?}", check.blocking());
        assert!(
            check.render_text().contains(&old),
            "{}",
            check.render_text()
        );
        assert!(root.join(&old).is_file());
    }
}

/// A draft for a path that has an entry changes that entry: what it does
/// not name stays, the check and the run log say what went, the file on
/// disk is an ordinary entry.
#[test]
fn a_second_draft_updates_the_entry_and_loses_nothing_silently() {
    let tmp = data_copy();
    let root = tmp.path();
    let cfg = cfg(root);
    write(&cfg, &draft("index-car-ledger.md")).unwrap();
    std::fs::write(root.join(LEDGER), "31000 km\n").unwrap();
    let small = "---
path: auto/CAR-LEDGER.md
facts:
  - {key: odometer, value: 31000, unit: km, level: user, where: \"Mileage\"}
  - {key: fuel_card, value: K-1, level: user}
drop: [{date: 2027-03-01, what: Service due, why: done in the workshop}]
---
";
    let c = check_now(&cfg, small).unwrap();
    assert!(c.replaces && c.can_write(), "{}", c.render_text());
    let text = c.render_text();
    assert!(
        text.starts_with(
            "entry for auto/CAR-LEDGER.md (updates the existing entry)
kept 1 fact, 0 deadlines
replaced odometer: 23400 km -> 31000 km
new fuel_card: K-1 (level: user)
dropped 2027-03-01 \"Service due\": action: Book the workshop - done in the workshop
result: can be written; 0 warnings
"
        ),
        "{text}"
    );
    let w = write(&cfg, small).unwrap();
    assert!(w.replaced && w.render_text().contains("kept 1 fact"));
    let stored = std::fs::read_to_string(root.join(LEDGER_ENTRY)).unwrap();
    assert!(stored.contains(
        "  - {key: monthly_rate, value: 512.40, unit: EUR, level: user, where: \"Rates\"}\n"
    ));
    assert!(stored.contains("title: Car ledger\n") && !stored.contains("drop"));
    let idx = index(&cfg);
    let e = idx.get(LEDGER).unwrap();
    assert_eq!((e.facts.len(), e.deadlines.len()), (3, 0));
    assert_eq!(state_of(&cfg, LEDGER, true), IndexState::Indexed);
    let log = read_journal(root).unwrap();
    let detail = log.entries.last().unwrap().detail.clone().unwrap();
    for part in [
        "updated entry of auto/CAR-LEDGER.md",
        "kept 1 fact, 0 deadlines",
        "replaced odometer: 23400 km -> 31000 km",
        "dropped 2027-03-01 \"Service due\": action: Book the workshop - done in the workshop",
    ] {
        assert!(detail.contains(part), "{part}: {detail}");
    }
    assert!(!detail.contains("fuel_card"), "{detail}");
    // A drop of what is not there leaves the entry alone.
    let again = write(&cfg, small).unwrap_err().to_string();
    assert!(again.contains("does not hold"), "{again}");
    assert_eq!(
        std::fs::read_to_string(root.join(LEDGER_ENTRY)).unwrap(),
        stored
    );
    // An entry over the limits of one draft goes on growing.
    for from in [0, 60] {
        let facts: String = (from..from + 60)
            .map(|i| format!("  - {{key: k{i}, value: {i}, level: user}}\n"))
            .collect();
        let more = format!(
            "---\npath: {LEDGER}\nread: {{extent: full, deadlines: checked, more: false}}\nfacts:\n{facts}---\n"
        );
        write(&cfg, &more).unwrap();
    }
    let idx = index(&cfg);
    assert_eq!(idx.get(LEDGER).unwrap().facts.len(), 123);
    assert!(idx.issues().is_empty(), "{:?}", idx.issues());
}

/// Two sessions read the same entry. One corrects a fact; what the other
/// drafted from its older reading does not undo that, though the file is
/// the same. The draft of a new entry names nothing more than before.
#[test]
fn an_update_made_from_an_older_entry_is_refused() {
    let tmp = data_copy();
    let root = tmp.path();
    let cfg = cfg(root);
    let first = write(&cfg, &draft("index-car-ledger.md")).unwrap();
    let sha = index_stat(&cfg, LEDGER).unwrap().source_sha256;
    let read = index(&cfg).get(LEDGER).unwrap().entry_revision.clone();
    let read = read.unwrap();
    assert_eq!(first.entry_revision, read);
    let update = |revision: Option<&str>, rest: &str| {
        let revision = revision.map_or(String::new(), |r| format!("entry_revision: {r}\n"));
        format!(
            "---\npath: {LEDGER}\nsource_sha256: {sha}\n{revision}read: {{extent: full, deadlines: checked}}\n{rest}---\n"
        )
    };
    let odometer = |km: u32| {
        format!("facts: [{{key: odometer, value: {km}, unit: km, level: user, where: Mileage}}]\n")
    };
    let code = |text: &str| {
        let c = check_entry(&cfg, text).unwrap();
        c.problems.iter().map(|p| p.code).collect::<Vec<_>>()
    };
    let stored = || std::fs::read_to_string(root.join(LEDGER_ENTRY)).unwrap();

    let mine = update(Some(&read), &odometer(24300));
    assert!(code(&mine).is_empty());
    let w = write_entry(&cfg, &mine).unwrap();
    let corrected = stored();
    assert!(corrected.contains("24300") && !corrected.contains("entry_revision"));

    // The other one, from what it read before.
    let theirs = update(Some(&read), &odometer(23400));
    assert_eq!(code(&theirs), ["entry_changed"]);
    let why = write_entry(&cfg, &theirs).unwrap_err().to_string();
    assert!(
        why.contains("read the entry") && why.contains("take the `entry_revision`"),
        "{why}"
    );
    // Without saying what it was made from: the same.
    let unnamed = update(None, &odometer(23400));
    assert_eq!(code(&unnamed), ["entry_unnamed"]);
    let why = write_entry(&cfg, &unnamed).unwrap_err().to_string();
    assert!(why.contains("take the `entry_revision`"), "{why}");
    // Neither the refusals nor the check hand out the value: it comes with
    // the entry, so nobody passes by copying it.
    for draft in [&theirs, &unnamed] {
        let c = check_entry(&cfg, draft).unwrap();
        let said = [
            c.render_text(),
            serde_json::to_string(&c).unwrap(),
            write_entry(&cfg, draft).unwrap_err().to_string(),
        ];
        for s in said {
            assert!(!s.contains(&w.entry_revision), "{s}");
        }
        assert_eq!(c.entry.unwrap().entry_revision, None);
    }
    assert_eq!(stored(), corrected);

    // The first one sent again undoes nothing and is no error.
    let again = write_entry(&cfg, &mine).unwrap();
    assert_eq!(again.entry_revision, w.entry_revision);
    // What a write answers serves the next draft; a touched file does not
    // change it.
    touch(&root.join(LEDGER), -7200);
    let todo = index_todo(&cfg, &TodoOptions::default()).unwrap();
    assert_eq!(todo.restamped, [LEDGER]);
    write_entry(&cfg, &update(Some(&w.entry_revision), &odometer(24400))).unwrap();
    assert!(stored().contains("24400"));
    // Sent again once another changed the entry, it would undo that.
    assert_eq!(code(&mine), ["entry_changed"]);
}

/// The first draft of a path sent twice is no error, one of another session
/// is an update, and there is no revision to name where no entry is.
#[test]
fn a_new_entry_needs_no_revision() {
    let tmp = data_copy();
    let root = tmp.path();
    let cfg = cfg(root);
    let first = stamped(&cfg, &draft("index-car-ledger.md"));
    assert!(!first.contains("entry_revision"));
    let named = first.replace("read:", "entry_revision: e1-0\nread:");
    let c = check_entry(&cfg, &named).unwrap();
    assert!(c.problems.iter().any(|p| p.code == "no_entry"));
    write_entry(&cfg, &first).unwrap();
    assert!(write_entry(&cfg, &first).unwrap().replaced);
    let other = first.replace("23400", "11");
    let why = write_entry(&cfg, &other).unwrap_err().to_string();
    assert!(why.contains("this path has an entry"), "{why}");
}

/// Only the person's own session replaces a whole entry; a path without an
/// entry has nothing to drop.
#[test]
fn a_whole_replacement_needs_the_person() {
    let tmp = data_copy();
    let root = tmp.path();
    let alone = cfg(root);
    let person = cfg(root).with_person_present(true);
    let other = "---
path: auto/CAR-LEDGER.md
new_document: the ledger of another car
kind: ledger
title: Van ledger
summary: Synthetic.
subjects: [van-1]
---
";
    let code = |c: &EntryCheck| c.problems.iter().map(|p| p.code).collect::<Vec<_>>();
    for text in [
        other,
        &other.replace(
            "new_document: the ledger of another car",
            "drop: [{key: a, why: b}]",
        ),
    ] {
        let c = check_now(&person, text).unwrap();
        assert!(
            !c.can_write() && code(&c).contains(&"no_entry"),
            "{:?}",
            code(&c)
        );
    }
    write(&alone, &draft("index-car-ledger.md")).unwrap();
    let before = std::fs::read(root.join(LEDGER_ENTRY)).unwrap();
    let c = check_now(&alone, other).unwrap();
    assert!(code(&c).contains(&"person_only"), "{:?}", code(&c));
    assert!(write(&alone, other).is_err());
    assert_eq!(std::fs::read(root.join(LEDGER_ENTRY)).unwrap(), before);
    write(&person, other).unwrap();
    let idx = index(&person);
    let e = idx.get(LEDGER).unwrap();
    assert_eq!((e.title.as_str(), e.facts.len()), ("Van ledger", 0));
    let log = read_journal(root).unwrap();
    let detail = log.entries.last().unwrap().detail.clone().unwrap();
    assert!(
        detail.contains("dropped monthly_rate: 512.40 EUR") && detail.contains("another car"),
        "{detail}"
    );
}

/// The entry of a file whose folder was renamed in case is found under the
/// old spelling, so an update keeps its facts.
#[test]
fn an_update_after_a_case_rename_keeps_the_facts() {
    let tmp = data_copy();
    let root = tmp.path();
    let cfg = cfg(root);
    write(&cfg, &draft("index-car-ledger.md")).unwrap();
    rename_case(&root.join("auto"), &root.join("Auto"));
    let c = check_now(&cfg, "---\npath: Auto/CAR-LEDGER.md\n---\n").unwrap();
    assert!(c.can_write(), "{}", c.render_text());
    let u = c.update.unwrap();
    assert_eq!((u.kept_facts, u.kept_deadlines), (2, 1));
}
