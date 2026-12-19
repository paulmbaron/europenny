//! `europenny session` and `europenny decisions` as a hook and a person run
//! them, on synthetic transcripts in temporary folders only.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn europenny() -> &'static str {
    env!("CARGO_BIN_EXE_europenny")
}

/// Run with `stdin` as input, without the reading run's variable unless `env`.
fn run(args: &[&str], stdin: &[u8], env: Option<(&str, &str)>) -> Output {
    let mut c = Command::new(europenny());
    c.args(args)
        .env_remove("EUROPENNY_SESSION_RUN")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some((k, v)) = env {
        c.env(k, v);
    }
    let mut child = c.spawn().unwrap();
    {
        let mut si = child.stdin.take().unwrap();
        let _ = si.write_all(stdin);
    }
    child.wait_with_output().unwrap()
}

fn typed(text: &str, ts: &str) -> String {
    serde_json::json!({"type": "user", "timestamp": ts, "isSidechain": false,
        "origin": {"kind": "human", "promptSource": "typed"},
        "message": {"role": "user", "content": text}})
    .to_string()
}

struct World {
    _tmp: tempfile::TempDir,
    data: PathBuf,
    transcript: PathBuf,
}

fn world() -> World {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    std::fs::create_dir_all(data.join("wohnen/akten")).unwrap();
    let transcript = tmp.path().join("projects/p/s-cli.jsonl");
    std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    std::fs::write(
        &transcript,
        typed("Wir behalten den Stellplatz.", "2026-12-10T09:00:00Z"),
    )
    .unwrap();
    std::fs::create_dir_all(data.join("_europenny")).unwrap();
    std::fs::write(
        data.join("_europenny/europenny.toml"),
        format!(
            "[sessions]\nroots = [\"{}\"]\n",
            tmp.path()
                .join("projects")
                .to_string_lossy()
                .replace('\\', "/")
        ),
    )
    .unwrap();
    World {
        _tmp: tmp,
        data,
        transcript,
    }
}

fn spool_count(data: &Path) -> usize {
    std::fs::read_dir(data.join("_europenny/sessions/spool"))
        .map(|r| r.count())
        .unwrap_or(0)
}

fn hook_input(w: &World) -> Vec<u8> {
    serde_json::json!({"session_id": "s-cli", "transcript_path": w.transcript, "cwd": "/model", "hook_event_name": "SessionEnd", "reason": "exit"})
        .to_string()
        .into_bytes()
}

#[test]
fn mark_with_broken_stdin_exits_zero_with_one_line() {
    let w = world();
    let d = w.data.to_str().unwrap();
    for input in [
        &b""[..],
        b"not json",
        b"{\"session_id\": 5}",
        &[0xff, 0xfe, 0x00],
    ] {
        let out = run(&["session", "mark", "--data", d], input, None);
        assert_eq!(out.status.code(), Some(0));
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(err.lines().count(), 1, "{err}");
        assert!(err.contains("nothing was registered"), "{err}");
        assert!(out.stdout.is_empty());
    }
    // A bad command line and a missing data folder: still 0.
    assert_eq!(
        run(&["session", "mark"], b"{}", None).status.code(),
        Some(0)
    );
    let out = run(
        &[
            "session",
            "mark",
            "--data",
            w.data.join("missing").to_str().unwrap(),
        ],
        &hook_input(&w),
        None,
    );
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(spool_count(&w.data), 0);
}

#[test]
fn mark_registers_quickly_and_the_reading_run_registers_nothing() {
    let w = world();
    let d = w.data.to_str().unwrap();
    // A first start of a fresh binary is slowed by the system (a virus
    // scan on Windows); time a warm one.
    run(&["session", "mark"], b"{}", None);
    let started = std::time::Instant::now();
    let out = run(&["session", "mark", "--data", d], &hook_input(&w), None);
    let took = started.elapsed();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stderr.is_empty() && out.stdout.is_empty());
    assert!(took < std::time::Duration::from_millis(1500), "{took:?}");
    assert_eq!(spool_count(&w.data), 1);
    // Under the reading run's variable a mark registers the run's own
    // session (never queued) and the sweep does nothing.
    let env = Some(("EUROPENNY_SESSION_RUN", "1"));
    let runner = w.transcript.with_file_name("s-run.jsonl");
    std::fs::write(
        &runner,
        typed("Lies die Sitzungen.", "2026-12-18T09:00:00Z"),
    )
    .unwrap();
    let own_input =
        serde_json::json!({"session_id": "s-run", "transcript_path": runner}).to_string();
    let out = run(&["session", "mark", "--data", d], own_input.as_bytes(), env);
    assert_eq!(out.status.code(), Some(0));
    assert!(
        out.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(spool_count(&w.data), 2);
    let out = run(&["session", "sweep", "--data", d, "--report"], b"", env);
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty());
    assert_eq!(spool_count(&w.data), 2);
    // A dry run says what it would do and changes nothing.
    let out = run(&["session", "sweep", "--data", d, "--dry-run"], b"", None);
    assert!(String::from_utf8_lossy(&out.stdout).contains("dry run"));
    assert_eq!(spool_count(&w.data), 2);
    assert!(!w.data.join("_europenny/sessions/queue.jsonl").exists());
    // The sweep prints nothing, and folds the spool.
    let out = run(&["session", "sweep", "--data", d], b"", None);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stdout.is_empty());
    assert_eq!(spool_count(&w.data), 0);
    let out = run(&["session", "sweep", "--data", d, "--report"], b"", None);
    assert!(String::from_utf8_lossy(&out.stdout).contains("1 not yet read"));
    let out = run(&["session", "queue", "--data", d, "--json"], b"", None);
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["unread_total"], 1);
    let q = std::fs::read_to_string(w.data.join("_europenny/sessions/queue.jsonl")).unwrap();
    assert!(
        q.contains("\"session_id\":\"s-run\"") && q.contains("\"state\":\"own\""),
        "{q}"
    );
}

#[test]
fn a_session_is_read_noted_and_listed_from_the_command_line() {
    let w = world();
    let d = w.data.to_str().unwrap();
    run(&["session", "mark", "--data", d], &hook_input(&w), None);
    let out = run(&["session", "queue", "--data", d], b"", None);
    assert!(String::from_utf8_lossy(&out.stdout).contains("s-cli"));
    let out = run(
        &["session", "digest", "s-cli", "--data", d, "--json"],
        b"",
        None,
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let stamp = v["stamp"].as_str().unwrap();
    let draft = format!(
        "session = \"s-cli\"\nstamp = \"{stamp}\"\n\n[[resolutions]]\narea = \"wohnen\"\nkind = \"decision\"\ntopic = \"parking-space\"\ntext = \"The person keeps the parking space.\"\nquote = \"Wir behalten den Stellplatz.\"\nposition = 1\n\n[[log]]\narea = \"wohnen\"\ndone = \"Talked about the parking space.\"\n"
    );
    let out = run(
        &["session", "note", "-", "--data", d],
        draft.as_bytes(),
        None,
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("1 recorded"));
    let out = run(&["decisions", "--data", d, "--area", "wohnen"], b"", None);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("Wir behalten den Stellplatz."), "{text}");
    // A note with a quote from nowhere is refused, nothing changes.
    let bad = draft.replace("Wir behalten den Stellplatz.\"", "Wir verkaufen.\"");
    let out = run(&["session", "note", "-", "--data", d], bad.as_bytes(), None);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("not in the person's own words"));
    let out = run(
        &["decisions", "confirm", "d-0000", "--data", d, "--no"],
        b"",
        None,
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("no record has the id"));
}

/// Under the reading run's variable the command line is an unattended run:
/// its notes are stored as such and it cannot answer for the person.
#[test]
fn the_reading_run_variable_makes_the_command_line_unattended() {
    let w = world();
    let d = w.data.to_str().unwrap();
    run(&["session", "mark", "--data", d], &hook_input(&w), None);
    let env = Some(("EUROPENNY_SESSION_RUN", "1"));
    let out = run(
        &["session", "digest", "s-cli", "--data", d, "--json"],
        b"",
        env,
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let stamp = v["stamp"].as_str().unwrap();
    let draft = format!(
        "session = \"s-cli\"\nstamp = \"{stamp}\"\n\n[[resolutions]]\narea = \"wohnen\"\nkind = \"decision\"\ntopic = \"parking-space\"\ntext = \"Keeps the space.\"\nquote = \"Wir behalten den Stellplatz.\"\nposition = 1\n"
    );
    let out = run(
        &["session", "note", "-", "--data", d],
        draft.as_bytes(),
        env,
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let file = std::fs::read_to_string(w.data.join("_europenny/decisions.md")).unwrap();
    assert!(file.contains("- by: \"unattended\""), "{file}");
    // Unattended rules: nothing: true for a session with records is refused.
    let nothing = format!("session = \"s-cli\"\nstamp = \"{stamp}\"\nnothing = true\n");
    let out = run(
        &["session", "note", "-", "--data", d],
        nothing.as_bytes(),
        env,
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("unattended profile"));
    // No answer for the person under the variable; from their shell, yes.
    let id = file
        .lines()
        .find_map(|l| l.strip_prefix("## "))
        .unwrap()
        .to_string();
    let out = run(
        &["decisions", "confirm", &id, "--data", d, "--yes"],
        b"",
        env,
    );
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("marks an unattended reading run"), "{err}");
    let after = std::fs::read_to_string(w.data.join("_europenny/decisions.md")).unwrap();
    assert!(!after.contains("- confirmed:"), "{after}");
    let out = run(
        &["decisions", "confirm", &id, "--data", d, "--yes"],
        b"",
        None,
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
