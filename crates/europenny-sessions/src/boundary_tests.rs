//! A learned transcript root is a boundary on content: what the person
//! typed before the root was learned is not read, archived, shown, quoted
//! or searched, in every path that reads a transcript. Synthetic
//! transcripts in temporary folders; names and words are invented.

use std::path::{Path, PathBuf};

use europenny_intake::IntakeConfig;
use serde_json::json;

use crate::transcript::tests::{reply, typed};
use crate::*;

/// When the tool learned the root in these tests.
const LEARNED: &str = "2026-12-15T08:00:00.000Z";
const OLD_WORDS: &str = "Wir kuendigen den Stromvertrag bei Beispiel Energie zum Jahresende.";
const NEW_WORDS: &str = "Ich bleibe bei dem neuen Tarif bis Ende Juni.";

struct Learned {
    _tmp: tempfile::TempDir,
    data: PathBuf,
    root: PathBuf,
}

impl Learned {
    /// A data folder without configured roots; a chat that starts at
    /// [`LEARNED`] teaches the root `claude/projects`.
    fn new() -> Learned {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let root = tmp.path().join("claude").join("projects");
        std::fs::create_dir_all(data.join("wohnen")).unwrap();
        std::fs::create_dir_all(root.join("p-new")).unwrap();
        let t = root.join("p-new/s-new.jsonl");
        std::fs::write(&t, typed("Hallo.", "2026-12-15T08:00:01Z") + "\n").unwrap();
        let input =
            json!({"session_id": "s-new", "transcript_path": t, "hook_event_name": "SessionStart"});
        mark_start(&data, input.to_string().as_bytes(), LEARNED, false).unwrap();
        assert!(sessions_config(&data).unwrap().learned);
        Learned {
            _tmp: tmp,
            data,
            root,
        }
    }

    fn transcript(&self, project: &str, id: &str, lines: &[String]) -> PathBuf {
        std::fs::create_dir_all(self.root.join(project)).unwrap();
        let p = self.root.join(project).join(format!("{id}.jsonl"));
        std::fs::write(&p, lines.join("\n") + "\n").unwrap();
        p
    }

    fn mark(&self, id: &str, path: &Path) {
        let input =
            json!({"session_id": id, "transcript_path": path, "hook_event_name": "SessionEnd"});
        mark(
            &self.data,
            input.to_string().as_bytes(),
            "2026-12-16T12:00:00.000Z",
            false,
        )
        .unwrap();
    }

    fn archive_text(&self, id: &str) -> String {
        std::fs::read_to_string(archive_path(&self.data, id)).unwrap_or_default()
    }

    fn digest(&self, id: &str) -> SessionDigest {
        session_digest(
            &self.data,
            id,
            DigestRequest {
                register: true,
                ..Default::default()
            },
        )
        .unwrap()
    }

    fn note(
        &self,
        id: &str,
        stamp: &str,
        quote: &str,
        position: usize,
    ) -> Result<NoteOutcome, SessionError> {
        let d: NoteDraft = serde_json::from_value(json!({
            "session": id, "stamp": stamp,
            "resolutions": [{"area": "wohnen", "kind": "decision", "topic": "power-contract",
                "text": "The person decided about the power contract.", "quote": quote, "position": position}]
        }))
        .unwrap();
        note_session(
            &IntakeConfig::new(&self.data),
            &d,
            "2026-12-17T10:00:00.000Z",
            By::Full,
        )
    }
}

/// An older chat of another project, typed before the root was learned and
/// resumed after it.
fn resumed_lines() -> Vec<String> {
    vec![
        typed(OLD_WORDS, "2026-12-10T09:00:00Z"),
        reply("Notiert.", "2026-12-10T09:00:05Z", None),
        typed(NEW_WORDS, "2026-12-16T09:00:00Z"),
        reply("Gut, bis Ende Juni.", "2026-12-16T09:00:05Z", None),
    ]
}

#[test]
fn a_resumed_older_chat_keeps_nothing_typed_before_the_root_was_learned() {
    let w = Learned::new();
    let p = w.transcript("p-old", "s-old", &resumed_lines());
    w.mark("s-old", &p);
    let rep = sweep(&w.data, "2026-12-16T12:01:00.000Z", false).unwrap();
    assert!(rep.archive.sessions >= 1, "{rep:?}");
    // The archive holds the words typed after the boundary only.
    let a = w.archive_text("s-old");
    assert!(a.contains("neuen Tarif"), "{a}");
    assert!(!a.contains("Stromvertrag"), "{a}");
    // The digest shows the later message at its own position, and says in
    // one line how many lie before the boundary and how to ask for them.
    let d = w.digest("s-old");
    assert_eq!(d.typed, 1);
    assert_eq!(d.turns.len(), 1);
    assert_eq!(d.turns[0].position, 2, "positions do not shift");
    let text = d.render_text();
    assert!(!text.contains("Stromvertrag"), "{text}");
    assert!(
        text.contains("1 earlier typed message") && text.contains("[sessions] roots"),
        "{text}"
    );
    // One message asked for by its position: not there.
    assert!(
        session_digest(
            &w.data,
            "s-old",
            DigestRequest {
                position: Some(1),
                ..Default::default()
            }
        )
        .is_err()
    );
    // It cannot be quoted; the later one can.
    assert!(w.note("s-old", &d.stamp, OLD_WORDS, 1).is_err());
    let out = w.note("s-old", &d.stamp, NEW_WORDS, 2).unwrap();
    assert_eq!(out.changes[0].what, "recorded");
    // The note archived nothing of the earlier part either.
    assert!(!w.archive_text("s-old").contains("Stromvertrag"));
    // Search does not find it.
    let chats = archived_chats(&w.data).unwrap();
    assert!(
        chats
            .messages
            .iter()
            .all(|m| !m.text.contains("Stromvertrag")),
        "{chats:?}"
    );
    assert!(
        chats
            .messages
            .iter()
            .any(|m| m.text.contains("neuen Tarif"))
    );
}

#[test]
fn a_digest_of_an_older_session_by_id_reads_nothing_before_the_boundary() {
    let w = Learned::new();
    // No hook reported this chat; it was typed before the root was learned.
    w.transcript(
        "p-older",
        "s-older",
        &[
            typed(OLD_WORDS, "2026-12-09T09:00:00Z"),
            reply("Notiert.", "2026-12-09T09:00:05Z", None),
        ],
    );
    let d = w.digest("s-older");
    assert_eq!(d.typed, 0);
    assert!(d.turns.is_empty());
    let text = d.render_text();
    assert!(!text.contains("Stromvertrag"), "{text}");
    assert!(text.contains("1 earlier typed message"), "{text}");
    assert!(!w.archive_text("s-older").contains("Stromvertrag"));
    assert!(w.note("s-older", &d.stamp, OLD_WORDS, 1).is_err());
    assert!(
        archived_chats(&w.data)
            .unwrap()
            .messages
            .iter()
            .all(|m| !m.text.contains("Stromvertrag"))
    );
    // A message without a readable time counts as before the boundary.
    let untimed = typed(NEW_WORDS, "not a time");
    w.transcript("p-older", "s-untimed", &[untimed]);
    let d = w.digest("s-untimed");
    assert_eq!(d.typed, 0);
    assert!(d.render_text().contains("1 earlier typed message"));
}

#[test]
fn configured_roots_still_take_everything() {
    let w = Learned::new();
    let p = w.transcript("p-old", "s-old", &resumed_lines());
    std::fs::write(
        w.data.join("_europenny/europenny.toml"),
        format!(
            "[sessions]\nroots = [\"{}\"]\n",
            w.root.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    w.mark("s-old", &p);
    sweep(&w.data, "2026-12-16T12:01:00.000Z", false).unwrap();
    assert!(w.archive_text("s-old").contains("Stromvertrag"));
    let d = w.digest("s-old");
    assert_eq!(d.typed, 2);
    assert!(!d.render_text().contains("earlier typed message"));
    let out = w.note("s-old", &d.stamp, OLD_WORDS, 1).unwrap();
    assert_eq!(out.changes[0].what, "recorded");
}

#[test]
fn the_boundary_is_decided_on_strings() {
    let base = if cfg!(windows) { "C:" } else { "" };
    let at = |p: &str| format!("{base}{p}");
    let cfg = SessionsConfig {
        roots: vec![at("/a/projects"), at("/b/projects")],
        learned: true,
        learned_since: vec![
            "2026-12-01T00:00:00.000Z".into(),
            "2026-12-05T00:00:00.000Z".into(),
        ],
        ..SessionsConfig::default()
    };
    assert_eq!(
        content_boundary(&cfg, &at("/b/projects/p/s.jsonl")).as_deref(),
        Some("2026-12-05T00:00:00.000Z")
    );
    assert_eq!(
        content_boundary(&cfg, &at("/a/projects/p/s.jsonl")).as_deref(),
        Some("2026-12-01T00:00:00.000Z")
    );
    // Below no learned root: the latest boundary, never none.
    assert_eq!(
        content_boundary(&cfg, &at("/c/projects/p/s.jsonl")).as_deref(),
        Some("2026-12-05T00:00:00.000Z")
    );
    let configured = SessionsConfig {
        roots: vec![at("/a/projects")],
        ..SessionsConfig::default()
    };
    assert_eq!(
        content_boundary(&configured, &at("/a/projects/p/s.jsonl")),
        None
    );
    // Messages before it, and without a time, are left out; positions stay.
    let text = [
        typed("Vorher.", "2026-12-04T23:59:59Z"),
        typed("Ohne Zeit.", "kaputt"),
        typed("Nachher.", "2026-12-05T00:00:00Z"),
    ]
    .join("\n");
    let mut t = read_transcript(text.as_bytes(), u64::MAX, MAX_LINE_BYTES, None).unwrap();
    assert_eq!(hide_before(&mut t, "2026-12-05T00:00:00.000Z"), 2);
    assert_eq!(t.messages.len(), 1);
    assert_eq!(t.messages[0].position, 3);
    assert!(t.message(3).is_some() && t.message(1).is_none());
}

/// A chat resumed after the install in which nothing new was typed holds
/// nothing to read: once archived it is read, not counted as unread, and a
/// message typed later makes it new again.
#[test]
fn a_resumed_chat_with_nothing_new_is_not_counted_unread() {
    let w = Learned::new();
    let lines = vec![
        typed(OLD_WORDS, "2026-12-10T09:00:00Z"),
        reply("Notiert.", "2026-12-10T09:00:05Z", None),
    ];
    let p = w.transcript("p-old", "s-quiet", &lines);
    w.mark("s-quiet", &p);
    sweep(&w.data, "2026-12-16T12:01:00.000Z", false).unwrap();
    let v = queue_view(&w.data).unwrap();
    let e = v.find("s-quiet").unwrap();
    assert_eq!(e.state, State::Read, "{e:?}");
    assert!(e.noted.is_none());
    assert!(v.unread().iter().all(|e| e.session_id != "s-quiet"));
    assert!(!w.archive_text("s-quiet").contains("Stromvertrag"));
    // The person types again: new, with the new message only.
    let mut more = lines.clone();
    more.push(typed(NEW_WORDS, "2026-12-17T09:00:00Z"));
    std::fs::write(&p, more.join("\n") + "\n").unwrap();
    w.mark("s-quiet", &p);
    sweep(&w.data, "2026-12-17T12:01:00.000Z", false).unwrap();
    assert_eq!(
        queue_view(&w.data).unwrap().find("s-quiet").unwrap().state,
        State::New
    );
    let d = w.digest("s-quiet");
    assert_eq!(d.turns.len(), 1);
    assert_eq!(d.turns[0].position, 2);
}

/// The hooks run `session mark` and the quiet `session sweep` of one event
/// side by side. A sweep that runs before the mark of the same event is
/// written (here: before the first chat taught the root) loses nothing:
/// the next sweep takes the registration.
#[test]
fn a_sweep_before_the_mark_of_its_event_loses_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let root = tmp.path().join("claude/projects/p");
    std::fs::create_dir_all(&root).unwrap();
    let t = root.join("s-first.jsonl");
    std::fs::write(&t, typed(NEW_WORDS, "2026-12-15T08:00:05Z") + "\n").unwrap();
    // The sweep wins the race: no mark, no root yet.
    let rep = sweep(&data, "2026-12-15T08:00:01.000Z", false).unwrap();
    assert_eq!(rep.listed, 0);
    assert!(queue_view(&data).unwrap().find("s-first").is_none());
    // Then the mark of the same event.
    let input =
        json!({"session_id": "s-first", "transcript_path": t, "hook_event_name": "SessionStart"});
    mark_start(
        &data,
        input.to_string().as_bytes(),
        "2026-12-15T08:00:00.000Z",
        false,
    )
    .unwrap();
    // The next sweep takes it, and archives what was typed.
    sweep(&data, "2026-12-15T09:00:00.000Z", false).unwrap();
    let v = queue_view(&data).unwrap();
    assert_eq!(v.find("s-first").unwrap().state, State::New);
    assert_eq!(v.pending_marks, 0);
    assert!(
        std::fs::read_to_string(archive_path(&data, "s-first"))
            .unwrap()
            .contains("neuen Tarif")
    );
}
