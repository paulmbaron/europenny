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

/// The Codex home of every other test: `.cargo/config.toml` names one that
/// does not exist, so that no test reads the folder of whoever runs it.
fn no_codex() -> std::path::PathBuf {
    let home = std::env::var_os("CODEX_HOME").expect("run the tests with cargo");
    let home = std::path::PathBuf::from(home);
    assert!(home.ends_with("no-codex-home") && !home.exists());
    home
}

impl Session {
    fn start(data: &Path, db: &Path) -> Session {
        Session::start_with(data, db, &[])
    }

    fn start_with(data: &Path, db: &Path, extra: &[&str]) -> Session {
        Session::start_env(data, db, extra, "")
    }

    /// `run`: the value of the reading run's variable, empty for none.
    fn start_env(data: &Path, db: &Path, extra: &[&str], run: &str) -> Session {
        Session::start_beside(data, db, extra, run, &no_codex())
    }

    /// `codex`: the Codex home the server is given.
    fn start_beside(data: &Path, db: &Path, extra: &[&str], run: &str, codex: &Path) -> Session {
        let mut child = Command::new(europenny())
            .env("EUROPENNY_SESSION_RUN", run)
            .env("CODEX_HOME", codex)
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
    assert!(instructions.contains("document beats user (the person said it)"));
    s.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

    let pong = s.request(2, "ping", json!({}));
    assert!(pong["result"].is_object(), "{pong}");

    let list = s.request(3, "tools/list", json!({}));
    let tools = list["result"]["tools"].as_array().expect("tools");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    // The 37 of setup, sessions, projects and answers and the 6 bank tools
    // offered; 5 are held back.
    assert_eq!(names.len(), 43, "{names:?}");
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
    assert_eq!(names.len(), 26, "{names:?}");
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
        let mut s = Session::start_env(&data, &data.join("_europenny/europenny.db"), &[], run);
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

/// A person who only uses Codex: no hook runs, the server's start sweeps,
/// and the start brief comes with the instructions.
#[test]
fn a_client_without_hooks_is_swept_and_briefed_by_the_server() {
    const ID: &str = "0199a1b2-0000-7000-8000-00000000000a";
    let tmp = tempfile::tempdir().expect("tempdir");
    let data = tmp.path().join("papers");
    let db = tmp.path().join("none.db");
    let codex = tmp.path().join("codex");
    let day = codex.join("sessions/2026/12/20");
    std::fs::create_dir_all(&day).unwrap();
    let own = data.join("_europenny/sessions");
    let wait = |p: std::path::PathBuf| {
        let start = std::time::Instant::now();
        while !p.exists() {
            assert!(start.elapsed() < TIMEOUT, "{} is not there", p.display());
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    };
    let hello = |s: &mut Session, name: &str| {
        let r = s.request(
            1,
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": name, "version": "0"}}),
        );
        s.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        r["result"]["instructions"].as_str().unwrap().to_string()
    };
    let end = |mut s: Session| {
        drop(s.stdin.take());
        let _ = s.child.wait();
    };
    // Read-only: nothing is made or written.
    let mut s = Session::start_beside(&data, &db, &["--read-only"], "", &codex);
    hello(&mut s, "codex-mcp-client");
    end(s);
    assert!(!data.exists());
    // Claude Code's hooks sweep: its server does not.
    let mut s = Session::start_beside(&data, &db, &[], "", &codex);
    let plain = hello(&mut s, "claude-code");
    s.call(2, "overview", json!({}));
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(!own.join("brief.json").exists());
    end(s);
    // The first start of Codex finds it.
    let mut s = Session::start_beside(&data, &db, &[], "", &codex);
    hello(&mut s, "codex-mcp-client");
    wait(own.join("clients.json"));
    wait(own.join("brief.json"));
    end(s);
    // A chat typed after that.
    let at = chrono::Utc::now() + chrono::Duration::seconds(2);
    let at = at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
    let line = |kind: &str, payload: Value| {
        json!({"timestamp": at, "type": kind, "payload": payload}).to_string()
    };
    let item = |item: Value| {
        line(
            "event_msg",
            json!({"type": "item_completed", "thread_id": ID, "turn_id": "t", "item": item}),
        )
    };
    let chat = [
        line(
            "session_meta",
            json!({"id": ID, "cwd": "/w/boat", "source": "cli"}),
        ),
        item(json!({"type": "UserMessage", "id": "u",
            "content": [{"type": "text", "text": "We sell the boat in May."}]})),
        item(
            json!({"type": "FileChange", "id": "f", "status": "completed",
            "changes": {"/w/boat/advert.md": {"type": "add", "content": "x"}}}),
        ),
    ]
    .join("\n");
    let file = day.join(format!("rollout-2026-12-20T09-00-00-{ID}.jsonl"));
    std::fs::write(&file, chat + "\n").unwrap();
    // A sweep of minutes ago is enough; later the next one runs. Its brief
    // comes with the instructions.
    let sweep = own.join("brief.json");
    let ran = std::fs::read(&sweep).unwrap();
    let mut s = Session::start_beside(&data, &db, &[], "", &codex);
    let first = hello(&mut s, "codex-mcp-client");
    assert!(first.starts_with(&plain), "{first}");
    assert!(first.contains("nothing is recorded yet"), "{first}");
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(std::fs::read(&sweep).unwrap(), ran);
    end(s);
    let mut old: Value = serde_json::from_slice(&ran).unwrap();
    old["built"] = json!("2026-01-01T00:00:00Z");
    std::fs::write(&sweep, old.to_string()).unwrap();
    let mut s = Session::start_beside(&data, &db, &[], "", &codex);
    hello(&mut s, "codex-mcp-client");
    wait(own.join("raw").join(format!("{ID}.jsonl")));
    let (q, err) = s.call(2, "session_queue", json!({}));
    assert!(!err && q.contains(&format!("{ID} (Codex)")), "{q}");
    let (q, _) = s.call(3, "session_queue", json!({"format": "json"}));
    assert!(q.contains(r#""client":"codex""#), "{q}");
    let (w, _) = s.call(4, "recent_work", json!({"query": "advert"}));
    assert!(w.contains("Codex chat 0199"), "{w}");
    end(s);
}

/// Two assistants open at once on one folder. What the person decides in
/// the Codex chat is noted by it in the same turn and found through the
/// other server; what they only type is shown by the first lookup there.
#[test]
fn what_is_typed_in_codex_is_found_through_another_running_server() {
    use std::io::Write as _;
    const ID: &str = "0199a1b2-0000-7000-8000-00000000000a";
    const TURN: &str = "0199a1b2-0000-7000-8000-0000000000f1";
    let tmp = tempfile::tempdir().expect("tempdir");
    let data = tmp.path().join("papers");
    let db = tmp.path().join("none.db");
    let codex = tmp.path().join("codex");
    let day = codex.join("sessions/2026/12/20");
    std::fs::create_dir_all(&day).unwrap();
    let hello = |s: &mut Session, name: &str| {
        let r = s.request(
            1,
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": name, "version": "0"}}),
        );
        s.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        r["result"]["instructions"].as_str().unwrap().to_string()
    };
    let wait = |what: &str, done: &mut dyn FnMut() -> bool| {
        let start = std::time::Instant::now();
        while !done() {
            assert!(start.elapsed() < TIMEOUT, "{what}");
            std::thread::sleep(Duration::from_millis(100));
        }
        start.elapsed()
    };
    let mut first = Session::start_beside(&data, &db, &[], "", &codex);
    hello(&mut first, "codex-mcp-client");
    let found = data.join("_europenny/sessions/clients.json");
    wait("Codex is found", &mut || found.exists());
    let mut other = Session::start_beside(&data, &db, &[], "", &codex);
    hello(&mut other, "claude-code");
    let mut third = Session::start_beside(&data, &db, &[], "", &codex);
    hello(&mut third, "claude-code");

    let at = || {
        let t = chrono::Utc::now() + chrono::Duration::seconds(2);
        t.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
    };
    let line = |kind: &str, payload: Value| {
        json!({"timestamp": at(), "type": kind, "payload": payload}).to_string() + "\n"
    };
    let typed = |words: &str| {
        line(
            "event_msg",
            json!({"type": "item_completed", "thread_id": ID, "turn_id": TURN,
                "item": {"type": "UserMessage", "id": "u", "content": [{"type": "text", "text": words}]}}),
        )
    };
    let file = day.join(format!("rollout-2026-12-20T09-00-00-{ID}.jsonl"));
    let head = line(
        "session_meta",
        json!({"id": ID, "cwd": "/w/boat", "source": "cli"}),
    );
    std::fs::write(&file, head + &typed("We sell the boat in May.")).unwrap();

    // As Codex sends a call: the thread and the turn beside the arguments.
    let ask = |s: &mut Session, id: u64, tool: &str, args: Value, thread: Option<&str>| {
        let mut params = json!({"name": tool, "arguments": args});
        if let Some(t) = thread {
            params["_meta"] =
                json!({"threadId": t, "x-codex-turn-metadata": {"turn_id": TURN, "thread_id": t}});
        }
        let v = s.request(id, "tools/call", params);
        let r = &v["result"];
        let text = r["content"][0]["text"].as_str().unwrap().to_string();
        (text, r["isError"] == json!(true))
    };
    let current = json!({"session": "current", "format": "json"});
    // Without a thread, and from a thread that has no transcript: refused.
    let (t, err) = ask(&mut first, 2, "session_digest", current.clone(), None);
    assert!(err && t.contains("did not say which chat"), "{t}");
    let stray = "0199a1b2-0000-7000-8000-00000000000b";
    let (t, err) = ask(
        &mut first,
        3,
        "session_digest",
        current.clone(),
        Some(stray),
    );
    assert!(err && t.contains("no transcript of this chat"), "{t}");
    let (t, err) = ask(&mut first, 4, "session_digest", current, Some(ID));
    assert!(!err, "{t}");
    let d: Value = serde_json::from_str(&t).unwrap();
    assert_eq!(d["session"], json!(ID));
    let note = |quote: &str| {
        json!({"session": "current", "stamp": d["stamp"], "resolutions": [{
            "area": "general", "kind": "decision", "topic": "boat-sale",
            "text": "The person sells the boat in May.", "quote": quote, "position": 1}]})
    };
    let (t, err) = ask(
        &mut first,
        5,
        "session_note",
        note("We keep the boat."),
        Some(ID),
    );
    assert!(err, "words nobody typed: {t}");
    let (t, err) = ask(
        &mut first,
        6,
        "session_note",
        note("We sell the boat in May."),
        Some(ID),
    );
    assert!(!err, "{t}");
    // The other server has it with its next answer.
    let (t, err) = other.call(2, "decisions", json!({"area": "general"}));
    assert!(!err && t.contains("We sell the boat in May."), "{t}");

    // Typed only: no tool is called in that chat, and no chat starts.
    let mut f = std::fs::File::options().append(true).open(&file).unwrap();
    f.write_all(typed("Not under 4000 for the trailer.").as_bytes())
        .unwrap();
    drop(f);
    let (t, _) = third.call(2, "search", json!({"query": "trailer"}));
    assert!(t.contains("Not under 4000 for the trailer."), "{t}");
    for mut s in [first, other, third] {
        drop(s.stdin.take());
        let _ = s.child.wait();
    }
}

/// Run by hand for the numbers in docs/SESSIONS.md (Windows):
/// `cargo test --release -p europenny-cli --test mcp_stdio lookup_costs -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement"]
fn lookup_costs() {
    use std::io::Write as _;
    use std::time::Instant;
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("papers");
    let db = tmp.path().join("none.db");
    let codex = tmp.path().join("codex");
    std::fs::create_dir_all(codex.join("sessions")).unwrap();
    let hello = |s: &mut Session, name: &str| {
        s.request(
            1,
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": name, "version": "0"}}),
        );
        s.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    };
    let mut first = Session::start_beside(&data, &db, &[], "", &codex);
    hello(&mut first, "codex-mcp-client");
    while !data.join("_europenny/sessions/clients.json").exists() {
        std::thread::sleep(Duration::from_millis(50));
    }
    let id = |i: usize| format!("0199a1b2-0000-7000-8000-{i:012x}");
    let at = (chrono::Utc::now() + chrono::Duration::seconds(2))
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string();
    let typed = |id: &str, words: &str| {
        json!({"timestamp": at, "type": "event_msg", "payload": {"type": "item_completed",
            "thread_id": id, "turn_id": "t", "item": {"type": "UserMessage", "id": "u",
            "content": [{"type": "text", "text": words}]}}})
        .to_string()
            + "\n"
    };
    let file = |i: usize| {
        let day = codex.join(format!("sessions/2026/12/{:02}", 1 + i % 20));
        std::fs::create_dir_all(&day).unwrap();
        day.join(format!("rollout-2026-12-20T09-00-00-{}.jsonl", id(i)))
    };
    // 20 chats typed since Codex was found, the others from before.
    let old = std::time::SystemTime::now() - Duration::from_secs(40 * 86_400);
    for i in 0..2_000 {
        let head = json!({"timestamp": at, "type": "session_meta",
            "payload": {"id": id(i), "cwd": "/w/boat", "source": "cli"}});
        std::fs::write(
            file(i),
            format!("{head}\n{}", typed(&id(i), "We sell the boat in May.")),
        )
        .unwrap();
        if i >= 20 {
            let f = std::fs::File::options().write(true).open(file(i)).unwrap();
            f.set_modified(old).unwrap();
        }
    }
    let out = Command::new(europenny())
        .env("EUROPENNY_SESSION_RUN", "")
        .env("CODEX_HOME", &codex)
        .args(["session", "sweep", "--data"])
        .arg(&data)
        .output()
        .unwrap();
    assert!(out.status.success());
    let mut all = vec![first];
    for _ in 1..6 {
        let mut s = Session::start_beside(&data, &db, &[], "", &codex);
        hello(&mut s, "claude-code");
        all.push(s);
    }
    let search = |s: &mut Session, words: &str| {
        let start = Instant::now();
        let (t, _) = s.call(9, "search", json!({"query": words}));
        (t, start.elapsed().as_millis())
    };
    // A look comes at most every 10 s: outside it, and with one.
    let rest = || std::thread::sleep(Duration::from_millis(10_500));
    for s in &mut all {
        search(s, "boat");
    }
    let cpu = |all: &[Session]| -> f64 {
        let ids: Vec<String> = all.iter().map(|s| s.child.id().to_string()).collect();
        let ask = format!(
            "(Get-Process -Id {} | ForEach-Object {{ $_.TotalProcessorTime.TotalMilliseconds }} | Measure-Object -Sum).Sum.ToString([cultureinfo]::InvariantCulture)",
            ids.join(",")
        );
        let o = Command::new("powershell")
            .args(["-NoProfile", "-Command", &ask])
            .output()
            .unwrap();
        String::from_utf8_lossy(&o.stdout).trim().parse().unwrap()
    };
    rest();
    let before = cpu(&all);
    std::thread::sleep(Duration::from_secs(60));
    println!(
        "six servers, 60 s idle: {:.0} ms of CPU",
        cpu(&all) - before
    );
    for _ in 0..3 {
        let with = search(&mut all[1], "boat").1;
        println!(
            "nothing new: {with} ms with a look, {} ms without",
            search(&mut all[1], "boat").1
        );
        rest();
    }
    let say = |words: &str| {
        let mut f = std::fs::File::options().append(true).open(file(7)).unwrap();
        f.write_all(typed(&id(7), words).as_bytes()).unwrap();
    };
    for word in ["trailer", "anchor", "rudder"] {
        say(&format!("Not under 4000 for the {word}."));
        let (t, ms) = search(&mut all[2], word);
        println!(
            "one new message: {ms} ms, shown: {}",
            t.contains("Not under")
        );
        rest();
    }
    let lock = europenny_intake::JournalLock::acquire(&data).unwrap();
    say("Not under 4000 for the engine.");
    let (t, ms) = search(&mut all[3], "engine");
    println!("busy lock: {ms} ms, said: {}", t.contains("typed just now"));
    drop(lock);
    rest();
    let (t, ms) = search(&mut all[3], "engine");
    println!("after it: {ms} ms, shown: {}", t.contains("Not under"));
    for mut s in all {
        drop(s.stdin.take());
        let _ = s.child.wait();
    }
}
