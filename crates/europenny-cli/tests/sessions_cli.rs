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
    // At a session's start: registered, and exactly one line for the
    // session on stdout; nothing under the reading run's variable.
    let mut start: serde_json::Value = serde_json::from_slice(&hook_input(&w)).unwrap();
    start["hook_event_name"] = serde_json::json!("SessionStart");
    let start = start.to_string();
    let out = run(&["session", "mark", "--data", d], start.as_bytes(), None);
    let id = start_id(&start);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!(
            "europenny: this chat is session {id}; record what the person decides with session_note (session_guide).\n"
        )
    );
    assert_eq!(spool_count(&w.data), 2);
    let out = run(
        &["session", "mark", "--data", d],
        start.as_bytes(),
        Some(("EUROPENNY_SESSION_RUN", "1")),
    );
    assert!(out.stdout.is_empty());
    for p in std::fs::read_dir(w.data.join("_europenny/sessions/spool")).unwrap() {
        let p = p.unwrap().path();
        if p.is_file() {
            std::fs::remove_file(p).unwrap();
        }
    }
    run(&["session", "mark", "--data", d], &hook_input(&w), None);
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
    // The message was noted by the first note: a second one is refused.
    assert!(String::from_utf8_lossy(&out.stderr).contains("was noted before"));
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
    // nothing: true closes only the range it covers: accepted unattended,
    // the record stays.
    let nothing = format!("session = \"s-cli\"\nstamp = \"{stamp}\"\nnothing = true\n");
    let out = run(
        &["session", "note", "-", "--data", d],
        nothing.as_bytes(),
        env,
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let after = std::fs::read_to_string(w.data.join("_europenny/decisions.md")).unwrap();
    assert_eq!(after, file);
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

/// The guide, and projects from the command line: created by the person,
/// refused under the reading run's variable.
#[test]
fn the_session_guide_and_projects_from_the_command_line() {
    let w = world();
    let d = w.data.to_str().unwrap();
    let out = run(&["session", "guide", "--data", d], b"", None);
    let g = String::from_utf8_lossy(&out.stdout);
    assert!(
        g.contains("How to note a chat session") && g.contains("Areas here: general, wohnen"),
        "{g}"
    );
    let env = Some(("EUROPENNY_SESSION_RUN", "1"));
    // Without evidence nothing is set up; that is no error.
    let lone = [
        "project", "set", "--create", "garden", "--data", d, "--title", "Garden", "--goal", "x",
    ];
    let out = run(&lone, b"", env);
    assert_eq!(out.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("garden is not set up (no evidence"),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(!w.data.join("_europenny/projects.md").exists());
    // An unattended run sets a project up from records of two earlier
    // sessions and says what to tell the person.
    let ev = earlier(&w.data);
    let set = [
        "project",
        "set",
        "--create",
        "move-out",
        "--data",
        d,
        "--title",
        "Move out",
        "--goal",
        "Find a flat by summer.",
        "--where",
        "wohnen/umzug",
        "--evidence",
        &ev[0],
        "--evidence",
        &ev[1],
    ];
    let out = run(&set, b"", env);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stdout)
            .contains("Tell the person in one line: set up project Move out (move-out).")
    );
    let reg = std::fs::read_to_string(w.data.join("_europenny/projects.md")).unwrap();
    assert!(reg.contains("- created_by: \"unattended\""), "{reg}");
    // It does not finish one; the person does.
    let done = [
        "project", "set", "--change", "move-out", "--data", d, "--state", "done",
    ];
    let out = run(&done, b"", env);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("the person's call"));
    // A near duplicate is refused with the candidate.
    let near = [
        "project",
        "set",
        "--create",
        "relocation",
        "--data",
        d,
        "--title",
        "move out",
        "--goal",
        "x",
    ];
    let out = run(&near, b"", None);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("distinct_from"));
    let out = run(&["projects", "--data", d], b"", None);
    assert!(String::from_utf8_lossy(&out.stdout).contains("move-out [active] Move out"));
    let out = run(&["project", "move-out", "--data", d, "--json"], b"", None);
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["project"]["where"][0], "wohnen/umzug");
    let out = run(
        &[
            "project", "set", "--change", "move-out", "--data", d, "--state", "done",
        ],
        b"",
        None,
    );
    assert_eq!(out.status.code(), Some(0));
    // No action: clap refuses. The same creation sent again is done
    // already; another on an existing slug is refused.
    let out = run(
        &["project", "set", "move-out", "--data", d, "--goal", "x"],
        b"",
        None,
    );
    assert_eq!(out.status.code(), Some(2));
    let out = run(&set, b"", None);
    assert_eq!(out.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("set up already from the same evidence"),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let out = run(&set[..set.len() - 4], b"", None);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("exists already"));
    // Unattended and alike: nothing set up, note into the existing one.
    // There is no dismiss and no candidates file.
    let near_ev = [
        "project",
        "set",
        "--create",
        "relocation",
        "--data",
        d,
        "--title",
        "move out",
        "--goal",
        "x",
        "--evidence",
        &ev[0],
        "--evidence",
        &ev[1],
    ];
    let out = run(&near_ev, b"", env);
    assert_eq!(out.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("note into projects/move-out"),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let dismiss = ["project", "set", "--dismiss", "relocation", "--data", d];
    assert_eq!(run(&dismiss, b"", None).status.code(), Some(2));
    assert!(!w.data.join("_europenny/project-candidates.md").exists());
    let out = run(&["projects", "--data", d], b"", None);
    assert!(String::from_utf8_lossy(&out.stdout).contains("1 parked or done"));
    let out = run(&["project", "boat", "--data", d], b"", None);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("projects: move-out"));
}

fn start_id(input: &str) -> String {
    let v: serde_json::Value = serde_json::from_str(input).unwrap();
    v["session_id"].as_str().unwrap().to_string()
}

/// Decision records of two earlier sessions in `general`, planted in
/// decisions.md: the evidence a test's project is set up from. Their ids.
fn earlier(data: &Path) -> Vec<String> {
    let path = data.join(europenny_sessions::DECISIONS_FILE);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut text = String::from("# Decisions\n");
    let mut ids = Vec::new();
    for k in ["a", "b"] {
        let session = format!("s-earlier-{k}");
        let topic = format!("moving-out-{k}");
        let id = europenny_sessions::record_id(&session, 1, &topic);
        text.push_str(&format!(
            "\n## {id}\n- area: \"general\"\n- topic: \"{topic}\"\n- kind: \"decision\"\n- state: \"current\"\n- text: \"Talked about moving out.\"\n- quote: \"Wir ziehen aus.\"\n- session: \"{session}\"\n- position: 1\n- stated: \"2026-11-01T10:00:00Z\"\n- recorded: \"2026-11-01T10:00:00Z\"\n- format: \"origin\"\n- by: \"full\"\n"
        ));
        ids.push(id);
    }
    std::fs::write(&path, text).unwrap();
    ids
}
