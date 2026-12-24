//! A stranger's first two chats, from an empty folder to a filed paper and
//! a noted decision: what the hook says, what the tools answer, and that
//! nobody had to name a folder, an inbox or a vault first.

use serde_json::{Map, Value, json};

use crate::context::{BankCache, Ctx, ServerRun, Settings};

const DRAFT: &str = "---
id: 2026-12-01-example-energy-contract
title: Electricity contract
vault: home
type: contract
subject: electricity-example-energy
counterparty: Example Energy Ltd
doc_date: 2026-12-01
received: 2026-12-02
pages_seen: page 1 of 1
read: {extent: full, deadlines: checked}
status: open
reviewed: false
facts:
  - {key: monthly_fee, value: 80.00, unit: EUR, level: document}
deadlines:
  - {date: 2026-12-31, what: \"Notice period ends\", action: \"Decide whether to cancel\"}
---
Synthetic contract.
";

fn call(s: &Settings, name: &str, args: Value) -> String {
    let (cache, run) = (BankCache::new(), ServerRun::new());
    let ctx = ctx(s, &cache, &run);
    let map = match args {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    let out = crate::call_tool(&ctx, name, Some(&map));
    eprintln!("--- {name}\n{}", out.text);
    assert!(!out.is_error, "{name}: {}", out.text);
    out.text
}

fn ctx<'a>(settings: &'a Settings, cache: &'a BankCache, run: &'a ServerRun) -> Ctx<'a> {
    Ctx {
        settings,
        today: crate::context::testutil::d("2026-12-04"),
        now: "2026-12-04T10:00:00Z".into(),
        cache,
        run,
    }
}

fn brief(s: &Settings) -> String {
    let (cache, run) = (BankCache::new(), ServerRun::new());
    let b = crate::start_brief(&ctx(s, &cache, &run), false).unwrap();
    eprintln!("--- brief\n{b}");
    b
}

/// Without the person a full path is refused by the name of the rule,
/// before the file is looked at; paths longer than other arguments pass
/// the length check.
#[test]
fn only_the_full_profile_takes_a_full_path() {
    let tmp = crate::context::testutil::link_free_tempdir();
    let data = tmp.path().join("papers");
    europenny_sessions::ensure_data_dir(&data).unwrap();
    let long = format!(
        "{}/{}/x.pdf",
        crate::text::one_line(&europenny_intake::shown(tmp.path())),
        "folder/".repeat(60)
    );
    for (profile, why) in [
        (crate::ToolProfile::ReadOnly, "without the person"),
        (crate::ToolProfile::Unattended, "without the person"),
        (crate::ToolProfile::Full, "is not there"),
    ] {
        let mut s = Settings::new(&data);
        s.profile = profile;
        let t = call(
            &s,
            "sheet_check",
            json!({"draft": DRAFT, "originals": [long.replace("//", "/")]}),
        );
        assert!(t.contains(why), "{t}");
    }
}

/// A run without the person on a folder nobody set up: refused, and the
/// person's own `Eingang` is as it was, also when the run comes again.
#[test]
fn an_unattended_run_never_adopts_a_folder() {
    let tmp = crate::context::testutil::link_free_tempdir();
    let data = tmp.path().join("papers");
    std::fs::create_dir_all(data.join("Eingang")).unwrap();
    std::fs::write(data.join("Eingang/doc.jpg"), "MINE").unwrap();
    for _ in 0..2 {
        let mut s = Settings::new(&data);
        s.profile = crate::ToolProfile::Unattended;
        let (cache, run) = (BankCache::new(), ServerRun::new());
        let ctx = ctx(&s, &cache, &run);
        for (name, args) in [
            ("inbox", json!({})),
            (
                "sheet_check",
                json!({"draft": DRAFT, "originals": ["Eingang/doc.jpg"]}),
            ),
            (
                "sheet_write",
                json!({"draft": DRAFT, "originals": ["Eingang/doc.jpg"], "receipt": "r2-x"}),
            ),
            ("inbox_pull", json!({})),
            (
                "inbox_note",
                json!({"file": "Eingang/doc.jpg", "note": "x"}),
            ),
        ] {
            let Value::Object(map) = args else {
                unreachable!()
            };
            let out = crate::call_tool(&ctx, name, Some(&map));
            assert!(
                out.is_error && out.text.contains("never set up"),
                "{name}: {}",
                out.text
            );
        }
    }
    let names: Vec<_> = std::fs::read_dir(&data)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names, ["Eingang"]);
    // Set up with the person: theirs stays theirs, for the run too.
    europenny_sessions::ensure_data_dir(&data).unwrap();
    let mut s = Settings::new(&data);
    s.profile = crate::ToolProfile::Unattended;
    assert_eq!(s.inbox_dir, "inbox");
    let t = call(
        &s,
        "sheet_check",
        json!({"draft": DRAFT, "originals": ["Eingang/doc.jpg"]}),
    );
    assert!(t.contains("is not in the inbox"), "{t}");
    assert_eq!(
        std::fs::read(data.join("Eingang/doc.jpg")).unwrap(),
        b"MINE"
    );
}

#[test]
fn a_strangers_first_two_chats() {
    let base = if cfg!(windows) {
        std::env::temp_dir()
    } else {
        std::fs::canonicalize(std::env::temp_dir()).unwrap()
    };
    let tmp = tempfile::Builder::new()
        .prefix("europenny-test-stranger-")
        .tempdir_in(base)
        .unwrap();
    let data = tmp.path().join("papers");
    let chats = tmp.path().join("projects/p");
    std::fs::create_dir_all(&chats).unwrap();
    let start = |id: &str| {
        let t = chats.join(format!("{id}.jsonl"));
        let said = "I want to keep this contract for another year.";
        std::fs::write(
            &t,
            json!({"type": "user", "timestamp": "2026-12-04T09:30:00Z", "isSidechain": false,
                "origin": {"kind": "human", "promptSource": "typed"},
                "message": {"role": "user", "content": said}})
            .to_string(),
        )
        .unwrap();
        let input =
            json!({"session_id": id, "transcript_path": t, "hook_event_name": "SessionStart"});
        europenny_sessions::mark_start(
            &data,
            input.to_string().as_bytes(),
            "2026-12-04T09:00:00.000Z",
            false,
        )
        .unwrap()
    };

    // The first chat: the folder is made, the person is told once.
    let first = start("chat-1");
    assert!(first.made);
    let told = first.person.unwrap();
    eprintln!("--- person\n{told}");
    assert!(told.contains("created just now") && told.contains("archive = false"));
    let s = Settings::new(&data);
    assert_eq!(
        (s.inbox_dir.as_str(), s.sheets_dir.as_str()),
        ("inbox", "sheets")
    );
    assert_eq!(brief(&s), crate::NOTHING_RECORDED);
    let empty = call(&s, "overview", json!({}));
    assert!(empty.contains("nothing is on file yet"));
    // The guided start first, then what a person can begin with.
    let at = |w: &str| empty.find(w).unwrap_or_else(|| panic!("{w}: {empty}"));
    assert!(at("(setup)") < at("a project or a decision, at work or at home"));
    assert!(at("(session_guide)") < at("(intake_guide)"));
    assert!(at("(intake_guide)") < at("(statement_guide)"));

    // A paper from Downloads: checked, filed, still in Downloads.
    let paper = tmp.path().join("Downloads").join("Contract (1).pdf");
    std::fs::create_dir(paper.parent().unwrap()).unwrap();
    std::fs::write(&paper, b"%PDF-1.4 synthetic contract").unwrap();
    let given = json!([paper.to_string_lossy()]);
    let checked: Value = serde_json::from_str(&call(
        &s,
        "sheet_check",
        json!({"draft": DRAFT, "originals": given, "format": "json"}),
    ))
    .unwrap();
    let receipt = checked["receipt"].as_str().unwrap();
    let said = call(
        &s,
        "sheet_write",
        json!({"draft": DRAFT, "originals": given, "receipt": receipt}),
    );
    assert!(
        said.contains("stayed where it is") && said.contains("folder created: home/"),
        "{said}"
    );
    assert!(paper.is_file());
    assert!(
        data.join("home/sheets/2026-12-01-example-energy-contract.pdf")
            .is_file()
    );
    assert!(call(&s, "deadlines", json!({})).contains("1 due"));

    // A decision in the person's words.
    let digest: Value = serde_json::from_str(&call(
        &s,
        "session_digest",
        json!({"session": "chat-1", "format": "json"}),
    ))
    .unwrap();
    call(
        &s,
        "session_note",
        json!({"session": "chat-1", "stamp": digest["stamp"],
            "resolutions": [{"area": "home", "kind": "decision", "topic": "electricity",
                "text": "The person keeps the contract.",
                "quote": "I want to keep this contract for another year.", "position": 1}]}),
    );

    // The second chat knows it, and the person is not told again.
    let second = start("chat-2");
    assert!(!second.made && second.person.is_none());
    let b = brief(&s);
    assert!(b.contains("1 subject in 1 area (home)"), "{b}");
    assert!(call(&s, "decisions", json!({"area": "home"})).contains("keeps the contract"));
}

/// Set-up failed at the start of the chat: every tool says why, and none
/// writes something that would look like earlier use.
#[test]
fn nothing_is_written_while_the_set_up_failed() {
    let tmp = crate::context::testutil::link_free_tempdir();
    let data = tmp.path().join("papers");
    std::fs::create_dir_all(data.join("Eingang")).unwrap();
    std::fs::write(data.join("Eingang/doc.jpg"), "MINE").unwrap();
    let before = std::fs::read_dir(&data).unwrap().count();
    let mut s = Settings::new(&data);
    s.set_up_problem = Some("the disk is full".into());
    let (cache, run) = (BankCache::new(), ServerRun::new());
    for (name, args) in [
        ("session_note", json!({"session": "s1", "note": {}})),
        ("index_write", json!({"entry": "x"})),
        ("bank_import", json!({"csv": "x.csv"})),
        ("finding_state", json!({"finding": "x"})),
        ("project_set", json!({"slug": "x"})),
        ("sheet_write", json!({"draft": DRAFT, "receipt": "r2-x"})),
        (
            "inbox_note",
            json!({"file": "Eingang/doc.jpg", "note": "x"}),
        ),
        ("intake_recover", json!({})),
        ("inbox", json!({})),
    ] {
        let Value::Object(map) = args else {
            unreachable!()
        };
        let out = crate::call_tool(&ctx(&s, &cache, &run), name, Some(&map));
        assert!(
            out.is_error && out.text.contains("could not be set up"),
            "{name}: {}",
            out.text
        );
        assert!(out.text.contains("the disk is full"), "{}", out.text);
    }
    assert_eq!(std::fs::read_dir(&data).unwrap().count(), before);
    // Set up by another chat since: this one goes on.
    europenny_sessions::ensure_data_dir(&data).unwrap();
    call(&s, "inbox", json!({}));
}

/// The settings file lost or replaced after set-up: with the person and
/// without, the inbox stays, and the person's own `Eingang` is not read.
#[test]
fn lost_settings_change_no_folder() {
    let tmp = crate::context::testutil::link_free_tempdir();
    let data = tmp.path().join("papers");
    std::fs::create_dir_all(data.join("Eingang")).unwrap();
    std::fs::write(data.join("Eingang/own-paper.jpg"), "MINE").unwrap();
    europenny_sessions::ensure_data_dir(&data).unwrap();
    std::fs::write(data.join("inbox/new.jpg"), "NEW").unwrap();
    let toml = data.join("_europenny/europenny.toml");
    for lost in [true, false] {
        if lost {
            std::fs::remove_file(&toml).unwrap();
        } else {
            std::fs::write(&toml, "[sessions]\narchive = false\n").unwrap();
        }
        for profile in [crate::ToolProfile::Unattended, crate::ToolProfile::Full] {
            let mut s = Settings::new(&data);
            s.profile = profile;
            assert_eq!(s.inbox_dir, "inbox");
            let t = call(&s, "inbox", json!({}));
            assert!(t.contains("new.jpg") && !t.contains("own-paper"), "{t}");
        }
    }
    assert_eq!(
        std::fs::read(data.join("Eingang/own-paper.jpg")).unwrap(),
        b"MINE"
    );
}
