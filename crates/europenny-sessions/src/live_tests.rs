//! A Codex chat that names itself, and words found while it runs.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::transcript::codex_tests::{THREAD, agent, head, row, user};
use crate::*;

const FOUND: &str = "2026-12-20T09:00:00.000Z";
const AT: &str = "2026-12-20T10:00:00.000Z";
const LATER: &str = "2026-12-20T12:00:00.000Z";
const TURN: &str = "0199a1b2-0000-7000-8000-0000000000f1";
const NEXT: &str = "0199a1b2-0000-7000-8000-0000000000f2";
const FORK: &str = "0199a1b2-0000-7000-8000-0000000000b1";
const SET_BACK: &str = "0199a1b2-0000-7000-8000-0000000000c1";

struct World {
    _tmp: tempfile::TempDir,
    data: PathBuf,
    codex: PathBuf,
}

fn turn(id: &str) -> String {
    row(
        AT,
        "event_msg",
        json!({"type": "task_started", "turn_id": id}),
    )
}

fn chat(id: &str, source: Value, turns: &[(&str, &str)]) -> Vec<String> {
    let mut v = vec![head(AT, id, json!({"source": source}))];
    for (t, words) in turns {
        v.push(turn(t));
        v.push(user(AT, id, words));
    }
    v
}

fn caller(thread: &str, turn: Option<&str>) -> Caller {
    Caller {
        thread: thread.into(),
        turn: turn.map(str::to_string),
    }
}

impl World {
    /// With Codex found at [`FOUND`].
    fn new() -> World {
        let tmp = tempfile::tempdir().unwrap();
        let (data, codex) = (tmp.path().join("data"), tmp.path().join("codex"));
        ensure_data_dir(&data).unwrap();
        std::fs::create_dir_all(codex.join("sessions/2026/12/20")).unwrap();
        let w = World {
            _tmp: tmp,
            data,
            codex,
        };
        w.sweep(FOUND);
        w
    }

    fn sweep(&self, now: &str) -> SweepReport {
        let homes = ClientHomes::none().with(Client::Codex, &self.codex);
        sweep_with(&self.data, now, false, &homes, &mut || {}).unwrap()
    }

    fn put(&self, id: &str, lines: &[String]) -> PathBuf {
        let p = self
            .codex
            .join("sessions/2026/12/20")
            .join(format!("rollout-2026-12-20T09-00-00-{id}.jsonl"));
        std::fs::write(&p, lines.join("\n") + "\n").unwrap();
        p
    }

    fn settings(&self, text: &str) {
        std::fs::write(self.data.join("_europenny/europenny.toml"), text).unwrap();
    }

    fn current(&self, c: &Caller) -> Result<String, String> {
        current_session(&self.data, Some(c)).map_err(|e| e.to_string())
    }

    fn take(&self, a: &mut Watch) {
        let homes = ClientHomes::none().with(Client::Codex, &self.codex);
        a.take(&self.data, &homes, LATER).unwrap();
    }

    fn found(&self, words: &str) -> bool {
        let all = archived_chats(&self.data).unwrap();
        all.messages().any(|m| m.text == words)
    }
}

fn append(p: &Path, text: &str) {
    use std::io::Write as _;
    let mut f = std::fs::File::options().append(true).open(p).unwrap();
    f.write_all(text.as_bytes()).unwrap();
}

#[test]
fn the_caller_is_what_the_client_says_and_only_in_the_form_of_an_id() {
    let of = |v: Value| Caller::from_meta(v.as_object().unwrap());
    assert_eq!(
        of(json!({"threadId": THREAD, "sessionId": FORK,
            "x-codex-turn-metadata": {"turn_id": TURN}})),
        Some(caller(THREAD, Some(TURN)))
    );
    assert_eq!(of(json!({"threadId": THREAD})), Some(caller(THREAD, None)));
    for none in [
        json!({}),
        json!({"sessionId": THREAD}),
        json!({"threadId": "../x"}),
        json!({"threadId": 7}),
    ] {
        assert_eq!(of(none), None);
    }
}

#[test]
fn a_chat_notes_itself_with_its_own_words_only() {
    let w = World::new();
    w.put(
        THREAD,
        &chat(THREAD, json!("cli"), &[(TURN, "We sell the boat in May.")]),
    );
    // A second chat at once, in the same folder.
    w.put(
        FORK,
        &chat(FORK, json!("cli"), &[(NEXT, "The boat stays with us.")]),
    );
    let id = w.current(&caller(THREAD, Some(TURN))).unwrap();
    assert_eq!(id, THREAD);
    assert_eq!(w.current(&caller(FORK, Some(NEXT))).unwrap(), FORK);
    let req = DigestRequest {
        register: true,
        ..DigestRequest::default()
    };
    let d = session_digest(&w.data, &id, req).unwrap();
    let note = |quote: &str| {
        let d = json!({"session": id, "stamp": d.stamp, "resolutions": [{"area": "general",
            "kind": "decision", "topic": "boat", "text": "The person decided about the boat.",
            "quote": quote, "position": 1}]});
        note_session(
            &europenny_intake::IntakeConfig::new(&w.data),
            &serde_json::from_value(d).unwrap(),
            LATER,
            By::Full,
        )
    };
    assert!(note("The boat stays with us.").is_err());
    note("We sell the boat in May.").unwrap();
    let kept = read_records(&w.data).unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].session, THREAD);
}

#[test]
fn a_chat_that_cannot_be_told_is_refused_with_what_to_do() {
    let w = World::new();
    let e = current_session(&w.data, None).unwrap_err().to_string();
    assert!(e.contains("did not say which chat"), "{e}");
    let me = caller(THREAD, Some(TURN));
    let e = w.current(&me).unwrap_err();
    assert!(
        e.contains("CODEX_HOME") && e.contains("not recorded"),
        "{e}"
    );
    // The turn is not written yet, or only quoted in a message.
    let quoted = format!("\"turn_id\":\"{TURN}\"");
    let mut lines = chat(THREAD, json!("cli"), &[(NEXT, &quoted)]);
    w.put(THREAD, &lines);
    let e = w.current(&me).unwrap_err();
    assert!(e.contains("call again"), "{e}");
    lines.push(turn(TURN));
    let p = w.put(THREAD, &lines);
    assert_eq!(w.current(&me).unwrap(), THREAD);
    // Set back: the file that goes on is the one with this turn.
    let on = format!("{THREAD}_{SET_BACK}");
    w.put(
        &on,
        &chat(
            THREAD,
            json!("cli"),
            &[("0199a1b2-0000-7000-8000-0000000000f3", "No.")],
        ),
    );
    assert_eq!(w.current(&me).unwrap(), THREAD);
    let third = caller(THREAD, Some("0199a1b2-0000-7000-8000-0000000000f3"));
    assert_eq!(w.current(&third).unwrap(), on);
    let e = w.current(&caller(THREAD, None)).unwrap_err();
    assert!(e.contains("2 transcripts fit"), "{e}");
    // Two files that hold the turn: a copy decides nothing.
    let away = w.codex.join("archived_sessions");
    std::fs::create_dir(&away).unwrap();
    std::fs::copy(&p, away.join(p.file_name().unwrap())).unwrap();
    assert!(w.current(&me).unwrap_err().contains("2 transcripts fit"));
}

#[test]
fn threads_the_person_did_not_start_and_clients_left_out_are_refused() {
    let w = World::new();
    let me = caller(THREAD, Some(TURN));
    for source in [json!({"subagent": "review"}), json!("exec")] {
        w.put(
            THREAD,
            &chat(THREAD, source, &[(TURN, "We sell the boat in May.")]),
        );
        let e = w.current(&me).unwrap_err();
        assert!(e.contains("never read or noted"), "{e}");
    }
    assert!(read_queue(&w.data).unwrap().entries.is_empty());
    let lines = chat(THREAD, json!("cli"), &[(TURN, "We sell the boat in May.")]);
    w.put(THREAD, &lines);
    w.settings("[sessions]\nleave_out = [\"codex\"]\n");
    let e = w.current(&me).unwrap_err();
    assert!(e.contains("leave_out"), "{e}");
    // No copy is kept, but a decision can still be noted.
    w.settings("[sessions]\narchive = false\n");
    assert_eq!(w.current(&me).unwrap(), THREAD);
}

#[test]
fn the_watch_sees_typed_words_and_nothing_else() {
    let w = World::new();
    let mut a = Watch::default();
    let mut b = Watch::default();
    assert!(!a.typed(&w.data).unwrap());
    let p = w.put(
        THREAD,
        &chat(THREAD, json!("cli"), &[(TURN, "We sell the boat in May.")]),
    );
    // Seen by both; nothing is written by looking, and it stays due.
    assert!(a.typed(&w.data).unwrap() && b.typed(&w.data).unwrap());
    assert!(a.typed(&w.data).unwrap());
    assert!(read_queue(&w.data).unwrap().entries.is_empty());
    w.take(&mut a);
    assert!(w.found("We sell the boat in May."));
    // The other one sees that it was taken.
    assert!(!a.typed(&w.data).unwrap() && !b.typed(&w.data).unwrap());
    // The assistant's words are no reason, nor a message that names a mark.
    append(&p, &(agent(AT, THREAD, "Noted.") + "\n"));
    append(&p, &(agent(AT, THREAD, r#""type":"UserMessage""#) + "\n"));
    assert!(!a.typed(&w.data).unwrap() && !b.typed(&w.data).unwrap());
    // Half a line waits for its end.
    let line = user(AT, THREAD, "Not under 4000.");
    let (one, two) = line.split_at(line.len() - 4);
    append(&p, one);
    assert!(!a.typed(&w.data).unwrap());
    append(&p, &format!("{two}\n"));
    assert!(a.typed(&w.data).unwrap());
    w.take(&mut a);
    assert!(w.found("Not under 4000."));
    assert!(!a.typed(&w.data).unwrap() && !b.typed(&w.data).unwrap());
    // Words taken back are taken back in the copy as well.
    let back = json!({"type": "thread_rolled_back", "num_turns": 1});
    append(&p, &(row(AT, "event_msg", back) + "\n"));
    assert!(a.typed(&w.data).unwrap());
    w.take(&mut a);
    assert!(!w.found("Not under 4000."));
    assert!(!a.typed(&w.data).unwrap());
    // While another write runs it stays due.
    append(&p, &(user(AT, THREAD, "Cash only.") + "\n"));
    assert!(a.typed(&w.data).unwrap());
    let lock = europenny_intake::JournalLock::acquire(&w.data).unwrap();
    let busy = a.take(&w.data, &ClientHomes::none(), LATER).unwrap_err();
    assert!(busy.is_busy(), "{busy}");
    drop(lock);
    assert!(a.typed(&w.data).unwrap());
    w.take(&mut a);
    assert!(w.found("Cash only."));
}

#[test]
fn the_watch_leaves_alone_what_a_sweep_would() {
    let w = World::new();
    let lines = chat(THREAD, json!("cli"), &[(TURN, "We sell the boat in May.")]);
    let p = w.put(THREAD, &lines);
    let typed = || Watch::default().typed(&w.data).unwrap();
    assert!(typed());
    for off in ["leave_out = [\"codex\"]", "archive = false"] {
        w.settings(&format!("[sessions]\n{off}\n"));
        assert!(!typed(), "{off}");
    }
    w.settings("");
    // From before Codex was found.
    let old = chrono::DateTime::parse_from_rfc3339("2026-12-19T09:00:00Z").unwrap();
    let f = std::fs::File::options().write(true).open(&p).unwrap();
    f.set_modified(old.into()).unwrap();
    drop(f);
    assert!(!typed());
    // A thread nobody typed is known as such after one sweep.
    let exec = chat(THREAD, json!("exec"), &[(TURN, "We sell the boat in May.")]);
    w.put(THREAD, &exec);
    assert!(typed());
    w.sweep(LATER);
    assert!(!typed());
}

/// Run by hand for the numbers in docs/SESSIONS.md:
/// `cargo test --release -p europenny-sessions watch_costs -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement"]
fn watch_costs() {
    let w = World::new();
    let id = |i: usize| format!("0199a1b2-0000-7000-8000-{i:012x}");
    // 200 chats taken in, 1,800 from before Codex was found.
    let old = chrono::DateTime::parse_from_rfc3339("2026-12-19T09:00:00Z").unwrap();
    for i in 0..2_000 {
        let id = id(i);
        let p = w.put(
            &id,
            &chat(&id, json!("cli"), &[(TURN, "We sell the boat in May.")]),
        );
        if i >= 200 {
            let f = std::fs::File::options().write(true).open(&p).unwrap();
            f.set_modified(old.into()).unwrap();
        }
    }
    let big = id(9_999);
    let mut lines = chat(&big, json!("cli"), &[(TURN, "We sell the boat in May.")]);
    let filler = row(
        AT,
        "response_item",
        json!({"type": "function_call_output", "output": "x".repeat(20_000)}),
    );
    lines.extend(std::iter::repeat_n(filler.clone(), 2_500));
    let p = w.put(&big, &lines);
    while w.sweep(LATER).archive.remaining > 0 {}
    let time = |what: &str, f: &mut dyn FnMut()| {
        let t = std::time::Instant::now();
        f();
        println!("{what}: {:.1} ms", t.elapsed().as_secs_f64() * 1e3);
    };
    let mut a = Watch::default();
    time("first look, 2001 chats", &mut || {
        assert!(!a.typed(&w.data).unwrap())
    });
    for _ in 0..3 {
        time("nothing changed", &mut || {
            assert!(!a.typed(&w.data).unwrap())
        });
    }
    append(&p, &(filler + "\n"));
    time("one 50 MB file grew by 20 KB, nothing typed", &mut || {
        assert!(!a.typed(&w.data).unwrap())
    });
    append(&p, &(user(AT, &big, "Not under 4000.") + "\n"));
    time("the same file, typed", &mut || {
        assert!(a.typed(&w.data).unwrap())
    });
    time("taking it in", &mut || w.take(&mut a));
    assert!(w.found("Not under 4000."));
    let d = session_digest(&w.data, &big, DigestRequest::default()).unwrap();
    let d = json!({"session": big, "stamp": d.stamp, "nothing": true});
    note_session(
        &europenny_intake::IntakeConfig::new(&w.data),
        &serde_json::from_value(d).unwrap(),
        LATER,
        By::Full,
    )
    .unwrap();
    append(&p, &(user(AT, &big, "Cash only.") + "\n"));
    assert!(a.typed(&w.data).unwrap());
    time("taking it in, noted before", &mut || w.take(&mut a));
    assert!(w.found("Cash only."));
    time("current_session in the 50 MB file", &mut || {
        assert_eq!(w.current(&caller(&big, Some(TURN))).unwrap(), big)
    });
}
