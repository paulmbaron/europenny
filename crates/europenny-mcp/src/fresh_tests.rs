//! A Codex chat and another open server, over the server's own calls.

use std::io::Write as _;
use std::path::PathBuf;

use europenny_sessions::{Caller, Client, ClientHomes, sweep_with};
use serde_json::{Value, json};

use crate::context::{Settings, ToolProfile};
use crate::server::EuropennyServer;
use crate::tools::ToolOutput;

const ID: &str = "0199a1b2-0000-7000-8000-00000000000a";
const FOUND: &str = "2026-12-20T09:00:00.000Z";
const AT: &str = "2026-12-20T10:00:00.000Z";

struct World {
    _tmp: tempfile::TempDir,
    data: PathBuf,
    file: PathBuf,
}

fn row(kind: &str, payload: Value) -> String {
    json!({"timestamp": AT, "type": kind, "payload": payload}).to_string() + "\n"
}

fn typed(words: &str) -> String {
    row(
        "event_msg",
        json!({"type": "item_completed", "thread_id": ID, "turn_id": "t", "item":
            {"type": "UserMessage", "id": "u", "content": [{"type": "text", "text": words}]}}),
    )
}

impl World {
    /// Codex found, and one chat typed since that no sweep has seen.
    fn new() -> World {
        let tmp = tempfile::tempdir().unwrap();
        let (data, codex) = (tmp.path().join("data"), tmp.path().join("codex"));
        let day = codex.join("sessions/2026/12/20");
        std::fs::create_dir_all(&day).unwrap();
        europenny_sessions::ensure_data_dir(&data).unwrap();
        let homes = ClientHomes::none().with(Client::Codex, &codex);
        sweep_with(
            &data,
            FOUND,
            false,
            &europenny_sessions::Outside {
                homes: homes.clone(),
                ..Default::default()
            },
            &mut || {},
        )
        .unwrap();
        let file = day.join(format!("rollout-2026-12-20T09-00-00-{ID}.jsonl"));
        let head = row(
            "session_meta",
            json!({"id": ID, "cwd": "/w/boat", "source": "cli"}),
        );
        std::fs::write(&file, head + &typed("We sell the boat in May.")).unwrap();
        World {
            _tmp: tmp,
            data,
            file,
        }
    }

    fn say(&self, words: &str) {
        let mut f = std::fs::File::options()
            .append(true)
            .open(&self.file)
            .unwrap();
        f.write_all(typed(words).as_bytes()).unwrap();
    }

    fn server(&self, profile: ToolProfile) -> EuropennyServer {
        let mut s = Settings::new(&self.data);
        s.profile = profile;
        EuropennyServer::new(s)
    }
}

fn call(s: &EuropennyServer, tool: &str, args: Value) -> ToolOutput {
    let me = Caller {
        thread: ID.into(),
        turn: None,
    };
    s.call_from(tool, args.as_object(), Some(&me))
}

fn search(s: &EuropennyServer, words: &str) -> String {
    call(s, "search", json!({"query": words})).text
}

#[test]
fn the_first_lookup_shows_what_was_just_typed_elsewhere() {
    let w = World::new();
    let s = w.server(ToolProfile::Full);
    let t = search(&s, "boat");
    assert!(t.contains("We sell the boat in May."), "{t}");
    w.say("Not under 4000 for the trailer.");
    let t = search(&s, "trailer");
    assert!(t.contains("Not under 4000 for the trailer."), "{t}");
    assert!(!t.contains("typed just now"), "{t}");
}

#[test]
fn a_chat_reads_from_the_descriptions_alone_how_to_note_itself() {
    let tools = EuropennyServer::tools();
    let of = |name: &str| {
        let t = tools.iter().find(|t| t.name == name).unwrap();
        t.description.clone().unwrap().to_string()
    };
    let d = of("session_digest");
    assert!(
        d.contains("session \"current\"") && d.contains("same turn"),
        "{d}"
    );
    assert!(d.contains("session_note") && d.contains("stamp"), "{d}");
    let n = of("session_note");
    assert!(
        n.contains("session \"current\"") && n.contains("session_digest"),
        "{n}"
    );
}

#[test]
fn the_reader_names_itself_as_current_too() {
    let w = World::new();
    let s = w.server(ToolProfile::Full);
    let d = call(
        &s,
        "session_digest",
        json!({"session": "current", "format": "json"}),
    );
    assert!(!d.is_error, "{}", d.text);
    let d: Value = serde_json::from_str(&d.text).unwrap();
    let n = call(
        &s,
        "session_note",
        json!({"session": "current", "reader_session": "current", "stamp": d["stamp"], "nothing": true}),
    );
    // Its own id, so the note is refused or kept under it, never "current".
    let queue = std::fs::read_to_string(w.data.join("_europenny/sessions/queue.jsonl")).unwrap();
    assert!(!queue.contains("\"current\""), "{}\n{queue}", n.text);
    let e = s.call_now(
        "session_note",
        json!({"session": ID, "reader_session": "current", "stamp": d["stamp"], "nothing": true})
            .as_object(),
    );
    assert!(
        e.is_error && e.text.contains("did not say which chat"),
        "{}",
        e.text
    );
}

#[test]
fn a_running_write_holds_no_lookup_and_loses_no_words() {
    let w = World::new();
    let s = w.server(ToolProfile::Full);
    let lock = europenny_intake::JournalLock::acquire(&w.data).unwrap();
    let start = std::time::Instant::now();
    let t = search(&s, "boat");
    // Waiting for the lock takes two seconds.
    assert!(start.elapsed() < std::time::Duration::from_millis(1_500));
    assert!(
        t.contains("scope: 1 chat(s) hold words typed just now"),
        "{t}"
    );
    let j = call(&s, "search", json!({"query": "boat", "format": "json"})).text;
    let j: Value = serde_json::from_str(&j).unwrap();
    assert!(j["not_covered_yet"].is_string(), "{j}");
    drop(lock);
    let t = search(&s, "boat");
    assert!(t.contains("We sell the boat in May."), "{t}");
    assert!(!t.contains("typed just now"), "{t}");
}

#[test]
fn only_a_lookup_in_the_full_profile_takes_words_in() {
    let w = World::new();
    let copy = w.data.join(format!("_europenny/sessions/raw/{ID}.jsonl"));
    for p in [ToolProfile::ReadOnly, ToolProfile::Unattended] {
        let t = search(&w.server(p), "boat");
        assert!(!t.contains("We sell"), "{t}");
    }
    let s = w.server(ToolProfile::Full);
    call(&s, "session_guide", json!({}));
    assert!(!copy.exists());
    for tool in ["decisions", "recent_work", "session_queue", "overview"] {
        let _ = std::fs::remove_file(&copy);
        let w = World::new();
        call(&w.server(ToolProfile::Full), tool, json!({}));
        let copy = w.data.join(format!("_europenny/sessions/raw/{ID}.jsonl"));
        assert!(copy.exists(), "{tool}");
    }
}
