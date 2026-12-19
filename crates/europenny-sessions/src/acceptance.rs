//! The acceptance cases of docs/SESSIONS.md, on synthetic transcripts in
//! temporary folders. Names, amounts and words are invented.

use std::path::{Path, PathBuf};

use europenny_intake::{IntakeConfig, JournalLock, read_journal};
use serde_json::json;

use crate::transcript::tests::{reply, typed};
use crate::*;

const NOW: &str = "2026-12-18T10:00:00.000Z";

/// A data folder with two areas and one fact sheet, and a transcript root.
struct World {
    _tmp: tempfile::TempDir,
    data: PathBuf,
    root: PathBuf,
}

impl World {
    fn new() -> World {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let root = tmp.path().join("transcripts");
        std::fs::create_dir_all(data.join("wohnen/akten")).unwrap();
        std::fs::create_dir_all(data.join("auto/akten")).unwrap();
        std::fs::create_dir_all(root.join("project-a")).unwrap();
        std::fs::write(
            data.join("auto/akten/2026-03-20-beispiel-leasing-bestaetigung.md"),
            "---\nid: 2026-03-20-beispiel-leasing-bestaetigung\ntitle: Leasing confirmation\nvault: auto\ntype: confirmation\nsubject: lease-4711\ncounterparty: Beispiel Leasing GmbH\ndoc_date: 2026-03-20\nsource: mail:x\nstatus: open\nreviewed: 2026-03-25\nfacts:\n  - {key: monthly_rate, value: 635.10, unit: EUR, level: document}\n---\nConfirmation.\n",
        )
        .unwrap();
        let w = World {
            _tmp: tmp,
            data,
            root,
        };
        w.with_root();
        w
    }

    fn cfg(&self) -> IntakeConfig {
        IntakeConfig::new(&self.data)
    }

    fn with_root(&self) {
        std::fs::create_dir_all(self.data.join("_europenny")).unwrap();
        let r = self.root.to_string_lossy().replace('\\', "/");
        std::fs::write(
            self.data.join("_europenny/europenny.toml"),
            format!("[sessions]\nroots = [\"{r}\"]\n"),
        )
        .unwrap();
    }

    fn transcript(&self, id: &str, lines: &[String]) -> PathBuf {
        let p = self.root.join("project-a").join(format!("{id}.jsonl"));
        std::fs::write(&p, lines.join("\n") + "\n").unwrap();
        p
    }

    /// Register by hook input, as `session mark` does.
    fn mark(&self, id: &str, path: &Path) {
        let input = json!({"session_id": id, "transcript_path": path, "hook_event_name": "SessionEnd", "reason": "exit"});
        mark(&self.data, input.to_string().as_bytes(), NOW, false).unwrap();
    }

    fn stamp(&self, id: &str) -> String {
        session_digest(&self.data, id, DigestRequest::default())
            .unwrap()
            .stamp
    }

    fn note(&self, d: serde_json::Value) -> Result<NoteOutcome, SessionError> {
        self.note_by(d, By::Full)
    }

    fn note_by(&self, d: serde_json::Value, by: By) -> Result<NoteOutcome, SessionError> {
        note_session(&self.cfg(), &serde_json::from_value(d).unwrap(), NOW, by)
    }

    fn records(&self) -> Vec<Record> {
        read_records(&self.data).unwrap()
    }

    fn decide(
        &self,
        id: &str,
        topic: &str,
        quote: &str,
        position: usize,
    ) -> Result<NoteOutcome, SessionError> {
        self.note(json!({
            "session": id, "stamp": self.stamp(id),
            "resolutions": [{"area": "wohnen", "kind": "decision", "topic": topic,
                "text": "The person will keep the flat for another year.", "quote": quote, "position": position}],
            "log": [{"area": "wohnen", "done": "Talked about the lease.", "open": "Deposit.", "files": ["wohnen/notiz.md"]}]
        }))
    }
}

fn day(d: u32, h: u32) -> String {
    format!("2026-12-{d:02}T{h:02}:00:00Z")
}

#[test]
fn a_decision_in_a_typed_message_is_recorded_with_its_quote() {
    let w = World::new();
    let p = w.transcript(
        "s-one",
        &[
            typed("Hallo, kurze Frage zur Wohnung.", &day(10, 9)),
            reply("Gern.", &day(10, 9), None),
            typed("Wir bleiben noch ein Jahr in der Wohnung.", &day(10, 10)),
            reply(
                "Wir bleiben noch ein Jahr in der Wohnung, notiert.",
                &day(10, 10),
                Some("C:/model/wohnen/notiz.md"),
            ),
        ],
    );
    w.mark("s-one", &p);
    let d = session_digest(&w.data, "s-one", DigestRequest::default()).unwrap();
    assert_eq!(d.turns[0].position, 2);
    assert!(
        d.render_text()
            .contains("files written: C:/model/wohnen/notiz.md")
    );
    let out = w
        .decide(
            "s-one",
            "stay-or-move",
            "Wir bleiben noch ein Jahr in der Wohnung.",
            2,
        )
        .unwrap();
    assert_eq!(out.changes.len(), 1);
    assert_eq!(out.changes[0].what, "recorded");
    let records = read_records(&w.data).unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0].quote,
        "Wir bleiben noch ein Jahr in der Wohnung."
    );
    assert_eq!(records[0].asked.as_deref(), Some("Gern."));
    assert_eq!(
        records[0].stated.as_deref(),
        Some("2026-12-10T10:00:00.000Z")
    );
    assert_eq!(records[0].by, "full");
    assert_eq!(records[0].state, RecordState::Current);
    assert_eq!(records[0].session, "s-one");
    // The note, the area log below _europenny, the queue state.
    let note = std::fs::read_to_string(w.data.join("_europenny/sessions/notes/s-one.md")).unwrap();
    assert_eq!(SessionNote::parse(&note).unwrap().resolutions.len(), 1);
    let log = std::fs::read_to_string(w.data.join("_europenny/sessions/logs/wohnen.md")).unwrap();
    assert!(log.contains("- done: Talked about the lease."), "{log}");
    assert!(!w.data.join("wohnen/SESSIONS.md").exists());
    assert_eq!(std::fs::read_dir(w.data.join("wohnen")).unwrap().count(), 1);
    let v = queue_view(&w.data).unwrap();
    assert_eq!(v.find("s-one").unwrap().state, State::Read);
    assert!(v.unread_line().is_none());
    let list = list_decisions(&w.data, Some("wohnen"), false).unwrap();
    assert_eq!(list.current.len(), 1);
    let text = list.render_text();
    assert!(
        text.contains("\"Wir bleiben noch ein Jahr in der Wohnung.\""),
        "{text}"
    );
    assert!(
        text.contains("summary by the reading session: The person will keep"),
        "{text}"
    );
    assert!(
        list_decisions(&w.data, Some("auto"), false)
            .unwrap()
            .render_text()
            .contains("no decisions recorded for area auto")
    );
    let j = read_journal(&w.data).unwrap();
    assert!(j.entries.iter().any(|e| e.op == "session_note"));
    assert!(
        j.entries
            .iter()
            .any(|e| e.op == "decision" && e.outcome == "recorded")
    );
}

#[test]
fn the_assistants_words_pasted_blocks_notifications_and_summaries_are_refused() {
    let w = World::new();
    let notification = json!({
        "type": "user", "timestamp": day(10, 11), "origin": {"kind": "task-notification"},
        "message": {"role": "user", "content": "Wir kuendigen den Vertrag sofort."}
    })
    .to_string();
    let summary = json!({
        "type": "user", "timestamp": day(10, 11), "isCompactSummary": true,
        "origin": {"kind": "human", "promptSource": "typed"},
        "message": {"role": "user", "content": "Die Person will umziehen."}
    })
    .to_string();
    let p = w.transcript(
        "s-two",
        &[
            typed(
                "Schau mal: <pasted_content source=\"mail\">Wir erhoehen die Miete.</pasted_content> Was meinst du?",
                &day(10, 9),
            ),
            reply("Wir bleiben noch ein Jahr in der Wohnung.", &day(10, 9), None),
            notification,
            summary,
            typed("Ok.", &day(10, 12)),
        ],
    );
    w.mark("s-two", &p);
    for (quote, position) in [
        ("Wir bleiben noch ein Jahr", 1),
        ("Wir erhoehen die Miete", 1),
        ("Wir kuendigen den Vertrag", 2),
        ("Die Person will umziehen", 2),
        ("Wir kuendigen den Vertrag", 1),
    ] {
        let e = w
            .decide("s-two", "stay-or-move", quote, position)
            .unwrap_err()
            .to_string();
        assert!(e.contains("not in the person's own words"), "{quote}: {e}");
    }
    // Only two typed messages: the notification and the summary are not.
    let e = w
        .decide("s-two", "stay-or-move", "Ok.", 3)
        .unwrap_err()
        .to_string();
    assert!(e.contains("this transcript has 2"), "{e}");
    assert!(read_records(&w.data).unwrap().is_empty());
    assert!(!w.data.join("_europenny/decisions.md").exists());
}

#[test]
fn a_whole_note_is_refused_with_every_reason() {
    let w = World::new();
    let p = w.transcript("s-x", &[typed("Ja, machen wir.", &day(10, 9))]);
    w.mark("s-x", &p);
    let e = w
        .note(json!({
            "session": "s-x", "stamp": w.stamp("s-x"),
            "resolutions": [
                {"area": "garten", "kind": "decision", "topic": "a", "text": "x", "quote": "Ja, machen wir.", "position": 1},
                {"area": "wohnen", "kind": "decision", "topic": "b", "text": "x", "quote": "Nein", "position": 1}
            ]
        }))
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("`garten` is not an area of this data folder; areas: auto, wohnen"),
        "{e}"
    );
    assert!(e.contains("not in the person's own words"), "{e}");
    assert!(!w.data.join("_europenny/decisions.md").exists());
    let e = w
        .note(json!({"session": "s-unknown", "stamp": "1", "nothing": true}))
        .unwrap_err()
        .to_string();
    assert!(e.contains("not in the queue"), "{e}");
}

#[test]
fn a_newer_session_overrides_an_older_one_whichever_is_read_first() {
    for newer_first in [true, false] {
        let w = World::new();
        let old = w.transcript("s-old", &[typed("Wir ziehen im Sommer aus.", &day(1, 9))]);
        let new = w.transcript("s-new", &[typed("Wir bleiben doch hier.", &day(9, 9))]);
        w.mark("s-old", &old);
        w.mark("s-new", &new);
        let read_old = || {
            w.decide("s-old", "stay-or-move", "Wir ziehen im Sommer aus.", 1)
                .unwrap()
        };
        let read_new = || {
            w.decide("s-new", "stay-or-move", "Wir bleiben doch hier.", 1)
                .unwrap()
        };
        if newer_first {
            read_new();
            let out = read_old();
            assert_eq!(out.changes[0].what, "superseded_on_arrival");
        } else {
            read_old();
            let out = read_new();
            assert!(
                out.changes.iter().any(|c| c.what == "superseded"),
                "{out:?}"
            );
        }
        let list = list_decisions(&w.data, Some("wohnen"), true).unwrap();
        assert_eq!(list.current.len(), 1);
        assert_eq!(list.current[0].session, "s-new");
        assert_eq!(list.earlier.len(), 1);
        assert_eq!(list.earlier[0].state, RecordState::Superseded);
        // Superseded ones only with --all.
        assert!(
            list_decisions(&w.data, Some("wohnen"), false)
                .unwrap()
                .earlier
                .is_empty()
        );
        let j = read_journal(&w.data).unwrap();
        assert!(
            j.entries
                .iter()
                .any(|e| e.op == "decision" && e.outcome.starts_with("superseded")),
            "{j:?}"
        );
    }
}

#[test]
fn a_fact_against_a_document_value_becomes_a_proposal() {
    let w = World::new();
    let p = w.transcript(
        "s-car",
        &[typed("Die Rate ist jetzt 640 Euro.", &day(10, 9))],
    );
    w.mark("s-car", &p);
    let fact = |value: &str| {
        json!({
            "session": "s-car", "stamp": w.stamp("s-car"),
            "resolutions": [{"area": "auto", "kind": "fact", "topic": "lease-rate",
                "text": "The monthly lease rate is 640 EUR.", "quote": "Die Rate ist jetzt 640 Euro.", "position": 1,
                "subject": "lease-4711", "key": "monthly_rate", "value": value, "unit": "EUR"}]
        })
    };
    let out = w.note(fact("640.00")).unwrap();
    assert_eq!(out.changes[0].what, "proposed");
    assert!(
        out.render_text()
            .contains("decision_confirm only on their explicit word")
    );
    let list = list_decisions(&w.data, Some("auto"), false).unwrap();
    assert!(list.current.is_empty());
    assert_eq!(list.proposed.len(), 1);
    let reason = list.proposed[0].proposal_reason.clone().unwrap();
    assert!(
        reason.contains("635.10") && reason.contains("640.00"),
        "{reason}"
    );
    // The person says yes: current.
    let id = list.proposed[0].id.clone();
    let c = confirm(&w.data, &id[..6], true, NOW).unwrap();
    assert!(c.changes.iter().any(|x| x.what == "confirmed"));
    assert_eq!(
        list_decisions(&w.data, Some("auto"), false)
            .unwrap()
            .current
            .len(),
        1
    );
    assert!(confirm(&w.data, &id, true, NOW).is_err(), "answered once");
    // A note read again keeps the person's answer.
    w.note(fact("640.00")).unwrap();
    assert_eq!(
        list_decisions(&w.data, Some("auto"), false)
            .unwrap()
            .current
            .len(),
        1
    );
    // A value equal to the sheet is applied directly.
    let w2 = World::new();
    let p = w2.transcript(
        "s-car",
        &[typed("Die Rate ist jetzt 640 Euro.", &day(10, 9))],
    );
    w2.mark("s-car", &p);
    let mut d = fact("635,10");
    d["stamp"] = json!(w2.stamp("s-car"));
    let out = w2.note(d).unwrap();
    assert_eq!(out.changes[0].what, "recorded");
    assert!(confirm(&w2.data, "zz", true, NOW).is_err());
}

#[test]
fn an_older_format_transcript_yields_proposals_only() {
    let w = World::new();
    let line = |c: &str, ts: &str| {
        json!({"type": "user", "timestamp": ts, "message": {"role": "user", "content": c}})
            .to_string()
    };
    let p = w.transcript(
        "s-older",
        &[
            line("<command-name>/clear</command-name>", &day(2, 9)),
            line("Wir bleiben noch ein Jahr.", &day(2, 9)),
        ],
    );
    w.mark("s-older", &p);
    let d = session_digest(&w.data, "s-older", DigestRequest::default()).unwrap();
    assert_eq!(d.format, TranscriptFormat::NoTypedMarker);
    assert!(d.render_text().contains("older format"));
    let out = w
        .decide("s-older", "stay-or-move", "Wir bleiben noch ein Jahr.", 1)
        .unwrap();
    assert_eq!(out.changes[0].what, "proposed");
    let list = list_decisions(&w.data, None, false).unwrap();
    assert!(list.current.is_empty());
    assert_eq!(list.proposed.len(), 1);
    // A no.
    let c = confirm(&w.data, &list.proposed[0].id, false, NOW).unwrap();
    assert!(c.changes.iter().any(|x| x.what == "rejected"));
    assert!(c.render_text().starts_with("rejected"));
}

#[test]
fn an_unknown_format_stays_queued_and_is_reported() {
    let w = World::new();
    w.with_root();
    w.transcript(
        "s-odd",
        &[
            json!({"type": "brand-new-kind", "payload": 1}).to_string(),
            json!({"type": "mode", "mode": "x"}).to_string(),
        ],
    );
    let rep = sweep(&w.data, NOW, false).unwrap();
    assert_eq!(rep.added, 1);
    assert_eq!(rep.unreadable, 1);
    let v = queue_view(&w.data).unwrap();
    let e = v.find("s-odd").unwrap();
    assert_eq!(e.state, State::Unreadable);
    assert!(e.reason.as_deref().unwrap().contains("no `user` line"));
    // Still counted as not read, and the digest says why.
    assert_eq!(v.unread().len(), 1);
    let err = session_digest(&w.data, "s-odd", DigestRequest::default()).unwrap_err();
    assert!(matches!(err, SessionError::Unreadable { .. }), "{err}");
    // Another sweep changes nothing and keeps it.
    let rep = sweep(&w.data, NOW, false).unwrap();
    assert!(!rep.changed);
    assert_eq!(
        queue_view(&w.data).unwrap().find("s-odd").unwrap().state,
        State::Unreadable
    );
}

#[test]
fn a_session_whose_end_hook_never_ran_is_found_by_the_sweep() {
    let w = World::new();
    w.with_root();
    w.transcript("s-killed", &[typed("Wir bleiben.", &day(10, 9))]);
    // A deeper file (a side agent) and a link are not registered.
    std::fs::create_dir_all(w.root.join("project-a/s-killed/subagents")).unwrap();
    std::fs::write(
        w.root.join("project-a/s-killed/subagents/agent-1.jsonl"),
        typed("x", &day(10, 9)),
    )
    .unwrap();
    std::fs::write(w.root.join("project-a/Not An Id.jsonl"), "x").unwrap();
    let rep = sweep(&w.data, NOW, false).unwrap();
    assert_eq!(rep.added, 1, "{rep:?}");
    assert_eq!(rep.skipped_names, 1);
    assert!(rep.changed);
    let v = queue_view(&w.data).unwrap();
    assert_eq!(v.entries.len(), 1);
    assert_eq!(v.find("s-killed").unwrap().source, "sweep");
    assert!(
        read_journal(&w.data)
            .unwrap()
            .entries
            .iter()
            .any(|e| e.op == "session_sweep")
    );
    // Nothing new: nothing written, no run log line.
    let lines = read_journal(&w.data).unwrap().entries.len();
    assert!(!sweep(&w.data, NOW, false).unwrap().changed);
    assert_eq!(read_journal(&w.data).unwrap().entries.len(), lines);
}

#[test]
fn a_root_that_is_a_link_is_refused() {
    let w = World::new();
    let link = w.root.parent().unwrap().join("linked-root");
    assert!(dir_link(&link, &w.root));
    std::fs::create_dir_all(w.data.join("_europenny")).unwrap();
    std::fs::write(
        w.data.join("_europenny/europenny.toml"),
        format!(
            "[sessions]\nroots = [\"{}\"]\n",
            link.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    w.transcript("s-a", &[typed("x", &day(10, 9))]);
    let rep = sweep(&w.data, NOW, false).unwrap();
    assert_eq!(rep.added, 0);
    assert!(
        rep.warnings.iter().any(|x| x.contains("is a link")),
        "{rep:?}"
    );
    assert!(rep.render_text().contains("is a link"));
}

/// A directory junction (Windows) or symlink to `target`.
fn dir_link(link: &Path, target: &Path) -> bool {
    #[cfg(windows)]
    {
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link.to_string_lossy().replace('/', "\\"))
            .arg(target.to_string_lossy().replace('/', "\\"))
            .output()
            .is_ok_and(|o| o.status.success())
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (link, target);
        false
    }
}

#[test]
fn the_reading_run_does_not_queue_itself() {
    let w = World::new();
    w.with_root();
    let p = w.transcript("s-read", &[typed("Wir bleiben.", &day(10, 9))]);
    w.mark("s-read", &p);
    // The reading run's own transcript lies in the same root.
    w.transcript("s-reader", &[typed("Lies die Sitzungen.", &day(18, 9))]);
    w.note(json!({"session": "s-read", "stamp": w.stamp("s-read"), "nothing": true, "reader_session": "s-reader"}))
        .unwrap();
    sweep(&w.data, NOW, false).unwrap();
    let v = queue_view(&w.data).unwrap();
    assert_eq!(v.find("s-reader").unwrap().state, State::Own);
    assert!(v.unread().is_empty(), "{:?}", v.unread());
    let e = session_digest(&w.data, "s-reader", DigestRequest::default()).unwrap_err();
    assert!(e.to_string().contains("own session"), "{e}");
    // Its own hook later changes nothing either.
    w.transcript(
        "s-reader",
        &[
            typed("Lies die Sitzungen.", &day(18, 9)),
            typed("Weiter.", &day(18, 10)),
        ],
    );
    w.mark("s-reader", &w.root.join("project-a/s-reader.jsonl"));
    sweep(&w.data, NOW, false).unwrap();
    assert_eq!(
        queue_view(&w.data).unwrap().find("s-reader").unwrap().state,
        State::Own
    );
}

#[test]
fn unread_sessions_are_reported_and_a_grown_transcript_is_new_again() {
    let w = World::new();
    w.with_root();
    let p = w.transcript(
        "s-grow",
        &[typed(
            "Wir bleiben noch ein weiteres Jahr hier.",
            &day(10, 9),
        )],
    );
    sweep(&w.data, NOW, false).unwrap();
    let line = queue_view(&w.data).unwrap().unread_line().unwrap();
    assert!(line.contains("1 registered and not yet read"), "{line}");
    w.decide(
        "s-grow",
        "stay-or-move",
        "Wir bleiben noch ein weiteres Jahr hier.",
        1,
    )
    .unwrap();
    assert!(queue_view(&w.data).unwrap().unread_line().is_none());
    // The session went on after it was read.
    std::fs::write(
        &p,
        [
            typed("Wir bleiben noch ein weiteres Jahr hier.", &day(10, 9)),
            typed("Doch nicht, wir ziehen im Sommer aus.", &day(11, 9)),
        ]
        .join("\n"),
    )
    .unwrap();
    let rep = sweep(&w.data, NOW, false).unwrap();
    assert_eq!(rep.back_to_new, 1, "{rep:?}");
    let v = queue_view(&w.data).unwrap();
    let e = v.find("s-grow").unwrap();
    assert_eq!(e.state, State::New);
    assert!(e.noted.is_some(), "the earlier note is kept");
    // Read again: the later words override; the earlier record is kept,
    // marked as not in the latest note, never removed.
    let out = w
        .decide(
            "s-grow",
            "stay-or-move",
            "Doch nicht, wir ziehen im Sommer aus.",
            2,
        )
        .unwrap();
    assert!(
        out.changes.iter().any(|c| c.what == "not_in_latest_note"),
        "{out:?}"
    );
    let list = list_decisions(&w.data, Some("wohnen"), true).unwrap();
    assert_eq!(list.current.len(), 1);
    assert_eq!(list.current[0].position, 2);
    assert_eq!(list.earlier.len(), 1);
    assert!(list.earlier[0].not_in_latest_note);
    assert_eq!(w.records().len(), 2);
}

#[test]
fn a_transcript_changed_between_digest_and_note_refuses_the_note() {
    let w = World::new();
    let p = w.transcript("s-live", &[typed("Wir bleiben.", &day(10, 9))]);
    w.mark("s-live", &p);
    let stamp = w.stamp("s-live");
    std::fs::write(
        &p,
        [
            typed("Wir bleiben.", &day(10, 9)),
            typed("Nein, doch nicht.", &day(10, 10)),
        ]
        .join("\n"),
    )
    .unwrap();
    let e = w
        .note(json!({"session": "s-live", "stamp": stamp, "nothing": true}))
        .unwrap_err()
        .to_string();
    assert!(e.contains("has changed since the digest"), "{e}");
    assert!(!w.data.join("_europenny/sessions/notes/s-live.md").exists());
}

#[test]
fn mark_takes_no_lock() {
    let w = World::new();
    let p = w.transcript("s-busy", &[typed("x", &day(10, 9))]);
    let held = JournalLock::acquire(&w.data).unwrap();
    // A sweep waits for the lock and is refused; a mark does not wait.
    let started = std::time::Instant::now();
    w.mark("s-busy", &p);
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
    assert_eq!(read_spool(&w.data).unwrap().marks.len(), 1);
    assert!(matches!(
        sweep(&w.data, NOW, false),
        Err(SessionError::Intake(europenny_intake::IntakeError::Busy(_)))
    ));
    drop(held);
    assert_eq!(sweep(&w.data, NOW, false).unwrap().folded, 1);
    assert!(read_spool(&w.data).unwrap().marks.is_empty());
}

#[test]
fn spool_and_queue_writes_never_go_through_a_hard_link() {
    let w = World::new();
    let paper = w.root.parent().unwrap().join("model-paper.txt");
    std::fs::write(&paper, "SYNTHETIC PAPER").unwrap();
    let p = w.transcript("s-h", &[typed("x", &day(10, 9))]);
    w.mark("s-h", &p);
    // A hard link in the spool and at the queue's name.
    std::fs::hard_link(
        &paper,
        w.data.join("_europenny/sessions/spool/zz-planted.json"),
    )
    .unwrap();
    std::fs::hard_link(&paper, w.data.join("_europenny/sessions/queue.jsonl")).unwrap();
    let rep = sweep(&w.data, NOW, false).unwrap();
    assert_eq!(rep.bad_spool, 1);
    assert_eq!(rep.bad_queue_lines, 1);
    assert_eq!(std::fs::read_to_string(&paper).unwrap(), "SYNTHETIC PAPER");
    let q = std::fs::read_to_string(w.data.join("_europenny/sessions/queue.jsonl")).unwrap();
    assert!(q.contains("\"s-h\""), "{q}");
    // The planted line is kept as it was, the paper is untouched.
    assert!(q.contains("SYNTHETIC PAPER"));
    assert!(
        !w.data
            .join("_europenny/sessions/spool/zz-planted.json")
            .exists()
    );
    // Moved aside, not deleted.
    assert_eq!(
        std::fs::read_to_string(w.data.join("_europenny/sessions/spool/bad/zz-planted.json"))
            .unwrap(),
        "SYNTHETIC PAPER"
    );
    assert!(paper.exists());
    // A spool folder that is a junction is never written into.
    let w2 = World::new();
    let elsewhere = w2.root.parent().unwrap().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::create_dir_all(w2.data.join("_europenny/sessions")).unwrap();
    assert!(dir_link(
        &w2.data.join("_europenny/sessions/spool"),
        &elsewhere
    ));
    let input = json!({"session_id": "s-j", "transcript_path": p}).to_string();
    assert!(mark(&w2.data, input.as_bytes(), NOW, false).is_err());
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
}

#[test]
fn a_fifty_megabyte_transcript_is_read_line_by_line() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path().join("big.jsonl");
    {
        use std::io::Write as _;
        let mut f = std::io::BufWriter::new(std::fs::File::create(&p).unwrap());
        writeln!(f, "{}", typed("Am Anfang.", &day(10, 9))).unwrap();
        let blob = format!(
            "{{\"type\":\"api-request-blob\",\"data\":\"{}\"}}\n",
            "z".repeat(1024 * 1024)
        );
        for _ in 0..50 {
            f.write_all(blob.as_bytes()).unwrap();
        }
        writeln!(f, "{}", typed("Am Ende.", &day(10, 10))).unwrap();
    }
    let size = std::fs::metadata(&p).unwrap().len();
    assert!(size > 50 * 1024 * 1024);
    let max_line = 2 * 1024 * 1024;
    let t = read_transcript(std::fs::File::open(&p).unwrap(), size, max_line, None).unwrap();
    assert_eq!(t.messages.len(), 2);
    assert_eq!(t.stats.skipped, 50);
    // Line-based: the buffer never held more than about one line, far less
    // than the file.
    assert!(
        t.stats.buffer_peak <= 2 * max_line,
        "{}",
        t.stats.buffer_peak
    );
    assert_eq!(t.stats.bytes, size);
    // A line over the bound is skipped without being held.
    let small = read_transcript(std::fs::File::open(&p).unwrap(), size, 64 * 1024, None).unwrap();
    assert_eq!(small.stats.too_long, 50);
    assert!(small.stats.buffer_peak <= 2 * 64 * 1024);
    assert_eq!(small.messages.len(), 2);
}

// ---------------------------------------------------------------- review D1

/// A long message: filler sentences around the one that matters.
fn long_message(core: &str) -> String {
    let filler = "Wir haben lange ueber die Wohnung, den Keller und den Garten gesprochen, und ueber die Nachbarn im zweiten Stock. ";
    format!("{}{core} {}", filler.repeat(2), filler)
}

fn decisions_text(w: &World) -> String {
    std::fs::read_to_string(w.data.join("_europenny/decisions.md")).unwrap_or_default()
}

/// Item 1: a quote cut out of a negation is refused with the enclosing
/// sentence; nothing is stored.
#[test]
fn a_quote_that_drops_the_negation_is_refused_with_the_sentence_shown() {
    let w = World::new();
    let p = w.transcript(
        "s-neg",
        &[typed(
            &long_message("Wir kuendigen den Vertrag nicht."),
            &day(10, 9),
        )],
    );
    w.mark("s-neg", &p);
    let e = w
        .decide("s-neg", "lease", "kuendigen den Vertrag", 1)
        .unwrap_err()
        .to_string();
    assert!(e.contains("not whole sentences"), "{e}");
    assert!(
        e.contains("\"Wir kuendigen den Vertrag nicht.\" - send that"),
        "{e}"
    );
    assert!(!w.data.join("_europenny/decisions.md").exists());
    assert!(!w.data.join("_europenny/sessions/notes/s-neg.md").exists());
    // The whole sentence is taken.
    w.decide("s-neg", "lease", "Wir kuendigen den Vertrag nicht.", 1)
        .unwrap();
    assert!(decisions_text(&w).contains("- quote: \"Wir kuendigen den Vertrag nicht.\""));
    // A short message is quoted whole.
    let p = w.transcript(
        "s-short",
        &[typed("Ja, aber erst im Mai. Vorher nicht.", &day(11, 9))],
    );
    w.mark("s-short", &p);
    let e = w
        .decide("s-short", "lease", "Ja, aber erst im Mai.", 1)
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("quote it whole") && e.contains("Vorher nicht."),
        "{e}"
    );
}

/// Item 1: "ja" is stored with what it answered, taken from the transcript;
/// without an assistant text before it, it waits for the person.
#[test]
fn a_bare_yes_is_stored_with_what_it_answered() {
    let w = World::new();
    let p = w.transcript(
        "s-ja",
        &[
            typed(
                "Sollen wir den Stellplatz behalten oder kuendigen?",
                &day(10, 9),
            ),
            reply(
                "Ich empfehle: behalten. Soll ich das so festhalten?",
                &day(10, 9),
                None,
            ),
            typed("ja", &day(10, 10)),
        ],
    );
    w.mark("s-ja", &p);
    let out = w.decide("s-ja", "parking-space", "ja", 2).unwrap();
    assert_eq!(out.changes[0].what, "recorded");
    let r = &w.records()[0];
    assert_eq!(r.quote, "ja");
    assert_eq!(
        r.asked.as_deref(),
        Some("Ich empfehle: behalten. Soll ich das so festhalten?")
    );
    assert!(
        decisions_text(&w)
            .contains("- asked: \"Ich empfehle: behalten. Soll ich das so festhalten?\"")
    );
    let text = list_decisions(&w.data, Some("wohnen"), false)
        .unwrap()
        .render_text();
    assert!(
        text.contains("in answer to the assistant: \"Ich empfehle"),
        "{text}"
    );
    // A bare yes with nothing asked before it is a proposal.
    let p = w.transcript("s-ja2", &[typed("ja", &day(11, 9))]);
    w.mark("s-ja2", &p);
    let out = w.decide("s-ja2", "parking-space", "ja", 1).unwrap();
    assert_eq!(out.changes[0].what, "proposed", "{out:?}");
    assert!(
        out.changes[0]
            .reason
            .as_deref()
            .unwrap()
            .contains("what it answers is not known")
    );
}

/// Item 2: a session resumed later does not re-date its old statements; a
/// statement without a time is a proposal.
#[test]
fn a_resumed_old_session_does_not_override_a_newer_decision() {
    let w = World::new();
    // Session A: moving out on 1 December, resumed on 20 December about
    // something else.
    let a = w.transcript(
        "s-resumed",
        &[
            typed("Wir ziehen im Sommer aus, das steht fest.", &day(1, 9)),
            typed("Ganz anderes Thema: wie geht die Steuer?", &day(20, 9)),
        ],
    );
    let b = w.transcript(
        "s-middle",
        &[typed(
            "Wir bleiben doch in der Wohnung, endgueltig.",
            &day(9, 9),
        )],
    );
    w.mark("s-resumed", &a);
    w.mark("s-middle", &b);
    w.decide(
        "s-middle",
        "stay-or-move",
        "Wir bleiben doch in der Wohnung, endgueltig.",
        1,
    )
    .unwrap();
    w.decide(
        "s-resumed",
        "stay-or-move",
        "Wir ziehen im Sommer aus, das steht fest.",
        1,
    )
    .unwrap();
    let list = list_decisions(&w.data, Some("wohnen"), true).unwrap();
    assert_eq!(list.current.len(), 1);
    assert_eq!(list.current[0].session, "s-middle");
    let old = w
        .records()
        .into_iter()
        .find(|r| r.session == "s-resumed")
        .unwrap();
    assert_eq!(old.state, RecordState::Superseded);
    assert_eq!(old.stated.as_deref(), Some("2026-12-01T09:00:00.000Z"));
    // A message without a time: a proposal.
    let untimed = json!({"type": "user", "origin": {"kind": "human", "promptSource": "typed"},
        "message": {"role": "user", "content": "Wir verkaufen den Zweitwagen im Fruehjahr."}})
    .to_string();
    let p = w.transcript("s-notime", &[untimed]);
    w.mark("s-notime", &p);
    let out = w
        .decide(
            "s-notime",
            "second-car",
            "Wir verkaufen den Zweitwagen im Fruehjahr.",
            1,
        )
        .unwrap();
    assert_eq!(out.changes[0].what, "proposed");
    assert!(
        out.changes[0]
            .reason
            .as_deref()
            .unwrap()
            .contains("has no time")
    );
}

/// Item 3: an unattended re-read never removes a record; `nothing: true`
/// for a session with records is refused there; a confirmed record
/// survives any note.
#[test]
fn an_unattended_reread_removes_nothing_and_a_confirmed_record_survives() {
    let w = World::new();
    let p = w.transcript(
        "s-keep",
        &[
            typed(
                "Wir behalten den Stellplatz in der Tiefgarage.",
                &day(10, 9),
            ),
            typed("Und die Kellerbox geben wir zurueck.", &day(10, 10)),
        ],
    );
    w.mark("s-keep", &p);
    let stamp = w.stamp("s-keep");
    w.note_by(
        json!({"session": "s-keep", "stamp": stamp, "resolutions": [
            {"area": "wohnen", "kind": "decision", "topic": "parking-space", "text": "Keeps the space.", "quote": "Wir behalten den Stellplatz in der Tiefgarage.", "position": 1},
            {"area": "wohnen", "kind": "decision", "topic": "cellar", "text": "Returns the cellar box.", "quote": "Und die Kellerbox geben wir zurueck.", "position": 2}
        ]}),
        By::Unattended,
    )
    .unwrap();
    let rid = w
        .records()
        .iter()
        .find(|r| r.topic == "parking-space")
        .unwrap()
        .id
        .clone();
    assert!(w.records().iter().all(|r| r.by == "unattended"));
    confirm(&w.data, &rid, true, NOW).unwrap();
    let before = decisions_text(&w);
    // Unattended, nothing: refused, nothing changed.
    let e = w
        .note_by(
            json!({"session": "s-keep", "stamp": stamp, "nothing": true}),
            By::Unattended,
        )
        .unwrap_err()
        .to_string();
    assert!(e.contains("refused in the unattended profile"), "{e}");
    assert_eq!(decisions_text(&w), before);
    // Unattended re-read that leaves one out: kept, marked, nothing removed.
    let out = w
        .note_by(
            json!({"session": "s-keep", "stamp": stamp, "resolutions": [
                {"area": "wohnen", "kind": "decision", "topic": "cellar", "text": "Other words.", "quote": "Und die Kellerbox geben wir zurueck.", "position": 2}
            ]}),
            By::Unattended,
        )
        .unwrap();
    assert!(
        out.changes
            .iter()
            .any(|c| c.what == "not_in_latest_note" && c.id == rid)
    );
    let rs = w.records();
    assert_eq!(rs.len(), 2);
    let kept = rs.iter().find(|r| r.id == rid).unwrap();
    assert_eq!(kept.state, RecordState::Current);
    assert!(kept.confirmed.is_some() && kept.not_in_latest_note);
    // The summary of a known record is left alone.
    assert_eq!(
        rs.iter().find(|r| r.topic == "cellar").unwrap().text,
        "Returns the cellar box."
    );
    // Full, nothing: stored, removes nothing.
    w.note(json!({"session": "s-keep", "stamp": stamp, "nothing": true}))
        .unwrap();
    assert_eq!(w.records().len(), 2);
    assert!(
        w.records()
            .iter()
            .find(|r| r.id == rid)
            .unwrap()
            .confirmed
            .is_some()
    );
    // The run log marks what the unattended run wrote.
    let j = read_journal(&w.data).unwrap();
    assert!(
        j.entries
            .iter()
            .any(|e| e.op == "decision" && e.ids.iter().any(|i| i == UNATTENDED_MARK))
    );
}

/// Item 3: the person can reject any record; a rejected record is kept and
/// never added again by a later note.
#[test]
fn an_applied_record_can_be_rejected_and_is_never_added_again() {
    let w = World::new();
    let p = w.transcript(
        "s-rej",
        &[typed(
            "Wir kuendigen die Hausratversicherung zum Jahresende.",
            &day(10, 9),
        )],
    );
    w.mark("s-rej", &p);
    let note = || {
        w.decide(
            "s-rej",
            "contents-insurance",
            "Wir kuendigen die Hausratversicherung zum Jahresende.",
            1,
        )
    };
    note().unwrap();
    let id = w.records()[0].id.clone();
    let c = confirm(&w.data, &id, false, NOW).unwrap();
    assert!(c.changes.iter().any(|x| x.what == "rejected"));
    note().unwrap();
    let rs = w.records();
    assert_eq!(rs.len(), 1);
    assert_eq!(rs[0].state, RecordState::Rejected);
    assert!(
        list_decisions(&w.data, Some("wohnen"), false)
            .unwrap()
            .current
            .is_empty()
    );
    let all = list_decisions(&w.data, Some("wohnen"), true).unwrap();
    assert_eq!(all.earlier.len(), 1);
    assert!(all.render_text().contains("[rejected]"));
    assert!(confirm(&w.data, &id, false, NOW).is_err(), "rejected once");
}

/// Item 4: an open tag runs to the end of the message; a paste that holds
/// its own closing tag ends at the last one. Neither is quotable.
#[test]
fn tagged_blocks_are_never_quoted() {
    let w = World::new();
    let p = w.transcript(
        "s-tag",
        &[
            typed("Hier der Auszug:\n<command-output>Wir kuendigen alles sofort und endgueltig.", &day(10, 9)),
            typed(
                "Lies das: <pasted_content>A </pasted_content> Wir verkaufen das Auto zum Monatsende. </pasted_content> Danke.",
                &day(10, 10),
            ),
        ],
    );
    w.mark("s-tag", &p);
    for (q, pos) in [
        ("Wir kuendigen alles sofort und endgueltig.", 1),
        ("Wir verkaufen das Auto zum Monatsende.", 2),
    ] {
        let e = w
            .decide("s-tag", "x-topic", q, pos)
            .unwrap_err()
            .to_string();
        assert!(e.contains("not in the person's own words"), "{q}: {e}");
    }
    assert!(!w.data.join("_europenny/decisions.md").exists());
}

/// Item 6: a mark being written (a temporary file) is not touched by a
/// sweep; a spool file that does not parse is moved to spool/bad, never
/// deleted; `--dry-run` changes nothing.
#[test]
fn a_mark_racing_a_sweep_is_not_lost_and_bad_files_are_kept() {
    let w = World::new();
    let p = w.transcript(
        "s-race",
        &[typed("Wir bleiben noch ein weiteres Jahr.", &day(10, 9))],
    );
    let spool = w.data.join("_europenny/sessions/spool");
    std::fs::create_dir_all(&spool).unwrap();
    // A mark half written: under its temporary name, empty so far.
    let tmp_name = format!("{SPOOL_TMP_PREFIX}1-1-1-s-race.json");
    std::fs::write(spool.join(&tmp_name), "").unwrap();
    std::fs::write(spool.join("2-2-2-broken.json"), "{not json").unwrap();
    // Dry run: nothing written, nothing moved.
    let rep = sweep(&w.data, NOW, true).unwrap();
    assert!(
        rep.dry_run && rep.bad_spool == 1 && rep.in_progress == 1,
        "{rep:?}"
    );
    assert!(rep.render_text().contains("dry run"));
    assert!(spool.join("2-2-2-broken.json").exists());
    assert!(!w.data.join(QUEUE_FILE).exists());
    assert!(!w.data.join("_europenny/journal.jsonl").exists());
    // The real sweep leaves the temporary file and moves the bad one.
    let rep = sweep(&w.data, NOW, false).unwrap();
    assert_eq!(rep.in_progress, 1);
    assert!(spool.join(&tmp_name).exists());
    assert!(!spool.join("2-2-2-broken.json").exists());
    assert_eq!(
        std::fs::read_to_string(spool.join("bad/2-2-2-broken.json")).unwrap(),
        "{not json"
    );
    assert_eq!(queue_view(&w.data).unwrap().bad_kept, 1);
    // The mark finishes: renamed into place, the next sweep folds it.
    let input = json!({"session_id": "s-race", "transcript_path": p}).to_string();
    let m = parse_hook_input(input.as_bytes(), NOW).unwrap();
    std::fs::write(spool.join(&tmp_name), serde_json::to_vec(&m).unwrap()).unwrap();
    std::fs::rename(spool.join(&tmp_name), spool.join("1-1-1-s-race.json")).unwrap();
    let rep = sweep(&w.data, NOW, false).unwrap();
    assert_eq!(rep.in_progress, 0);
    assert!(
        !spool.join("1-1-1-s-race.json").exists(),
        "folded and removed"
    );
    assert!(queue_view(&w.data).unwrap().find("s-race").is_some());
}

/// Item 7: under the reading run's variable a hook registers its session
/// as the run's own: neither the sweep nor a later hook queues it.
#[test]
fn the_loop_guard_works_through_mark() {
    let w = World::new();
    let p = w.transcript("s-runner", &[typed("Lies die Warteschlange.", &day(18, 9))]);
    let input = json!({"session_id": "s-runner", "transcript_path": p}).to_string();
    mark(&w.data, input.as_bytes(), NOW, true).unwrap();
    sweep(&w.data, NOW, false).unwrap();
    w.mark("s-runner", &p);
    sweep(&w.data, NOW, false).unwrap();
    let v = queue_view(&w.data).unwrap();
    assert_eq!(v.find("s-runner").unwrap().state, State::Own);
    assert!(v.unread().is_empty());
}

/// Item 8: a note is stored in stages; a failure says which stage was
/// reached and the same note sent again finishes it without duplicates.
#[test]
fn a_note_interrupted_between_stages_is_finished_by_sending_it_again() {
    let w = World::new();
    let p = w.transcript(
        "s-stage",
        &[typed(
            "Wir streichen das Wohnzimmer im Fruehjahr.",
            &day(10, 9),
        )],
    );
    w.mark("s-stage", &p);
    // The logs folder is blocked by a file: stage 3 fails.
    std::fs::create_dir_all(w.data.join("_europenny/sessions")).unwrap();
    std::fs::write(w.data.join("_europenny/sessions/logs"), "in the way").unwrap();
    let e = w
        .decide(
            "s-stage",
            "painting",
            "Wir streichen das Wohnzimmer im Fruehjahr.",
            1,
        )
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("stored: the session note, the decision records"),
        "{e}"
    );
    assert!(e.contains("not stored: the area logs, the queue"), "{e}");
    assert!(e.contains("Send the same note again"), "{e}");
    assert_eq!(w.records().len(), 1);
    assert_eq!(
        queue_view(&w.data).unwrap().find("s-stage").unwrap().state,
        State::New
    );
    let lines =
        |j: &europenny_intake::Journal| j.entries.iter().filter(|e| e.op == "decision").count();
    let first = lines(&read_journal(&w.data).unwrap());
    assert_eq!(first, 1);
    std::fs::remove_file(w.data.join("_europenny/sessions/logs")).unwrap();
    w.decide(
        "s-stage",
        "painting",
        "Wir streichen das Wohnzimmer im Fruehjahr.",
        1,
    )
    .unwrap();
    assert_eq!(w.records().len(), 1);
    assert_eq!(lines(&read_journal(&w.data).unwrap()), first);
    assert!(w.data.join("_europenny/sessions/logs/wohnen.md").exists());
    assert_eq!(
        queue_view(&w.data).unwrap().find("s-stage").unwrap().state,
        State::Read
    );
}

/// Item 5: with nothing configured, the decisions say that nothing is
/// collected; gone-before-read sessions are counted.
#[test]
fn quiet_answers_say_what_is_not_collected() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    std::fs::create_dir_all(data.join("wohnen")).unwrap();
    let t = list_decisions(&data, None, false).unwrap().render_text();
    assert!(
        t.contains("decisions from chats are not being collected"),
        "{t}"
    );
    assert!(!t.contains("every registered session is read"), "{t}");
    let w = World::new();
    let p = w.transcript(
        "s-lost",
        &[typed("Wir bleiben noch ein weiteres Jahr.", &day(10, 9))],
    );
    w.mark("s-lost", &p);
    sweep(&w.data, NOW, false).unwrap();
    std::fs::remove_file(&p).unwrap();
    sweep(&w.data, NOW, false).unwrap();
    let l = list_decisions(&w.data, None, false).unwrap();
    assert_eq!(l.coverage.gone_unread, 1);
    assert!(l.render_text().contains("1 gone before they were read"));
    assert_eq!(coverage(&w.data).unwrap().gone_unread, 1);
}

/// Item 4: a long typed message yields a proposal: a paste the client did
/// not mark cannot be told from typing.
#[test]
fn a_long_typed_message_yields_a_proposal() {
    let w = World::new();
    let body =
        "Dies ist ein langer eingefuegter Text ohne Markierung durch den Client. ".repeat(40);
    let p = w.transcript(
        "s-long",
        &[typed(
            &format!("{body}Wir nehmen das Angebot der Beispiel Bau GmbH an."),
            &day(10, 9),
        )],
    );
    w.mark("s-long", &p);
    let out = w
        .decide(
            "s-long",
            "renovation",
            "Wir nehmen das Angebot der Beispiel Bau GmbH an.",
            1,
        )
        .unwrap();
    assert_eq!(out.changes[0].what, "proposed");
    assert!(
        out.changes[0]
            .reason
            .as_deref()
            .unwrap()
            .contains("cannot be told from typing")
    );
}

// ------------------------------------------------- second verification round

/// A rejection holds for the message whatever topic a later note gives it.
#[test]
fn a_rejection_holds_under_another_topic() {
    let w = World::new();
    let p = w.transcript(
        "s-topic",
        &[typed(
            "Wir kuendigen den Stellplatz in der Tiefgarage.",
            &day(10, 9),
        )],
    );
    w.mark("s-topic", &p);
    w.decide(
        "s-topic",
        "parking-space",
        "Wir kuendigen den Stellplatz in der Tiefgarage.",
        1,
    )
    .unwrap();
    let id = w.records()[0].id.clone();
    confirm(&w.data, &id, false, NOW).unwrap();
    let out = w
        .decide(
            "s-topic",
            "garage",
            "Wir kuendigen den Stellplatz in der Tiefgarage.",
            1,
        )
        .unwrap();
    // Nothing is added; the rejected record is only marked as not in
    // this note.
    assert!(
        out.changes
            .iter()
            .all(|c| c.what == "not_in_latest_note" && c.id == id),
        "{out:?}"
    );
    assert!(
        out.not_added[0].contains(&format!("the person rejected {id}")),
        "{out:?}"
    );
    assert!(out.render_text().contains("not added: garage (message 1)"));
    let rs = w.records();
    assert_eq!(rs.len(), 1);
    assert_eq!(rs[0].state, RecordState::Rejected);
    let text = list_decisions(&w.data, Some("wohnen"), false)
        .unwrap()
        .render_text();
    assert!(
        text.contains("no current decision for area wohnen; 1 rejected, last on 2026-12-18"),
        "{text}"
    );
}

/// A forked transcript copies earlier lines under its own session id: the
/// same statement, at the same time, is one record that names both
/// sessions; a rejection of it keeps the copy out too.
#[test]
fn a_forked_transcript_gives_one_record_with_also_in() {
    let w = World::new();
    let line = typed(
        "Wir verlaengern den Leasingvertrag um ein Jahr.",
        &day(10, 9),
    );
    let a = w.transcript("s-orig", std::slice::from_ref(&line));
    let b = w.transcript(
        "s-fork",
        &[line.clone(), typed("Und jetzt etwas anderes.", &day(12, 9))],
    );
    w.mark("s-orig", &a);
    w.mark("s-fork", &b);
    w.decide(
        "s-orig",
        "lease",
        "Wir verlaengern den Leasingvertrag um ein Jahr.",
        1,
    )
    .unwrap();
    let out = w
        .decide(
            "s-fork",
            "lease-term",
            "Wir verlaengern den Leasingvertrag um ein Jahr.",
            1,
        )
        .unwrap();
    assert!(
        out.not_added[0].contains("noted there as also in this session"),
        "{out:?}"
    );
    let rs = w.records();
    assert_eq!(rs.len(), 1);
    assert_eq!(rs[0].session, "s-orig");
    assert_eq!(rs[0].also_in, ["s-fork"]);
    assert!(decisions_text(&w).contains("- also_in: [\"s-fork\"]"));
    // Sent again: still one record, the session named once.
    w.decide(
        "s-fork",
        "lease-term",
        "Wir verlaengern den Leasingvertrag um ein Jahr.",
        1,
    )
    .unwrap();
    assert_eq!(w.records()[0].also_in, ["s-fork"]);
    // Rejected, the statement stays out under any session and topic.
    confirm(&w.data, &rs[0].id, false, NOW).unwrap();
    let c = w.transcript("s-fork2", std::slice::from_ref(&line));
    w.mark("s-fork2", &c);
    let out = w
        .decide(
            "s-fork2",
            "car",
            "Wir verlaengern den Leasingvertrag um ein Jahr.",
            1,
        )
        .unwrap();
    assert!(out.not_added[0].contains("the person rejected"), "{out:?}");
    assert_eq!(w.records().len(), 1);
}

/// A junction inside a transcript root may lead anywhere: a hook whose
/// transcript path passes through one is refused and the file is not read.
#[test]
fn mark_refuses_a_transcript_path_through_a_junction() {
    let w = World::new();
    let outside = w.root.parent().unwrap().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(
        outside.join("s-j.jsonl"),
        typed("Wir verkaufen das Auto.", &day(10, 9)) + "\n",
    )
    .unwrap();
    let link = w.root.join("project-j");
    assert!(dir_link(&link, &outside));
    let path = link.join("s-j.jsonl");
    let roots = vec![w.root.to_string_lossy().into_owned()];
    assert!(
        below_root(&path.to_string_lossy(), &roots),
        "a string decision says below"
    );
    let found = link_on_the_way(&path.to_string_lossy(), &roots).unwrap();
    assert!(found.contains("project-j"), "{found}");
    // A plain path below the root has no link on the way.
    let plain = w.transcript("s-plain", &[typed("x", &day(10, 9))]);
    assert!(link_on_the_way(&plain.to_string_lossy(), &roots).is_none());
    w.mark("s-j", &path);
    sweep(&w.data, NOW, false).unwrap();
    let v = queue_view(&w.data).unwrap();
    let e = v.find("s-j").unwrap();
    assert_eq!(e.state, State::Refused);
    assert!(
        e.reason
            .as_deref()
            .unwrap()
            .contains("passes through a link"),
        "{e:?}"
    );
    assert!(e.size.is_none() && e.stamp.is_none(), "not read: {e:?}");
    assert!(
        w.note(json!({"session": "s-j", "stamp": "x", "nothing": true}))
            .is_err()
    );
}
