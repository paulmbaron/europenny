//! A learned transcript root is a boundary on content: what the person
//! typed before the root was learned is not read, archived, shown, quoted
//! or searched, in every path that reads a transcript. Synthetic
//! transcripts in temporary folders; names and words are invented.

use std::path::{Path, PathBuf};

use europenny_intake::IntakeConfig;
use serde_json::json;

use crate::queue::untimed_line;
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
    // A message without a readable time and nothing typed since before it
    // is not read either, and is said apart.
    let untimed = typed(NEW_WORDS, "not a time");
    w.transcript("p-older", "s-untimed", &[untimed]);
    let d = w.digest("s-untimed");
    assert_eq!(d.typed, 0);
    assert_eq!((d.before_boundary, d.untimed_before), (0, 1));
    assert!(d.render_text().contains("carries no readable time"));
}

#[test]
fn configured_roots_still_take_everything() {
    let w = Learned::new();
    // Another chat registered and read under the learned root first: its
    // boundary is stamped, and naming the root afterwards has it read whole.
    let early = w.transcript("p-old", "s-early", &resumed_lines());
    w.mark("s-early", &early);
    sweep(&w.data, "2026-12-16T12:00:30.000Z", false).unwrap();
    assert_eq!(w.digest("s-early").typed, 1);
    let stamped = w.entry("s-early").read_from;
    assert!(stamped.is_some_and(|r| r.since().is_some()));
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
    assert_eq!(w.digest("s-early").typed, 2);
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
    // The boundary of a new chat, and of an entry: stamped wins, a legacy
    // noted entry reads whole, an undecidable one is refused.
    let s = at("/b/projects/p/s.jsonl");
    assert_eq!(
        boundary_for_new(&cfg, &s),
        Ok(ReadFrom::Since("2026-12-05T00:00:00.000Z".into()))
    );
    assert_eq!(boundary_for_new(&configured, &s), Ok(ReadFrom::Whole));
    let broken = SessionsConfig {
        learned_problem: Some("damaged".into()),
        ..cfg.clone()
    };
    assert!(boundary_for_new(&broken, &s).is_err());
    assert!(boundary_for_new(&SessionsConfig::default(), &s).is_err());
    let mut entries = Vec::new();
    register(&mut entries, "s", &s, None, None, "T1", "hook");
    let mut e = entries.remove(0);
    assert!(entry_read_from(&e, Err("unreadable")).is_err());
    assert!(stamp_read_from(&mut e, Ok(&broken)).is_err());
    assert_eq!(e.read_from, None);
    stamp_read_from(&mut e, Ok(&cfg)).unwrap();
    stamp_read_from(&mut e, Ok(&configured)).unwrap();
    assert_eq!(
        entry_read_from(&e, Err("unreadable")).unwrap().since(),
        Some("2026-12-05T00:00:00.000Z")
    );
    e.read_from = None;
    e.noted = Some("T2".into());
    assert_eq!(entry_read_from(&e, Ok(&broken)), Ok(ReadFrom::Whole));
    // Messages before it, and without a time, are left out; positions stay.
    let text = [
        typed("Vorher.", "2026-12-04T23:59:59Z"),
        typed("Ohne Zeit.", "kaputt"),
        typed("Nachher.", "2026-12-05T00:00:00Z"),
    ]
    .join("\n");
    let mut t = read_transcript(text.as_bytes(), u64::MAX, MAX_LINE_BYTES, None).unwrap();
    assert_eq!(
        hide_before(&mut t, "2026-12-05T00:00:00.000Z"),
        Left {
            before: 1,
            untimed: 1
        }
    );
    assert_eq!(t.messages.len(), 1);
    assert_eq!(t.messages[0].position, 3);
    assert!(t.message(3).is_some() && t.message(1).is_none());
    // Review item 5: one without a time that follows a message typed after
    // the boundary is read; one before any such is counted apart.
    let since = "2026-12-05T00:00:00.000Z";
    assert_eq!(
        visible(
            &[
                None,
                Some("2026-12-06T00:00:00Z"),
                None,
                Some("2026-12-01T00:00:00Z"),
                Some("kaputt")
            ],
            since
        ),
        [
            Seen::Untimed,
            Seen::After,
            Seen::After,
            Seen::Before,
            Seen::After
        ]
    );
    assert_eq!(
        Left {
            before: 2,
            untimed: 1
        }
        .total(),
        3
    );
    assert!(
        untimed_line(2).contains("2 typed messages")
            && !untimed_line(2).contains("before europenny began reading this client's chats:")
    );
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

/// How the learned-roots file is lost.
#[derive(Clone, Copy, Debug)]
enum Loss {
    /// Damaged: a hook sets it aside.
    Damaged,
    /// Deleted.
    Deleted,
    /// The root's folder was missing for one hook: dropped.
    FolderGone,
}

/// When the next hook learns the root again in these tests.
const RELEARNED: &str = "2026-12-18T08:00:00.000Z";

impl Learned {
    fn roots_file(&self) -> PathBuf {
        self.data.join(LEARNED_ROOT_FILE)
    }

    fn entry(&self, id: &str) -> QueueEntry {
        queue_view(&self.data).unwrap().find(id).unwrap().clone()
    }

    /// A hook of a chat below the root at `now`.
    fn hook(&self, id: &str, now: &str) {
        let p = self.transcript("p-new", id, &[typed("Weiter.", now)]);
        let input =
            json!({"session_id": id, "transcript_path": p, "hook_event_name": "SessionStart"});
        mark_start(&self.data, input.to_string().as_bytes(), now, false).unwrap();
    }

    fn lose(&self, loss: Loss) {
        match loss {
            Loss::Damaged => std::fs::write(self.roots_file(), "{broken").unwrap(),
            Loss::Deleted => std::fs::remove_file(self.roots_file()).unwrap(),
            Loss::FolderGone => {
                let away = self.root.with_file_name("projects-away");
                std::fs::rename(&self.root, &away).unwrap();
                // A hook of a chat of another client while it is gone.
                let other = self
                    .root
                    .parent()
                    .unwrap()
                    .parent()
                    .unwrap()
                    .join("other/projects/p");
                std::fs::create_dir_all(&other).unwrap();
                let t = other.join("s-elsewhere.jsonl");
                std::fs::write(&t, typed("Anderswo.", "2026-12-17T08:00:00Z") + "\n").unwrap();
                let input = json!({"session_id": "s-elsewhere", "transcript_path": t, "hook_event_name": "SessionStart"});
                mark_start(
                    &self.data,
                    input.to_string().as_bytes(),
                    "2026-12-17T08:00:00.000Z",
                    false,
                )
                .unwrap();
                assert!(
                    read_learned_roots(&self.data)
                        .unwrap()
                        .iter()
                        .all(|l| !l.root.ends_with("claude\\projects")
                            && !l.root.ends_with("claude/projects")),
                    "dropped"
                );
                std::fs::rename(&away, &self.root).unwrap();
            }
        }
    }
}

/// Review item 1: a chat's boundary is fixed on its entry when it is first
/// registered. Losing the learned-roots file (damaged and set aside,
/// deleted, or the root dropped while its folder was briefly gone) and
/// learning the root again later moves no boundary: what was read stays
/// read, and the root gets its earliest known time back.
#[test]
fn a_lost_roots_file_moves_no_boundary() {
    for loss in [Loss::Damaged, Loss::Deleted, Loss::FolderGone] {
        let w = Learned::new();
        let p = w.transcript("p-old", "s-kept", &resumed_lines());
        w.mark("s-kept", &p);
        sweep(&w.data, "2026-12-16T12:01:00.000Z", false).unwrap();
        assert_eq!(
            w.entry("s-kept").read_from,
            Some(ReadFrom::Since(LEARNED.into())),
            "{loss:?}"
        );
        let d = w.digest("s-kept");
        let r = w.note("s-kept", &d.stamp, NEW_WORDS, 2).unwrap();
        assert!(!r.nothing, "{loss:?}");
        w.lose(loss);
        // Between the loss and the next hook: the chat keeps its boundary.
        let d = w.digest("s-kept");
        assert_eq!((d.typed, d.before_boundary), (1, 1), "{loss:?}");
        // The next hook learns the root again, later.
        w.hook("s-next", RELEARNED);
        let roots = read_learned_roots(&w.data).unwrap();
        let mine = roots.iter().find(|l| l.root.contains("claude")).unwrap();
        assert_eq!(
            mine.learned, LEARNED,
            "{loss:?}: the earliest known time comes back"
        );
        sweep(&w.data, "2026-12-18T09:00:00.000Z", false).unwrap();
        assert_eq!(
            w.entry("s-kept").read_from,
            Some(ReadFrom::Since(LEARNED.into())),
            "{loss:?}"
        );
        // What was read, archived and noted stays: the message typed
        // between the first learning and the second is still there.
        let d = w.digest("s-kept");
        assert_eq!(d.typed, 1, "{loss:?}");
        assert!(w.archive_text("s-kept").contains("neuen Tarif"), "{loss:?}");
        let found = archived_chats(&w.data).unwrap();
        assert!(
            found
                .messages
                .iter()
                .any(|m| m.text.contains("neuen Tarif")),
            "{loss:?}"
        );
        let recs = read_records(&w.data).unwrap();
        assert!(recs.iter().all(|r| !r.not_in_latest_note), "{loss:?}");
    }
}

/// Review item 1: while the learned roots cannot be read, a chat with no
/// boundary yet is not read at all (fail closed) and the sweep says why;
/// once a hook learns the root again it is stamped and read.
#[test]
fn an_unreadable_roots_file_reads_no_new_chat() {
    let w = Learned::new();
    let p = w.transcript("p-old", "s-kept", &resumed_lines());
    w.mark("s-kept", &p);
    sweep(&w.data, "2026-12-16T12:01:00.000Z", false).unwrap();
    // A chat marked, then the file is damaged before any sweep took it.
    let q = w.transcript("p-old", "s-late", &resumed_lines());
    w.mark("s-late", &q);
    w.lose(Loss::Damaged);
    let e = session_digest(&w.data, "s-late", DigestRequest::default()).unwrap_err();
    assert!(e.to_string().contains("cannot be decided"), "{e}");
    let rep = sweep(&w.data, "2026-12-17T12:00:00.000Z", false).unwrap();
    assert!(
        rep.warnings
            .iter()
            .any(|x| x.contains("not read yet") && x.contains("cannot be decided")),
        "{rep:?}"
    );
    assert_eq!(w.entry("s-late").read_from, None);
    assert!(w.archive_text("s-late").is_empty());
    assert!(
        !archived_chats(&w.data)
            .unwrap()
            .messages
            .iter()
            .any(|m| m.session == "s-late")
    );
    // The chat registered before keeps its boundary meanwhile.
    assert_eq!(w.digest("s-kept").typed, 1);
    // The next hook learns the root again: s-late gets the earliest time.
    w.hook("s-next", RELEARNED);
    sweep(&w.data, "2026-12-18T09:00:00.000Z", false).unwrap();
    assert_eq!(
        w.entry("s-late").read_from,
        Some(ReadFrom::Since(LEARNED.into()))
    );
    assert_eq!(w.digest("s-late").typed, 1);
}

/// Review item 1: an unreadable configuration never means "no boundary":
/// search keeps each chat's boundary, and a chat without one is refused.
#[test]
fn an_unreadable_configuration_hides_nothing_more() {
    let w = Learned::new();
    let p = w.transcript("p-old", "s-kept", &resumed_lines());
    w.mark("s-kept", &p);
    sweep(&w.data, "2026-12-16T12:01:00.000Z", false).unwrap();
    // An archive file from before this change still holds the old words.
    let raw = archive_path(&w.data, "s-kept");
    let old = std::fs::read_to_string(&raw).unwrap();
    let line = old.lines().find(|l| l.contains("neuen Tarif")).unwrap();
    let earlier = line
        .replace("Ich bleibe bei dem neuen Tarif bis Ende Juni.", OLD_WORDS)
        .replace("2026-12-16T09:00:00.000Z", "2026-12-10T09:00:00.000Z")
        .replace("\"position\":2", "\"position\":1");
    assert_ne!(earlier, line);
    std::fs::write(&raw, old.replace(line, &format!("{earlier}\n{line}"))).unwrap();
    assert!(
        std::fs::read_to_string(&raw)
            .unwrap()
            .contains("Stromvertrag")
    );
    // Read under a readable configuration it is hidden and counted.
    let found = archived_chats(&w.data).unwrap();
    assert_eq!(found.hidden, 1, "{found:?}");
    assert!(
        found
            .messages
            .iter()
            .any(|m| m.text.contains("neuen Tarif"))
    );
    let q = w.transcript("p-old", "s-late", &resumed_lines());
    w.mark("s-late", &q);
    std::fs::write(
        w.data.join("_europenny/europenny.toml"),
        "[sessions\nroots = 1",
    )
    .unwrap();
    let found = archived_chats(&w.data).unwrap();
    assert!(
        found
            .messages
            .iter()
            .all(|m| !m.text.contains("Stromvertrag")),
        "{found:?}"
    );
    let e = session_digest(&w.data, "s-late", DigestRequest::default()).unwrap_err();
    assert!(
        e.to_string().contains("cannot be decided") || e.to_string().contains("europenny.toml"),
        "{e}"
    );
}

/// Review item 4: a chat with only messages before its boundary is not
/// left unread when the archive step never sees it (archiving off, or the
/// person deleted its archive).
#[test]
fn an_all_before_chat_is_settled_without_the_archive() {
    for off in [true, false] {
        let w = Learned::new();
        let p = w.transcript(
            "p-old",
            "s-old",
            &[typed(OLD_WORDS, "2026-12-10T09:00:00Z")],
        );
        if off {
            std::fs::write(
                w.data.join("_europenny/europenny.toml"),
                "[sessions]\narchive = false\n",
            )
            .unwrap();
        }
        w.mark("s-old", &p);
        if !off {
            // Archived with a later message, its archive deleted by the
            // person, then the transcript rewritten to old messages only.
            w.transcript("p-old", "s-old", &resumed_lines());
            sweep(&w.data, "2026-12-16T12:00:20.000Z", false).unwrap();
            assert_eq!(w.entry("s-old").state, State::New);
            forget(&w.data, "s-old", "2026-12-16T12:00:40.000Z", false).unwrap();
            w.transcript(
                "p-old",
                "s-old",
                &[typed(OLD_WORDS, "2026-12-10T09:00:00Z")],
            );
            assert!(w.entry("s-old").forgotten.is_some());
        }
        let rep = sweep(&w.data, "2026-12-16T12:01:00.000Z", false).unwrap();
        let e = w.entry("s-old");
        assert_eq!(e.state, State::Read, "off {off}: {e:?}");
        assert_eq!(
            e.reason.as_deref(),
            Some(crate::archive::ALL_BEFORE_BOUNDARY)
        );
        assert_eq!(rep.unread, 1, "off {off}: only s-new is unread: {rep:?}");
        assert!(w.archive_text("s-old").is_empty());
    }
}

/// Review item 5: in a digest, a message without a time that comes after
/// one typed since the boundary is shown; one before is counted in its own
/// line, not as typed before europenny began reading.
#[test]
fn untimed_messages_are_said_apart() {
    let w = Learned::new();
    // A time that does not parse is no readable time.
    let untimed_first = typed("Ohne Zeit vorne.", "x");
    let untimed_later = typed("Ohne Zeit hinten.", "x");
    let p = w.transcript(
        "p-old",
        "s-mixed",
        &[
            untimed_first,
            typed(NEW_WORDS, "2026-12-16T09:00:00Z"),
            untimed_later,
        ],
    );
    w.mark("s-mixed", &p);
    sweep(&w.data, "2026-12-16T12:01:00.000Z", false).unwrap();
    let d = w.digest("s-mixed");
    assert_eq!(
        (d.typed, d.before_boundary, d.untimed_before),
        (2, 0, 1),
        "{d:?}"
    );
    let text = d.render_text();
    assert!(
        text.contains("Ohne Zeit hinten") && !text.contains("Ohne Zeit vorne"),
        "{text}"
    );
    assert!(
        text.contains("1 typed message of this chat carries no readable time"),
        "{text}"
    );
    assert!(!text.contains("earlier typed message"), "{text}");
}

/// What the assistant asked before the root was learned in these tests.
const OLD_ASKED: &str = "Soll ich fuer Projekt Falke den Mietvertrag kuendigen?";
/// What it asked after.
const NEW_ASKED: &str = "Soll ich den neuen Tarif so festhalten?";

/// A chat with a question from before the boundary, resumed with "Yes.";
/// with `asked_since` the assistant asked again after it.
fn answered_lines(asked_since: bool) -> Vec<String> {
    let mut l = vec![
        typed(OLD_WORDS, "2026-12-10T09:00:00Z"),
        reply(OLD_ASKED, "2026-12-10T09:00:05Z", None),
    ];
    if asked_since {
        l.push(reply(NEW_ASKED, "2026-12-16T08:59:00Z", None));
    }
    l.push(typed("Yes.", "2026-12-16T09:00:00Z"));
    l.push(reply("Gut.", "2026-12-16T09:00:05Z", None));
    l
}

impl Learned {
    /// The one record there is.
    fn record(&self) -> Record {
        let rs = read_records(&self.data).unwrap();
        assert_eq!(rs.len(), 1, "{rs:#?}");
        rs[0].clone()
    }

    /// Everything the data folder holds and the views of it, as one text.
    fn everything(&self, id: &str) -> String {
        let read = |p: &str| std::fs::read_to_string(self.data.join(p)).unwrap_or_default();
        [
            self.archive_text(id),
            read("_europenny/decisions.md"),
            read(&format!("_europenny/sessions/notes/{id}.md")),
            read("_europenny/journal.jsonl"),
            self.digest(id).render_text(),
            serde_json::to_string(&self.digest(id)).unwrap(),
            list_decisions(&self.data, Some("wohnen"), true)
                .unwrap()
                .render_text(),
            serde_json::to_string(&list_decisions(&self.data, None, true).unwrap()).unwrap(),
            serde_json::to_string(&archived_chats(&self.data).unwrap()).unwrap(),
        ]
        .join("\n")
    }

    /// Turn the archive's messages into lines written before the time of
    /// `asked` was kept, with `asked` as they had it.
    fn older_archive(&self, id: &str, asked: &str) {
        let text = self.archive_text(id);
        let lines: Vec<String> = text
            .lines()
            .map(|l| {
                let mut v: serde_json::Value = serde_json::from_str(l).unwrap();
                if v["kind"] == "message" {
                    v.as_object_mut().unwrap().remove("asked_from");
                    v["asked"] = json!(asked);
                }
                v.to_string()
            })
            .collect();
        std::fs::write(archive_path(&self.data, id), lines.join("\n") + "\n").unwrap();
    }
}

/// Outside review, fault 1: the assistant's text from before the boundary
/// is not kept as what a later message answers, whether the chat is swept,
/// read by a digest or noted, also not when its time is unknown. The short
/// answer then waits for the person.
#[test]
fn what_the_assistant_asked_before_the_boundary_is_not_kept() {
    let mut untimed = answered_lines(false);
    untimed[1] = reply(OLD_ASKED, "x", None);
    for lines in [answered_lines(false), untimed] {
        for swept in [true, false] {
            let w = Learned::new();
            let p = w.transcript("p-old", "s-old", &lines);
            if swept {
                w.mark("s-old", &p);
                sweep(&w.data, "2026-12-16T12:01:00.000Z", false).unwrap();
            }
            let d = w.digest("s-old");
            let out = w.note("s-old", &d.stamp, "Yes.", 2).unwrap();
            assert_eq!(out.changes[0].what, "proposed", "{out:#?}");
            assert_eq!(w.record().asked, None);
            let all = w.everything("s-old");
            assert!(!all.contains("Falke"), "swept {swept}: {all}");
        }
    }
}

/// Fault 1: what the assistant asked after the boundary is kept, alone,
/// through a fresh read, a resumed one, and the archive once the transcript
/// is gone.
#[test]
fn what_the_assistant_asked_since_the_boundary_is_kept() {
    let w = Learned::new();
    let mut lines = answered_lines(true);
    let p = w.transcript("p-old", "s-old", &lines);
    w.mark("s-old", &p);
    sweep(&w.data, "2026-12-16T12:01:00.000Z", false).unwrap();
    let kept = || {
        let a = read_archive(&w.data, "s-old").unwrap().unwrap();
        a.latest().unwrap().messages[0].asked.clone()
    };
    assert_eq!(kept().as_deref(), Some(NEW_ASKED));
    // The turn goes on: the read starts again at this message and sees
    // nothing before it.
    lines.push(reply("Notiert.", "2026-12-16T09:01:00Z", None));
    let p = w.transcript("p-old", "s-old", &lines);
    w.mark("s-old", &p);
    sweep(&w.data, "2026-12-16T12:02:00.000Z", false).unwrap();
    assert!(w.archive_text("s-old").contains("Notiert."));
    assert_eq!(kept().as_deref(), Some(NEW_ASKED));
    std::fs::remove_file(&p).unwrap();
    sweep(&w.data, "2026-12-16T12:03:00.000Z", false).unwrap();
    let d = w.digest("s-old");
    assert!(d.from_archive.is_some());
    let out = w.note("s-old", &d.stamp, "Yes.", 2).unwrap();
    assert_eq!(out.changes[0].what, "recorded", "{out:#?}");
    assert_eq!(w.record().asked.as_deref(), Some(NEW_ASKED));
    assert!(!w.everything("s-old").contains("Falke"));
}

/// Fault 1: an archive line written before the time of `asked` was kept
/// gives none of it when nothing establishes that time; while the
/// transcript is there, the sweep reads the question again from it.
#[test]
fn an_older_archive_line_gives_no_text_of_unknown_time() {
    // The transcript is gone.
    let w = Learned::new();
    let p = w.transcript("p-old", "s-old", &answered_lines(true));
    w.mark("s-old", &p);
    sweep(&w.data, "2026-12-16T12:01:00.000Z", false).unwrap();
    w.older_archive("s-old", &format!("{OLD_ASKED}\n{NEW_ASKED}"));
    std::fs::remove_file(&p).unwrap();
    sweep(&w.data, "2026-12-16T12:02:00.000Z", false).unwrap();
    let d = w.digest("s-old");
    let out = w.note("s-old", &d.stamp, "Yes.", 2).unwrap();
    assert_eq!(out.changes[0].what, "proposed", "{out:#?}");
    assert_eq!(w.record().asked, None);
    // The transcript is there and goes on.
    let w = Learned::new();
    let mut lines = answered_lines(true);
    let p = w.transcript("p-old", "s-old", &lines);
    w.mark("s-old", &p);
    sweep(&w.data, "2026-12-16T12:01:00.000Z", false).unwrap();
    w.older_archive("s-old", &format!("{OLD_ASKED}\n{NEW_ASKED}"));
    lines.push(reply("Notiert.", "2026-12-16T09:01:00Z", None));
    let p = w.transcript("p-old", "s-old", &lines);
    w.mark("s-old", &p);
    sweep(&w.data, "2026-12-16T12:02:00.000Z", false).unwrap();
    let a = read_archive(&w.data, "s-old").unwrap().unwrap();
    let last = a.latest().unwrap().messages[0].clone();
    assert_eq!(last.asked.as_deref(), Some(NEW_ASKED));
}

/// Fault 1: an archive line that follows another typed since the boundary
/// keeps what it answers, as archived: the order establishes its time. So
/// does a resumed read that starts there, a message without a time included.
#[test]
fn an_archived_question_between_two_later_messages_is_kept() {
    for time in ["2026-12-16T09:05:00Z", "x"] {
        let w = Learned::new();
        let mut lines = resumed_lines();
        lines.push(typed("Yes.", time));
        let p = w.transcript("p-old", "s-old", &lines);
        w.mark("s-old", &p);
        sweep(&w.data, "2026-12-16T12:01:00.000Z", false).unwrap();
        lines.push(reply("Notiert.", "2026-12-16T09:06:00Z", None));
        lines.push(typed("Danke, das passt so fuer mich.", "x"));
        let p = w.transcript("p-old", "s-old", &lines);
        w.mark("s-old", &p);
        sweep(&w.data, "2026-12-16T12:02:00.000Z", false).unwrap();
        std::fs::remove_file(&p).unwrap();
        sweep(&w.data, "2026-12-16T12:03:00.000Z", false).unwrap();
        let a = read_archive(&w.data, "s-old").unwrap().unwrap();
        let m = &a.latest().unwrap().messages;
        assert_eq!(
            m.iter().map(|m| m.position).collect::<Vec<_>>(),
            [2, 3, 4],
            "{time}"
        );
        assert_eq!(m[1].reply.as_deref(), Some("Notiert."));
        let d = w.digest("s-old");
        w.note("s-old", &d.stamp, "Yes.", 3).unwrap();
        assert_eq!(w.record().asked.as_deref(), Some("Gut, bis Ende Juni."));
    }
}

/// Fault 1: a reply stamped before the boundary is not kept either, and a
/// chat of a configured root keeps every word, its archive lines as before.
#[test]
fn a_reply_from_before_the_boundary_is_not_kept_and_whole_chats_are_unchanged() {
    let w = Learned::new();
    let lines = [
        typed(NEW_WORDS, "2026-12-16T09:00:00Z"),
        reply(OLD_ASKED, "2026-12-10T09:00:05Z", None),
        typed("Yes.", "2026-12-16T09:01:00Z"),
    ];
    let p = w.transcript("p-old", "s-old", &lines);
    w.mark("s-old", &p);
    sweep(&w.data, "2026-12-16T12:01:00.000Z", false).unwrap();
    let d = w.digest("s-old");
    w.note("s-old", &d.stamp, "Yes.", 2).unwrap();
    assert_eq!(w.record().asked, None);
    assert!(!w.everything("s-old").contains("Falke"));

    let w = Learned::new();
    std::fs::write(
        w.data.join("_europenny/europenny.toml"),
        format!(
            "[sessions]\nroots = [\"{}\"]\n",
            w.root.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    let p = w.transcript("p-old", "s-old", &answered_lines(true));
    w.mark("s-old", &p);
    sweep(&w.data, "2026-12-16T12:01:00.000Z", false).unwrap();
    assert!(!w.archive_text("s-old").contains("asked_from"));
    let d = w.digest("s-old");
    w.note("s-old", &d.stamp, "Yes.", 2).unwrap();
    assert_eq!(w.record().asked, Some(format!("{OLD_ASKED}\n{NEW_ASKED}")));
}

/// Outside review, fault 2: that a chat is read whole once the person names
/// its root, and from its boundary before, is no change of what a short
/// answer answers: a re-read makes no new version.
#[test]
fn another_read_bound_makes_no_new_version() {
    let w = Learned::new();
    let p = w.transcript("p-old", "s-old", &answered_lines(true));
    w.mark("s-old", &p);
    sweep(&w.data, "2026-12-16T12:01:00.000Z", false).unwrap();
    let d = w.digest("s-old");
    w.note("s-old", &d.stamp, "Yes.", 2).unwrap();
    let first = w.record();
    let toml = w.data.join("_europenny/europenny.toml");
    let reread = |what: &str| {
        let d: NoteDraft = serde_json::from_value(json!({
            "session": "s-old", "stamp": w.digest("s-old").stamp, "reread": true,
            "resolutions": [{"area": "wohnen", "kind": "decision", "topic": "power-contract",
                "text": "The person decided about the power contract.", "quote": "Yes.", "position": 2}]
        }))
        .unwrap();
        note_session(
            &IntakeConfig::new(&w.data),
            &d,
            "2026-12-17T11:00:00.000Z",
            By::Full,
        )
        .unwrap();
        assert_eq!(w.record(), first, "{what}");
    };
    reread("the same boundary");
    std::fs::write(
        &toml,
        format!(
            "[sessions]\nroots = [\"{}\"]\n",
            w.root.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    assert_eq!(w.digest("s-old").typed, 2);
    reread("read whole");
    std::fs::remove_file(&toml).unwrap();
    assert_eq!(w.digest("s-old").typed, 1);
    reread("from the boundary again");
}

/// Second review, item 6: a chat read whole now is still compared with what
/// it held from its boundary, not only by the end of the text: a question
/// put in after the boundary is a change of what the answer answers.
#[test]
fn a_question_added_since_the_boundary_is_a_change_when_read_whole() {
    let w = Learned::new();
    let p = w.transcript("p-old", "s-old", &answered_lines(false));
    w.mark("s-old", &p);
    sweep(&w.data, "2026-12-16T12:01:00.000Z", false).unwrap();
    let d = w.digest("s-old");
    w.note("s-old", &d.stamp, "Yes.", 2).unwrap();
    assert_eq!(w.record().asked, None);
    std::fs::write(
        w.data.join("_europenny/europenny.toml"),
        format!(
            "[sessions]\nroots = [\"{}\"]\n",
            w.root.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    w.transcript("p-old", "s-old", &answered_lines(true));
    let d: NoteDraft = serde_json::from_value(json!({
        "session": "s-old", "stamp": w.digest("s-old").stamp, "reread": true,
        "resolutions": [{"area": "wohnen", "kind": "decision", "topic": "power-contract",
            "text": "The person decided about the power contract.", "quote": "Yes.", "position": 2}]
    }))
    .unwrap();
    note_session(
        &IntakeConfig::new(&w.data),
        &d,
        "2026-12-17T11:00:00.000Z",
        By::Full,
    )
    .unwrap();
    assert_eq!(read_records(&w.data).unwrap().len(), 2);
}

/// The line a view shows in place of context it does not show, and the
/// words that ask for the person's review.
const WITHHELD_LINE: &str = "earlier context is withheld";
const ASK: &str = "ask the person";

impl Learned {
    /// Turn the one record into one an older version wrote, with `asked` as
    /// it stored it: current, and without the boundary it was read under.
    fn older_record(&self, asked: &str) {
        let mut r = self.record();
        r.asked = Some(asked.to_string());
        r.proposal_reason = None;
        r.state = RecordState::Current;
        let text: String = render_decisions(&[r])
            .lines()
            .filter(|l| !l.starts_with("- context_"))
            .map(|l| format!("{l}\n"))
            .collect();
        std::fs::write(self.data.join(DECISIONS_FILE), text).unwrap();
    }

    /// A chat swept and its answer "Yes." noted; its transcript.
    fn answered(&self, lines: &[String], position: usize) -> PathBuf {
        let p = self.transcript("p-old", "s-old", lines);
        self.mark("s-old", &p);
        sweep(&self.data, "2026-12-16T12:01:00.000Z", false).unwrap();
        let d = self.digest("s-old");
        self.note("s-old", &d.stamp, "Yes.", position).unwrap();
        p
    }

    /// `decisions` with everything, as text and as JSON.
    fn listed(&self) -> (String, String) {
        let l = list_decisions(&self.data, Some("wohnen"), true).unwrap();
        (l.render_text(), serde_json::to_string(&l).unwrap())
    }

    /// Take away every source: the transcript and the tool's own copy.
    fn lose_sources(&self, p: &Path) {
        std::fs::remove_file(p).unwrap();
        forget(&self.data, "s-old", "2026-12-17T12:00:00.000Z", false).unwrap();
    }

    fn configure_root(&self) {
        std::fs::write(
            self.data.join("_europenny/europenny.toml"),
            format!(
                "[sessions]\nroots = [\"{}\"]\n",
                self.root.to_string_lossy().replace('\\', "/")
            ),
        )
        .unwrap();
    }
}

/// Outside review, point 6: a record an older version wrote holds what the
/// assistant asked before the boundary. No view shows it; one line says so,
/// and the short answer that depends on it waits for the person's word.
#[test]
fn stored_context_from_before_the_boundary_is_shown_in_no_view() {
    let w = Learned::new();
    let p = w.answered(&answered_lines(false), 2);
    for sources in [true, false] {
        w.older_record(OLD_ASKED);
        if !sources {
            w.lose_sources(&p);
        }
        let (text, json) = w.listed();
        for t in [&text, &json] {
            assert!(!t.contains("Falke"), "{t}");
            assert!(t.contains(WITHHELD_LINE) && t.contains(ASK), "{t}");
            assert!(t.contains("Yes."), "the person's words stay: {t}");
        }
    }
    // The person's yes settles the review; the context stays withheld.
    confirm(&w.data, &w.record().id, true, "2026-12-17T13:00:00.000Z").unwrap();
    let (text, json) = w.listed();
    for t in [&text, &json] {
        assert!(!t.contains("Falke") && !t.contains(ASK), "{t}");
        assert!(t.contains(WITHHELD_LINE), "{t}");
    }
}

/// Context that is shown to lie after the boundary is not lost: by the
/// transcript, by the archive, by a chat that began after it, or because
/// the record was written under the boundary.
#[test]
fn stored_context_since_the_boundary_is_still_shown() {
    let both = format!("{OLD_ASKED}\n{NEW_ASKED}");
    for gone in [false, true] {
        let w = Learned::new();
        let p = w.answered(&answered_lines(true), 2);
        if gone {
            std::fs::remove_file(&p).unwrap();
        } else {
            std::fs::remove_file(archive_path(&w.data, "s-old")).unwrap();
        }
        w.older_record(NEW_ASKED);
        let (text, _) = w.listed();
        assert!(text.contains(NEW_ASKED), "gone {gone}: {text}");
        assert!(!text.contains(WITHHELD_LINE) && !text.contains(ASK));
        // Of a text that began before it, the later part.
        w.older_record(&both);
        let (text, json) = w.listed();
        assert!(!text.contains("Falke") && !json.contains("Falke"), "{text}");
        assert!(text.contains(NEW_ASKED) && text.contains(WITHHELD_LINE));
        assert!(!text.contains(ASK), "what it answers is there: {text}");
    }
    // Nothing is left of the chat, and it began after the boundary.
    let w = Learned::new();
    let p = w.answered(
        &[
            typed(NEW_WORDS, "2026-12-16T09:00:00Z"),
            reply(NEW_ASKED, "2026-12-16T09:00:05Z", None),
            typed("Yes.", "2026-12-16T09:01:00Z"),
        ],
        2,
    );
    w.older_record(NEW_ASKED);
    w.lose_sources(&p);
    let (text, _) = w.listed();
    assert!(
        text.contains(NEW_ASKED) && !text.contains(WITHHELD_LINE),
        "{text}"
    );
    // It began before it, and the record was written under the boundary.
    let w = Learned::new();
    let p = w.answered(&answered_lines(true), 2);
    w.lose_sources(&p);
    let (text, _) = w.listed();
    assert!(
        text.contains(NEW_ASKED) && !text.contains(WITHHELD_LINE),
        "{text}"
    );
}

/// A chat of a configured root is read whole, and its context shown.
#[test]
fn stored_context_of_a_configured_root_is_shown() {
    let w = Learned::new();
    w.configure_root();
    let p = w.answered(&answered_lines(false), 2);
    w.lose_sources(&p);
    let (text, _) = w.listed();
    assert!(
        text.contains(OLD_ASKED) && !text.contains(WITHHELD_LINE),
        "{text}"
    );
}

/// `session context`: a dry run names the records and never their text;
/// asked to, it removes that text, and what the views say stays the same.
#[test]
fn withheld_context_is_removed_only_when_asked() {
    let w = Learned::new();
    let p = w.answered(&answered_lines(true), 2);
    let file = w.data.join(DECISIONS_FILE);
    let read = || std::fs::read_to_string(&file).unwrap();
    let run = |remove| old_context(&w.data, "2026-12-18T10:00:00.000Z", remove).unwrap();
    // Nothing to remove from a record written under the boundary.
    let was = read();
    assert!(run(true).affected.is_empty());
    assert_eq!(read(), was);

    w.older_record(&format!("{OLD_ASKED}\n{NEW_ASKED}"));
    let id = w.record().id;
    let was = read();
    let rep = run(false);
    let shown = rep.render_text() + &serde_json::to_string(&rep).unwrap();
    assert_eq!(rep.affected, std::slice::from_ref(&id));
    assert!(shown.contains("dry run (nothing changed)") && shown.contains(&id));
    assert!(
        !shown.contains("Falke") && !shown.contains("Yes."),
        "{shown}"
    );
    assert_eq!(read(), was);
    // The later part stays.
    run(true);
    assert!(!read().contains("Falke"), "{}", read());
    assert_eq!(w.record().asked.as_deref(), Some(NEW_ASKED));
    assert!(run(false).affected.is_empty());
    assert!(!w.everything("s-old").contains("Falke"));

    // Nothing of it is later: the answer still asks for the person, and the
    // same words read again are no new version.
    std::fs::write(&p, answered_lines(false).join("\n") + "\n").unwrap();
    w.older_record(OLD_ASKED);
    run(true);
    assert_eq!(w.record().asked, None);
    let (text, json) = w.listed();
    assert!(text.contains(ASK) && json.contains(ASK), "{text}");
    assert!(text.contains("earlier context was removed"), "{text}");
    let d: NoteDraft = serde_json::from_value(json!({
        "session": "s-old", "stamp": w.digest("s-old").stamp, "reread": true,
        "resolutions": [{"area": "wohnen", "kind": "decision", "topic": "power-contract",
            "text": "The person decided about the power contract.", "quote": "Yes.", "position": 2}]
    }))
    .unwrap();
    let now = "2026-12-18T11:00:00.000Z";
    note_session(&IntakeConfig::new(&w.data), &d, now, By::Full).unwrap();
    assert!(w.listed().0.contains(ASK));
}

/// Whether context is earlier cannot be decided for a chat the queue does
/// not know: it is withheld, and never removed.
#[test]
fn context_of_an_unknown_chat_is_withheld_and_kept() {
    let w = Learned::new();
    w.answered(&answered_lines(true), 2);
    w.older_record(NEW_ASKED);
    std::fs::remove_file(w.data.join(QUEUE_FILE)).unwrap();
    assert!(w.listed().0.contains(WITHHELD_LINE));
    let rep = old_context(&w.data, "2026-12-18T10:00:00.000Z", true).unwrap();
    assert!(rep.affected.is_empty());
    assert_eq!(rep.undecided.len(), 1);
    assert_eq!(rep.undecided[0].id, w.record().id);
    assert_eq!(w.record().asked.as_deref(), Some(NEW_ASKED));
}

// ------------------------------------ outside review, second round

/// A sentence before the boundary, as the sentence around a quote.
const OLD_SENTENCE: &str = "Das Projekt Falke laeuft weiter.";
const REMOVE_AT: &str = "2026-12-18T10:00:00.000Z";

impl Learned {
    /// Set (or take away) `read_from` of a chat's queue entry, as an earlier
    /// version left it.
    fn read_from(&self, id: &str, value: Option<serde_json::Value>) {
        let file = self.data.join(QUEUE_FILE);
        let text = std::fs::read_to_string(&file).unwrap();
        let lines: Vec<String> = text
            .lines()
            .map(|l| {
                let mut v: serde_json::Value = serde_json::from_str(l).unwrap();
                if v["session_id"] == id {
                    let o = v.as_object_mut().unwrap();
                    o.remove("read_from");
                    o.extend(value.clone().map(|x| ("read_from".to_string(), x)));
                }
                v.to_string()
            })
            .collect();
        std::fs::write(&file, lines.join("\n") + "\n").unwrap();
    }

    /// The one record as an older version wrote it from a message typed
    /// before the boundary, with the sentences around its quote.
    fn older_message(&self) {
        let mut r = self.record();
        r.stated = Some("2026-12-10T09:00:00.000Z".into());
        r.before = Some(OLD_SENTENCE.into());
        r.after = Some(OLD_SENTENCE.into());
        r.asked = None;
        r.words = None;
        r.context_since = None;
        r.state = RecordState::Current;
        r.proposal_reason = None;
        std::fs::write(self.data.join(DECISIONS_FILE), render_decisions(&[r])).unwrap();
    }

    fn person_digest(&self) -> String {
        let opts = europenny_intake::DigestOptions {
            since: europenny_intake::Since::Last,
            as_of: chrono::NaiveDate::from_ymd_opt(2026, 12, 19).unwrap(),
        };
        let d = europenny_intake::digest(&IntakeConfig::new(&self.data), &opts, None).unwrap();
        d.render_text() + &serde_json::to_string(&d).unwrap()
    }

    fn removed(&self) -> serde_json::Value {
        serde_json::to_value(old_context(&self.data, REMOVE_AT, true).unwrap()).unwrap()
    }
}

/// Review, item 1: a chat noted before boundaries were kept counts as read
/// whole. Under a learned root its stored context goes by the root's
/// boundary all the same, and so does what a new note of it stores.
#[test]
fn a_chat_noted_before_boundaries_were_kept_shows_no_earlier_context() {
    let w = Learned::new();
    w.answered(&answered_lines(false), 2);
    for stamp in [None, Some(json!("whole"))] {
        w.older_record(OLD_ASKED);
        w.read_from("s-old", stamp);
        let (text, json) = w.listed();
        for t in [&text, &json] {
            assert!(!t.contains("Falke"), "{t}");
            assert!(t.contains(WITHHELD_LINE), "{t}");
        }
        let rep = old_context(&w.data, REMOVE_AT, false).unwrap();
        assert_eq!(rep.affected, [w.record().id]);
    }
    // A new note of it stores no more than that.
    std::fs::write(w.data.join(DECISIONS_FILE), "").unwrap();
    let around = [OLD_SENTENCE; 8].join(" ");
    let message = format!("{around} {OLD_WORDS} {around}");
    let mut lines = answered_lines(false);
    lines[0] = typed(&message, "2026-12-10T09:00:00Z");
    w.transcript("p-old", "s-old", &lines);
    let d: NoteDraft = serde_json::from_value(json!({
        "session": "s-old", "stamp": w.digest("s-old").stamp, "reread": true,
        "resolutions": [
            {"area": "wohnen", "kind": "decision", "topic": "power-contract",
             "text": "Cancels it.", "quote": OLD_WORDS, "position": 1},
            {"area": "wohnen", "kind": "decision", "topic": "lease",
             "text": "Agrees.", "quote": "Yes.", "position": 2}]
    }))
    .unwrap();
    let cfg = IntakeConfig::new(&w.data);
    let out = note_session(&cfg, &d, "2026-12-18T11:00:00.000Z", By::Full).unwrap();
    assert!(
        !out.render_text().contains("Falke"),
        "{}",
        out.render_text()
    );
    let rs = read_records(&w.data).unwrap();
    assert_eq!(rs.len(), 2);
    for r in &rs {
        assert_eq!((&r.asked, &r.before, &r.after), (&None, &None, &None));
    }
    let yes = rs.iter().find(|r| r.quote == "Yes.").unwrap();
    assert_eq!(yes.state, RecordState::Proposed, "what it answers is open");
    // The root named by the person: its chats are read whole again.
    std::fs::write(w.data.join(DECISIONS_FILE), "").unwrap();
    w.configure_root();
    note_session(&cfg, &d, "2026-12-18T12:00:00.000Z", By::Full).unwrap();
    assert!(w.listed().0.contains(OLD_ASKED));
    // Roots named elsewhere say nothing about a chat below a learned one.
    let other = w.root.with_file_name("other");
    std::fs::write(
        w.data.join("_europenny/europenny.toml"),
        format!(
            "[sessions]\nroots = [\"{}\"]\n",
            other.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    assert!(!w.listed().0.contains("Falke"), "{}", w.listed().0);
}

/// Review, item 2: the sentences around a quote typed before the boundary
/// are in no view, no answer, no run log line and no digest.
#[test]
fn sentences_from_before_the_boundary_are_in_no_answer() {
    let w = Learned::new();
    w.answered(&answered_lines(true), 2);
    w.older_message();
    let id = w.record().id;
    let (text, json) = w.listed();
    assert!(text.contains(WITHHELD_LINE) && json.contains(WITHHELD_LINE));
    let mut said = vec![text, json];
    // decision_confirm answers no, and then a later note replaces it.
    for yes in [false, true] {
        let out = confirm(&w.data, &id, yes, "2026-12-17T13:00:00.000Z").unwrap();
        assert!(!out.changes.is_empty());
        said.push(out.render_text());
        said.push(serde_json::to_string(&out).unwrap());
    }
    let p = w.transcript(
        "p-new",
        "s-next",
        &[typed(NEW_WORDS, "2026-12-17T14:00:00Z")],
    );
    w.mark("s-next", &p);
    let out = w
        .note("s-next", &w.digest("s-next").stamp, NEW_WORDS, 1)
        .unwrap();
    assert!(out.changes.iter().any(|c| c.what == "superseded"));
    said.push(out.render_text());
    said.push(serde_json::to_string(&out).unwrap());
    said.push(std::fs::read_to_string(w.data.join("_europenny/journal.jsonl")).unwrap());
    said.push(w.person_digest());
    for t in &said {
        assert!(!t.contains("Falke"), "{t}");
    }
}

/// Review, item 3: a source that cannot be read is not one that is gone:
/// nothing is removed on its account, and the report says why.
#[test]
fn an_unreadable_source_removes_nothing() {
    type Break = fn(&Learned, &Path);
    let broken: [(&str, Break); 5] = [
        ("a folder in its place", |_, p| {
            std::fs::remove_file(p).unwrap();
            std::fs::create_dir(p).unwrap();
        }),
        ("another format", |_, p| {
            std::fs::write(p, "nothing of it\n").unwrap();
        }),
        ("a damaged line", |_, p| {
            let t = typed("Vorher.", "2026-12-10T09:00:00Z");
            std::fs::write(p, format!("{t}\n{{broken\n")).unwrap();
        }),
        ("its drive is not there", |_, p| {
            let dir = p.parent().unwrap();
            std::fs::rename(dir, dir.with_file_name("away")).unwrap();
        }),
        ("the archive is damaged", |w, p| {
            std::fs::remove_file(p).unwrap();
            std::fs::write(archive_path(&w.data, "s-old"), "nothing of it\n").unwrap();
        }),
    ];
    for (what, make) in broken {
        let w = Learned::new();
        let p = w.answered(&answered_lines(true), 2);
        w.older_record(NEW_ASKED);
        if what != "the archive is damaged" {
            std::fs::remove_file(archive_path(&w.data, "s-old")).unwrap();
        }
        make(&w, &p);
        assert!(w.listed().0.contains(WITHHELD_LINE), "{what}");
        let v = w.removed();
        assert_eq!(v["affected"], json!([]), "{what}: {v}");
        let one = &v["undecided"][0];
        assert_eq!(one["id"], json!(w.record().id), "{what}: {v}");
        assert!(one["reason"].as_str().unwrap().contains("read"), "{v}");
        assert_eq!(w.record().asked.as_deref(), Some(NEW_ASKED), "{what}");
    }
    // Really gone, its folder there: decided, and removed when asked.
    let w = Learned::new();
    let p = w.answered(&answered_lines(true), 2);
    w.older_record(NEW_ASKED);
    w.lose_sources(&p);
    const NAMED_BEFORE: &str = "naming that folder there again";
    let dry = old_context(&w.data, REMOVE_AT, false).unwrap();
    assert!(
        dry.render_text().contains(NAMED_BEFORE),
        "{}",
        dry.render_text()
    );
    let rep = old_context(&w.data, REMOVE_AT, true).unwrap();
    assert_eq!(rep.affected, [w.record().id]);
    assert!(rep.render_text().contains(NAMED_BEFORE));
    assert!(
        rep.render_text().contains("run log"),
        "{}",
        rep.render_text()
    );
}

/// Review, item 5: a server decides on a record's context once, and again
/// when its chat's files changed; what could not be read is tried again.
#[test]
fn a_verdict_is_kept_until_a_file_changes() {
    let w = Learned::new();
    let p = w.answered(&answered_lines(true), 2);
    std::fs::remove_file(archive_path(&w.data, "s-old")).unwrap();
    w.older_record(NEW_ASKED);
    let mut cache = ViewCache::default();
    let mut shown = || {
        let l = list_decisions_cached(&w.data, Some("wohnen"), true, &mut cache).unwrap();
        l.render_text().contains(NEW_ASKED)
    };
    let write = |bytes: &[u8], time: std::time::SystemTime| {
        std::fs::write(&p, bytes).unwrap();
        let f = std::fs::File::options().write(true).open(&p).unwrap();
        f.set_modified(time).unwrap();
    };
    let good = std::fs::read(&p).unwrap();
    let bad = vec![b'x'; good.len()];
    let time = std::fs::metadata(&p).unwrap().modified().unwrap();
    let later = |s| time + std::time::Duration::from_secs(s);
    assert!(shown());
    write(&bad, time);
    assert!(shown(), "the same size and time: not read again");
    write(&bad, later(5));
    assert!(!shown());
    write(&good, later(5));
    assert!(shown(), "a read error is not kept");
    // Lines damaged in a file that was read stay so until it changes.
    let mut broken = typed("Vorher.", "2026-12-10T09:00:00Z") + "\n{broken";
    broken.push_str(&" ".repeat(good.len() - broken.len() - 1));
    broken.push('\n');
    write(broken.as_bytes(), later(10));
    assert!(!shown());
    write(&good, later(10));
    assert!(!shown(), "the same size and time: not read again");
    write(&good, later(15));
    assert!(shown());
}
