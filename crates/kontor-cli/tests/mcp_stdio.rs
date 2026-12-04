//! Starts the real `kontor mcp serve` binary and speaks MCP over stdio:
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

fn kontor() -> &'static str {
    env!("CARGO_BIN_EXE_kontor")
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn import(db: &Path) {
    for name in ["c24-2025-10-to-2026-08.csv", "c24-2026-07-to-2026-11.csv"] {
        let out = Command::new(kontor())
            .args(["bank", "import"])
            .arg(fixtures().join("bank").join(name))
            .args(["--profile", "c24", "--db"])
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
        let mut child = Command::new(kontor())
            .args(["mcp", "serve", "--data"])
            .arg(data)
            .arg("--db")
            .arg(db)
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
    let db = tmp.path().join("kontor.db");
    import(&db);
    let mut s = Session::start(&fixtures().join("data"), &db);

    let init = s.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "kontor-test", "version": "0"}
        }),
    );
    let result = &init["result"];
    assert_eq!(result["protocolVersion"], "2025-06-18", "{init}");
    assert_eq!(result["serverInfo"]["name"], "kontor");
    assert!(result["capabilities"]["tools"].is_object(), "{init}");
    let instructions = result["instructions"].as_str().expect("instructions");
    assert!(instructions.contains("document (read from the paper) beats user"));
    s.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

    let pong = s.request(2, "ping", json!({}));
    assert!(pong["result"].is_object(), "{pong}");

    let list = s.request(3, "tools/list", json!({}));
    let tools = list["result"]["tools"].as_array().expect("tools");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert_eq!(names.len(), 9, "{names:?}");
    for want in ["overview", "subject", "findings", "search", "ack_finding"] {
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
    assert_eq!(v["findings"].as_array().map(Vec::len), Some(2));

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
    assert!(String::from_utf8_lossy(&out.stderr).contains("data folder not found"));
    for line in &s.seen {
        let v: Value =
            serde_json::from_str(line).unwrap_or_else(|e| panic!("not JSON ({e}): {line}"));
        assert_eq!(v["jsonrpc"], "2.0", "{line}");
    }
}
