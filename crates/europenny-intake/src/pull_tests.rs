//! Tests of the pull. Every path a test names lies in a temporary folder
//! the test created; refusals of other folders are tested on path strings
//! in `drop.rs`.

use super::*;
use crate::drop::{DropInitOptions, SystemDirs, drop_init};
use crate::testutil::{copy_tree, data_copy, tree_digest_all};
use crate::write::faults;
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// The config of a data folder, with no machine folders in the drop
/// folder rules (the test's temporary folders lie in AppData).
pub(crate) fn test_cfg(root: &Path) -> IntakeConfig {
    IntakeConfig::new(root).with_system_dirs(SystemDirs::none())
}

/// A data copy and a drop folder set up for it.
pub(crate) fn setup() -> (tempfile::TempDir, tempfile::TempDir, IntakeConfig) {
    let data = data_copy();
    let drop = crate::testutil::tempdir();
    let cfg = test_cfg(data.path());
    init(&cfg, drop.path());
    (data, drop, cfg)
}

/// Set `folder` up as a drop folder; its label.
pub(crate) fn init(cfg: &IntakeConfig, folder: &Path) -> String {
    drop_init(cfg, folder, &DropInitOptions::default())
        .unwrap()
        .label
}

/// Setup options with a label.
fn labelled(label: &str) -> DropInitOptions<'_> {
    DropInitOptions {
        label: Some(label),
        ..DropInitOptions::default()
    }
}

/// A file with content and a fixed modified time (2026-11-28 noon).
pub(crate) fn put(p: &Path, content: &[u8]) {
    put_at(p, content, local(2026, 11, 28));
}

fn local(y: i32, m: u32, d: u32) -> SystemTime {
    chrono::TimeZone::with_ymd_and_hms(&chrono::Local, y, m, d, 12, 0, 0)
        .single()
        .unwrap()
        .into()
}

fn put_at(p: &Path, content: &[u8], t: SystemTime) {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(p, content).unwrap();
    std::fs::File::options()
        .write(true)
        .open(p)
        .unwrap()
        .set_modified(t)
        .unwrap();
}

pub(crate) fn fast(drop: &Path) -> PullOptions {
    PullOptions {
        settle: Duration::ZERO,
        recheck: Duration::from_millis(50),
        ..PullOptions::new(drop)
    }
}

fn sha(b: &[u8]) -> String {
    europenny_facts::sha256_hex(b)
}

/// Set the hidden attribute (Windows; the path lies in the test's folder).
#[cfg(windows)]
fn hide(p: &Path) {
    let out = std::process::Command::new("attrib")
        .arg("+h")
        .arg(p.to_string_lossy().replace('/', "\\"))
        .output()
        .unwrap();
    assert!(out.status.success());
}

/// How often each hash is present in the drop folder and the data folder.
fn copies(root: &Path, drop: &Path, h: &str) -> (usize, usize, usize) {
    let data = tree_digest_all(root);
    let in_staging = data
        .iter()
        .filter(|(k, v)| k.contains(PULL_PREFIX) && v.as_str() == h)
        .count();
    let in_inbox = data
        .iter()
        .filter(|(k, v)| k.starts_with("eingang/") && !k.contains(PULL_PREFIX) && v.as_str() == h)
        .count();
    let in_drop = tree_digest_all(drop)
        .values()
        .filter(|v| v.as_str() == h)
        .count();
    (in_drop, in_inbox, in_staging)
}

fn pull_lines(root: &Path) -> Vec<JournalEntry> {
    crate::journal::read_journal(root)
        .unwrap()
        .entries
        .into_iter()
        .filter(|e| e.op == "pull")
        .collect()
}

#[test]
fn every_skip_rule_and_one_line_per_move() {
    let (data, drop, cfg) = setup();
    let d = drop.path();
    let label = load_drop_config(data.path()).unwrap().drops[0]
        .label
        .clone();
    for n in [
        "~$brief.pdf",
        ".hidden.pdf",
        "a.pdf.tmp",
        "b.pdf.part",
        "c.pdf.crdownload",
        "d.partial",
    ] {
        put(&d.join(n), b"x");
    }
    put(&d.join("leer.pdf"), b"");
    put(&d.join("tabelle.xlsx"), b"unsupported");
    put(&d.join("scan 1.pdf"), b"%PDF scan one");
    put(&d.join("seite.jpg"), b"jpeg page");
    // Subfolders are never entered.
    put(&d.join("sub/unten.pdf"), b"one level down");
    put(&d.join("sub/tiefer/x.pdf"), b"too deep");
    put(&d.join("big.pdf"), &vec![b'x'; 2 * 1024 * 1024]);
    let cfg = cfg.with_max_original_mb(1);
    let r = pull(&cfg, &fast(d)).unwrap();
    let counts: BTreeMap<SkipReason, usize> = r.skip_counts().into_iter().collect();
    assert_eq!(counts.get(&SkipReason::Temporary), Some(&6), "{r:?}");
    assert_eq!(counts.get(&SkipReason::Empty), Some(&1));
    assert_eq!(counts.get(&SkipReason::Unsupported), Some(&1));
    assert_eq!(counts.get(&SkipReason::TooLarge), Some(&1));
    assert_eq!(r.moved.len(), 2);
    let to: Vec<&str> = r.moved.iter().map(|m| m.to.as_str()).collect();
    assert_eq!(
        to,
        [
            "eingang/2026-11-28-scan 1.pdf",
            "eingang/2026-11-28-seite.jpg"
        ]
    );
    let root = data.path();
    assert_eq!(std::fs::read(root.join(to[0])).unwrap(), b"%PDF scan one");
    assert_eq!(r.moved[0].sha256, sha(b"%PDF scan one"));
    // Output paths are the configured folder's, without `\\?\`.
    assert_eq!(r.moved[0].from, shown(&d.join("scan 1.pdf")));
    assert!(!r.render_text().contains("//?/") && !r.render_text().contains(r"\\?\"));
    assert!(!d.join("scan 1.pdf").exists() && !d.join("seite.jpg").exists());
    // Everything skipped is still there; subfolders are not read; the
    // marker is never listed.
    for n in [
        "~$brief.pdf",
        "leer.pdf",
        "tabelle.xlsx",
        "sub/unten.pdf",
        "sub/tiefer/x.pdf",
        "big.pdf",
        "d.partial",
        DROP_MARKER,
    ] {
        assert!(d.join(n).exists(), "{n}");
    }
    assert!(!r.skipped.iter().any(|s| s.path.contains("europenny-drop")));
    let text = r.render_text();
    assert!(text.contains("2 moved, 0 duplicates, 9 skipped"), "{text}");
    assert!(text.contains(&format!("pulled from `{label}`")), "{text}");
    assert!(text.contains("1 unsupported"), "{text}");
    assert!(
        text.contains("moved ") && text.contains("-> eingang/2026-11-28-seite.jpg"),
        "{text}"
    );
    assert_eq!(r.exit_code(), 0);
    // No staging folder is left; the run log has one line, with the label
    // and the file name, never an absolute path.
    assert!(
        !names_in(&root.join("eingang"))
            .iter()
            .any(|n| n.starts_with(PULL_PREFIX))
    );
    let j = pull_lines(root);
    assert_eq!(j.len(), 1);
    assert_eq!(j[0].hashes[0], sha(b"%PDF scan one"));
    assert_eq!(
        j[0].paths[0],
        format!("{label}:scan 1.pdf -> eingang/2026-11-28-scan 1.pdf")
    );
    let raw = std::fs::read_to_string(root.join(crate::journal::JOURNAL_FILE)).unwrap();
    assert!(
        !raw.contains(&shown(d)) && !raw.contains(&shown(root)),
        "{raw}"
    );
    // A file modified just now waits for the next run (20 s).
    std::fs::write(d.join("neu.pdf"), b"fresh").unwrap();
    let r = pull(&cfg, &PullOptions::new(d)).unwrap();
    assert!(r.moved.is_empty());
    assert!(
        r.skipped
            .iter()
            .any(|s| s.path.ends_with("neu.pdf") && s.reason == SkipReason::Changing)
    );
    assert!(d.join("neu.pdf").exists());
}

#[cfg(windows)]
#[test]
fn hidden_and_system_files_stay() {
    let (_data, drop, cfg) = setup();
    let d = drop.path();
    put(&d.join("versteckt.pdf"), b"hidden by attribute");
    hide(&d.join("versteckt.pdf"));
    let r = pull(&cfg, &fast(d)).unwrap();
    assert!(r.moved.is_empty(), "{r:?}");
    assert_eq!(r.skipped[0].reason, SkipReason::Hidden);
    assert!(d.join("versteckt.pdf").exists());
}

#[test]
fn duplicates_are_moved_aside_or_left() {
    let (data, drop, cfg) = setup();
    let root = data.path();
    let d = drop.path();
    let inbox_file = std::fs::read(root.join("eingang/2026-11-30-newsletter.eml")).unwrap();
    put(&d.join("newsletter kopie.eml"), &inbox_file);
    put(&d.join("a.pdf"), b"same twice");
    put(&d.join("a kopie.pdf"), b"same twice");
    // A sheet's original.
    let o = vec!["eingang/2026-11-28-fitness-brief.jpg".to_string()];
    let page = std::fs::read(root.join(&o[0])).unwrap();
    crate::write::write_sheet(
        &cfg,
        &crate::write::WriteRequest {
            draft: &crate::testutil::draft("gym-price-letter.md"),
            vault: None,
            originals: &o,
            create_vault: false,
        },
        europenny_facts::parse_iso_date("2026-12-04").unwrap(),
    )
    .unwrap();
    put(&d.join("brief.jpg"), &page);
    let mut keep = fast(d);
    keep.move_duplicates = false;
    let r = pull(&cfg, &keep).unwrap();
    assert_eq!(r.moved.len(), 1, "{r:?}");
    assert_eq!(r.duplicates.len(), 3, "{r:?}");
    assert!(r.duplicates.iter().all(|x| x.moved_to.is_none()));
    assert!(r.duplicates.iter().any(|x| {
        x.duplicate_of
            .contains("original of 2026-11-28-beispiel-fitness-beitrag")
    }));
    assert!(
        r.duplicates
            .iter()
            .any(|x| x.duplicate_of == "eingang/2026-11-30-newsletter.eml")
    );
    // "a kopie.pdf" sorts first: it is the one moved, "a.pdf" its duplicate.
    assert!(
        r.duplicates
            .iter()
            .any(|x| x.duplicate_of == "eingang/2026-11-28-a kopie.pdf")
    );
    assert!(d.join("brief.jpg").exists() && d.join("newsletter kopie.eml").exists());
    // By default they go to _europenny-duplicates, never over a file there.
    put(
        &d.join(DUPLICATES_DIR).join("brief.jpg"),
        b"an older duplicate",
    );
    let r = pull(&cfg, &fast(d)).unwrap();
    assert_eq!(r.moved.len(), 0);
    assert_eq!(r.duplicates.len(), 3);
    assert!(r.duplicates.iter().all(|x| x.moved_to.is_some()), "{r:?}");
    let dd = d.join(DUPLICATES_DIR);
    assert_eq!(
        std::fs::read(dd.join("brief.jpg")).unwrap(),
        b"an older duplicate"
    );
    assert_eq!(std::fs::read(dd.join("brief-2.jpg")).unwrap(), page);
    assert!(dd.join("newsletter kopie.eml").exists() && dd.join("a.pdf").exists());
    assert!(!d.join("brief.jpg").exists());
    let label = &r.label;
    let j = pull_lines(root);
    assert!(
        j.last().unwrap().paths.contains(&format!(
            "{label}:brief.jpg -> {label}:{DUPLICATES_DIR}/brief-2.jpg"
        )),
        "{j:?}"
    );
    // The duplicates folder itself is never pulled from.
    let r = pull(&cfg, &fast(d)).unwrap();
    assert!(
        r.moved.is_empty() && r.duplicates.is_empty() && r.skipped.is_empty(),
        "{r:?}"
    );
}

/// Round 8, item 3: a duplicate overwritten with a new document after the
/// pull planned it is not set aside; the next pull takes it. A write while
/// it is being set aside is kept out (Windows) or noticed (elsewhere).
#[test]
fn a_duplicate_overwritten_after_planning_stays_and_is_pulled_next() {
    let (data, drop, cfg) = setup();
    let root = data.path();
    let d = drop.path().to_path_buf();
    let inbox_file = std::fs::read(root.join("eingang/2026-11-30-newsletter.eml")).unwrap();
    put(&d.join("kopie.eml"), &inbox_file);
    let p = d.join("kopie.eml");
    faults::hook("pull-dups", move || {
        std::fs::write(&p, b"a new letter under the old name").unwrap();
    });
    let r = pull(&cfg, &fast(&d)).unwrap();
    faults::clear_hook();
    assert!(r.duplicates.is_empty(), "{r:?}");
    let s = r
        .skipped
        .iter()
        .find(|s| s.path.ends_with("kopie.eml"))
        .unwrap();
    assert_eq!(s.reason, SkipReason::Changing);
    assert!(
        s.detail
            .as_deref()
            .unwrap()
            .contains("changed after the pull planned it"),
        "{s:?}"
    );
    assert_eq!(
        std::fs::read(d.join("kopie.eml")).unwrap(),
        b"a new letter under the old name"
    );
    assert!(!d.join(DUPLICATES_DIR).join("kopie.eml").exists());
    // The next pull takes it as the new document it is.
    let r = pull(&cfg, &fast(&d)).unwrap();
    assert_eq!(r.moved.len(), 1, "{r:?}");
    assert_eq!(
        copies(root, &d, &sha(b"a new letter under the old name")),
        (0, 1, 0)
    );

    // A write after the guarded hash, while the duplicate is set aside.
    put(&d.join("noch eine kopie.eml"), &inbox_file);
    let p = d.join("noch eine kopie.eml");
    let wrote = std::rc::Rc::new(std::cell::Cell::new(false));
    let w = wrote.clone();
    faults::hook("pull-dup-checked", move || {
        if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(&p) {
            w.set(f.write_all(b" changed").is_ok());
        }
    });
    let r = pull(&cfg, &fast(&d)).unwrap();
    faults::clear_hook();
    if wrote.get() {
        // Not Windows: the write is noticed and the file stays.
        assert!(r.duplicates.is_empty(), "{r:?}");
        assert!(d.join("noch eine kopie.eml").exists());
    } else {
        // Windows: nobody can write to it while europenny holds it.
        assert!(cfg!(windows) && r.duplicates.len() == 1, "{r:?}");
        assert_eq!(
            std::fs::read(d.join(DUPLICATES_DIR).join("noch eine kopie.eml")).unwrap(),
            inbox_file
        );
    }
}

#[test]
fn a_growing_file_is_left_for_the_next_run() {
    let (_data, drop, cfg) = setup();
    let d = drop.path().to_path_buf();
    put(&d.join("wachsend.pdf"), b"start");
    let p = d.join("wachsend.pdf");
    // The file grows between the first and the second look: the test
    // writes at that moment itself, so no thread races the pull.
    crate::write::faults::hook("pull-recheck", move || {
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        f.write_all(b"more").unwrap();
    });
    let r = pull(&cfg, &fast(&d));
    crate::write::faults::clear_hook();
    let r = r.unwrap();
    assert!(r.moved.is_empty(), "{r:?}");
    assert_eq!(r.skipped[0].reason, SkipReason::Changing);
    assert!(d.join("wachsend.pdf").exists());
}

/// Reviewer finding 2: a source that changes after it was copied is kept,
/// whatever the other program does.
#[test]
fn a_source_changed_during_the_pull_is_never_lost() {
    // Another program writes to the source after the copy.
    let (data, drop, cfg) = setup();
    let root = data.path();
    let d = drop.path();
    put(&d.join("brief.pdf"), b"version one");
    let p = d.join("brief.pdf");
    let wrote = std::rc::Rc::new(std::cell::Cell::new(false));
    let w = wrote.clone();
    faults::hook("pull-linked", move || {
        if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(&p) {
            w.set(f.write_all(b" and two").is_ok());
        }
    });
    let r = pull(&cfg, &fast(d)).unwrap();
    faults::clear_hook();
    assert_eq!(r.moved.len(), 1, "{r:?}");
    assert_eq!(copies(root, d, &sha(b"version one")).1, 1);
    if wrote.get() {
        // The changed source stays for the next pull.
        assert_eq!(
            std::fs::read(d.join("brief.pdf")).unwrap(),
            b"version one and two"
        );
        assert!(r.warnings[0].contains("the source was kept"), "{r:?}");
    } else {
        // Windows: nobody can write to it while europenny holds it.
        assert!(r.warnings.is_empty() && cfg!(windows), "{r:?}");
        assert!(!d.join("brief.pdf").exists());
    }

    // Another program renames the source away and puts a new file there.
    let (data, drop, cfg) = setup();
    let root = data.path();
    let d = drop.path().to_path_buf();
    put(&d.join("brief.pdf"), b"version one");
    let (from, aside) = (d.join("brief.pdf"), d.join("brief-alt.pdf"));
    faults::hook("pull-linked", move || {
        std::fs::rename(&from, &aside).unwrap();
        put(&from, b"a new version");
    });
    let r = pull(&cfg, &fast(&d)).unwrap();
    faults::clear_hook();
    assert!(r.warnings[0].contains("now names another file"), "{r:?}");
    assert_eq!(copies(root, &d, &sha(b"version one")), (1, 1, 0));
    assert_eq!(
        std::fs::read(d.join("brief.pdf")).unwrap(),
        b"a new version"
    );
    // The next pull takes the new version and sets the old one aside.
    let r = pull(&cfg, &fast(&d)).unwrap();
    assert_eq!(r.moved.len(), 1);
    assert_eq!(r.duplicates.len(), 1);
    assert_eq!(copies(root, &d, &sha(b"a new version")), (0, 1, 0));
}

#[cfg(windows)]
#[test]
fn a_file_another_program_writes_to_is_left() {
    let (_data, dir, cfg) = setup();
    let d = dir.path();
    put(&d.join("offen.pdf"), b"being written");
    // Opened for writing, as a scanner does while it writes.
    let held = std::fs::OpenOptions::new()
        .append(true)
        .open(d.join("offen.pdf"))
        .unwrap();
    let r = pull(&cfg, &fast(d)).unwrap();
    std::mem::drop(held);
    assert!(r.moved.is_empty(), "{r:?}");
    assert_eq!(r.skipped[0].reason, SkipReason::Changing);
    assert!(d.join("offen.pdf").exists());
}

#[test]
fn names_are_made_safe_and_counted_on_collision() {
    let (data, drop, cfg) = setup();
    let root = data.path();
    let d = drop.path();
    put(&d.join("Prüfung Ärger.PDF"), b"umlauts");
    put(&d.join("scan  mit   leer.jpg"), b"spaces");
    put(&d.join("\u{1F4C4} brief.pdf"), b"emoji");
    put(&d.join("scan.pdf"), b"one");
    put(&d.join("scan .pdf"), b"two");
    put(&root.join("eingang/2026-11-28-scan.pdf"), b"already there");
    put(&d.join("2026-10-01 bescheid.pdf"), b"dated");
    let r = pull(&cfg, &fast(d)).unwrap();
    let mut to: Vec<&str> = r.moved.iter().map(|m| m.to.as_str()).collect();
    to.sort_unstable();
    assert_eq!(
        to,
        [
            "eingang/2026-10-01 bescheid.pdf",
            "eingang/2026-11-28-Prüfung Ärger.pdf",
            "eingang/2026-11-28-scan  mit   leer.jpg",
            "eingang/2026-11-28-scan-2.pdf",
            "eingang/2026-11-28-scan-3.pdf",
            "eingang/2026-11-28-\u{1F4C4} brief.pdf",
        ]
    );
    assert_eq!(
        std::fs::read(root.join("eingang/2026-11-28-scan.pdf")).unwrap(),
        b"already there"
    );
    // Reserved and odd names.
    for (given, want) in [
        ("con.pdf", "con.pdf"),
        ("a:b?c.pdf", "a_b_c.pdf"),
        ("x. .pdf", "x.pdf"),
        ("ende. ", "ende"),
        (".pdf", ".pdf"),
        ("nul", "nul"),
        ("a\u{7}b.JPG", "a_b.jpg"),
    ] {
        assert_eq!(safe_name(given), want, "{given:?}");
    }
    let date = europenny_facts::parse_iso_date("2026-11-28").unwrap();
    for n in ["con.pdf", "NUL", "aux.txt", "com1.pdf"] {
        let t = target_name(&root.join("eingang"), n, date, &HashSet::new()).unwrap();
        assert!(crate::safety::check_folder_setting("x", &t).is_ok(), "{t}");
    }
}

/// Reviewer finding 7: an implausible modified time gives today's date.
#[test]
fn implausible_times_give_todays_date() {
    let now = local(2026, 12, 4);
    let day = |s: &str| europenny_facts::parse_iso_date(s).unwrap();
    assert_eq!(
        prefix_date(Some(local(2026, 11, 28)), now),
        day("2026-11-28")
    );
    assert_eq!(
        prefix_date(Some(local(1999, 12, 31)), now),
        day("2026-12-04")
    );
    assert_eq!(
        prefix_date(Some(SystemTime::UNIX_EPOCH), now),
        day("2026-12-04")
    );
    assert_eq!(
        prefix_date(Some(local(2026, 12, 7)), now),
        day("2026-12-04")
    );
    assert_eq!(
        prefix_date(Some(local(2026, 12, 5)), now),
        day("2026-12-05")
    );
    assert_eq!(prefix_date(None, now), day("2026-12-04"));
    let (data, drop, cfg) = setup();
    let d = drop.path();
    put_at(&d.join("alt.pdf"), b"from 1990", local(1990, 5, 1));
    let r = pull(&cfg, &fast(d)).unwrap();
    let today = chrono::Local::now().date_naive();
    assert_eq!(r.moved[0].to, format!("eingang/{today}-alt.pdf"));
    assert!(data.path().join(&r.moved[0].to).exists());
}

const POINTS: [&str; 7] = [
    "pull-planned",
    "pull-copied",
    "pull-staged",
    "pull-linked",
    "pull-source-removed",
    "pull-unstaged",
    "pull-done",
];

#[test]
fn a_pull_cut_off_under_the_old_names_is_recovered() {
    let (data, drop, cfg) = setup();
    let root = data.path();
    put(&drop.path().join("eins.pdf"), b"first document");
    faults::set(Some(&format!("crash:{}", POINTS[POINTS.len() - 1])));
    let crashed = catch_unwind(AssertUnwindSafe(|| pull(&cfg, &fast(drop.path()))));
    faults::set(None);
    assert!(crashed.is_err());
    std::fs::create_dir(root.join("inbox")).unwrap();
    let cfg = cfg.with_inbox_dir("inbox");
    let r = crate::recover::recover(&cfg).unwrap();
    assert!(
        r.leftovers.len() == 1
            && r.leftovers[0].state == LeftoverState::Pull
            && r.leftovers[0].done,
        "{r:?}"
    );
    let (dr, inb, st) = copies(root, drop.path(), &sha(b"first document"));
    assert_eq!((dr + inb, st), (1, 0));
}

/// The inbox renamed in its case after a pull was cut off.
#[test]
fn a_pull_cut_off_in_a_renamed_inbox_is_recovered() {
    let (data, drop, cfg) = setup();
    let root = data.path();
    put(&drop.path().join("eins.pdf"), b"first document");
    faults::set(Some(&format!("crash:{}", POINTS[POINTS.len() - 1])));
    let crashed = catch_unwind(AssertUnwindSafe(|| pull(&cfg, &fast(drop.path()))));
    faults::set(None);
    assert!(crashed.is_err());
    std::fs::rename(root.join("eingang"), root.join("Eingang")).unwrap();
    let r = crate::recover::recover(&cfg.with_inbox_dir("Eingang")).unwrap();
    assert!(
        r.leftovers.len() == 1
            && r.leftovers[0].state == LeftoverState::Pull
            && r.leftovers[0].done,
        "{r:?}"
    );
}

#[test]
fn an_interrupted_pull_loses_nothing_and_recover_settles_it() {
    let files: [(&str, &[u8]); 3] = [
        ("eins.pdf", b"first document"),
        ("zwei.jpg", b"second document"),
        ("drei.pdf", b"third document"),
    ];
    for point in POINTS {
        let (data, drop, cfg) = setup();
        let root = data.path();
        let d = drop.path();
        for (n, c) in files {
            put(&d.join(n), c);
        }
        faults::set(Some(&format!("crash:{point}")));
        let crashed = catch_unwind(AssertUnwindSafe(|| pull(&cfg, &fast(d))));
        faults::set(None);
        assert!(crashed.is_err(), "{point}: no crash");
        for (n, c) in files {
            let (dr, inb, st) = copies(root, d, &sha(c));
            assert!(dr + inb + st >= 1, "{point}: {n} lost");
        }
        // The listing names it; recovery settles it.
        let r = crate::recover::recover(&cfg).unwrap();
        assert!(
            r.leftovers
                .iter()
                .all(|l| l.state == LeftoverState::Pull && l.done),
            "{point}: {r:?}"
        );
        assert!(
            !names_in(&root.join("eingang"))
                .iter()
                .any(|n| n.starts_with(PULL_PREFIX)),
            "{point}"
        );
        for (n, c) in files {
            let (dr, inb, st) = copies(root, d, &sha(c));
            assert_eq!(
                (dr + inb, st),
                (1, 0),
                "{point}: {n} in drop {dr}, inbox {inb}"
            );
        }
        // The next pull finishes the rest; each file once, in the inbox.
        pull(&cfg, &fast(d)).unwrap();
        for (n, c) in files {
            assert_eq!(copies(root, d, &sha(c)), (0, 1, 0), "{point}: {n}");
        }
    }
}

#[test]
fn failures_leave_the_source_and_a_kept_source_becomes_a_duplicate() {
    let (data, drop, cfg) = setup();
    let root = data.path();
    let d = drop.path();
    put(&d.join("eins.pdf"), b"first");
    faults::set(Some("pull-copy"));
    let r = pull(&cfg, &fast(d)).unwrap();
    faults::set(None);
    assert_eq!(r.skipped[0].reason, SkipReason::Failed);
    assert_eq!(r.exit_code(), 1);
    assert!(r.render_text().contains("failed "), "{}", r.render_text());
    assert_eq!(copies(root, d, &sha(b"first")), (1, 0, 0));
    faults::set(Some("pull-remove-source"));
    let r = pull(&cfg, &fast(d)).unwrap();
    faults::set(None);
    assert_eq!(r.moved.len(), 1);
    assert!(r.warnings[0].contains("the source was kept"), "{r:?}");
    assert_eq!(copies(root, d, &sha(b"first")), (1, 1, 0));
    let r = pull(&cfg, &fast(d)).unwrap();
    assert_eq!(r.duplicates.len(), 1);
    assert!(d.join(DUPLICATES_DIR).join("eins.pdf").exists());
    // Reviewer finding 5: a run log line that cannot be written is a
    // warning in the result; the pull stands.
    put(&d.join("zwei.pdf"), b"second");
    faults::set(Some("journal-append"));
    let r = pull(&cfg, &fast(d)).unwrap();
    faults::set(None);
    assert_eq!(r.moved.len(), 1);
    assert!(
        r.render_text()
            .contains("warning: the run log line for pull was not written"),
        "{}",
        r.render_text()
    );
}

/// A forged manifest in a staging folder of the inbox, naming `sources`
/// with targets in the inbox that already hold the same content.
fn forge(cfg: &IntakeConfig, sources: &[(PathBuf, &[u8])]) -> PathBuf {
    let root = &cfg.data_dir;
    let st = root.join("eingang").join(format!("{PULL_PREFIX}forged"));
    std::fs::create_dir(&st).unwrap();
    let entries = sources
        .iter()
        .enumerate()
        .map(|(i, (s, c))| {
            let target = format!("eingang/2026-11-28-forged-{i}.pdf");
            std::fs::write(root.join(&target), c).unwrap();
            PullEntry {
                source: s.to_string_lossy().into_owned(),
                target,
                sha256: sha(c),
                size: c.len() as u64,
            }
        })
        .collect();
    let m = PullManifest {
        version: MANIFEST_VERSION,
        kind: "pull".into(),
        entries,
    };
    std::fs::write(st.join(MANIFEST), serde_json::to_string(&m).unwrap()).unwrap();
    st
}

/// The staged copy is the only one left and its name in the inbox is taken:
/// it goes there under a free name, and the file in the way stays.
#[test]
fn a_taken_name_does_not_strand_a_pulled_file() {
    let (data, drop, cfg) = setup();
    let root = data.path();
    let gone = drop.path().join("weg.pdf");
    let st = forge(&cfg, &[(gone, b"only copy")]);
    std::fs::write(st.join("1"), "only copy").unwrap();
    let place = root.join("eingang/2026-11-28-forged-0.pdf");
    std::fs::write(&place, "another file").unwrap();
    let r = crate::recover::recover(&cfg).unwrap();
    assert!(r.leftovers[0].done, "{r:?}");
    assert!(
        r.leftovers[0].detail.contains("is taken, so the file is"),
        "{r:?}"
    );
    assert_eq!(std::fs::read(&place).unwrap(), b"another file");
    let free = root.join("eingang/2026-11-28-forged-0-recovered.pdf");
    assert_eq!(std::fs::read(free).unwrap(), b"only copy");
    assert!(!st.exists());
}

/// Reviewer finding 6 and point A6: recovery deletes a source only where a
/// pull would have taken it from a drop folder whose marker matches.
#[test]
fn recovery_deletes_only_what_a_pull_would_take() {
    let (data, drop, cfg) = setup();
    let d = drop.path();
    let other = crate::testutil::tempdir();
    let mut sources: Vec<(PathBuf, &[u8])> = vec![
        (d.join(".versteckt.pdf"), b"dot name"),
        (d.join("tabelle.xlsx"), b"unsupported kind"),
        (d.join("sub").join("unten.pdf"), b"in a subfolder"),
        (d.join("x.pdf.tmp"), b"temporary"),
        (other.path().join("fremd.pdf"), b"not a drop folder"),
    ];
    #[cfg(windows)]
    sources.push((d.join("versteckt.pdf"), b"hidden attribute"));
    for (p, c) in &sources {
        put(p, c);
    }
    #[cfg(windows)]
    hide(&d.join("versteckt.pdf"));
    // The marker itself, named as a source with its own content.
    let marker = std::fs::read(d.join(DROP_MARKER)).unwrap();
    sources.push((d.join(DROP_MARKER), &marker));
    let st = forge(&cfg, &sources);
    let before = (tree_digest_all(d), tree_digest_all(other.path()));
    let r = crate::recover::recover(&cfg).unwrap();
    assert_eq!(r.leftovers[0].state, LeftoverState::Pull, "{r:?}");
    assert!(r.leftovers[0].detail.contains("stays"), "{r:?}");
    assert_eq!((tree_digest_all(d), tree_digest_all(other.path())), before);
    assert!(!st.exists());
    // A plain file directly in the drop folder is deleted: the inbox holds it.
    put(&d.join("echt.pdf"), b"a real source");
    forge(&cfg, &[(d.join("echt.pdf"), b"a real source")]);
    crate::recover::recover(&cfg).unwrap();
    assert!(!d.join("echt.pdf").exists());
    assert_eq!(copies(data.path(), d, &sha(b"a real source")), (0, 1, 0));
}

/// The short 8.3 name Windows gave `long` in `dir` (inside a test's own
/// temp folder), when the volume makes them.
#[cfg(windows)]
fn short_name(dir: &Path, long: &str) -> Option<String> {
    let out = std::process::Command::new("cmd")
        .args(["/c", "dir", "/x", "/a"])
        .arg(dir)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .find(|l| l.trim_end().ends_with(long))
        .and_then(|l| l.split_whitespace().rev().nth(1).map(str::to_string))
        .filter(|s| s.contains('~'))
}

/// Round 8, item 4: recovery applies the name rules to the real name. A
/// manifest naming a file by another spelling (a case variant, a trailing
/// dot, a short 8.3 alias) never gets it deleted, even with an identical
/// copy in the inbox.
#[test]
fn recovery_names_a_source_only_by_its_real_name() {
    let (_data, drop, cfg) = setup();
    let d = drop.path();
    put(&d.join("brief.pdf"), b"case variant");
    put(&d.join("zweit.pdf"), b"trailing dot");
    let mut sources: Vec<(PathBuf, &[u8])> = vec![
        (d.join("BRIEF.PDF"), b"case variant"),
        (d.join("zweit.pdf."), b"trailing dot"),
    ];
    // A dot file a pull never takes, named by its 8.3 alias where the
    // volume makes one.
    put(&d.join(".versteckt-lang.pdf"), b"dot file");
    #[cfg(windows)]
    let alias = short_name(d, ".versteckt-lang.pdf");
    #[cfg(not(windows))]
    let alias: Option<String> = None;
    if let Some(a) = &alias {
        sources.push((d.join(a), b"dot file"));
    }
    let before = tree_digest_all(d);
    forge(&cfg, &sources);
    let r = crate::recover::recover(&cfg).unwrap();
    assert_eq!(tree_digest_all(d), before, "{r:?}");
    let detail = &r.leftovers[0].detail;
    if cfg!(windows) {
        assert!(
            detail
                .contains("named by another spelling (`BRIEF.PDF`; its real name is `brief.pdf`)"),
            "{detail}"
        );
        assert!(detail.contains("its real name is `zweit.pdf`"), "{detail}");
        if alias.is_some() {
            assert!(
                detail.contains("its real name is `.versteckt-lang.pdf`"),
                "{detail}"
            );
        } else {
            println!("no 8.3 alias on this volume: covered by the decision test");
        }
    }
    // Named by its real name, the same file is deleted.
    forge(&cfg, &[(d.join("brief.pdf"), b"case variant")]);
    crate::recover::recover(&cfg).unwrap();
    assert!(!d.join("brief.pdf").exists());
}

/// A name counts as listed only in the exact spelling of the folder's
/// listing, also on a volume that ignores case.
#[test]
fn a_name_is_listed_only_as_spelled() {
    let dir = crate::testutil::tempdir();
    put(&dir.path().join("brief.pdf"), b"x");
    assert!(listed_as_is(dir.path(), std::ffi::OsStr::new("brief.pdf")));
    assert!(!listed_as_is(dir.path(), std::ffi::OsStr::new("BRIEF.PDF")));
    assert!(!listed_as_is(
        dir.path(),
        std::ffi::OsStr::new("brief.pdf.")
    ));
    assert!(!listed_as_is(
        &dir.path().join("fehlt"),
        std::ffi::OsStr::new("brief.pdf")
    ));
}

/// The 8.3 case as a decision on names only, without the file system. The
/// paths are spelled for the system the test runs on (a backslash is no
/// separator on Unix).
#[test]
fn another_spelling_is_refused_as_a_decision() {
    let (given_root, real_root) = if cfg!(windows) {
        (r"C:\", r"\\?\C:\")
    } else {
        ("/", "/")
    };
    let given = |parts: &[&str]| {
        parts
            .iter()
            .fold(PathBuf::from(given_root), |p, x| p.join(x))
    };
    let real = |parts: &[&str]| {
        parts
            .iter()
            .fold(PathBuf::from(real_root), |p, x| p.join(x))
    };
    let why = spelling_refusal(
        &given(&["drop", "VERSTE~1.PDF"]),
        &real(&["drop", ".versteckt-lang.pdf"]),
    )
    .unwrap();
    assert!(
        why.contains("`VERSTE~1.PDF`; its real name is `.versteckt-lang.pdf`"),
        "{why}"
    );
    // The real name is what the name rules see: a dot file stays.
    assert_eq!(
        name_skip(".versteckt-lang.pdf"),
        Some(SkipReason::Temporary)
    );
    assert_eq!(name_skip("VERSTE~1.PDF"), None);
    for name in ["BRIEF.PDF", "brief.pdf.", "brief.pdf "] {
        assert!(
            spelling_refusal(&given(&["drop", name]), &real(&["drop", "brief.pdf"])).is_some(),
            "{name}"
        );
    }
    // The parent may be spelled differently: identity decides there.
    assert_eq!(
        spelling_refusal(
            &given(&["Daten", "BEISPI~1", "brief.pdf"]),
            &real(&["Daten", "beispiel-ablage", "brief.pdf"])
        ),
        None
    );
}

#[test]
fn recovery_never_deletes_outside_a_set_up_drop_folder() {
    let (data, drop, cfg) = setup();
    let root = data.path();
    let d = drop.path();
    put(&d.join("eins.pdf"), b"first");
    faults::set(Some("crash:pull-linked"));
    let _ = catch_unwind(AssertUnwindSafe(|| pull(&cfg, &fast(d))));
    faults::set(None);
    // The marker is gone: the folder is no drop folder any more.
    std::fs::remove_file(d.join(DROP_MARKER)).unwrap();
    let r = crate::recover::recover(&cfg).unwrap();
    assert!(
        r.leftovers[0]
            .detail
            .contains("not directly in a drop folder whose marker matches"),
        "{r:?}"
    );
    assert_eq!(copies(root, d, &sha(b"first")), (1, 1, 0));
    // A forged manifest with an odd target is not acted on.
    let st = root.join("eingang").join(format!("{PULL_PREFIX}x"));
    std::fs::create_dir(&st).unwrap();
    let m = PullManifest {
        version: MANIFEST_VERSION,
        kind: "pull".into(),
        entries: vec![PullEntry {
            source: d.join("eins.pdf").to_string_lossy().into_owned(),
            target: "eingang/../vertraege/x.pdf".into(),
            sha256: sha(b"first"),
            size: 5,
        }],
    };
    std::fs::write(st.join(MANIFEST), serde_json::to_string(&m).unwrap()).unwrap();
    let r = crate::recover::recover(&cfg).unwrap();
    assert_eq!(r.leftovers[0].state, LeftoverState::NeedsLook, "{r:?}");
    assert!(st.join(MANIFEST).exists());
    // Too large a manifest is not read.
    std::fs::write(st.join(MANIFEST), vec![b' '; 1024 * 1024 + 1]).unwrap();
    let r = crate::recover::recover(&cfg).unwrap();
    assert!(r.leftovers[0].detail.contains("larger than"), "{r:?}");
}

/// Point A1 and A7: the marker, its token and where it was written.
#[test]
fn a_pull_needs_the_marker_europenny_wrote() {
    let (data, drop, cfg) = setup();
    let root = data.path();
    let d = drop.path();
    put(&d.join("brief.pdf"), b"a letter");
    let before = tree_digest_all(d);
    let refused = |cfg: &IntakeConfig, from: &Path, want: &str| {
        let e = pull(cfg, &fast(from)).unwrap_err().to_string();
        assert!(e.contains(want), "{e}");
    };
    // The marker as europenny wrote it.
    let m: crate::drop::Marker =
        serde_json::from_str(&std::fs::read_to_string(d.join(DROP_MARKER)).unwrap()).unwrap();
    assert_eq!(m.folder, shown(&std::fs::canonicalize(d).unwrap()));
    assert_eq!(m.data_dir, shown(&std::fs::canonicalize(root).unwrap()));
    assert_eq!(m.token.len(), 32);
    assert!(!m.folder.starts_with("//?/"));
    let conf = std::fs::read_to_string(root.join(crate::drop::CONFIG_FILE)).unwrap();
    assert!(conf.contains(&m.token), "{conf}");
    // Missing marker.
    let marker = std::fs::read(d.join(DROP_MARKER)).unwrap();
    std::fs::remove_file(d.join(DROP_MARKER)).unwrap();
    refused(&cfg, d, "has no .europenny-drop marker");
    // Not a marker europenny wrote.
    std::fs::write(d.join(DROP_MARKER), b"{}").unwrap();
    refused(&cfg, d, "not a marker europenny wrote");
    // One a newer version wrote.
    let text = String::from_utf8(marker.clone()).unwrap();
    for newer in [
        text.replacen('{', "{\"later\": 1,", 1),
        text.replace("\"europenny_drop\": 1", "\"europenny_drop\": 2"),
    ] {
        std::fs::write(d.join(DROP_MARKER), newer).unwrap();
        refused(&cfg, d, europenny_facts::NEWER_VERSION);
    }
    std::fs::write(d.join(DROP_MARKER), &marker).unwrap();
    // A token that does not match the configuration.
    std::fs::write(
        root.join(crate::drop::CONFIG_FILE),
        conf.replace(&m.token, "0123456789abcdef0123456789abcdef"),
    )
    .unwrap();
    refused(&cfg, d, "token does not match");
    std::fs::write(root.join(crate::drop::CONFIG_FILE), &conf).unwrap();
    // A folder that is not set up, even with a copied marker.
    let other = crate::testutil::tempdir();
    std::fs::write(other.path().join(DROP_MARKER), &marker).unwrap();
    put(&other.path().join("fremd.pdf"), b"elsewhere");
    refused(&cfg, other.path(), "is not a drop folder set up");
    // Configured by hand with the copied marker's token.
    std::fs::write(
        root.join(crate::drop::CONFIG_FILE),
        format!(
            "{conf}\n[[intake.drop]]\npath = {}\nlabel = \"kopie\"\ntoken = \"{}\"\n",
            crate::drop::tests::toml_path(other.path()),
            m.token
        ),
    )
    .unwrap();
    refused(&cfg, other.path(), "marker was written for another folder");
    assert!(other.path().join("fremd.pdf").exists());
    // The same folder set up for another data folder.
    let data2 = data_copy();
    std::fs::create_dir_all(data2.path().join("_europenny")).unwrap();
    std::fs::write(data2.path().join(crate::drop::CONFIG_FILE), &conf).unwrap();
    refused(&test_cfg(data2.path()), d, "belongs to another data folder");
    // Nothing moved in any of these.
    assert_eq!(tree_digest_all(d), before);
    std::fs::write(root.join(crate::drop::CONFIG_FILE), &conf).unwrap();
    assert_eq!(pull(&cfg, &fast(d)).unwrap().moved.len(), 1);
}

/// Point A2 and A7 inside temporary folders: links, nesting, set up twice.
#[test]
fn drop_init_refuses_what_cannot_be_a_drop_folder() {
    let data = data_copy();
    let root = data.path();
    let cfg = test_cfg(root);
    let refused = |folder: &Path, want: &str| {
        let e = drop_init(&cfg, folder, &DropInitOptions::default())
            .unwrap_err()
            .to_string();
        assert!(e.contains(want), "{}: {e}", folder.display());
        assert!(!folder.join(DROP_MARKER).exists());
    };
    // The data folder, a folder in it, a folder containing it.
    refused(root, "contain one another");
    refused(&root.join("eingang"), "contain one another");
    std::fs::create_dir(root.join("neu")).unwrap();
    refused(&root.join("neu"), "contain one another");
    let outer = crate::testutil::tempdir();
    copy_tree(root, &outer.path().join("daten"));
    let inner_cfg = test_cfg(&outer.path().join("daten"));
    let e = drop_init(&inner_cfg, outer.path(), &DropInitOptions::default()).unwrap_err();
    assert!(e.to_string().contains("contain one another"), "{e}");
    // Relative, missing, a file.
    refused(Path::new("relativ/scans"), "not an absolute path");
    refused(&outer.path().join("fehlt"), "does not exist");
    put(&outer.path().join("datei.pdf"), b"x");
    refused(&outer.path().join("datei.pdf"), "not a folder");
    // A repository working tree, at the folder or above it.
    let repo = crate::testutil::tempdir();
    std::fs::create_dir_all(repo.path().join(".git")).unwrap();
    std::fs::create_dir_all(repo.path().join("scans")).unwrap();
    refused(repo.path(), "repository working tree");
    refused(&repo.path().join("scans"), "repository working tree");
    // Set up twice, or with a marker the configuration does not name.
    let drop = crate::testutil::tempdir();
    put(&drop.path().join("a.pdf"), b"a");
    let i = drop_init(&cfg, drop.path(), &labelled("scanner")).unwrap();
    assert_eq!(i.label, "scanner");
    assert_eq!(i.preview.would_move.len(), 1);
    assert!(
        i.render_text().contains("would be moved"),
        "{}",
        i.render_text()
    );
    let e = drop_init(&cfg, drop.path(), &DropInitOptions::default()).unwrap_err();
    assert!(
        e.to_string().contains("already the drop folder `scanner`"),
        "{e}"
    );
    let other = crate::testutil::tempdir();
    std::fs::copy(
        drop.path().join(DROP_MARKER),
        other.path().join(DROP_MARKER),
    )
    .unwrap();
    let e = drop_init(&cfg, other.path(), &DropInitOptions::default()).unwrap_err();
    assert!(
        e.to_string().contains("already has a .europenny-drop"),
        "{e}"
    );
    let fresh = crate::testutil::tempdir();
    let e = drop_init(&cfg, fresh.path(), &labelled("scanner")).unwrap_err();
    assert!(e.to_string().contains("is taken"), "{e}");
    let e = drop_init(&cfg, fresh.path(), &labelled("Bad Label")).unwrap_err();
    assert!(e.to_string().contains("lowercase letters"), "{e}");
    assert!(!fresh.path().join(DROP_MARKER).exists());
    // A drop_init line in the run log, with the label only.
    let j = crate::journal::read_journal(root).unwrap();
    assert!(
        j.entries
            .iter()
            .any(|e| e.op == "drop_init" && e.ids == ["scanner"])
    );
}

/// Point A2 and A7: a folder that is, or lies under, a junction (Windows),
/// and a drop folder replaced by a junction after it was set up.
#[cfg(windows)]
#[test]
fn junctions_are_never_drop_folders_and_never_followed() {
    let (data, drop, cfg) = setup();
    let d = drop.path();
    let outer = crate::testutil::tempdir();
    let real = outer.path().join("echt");
    put(&real.join("innen").join("fremd.pdf"), b"behind a junction");
    let link = outer.path().join("verlinkt");
    crate::testutil::junction(&link, &real);
    for f in [link.clone(), link.join("innen")] {
        let e = drop_init(&cfg, &f, &DropInitOptions::default())
            .unwrap_err()
            .to_string();
        assert!(e.contains("link or junction"), "{e}");
    }
    // A junction inside a drop folder is reported, never followed.
    crate::testutil::junction(&d.join("verlinkt"), &real);
    put(&d.join("echt.pdf"), b"real");
    let r = pull(&cfg, &fast(d)).unwrap();
    assert_eq!(r.moved.len(), 1);
    assert!(
        r.skipped
            .iter()
            .any(|s| s.reason == SkipReason::Link && s.path.ends_with("verlinkt"))
    );
    assert!(real.join("innen").join("fremd.pdf").exists());
    std::fs::remove_dir(d.join("verlinkt")).unwrap();
    // The drop folder is moved away and a junction with its marker put in
    // its place: refused, nothing moves.
    let moved = outer.path().join("weg");
    std::fs::rename(d, &moved).unwrap();
    crate::testutil::junction(d, &moved);
    put(&moved.join("brief.pdf"), b"a letter");
    let e = pull(&cfg, &fast(d)).unwrap_err().to_string();
    assert!(e.contains("link or junction"), "{e}");
    assert!(moved.join("brief.pdf").exists());
    std::fs::remove_dir(d).unwrap();
    std::fs::rename(&moved, d).unwrap();
    let _ = data;
}

/// Point A2 and A7: the network alias of the test's own drop folder
/// (`\\localhost\<drive>$\...`) is refused on its spelling, before any file
/// system access; the rule is also a string test in `drop.rs`.
#[cfg(windows)]
#[test]
fn a_network_alias_of_a_drop_folder_is_refused_unopened() {
    let (data, drop, cfg) = setup();
    let root = data.path();
    let d = drop.path();
    put(&d.join("brief.pdf"), b"a letter");
    let s = d.to_string_lossy().replace('/', "\\");
    let (drive, rest) = s.split_at(2);
    assert!(drive.ends_with(':'));
    let alias = PathBuf::from(format!(
        r"\\localhost\{}$\{}",
        drive.trim_end_matches(':'),
        rest.trim_start_matches('\\')
    ));
    let e = drop_init(&cfg, &alias, &DropInitOptions::default())
        .unwrap_err()
        .to_string();
    assert!(e.contains("network (UNC) or device path"), "{e}");
    // The alias configured by hand, with the folder's own token.
    let conf = std::fs::read_to_string(root.join(crate::drop::CONFIG_FILE)).unwrap();
    let token = load_drop_config(root).unwrap().drops[0].token.clone();
    std::fs::write(
        root.join(crate::drop::CONFIG_FILE),
        format!(
            "[[intake.drop]]\npath = {}\nlabel = \"alias\"\ntoken = \"{token}\"\n",
            crate::drop::tests::toml_path(&alias)
        ),
    )
    .unwrap();
    for run in [false, true] {
        let e = pull_configured(
            &cfg,
            &PullRun {
                move_duplicates: true,
                dry_run: run,
                ..PullRun::default()
            },
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("network (UNC) or device path"), "{e}");
    }
    assert!(d.join("brief.pdf").exists());
    std::fs::write(root.join(crate::drop::CONFIG_FILE), conf).unwrap();
}

/// Point A4 and A5: a dry run changes nothing; more than the limit moves
/// nothing.
#[test]
fn a_dry_run_changes_nothing_and_the_file_limit_holds() {
    let (data, drop, cfg) = setup();
    let root = data.path();
    let d = drop.path();
    for i in 0..51 {
        put(
            &d.join(format!("scan-{i:02}.pdf")),
            format!("page {i}").as_bytes(),
        );
    }
    put(
        &d.join("kopie.eml"),
        &std::fs::read(root.join("eingang/2026-11-30-newsletter.eml")).unwrap(),
    );
    put(&d.join("tabelle.xlsx"), b"unsupported");
    let before = (crate::testutil::tree_digest(root), tree_digest_all(d));
    let mut o = fast(d);
    o.dry_run = true;
    o.max_files = 100;
    let r = pull(&cfg, &o).unwrap();
    assert_eq!(
        (r.would_move.len(), r.duplicates.len(), r.skipped.len()),
        (51, 1, 1)
    );
    assert!(r.moved.is_empty() && r.held_back.is_none());
    let text = r.render_text();
    assert!(text.starts_with("dry run, nothing changed"), "{text}");
    assert!(text.contains("would move ") && text.contains("-> eingang/2026-11-28-scan-50.pdf"));
    assert!(
        text.contains("would be set aside in _europenny-duplicates"),
        "{text}"
    );
    assert!(
        text.contains("skipped ") && text.contains("tabelle.xlsx: unsupported"),
        "{text}"
    );
    assert_eq!(
        (crate::testutil::tree_digest(root), tree_digest_all(d)),
        before
    );
    // 52 files would move (51 and a duplicate): more than 50.
    let r = pull(&cfg, &fast(d)).unwrap();
    assert!(r.moved.is_empty() && r.duplicates.iter().all(|x| x.moved_to.is_none()));
    let h = r.held_back.as_deref().unwrap();
    assert!(
        h.contains("52 files would be moved") && h.contains("nothing was moved"),
        "{h}"
    );
    assert_eq!(r.exit_code(), 1);
    assert!(
        r.render_text().contains("... and 41 more"),
        "{}",
        r.render_text()
    );
    assert_eq!(
        (crate::testutil::tree_digest(root), tree_digest_all(d)),
        before
    );
    // The dry run says so too; duplicates left in place do not count.
    o.max_files = DEFAULT_MAX_FILES;
    assert!(pull(&cfg, &o).unwrap().held_back.is_some());
    let mut keep = fast(d);
    keep.move_duplicates = false;
    keep.max_files = 51;
    keep.dry_run = true;
    assert!(pull(&cfg, &keep).unwrap().held_back.is_none());
    // The command line raises the limit for one run (the files are old
    // enough for the real settle time).
    let r = pull_configured(
        &cfg,
        &PullRun {
            move_duplicates: true,
            max_files: Some(52),
            ..PullRun::default()
        },
    )
    .unwrap();
    assert_eq!(
        (r[0].moved.len(), r[0].duplicates.len()),
        (51, 1),
        "{:?}",
        r[0].held_back
    );
}

#[test]
fn the_configuration_and_configured_pulls() {
    let (data, drop, cfg) = setup();
    let root = data.path();
    let c = load_drop_config(root).unwrap();
    assert_eq!(c.drops.len(), 1);
    assert_eq!(c.max_placeholders, DEFAULT_MAX_PLACEHOLDERS);
    assert_eq!(c.max_files, DEFAULT_MAX_FILES);
    assert!(c.find(drop.path()).is_ok());
    let other = crate::testutil::tempdir();
    fn run(from: Option<&Path>) -> PullRun<'_> {
        PullRun {
            from,
            move_duplicates: true,
            ..PullRun::default()
        }
    }
    let e = pull_configured(&cfg, &run(Some(other.path()))).unwrap_err();
    assert!(e.to_string().contains("is not a drop folder set up"), "{e}");
    let conf = std::fs::read_to_string(root.join(crate::drop::CONFIG_FILE)).unwrap();
    std::fs::write(root.join(crate::drop::CONFIG_FILE), "[other]\nx = 1\n").unwrap();
    assert_eq!(
        load_drop_config(root).unwrap(),
        crate::drop::DropConfig::default()
    );
    let e = pull_configured(&cfg, &run(None)).unwrap_err();
    assert!(e.to_string().contains("no drop folder is set up"), "{e}");
    // The old list of folders is refused with what to do instead.
    std::fs::write(
        root.join(crate::drop::CONFIG_FILE),
        "[intake]\ndrop_folders = [\"D:/x\"]\n",
    )
    .unwrap();
    let e = load_drop_config(root).unwrap_err();
    assert!(e.to_string().contains("drop-init"), "{e}");
    std::fs::remove_file(root.join(crate::drop::CONFIG_FILE)).unwrap();
    assert_eq!(
        load_drop_config(root).unwrap(),
        crate::drop::DropConfig::default()
    );
    // Cloud placeholders: at most the configured number per run.
    std::fs::write(
        root.join(crate::drop::CONFIG_FILE),
        format!("[intake]\nmax_placeholders = 2\n{conf}"),
    )
    .unwrap();
    for i in 0..5 {
        put(
            &drop.path().join(format!("cloudonly-{i}.pdf")),
            format!("cloud {i}").as_bytes(),
        );
    }
    // pull_configured uses the real settle time: the files are old.
    let r = pull_configured(&cfg, &run(None)).unwrap();
    assert_eq!(r[0].moved.len(), 2, "{:?}", r[0]);
    assert_eq!(r[0].placeholders_left, 3);
    assert!(r[0].render_text().contains("3 left for the next run"));
}

/// Round 8, item 5: drop-init wants a dedicated folder. One holding what a
/// pull would not take is refused with the list unless adopted; a missing
/// one is created only on request, and removed again when refused.
#[test]
fn drop_init_wants_an_empty_dedicated_folder() {
    let data = data_copy();
    let cfg = test_cfg(data.path());
    let outer = crate::testutil::tempdir();
    let busy = outer.path().join("voll");
    std::fs::create_dir(&busy).unwrap();
    std::fs::create_dir(busy.join("unterordner")).unwrap();
    put(&busy.join("tabelle.xlsx"), b"unsupported");
    put(&busy.join("scan.pdf"), b"a scan");
    let toml = data.path().join(crate::drop::CONFIG_FILE);
    let e = drop_init(&cfg, &busy, &DropInitOptions::default())
        .unwrap_err()
        .to_string();
    assert!(e.contains("is not empty"), "{e}");
    assert!(
        e.contains("tabelle.xlsx (unsupported)") && e.contains("unterordner/ (a folder)"),
        "{e}"
    );
    assert!(!e.contains("scan.pdf"), "{e}");
    assert!(
        e.contains("--adopt-existing") && e.contains("--create"),
        "{e}"
    );
    assert!(!busy.join(DROP_MARKER).exists() && !toml.exists());
    // Adopted on request: what is there stays.
    let adopt = DropInitOptions {
        adopt_existing: true,
        ..DropInitOptions::default()
    };
    let i = drop_init(&cfg, &busy, &adopt).unwrap();
    assert_eq!(i.left_in_place.len(), 2, "{i:?}");
    assert!(i.render_text().contains("adopted with what is in it"));
    assert!(busy.join("tabelle.xlsx").exists() && busy.join("unterordner").exists());
    // Only files a pull takes and the duplicates folder: fine as it is.
    let ok = outer.path().join("fast-leer");
    std::fs::create_dir_all(ok.join(DUPLICATES_DIR)).unwrap();
    put(&ok.join("brief.pdf"), b"a letter");
    let i = drop_init(&cfg, &ok, &DropInitOptions::default()).unwrap();
    assert!(i.left_in_place.is_empty() && !i.created);
    assert_eq!(i.preview.would_move.len(), 1);
    // Missing: refused with the hint, created with --create.
    let new = outer.path().join("neu");
    let e = drop_init(&cfg, &new, &DropInitOptions::default())
        .unwrap_err()
        .to_string();
    assert!(e.contains("--create"), "{e}");
    assert!(!new.exists());
    let create = DropInitOptions {
        create: true,
        ..DropInitOptions::default()
    };
    let i = drop_init(&cfg, &new, &create).unwrap();
    assert!(i.created && new.join(DROP_MARKER).exists());
    assert!(
        i.render_text().contains("created, marker"),
        "{}",
        i.render_text()
    );
    // Only the last folder is created.
    let deep = outer.path().join("a").join("b");
    let e = drop_init(&cfg, &deep, &create).unwrap_err().to_string();
    assert!(e.contains("its parent folder does not exist"), "{e}");
    assert!(!outer.path().join("a").exists());
    // Created, then refused by a later rule: removed again.
    let repo = outer.path().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let e = drop_init(&cfg, &repo.join("ablage"), &create)
        .unwrap_err()
        .to_string();
    assert!(e.contains("repository working tree"), "{e}");
    assert!(!repo.join("ablage").exists());
}

/// Round 8, item 5: a pull held back by the file limit creates neither the
/// inbox nor the lock files.
#[test]
fn a_held_back_pull_creates_no_inbox_and_no_lock() {
    let data = crate::testutil::tempdir();
    let root = data.path();
    crate::testutil::used(root);
    let cfg = test_cfg(root);
    let drop = crate::testutil::tempdir();
    init(&cfg, drop.path());
    // drop-init took the lock; start from a data folder without its files.
    for f in [crate::lock::LOCK_FILE, crate::lock::HOLDER_FILE] {
        let _ = std::fs::remove_file(root.join(f));
    }
    for i in 0..3 {
        put(
            &drop.path().join(format!("scan-{i}.pdf")),
            format!("page {i}").as_bytes(),
        );
    }
    let before = tree_digest_all(root);
    let mut o = fast(drop.path());
    o.max_files = 2;
    let r = pull(&cfg, &o).unwrap();
    assert!(r.held_back.is_some(), "{r:?}");
    assert_eq!(r.would_move.len(), 3);
    assert!(!root.join("eingang").exists());
    assert!(!root.join(crate::lock::LOCK_FILE).exists());
    assert!(!root.join(crate::lock::HOLDER_FILE).exists());
    assert_eq!(tree_digest_all(root), before);
    // Within the limit the pull creates the inbox and moves.
    o.max_files = 3;
    assert_eq!(pull(&cfg, &o).unwrap().moved.len(), 3);
    assert!(root.join("eingang").is_dir());
}

/// Round 8, item 5: when the drop folder's path stops naming the folder
/// validated at the start, the pull and recovery delete nothing more.
#[test]
fn a_replaced_drop_folder_stops_every_delete() {
    // The pull: the folder is renamed away and replaced after planning.
    let data = data_copy();
    let root = data.path();
    let cfg = test_cfg(root);
    let outer = crate::testutil::tempdir();
    let d = outer.path().join("ablage");
    std::fs::create_dir(&d).unwrap();
    init(&cfg, &d);
    put(&d.join("eins.pdf"), b"first");
    put(&d.join("zwei.pdf"), b"second");
    let (from, aside) = (d.clone(), outer.path().join("weg"));
    faults::hook("pull-planned", move || {
        std::fs::rename(&from, &aside).unwrap();
        std::fs::create_dir(&from).unwrap();
        put(&from.join("eins.pdf"), b"first");
    });
    let r = pull(&cfg, &fast(&d)).unwrap();
    faults::clear_hook();
    assert!(r.moved.is_empty(), "{r:?}");
    assert!(
        r.warnings
            .iter()
            .any(|w| w.contains("no longer the folder that was checked at the start")),
        "{r:?}"
    );
    let weg = outer.path().join("weg");
    assert!(weg.join("eins.pdf").exists() && weg.join("zwei.pdf").exists());
    assert!(d.join("eins.pdf").exists());

    // Recovery: an interrupted pull, then the folder is replaced before
    // recovery deletes the source.
    let data = data_copy();
    let root = data.path();
    let cfg = test_cfg(root);
    let outer = crate::testutil::tempdir();
    let d = outer.path().join("ablage");
    std::fs::create_dir(&d).unwrap();
    init(&cfg, &d);
    put(&d.join("eins.pdf"), b"first");
    faults::set(Some("crash:pull-linked"));
    let _ = catch_unwind(AssertUnwindSafe(|| pull(&cfg, &fast(&d))));
    faults::set(None);
    let (from, aside) = (d.clone(), outer.path().join("weg"));
    faults::hook("recover-before-remove", move || {
        std::fs::rename(&from, &aside).unwrap();
        std::fs::create_dir(&from).unwrap();
        put(&from.join("eins.pdf"), b"first");
    });
    let r = crate::recover::recover(&cfg).unwrap();
    faults::clear_hook();
    assert!(
        r.leftovers[0]
            .detail
            .contains("no longer the folder recovery checked"),
        "{r:?}"
    );
    assert!(outer.path().join("weg").join("eins.pdf").exists());
    assert!(d.join("eins.pdf").exists());
    assert_eq!(copies(root, &d, &sha(b"first")).1, 1);
}

/// Round 8, item 5: a pull says when profile checks could not be applied.
#[test]
fn a_pull_warns_when_profile_checks_are_missing() {
    let (_data, drop, cfg) = setup();
    let cfg = cfg.with_system_dirs(SystemDirs {
        unset: vec!["USERPROFILE".into()],
        ..SystemDirs::none()
    });
    let mut o = fast(drop.path());
    o.dry_run = true;
    let r = pull(&cfg, &o).unwrap();
    assert!(
        r.warnings
            .iter()
            .any(|w| w.contains("could not be applied: USERPROFILE not set")),
        "{r:?}"
    );
}

/// The identity of a folder: the same for two spellings, another for a
/// replacement (all inside the test's temp folder).
#[test]
fn folder_identity_is_full_and_spelling_independent() {
    let outer = crate::testutil::tempdir();
    let a = outer.path().join("ordner");
    std::fs::create_dir(&a).unwrap();
    let id = crate::drop::identity(&a).unwrap();
    assert_eq!(crate::drop::identity(&a.join(".")), Some(id));
    assert_eq!(
        crate::drop::identity(&std::fs::canonicalize(&a).unwrap()),
        Some(id)
    );
    std::fs::rename(&a, outer.path().join("alt")).unwrap();
    std::fs::create_dir(&a).unwrap();
    assert_ne!(crate::drop::identity(&a), Some(id));
    let f = a.join("x.pdf");
    put(&f, b"x");
    let held = crate::drop::identity_of_file(&std::fs::File::open(&f).unwrap());
    assert_eq!(crate::drop::handle_identity(&f), held);
}
