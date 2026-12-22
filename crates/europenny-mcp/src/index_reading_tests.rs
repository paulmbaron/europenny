//! The reading side of the index through the tools: the card merge, the
//! `files` tool, search, deadlines and overview, on a temporary copy of the
//! synthetic fixtures. Entries are written with `index_write`, never added
//! as fixtures, so the fixture counts stay as they are.

use serde_json::{Map, Value, json};

use crate::context::ToolProfile;
use crate::context::testutil::{Env, env, fixtures};
use crate::tools::call_tool;

fn args(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

fn call(e: &Env, name: &str, v: Value) -> String {
    let out = call_tool(&e.ctx(), name, Some(&args(v)));
    assert!(!out.is_error, "{name}: {}", out.text);
    out.text
}

fn draft(name: &str) -> String {
    std::fs::read_to_string(fixtures().join("intake").join("drafts").join(name)).unwrap()
}

/// `text` with the stamp of its path now, taken with `index_stat`, as a
/// session takes it before reading the file.
fn stamped(e: &Env, text: &str) -> String {
    let path = text
        .lines()
        .find_map(|l| l.strip_prefix("path: "))
        .unwrap()
        .trim();
    let stat = call(e, "index_stat", json!({"path": path, "format": "json"}));
    let v: Value = serde_json::from_str(&stat).unwrap();
    let sha = v["source_sha256"].as_str().unwrap();
    let mut out = String::new();
    for line in text.split_inclusive('\n') {
        if line.starts_with("source_sha256:") {
            continue;
        }
        out.push_str(line);
        if line.starts_with("path: ") {
            out.push_str(&format!("source_sha256: {sha}\n"));
        }
    }
    out
}

/// The fixture copy with the car ledger entry (its monthly rate given as
/// `rate`) and the research folder entry under the subject `subject`.
fn indexed(rate: &str, subject: &str) -> Env {
    let e = env();
    let ledger = draft("index-car-ledger.md").replace("512.40", rate);
    call(&e, "index_write", json!({"draft": ledger}));
    let folder = draft("index-recherche.md")
        .replace("subjects: [lease-4711]", &format!("subjects: [{subject}]"));
    let folder = stamped(&e, &folder);
    call(&e, "index_write", json!({"draft": folder}));
    e
}

/// Append a line to the car ledger: its entry turns stale.
fn edit_ledger(e: &Env) {
    let p = e.settings.data_dir.join("auto/CAR-LEDGER.md");
    let mut text = std::fs::read_to_string(&p).unwrap();
    text.push_str("\n- one more synthetic line\n");
    std::fs::write(&p, text).unwrap();
}

#[test]
fn the_card_merges_the_index_checked_beats_indexed() {
    let e = indexed("640.00", "lease-4711");
    let text = call(&e, "subject", json!({"subject": "lease-4711"}));
    // The checked value stays; the indexed one is a differs line.
    assert!(
        text.contains("  monthly_rate = 512.40 EUR DISPUTED"),
        "{text}"
    );
    assert!(text.contains(
        "indexed (read from files by a session; not checked, not compared with the bank):\n  monthly_rate: auto/CAR-LEDGER.md (Rates) says 640.00 EUR [user]; differs from the checked 512.40 EUR (2026-03-20-beispiel-leasing-bestaetigung)\n  odometer = 23400 km [user] [indexed: auto/CAR-LEDGER.md, Mileage]\n"
    ), "{text}");
    assert!(
        text.contains(
            "files (newest first):\n  auto/CAR-LEDGER.md (ledger, 2026-11-30): Lease rate"
        ),
        "{text}"
    );
    assert!(
        text.contains("  auto/recherche/ (research): Two synthetic"),
        "{text}"
    );
    assert!(
        text.contains(
            "  2027-03-01 in 87d: Service due - Book the workshop [indexed: auto/CAR-LEDGER.md]\n"
        ),
        "{text}"
    );
    // An agreeing value is no line at all.
    let same = indexed("512.40", "lease-4711");
    let text = call(&same, "subject", json!({"subject": "lease-4711"}));
    assert!(!text.contains("monthly_rate: auto/"), "{text}");
    assert!(!text.contains("monthly_rate = 512.40 EUR [user]"), "{text}");
    // JSON carries the whole picture.
    let v: Value = serde_json::from_str(&call(
        &e,
        "subject",
        json!({"subject": "lease-4711", "format": "json"}),
    ))
    .unwrap();
    assert_eq!(v["index"]["facts"][0]["key"], "odometer");
    assert_eq!(v["index"]["facts"][0]["where"], "Mileage");
    assert_eq!(v["index"]["facts"][0]["mark"], "current");
    assert_eq!(
        v["index"]["differs"][0]["indexed"]["file"],
        "auto/CAR-LEDGER.md"
    );
    assert_eq!(v["index"]["files"].as_array().unwrap().len(), 2);

    // The file changed: its facts and deadlines are marked stale.
    edit_ledger(&e);
    let text = call(&e, "subject", json!({"subject": "lease-4711"}));
    assert!(
        text.contains(
            "  odometer = 23400 km [user] [indexed: auto/CAR-LEDGER.md, Mileage, stale]\n"
        ),
        "{text}"
    );
    assert!(text.contains("(ledger, 2026-11-30): Lease rate"), "{text}");
    assert!(
        text.contains("history. [stale]\n") || text.contains("... [stale]\n"),
        "{text}"
    );
    assert!(
        text.contains("Book the workshop [indexed: auto/CAR-LEDGER.md, stale]"),
        "{text}"
    );

    // The file is gone: named as gone, its facts not shown as current.
    std::fs::remove_file(e.settings.data_dir.join("auto/CAR-LEDGER.md")).unwrap();
    let text = call(&e, "subject", json!({"subject": "lease-4711"}));
    assert!(!text.contains("odometer = 23400"), "{text}");
    assert!(!text.contains("Service due"), "{text}");
    assert!(!text.contains("says 640.00"), "{text}");
    assert!(text.contains("[gone; 2 facts not shown]"), "{text}");
}

#[test]
fn a_subject_only_the_index_knows_gets_a_card() {
    let e = indexed("512.40", "bike-2027");
    let text = call(&e, "subject", json!({"subject": "BIKE-2027"}));
    assert!(
        text.starts_with("bike-2027 | no sheet; known from index entries only\nfiles (newest first):\n  auto/recherche/ (research): Two synthetic"),
        "{text}"
    );
    assert!(
        text.contains(
            "bank: not cross-checked; no sheet gives a counterparty or ref for this subject"
        ),
        "{text}"
    );
    // The closest keys include index subjects; an unknown subject is the
    // answer `no such subject`, not an error and no coverage statement.
    let out = call_tool(&e.ctx(), "subject", Some(&args(json!({"subject": "bike"}))));
    assert!(
        !out.is_error
            && out.text.starts_with("bike: no such subject")
            && out.text.contains("bike-2027"),
        "{}",
        out.text
    );
}

#[test]
fn files_lists_counts_pages_and_one_entry() {
    let e = indexed("640.00", "lease-4711");
    let text = call(&e, "files", json!({}));
    assert_eq!(
        text,
        "3 index entries in 2 roots; give folder, subject, kind or query to list them, path for one\n  auto: 2\n  wohnen: 1 (1 gone)\n"
    );
    let text = call(&e, "files", json!({"folder": "auto"}));
    assert_eq!(
        text,
        "2 index entries match, showing 1 to 2 (path | kind | title | date | state):\nauto/CAR-LEDGER.md | ledger | Car ledger | 2026-11-30 | current\nauto/recherche/ | research | Lease offers | no date | current\n"
    );
    let text = call(&e, "files", json!({"subject": "lease-4711", "limit": 1}));
    assert!(text.ends_with("... 1 more; next offset 1\n"), "{text}");
    let text = call(
        &e,
        "files",
        json!({"subject": "lease-4711", "limit": 1, "offset": 1}),
    );
    assert!(
        text.contains("auto/recherche/ |") && !text.contains("more;"),
        "{text}"
    );
    let text = call(&e, "files", json!({"kind": "ledger", "query": "mileage"}));
    assert!(text.starts_with("1 index entries match"), "{text}");
    let text = call(&e, "files", json!({"query": "nothing-like-this"}));
    assert!(text.starts_with("no index entry matches"), "{text}");
    let text = call(&e, "files", json!({"path": "auto/CAR-LEDGER.md"}));
    assert!(
        text.starts_with("auto/CAR-LEDGER.md (ledger): Car ledger\nstate: current; indexed "),
        "{text}"
    );
    assert!(text.contains("facts:\n  monthly_rate = 640.00 EUR [user] (where: Rates)\n  odometer = 23400 km [user] (where: Mileage)\n"), "{text}");
    assert!(
        text.contains("deadlines:\n  2027-03-01 Service due - Book the workshop\n"),
        "{text}"
    );
    let out = call_tool(
        &e.ctx(),
        "files",
        Some(&args(json!({"path": "auto/none.md"}))),
    );
    assert!(
        out.is_error && out.text.starts_with("no index entry for"),
        "{}",
        out.text
    );
    let out = call_tool(&e.ctx(), "files", Some(&args(json!({"limit": 0}))));
    assert!(
        out.is_error && out.text.contains("limit must be 1 to 200"),
        "{}",
        out.text
    );
    // JSON: paging fields and states.
    let v: Value = serde_json::from_str(&call(
        &e,
        "files",
        json!({"folder": "auto", "limit": 1, "format": "json"}),
    ))
    .unwrap();
    assert_eq!(v["total"], 2);
    assert_eq!(v["more"], 1);
    assert_eq!(v["next_offset"], 1);
    assert_eq!(v["entries"][0]["state"], "current");
    // Stale after an edit.
    edit_ledger(&e);
    let text = call(&e, "files", json!({"kind": "ledger"}));
    assert!(text.contains("| 2026-11-30 | stale\n"), "{text}");
    let text = call(&e, "files", json!({}));
    assert!(text.contains("  auto: 2 (1 stale)\n"), "{text}");
}

#[test]
fn files_and_the_report_only_todo_serve_a_read_only_server() {
    let mut e = indexed("640.00", "lease-4711");
    e.settings.profile = ToolProfile::ReadOnly;
    let before = snapshot(&e.settings.data_dir);
    let text = call(&e, "files", json!({"folder": "auto"}));
    assert!(text.starts_with("2 index entries match"), "{text}");
    let text = call(&e, "index_todo", json!({}));
    assert!(
        text.starts_with("index: 1 of 5 files described, 2 by folder only"),
        "{text}"
    );
    let text = call(&e, "overview", json!({}));
    assert!(
        text.contains("\nindex: 1 of 5 files described, 2 by folder only, 0 stale, 1 orphans\n"),
        "{text}"
    );
    assert_eq!(snapshot(&e.settings.data_dir), before);
}

#[test]
fn search_finds_entries_and_names_their_origin() {
    let e = indexed("640.00", "lease-4711");
    let text = call(&e, "search", json!({"query": "odometer"}));
    // One list, the best first: the entry holds the word as a fact, the
    // sheet in a deadline. Then the scope line that ends every search.
    assert!(
        text.starts_with(
            "2 hits for \"odometer\"\nindex auto/CAR-LEDGER.md [lease-4711]: odometer = 23400 km [user] (where: Mileage)\nsheet [lease-4711] 2026-03-20-beispiel-leasing-bestaetigung: 2026-12-18 Mileage declaration due - Send odometer photo\nscope: "
        ),
        "{text}"
    );
    assert_eq!(text.lines().count(), 4, "{text}");
    // A value that differs from the checked one says so and is not current.
    let text = call(&e, "search", json!({"query": "640"}));
    assert!(
        text.contains(
            "(differs from the checked 512.40 EUR in 2026-03-20-beispiel-leasing-bestaetigung)"
        ),
        "{text}"
    );
    let v: Value = serde_json::from_str(&call(
        &e,
        "search",
        json!({"query": "640", "format": "json"}),
    ))
    .unwrap();
    assert_eq!(v["hits"][0]["kind"], "index");
    assert_eq!(v["hits"][0]["current"], false);
    // The same value as the sheet ranks below the sheet hits on a tie and
    // says so; sheet and bank hits name their origin.
    let same = indexed("512.40", "lease-4711");
    let v: Value = serde_json::from_str(&call(
        &same,
        "search",
        json!({"query": "monthly_rate 512.40", "format": "json"}),
    ))
    .unwrap();
    let hits = v["hits"].as_array().unwrap();
    let index_hit = hits.iter().find(|h| h["kind"] == "index").unwrap();
    assert!(
        index_hit["snippet"]
            .as_str()
            .unwrap()
            .ends_with("(same value as 2026-03-20-beispiel-leasing-bestaetigung)"),
        "{index_hit}"
    );
    assert!(hits.iter().any(|h| h["kind"] == "sheet"));
    let v: Value = serde_json::from_str(&call(
        &same,
        "search",
        json!({"query": "fitness", "format": "json"}),
    ))
    .unwrap();
    assert!(
        v["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["kind"] == "payee")
    );
    // A stale entry is not current and says so.
    edit_ledger(&e);
    let text = call(&e, "search", json!({"query": "odometer 23400"}));
    assert!(text.contains("(where: Mileage) [stale]"), "{text}");
}

#[test]
fn deadlines_and_overview_include_the_index() {
    let e = indexed("640.00", "lease-4711");
    let text = call(
        &e,
        "deadlines",
        json!({"within_days": 120, "all_areas": true}),
    );
    assert!(
        text.starts_with(
            "deadlines as of 2026-12-04: 1 overdue, 5 due within 120 days (1 from index entries)\n"
        ),
        "{text}"
    );
    assert!(
        text.contains("\n2027-03-01 in 87d [lease-4711] Service due - Book the workshop (indexed: auto/CAR-LEDGER.md)\n"),
        "{text}"
    );
    let v: Value = serde_json::from_str(&call(
        &e,
        "deadlines",
        json!({"within_days": 120, "all_areas": true, "format": "json"}),
    ))
    .unwrap();
    assert_eq!(v["indexed"]["items"][0]["file"], "auto/CAR-LEDGER.md");
    assert_eq!(v["indexed"]["items"][0]["mark"], "current");
    // Not within the default 30 days: the sheet list is as before.
    let text = call(&e, "deadlines", json!({"all_areas": true}));
    assert!(!text.contains("indexed:"), "{text}");
    let text = call(&e, "overview", json!({"as_of": "2027-02-15"}));
    assert!(
        text.contains("deadlines: 5 overdue, 1 due within 30 days (1 from index entries)\n"),
        "{text}"
    );
    assert!(
        text.contains("\nindex: 1 of 5 files described, 2 by folder only, 0 stale, 1 orphans\n"),
        "{text}"
    );
    // A stale entry's deadline is listed, marked stale; a gone one is counted.
    edit_ledger(&e);
    let text = call(
        &e,
        "deadlines",
        json!({"within_days": 120, "all_areas": true}),
    );
    assert!(
        text.contains("(indexed: auto/CAR-LEDGER.md, stale)"),
        "{text}"
    );
    std::fs::remove_file(e.settings.data_dir.join("auto/CAR-LEDGER.md")).unwrap();
    let text = call(
        &e,
        "deadlines",
        json!({"within_days": 120, "all_areas": true}),
    );
    assert!(!text.contains("Service due"), "{text}");
    assert!(
        text.contains(
            "note: 1 deadline of index entries whose file is gone are not shown; see index_todo"
        ),
        "{text}"
    );
}

#[test]
fn overview_stays_within_its_budget() {
    for as_of in ["2026-12-04", "2027-02-15", "2027-06-30"] {
        let e = indexed("640.00", "lease-4711");
        let text = call(&e, "overview", json!({"as_of": as_of}));
        assert!(
            text.chars().count() <= crate::tools::OVERVIEW_BUDGET,
            "{as_of}: {} characters\n{text}",
            text.chars().count()
        );
    }
}

/// The lines the trimming never cuts, all present at their longest: the
/// bank's held and broken-proof lines (a statement path of 120
/// characters) or, on an older store, its upgrade note (the two never
/// stand together), and every sessions line. The fixture overview's kept
/// lines with them, its listed findings cut to one "more" line, stay
/// within the budget.
#[test]
fn overview_keeps_every_coverage_line_within_its_budget() {
    let worst = |line: &str| line.chars().count().min(300) + 3;
    let many = europenny_sessions::Coverage {
        registered: 99_999,
        unread: 99_999,
        partly_read: 99_999,
        rewritten: 99_999,
        archived: 99_999,
        lost_end: 99_999,
        unread_since: Some("2026-12-01T00:00:00Z".to_string()),
        gone_unread: 99_999,
        refused: 99_999,
        waiting: 99_999,
        roots: 99,
        notes: Vec::new(),
    };
    let none = europenny_sessions::Coverage {
        registered: 0,
        unread: 0,
        partly_read: 0,
        rewritten: 0,
        archived: 0,
        lost_end: 0,
        unread_since: None,
        gone_unread: 0,
        refused: 0,
        waiting: 0,
        roots: 0,
        notes: Vec::new(),
    };
    let sessions = [many.lines(), none.lines()]
        .iter()
        .map(|ls| ls.iter().map(|l| worst(l)).sum::<usize>())
        .max()
        .unwrap();
    // The texts the overview shows, from the functions that make them.
    let held = europenny_bank::held_line(99_999);
    let d = |s: &str| europenny_bank::Date::parse_iso(s).unwrap();
    let broken =
        europenny_bank::broken_proof_text(99, &"x".repeat(120), d("2026-10-01"), d("2026-10-31"));
    let upgrade = europenny_bank::upgrade_note_text(2);
    let bank = (worst(&held) + worst(&broken)).max(worst(&upgrade));
    // The projects line: active names cut at its line length, or the one
    // line for a registry that does not parse.
    let names: Vec<String> = (0..99).map(|i| format!("project-number-{i:02}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let fitted = crate::sessions::fit_names(&names, crate::tools::LIST_LINE);
    assert!(
        fitted.chars().count() <= crate::tools::LIST_LINE,
        "{fitted}"
    );
    let broken_registry = {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("_europenny")).unwrap();
        std::fs::write(tmp.path().join("_europenny/projects.md"), "## Not A Slug\n").unwrap();
        europenny_sessions::projects_overview_line(tmp.path()).unwrap()
    };
    assert!(
        broken_registry.contains("does not parse"),
        "{broken_registry}"
    );
    let projects = worst(&fitted).max(worst(&broken_registry));
    // The deadline lines at their longest: the count line with the longest
    // answer, the areas line over twelve long area names, the nearest
    // deadline and what was not read for deadlines (every count at 99,999).
    use crate::answer::{AreaDue, Behind};
    let explained = [
        crate::answer::Answer::NotFound,
        crate::answer::Answer::NotCovered,
        crate::answer::Answer::NotRead,
        crate::answer::Answer::Unknown,
    ]
    .iter()
    .map(|a| a.explained().len())
    .max()
    .unwrap();
    let count_line =
        "deadlines: 99999 overdue, 99999 due within 30 days (99999 from index entries): ".len()
            + explained
            + 1;
    let areas: Vec<AreaDue> = (0..12)
        .map(|i| AreaDue {
            area: format!("{i:02}{}", "a".repeat(60)),
            overdue: 99_999,
            due: 99_999,
        })
        .collect();
    let area_line = crate::tools::overview_area_line(&areas);
    assert!(
        area_line.chars().count() <= crate::tools::AREA_LINE,
        "{area_line}"
    );
    assert!(area_line.ends_with(" more areas"), "{area_line}");
    let many: Vec<String> = (0..9).map(|i| format!("{i}{}", "x".repeat(200))).collect();
    let behind = Behind {
        sheets: 99_999,
        entries: 99_999,
        read_in_part: many.clone(),
        pointers: many.clone(),
        folder_files: 99_999,
        folders: many.clone(),
        not_checked: many.clone(),
        not_recorded: many,
    };
    let behind_line = crate::tools::overview_behind_line(
        &crate::tools::overview_behind(&behind, 99_999).unwrap(),
    );
    assert!(
        behind_line.chars().count() <= crate::tools::LONG_LINE,
        "{behind_line}"
    );
    // The nearest deadline is a listed line: at the worst it gives way to
    // its "more" line, as the listed findings do.
    let nearest = "  ... 1 more deadlines; see deadlines".len() + 1;
    let deadlines = count_line + worst(&area_line) + worst(&behind_line) + nearest;
    let deadline_line = |l: &str| {
        l.starts_with("deadlines: ")
            || l.starts_with("  by area: ")
            || l.starts_with("  behind: ")
            || l.starts_with("  nearest: ")
    };
    let listed = |l: &str| {
        l.len() > 11
            && l.starts_with("  ")
            && l[2..10].chars().all(|c| c.is_ascii_hexdigit())
            && l.as_bytes()[10] == b' '
    };
    for as_of in ["2026-12-04", "2027-02-15", "2027-06-30"] {
        let e = indexed("640.00", "lease-4711");
        let text = call(&e, "overview", json!({"as_of": as_of}));
        let present: usize = text
            .lines()
            .filter(|l| l.starts_with("sessions:") || l.starts_with("projects:"))
            .map(|l| l.chars().count() + 1)
            .sum();
        let cut: usize = text
            .lines()
            .filter(|l| listed(l))
            .map(|l| l.chars().count() + 1)
            .sum();
        let more = "  ... 99 more findings; see findings".len() + 1;
        let own: usize = text
            .lines()
            .filter(|l| deadline_line(l))
            .map(|l| l.chars().count() + 1)
            .sum();
        let total = text.chars().count() - present - cut - own
            + more
            + sessions
            + projects
            + bank
            + deadlines;
        assert!(
            total <= crate::tools::OVERVIEW_BUDGET,
            "{as_of}: {total} characters at most\n{text}"
        );
    }
}

/// An index that cannot be read is named on the card, in deadlines, files,
/// search and overview; it never looks like an empty index.
#[test]
fn an_unreadable_index_is_named_by_every_reading_tool() {
    let e = indexed("640.00", "lease-4711");
    // The index folder of the test's own copy becomes a file.
    let dir = e.settings.data_dir.join("_europenny/index");
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::write(&dir, "not a folder\n").unwrap();
    let card = call(&e, "subject", json!({"subject": "lease-4711"}));
    assert!(card.contains("\nindex: not read: "), "{card}");
    assert!(card.contains("is not a folder"), "{card}");
    assert!(card.contains("  monthly_rate = 512.40 EUR"), "{card}");
    let text = call(
        &e,
        "deadlines",
        json!({"within_days": 120, "all_areas": true}),
    );
    assert!(text.contains("\nindex: not read: "), "{text}");
    let text = call(&e, "files", json!({"folder": "auto"}));
    assert!(text.starts_with("index: not read: "), "{text}");
    let v: Value = serde_json::from_str(&call(&e, "files", json!({"format": "json"}))).unwrap();
    assert!(
        v["index_notes"][0]
            .as_str()
            .unwrap()
            .starts_with("index: not read: "),
        "{v}"
    );
    let text = call(&e, "overview", json!({}));
    assert!(text.contains("\nindex: not read: "), "{text}");
    let text = call(&e, "search", json!({"query": "Service due"}));
    assert!(
        text.contains("(index not searched: index: not read: "),
        "{text}"
    );
}

/// Index settings that cannot be read leave every entry unchecked, never
/// stale, and say why.
#[test]
fn unreadable_index_settings_leave_entries_unchecked() {
    let e = indexed("640.00", "lease-4711");
    std::fs::write(
        e.settings.data_dir.join("_europenny/europenny.toml"),
        "[index\nroots = \n",
    )
    .unwrap();
    let text = call(&e, "files", json!({"path": "auto/CAR-LEDGER.md"}));
    assert!(
        text.starts_with("index: files not compared with their entries: "),
        "{text}"
    );
    assert!(
        text.contains("state: unchecked (index settings cannot be read);"),
        "{text}"
    );
    let card = call(&e, "subject", json!({"subject": "lease-4711"}));
    assert!(
        card.contains(
            "[indexed: auto/CAR-LEDGER.md, Mileage, unchecked (index settings cannot be read)]"
        ),
        "{card}"
    );
    assert!(!card.contains("stale"), "{card}");
}

/// Sheets that cannot be read do not hide entry deadlines; a list with
/// nothing in it says what was not looked at.
#[test]
fn deadlines_list_entry_deadlines_when_no_sheet_can_be_read() {
    fn spoil(dir: &std::path::Path) {
        for d in std::fs::read_dir(dir).unwrap() {
            let p = d.unwrap().path();
            if p.is_dir() {
                spoil(&p);
            } else if p.parent().is_some_and(|x| x.ends_with("akten"))
                && p.extension().is_some_and(|x| x == "md")
            {
                std::fs::write(&p, "no frontmatter\n").unwrap();
            }
        }
    }
    let e = indexed("640.00", "lease-4711");
    spoil(&e.settings.data_dir);
    let text = call(
        &e,
        "deadlines",
        json!({"within_days": 120, "all_areas": true}),
    );
    assert!(
        text.starts_with("sheets were found but none could be read; their deadlines are missing\ndeadlines from index entries as of 2026-12-04: 0 overdue, 1 due within 120 days\n"),
        "{text}"
    );
    assert!(
        text.contains("2027-03-01 in 87d [lease-4711] Service due - Book the workshop (indexed: auto/CAR-LEDGER.md)"),
        "{text}"
    );
    // Overdue ones too.
    let text = call(
        &e,
        "deadlines",
        json!({"as_of": "2027-04-01", "all_areas": true}),
    );
    assert!(
        text.contains("0 due within 30 days") && text.contains("1 overdue"),
        "{text}"
    );
    // Nothing at all: the answer says what it did not look at.
    let bare = env();
    spoil(&bare.settings.data_dir);
    let text = call(&bare, "deadlines", json!({"all_areas": true}));
    assert!(
        text.contains("; not looked at: 5 files not indexed yet"),
        "{text}"
    );
}

/// A search that finds nothing says what it did not search and where the
/// bank data ends.
#[test]
fn a_search_without_hits_says_what_it_did_not_look_at() {
    let e = env();
    let text = call(&e, "search", json!({"query": "zyxwvut"}));
    // The answer on the first line; the scope line names what was not
    // searched and the sources read in part (a fixture sheet saw page 1 of 2).
    assert!(
        text.starts_with(
            "0 hits for \"zyxwvut\": not read (some papers were not read in full yet)\nscope: "
        ),
        "{text}"
    );
    // In short; the JSON has all of it.
    assert!(
        text.ends_with("; not complete: 5 files not indexed yet, 1 index entries whose file is gone, 3 more (format json)\n"),
        "{text}"
    );
    assert!(text.len() < 300, "{text}");
    let v: Value = serde_json::from_str(&call(
        &e,
        "search",
        json!({"query": "zyxwvut", "format": "json"}),
    ))
    .unwrap();
    assert_eq!(v["not_looked_at"][0], "5 files not indexed yet");
    assert!(
        v["scope"].as_str().unwrap().contains(
            "; not searched or behind: 5 files not indexed yet; 1 index entries whose file is gone; bank data ends 2026-11-30; "
        ),
        "{v}"
    );
    assert_eq!(v["answer"], "not_read");
    // A search with hits ends with the same scope line: silence would
    // claim the unindexed files were searched.
    let text = call(&e, "search", json!({"query": "Leasing"}));
    assert!(!text.lines().next().unwrap().contains("not "), "{text}");
    assert!(
        text.lines()
            .last()
            .unwrap()
            .contains("not complete: 5 files not indexed yet"),
        "{text}"
    );
}

/// Every file below `dir` with its bytes and modification time.
fn snapshot(
    dir: &std::path::Path,
) -> std::collections::BTreeMap<String, (Vec<u8>, std::time::SystemTime)> {
    fn walk(
        root: &std::path::Path,
        dir: &std::path::Path,
        out: &mut std::collections::BTreeMap<String, (Vec<u8>, std::time::SystemTime)>,
    ) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(root, &p, out);
            } else {
                let rel = p.strip_prefix(root).unwrap().to_string_lossy().to_string();
                let modified = std::fs::metadata(&p).unwrap().modified().unwrap();
                out.insert(rel, (std::fs::read(&p).unwrap(), modified));
            }
        }
    }
    let mut out = std::collections::BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

/// One deadline in a sheet and in the ledger is one line that names both,
/// in either area; once the ledger itself is filed, the sheet alone speaks.
#[test]
fn one_deadline_is_one_line_and_a_filed_entry_falls_silent() {
    let e = indexed("640.00", "lease-4711");
    let data = e.settings.data_dir.clone();
    let sheet = |vault: &str, id: &str, extra: &str| {
        let text = format!(
            "---\nid: {id}\ntitle: T\nvault: {vault}\ntype: letter\nsubject: lease-4711\ncounterparty: Beispiel Leasing GmbH\ndoc_date: 2026-12-01\nsource: x\nread: {{extent: full, deadlines: checked}}\nstatus: open\nreviewed: false\n{extra}---\n"
        );
        std::fs::write(data.join(format!("{vault}/akten/{id}.md")), text).unwrap();
    };
    let list = |area: &str| {
        call(
            &e,
            "deadlines",
            json!({"as_of": "2026-12-04", "within_days": 120, "area": area}),
        )
    };
    sheet(
        "wohnen",
        "2026-12-01-x-service",
        "deadlines:\n  - {date: 2027-03-01, what: 'Due: service'}\n",
    );
    let line = "2027-03-01 in 87d [lease-4711] Due: service - Book the workshop (sheet 2026-12-01-x-service; also in auto/CAR-LEDGER.md)";
    for area in ["wohnen", "auto"] {
        let text = list(area);
        assert!(text.contains(line), "{area}: {text}");
        assert_eq!(text.matches("2027-03-01").count(), 1, "{area}: {text}");
    }
    let text = call(&e, "overview", json!({"as_of": "2027-02-15"}));
    assert!(text.contains(" 5 overdue, 1 due within 30 days"), "{text}");

    std::fs::remove_file(data.join("wohnen/akten/2026-12-01-x-service.md")).unwrap();
    assert!(list("auto").contains("(indexed: auto/CAR-LEDGER.md)"));
    let sha = europenny_facts::sha256_file(&data.join("auto/CAR-LEDGER.md")).unwrap();
    let copy = "auto/akten/2026-12-01-x-ledger.md.txt";
    std::fs::copy(data.join("auto/CAR-LEDGER.md"), data.join(copy)).unwrap();
    sheet(
        "auto",
        "2026-12-01-x-ledger",
        &format!(
            "originals:\n  - {{file: {copy}, sha256: {sha}}}\nfacts:\n  - {{key: monthly_rate, value: 640, unit: EUR, level: user}}\n  - {{key: odometer, value: 23400, unit: km, level: user}}\ndeadlines:\n  - {{date: 2027-03-01, what: Service due}}\n"
        ),
    );
    assert!(!list("auto").contains("CAR-LEDGER"), "{}", list("auto"));
    let text = call(&e, "subject", json!({"subject": "lease-4711"}));
    assert!(!text.contains("CAR-LEDGER"), "{text}");
    let text = call(&e, "files", json!({"path": "auto/CAR-LEDGER.md"}));
    assert!(
        text.contains("filed as sheet 2026-12-01-x-ledger"),
        "{text}"
    );
}

/// `subject` with a key gives that fact alone, in text and JSON; an
/// unknown key gets the names on file.
#[test]
fn a_key_is_answered_alone_and_whole() {
    let e = indexed("640.00", "lease-4711");
    let ask = |key: &str, format: &str| {
        call(
            &e,
            "subject",
            json!({"subject": "lease-4711", "key": key, "format": format}),
        )
    };
    let text = ask("leasingrate", "text");
    for part in [
        "  512.40 EUR [document] in 2026-03-20-beispiel-leasing-bestaetigung DISPUTED\n",
        "  note: Page 1\n",
        "  disagrees: 498.00 EUR [document] in 2026-03-02-beispiel-leasing-antrag\n",
        "  disagrees: 640.00 EUR [user] [indexed: auto/CAR-LEDGER.md, Rates]\n",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!text.contains("residual_value"), "{text}");
    let v: Value = serde_json::from_str(&ask("leasingrate", "json")).unwrap();
    assert_eq!(v["card"]["facts"].as_array().unwrap().len(), 1, "{v}");
    let text = ask("colour", "text");
    assert!(
        text.contains("\nkeys on file: monthly_rate, end_date, "),
        "{text}"
    );
}

/// The amount of the sheet with the period spelled out is no difference;
/// the same number for another period is.
#[test]
fn a_named_period_is_no_difference_another_period_is() {
    for (unit, differs) in [("EUR/month", false), ("EUR/year", true)] {
        let e = env();
        let ledger =
            draft("index-car-ledger.md").replacen("unit: EUR", &format!("unit: {unit}"), 1);
        call(&e, "index_write", json!({"draft": ledger}));
        let text = call(&e, "subject", json!({"subject": "lease-4711"}));
        assert_eq!(
            text.contains("differs from the checked"),
            differs,
            "{unit}: {text}"
        );
    }
}

/// Facts as lines of a header; a quarter have a long note.
fn fact_lines(facts: &[(String, String, &str)]) -> String {
    let note = "Page 3, table \\\"Vertragsdaten\\\", printed beside the address of the dealer";
    let line = |(i, (key, value, unit)): (usize, &(String, String, &str))| {
        let unit = if unit.is_empty() {
            String::new()
        } else {
            format!(", unit: {unit}")
        };
        let note = if i % 4 == 0 {
            format!(", note: \"{note}\"")
        } else {
            String::new()
        };
        format!("  - {{key: {key}, value: \"{value}\"{unit}, level: document{note}}}\n")
            .replace(&format!("\"{value}\""), &bare(value))
    };
    facts.iter().enumerate().map(line).collect()
}

/// Numbers and dates without quotes, text with.
fn bare(value: &str) -> String {
    if value.starts_with(|c: char| c.is_ascii_digit()) && !value.contains(' ') {
        value.to_string()
    } else {
        format!("\"{value}\"")
    }
}

/// A lease as real records look, all of it synthetic: three sheets with 66
/// facts under near names of the standard keys, six long refs, thirteen
/// index entries with 23 facts, files nobody read, two bank series.
fn full_lease() -> Env {
    let e = crate::context::testutil::env_without_bank();
    let data = e.settings.data_dir.clone();
    std::fs::remove_dir_all(&data).unwrap();
    std::fs::create_dir_all(data.join("auto/akten")).unwrap();
    let own = |facts: &[(&str, &str, &'static str)], fill: usize, name: &str| {
        let mut out: Vec<(String, String, &'static str)> = facts
            .iter()
            .map(|(k, v, u)| (k.to_string(), v.to_string(), *u))
            .collect();
        for i in 0..fill {
            out.push((format!("{name}_{i:02}"), format!("{}.50", 20 + i), "EUR"));
        }
        out
    };
    let contract = own(
        &[
            ("administration_fee", "95.00", "EUR"),
            ("delivery_place", "Beispielhalle 4, Musterstadt", ""),
            ("extra_km_fee", "0.12", "EUR"),
            ("final_payment_agreed", "none", ""),
            ("finance_rate_net", "312.10", "EUR/month"),
            ("first_debit_date", "2026-04-15", ""),
            ("lease_end_date", "2029-03-14", ""),
            ("lease_start_date", "2026-03-15", ""),
            ("list_price_gross", "58200.00", "EUR"),
            ("mileage_per_year", "15000", "km"),
            ("missing_km_refund", "0.07", "EUR"),
            ("monthly_rate_gross", "449.80", "EUR/month"),
            ("monthly_rate_net", "377.98", "EUR/month"),
            ("service_rate_net", "41.20", "EUR/month"),
            ("term_months", "36", "months"),
            ("tyre_rate_net", "24.68", "EUR/month"),
            ("vehicle_model", "Q 510 Kombi", ""),
        ],
        11,
        "small_print_amount",
    );
    let handover = own(
        &[
            ("handover_date", "2026-03-15", ""),
            ("mileage_at_handover", "12", "km"),
            ("keys_handed_over", "2", ""),
        ],
        17,
        "handover_position",
    );
    let letter = own(
        &[("insurance_minimum_cover", "100000000", "EUR")],
        17,
        "letter_position",
    );
    assert_eq!(contract.len() + handover.len() + letter.len(), 66);
    let refs = "refs:\n  application_reference: ANTRAG-2026-000482-BEISPIEL\n  contract_number: LV-2026-00048213-MUSTER\n  customer_number: KD-900817264-BEISPIEL\n  dealer_order_number: BESTELLUNG-55-004711\n  mandate_reference: MANDAT-LV-2026-00048213-01\n  vehicle_identification_number: XXX0000000SYNTH01\n";
    let full = "read: {extent: full, deadlines: checked}\n";
    let part = "read: {extent: partial, parts: \"pages 1 to 3 of 9, not the annexes\", deadlines: not_checked}\n";
    for (id, refs, read, facts, due) in [
        (
            "2026-02-10-beispiel-leasing-gesellschaft-vertrag",
            refs,
            part,
            &contract,
            "deadlines:\n  - {date: 2028-12-14, what: Tell the lessor whether the car is bought or returned, action: Write to the lessor}\n",
        ),
        (
            "2026-03-15-beispiel-autohaus-uebergabeprotokoll",
            "",
            full,
            &handover,
            "deadlines:\n  - {date: 2027-03-15, what: First service due, action: Book the workshop}\n",
        ),
        (
            "2026-04-02-beispiel-leasing-gesellschaft-begruessung",
            "",
            part,
            &letter,
            "",
        ),
    ] {
        let text = format!(
            "---\nid: {id}\ntitle: Lease paper\nvault: auto\ntype: letter\nsubject: lease-0815\nsubject_type: lease\ncounterparty: Beispiel Leasing Gesellschaft mbH\ndoc_date: {}\nsource: mail:synthetic\n{refs}{read}status: open\nreviewed: false\nfacts:\n{}{due}---\nSynthetic.\n",
            &id[..10],
            fact_lines(facts)
        );
        std::fs::write(data.join(format!("auto/akten/{id}.md")), text).unwrap();
    }
    let mut fact = 0;
    for i in 0..13 {
        let path = format!(
            "auto/notizen/2026-{:02}-notiz-zum-leasing-{i:02}.md",
            i % 9 + 1
        );
        std::fs::create_dir_all(data.join("auto/notizen")).unwrap();
        std::fs::write(data.join(&path), format!("synthetic note {i}\n")).unwrap();
        // The last two name the subject and state nothing.
        let mut facts = String::new();
        for _ in 0..if i < 10 { 2 } else { 3 * usize::from(i == 10) } {
            facts.push_str(&format!(
                "  - {{key: noted_detail_{fact:02}, value: \"as told by the dealer, version {fact}\", level: user, subject: lease-0815, where: Notes}}\n"
            ));
            fact += 1;
        }
        let facts = if facts.is_empty() {
            String::new()
        } else {
            format!("facts:\n{facts}")
        };
        let entry = format!(
            "---\npath: {path}\nread: {{extent: partial, parts: \"the first page\", deadlines: not_checked}}\nkind: note\ntitle: Note {i}\nsummary: A synthetic note on the lease and what the dealer said about it.\nsubjects: [lease-0815]\n{facts}---\n"
        );
        call(&e, "index_write", json!({"draft": stamped(&e, &entry)}));
    }
    assert_eq!(fact, 23);
    for i in 0..7 {
        std::fs::write(data.join(format!("auto/scan-{i}.txt")), format!("scan {i}")).unwrap();
    }
    let profile = europenny_bank::Profile::from_toml_str(
        "name = \"beispielbank\"\ndelimiter = \";\"\ndate_format = \"yyyy-mm-dd\"\ncurrency = \"EUR\"\n[amount]\ndecimal_separator = \",\"\n[columns]\nbooking_date = \"Buchung\"\namount = \"Betrag\"\npayee = \"Name\"\npurpose = \"Zweck\"\nkind = \"Art\"\naccount_id = \"Konto\"\n[kinds]\n\"Lastschrift\" = \"direct_debit\"\n",
    )
    .unwrap();
    let mut csv = String::from("Buchung;Betrag;Name;Zweck;Art;Konto\n");
    for month in 4..=11 {
        csv.push_str(&format!(
            "2026-{month:02}-15;-449,80;Beispiel Leasing Gesellschaft mbH;Rate LV-2026-00048213-MUSTER;Lastschrift;DE00100000000000000022\n"
        ));
    }
    let rows = europenny_bank::parse_csv(csv.as_bytes(), &profile).unwrap();
    std::fs::create_dir_all(e.settings.db_path.parent().unwrap()).unwrap();
    europenny_bank::Store::open(&e.settings.db_path)
        .unwrap()
        .import(&rows, "lease.csv", "2026-12-04T07:00:00Z")
        .unwrap();
    e
}

/// Whatever stands around them, the facts a person asks first are on the
/// card.
#[test]
fn the_first_facts_are_certain_of_their_room() {
    let e = full_lease();
    let text = call(&e, "subject", json!({"subject": "lease-0815"}));
    eprintln!("{} characters:\n{text}", text.chars().count());
    for line in [
        "  monthly_rate_gross = 449.80 EUR/month\n",
        "  monthly_rate_net = 377.98 EUR/month\n",
        "  mileage_per_year = 15000 km\n",
        "  term_months = 36 months\n",
        "  end_date = 2029-03-14\n",
        "  first_instalment_date = 2026-04-15\n",
        "  excess_km_charge = 0.12 EUR",
        "agrees: monthly_rate_gross = booked 449.80 EUR",
        "2027-03-15 in 101d: First service due",
        "2028-12-14 in ",
    ] {
        assert!(text.contains(line), "{line}: {text}");
    }
    let facts = text
        .lines()
        .filter(|l| l.starts_with("  ") && l.contains(" = "));
    assert!(facts.count() >= 12, "{text}");
    let at = |s: &str| text.find(s).unwrap();
    assert!(at("monthly_rate_gross =") < at("monthly_rate_net ="));
    let card = &text[..at("\nscope: ")];
    assert!(card.chars().count() <= crate::card::CARD_BUDGET, "{text}");
    // Two refs, few names, counts instead of file names.
    let head = text.lines().next().unwrap();
    assert!(
        head.contains("contract_number=LV-2026-00048213-MUSTER"),
        "{head}"
    );
    assert!(head.ends_with(" and 4 more"), "{head}");
    for l in text.lines().filter(|l| l.contains("ask with key: ")) {
        assert!(
            l.split(": ").nth(1).unwrap().split(", ").count() <= 10,
            "{l}"
        );
    }
    let scope = text.lines().find(|l| l.starts_with("scope: ")).unwrap();
    assert!(
        !scope.contains("notiz") && !scope.contains("2026-"),
        "{scope}"
    );
    assert!(scope.chars().count() < 300, "{scope}");
}

/// A key that is not on file is answered with the close ones and their
/// values; one with none gets a few names, in the JSON answer too.
#[test]
fn a_near_key_is_answered_with_its_value() {
    let e = full_lease();
    let ask = |key: &str, format: &str| {
        let a = json!({"subject": "lease-0815", "key": key, "format": format});
        call(&e, "subject", a)
    };
    let text = ask("monthly_rate", "text");
    assert!(
        text.starts_with("monthly_rate: no fact of that name; close ones on file; not read (some papers were not read in full yet)\n  monthly_rate_gross = 449.80 EUR/month (2026-02-10-beispiel-leasing-gesellschaft-vertrag)\n  monthly_rate_net = 377.98 EUR/month ("),
        "{text}"
    );
    let v: Value = serde_json::from_str(&ask("monthly_rate", "json")).unwrap();
    assert_eq!(v["answer"], "no_such_key");
    assert_eq!(v["coverage"]["near"][0], "monthly_rate_gross");
    assert!(v["card"]["facts"].as_array().unwrap().len() >= 2, "{v}");
    let text = ask("colour", "text");
    assert!(text.starts_with("colour: not read ("), "{text}");
    let names = text
        .lines()
        .find(|l| l.starts_with("keys on file: "))
        .unwrap();
    assert_eq!(names.split(", ").count(), 10, "{names}");
    assert!(names.ends_with(" and 79 more"), "{names}");
    let v: Value = serde_json::from_str(&ask("colour", "json")).unwrap();
    let named = v["coverage"]["keys_on_file"].as_str().unwrap();
    assert!(named.starts_with("monthly_rate_gross, "), "{named}");
}
