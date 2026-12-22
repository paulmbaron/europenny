//! Starts the real `europenny mcp serve` binary and speaks MCP over stdio:
//! initialize, ping, tools/list and several tools/call round trips. Checks
//! that stdout carries nothing but JSON-RPC messages.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use serde_json::{Value, json};

/// Debug builds detect recurring series slowly; leave room.
const TIMEOUT: Duration = Duration::from_secs(120);

fn europenny() -> &'static str {
    env!("CARGO_BIN_EXE_europenny")
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn import(db: &Path) {
    for name in [
        "musterbank-west-2025-10-to-2026-08.csv",
        "musterbank-west-2026-07-to-2026-11.csv",
    ] {
        let out = Command::new(europenny())
            .args(["bank", "import"])
            .arg(fixtures().join("bank").join(name))
            .arg("--profile")
            .arg(fixtures().join("bank/profiles/musterbank-west.toml"))
            .arg("--db")
            .arg(db)
            .output()
            .expect("run import");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

struct Session {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    /// Every stdout line seen, for the final check.
    seen: Vec<String>,
}

impl Session {
    fn start(data: &Path, db: &Path) -> Session {
        Session::start_with(data, db, &[])
    }

    fn start_with(data: &Path, db: &Path, extra: &[&str]) -> Session {
        Session::start_env(data, db, extra, "", None)
    }

    /// `run`: the value of the reading run's variable, empty for none.
    fn start_env(data: &Path, db: &Path, extra: &[&str], run: &str, key: Option<&Path>) -> Session {
        let mut command = Command::new(europenny());
        command.env_remove("EUROPENNY_CODEX_KEY_FILE");
        if let Some(key) = key {
            command.env("EUROPENNY_CODEX_KEY_FILE", key);
        }
        let mut child = command
            .env("EUROPENNY_SESSION_RUN", run)
            .args(["mcp", "serve", "--data"])
            .arg(data)
            .arg("--db")
            .arg(db)
            .args(extra)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start server");
        let stdout = child.stdout.take().expect("stdout");
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let stdin = child.stdin.take();
        Session {
            child,
            stdin,
            lines: rx,
            seen: Vec::new(),
        }
    }

    fn send(&mut self, msg: &Value) {
        let stdin = self.stdin.as_mut().expect("stdin open");
        writeln!(stdin, "{msg}").expect("write");
        stdin.flush().expect("flush");
    }

    /// Send a request and wait for the response with the same id.
    fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let line = self
                .lines
                .recv_timeout(TIMEOUT)
                .unwrap_or_else(|_| panic!("no response to {method}"));
            self.seen.push(line.clone());
            let v: Value = serde_json::from_str(&line)
                .unwrap_or_else(|e| panic!("stdout line is not JSON ({e}): {line}"));
            if v["id"] == json!(id) {
                return v;
            }
        }
    }

    fn call(&mut self, id: u64, tool: &str, args: Value) -> (String, bool) {
        let v = self.request(id, "tools/call", json!({"name": tool, "arguments": args}));
        let result = &v["result"];
        assert!(result.is_object(), "{tool}: {v}");
        let text = result["content"][0]["text"]
            .as_str()
            .expect("text content")
            .to_string();
        (text, result["isError"].as_bool().unwrap_or(false))
    }
}

#[test]
fn stdio_session_round_trips() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db = tmp.path().join("europenny.db");
    import(&db);
    let mut s = Session::start(&fixtures().join("data"), &db);

    let init = s.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "europenny-test", "version": "0"}
        }),
    );
    let result = &init["result"];
    assert_eq!(result["protocolVersion"], "2025-06-18", "{init}");
    assert_eq!(result["serverInfo"]["name"], "europenny");
    assert!(result["capabilities"]["tools"].is_object(), "{init}");
    let instructions = result["instructions"].as_str().expect("instructions");
    assert!(instructions.contains("document (read from the paper) beats user"));
    s.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

    let pong = s.request(2, "ping", json!({}));
    assert!(pong["result"].is_object(), "{pong}");

    let list = s.request(3, "tools/list", json!({}));
    let tools = list["result"]["tools"].as_array().expect("tools");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    // The 35 of sessions, projects and answers and the 6 bank tools
    // offered; 5 are held back.
    assert_eq!(names.len(), 41, "{names:?}");
    assert!(!names.contains(&"bookings_write"));
    for want in [
        "overview",
        "subject",
        "findings",
        "search",
        "finding_state",
        "account_closed",
    ] {
        assert!(names.contains(&want), "{names:?}");
    }

    let (text, err) = s.call(4, "overview", json!({"as_of": "2026-12-04"}));
    assert!(!err, "{text}");
    assert!(text.contains("bank: latest booking 2026-11-30"), "{text}");

    let (text, err) = s.call(
        5,
        "subject",
        json!({"subject": "gym-beispiel-fitness", "as_of": "2026-12-04"}),
    );
    assert!(!err, "{text}");
    assert!(
        text.contains("MISMATCH: monthly_fee 44.90 on the card, booked 49.90 EUR"),
        "{text}"
    );

    let (text, err) = s.call(
        6,
        "findings",
        json!({"as_of": "2026-12-04", "format": "json"}),
    );
    assert!(!err, "{text}");
    let v: Value = serde_json::from_str(&text).expect("json findings");
    // Amount change, new series, and the skipped rent and lease months that
    // nothing made up (current, not history).
    assert_eq!(v["findings"].as_array().map(Vec::len), Some(4));
    assert_eq!(v["horizon"]["data_ends"], "2026-11-30");

    // Bad arguments and unknown tools are tool errors, and the server lives on.
    let (text, err) = s.call(7, "subject", json!({}));
    assert!(err && text.contains("missing field `subject`"), "{text}");
    let (text, err) = s.call(8, "no_such_tool", json!({}));
    assert!(err && text.contains("unknown tool"), "{text}");
    let (text, err) = s.call(9, "subjects", json!({"filter": "lease"}));
    assert!(!err && text.contains("lease-4711"), "{text}");

    // Close stdin: the server ends cleanly.
    drop(s.stdin.take());
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(st) = s.child.try_wait().expect("wait") {
            break st;
        }
        assert!(start.elapsed() < TIMEOUT, "server did not exit");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "{status:?}");
    while let Ok(line) = s.lines.recv_timeout(Duration::from_secs(1)) {
        s.seen.push(line);
    }
    assert!(s.seen.len() >= 9);
    for line in &s.seen {
        let v: Value =
            serde_json::from_str(line).unwrap_or_else(|e| panic!("not JSON ({e}): {line}"));
        assert_eq!(v["jsonrpc"], "2.0", "{line}");
    }
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("mkdir");
    for e in std::fs::read_dir(from).expect("read_dir") {
        let e = e.expect("entry");
        let target = to.join(e.file_name());
        if e.file_type().expect("type").is_dir() {
            copy_tree(&e.path(), &target);
        } else {
            std::fs::copy(e.path(), &target).expect("copy");
        }
    }
}

/// A temp copy of the fixture data folder with the synthetic inbox.
fn intake_data(tmp: &Path) -> PathBuf {
    let data = tmp.join("data");
    copy_tree(&fixtures().join("data"), &data);
    copy_tree(&fixtures().join("intake/eingang"), &data.join("eingang"));
    data
}

fn initialize(s: &mut Session) {
    s.request(
        1,
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}),
    );
    s.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
}

/// Two connected clients share evidence without sharing their chat IDs.
/// One notes a registered chat. The other can act on its quote and file
/// the offer, but its own thread has no transcript here.
#[test]
fn connected_clients_share_a_decision_and_a_new_sheet() {
    let tmp = tempfile::tempdir().unwrap();
    let data = intake_data(tmp.path());
    let db = tmp.path().join("europenny.db");
    let chats = tmp.path().join("projects");
    copy_tree(&fixtures().join("chats/projects"), &chats);
    let config = data.join("_europenny");
    std::fs::create_dir_all(&config).unwrap();
    let settings = toml::toml! {
        [sessions]
        roots = [(chats.to_str().unwrap())]
    };
    std::fs::write(
        config.join("europenny.toml"),
        toml::to_string(&settings).unwrap(),
    )
    .unwrap();
    let sweep = Command::new(europenny())
        .args(["session", "sweep", "--data"])
        .arg(&data)
        .env_remove("EUROPENNY_SESSION_RUN")
        .output()
        .unwrap();
    assert!(sweep.status.success(), "{sweep:?}");

    let mut reader = Session::start(&data, &db);
    let mut writer = Session::start(&data, &db);
    initialize(&mut reader);
    initialize(&mut writer);
    let area = json!({"area":"auto"});
    let quote =
        "I changed my mind about the car. We return it early if the fee stays under 1,000 euros.";
    let (before, err) = reader.call(2, "decisions", area.clone());
    assert!(!err && !before.contains(quote), "{before}");
    let (digest, err) = writer.call(
        2,
        "session_digest",
        json!({"session":"demo-chat-2", "format":"json"}),
    );
    assert!(!err, "{digest}");
    let digest: Value = serde_json::from_str(&digest).unwrap();
    let (note, err) = writer.call(3, "session_note", json!({
        "session":"demo-chat-2", "stamp":digest["stamp"],
        "resolutions":[{"position":1, "area":"auto", "kind":"decision",
            "topic":"lease-early-return", "quote":quote, "text":"Return early below EUR 1,000."}]
    }));
    assert!(!err, "{note}");
    let (decisions, err) = reader.call(3, "decisions", area);
    assert!(!err && decisions.contains(quote), "{decisions}");
    let (refusal, err) = reader.call(4, "session_digest", json!({"session":"other-thread"}));
    assert!(err && refusal.contains("not registered"), "{refusal}");

    let card = json!({"subject":"lease-4711"});
    let (before, err) = writer.call(4, "subject", card.clone());
    assert!(!err && !before.contains("early_return_fee"), "{before}");
    let offer = "---
id: 2026-12-01-model-early-return
title: Return offer
source: mail:demo-return
vault: auto
subject: lease-4711
type: letter
counterparty: Beispiel Leasing GmbH
doc_date: 2026-12-01
read: {extent: full, deadlines: checked}
status: open
reviewed: false
facts:
  - {key: early_return_fee, value: 999.00, unit: EUR, level: document}
---
";
    let (check, err) = reader.call(
        5,
        "sheet_check",
        json!({"draft":offer,"originals":[],"format":"json"}),
    );
    assert!(!err, "{check}");
    let check: Value = serde_json::from_str(&check).unwrap();
    assert_eq!(check["can_write"], true, "{check}");
    let (filed, err) = reader.call(
        6,
        "sheet_write",
        json!({"draft":offer,"originals":[],"receipt":check["receipt"]}),
    );
    assert!(!err, "{filed}");
    let (after, err) = writer.call(5, "subject", card);
    assert!(
        !err && after.contains("early_return_fee = 999.00 EUR"),
        "{after}"
    );
    assert!(
        after.contains("2026-12-01-model-early-return [UNREVIEWED]"),
        "{after}"
    );
    for mut server in [reader, writer] {
        drop(server.stdin.take());
        assert!(server.child.wait().unwrap().success());
    }
}

#[test]
fn codex_turns_are_checked_when_decided_and_never_queued() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("papers");
    let db = tmp.path().join("test.db");
    let key = tmp.path().join("local-key");
    std::fs::write(&key, [74u8; 32]).unwrap();
    let mut s = Session::start_env(&data, &db, &[], "", Some(&key));
    initialize(&mut s);
    let note = |turn: &str, message: &str| {
        let input = json!({"hook_event_name":"UserPromptSubmit", "session_id":"same-thread",
            "turn_id":turn,"prompt":message, "transcript_path":null});
        let mut hook = Command::new(europenny())
            .args(["session", "codex-prompt", "--key-file"])
            .arg(&key)
            .env_remove("EUROPENNY_SESSION_RUN")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(hook.stdin.take().unwrap(), "{input}").unwrap();
        let reply = hook.wait_with_output().unwrap();
        assert!(reply.status.success());
        let reply: Value = serde_json::from_slice(&reply.stdout).unwrap();
        let ctx = reply["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap();
        assert!(!ctx.contains(message));
        let field = |key| {
            ctx.split_whitespace()
                .find_map(|s| s.strip_prefix(key))
                .unwrap()
        };
        json!({"session":field("session="),"stamp":field("stamp="),
               "resolutions":[{"position":1,"kind":"decision","area":"general",
               "topic":"work-location","text":message,"quote":message}]})
    };
    let first = "I will only consider jobs in Berlin.";
    let second = "I will only consider jobs in Hamburg.";
    let one = note("a", first);
    let mut bad = one.clone();
    bad["resolutions"][0]["quote"] = json!(second);
    bad["resolutions"][0]["text"] = json!(second);
    let (why, err) = s.call(2, "session_note", bad);
    assert!(err && why.contains("receipt"), "{why}");
    assert!(!data.join("_europenny/decisions.md").exists());
    for (id, input) in [(3, one.clone()), (4, one), (5, note("b", second))] {
        let (text, err) = s.call(id, "session_note", input);
        assert!(!err, "{text}");
    }
    let (now, err) = s.call(6, "decisions", json!({"area":"general"}));
    assert!(
        !err && now.contains(second) && !now.contains(first),
        "{now}"
    );
    let (all, err) = s.call(7, "decisions", json!({"area":"general","all":true}));
    assert!(!err && all.contains(first) && all.contains(second), "{all}");
    let dir = data.join("_europenny/sessions");
    for name in ["queue.jsonl", "raw", "spool"] {
        assert!(!dir.join(name).exists(), "{name}");
    }
    drop(s.stdin.take());
    assert!(s.child.wait().unwrap().success());
}

fn draft(name: &str) -> String {
    std::fs::read_to_string(fixtures().join("intake/drafts").join(name)).expect("draft")
}

/// Print a tool's output to stderr (visible with --nocapture), trimmed.
fn show(tool: &str, text: &str) {
    let lines: Vec<&str> = text.lines().take(24).collect();
    eprintln!("=== {tool}\n{}", lines.join("\n"));
}

/// The whole intake through the real server: inbox, subject_suggest,
/// sheet_check with a broken and with a conflicting draft, sheet_write,
/// then subject shows the new fact and the dispute, inbox no longer lists
/// the pages, and sheet_review marks the sheet.
#[test]
fn intake_end_to_end_over_stdio() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db = tmp.path().join("europenny.db");
    import(&db);
    let data = intake_data(tmp.path());
    let mut s = Session::start(&data, &db);
    initialize(&mut s);

    let (text, err) = s.call(2, "inbox", json!({}));
    show("inbox", &text);
    assert!(!err, "{text}");
    assert!(
        text.contains("eingang/2026-11-28-fitness-brief.jpg"),
        "{text}"
    );
    assert!(
        text.contains("eingang/2026-11-28-fitness-brief-2.jpg"),
        "{text}"
    );

    let (text, err) = s.call(3, "intake_guide", json!({}));
    assert!(!err && text.chars().count() < 3000, "{text}");
    let (text, err) = s.call(3, "intake_guide", json!({"subject_type": "membership"}));
    show("intake_guide membership", &text);
    assert!(!err && text.chars().count() < 3000, "{text}");
    assert!(text.contains("\n  monthly_fee money/monthly: "), "{text}");

    let (text, err) = s.call(
        4,
        "subject_suggest",
        json!({"counterparty": "Beispiel Fitness GmbH"}),
    );
    show("subject_suggest", &text);
    assert!(!err, "{text}");
    assert!(text.contains("gym-beispiel-fitness"), "{text}");
    assert!(text.contains("equal name"), "{text}");

    let (text, err) = s.call(5, "sheet_check", json!({"draft": draft("broken.md")}));
    show("sheet_check (broken)", &text);
    assert!(!err, "{text}");
    assert!(text.contains("NOT writable"), "{text}");
    assert!(text.contains("unknown level"), "{text}");

    let (text, err) = s.call(
        6,
        "sheet_check",
        json!({
            "draft": draft("gym-price-letter.md"),
            "originals": ["eingang/2026-11-28-fitness-brief.jpg", "eingang/2026-11-28-fitness-brief-2.jpg"],
            "as_of": "2026-12-04",
        }),
    );
    show("sheet_check (good)", &text);
    assert!(!err, "{text}");
    assert!(
        text.contains("result: can be written; 1 conflict to put"),
        "{text}"
    );
    assert!(
        text.contains("monthly_fee: here 49.90 EUR [document] vs 44.90 EUR [document]"),
        "{text}"
    );
    let receipt = text
        .lines()
        .find_map(|l| l.strip_prefix("receipt: "))
        .expect("a receipt")
        .to_string();

    let (text, err) = s.call(
        7,
        "sheet_write",
        json!({
            "draft": draft("gym-price-letter.md"),
            "originals": ["eingang/2026-11-28-fitness-brief.jpg", "eingang/2026-11-28-fitness-brief-2.jpg"],
            "receipt": receipt,
        }),
    );
    show("sheet_write", &text);
    assert!(!err, "{text}");
    assert!(
        text.contains("written: vertraege/akten/2026-11-28-beispiel-fitness-beitrag.md"),
        "{text}"
    );
    assert!(
        data.join("vertraege/akten/2026-11-28-beispiel-fitness-beitrag-1.jpg")
            .is_file()
    );

    let (text, err) = s.call(
        8,
        "subject",
        json!({"subject": "gym-beispiel-fitness", "as_of": "2026-12-04"}),
    );
    show("subject", &text);
    assert!(!err, "{text}");
    assert!(
        text.contains("2026-11-28-beispiel-fitness-beitrag"),
        "{text}"
    );
    assert!(text.contains("DISPUTED"), "{text}");

    let (text, err) = s.call(9, "inbox", json!({}));
    show("inbox after", &text);
    assert!(!err, "{text}");
    assert!(!text.contains("fitness-brief"), "{text}");

    let (text, err) = s.call(
        10,
        "sheet_review",
        json!({"id": "2026-11-28-beispiel-fitness-beitrag", "date": "2026-12-04"}),
    );
    show("sheet_review", &text);
    assert!(!err, "{text}");
    assert!(text.contains("set reviewed: 2026-12-04"), "{text}");
    let sheet = std::fs::read_to_string(
        data.join("vertraege/akten/2026-11-28-beispiel-fitness-beitrag.md"),
    )
    .expect("sheet");
    assert!(sheet.contains("\nreviewed: 2026-12-04\n"), "{sheet}");

    drop(s.stdin.take());
    let _ = s.child.wait();
    for line in &s.seen {
        let v: Value =
            serde_json::from_str(line).unwrap_or_else(|e| panic!("not JSON ({e}): {line}"));
        assert_eq!(v["jsonrpc"], "2.0", "{line}");
    }
}

#[test]
fn read_only_server_hides_and_refuses_writing_tools() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db = tmp.path().join("none.db");
    let data = intake_data(tmp.path());
    let mut s = Session::start_with(&data, &db, &["--read-only"]);
    initialize(&mut s);
    let list = s.request(2, "tools/list", json!({}));
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    // files and the report-only index_todo are read-only tools too, and the
    // four reading bank tools.
    assert_eq!(names.len(), 25, "{names:?}");
    assert!(names.contains(&"files") && names.contains(&"index_todo"));
    for hidden in [
        "booking_retire",
        "booking_restore",
        "held_accept",
        "sheet_write",
        "sheet_review",
        "finding_state",
        "account_closed",
        "inbox_pull",
        "inbox_note",
        "profile_write",
        "bank_import",
        "bookings_write",
    ] {
        assert!(!names.contains(&hidden), "{names:?}");
    }
    assert!(names.contains(&"sheet_check") && names.contains(&"inbox"));
    let (text, err) = s.call(
        3,
        "sheet_write",
        json!({"draft": draft("gym-price-letter.md"), "originals": ["eingang/2026-11-28-fitness-brief.jpg"]}),
    );
    assert!(err && text.contains("read-only"), "{text}");
    let (text, err) = s.call(
        4,
        "sheet_review",
        json!({"id": "2025-09-20-beispiel-fitness-mitgliedschaft"}),
    );
    assert!(err && text.contains("read-only"), "{text}");
    assert!(data.join("eingang/2026-11-28-fitness-brief.jpg").is_file());
    assert!(
        !data
            .join("vertraege/akten/2026-11-28-beispiel-fitness-beitrag.md")
            .exists()
    );
    let (_, err) = s.call(
        5,
        "sheet_check",
        json!({"draft": draft("gym-price-letter.md")}),
    );
    assert!(!err);
    drop(s.stdin.take());
    let _ = s.child.wait();
}

#[test]
fn missing_store_is_reported_inside_the_session() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db = tmp.path().join("none.db");
    let mut s = Session::start(&fixtures().join("data"), &db);
    s.request(
        1,
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}),
    );
    s.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let (text, err) = s.call(2, "findings", json!({}));
    assert!(
        !err && text.contains("no bank data has been imported"),
        "{text}"
    );
    assert!(!db.exists(), "the server must not create the store");
    drop(s.stdin.take());
    let _ = s.child.wait();
}

#[test]
fn missing_data_folder_is_reported_by_every_tool() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db = tmp.path().join("none.db");
    let mut s = Session::start(Path::new("no/such/folder"), &db);
    s.request(
        1,
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}),
    );
    s.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    for (id, tool) in [(2, "overview"), (3, "findings"), (4, "search")] {
        let (text, err) = s.call(id, tool, json!({"query": "x"}));
        assert!(err, "{tool}: {text}");
        assert_eq!(text, "data folder not found: no/such/folder", "{tool}");
    }
    drop(s.stdin.take());
    let out = s.child.wait_with_output().expect("wait");
    assert!(out.status.success(), "{:?}", out.status);
    // The warning went to stderr; stdout carried only protocol lines.
    // A relative path is never made: it would land wherever the client
    // started the server.
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("is not ready") && err.contains("not an absolute path"),
        "{err}"
    );
    assert!(!Path::new("no/such/folder").exists());
    for line in &s.seen {
        let v: Value =
            serde_json::from_str(line).unwrap_or_else(|e| panic!("not JSON ({e}): {line}"));
        assert_eq!(v["jsonrpc"], "2.0", "{line}");
    }
}

/// A data folder named for the first time (the plugin's question answered
/// with a new folder) is made with its _europenny folder, and the tools
/// answer from it without an error.
#[test]
fn a_new_data_folder_is_set_up_and_answers() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let data = tmp.path().join("papers");
    let db = data.join("_europenny/europenny.db");
    let mut s = Session::start(&data, &db);
    s.request(
        1,
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}),
    );
    s.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    assert!(data.join("_europenny").is_dir());
    let (text, err) = s.call(2, "overview", json!({}));
    assert!(!err && text.contains("nothing is on file yet"), "{text}");
    // Said, so that a mistyped path is noticed.
    assert!(text.contains("was created just now"), "{text}");
    drop(s.stdin.take());
    let out = s.child.wait_with_output().expect("wait");
    assert!(out.status.success(), "{:?}", out.status);
    assert!(
        out.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Under the reading run's variable the server takes no original from
/// outside the inbox, the full profile included.
#[test]
fn a_reading_run_server_takes_no_outside_original() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let data = tmp.path().join("papers");
    std::fs::create_dir(&data).unwrap();
    let paper = tmp.path().join("paper.pdf");
    std::fs::write(&paper, "%PDF-1.4 synthetic").unwrap();
    for (run, refused) in [("1", true), ("", false)] {
        let mut s =
            Session::start_env(&data, &data.join("_europenny/europenny.db"), &[], run, None);
        s.request(
            1,
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}),
        );
        s.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        let (text, _) = s.call(
            2,
            "sheet_check",
            json!({"draft": "---\nid: 2026-12-01-x\n---\n", "originals": [paper]}),
        );
        assert_eq!(text.contains("without the person"), refused, "{text}");
        drop(s.stdin.take());
        let _ = s.child.wait();
    }
}

/// The read-only profile writes nothing: a missing data folder stays
/// missing and every tool answers that it does not exist.
#[test]
fn the_read_only_profile_makes_no_data_folder() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let data = tmp.path().join("papers");
    let db = data.join("_europenny/europenny.db");
    let mut s = Session::start_with(&data, &db, &["--profile", "read-only"]);
    s.request(
        1,
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}),
    );
    s.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let (text, err) = s.call(2, "overview", json!({}));
    assert!(err && text.contains("data folder not found"), "{text}");
    drop(s.stdin.take());
    let out = s.child.wait_with_output().expect("wait");
    assert!(out.status.success(), "{:?}", out.status);
    assert!(!data.exists());
}
