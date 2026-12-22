//! The four answers (docs/COVERAGE.md) through the tools, on small
//! synthetic data folders inside each test's own temporary folder: for
//! `search`, `deadlines`, the subject card and the overview, in text and
//! JSON, each reachable and each distinct. Principle 5: silence means
//! checked, so an empty answer says which kind of empty it is.

use serde_json::{Map, Value, json};

use crate::answer::Answer;
use crate::context::testutil::{Env, env, env_without_bank};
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

fn json_of(e: &Env, name: &str, mut v: Value) -> Value {
    v["format"] = json!("json");
    serde_json::from_str(&call(e, name, v)).unwrap()
}

const SHEET: &str = "wohnen/akten/2026-11-01-beispiel-miete.md";

/// A data folder with one synthetic sheet of the subject `miete-beispiel`,
/// its reading record `read` (a whole header line), and `extra` fact lines.
fn folder(read: &str, extra: &str) -> Env {
    let e = env_without_bank();
    let data = e.settings.data_dir.clone();
    std::fs::remove_dir_all(&data).unwrap();
    std::fs::create_dir_all(data.join("wohnen/akten")).unwrap();
    let text = format!(
        "---\nid: 2026-11-01-beispiel-miete\ntitle: Rent letter\nvault: wohnen\ntype: letter\nsubject: miete-beispiel\ncounterparty: Beispiel Hausverwaltung GmbH\ndoc_date: 2026-11-01\nsource: mail:synthetic\n{read}\nstatus: open\nreviewed: false\nfacts:\n  - {{key: monthly_rent, value: 900.00, unit: EUR, level: document}}\n{extra}---\nSynthetic rent letter.\n"
    );
    std::fs::write(data.join(SHEET), text).unwrap();
    e
}

const FULL: &str = "read: {extent: full, deadlines: checked}";

/// Everything read in full: an empty answer is `not found`.
fn not_found() -> Env {
    folder(FULL, "")
}

/// The sheet's record says one page of five was read.
fn not_read() -> Env {
    folder(
        "read: {extent: partial, parts: \"page 1 of 5\", deadlines: not_checked}",
        "",
    )
}

/// A file of the area is not indexed.
fn not_covered() -> Env {
    let e = folder(FULL, "");
    std::fs::write(e.settings.data_dir.join("wohnen/notizen.txt"), "synthetic").unwrap();
    e
}

/// An area folder that exists but holds no data.
fn empty_area() -> Env {
    let e = folder(FULL, "");
    std::fs::create_dir_all(e.settings.data_dir.join("garten")).unwrap();
    e
}

/// The notice date is stored as unknown.
fn unknown() -> Env {
    folder(
        FULL,
        "  - {key: notice_date, value: unknown, level: document, note: \"page 2 cut off\"}\n",
    )
}

/// Each answer's text names it and none of the others.
fn only(text: &str, answer: Answer) {
    for other in [
        Answer::NotFound,
        Answer::NotCovered,
        Answer::NotRead,
        Answer::Unknown,
    ] {
        assert_eq!(
            text.contains(other.explained()),
            other == answer,
            "{:?} expected:\n{text}",
            answer
        );
    }
}

#[test]
fn search_gives_each_of_the_four_answers() {
    for (e, query, answer, wire) in [
        (not_found(), "kaution", Answer::NotFound, "not_found"),
        (not_read(), "kaution", Answer::NotRead, "not_read"),
        (not_covered(), "kaution", Answer::NotCovered, "not_covered"),
        (unknown(), "notice_date", Answer::Unknown, "unknown"),
    ] {
        let text = call(&e, "search", json!({"query": query}));
        only(text.lines().next().unwrap(), answer);
        assert!(
            text.lines()
                .last()
                .unwrap()
                .starts_with("scope: 1 sheet, 0 index entries"),
            "{text}"
        );
        let v = json_of(&e, "search", json!({"query": query}));
        assert_eq!(v["answer"], wire, "{v}");
        assert!(v["scope"].as_str().unwrap().starts_with("scope: "), "{v}");
    }
    // The partly read sheet is named with what was read.
    let v = json_of(&not_read(), "search", json!({"query": "kaution"}));
    let text = v["scope"].as_str().unwrap();
    assert!(
        text.contains("1 source read in part (2026-11-01-beispiel-miete (page 1 of 5))"),
        "{text}"
    );
    let text = call(&not_covered(), "search", json!({"query": "kaution"}));
    assert!(
        text.contains("not complete: 1 files not indexed yet"),
        "{text}"
    );
    // A hit is found, and the search still ends with its scope.
    let text = call(&not_found(), "search", json!({"query": "monthly_rent"}));
    assert!(
        text.starts_with("1 hit for \"monthly_rent\" (payees not searched"),
        "{text}"
    );
    assert!(
        text.ends_with("scope: 1 sheet, 0 index entries\n"),
        "{text}"
    );
}

#[test]
fn deadlines_give_each_of_the_four_answers() {
    for (e, area, answer, wire) in [
        (not_found(), "wohnen", Answer::NotFound, "not_found"),
        (not_read(), "wohnen", Answer::NotRead, "not_read"),
        (not_covered(), "wohnen", Answer::NotCovered, "not_covered"),
        // An area that exists but holds no data at all.
        (empty_area(), "garten", Answer::NotCovered, "not_covered"),
        (unknown(), "wohnen", Answer::Unknown, "unknown"),
    ] {
        let text = call(&e, "deadlines", json!({"area": area}));
        only(text.lines().next().unwrap(), answer);
        assert!(
            text.lines()
                .last()
                .unwrap()
                .starts_with(&format!("scope: area {area}: ")),
            "{text}"
        );
        let v = json_of(&e, "deadlines", json!({"area": area}));
        assert_eq!(v["answer"], wire, "{v}");
        assert_eq!(v["items"], json!([]), "{v}");
        let v = json_of(&e, "deadlines", json!({"all_areas": true}));
        assert!(
            v["scope"]["line"]
                .as_str()
                .unwrap()
                .starts_with("scope: all areas: ")
        );
    }
    let text = call(&not_read(), "deadlines", json!({"area": "wohnen"}));
    assert!(
        text.contains("1 source read in part (2026-11-01-beispiel-miete (page 1 of 5)): their deadlines are not known"),
        "{text}"
    );
    let text = call(&unknown(), "deadlines", json!({"area": "wohnen"}));
    assert!(
        text.contains(
            "1 date stored as unknown (miete-beispiel.notice_date (2026-11-01-beispiel-miete))"
        ),
        "{text}"
    );
}

#[test]
fn the_card_gives_each_of_the_four_answers_for_a_key() {
    let subject = "miete-beispiel";
    for (e, key, answer, wire) in [
        (not_found(), "deposit", Answer::NotFound, "not_found"),
        (not_read(), "deposit", Answer::NotRead, "not_read"),
        (not_covered(), "deposit", Answer::NotCovered, "not_covered"),
        (unknown(), "notice_date", Answer::Unknown, "unknown"),
    ] {
        let text = call(&e, "subject", json!({"subject": subject, "key": key}));
        only(text.lines().next().unwrap(), answer);
        assert!(text.starts_with(&format!("{key}: ")), "{text}");
        assert!(
            text.lines()
                .last()
                .unwrap()
                .starts_with("scope: subject miete-beispiel: 1 sheet, 0 index entries"),
            "{text}"
        );
        let v = json_of(&e, "subject", json!({"subject": subject, "key": key}));
        assert_eq!(v["answer"], wire, "{v}");
        assert_eq!(v["coverage"]["answer"], wire, "{v}");
    }
    // Found, with its value and source.
    let text = call(
        &not_found(),
        "subject",
        json!({"subject": subject, "key": "monthly_rent"}),
    );
    assert!(
        text.starts_with("monthly_rent: found: 900.00 EUR (2026-11-01-beispiel-miete)\n"),
        "{text}"
    );
    // A subject nothing names is no such subject: an answer, not an
    // error, and none of the four.
    let e = not_found();
    let text = call(&e, "subject", json!({"subject": "garten-x"}));
    assert_eq!(
        text,
        "garten-x: no such subject (no sheet and no index entry names it); closest: miete-beispiel\n"
    );
    let v = json_of(&e, "subject", json!({"subject": "garten-x"}));
    assert_eq!(v["answer"], "no_such_subject");
    assert_eq!(v["closest"], json!(["miete-beispiel"]));
}

#[test]
fn the_overview_gives_each_of_the_four_answers_for_deadlines() {
    for (e, answer, wire) in [
        (not_found(), Answer::NotFound, "not_found"),
        (not_read(), Answer::NotRead, "not_read"),
        (not_covered(), Answer::NotCovered, "not_covered"),
        (unknown(), Answer::Unknown, "unknown"),
    ] {
        let text = call(&e, "overview", json!({}));
        let line = text.lines().find(|l| l.starts_with("deadlines: ")).unwrap();
        only(line, answer);
        let v = json_of(&e, "overview", json!({}));
        assert_eq!(v["facts"]["deadlines_answer"], wire, "{v}");
    }
    let text = call(&not_read(), "overview", json!({}));
    assert!(
        text.contains("\n  behind: 1 source read in part: their deadlines are not known\n"),
        "{text}"
    );
    let text = call(&unknown(), "overview", json!({}));
    assert!(
        text.contains("\n  behind: 1 date stored as unknown\n"),
        "{text}"
    );
}

/// Acceptance: a stored sheet from before `read` with `pages_seen: page 1
/// of 5` still loads, counts as read in part, and a fact asked for that
/// stands on a later page is `not read`, never `not found`.
#[test]
fn an_old_sheet_read_in_part_answers_not_read() {
    let e = folder("pages_seen: page 1 of 5", "");
    let text = call(
        &e,
        "subject",
        json!({"subject": "miete-beispiel", "key": "deposit"}),
    );
    assert!(text.starts_with("deposit: not read"), "{text}");
    assert!(text.contains("keys on file: monthly_rent\n"), "{text}");
    let text = call(&e, "search", json!({"query": "kaution"}));
    assert!(
        text.starts_with("0 hits for \"kaution\": not read"),
        "{text}"
    );
}

/// Acceptance: a folder entry over twelve files is a pointer; asked for
/// the area's deadlines the answer is `not read`, with the count.
#[test]
fn a_folder_entry_leaves_its_files_deadlines_unknown() {
    let e = not_found();
    let data = e.settings.data_dir.clone();
    std::fs::create_dir_all(data.join("wohnen/scans")).unwrap();
    for i in 0..12 {
        std::fs::write(
            data.join(format!("wohnen/scans/scan-{i:02}.txt")),
            format!("synthetic {i}"),
        )
        .unwrap();
    }
    let stat = json_of(&e, "index_stat", json!({"path": "wohnen/scans/"}));
    let draft = format!(
        "---\npath: wohnen/scans/\nsource_sha256: {}\nread: {{extent: pointer, deadlines: not_checked}}\nkind: export\ntitle: Scans\nsummary: Twelve synthetic scans, not read one by one.\nsubjects: [miete-beispiel]\n---\n",
        stat["source_sha256"].as_str().unwrap()
    );
    call(&e, "index_write", json!({"draft": draft}));
    let text = call(&e, "deadlines", json!({"area": "wohnen"}));
    only(text.lines().next().unwrap(), Answer::NotRead);
    assert!(
        text.contains("12 files indexed as pointers only (12 below folder entries): their deadlines are not known"),
        "{text}"
    );
    let text = call(&e, "overview", json!({}));
    assert!(
        text.contains(
            "\n  behind: 12 files indexed as pointers only: their deadlines are not known\n"
        ),
        "{text}"
    );
}

/// Without an area `deadlines` gives counts per area and asks; with
/// `all_areas` it lists every item.
#[test]
fn deadlines_without_an_area_count_and_ask() {
    let e = env();
    let text = call(&e, "deadlines", json!({"within_days": 120}));
    assert!(
        text.starts_with("deadlines as of 2026-12-04: 1 overdue, 4 due within 120 days\nby area: "),
        "{text}"
    );
    assert!(text.contains("\nfor the items give area ("), "{text}");
    assert!(!text.contains("Mileage declaration"), "{text}");
    let v = json_of(&e, "deadlines", json!({"within_days": 120}));
    assert!(v.get("items").is_none(), "{v}");
    assert!(!v["by_area"].as_array().unwrap().is_empty(), "{v}");
    let all = call(
        &e,
        "deadlines",
        json!({"within_days": 120, "all_areas": true}),
    );
    assert!(all.contains("Mileage declaration"), "{all}");
    let auto = call(&e, "deadlines", json!({"within_days": 120, "area": "auto"}));
    assert!(
        auto.starts_with("deadlines in auto as of 2026-12-04: "),
        "{auto}"
    );
    assert!(auto.contains("Mileage declaration"), "{auto}");
    let out = call_tool(
        &e.ctx(),
        "deadlines",
        Some(&args(json!({"area": "auto", "all_areas": true}))),
    );
    assert!(out.is_error, "{}", out.text);
}

/// Review C1: a wrong area is no coverage statement. Areas match in any
/// case; an area that does not exist answers `no such area` with the
/// closest names, never one of the four answers.
#[test]
fn a_wrong_area_is_no_such_area() {
    let e = not_found();
    let text = call(&e, "deadlines", json!({"area": "Wohnen"}));
    only(text.lines().next().unwrap(), Answer::NotFound);
    assert!(text.starts_with("deadlines in wohnen as of "), "{text}");
    assert!(text.contains("\nscope: area wohnen: 1 sheet"), "{text}");
    let text = call(&e, "deadlines", json!({"area": "wohnn"}));
    assert_eq!(
        text,
        "wohnn: no such area (not a folder of the data folder); closest: wohnen\n"
    );
    for a in [
        Answer::NotFound,
        Answer::NotCovered,
        Answer::NotRead,
        Answer::Unknown,
    ] {
        assert!(!text.contains(a.explained()), "{text}");
    }
    let v = json_of(&e, "deadlines", json!({"area": "wohnn"}));
    assert_eq!(v["answer"], "no_such_area");
    assert_eq!(v["closest"], json!(["wohnen"]));
    assert_eq!(v["area"], "wohnn");
}

/// A sheet with no reading record and a file not indexed.
fn no_record_and_unindexed() -> Env {
    let e = folder("", "");
    std::fs::write(e.settings.data_dir.join("wohnen/notizen.txt"), "synthetic").unwrap();
    e
}

/// A sheet read in part, a file not indexed and a date stored as unknown.
fn all_at_once() -> Env {
    let e = folder(
        "read: {extent: partial, parts: \"page 1 of 5\", deadlines: not_checked}",
        "  - {key: notice_date, value: unknown, level: document, note: \"page 2 cut off\"}\n",
    );
    std::fs::write(e.settings.data_dir.join("wohnen/notizen.txt"), "synthetic").unwrap();
    e
}

/// Review C1, item 7: when several answers apply, the order of
/// docs/COVERAGE.md holds on every surface: unknown before not read before
/// not covered before not found; a source with no reading record is not
/// read.
#[test]
fn the_precedence_holds_on_every_surface() {
    let cases = [
        // Read in part and a file not indexed: not read.
        (
            not_read_and_unindexed(),
            "deposit",
            Answer::NotRead,
            "not_read",
        ),
        // No reading record and a file not indexed: not read.
        (
            no_record_and_unindexed(),
            "deposit",
            Answer::NotRead,
            "not_read",
        ),
        // All of them and a date stored as unknown: unknown.
        (all_at_once(), "notice_date", Answer::Unknown, "unknown"),
    ];
    for (e, key, answer, wire) in cases {
        // search
        let query = if answer == Answer::Unknown {
            "notice_date"
        } else {
            "kaution"
        };
        let text = call(&e, "search", json!({"query": query}));
        only(text.lines().next().unwrap(), answer);
        assert_eq!(
            json_of(&e, "search", json!({"query": query}))["answer"],
            wire
        );
        // deadlines
        let text = call(&e, "deadlines", json!({"area": "wohnen"}));
        only(text.lines().next().unwrap(), answer);
        assert_eq!(
            json_of(&e, "deadlines", json!({"area": "wohnen"}))["answer"],
            wire
        );
        // the subject card
        let q = json!({"subject": "miete-beispiel", "key": key});
        let text = call(&e, "subject", q.clone());
        only(text.lines().next().unwrap(), answer);
        assert_eq!(json_of(&e, "subject", q)["answer"], wire);
        // the overview
        let text = call(&e, "overview", json!({}));
        let line = text.lines().find(|l| l.starts_with("deadlines: ")).unwrap();
        only(line, answer);
        assert_eq!(
            json_of(&e, "overview", json!({}))["facts"]["deadlines_answer"],
            wire
        );
    }
    // The no-record sheet is named with the reason.
    let text = call(
        &no_record_and_unindexed(),
        "deadlines",
        json!({"area": "wohnen"}),
    );
    assert!(
        text.contains("1 source with no reading record (written before reading was recorded) (2026-11-01-beispiel-miete)"),
        "{text}"
    );
}

/// A sheet read in part and a file not indexed.
fn not_read_and_unindexed() -> Env {
    let e = not_read();
    std::fs::write(e.settings.data_dir.join("wohnen/notizen.txt"), "synthetic").unwrap();
    e
}

/// Rent bookings (date, purpose) of 900.00 in a store of their own.
fn rent_store(rows: &[(&str, &str)]) -> Env {
    let e = env_without_bank();
    let profile = europenny_bank::Profile::from_toml_str(
        "name = \"beispielbank\"\ndelimiter = \";\"\ndate_format = \"yyyy-mm-dd\"\ncurrency = \"EUR\"\n[amount]\ndecimal_separator = \",\"\n[columns]\nbooking_date = \"Buchung\"\namount = \"Betrag\"\npayee = \"Name\"\npurpose = \"Zweck\"\nkind = \"Art\"\naccount_id = \"Konto\"\n[kinds]\n\"Dauerauftrag\" = \"standing_order\"\n\"Entgelt\" = \"other\"\n",
    )
    .unwrap();
    let mut csv = String::from("Buchung;Betrag;Name;Zweck;Art;Konto\n");
    for (date, purpose) in rows {
        csv.push_str(&format!(
            "{date};-900,00;Vermietung Beispielhof;{purpose};Dauerauftrag;DE00100000000000000022\n"
        ));
    }
    csv.push_str(
        "2026-12-03;-1,00;Beispielbank Kontoentgelt;Entgelt;Entgelt;DE00100000000000000022\n",
    );
    let rows = europenny_bank::parse_csv(csv.as_bytes(), &profile).unwrap();
    europenny_bank::Store::open(&e.settings.db_path)
        .unwrap()
        .import(&rows, "rent.csv", "2026-12-04T07:00:00Z")
        .unwrap();
    e
}

/// Two October transfers and none in November: the digest asks only when
/// both name October, and the overview's cut line still says why.
#[test]
fn the_digest_asks_about_two_bookings_that_name_one_month() {
    for (extra, asks) in [("Miete Oktober", true), ("Miete November", false)] {
        let mut rows = vec![
            ("2026-01-01", "Miete"),
            ("2026-02-02", "Miete"),
            ("2026-03-02", "Miete"),
            ("2026-04-01", "Miete"),
            ("2026-05-01", "Miete"),
            ("2026-06-01", "Miete"),
            ("2026-07-01", "Miete"),
            ("2026-08-03", "Miete"),
            ("2026-09-01", "Miete"),
            ("2026-10-01", "Miete Oktober"),
        ];
        rows.extend([("2026-10-06", extra), ("2026-12-01", "Miete")]);
        let e = rent_store(&rows);
        let doubt = "two bookings (2026-10-01, 2026-10-06) both name 2026-10";
        let v = json_of(&e, "digest", json!({}));
        let bank = v["digest"]["needs_you"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["title"] == "bank");
        assert_eq!(
            bank.is_some_and(|s| s["lines"].to_string().contains(doubt)),
            asks,
            "{v:#}"
        );
        let text = call(&e, "digest", json!({}));
        assert_eq!(text.contains(doubt), asks, "{text}");
        let text = call(&e, "overview", json!({}));
        assert_eq!(text.contains(doubt), asks, "{text}");
        // Months later, with the same bookings: nothing reminds of it, and
        // only an allocation without a doubt says that a booking settled it.
        let late = json!({"as_of": "2027-04-20"});
        assert!(!call(&e, "digest", late.clone()).contains(doubt));
        let text = call(&e, "findings", late.clone());
        assert!(!text.contains(doubt), "{text}");
        let mut full = late;
        full["include_history"] = json!(true);
        full["format"] = json!("json");
        let v = json_of(&e, "findings", full);
        let gap = v["findings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["kind"] == "missing_payment" && f["expected_date"] == "2026-11-01")
            .unwrap();
        assert_eq!(gap["historic"], true);
        assert_eq!(gap["message"].to_string().contains(doubt), asks);
        let state = if asks { "open" } else { "resolved_by_evidence" };
        assert_eq!(gap["state"], state, "{gap:#}");
        assert_eq!(v["resolved_by_evidence"], i32::from(!asks));
        assert!(v["historic"].as_u64().unwrap() >= u64::from(asks), "{v:#}");
    }
}
