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
use crate::index_write::{PruneOptions, check_entry, prune_index, write_entry};
use crate::journal::read_journal;
use crate::testutil::{data_copy, draft, tree_digest, tree_digest_all};
use europenny_facts::Unchecked;

fn apply() -> PruneOptions {
    PruneOptions {
        apply: true,
        expect: None,
    }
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

/// A folder link inside the test's temporary folder: a junction on
/// Windows, a symlink elsewhere. False where none can be made.
fn dir_link(link: &Path, target: &Path) -> bool {
    #[cfg(windows)]
    {
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link.to_string_lossy().replace('/', "\\"))
            .arg(target.to_string_lossy().replace('/', "\\"))
            .output()
            .is_ok_and(|o| o.status.success())
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (link, target);
        false
    }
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
        text.starts_with("index: 0 of 5 files covered, 0 stale, 1 orphans"),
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
    let text = draft("index-car-ledger.md");
    let check = check_entry(&cfg, &text).unwrap();
    assert!(check.can_write(), "{}", check.render_text());
    assert_eq!(check.location.as_deref(), Some(LEDGER_ENTRY));
    assert!(!check.replaces);
    // A check writes nothing.
    assert!(!root.join(LEDGER_ENTRY).exists());

    let before = std::fs::read(root.join(LEDGER)).unwrap();
    let out = write_entry(&cfg, &text).unwrap();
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
    let again = write_entry(&cfg, &text).unwrap();
    assert!(again.replaced);
    assert_eq!(state_of(&cfg, LEDGER, false), IndexState::Indexed);
    assert!(check_entry(&cfg, &text).unwrap().replaces);
}

#[test]
fn a_folder_entry_covers_its_files_by_their_listing() {
    let tmp = data_copy();
    let root = tmp.path();
    let cfg = cfg(root);
    let out = write_entry(&cfg, &draft("index-recherche.md")).unwrap();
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
        write_entry(&cfg, &draft("index-recherche.md"))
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
    write_entry(&cfg, &draft("index-recherche.md")).unwrap();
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
    write_entry(&cfg, &skip).unwrap();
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
    write_entry(&cfg, &draft("index-car-ledger.md")).unwrap();
    write_entry(&cfg, &draft("index-recherche.md")).unwrap();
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
    write_entry(&cfg, &draft("index-car-ledger.md")).unwrap();
    write_entry(&cfg, &draft("index-recherche.md")).unwrap();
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
    // Just under 16 KB: passes the parser, but not with the stamp lines.
    let pad = MAX_ENTRY_BYTES - 100 - good.len();
    let big = good.replace(
        "Synthetic entry draft.",
        &format!("Synthetic entry draft. {}", "x".repeat(pad)),
    );
    assert!(big.len() < MAX_ENTRY_BYTES);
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
        (big, "too_large"),
    ];
    for (text, code) in &cases {
        let check = check_entry(&cfg, text).unwrap();
        assert!(!check.can_write(), "{text}");
        assert_eq!(check.exit_code(), 2);
        if !code.is_empty() {
            assert!(
                check.problems.iter().any(|p| p.code == *code),
                "{code}: {}",
                check.render_text()
            );
        }
        match write_entry(&cfg, text) {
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
    let check = check_entry(&cfg, &many).unwrap();
    assert!(
        check.blocking().iter().any(|b| b.contains("at most 60")),
        "{}",
        check.render_text()
    );
    assert!(write_entry(&cfg, &many).is_err());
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
    let check = check_entry(&cfg, &text).unwrap();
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
    let check = check_entry(&cfg, &text).unwrap();
    assert!(check.problems.iter().any(|p| p.code == "location_taken"));
    // An entry of the same file spelled in another case is replaced.
    std::fs::write(
        root.join(LEDGER_ENTRY),
        "---\npath: Auto/CAR-LEDGER.md\nkind: note\ntitle: t\nsummary: s\n---\n",
    )
    .unwrap();
    let check = check_entry(&cfg, &text).unwrap();
    assert!(
        check.can_write() && check.replaces,
        "{}",
        check.render_text()
    );
    // An unreadable entry there is not overwritten blindly.
    std::fs::write(root.join(LEDGER_ENTRY), [0xff, 0xfe, 0x00, 0x80]).unwrap();
    let check = check_entry(&cfg, &text).unwrap();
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
    let r = write_entry(&cfg, &text);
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
    assert!(write_entry(&cfg, &text).is_ok());
}

/// The person renames `auto` to `Auto`: the next write renames the index
/// folder too, so every entry below it keeps describing its file.
#[test]
fn a_folder_renamed_in_case_moves_its_index_folder() {
    let tmp = data_copy();
    let root = tmp.path();
    let cfg = cfg(root);
    write_entry(&cfg, &draft("index-car-ledger.md")).unwrap();
    write_entry(&cfg, &draft("index-recherche.md")).unwrap();
    rename_case(&root.join("auto"), &root.join("Auto"));
    let text = draft("index-car-ledger.md").replace("auto/CAR-LEDGER.md", "Auto/CAR-LEDGER.md");
    let check = check_entry(&cfg, &text).unwrap();
    assert!(check.can_write(), "{}", check.render_text());
    let out = write_entry(&cfg, &text).unwrap();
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
    assert!(write_entry(&cfg, &text).unwrap().renamed.is_empty());
}

#[test]
fn prune_lists_by_default_and_removes_only_orphans_with_apply() {
    let tmp = data_copy();
    let root = tmp.path();
    let cfg = cfg(root);
    write_entry(&cfg, &draft("index-car-ledger.md")).unwrap();
    let leftover = root.join("_europenny/index/auto/.CAR-LEDGER.md.md.europenny-tmp");
    std::fs::write(&leftover, "partial").unwrap();
    let before = tree_digest(root);
    let dry = prune_index(&cfg, &PruneOptions::default()).unwrap();
    assert!(!dry.applied);
    assert_eq!(dry.orphans.len(), 1);
    assert_eq!(dry.leftovers.len(), 1);
    assert!(dry.guard.is_empty());
    assert!(
        dry.render_text().contains("--apply"),
        "{}",
        dry.render_text()
    );
    assert_eq!(tree_digest(root), before);
    let todo = index_todo(&cfg, &TodoOptions::default()).unwrap();
    assert_eq!(todo.leftovers.len(), 1);
    assert!(todo.render_text().contains("leftover temporary files"));

    // The ledger goes away too: now it is an orphan as well.
    std::fs::remove_file(root.join(LEDGER)).unwrap();
    // An expected count that does not match deletes nothing.
    let wrong = prune_index(
        &cfg,
        &PruneOptions {
            apply: true,
            expect: Some(5),
        },
    );
    assert!(matches!(wrong, Err(IntakeError::Refused(_))), "{wrong:?}");
    assert!(root.join(LEDGER_ENTRY).exists());
    let out = prune_index(&cfg, &apply()).unwrap();
    assert_eq!(out.exit_code(), 0, "{}", out.render_text());
    let mut removed = out.removed.clone();
    removed.sort();
    assert_eq!(
        removed,
        [
            "_europenny/index/auto/.CAR-LEDGER.md.md.europenny-tmp",
            LEDGER_ENTRY,
            "_europenny/index/wohnen/ALT.md.md"
        ]
    );
    // Emptied folders below the index go; the index folder stays.
    assert!(!root.join("_europenny/index/wohnen").exists());
    assert!(!root.join("_europenny/index/auto").exists());
    assert!(root.join("_europenny/index").is_dir());
    // Nothing outside the index changed.
    let after = tree_digest(root);
    for (k, v) in &before {
        if !k.starts_with("_europenny/index/") && k != LEDGER {
            assert_eq!(after.get(k), Some(v), "{k}");
        }
    }
    assert_eq!(
        read_journal(root).unwrap().entries.last().unwrap().op,
        "index_prune"
    );
    assert!(prune_index(&cfg, &apply()).unwrap().orphans.is_empty());
}

/// A moved or offline folder turns every entry below it into an orphan:
/// prune refuses unless the person names the count.
#[test]
fn prune_refuses_a_mass_deletion_without_the_expected_count() {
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
    let dry = prune_index(&cfg, &PruneOptions::default()).unwrap();
    assert_eq!(dry.orphans.len(), 26);
    assert_eq!(dry.guard.len(), 2, "{:?}", dry.guard);
    assert_eq!(dry.missing_folders, ["reisen/ (25 entries)"]);
    assert!(dry.render_text().contains("--apply --expect 26"));
    let before = tree_digest(root);
    match prune_index(&cfg, &apply()) {
        Err(IntakeError::Refused(r)) => {
            assert!(r.iter().any(|x| x.contains("`reisen/` is gone")), "{r:?}");
            assert!(r.iter().any(|x| x.contains("--expect 26")), "{r:?}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(tree_digest(root), before);
    let out = prune_index(
        &cfg,
        &PruneOptions {
            apply: true,
            expect: Some(26),
        },
    )
    .unwrap();
    assert_eq!(out.removed.len(), 26);
    assert!(!dir.exists());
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
            assert!(prune_index(&cfg, &apply()).is_ok());
            let w = write_entry(&cfg, &draft("index-car-ledger.md"));
            assert!(matches!(w, Err(IntakeError::Refused(_))), "{w:?}");
        } else {
            let idx = index(&cfg);
            assert!(idx.files().is_empty());
            assert!(idx.issues()[0].message.contains("link"));
            for opts in [PruneOptions::default(), apply()] {
                let p = prune_index(&cfg, &opts);
                assert!(matches!(p, Err(IntakeError::Refused(_))), "{p:?}");
            }
            let w = write_entry(&cfg, &draft("index-car-ledger.md"));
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
    let check = check_entry(&cfg, &draft("index-recherche.md")).unwrap();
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
    let check = check_entry(
        &cfg,
        &draft("index-car-ledger.md").replace("auto/CAR-LEDGER.md", "auto/scan.pdf"),
    )
    .unwrap();
    assert!(check.problems.iter().any(|p| p.code == "fact_layer"));
}

/// A folder deep below a root that is moved or not synced: five or more
/// entries below it need the expected count, and the dry run names it.
#[test]
fn prune_watches_missing_folders_at_any_depth() {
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
    let dry = prune_index(&cfg, &PruneOptions::default()).unwrap();
    assert_eq!(dry.orphans.len(), 6);
    assert_eq!(dry.missing_folders, ["wohnen/alt/ (5 entries)"]);
    assert_eq!(dry.guard.len(), 1, "{:?}", dry.guard);
    assert!(dry.render_text().contains("folders that are gone"));
    assert!(matches!(
        prune_index(&cfg, &apply()),
        Err(IntakeError::Refused(_))
    ));
    assert!(dir.join("beleg-0.pdf.md").is_file());
    let out = prune_index(
        &cfg,
        &PruneOptions {
            apply: true,
            expect: Some(6),
        },
    )
    .unwrap();
    assert_eq!(out.removed.len(), 6);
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
    write_entry(&cfg, &draft("index-car-ledger.md")).unwrap();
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
