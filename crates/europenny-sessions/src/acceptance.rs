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
            "---\nid: 2026-03-20-beispiel-leasing-bestaetigung\ntitle: Leasing confirmation\nvault: auto\ntype: confirmation\nsubject: lease-4711\ncounterparty: Beispiel Leasing GmbH\ndoc_date: 2026-03-20\nsource: mail:x\nstatus: open\nreviewed: 2026-03-25\nfacts:\n  - {key: monthly_rate, value: 512.40, unit: EUR, level: document}\n---\nConfirmation.\n",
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

    /// The records, without those [`earlier`] planted as evidence.
    fn records(&self) -> Vec<Record> {
        let mut rs = read_records(&self.data).unwrap();
        rs.retain(|r| !r.session.starts_with("s-earlier-"));
        rs
    }

    /// [`World::decide`] as the person's re-read from the start.
    fn decide_again(
        &self,
        id: &str,
        topic: &str,
        quote: &str,
        position: usize,
    ) -> Result<NoteOutcome, SessionError> {
        self.note(json!({
            "session": id, "stamp": self.stamp(id), "reread": true,
            "resolutions": [{"area": "wohnen", "kind": "decision", "topic": topic,
                "text": "The person will keep the flat for another year.", "quote": quote, "position": position}]
        }))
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
        e.contains("`garten` is not an area of this data folder; areas: general, auto, wohnen"),
        "{e}"
    );
    assert!(e.contains("not in the person's own words"), "{e}");
    assert!(!w.data.join("_europenny/decisions.md").exists());
    assert_eq!(
        e.matches("session_guide").count(),
        1,
        "the guide named once: {e}"
    );
    let e = w
        .note(json!({"session": "s-unknown", "stamp": "1", "nothing": true}))
        .unwrap_err()
        .to_string();
    assert!(e.contains("is not registered"), "{e}");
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
        reason.contains("512.40") && reason.contains("640.00"),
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
    // The same message again: noted before, refused without a re-read; a
    // re-read from the start keeps the person's answer.
    let e = w.note(fact("640.00")).unwrap_err().to_string();
    assert!(e.contains("was noted before"), "{e}");
    let mut again = fact("640.00");
    again["reread"] = json!(true);
    w.note(again).unwrap();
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
    let mut d = fact("512,40");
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
    assert!(line.contains("1 unread, 0 with unread parts"), "{line}");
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
    // The new part is noted: the later words override; the earlier record
    // is superseded, kept, and not marked: the note does not cover it.
    let out = w
        .decide(
            "s-grow",
            "stay-or-move",
            "Doch nicht, wir ziehen im Sommer aus.",
            2,
        )
        .unwrap();
    assert!(
        out.changes.iter().any(|c| c.what == "superseded"),
        "{out:?}"
    );
    assert!(!out.changes.iter().any(|c| c.what == "not_in_latest_note"));
    let list = list_decisions(&w.data, Some("wohnen"), true).unwrap();
    assert_eq!(list.current.len(), 1);
    assert_eq!(list.current[0].position, 2);
    assert_eq!(list.earlier.len(), 1);
    assert!(!list.earlier[0].not_in_latest_note);
    assert_eq!(w.records().len(), 2);
}

#[test]
fn a_transcript_changed_between_digest_and_note_refuses_the_note() {
    let w = World::new();
    let p = w.transcript("s-live", &[typed("Wir bleiben.", &day(10, 9))]);
    w.mark("s-live", &p);
    let stamp = w.stamp("s-live");
    // The earlier bytes changed (not an append): refused as before.
    std::fs::write(
        &p,
        [
            typed("Wir gehen.", &day(10, 9)),
            typed("Nein, doch nicht.", &day(10, 10)),
        ]
        .join("\n")
            + "\n",
    )
    .unwrap();
    let e = w
        .note(json!({"session": "s-live", "stamp": stamp, "nothing": true}))
        .unwrap_err()
        .to_string();
    assert!(e.contains("has changed since the digest"), "{e}");
    assert!(!w.data.join("_europenny/sessions/notes/s-live.md").exists());
    // A stamp of the old form, or none at all, is refused and names the guide.
    let e = w
        .note(json!({"session": "s-live", "stamp": "120-1765357200.0", "nothing": true}))
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("<bytes>:<hash>") && e.contains("session_guide"),
        "{e}"
    );
}

/// A running session notes itself: the transcript grows after the digest
/// (every tool call appends), and the note binds to the part that was read.
#[test]
fn a_running_session_notes_what_was_read_and_stays_partly_read() {
    let w = World::new();
    let first = typed("Wir behalten das Auto noch ein ganzes Jahr.", &day(18, 9));
    let p = w.transcript("s-run", std::slice::from_ref(&first));
    // The client is writing the next line: it is not part of the stamp.
    let half = &reply("Notiert.", &day(18, 9), None)[..20];
    std::fs::write(&p, format!("{first}\n{half}")).unwrap();
    w.mark("s-run", &p);
    let stamp = w.stamp("s-run");
    let bytes = first.len() as u64 + 1;
    assert!(stamp.starts_with(&format!("{bytes}:")), "{stamp}");
    let d = session_digest(&w.data, "s-run", DigestRequest::default()).unwrap();
    assert!(d.stats.unfinished_tail);
    // The turn goes on: the line is finished, a tool call and a new message.
    std::fs::write(
        &p,
        format!(
            "{first}\n{}\n{}\n",
            reply("Notiert.", &day(18, 9), None),
            typed("Und die Garage kuendigen wir zum Mai.", &day(18, 10))
        ),
    )
    .unwrap();
    let draft = |pos: usize, quote: &str| {
        json!({"session": "s-run", "stamp": stamp, "resolutions": [
            {"area": "auto", "kind": "decision", "topic": "keep-car", "text": "Keeps the car.", "quote": quote, "position": pos}]})
    };
    // A message beyond the part read cannot be quoted.
    let e = w
        .note(draft(2, "Und die Garage kuendigen wir zum Mai."))
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("beyond the part of the transcript the digest read"),
        "{e}"
    );
    let out = w
        .note(draft(1, "Wir behalten das Auto noch ein ganzes Jahr."))
        .unwrap();
    assert_eq!(out.changes[0].what, "recorded");
    let note = std::fs::read_to_string(w.data.join("_europenny/sessions/notes/s-run.md")).unwrap();
    assert!(note.contains(&stamp), "{note}");
    let v = queue_view(&w.data).unwrap();
    let e = v.find("s-run").unwrap();
    assert_eq!(e.state, State::New, "grown beyond the note: new again");
    assert_eq!(e.read_bytes, Some(bytes));
    assert_eq!(e.read_position, Some(1));
    assert!(partly_read(e));
    let q = std::fs::read_to_string(w.data.join(QUEUE_FILE)).unwrap();
    assert!(
        q.contains(&format!("\"read_bytes\":{bytes}")) && q.contains("\"read_position\":1"),
        "{q}"
    );
    let cov = coverage(&w.data).unwrap();
    assert_eq!((cov.unread, cov.partly_read), (0, 1), "counted apart");
    let text = decision_summary(&w.data).unwrap().render_text();
    assert!(text.contains("0 unread, 1 with unread parts"), "{text}");
    // The next digest shows what was noted as such and says what is new.
    let d = session_digest(&w.data, "s-run", DigestRequest::default()).unwrap();
    assert!(
        d.notes
            .iter()
            .any(|n| n.contains("up to message 1; a note now covers messages 2 to 2")),
        "{:?}",
        d.notes
    );
    let t = d.render_text();
    assert!(t.contains("[1] 2026-12-18 09:00 (already noted)"), "{t}");
    assert!(!t.contains("[2] 2026-12-18 10:00 (already noted)"), "{t}");
    // The next note reads the rest; then the session is read.
    let stamp2 = d.stamp.clone();
    w.note(json!({"session": "s-run", "stamp": stamp2, "resolutions": [
        {"area": "wohnen", "kind": "decision", "topic": "garage", "text": "Gives up the garage.", "quote": "Und die Garage kuendigen wir zum Mai.", "position": 2}]}))
        .unwrap();
    let v = queue_view(&w.data).unwrap();
    assert_eq!(v.find("s-run").unwrap().state, State::Read);
    assert_eq!(coverage(&w.data).unwrap().partly_read, 0);
}

#[test]
fn mark_takes_no_lock() {
    let w = World::new();
    let p = w.transcript("s-busy", &[typed("x", &day(10, 9))]);
    let held = JournalLock::acquire(&w.data).unwrap();
    // A sweep waits for the lock and is refused; a mark does not take it:
    // with the lock held it still registers (one that took it would be
    // refused as busy), so no wall-clock bound is needed.
    w.mark("s-busy", &p);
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

/// An unattended run cannot re-read or remove; `nothing: true` closes only
/// the range it covers; a confirmed record survives the person's re-read.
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
    // Unattended, nothing on the same stamp: it states that the range it
    // covers (no new message) holds nothing; accepted, nothing changed.
    let out = w
        .note_by(
            json!({"session": "s-keep", "stamp": stamp, "nothing": true}),
            By::Unattended,
        )
        .unwrap();
    assert!(out.changes.is_empty(), "{out:?}");
    assert_eq!(decisions_text(&w), before);
    // Unattended, the same messages again: noted before, refused; a re-read
    // is refused in that profile.
    let again = |reread: bool| {
        json!({"session": "s-keep", "stamp": stamp, "reread": reread, "resolutions": [
            {"area": "wohnen", "kind": "decision", "topic": "cellar", "text": "Other words.", "quote": "Und die Kellerbox geben wir zurueck.", "position": 2}
        ]})
    };
    let e = w
        .note_by(again(false), By::Unattended)
        .unwrap_err()
        .to_string();
    assert!(e.contains("message 2 was noted before"), "{e}");
    assert!(
        !e.contains("reread: true"),
        "no hint the profile cannot use: {e}"
    );
    let e = w
        .note_by(again(true), By::Unattended)
        .unwrap_err()
        .to_string();
    assert!(e.contains("only a run of the full profile"), "{e}");
    assert_eq!(decisions_text(&w), before);
    // The person's re-read that leaves one out: kept, marked, nothing
    // removed.
    let out = w.note(again(true)).unwrap();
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
    // Noted before: refused; the person's re-read does not add it again.
    assert!(note().unwrap_err().to_string().contains("was noted before"));
    w.note(
        json!({"session": "s-rej", "stamp": w.stamp("s-rej"), "reread": true, "resolutions": [
        {"area": "wohnen", "kind": "decision", "topic": "contents-insurance", "text": "Cancels.",
         "quote": "Wir kuendigen die Hausratversicherung zum Jahresende.", "position": 1}]}),
    )
    .unwrap();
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

/// What the person types after a paste is theirs; the paste is not, whatever
/// closing tags it holds.
#[test]
fn words_after_a_paste_are_quoted_and_the_paste_is_not() {
    let w = World::new();
    let text = "<pasted_content id=\"ab12\">A </pasted_content> Wir verkaufen das Auto zum Monatsende. </pasted_content id=\"ab12\"> Wir bleiben noch ein Jahr in der Wohnung.";
    let p = w.transcript("s-id", &[typed(text, &day(10, 9))]);
    w.mark("s-id", &p);
    let theirs = "Wir bleiben noch ein Jahr in der Wohnung.";
    let e = w.decide("s-id", "car", "Wir verkaufen das Auto zum Monatsende.", 1);
    let e = e.unwrap_err().to_string();
    assert!(e.contains("not in the person's own words"), "{e}");
    w.decide("s-id", "flat", theirs, 1).unwrap();
}

/// A block of the client before a paste does not end in it.
#[test]
fn a_paste_with_the_closing_tag_of_a_block_before_it_is_not_quoted() {
    let w = World::new();
    let quote = "Wir kuendigen die Wohnung zum Ende des Monats.";
    let more = "Der Rest dieser Mail ist lang und ohne Belang. ".repeat(12);
    for (i, tag) in ["ide_opened_file", "system-reminder"].iter().enumerate() {
        let text = format!(
            "<{tag}>notes.md</{tag}>\nSchau dir diese Mail an.\n<pasted_content id=\"ab12\">Hallo </{tag}> {quote} {more}</pasted_content id=\"ab12\">"
        );
        let id = format!("s-block-{i}");
        let p = w.transcript(&id, &[typed(&text, &day(10, 9))]);
        w.mark(&id, &p);
        let e = w.decide(&id, "flat", quote, 1).unwrap_err().to_string();
        assert!(e.contains("not in the person's own words"), "{tag}: {e}");
    }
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
    // Without the tool's archive: with it, the session is kept there
    // (archive_tests.rs).
    let r = w.root.to_string_lossy().replace('\\', "/");
    std::fs::write(
        w.data.join("_europenny/europenny.toml"),
        format!("[sessions]\nroots = [\"{r}\"]\narchive = false\n"),
    )
    .unwrap();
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

/// Three minutes before [`NOW`]: a chat with its last line then is live.
const JUST_NOW: &str = "2026-12-18T09:57:00Z";

/// Notes every statement of `said`, each typed days ago with what is given
/// after it, out of the chat `id`, whose last line is from `last`: which of
/// them wait, by their place in `said`, and why.
fn waiting(
    w: &World,
    id: &str,
    said: &[(&str, &str)],
    last: &str,
    by: By,
    reader: Option<&str>,
) -> Vec<(usize, String)> {
    let mut lines = Vec::new();
    for (i, (statement, next)) in said.iter().enumerate() {
        let at = day(10, i as u32);
        lines.push(typed(&format!("{statement} {next}"), &at));
        lines.push(reply("Noted.", &at, None));
    }
    lines.push(reply("Anything else?", last, None));
    let p = w.transcript(id, &lines);
    w.mark(id, &p);
    let resolutions: Vec<_> = (0..said.len())
        .map(|i| {
            json!({"area": "wohnen", "kind": "decision", "topic": format!("matter-{i}"),
                "text": "Decided.", "quote": said[i].0, "position": i + 1})
        })
        .collect();
    let mut d = json!({"session": id, "stamp": w.stamp(id), "resolutions": resolutions});
    if let Some(r) = reader {
        d["reader_session"] = json!(r);
    }
    let out = w.note_by(d, by).unwrap();
    assert_eq!(out.changes.len(), said.len(), "{out:?}");
    let mut held = Vec::new();
    for (i, (_, next)) in said.iter().enumerate() {
        let topic = format!("matter-{i}");
        let c = out.changes.iter().find(|c| c.topic == topic).unwrap();
        // What follows stays beside the quote either way.
        assert_eq!(c.after.as_deref(), Some(*next));
        match (c.what.as_str(), &c.reason) {
            ("recorded", None) => {}
            ("proposed", Some(why)) => held.push((i, why.clone())),
            _ => panic!("{c:?}"),
        }
    }
    held
}

/// In a live chat the session judges what a question after a
/// statement means. Of a chat read later or by an unattended run a statement
/// waits when a question of at most three words follows it; a longer
/// question holds nothing back anywhere. Who else is named as the reader
/// changes nothing.
#[test]
fn a_short_question_holds_back_only_what_is_read_later() {
    let long = "Wir haben lange ueber den Umzug geredet, ueber Umfang und Reihenfolge. ".repeat(3);
    let long = format!("{long}We paint the hall green.");
    let said = [
        ("We take the oak table.", "right?"),
        ("Wir nehmen den Stellplatz.", "oder?"),
        ("We take the small lamp.", "is that fine?"),
        ("Wir streichen die Decke.", "ist das ok? \u{1f642}"),
        ("We take the grey rug.", "what does it cost? or not?"),
        // Four words and more.
        ("We keep the old desk.", "is that fine now?"),
        ("Wir behalten den Keller.", "ist das so ok?"),
        ("Wir ziehen im Mai um.", "was kostet der Transporter?"),
        ("x is one project. so is y.", "would you agree on that?"),
        (&long, "what do you think about that?"),
    ];
    let long_quote = "We paint the hall green.";
    let ours = |id: &str, last: &str, by: By, reader: Option<&str>| {
        // The last one is a long message, quoted in part: on its own below.
        let held = waiting(&World::new(), id, &said[..9], last, by, reader);
        assert!(held.iter().all(|h| h.1 == QUESTION_FOLLOWS), "{held:?}");
        held.into_iter().map(|h| h.0).collect::<Vec<_>>()
    };
    let none: [usize; 0] = [];
    let short = [0, 1, 2, 3, 4];
    assert_eq!(ours("s-live", JUST_NOW, By::Full, None), none);
    // The last line five minutes ago, longer ago, or well ahead of the clock.
    assert_eq!(ours("s-five", "2026-12-18T09:55:00Z", By::Full, None), none);
    assert_eq!(
        ours("s-more", "2026-12-18T09:54:59Z", By::Full, None),
        short
    );
    assert_eq!(
        ours("s-half", "2026-12-18T09:31:00Z", By::Full, None),
        short
    );
    assert_eq!(
        ours("s-ahead", "2026-12-18T12:00:00Z", By::Full, None),
        short
    );
    assert_eq!(ours("s-later", &day(11, 9), By::Full, None), short);
    // Running, and nobody there who knows it.
    assert_eq!(ours("s-night", JUST_NOW, By::Unattended, None), short);
    // `reader_session` only says which chat is never queued.
    assert_eq!(ours("s-read", JUST_NOW, By::Full, Some("s-other")), none);
    assert_eq!(
        ours("s-past", &day(11, 9), By::Full, Some("s-other")),
        short
    );
    // In a long message, where one sentence is quoted, the same.
    for (next, last, held) in [
        ("right?", JUST_NOW, false),
        ("right?", "2026-12-11T09:00:00Z", true),
        (said[9].1, "2026-12-11T09:00:00Z", false),
    ] {
        let w = World::new();
        let p = w.transcript(
            "s-long",
            &[
                typed(&format!("{long} {next}"), &day(10, 9)),
                reply("Noted.", last, None),
            ],
        );
        w.mark("s-long", &p);
        w.decide("s-long", "hall", long_quote, 1).unwrap();
        let r = &w.records()[0];
        assert_eq!(r.state == RecordState::Proposed, held, "{next} {last}");
        assert_eq!(r.after.as_deref(), Some(next));
    }
}

/// A dozen statements as chats hold them, each before a question about
/// something else, and one before a question of three words: that one alone
/// waits, and only when the chat is read later. All words are invented.
#[test]
fn of_many_statements_before_a_question_one_waits() {
    let said = [
        (
            "We go with the blue tiles.",
            "how many boxes fit into the car?",
        ),
        (
            "Der Zaun bleibt stehen.",
            "was kostet eine neue Hecke im Fruehjahr?",
        ),
        (
            "I sleep on the left side.",
            "can you find a lamp for that wall?",
        ),
        (
            "Ich esse keine Pilze.",
            "welche Suppe passt dann zum Freitag?",
        ),
        (
            "No meetings before ten.",
            "when does the first train leave?",
        ),
        (
            "Wir fahren mit dem Zug.",
            "wie lange dauert das mit Umstieg?",
        ),
        ("The small shed goes.", "who takes old wood around here?"),
        (
            "Das Regal ist fast zwei Meter hoch.",
            "passt es durch die Tuer?",
        ),
        (
            "I still use the old printer.",
            "is there any driver for it?",
        ),
        (
            "Die Katze bleibt bei uns.",
            "brauchen wir einen Transportkorb fuer sie?",
        ),
        (
            "We skip the second coat of paint.",
            "does the first one need sanding?",
        ),
        ("Der Vertrag laeuft auf mich.", "steht da eine Frist drin?"),
        ("We book the late boat.", "does that work?"),
    ];
    let of = |id: &str, last: &str, by: By| {
        let held = waiting(&World::new(), id, &said, last, by, None);
        held.into_iter().map(|h| h.0).collect::<Vec<_>>()
    };
    let none: [usize; 0] = [];
    assert_eq!(of("s-live", JUST_NOW, By::Full), none);
    assert_eq!(of("s-later", &day(11, 9), By::Full), [12]);
    assert_eq!(of("s-night", JUST_NOW, By::Unattended), [12]);
}

/// What the session is not sure of waits for the person in every profile,
/// live or later, whatever follows it. Their yes makes it count, their no
/// ends it; noting it again, with or without `propose`, answers nothing.
#[test]
fn what_the_session_doubts_waits_for_the_person() {
    for (id, last, by) in [
        ("s-live", JUST_NOW, By::Full),
        ("s-later", "2026-12-11T09:00:00Z", By::Full),
        ("s-night", "2026-12-11T09:00:00Z", By::Unattended),
    ] {
        let w = World::new();
        let said = [
            "Maybe we take the wide dock.",
            "Vielleicht streichen wir den Flur.",
            "We take the oak table.",
        ];
        let mut lines: Vec<String> = (8..)
            .zip(said)
            .map(|(h, s)| typed(s, &day(10, h)))
            .collect();
        lines.push(typed("We take the small round lamp. right?", &day(10, 11)));
        lines.push(reply("Noted.", last, None));
        let p = w.transcript(id, &lines);
        w.mark(id, &p);
        let note = |propose: bool, reread: bool| {
            let mut all: Vec<_> = said
                .iter()
                .zip(["dock", "flur", "table"])
                .enumerate()
                .map(|(i, (s, topic))| {
                    json!({"area": "wohnen", "kind": "decision", "topic": topic,
                        "text": "Considers it.", "quote": s, "position": i + 1,
                        "propose": propose && i < 2})
                })
                .collect();
            all.push(
                json!({"area": "wohnen", "kind": "decision", "topic": "lamp", "text": "Takes it.",
                "quote": "We take the small round lamp.", "position": 4, "propose": propose}),
            );
            json!({"session": id, "stamp": w.stamp(id), "reread": reread, "resolutions": all})
        };
        let out = w.note_by(note(true, false), by).unwrap();
        let of = |topic: &str| w.records().into_iter().find(|r| r.topic == topic).unwrap();
        for topic in ["dock", "flur"] {
            let r = of(topic);
            assert_eq!(r.state, RecordState::Proposed);
            assert_eq!(r.proposal_reason.as_deref(), Some(NOT_SURE));
        }
        assert_eq!(of("table").state, RecordState::Current);
        // A short question adds its own reason where that counts.
        let both = match id {
            "s-live" => NOT_SURE.to_string(),
            _ => format!("{NOT_SURE}; {QUESTION_FOLLOWS}"),
        };
        assert_eq!(of("lamp").proposal_reason, Some(both));
        assert!(
            out.render_text()
                .contains("1 recorded, 0 superseded, 3 proposed")
        );
        // The same note, a re-read and one that is sure: nothing changes.
        let was = w.records();
        for (propose, reread) in [(true, false), (true, true), (false, true)] {
            let d = note(propose, reread);
            match (by, reread) {
                // The part is noted already, and a night run never re-reads.
                (_, false) => drop(w.note_by(d, by).unwrap_err()),
                _ => {
                    let out = w.note_by(d, By::Full).unwrap();
                    assert!(
                        out.changes.is_empty() && out.not_added.is_empty(),
                        "{out:?}"
                    );
                }
            }
            assert_eq!(w.records(), was);
        }
        confirm(&w.data, &of("dock").id, true, NOW).unwrap();
        confirm(&w.data, &of("flur").id, false, NOW).unwrap();
        assert_eq!(of("dock").state, RecordState::Current);
        assert_eq!(of("flur").state, RecordState::Rejected);
        // What is on record does not go back to waiting, and that is said.
        let mut d = note(true, true);
        d["resolutions"][2]["propose"] = json!(true);
        let out = w.note(d).unwrap();
        assert!(out.changes.is_empty(), "{out:?}");
        for (topic, n) in [("dock", 1), ("table", 1), ("lamp", 0)] {
            let says = |l: &&String| {
                l.starts_with(topic) && l.contains("is on record as decided and stays so")
            };
            assert_eq!(out.not_added.iter().filter(says).count(), n, "{out:?}");
        }
        assert_eq!(of("dock").state, RecordState::Current);
        assert_eq!(of("table").state, RecordState::Current);
    }
}

/// While it waits a statement closes no deadline, and it cannot add one to
/// what is on record; the person's yes closes it.
#[test]
fn a_doubted_statement_settles_no_deadline() {
    let w = World::new();
    let sheet = "auto/akten/2026-03-20-beispiel-leasing-bestaetigung.md";
    let text = std::fs::read_to_string(w.data.join(sheet)).unwrap();
    let due = "deadlines:\n  - {date: 2026-12-01, what: First rate due}\n---\nConfirmation.";
    std::fs::write(w.data.join(sheet), text.replace("---\nConfirmation.", due)).unwrap();
    let quote = "I think the first lease rate went out.";
    let p = w.transcript("s-paid", &[typed(quote, JUST_NOW)]);
    w.mark("s-paid", &p);
    let note = |w: &World, propose: bool, settles: bool, reread: bool| {
        let mut r = json!({"area": "auto", "kind": "decision", "topic": "first-rate",
            "text": "The first rate is paid.", "quote": quote, "position": 1, "propose": propose});
        if settles {
            r["settles"] = json!(["2026-03-20-beispiel-leasing-bestaetigung"]);
        }
        w.note(json!({"session": "s-paid", "stamp": w.stamp("s-paid"), "reread": reread, "resolutions": [r]}))
    };
    let settled = || settled_deadlines(&w.data).unwrap().len();
    note(&w, true, true, false).unwrap();
    assert_eq!(settled(), 0);
    let id = w.records()[0].id.clone();
    confirm(&w.data, &id, true, NOW).unwrap();
    assert_eq!(settled(), 1);
    // On record without the deadline: a doubt does not close it.
    let w = World::new();
    std::fs::write(w.data.join(sheet), text.replace("---\nConfirmation.", due)).unwrap();
    let p = w.transcript("s-paid", &[typed(quote, JUST_NOW)]);
    w.mark("s-paid", &p);
    note(&w, false, false, false).unwrap();
    let e = note(&w, true, true, false).unwrap_err().to_string();
    assert!(e.contains("was noted before"), "{e}");
    let out = note(&w, true, true, true).unwrap();
    assert!(out.not_added[0].contains("stays so"), "{out:?}");
    assert!(settled_deadlines(&w.data).unwrap().is_empty());
    note(&w, false, true, false).unwrap();
    assert_eq!(settled_deadlines(&w.data).unwrap().len(), 1);
    // A sure note names the deadline on a record that still waits: it closes
    // nothing before the person's yes, and the answer says so.
    let w = World::new();
    std::fs::write(w.data.join(sheet), text.replace("---\nConfirmation.", due)).unwrap();
    let p = w.transcript("s-paid", &[typed(quote, JUST_NOW)]);
    w.mark("s-paid", &p);
    note(&w, true, false, false).unwrap();
    let out = note(&w, false, true, false).unwrap();
    assert_eq!(out.changes.len(), 1, "{out:?}");
    assert_eq!(out.changes[0].what, "completed");
    let why = out.changes[0].reason.as_deref().unwrap();
    assert!(
        why.starts_with("would settle 2026-03-20-beispiel-leasing-bestaetigung | 2026-12-01")
            && why.ends_with(
                "; it waits for the person's yes, and until then the deadline stays open"
            ),
        "{why}"
    );
    assert!(settled_deadlines(&w.data).unwrap().is_empty());
    confirm(&w.data, &w.records()[0].id, true, NOW).unwrap();
    assert_eq!(settled_deadlines(&w.data).unwrap().len(), 1);
}

/// Evidence for a project shows that a matter came up in two sessions, not
/// that it was decided: a doubted record of an earlier one counts like any
/// other proposal. The note's own statement has to stand.
#[test]
fn a_doubted_statement_shows_that_a_project_came_up_before() {
    let w = World::new();
    let said = [
        "Vielleicht bauen wir ein Gartenhaus.",
        "The shed is made of wood.",
    ];
    for (id, s, at) in [("s-one", said[0], 16), ("s-two", said[1], 17)] {
        let p = w.transcript(id, &[typed(s, &day(at, 9))]);
        w.mark(id, &p);
    }
    let first = json!({"session": "s-one", "stamp": w.stamp("s-one"), "resolutions": [
        {"area": "wohnen", "kind": "decision", "topic": "shed", "text": "Thinks of a shed.",
            "quote": said[0], "position": 1, "propose": true}]});
    w.note(first).unwrap();
    let doubted = w.records()[0].id.clone();
    let second = |propose: bool, reread: bool| {
        json!({"session": "s-two", "stamp": w.stamp("s-two"), "reread": reread,
            "new_projects": [{"slug": "shed", "title": "Shed", "goal": "Build it.", "area": "wohnen", "evidence": [doubted]}],
            "resolutions": [{"area": "projects/shed", "kind": "decision", "topic": "wood", "text": "Wood.",
                "quote": said[1], "position": 1, "propose": propose}]})
    };
    let out = w.note(second(true, false)).unwrap();
    assert!(
        out.not_created[0].contains("this session has no decision of the person on it"),
        "{out:?}"
    );
    assert!(read_projects(&w.data).unwrap().is_empty());
    let out = w.note(second(false, true)).unwrap();
    assert_eq!(out.created_projects.len(), 1, "{out:?}");
}

/// A doubt about what is on record as decided changes nothing, on that
/// record or another: not what it names in `replaces` or `settles`, and no
/// mark.
#[test]
fn a_doubt_about_what_stands_changes_no_record() {
    let w = World::new();
    let said = [
        "We paint the hall green.",
        "The hall gets blue paint after all.",
    ];
    let lines = [typed(said[0], &day(10, 9)), typed(said[1], &day(10, 10))];
    w.mark("s-hall", &w.transcript("s-hall", &lines));
    let r = |i: usize, more: serde_json::Value| {
        let mut r = json!({"area": "auto", "kind": "decision", "topic": (["paint", "colour"][i]),
            "text": "Decided.", "quote": said[i], "position": i + 1});
        r.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        r
    };
    let note = |resolutions: serde_json::Value, reread: bool| {
        w.note(
            json!({"session": "s-hall", "stamp": w.stamp("s-hall"), "reread": reread,
            "resolutions": resolutions}),
        )
        .unwrap()
    };
    note(json!([r(0, json!({})), r(1, json!({}))]), false);
    let id = |topic: &str| {
        let r = w.records().into_iter().find(|r| r.topic == topic);
        r.unwrap().id
    };
    let sheet = "auto/akten/2026-03-20-beispiel-leasing-bestaetigung.md";
    let text = std::fs::read_to_string(w.data.join(sheet)).unwrap();
    let due = "deadlines:\n  - {date: 2026-12-01, what: First rate due}\n---\nConfirmation.";
    std::fs::write(w.data.join(sheet), text.replace("---\nConfirmation.", due)).unwrap();
    let doubt = |more: serde_json::Value| {
        let mut all = json!({"propose": true, "replaces": id("paint")});
        all.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        json!([r(0, json!({})), r(1, all)])
    };
    let settles = json!({"settles": ["2026-03-20-beispiel-leasing-bestaetigung"]});
    for more in [json!({}), settles] {
        let was = w.records();
        assert!(was.iter().all(|r| r.state == RecordState::Current));
        let out = note(doubt(more), true);
        assert!(out.changes.is_empty(), "{out:?}");
        assert!(
            out.not_added[0].starts_with("colour (message 2): ")
                && out.not_added[0].contains("nothing of this resolution is stored"),
            "{out:?}"
        );
        assert_eq!(w.records(), was);
    }
    // Nor does it take a mark away, or set one.
    note(json!([r(0, json!({}))]), true);
    let was = w.records();
    assert!(was.iter().any(|r| r.not_in_latest_note));
    note(doubt(json!({})), true);
    assert_eq!(w.records(), was);
    // Nor out of a copy of the chat (a forked transcript): the statement is
    // on record from the first one.
    w.mark("s-copy", &w.transcript("s-copy", &lines));
    let copy = json!({"session": "s-copy", "stamp": w.stamp("s-copy"), "resolutions": [doubt(json!({}))[1]]});
    let out = w.note(copy).unwrap();
    assert!(out.changes.is_empty(), "{out:?}");
    assert!(
        out.not_added[0].contains(&format!("{} is on record as decided", id("colour"))),
        "{out:?}"
    );
    assert_eq!(w.records(), was);
    // Sure, it replaces what it names. A doubt about the one replaced, in the
    // same note or a later one, is told which one counts now.
    let want = format!(
        "paint (message 1): a later statement replaced {}, and {} counts now; ",
        id("paint"),
        id("colour")
    );
    let mut sure = doubt(json!({}));
    sure[0]["propose"] = json!(true);
    sure[1]["propose"] = json!(false);
    for first in [true, false] {
        let was = w.records();
        let out = note(sure.clone(), true);
        assert_eq!(out.changes.is_empty(), !first, "{out:?}");
        assert!(out.not_added[0].starts_with(&want), "{out:?}");
        assert!(!out.not_added[0].contains("stays so"), "{out:?}");
        let now = w.records();
        assert_eq!(now == was, !first);
        let paint = now.iter().find(|r| r.topic == "paint").unwrap();
        assert_eq!(paint.state, RecordState::Superseded);
    }
}

/// A note that has a waiting record name the one it replaces, or close a
/// deadline too, says what comes of it after the person's yes.
#[test]
fn a_waiting_record_says_what_it_would_replace() {
    let green = "We paint the hall green.";
    let blue = "The hall gets blue paint after all.";
    let sheet = "auto/akten/2026-03-20-beispiel-leasing-bestaetigung.md";
    let due = "deadlines:\n  - {date: 2026-12-01, what: First rate due}\n---\nConfirmation.";
    for (propose, settles) in [(false, false), (false, true), (true, false)] {
        let w = World::new();
        let text = std::fs::read_to_string(w.data.join(sheet)).unwrap();
        std::fs::write(w.data.join(sheet), text.replace("---\nConfirmation.", due)).unwrap();
        w.mark("s-a", &w.transcript("s-a", &[typed(green, &day(9, 9))]));
        w.mark("s-b", &w.transcript("s-b", &[typed(blue, &day(10, 9))]));
        let note = |s: &str, topic: &str, quote: &str, more: serde_json::Value| {
            let mut r = json!({"area": "auto", "kind": "decision", "topic": topic,
                "text": "Decided.", "quote": quote, "position": 1});
            r.as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            let d = json!({"session": s, "stamp": w.stamp(s), "reread": true, "resolutions": [r]});
            w.note(d).unwrap()
        };
        note("s-a", "paint", green, json!({}));
        let paint = w.records()[0].id.clone();
        note("s-b", "colour", blue, json!({"propose": true}));
        let mut more = json!({"propose": propose, "replaces": paint});
        let mut would = String::new();
        let mut stays = format!("{paint} stays as it is");
        if settles {
            more["settles"] = json!(["2026-03-20-beispiel-leasing-bestaetigung"]);
            would = "would settle 2026-03-20-beispiel-leasing-bestaetigung | 2026-12-01 | First rate due | subject: lease-4711 | action: none; ".into();
            stays = format!("the deadline stays open and {stays}");
        }
        let out = note("s-b", "colour", blue, more.clone());
        assert_eq!(out.changes.len(), 1, "{out:?}");
        assert_eq!(out.changes[0].what, "completed");
        assert_eq!(
            out.changes[0].reason.as_deref().unwrap(),
            format!(
                "{would}would replace {paint}; it waits for the person's yes, and until then {stays}"
            )
        );
        let of = |t: &str| w.records().into_iter().find(|r| r.topic == t).unwrap();
        assert_eq!(of("paint").state, RecordState::Current);
        assert_eq!(of("colour").state, RecordState::Proposed);
        // Said once.
        let out = note("s-b", "colour", blue, more);
        assert!(out.changes.is_empty(), "{out:?}");
        confirm(&w.data, &of("colour").id, true, NOW).unwrap();
        assert_eq!(of("paint").state, RecordState::Superseded);
    }
}

/// While a doubted record waits, what it names stays current, whichever way
/// it came to name it; the person's yes puts it in its place.
#[test]
fn what_a_doubted_record_names_stays_until_the_yes() {
    let green = "We paint the hall green.";
    let blue = "The hall gets blue paint after all.";
    let blue_too = "The hall gets blue paint, and the door too.";
    // The way, whether the message changed since, and its topic.
    for (way, changed, topic) in [
        ("new", false, "colour"),
        ("new, by a night run", false, "colour"),
        ("new, under the topic of another decision", false, "door"),
        ("named on a second look", false, "colour"),
        ("a message rewritten since", true, "colour"),
    ] {
        let w = World::new();
        w.mark("s-a", &w.transcript("s-a", &[typed(green, &day(9, 9))]));
        w.decide("s-a", "paint", green, 1).unwrap();
        let door = "The door stays white.";
        w.mark("s-d", &w.transcript("s-d", &[typed(door, &day(9, 10))]));
        w.decide("s-d", "door", door, 1).unwrap();
        let of = |t: &str| w.records().into_iter().find(|r| r.topic == t).unwrap();
        let paint = of("paint").id;
        let area = of("paint").area;
        let put = |text: &str| w.mark("s-b", &w.transcript("s-b", &[typed(text, &day(10, 9))]));
        put(blue);
        let note = |quote: &str, propose: bool, names: bool, reread: bool, by: By| {
            let mut r = json!({"area": area, "kind": "decision", "topic": topic, "text": "Blue.",
                "quote": quote, "position": 1, "propose": propose});
            if names {
                r["replaces"] = json!(paint);
            }
            let d = json!({"session": "s-b", "stamp": w.stamp("s-b"), "reread": reread, "resolutions": [r]});
            w.note_by(d, by).unwrap()
        };
        let quote = match way {
            "named on a second look" => {
                note(blue, true, false, false, By::Full);
                note(blue, true, true, true, By::Full);
                blue
            }
            "a message rewritten since" => {
                note(blue, false, false, false, By::Full);
                put(blue_too);
                sweep(&w.data, NOW, false).unwrap();
                note(blue_too, true, true, true, By::Full);
                blue_too
            }
            "new, by a night run" => {
                note(blue, true, true, false, By::Unattended);
                blue
            }
            _ => {
                note(blue, true, true, false, By::Full);
                blue
            }
        };
        let states = || {
            let mut all: Vec<_> = w
                .records()
                .into_iter()
                .map(|r| (r.quote, r.state))
                .collect();
            all.sort_by(|a, b| a.0.cmp(&b.0));
            all
        };
        let of = |q: &str| states().into_iter().find(|x| x.0 == q).unwrap().1;
        assert_eq!(of(quote), RecordState::Proposed, "{way}");
        for stays in [green, door] {
            assert_eq!(of(stays), RecordState::Current, "{way}: {stays}");
        }
        if changed {
            assert_eq!(of(blue), RecordState::Current, "{way}");
        }
        let waits = w.records().into_iter().find(|r| r.quote == quote).unwrap();
        confirm(&w.data, &waits.id, true, NOW).unwrap();
        assert_eq!(of(quote), RecordState::Current, "{way}");
        assert_eq!(of(green), RecordState::Superseded, "{way}");
        if changed {
            assert_eq!(of(blue), RecordState::Superseded, "{way}");
        }
    }
}

/// What 0.1.3 and 0.1.4 wrote for one invented chat (`fixtures/sessions`),
/// with long questions and a long sentence after the quotes, which each
/// version cuts in its own way, and a message rewritten in between: read
/// again now, not one byte of the records changes.
#[test]
fn records_of_earlier_versions_stay_as_they_are_on_a_reread() {
    const SHOP: &str = "does the shop on the corner still have a stand for it, or do we have to order one from the maker and wait for it until the end of the month, which would be late for the party we planned with all the neighbours from the second floor, right?";
    const TWO: &str = "what does the delivery of it cost when we order it together with the four grey chairs we saw in the window last week? how long would it take to bring all of it up to the third floor when the lift is still out of order next month?";
    const OLD_ONE: &str = "The old one goes to the neighbours, who asked for it twice already, once in the hall and once by mail, and who will come for it on a Saturday with the small van of their brother, which has to be booked a week ahead.";
    let said = [
        ("dock", "We take the wide dock for the desk.", SHOP),
        ("table", "We take the oak table for the kitchen.", TWO),
        ("lamp", "We take the round lamp for the hall.", OLD_ONE),
        ("sofa", "We take the blue sofa for the living room.", TWO),
    ];
    for (version, old) in [
        (
            "0.1.3",
            include_str!("../../../fixtures/sessions/decisions-0.1.3.md"),
        ),
        (
            "0.1.4",
            include_str!("../../../fixtures/sessions/decisions-0.1.4.md"),
        ),
    ] {
        let old = old.replace("\r\n", "\n");
        let w = World::new();
        // The last message as it was before it was rewritten, then as it is.
        let put = |last: &str| {
            let mut lines = Vec::new();
            for (i, (topic, quote, after)) in said.iter().enumerate() {
                let (at, after) = (
                    day(10, i as u32 + 1),
                    if *topic == "sofa" { last } else { after },
                );
                lines.push(typed(&format!("{quote} {after}"), &at));
                lines.push(reply("Noted.", &at, None));
            }
            w.mark("s-older", &w.transcript("s-older", &lines));
            sweep(&w.data, NOW, false).unwrap();
        };
        put(SHOP);
        let note = |reread: bool| {
            let all: Vec<_> = said
                .iter()
                .enumerate()
                .map(|(i, (topic, quote, _))| {
                    json!({"area": "wohnen", "kind": "decision", "topic": topic,
                        "text": "Decided.", "quote": quote, "position": i + 1})
                })
                .collect();
            let d = json!({"session": "s-older", "stamp": w.stamp("s-older"), "reread": reread,
                "resolutions": all});
            w.note(d).unwrap()
        };
        note(false);
        put(TWO);
        // The same message, cut otherwise now, so that the test tells.
        let path = w.data.join(crate::record::DECISIONS_FILE);
        let now = w.records().into_iter().find(|r| r.topic == "lamp").unwrap();
        assert!(!old.contains(now.after.as_deref().unwrap()), "{version}");
        std::fs::write(&path, &old).unwrap();
        for _ in 0..2 {
            let out = note(true);
            assert!(out.changes.is_empty(), "{version}: {out:?}");
            assert!(out.not_added.is_empty(), "{version}: {out:?}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), old, "{version}");
        }
    }
}

/// The person's words that something is a project, by the same rule: a
/// short question after them counts against them only when they are read
/// later. Over `project_set` and in a note.
#[test]
fn a_project_by_the_persons_words_goes_by_the_same_rule() {
    let quote = "The shed is a project now.";
    for (next, last, made) in [
        ("right?", JUST_NOW, true),
        ("oder?", "2026-12-11T09:00:00Z", false),
        ("what do we need for it?", "2026-12-11T09:00:00Z", true),
    ] {
        let w = World::new();
        let p = w.transcript(
            "s-say",
            &[
                typed(&format!("{quote} {next}"), &day(10, 9)),
                reply("Noted.", last, None),
            ],
        );
        w.mark("s-say", &p);
        let of = |slug: &str| json!({"slug": slug, "title": format!("The {slug}"), "goal": "Build it.", "quote": quote, "position": 1});
        let mut set = of("shed");
        (set["action"], set["session"]) = (json!("create"), json!("s-say"));
        let out = set_raw(&w, set, By::Full).unwrap();
        assert_eq!(out.what == "created", made, "{next}: {out:?}");
        let note = json!({"session": "s-say", "stamp": w.stamp("s-say"), "new_projects": [of("garden")],
            "log": [{"area": "projects/garden", "done": "Talked about it."}]});
        let out = w.note(note).unwrap();
        assert_eq!(out.created_projects.len(), usize::from(made), "{out:?}");
        assert!(
            made || out.not_created[0].contains(QUESTION_FOLLOWS),
            "{out:?}"
        );
    }
}

/// A note as the command line takes it says `propose` like one over MCP.
#[test]
fn propose_is_read_from_toml() {
    let text = "session = \"s\"\nstamp = \"1:a\"\n[[resolutions]]\narea = \"auto\"\nkind = \"decision\"\ntopic = \"x\"\ntext = \"X.\"\nquote = \"We take x.\"\nposition = 1\n";
    let d: NoteDraft = toml::from_str(text).unwrap();
    assert!(!d.resolutions[0].propose);
    let d: NoteDraft = toml::from_str(&format!("{text}propose = true\n")).unwrap();
    assert!(d.resolutions[0].propose);
    assert!(toml::from_str::<NoteDraft>(&format!("{text}propose = \"yes\"\n")).is_err());
}

/// A record an older version proposed because any question followed stays a
/// proposal with its reason on a re-read, which changes nothing; the
/// person's yes makes it count.
#[test]
fn an_older_proposal_waits_through_a_reread() {
    let w = World::new();
    let said = "We take the wide dock.";
    let p = w.transcript(
        "s-old",
        &[typed(
            &format!("{said} what does it cost? how wide is it?"),
            &day(10, 9),
        )],
    );
    w.mark("s-old", &p);
    w.decide("s-old", "dock", said, 1).unwrap();
    let mut rs = w.records();
    assert!(rs[0].proposal_reason.is_none());
    // It stored only the first question.
    assert_eq!(
        rs[0].after.as_deref(),
        Some("what does it cost? how wide is it?")
    );
    rs[0].after = Some("what does it cost?".into());
    rs[0].proposal_reason = Some("a question follows it".into());
    rs[0].state = RecordState::Proposed;
    let path = w.data.join(crate::record::DECISIONS_FILE);
    std::fs::write(&path, crate::record::render(&rs)).unwrap();
    let out = w.decide_again("s-old", "dock", said, 1).unwrap();
    assert!(
        out.changes.is_empty() && out.not_added.is_empty(),
        "{out:?}"
    );
    let now = w.records();
    assert_eq!(now.len(), 1);
    assert_eq!(now[0].state, RecordState::Proposed);
    assert_eq!(
        now[0].proposal_reason.as_deref(),
        Some("a question follows it")
    );
    confirm(&w.data, &now[0].id, true, NOW).unwrap();
    assert_eq!(w.records()[0].state, RecordState::Current);
}

/// Sentences too long for a quote are not named to be sent.
#[test]
fn a_sentence_too_long_for_a_quote_is_not_named() {
    let w = World::new();
    let text = format!(
        "We take the wide dock{}.",
        " and one more of the grey chairs".repeat(20)
    );
    let p = w.transcript("s-far", &[typed(&text, &day(10, 9))]);
    w.mark("s-far", &p);
    let e = w
        .decide("s-far", "dock", "We take the wide dock and one more", 1)
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("too long for a quote (at most 500)") && !e.contains("send that"),
        "{e}"
    );
}

/// A short message that is one question: the refusal names nothing to quote.
#[test]
fn one_question_gives_nothing_to_quote() {
    let w = World::new();
    let p = w.transcript("s-one", &[typed("keep the car - or not?", &day(10, 9))]);
    w.mark("s-one", &p);
    let e = w
        .decide("s-one", "car", "keep the car", 1)
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("message 1 is one question") && e.contains("nothing in it can be quoted"),
        "{e}"
    );
    assert!(!e.contains("quote it whole"), "{e}");
}

/// A bare answer before a question of its own is recorded, also by an
/// unattended run; a statement before a longer question that asks for
/// agreement waits when the session says so.
#[test]
fn an_answer_before_a_question_is_recorded() {
    let w = World::new();
    let long = format!(
        "{}x would have been one large project. so would have been y. would you agree on the granularity?",
        "Wir haben lange ueber die Aufteilung der Arbeit geredet, ueber Umfang und Reihenfolge. "
            .repeat(3)
    );
    let p = w.transcript(
        "s-ask",
        &[
            typed("Kurz zur Wohnung.", &day(10, 8)),
            reply("Ja?", &day(10, 8), None),
            typed("ja - wann ist es fertig?", &day(10, 9)),
            reply("Gut.", &day(10, 9), None),
            typed(&long, &day(10, 10)),
            reply("Gut.", &day(10, 10), None),
            typed(
                "Wir bleiben noch ein Jahr in der Wohnung. Das ist entschieden.",
                &day(10, 11),
            ),
        ],
    );
    w.mark("s-ask", &p);
    let r = |topic: &str, quote: &str, position: usize| {
        json!({"area": "wohnen", "kind": "decision", "topic": topic,
            "text": "Decided.", "quote": quote, "position": position})
    };
    let mut split = r("split", "so would have been y.", 3);
    split["propose"] = json!(true);
    let out = w
        .note_by(
            json!({"session": "s-ask", "stamp": w.stamp("s-ask"), "resolutions": [
                r("answer", "ja", 2),
                split,
                r(
                    "keep",
                    "Wir bleiben noch ein Jahr in der Wohnung. Das ist entschieden.",
                    4,
                ),
            ]}),
            By::Unattended,
        )
        .unwrap();
    let what = |topic: &str| {
        let c = out.changes.iter().find(|c| c.topic == topic).unwrap();
        (c.what.clone(), c.reason.clone())
    };
    let doubted = ("proposed".to_string(), Some(NOT_SURE.to_string()));
    assert_eq!(what("answer").0, "recorded", "{out:?}");
    assert_eq!(what("split"), doubted);
    // A statement with no question after it is applied.
    assert_eq!(what("keep").0, "recorded");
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
        .decide_again(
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
    // Read again: still one record, the session named once.
    w.decide_again(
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

// ------------------------------------------------------ projects and general

fn set(w: &World, v: serde_json::Value) -> Result<ProjectOutcome, SessionError> {
    set_by(w, v, By::Full)
}

/// Decision records of two earlier sessions in `general`, planted in
/// decisions.md: the evidence a test's project is set up from. Their ids.
fn earlier(w: &World, what: &str) -> Vec<String> {
    let path = w.data.join(crate::record::DECISIONS_FILE);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut all = std::fs::read_to_string(&path)
        .map(|t| crate::record::parse(&t).unwrap())
        .unwrap_or_default();
    let n = all.len();
    let mut ids = Vec::new();
    for k in n..n + 2 {
        let mut r = crate::record::tests::rec(
            &format!("s-earlier-{k}"),
            "2026-11-01T10:00:00.000Z",
            1,
            GENERAL_AREA,
            &format!("came-up-{k}"),
        );
        r.text = format!("Talked about {what}.");
        r.quote = format!("We talk about {what}.");
        ids.push(r.id.clone());
        all.push(r);
    }
    std::fs::write(&path, crate::record::render(&all)).unwrap();
    ids
}

/// `project_set` as a test sends it: a creation that names no evidence and
/// no quote gets planted records of two earlier sessions ([`earlier`]).
fn set_by(w: &World, mut v: serde_json::Value, by: By) -> Result<ProjectOutcome, SessionError> {
    if v["action"] == "create" && v.get("evidence").is_none() && v.get("quote").is_none() {
        v["evidence"] = json!(earlier(w, v["slug"].as_str().unwrap_or("x")));
    }
    set_project(&w.data, &serde_json::from_value(v).unwrap(), NOW, by)
}

/// `project_set` exactly as sent.
fn set_raw(w: &World, v: serde_json::Value, by: By) -> Result<ProjectOutcome, SessionError> {
    set_project(&w.data, &serde_json::from_value(v).unwrap(), NOW, by)
}

/// A project is created and changed by the person, takes notes and
/// decisions as `projects/<slug>`, and shows them on its card; `general`
/// takes what belongs to no role and no project.
#[test]
fn projects_and_general_are_areas() {
    let w = World::new();
    assert!(projects_overview_line(&w.data).is_none());
    let out = set(
        &w,
        json!({"action": "create", "slug": "car-purchase", "title": "Next car", "goal": "Choose the next car before the lease ends.", "where": ["/model/project"]}),
    )
    .unwrap();
    assert_eq!(out.what, "created");
    let reg = std::fs::read_to_string(w.data.join(PROJECTS_FILE)).unwrap();
    assert!(
        reg.contains("## car-purchase\n- title: \"Next car\""),
        "{reg}"
    );
    assert!(reg.contains("- state: \"active\"") && reg.contains("- where: [\"/model/project\"]"));
    assert!(
        set(
            &w,
            json!({"action": "create", "slug": "no-goal", "title": "x"})
        )
        .is_err()
    );
    assert!(
        set(
            &w,
            json!({"action": "create", "slug": "Bad/Slug", "title": "x", "goal": "y"})
        )
        .is_err()
    );
    assert!(
        set(
            &w,
            json!({"action": "create", "slug": "x", "title": "x", "goal": "y", "where": ["a/../b"]})
        )
        .is_err()
    );
    set(
        &w,
        json!({"action": "create", "slug": "move", "title": "Move", "goal": "Move out by summer."}),
    )
    .unwrap();
    assert_eq!(
        projects_overview_line(&w.data).as_deref(),
        Some("projects: 2 active: car-purchase, move")
    );
    // The digest says when the session's working folder is in a project.
    let p = w.transcript(
        "s-p",
        &[
            typed("Wir nehmen den Kombi, nicht den SUV.", &day(18, 9)),
            typed(
                "Und an der Software aendert sich nichts mehr.",
                &day(18, 10),
            ),
        ],
    );
    w.mark("s-p", &p);
    let d = session_digest(&w.data, "s-p", DigestRequest::default()).unwrap();
    assert!(
        d.notes
            .iter()
            .any(|n| n.contains("cwd matches project car-purchase")),
        "{:?}",
        d.notes
    );
    // An unknown project is refused with the list.
    let draft = |area: &str| {
        json!({"session": "s-p", "stamp": d.stamp, "resolutions": [
            {"area": area, "kind": "decision", "topic": "body-style", "text": "Takes the estate.", "quote": "Wir nehmen den Kombi, nicht den SUV.", "position": 1},
            {"area": "general", "kind": "decision", "topic": "no-changes", "text": "No more changes to the tool.", "quote": "Und an der Software aendert sich nichts mehr.", "position": 2}],
            "log": [{"area": area, "done": "Compared estate and SUV.", "open": "Book a test drive."}]})
    };
    let e = w.note(draft("projects/boat")).unwrap_err().to_string();
    assert!(
        e.contains("there is no project `boat`; projects: car-purchase, move"),
        "{e}"
    );
    assert!(e.contains("records of an earlier session to cite"), "{e}");
    assert!(w.note_by(draft("projects/boat"), By::Unattended).is_err());
    w.note(draft("projects/car-purchase")).unwrap();
    assert!(
        w.data
            .join("_europenny/sessions/logs/projects__car-purchase.md")
            .exists()
    );
    assert!(w.data.join("_europenny/sessions/logs/general.md").exists());
    // `general` comes first in the list of all areas.
    let all = list_decisions(&w.data, None, false).unwrap();
    assert_eq!(all.current[0].area, "general");
    // The card: fields, decisions with quotes, the log and its open line.
    let card = project_card(&w.data, "car-purchase").unwrap();
    assert_eq!(card.current.len(), 1);
    let t = card.render_text();
    for want in [
        "project car-purchase: Next car",
        "goal: Choose the next car",
        "state: active, registered 2026-12-18",
        "where: /model/project",
        "\"Wir nehmen den Kombi, nicht den SUV.\"",
        "done: Compared estate and SUV.",
        "open (1; the sessions' words):\n  2026-12-18: Book a test drive.",
    ] {
        assert!(t.contains(want), "{want}: {t}");
    }
    assert!(project_card(&w.data, "boat").is_err());
    // Parked: out of the overview and the list, still an area.
    let out = set(
        &w,
        json!({"action": "change", "slug": "car-purchase", "state": "parked"}),
    )
    .unwrap();
    assert_eq!(out.project.unwrap().ended.as_deref(), Some(NOW));
    assert_eq!(
        projects_overview_line(&w.data).as_deref(),
        Some("projects: 1 active: move")
    );
    let l = list_projects(&w.data, false).unwrap();
    assert_eq!((l.projects.len(), l.hidden), (1, 1));
    assert_eq!(list_projects(&w.data, true).unwrap().projects.len(), 2);
    assert!(
        list_decisions(&w.data, Some("projects/car-purchase"), false)
            .unwrap()
            .current
            .len()
            == 1
    );
    let out = set(
        &w,
        json!({"action": "change", "slug": "car-purchase", "state": "active"}),
    )
    .unwrap();
    assert!(out.project.unwrap().ended.is_none());
    let j = read_journal(&w.data).unwrap();
    assert_eq!(
        j.entries.iter().filter(|e| e.op == "project_set").count(),
        4
    );
}

// ------------------------------------------------------------- third round

fn append(p: &Path, line: &str) {
    use std::io::Write as _;
    let mut f = std::fs::OpenOptions::new().append(true).open(p).unwrap();
    f.write_all(line.as_bytes()).unwrap();
}

fn note_file(w: &World, id: &str) -> Vec<SessionNote> {
    let t =
        std::fs::read_to_string(w.data.join(format!("_europenny/sessions/notes/{id}.md"))).unwrap();
    parse_note_file(&t).unwrap()
}

/// Item 1: a second note on a partly read session covers the new part
/// only; the first part's record stays current and its log line stays in
/// the area log and on the project card. A re-read (full profile) covers
/// everything again.
#[test]
fn a_second_note_keeps_the_first_part() {
    let w = World::new();
    set(
        &w,
        json!({"action": "create", "slug": "car-purchase", "title": "Next car", "goal": "Choose the next car."}),
    )
    .unwrap();
    let p = w.transcript(
        "s-two",
        &[typed("Wir nehmen den Kombi, nicht den SUV.", &day(18, 9))],
    );
    w.mark("s-two", &p);
    let area = "projects/car-purchase";
    let first = w
        .note(json!({"session": "s-two", "stamp": w.stamp("s-two"), "resolutions": [
            {"area": area, "kind": "decision", "topic": "body-style", "text": "Takes the estate.", "quote": "Wir nehmen den Kombi, nicht den SUV.", "position": 1}],
            "log": [{"area": area, "done": "Compared estate and SUV."}]}))
        .unwrap();
    let rid = first.changes[0].id.clone();
    append(
        &p,
        &(typed("Die Probefahrt machen wir am Samstag.", &day(18, 11)) + "\n"),
    );
    sweep(&w.data, NOW, false).unwrap();
    assert!(partly_read(
        queue_view(&w.data).unwrap().find("s-two").unwrap()
    ));
    // Only the new message is noted; the first is not repeated.
    let out = w
        .note(json!({"session": "s-two", "stamp": w.stamp("s-two"), "resolutions": [
            {"area": area, "kind": "decision", "topic": "test-drive", "text": "Test drive on Saturday.", "quote": "Die Probefahrt machen wir am Samstag.", "position": 2}],
            "log": [{"area": area, "done": "Planned the test drive."}]}))
        .unwrap();
    assert!(!out.changes.iter().any(|c| c.what == "not_in_latest_note"));
    let kept = w.records().into_iter().find(|r| r.id == rid).unwrap();
    assert_eq!(kept.state, RecordState::Current);
    assert!(!kept.not_in_latest_note);
    // Two blocks in the note file, each with its range.
    let blocks = note_file(&w, "s-two");
    assert_eq!(blocks.len(), 2);
    assert_eq!(
        (blocks[0].after_position, blocks[0].to_position),
        (0, Some(1))
    );
    assert_eq!(
        (blocks[1].after_position, blocks[1].to_position),
        (1, Some(2))
    );
    let log = std::fs::read_to_string(
        w.data
            .join("_europenny/sessions/logs/projects__car-purchase.md"),
    )
    .unwrap();
    assert!(log.contains("Compared estate and SUV.") && log.contains("Planned the test drive."));
    let card = project_card(&w.data, "car-purchase").unwrap();
    assert_eq!(card.log[1].done, ["Compared estate and SUV."]);
    let card = card.render_text();
    assert!(card.contains("done: Planned the test drive."), "{card}");
    assert!(
        card.contains("\"Wir nehmen den Kombi, nicht den SUV.\""),
        "{card}"
    );
    assert_eq!(
        queue_view(&w.data).unwrap().find("s-two").unwrap().state,
        State::Read
    );
    // Repeating the first message is refused and changes nothing.
    let e = w
        .note(json!({"session": "s-two", "stamp": w.stamp("s-two"), "resolutions": [
            {"area": area, "kind": "decision", "topic": "body-style", "text": "x", "quote": "Wir nehmen den Kombi, nicht den SUV.", "position": 1}]}))
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("message 1 was noted before") && e.contains("it has a record"),
        "{e}"
    );
    assert_eq!(note_file(&w, "s-two").len(), 2);
    // The person's re-read states only the second: the first is marked,
    // kept; the file keeps every block, the log speaks from the re-read.
    let out = w
        .note(json!({"session": "s-two", "stamp": w.stamp("s-two"), "reread": true, "resolutions": [
            {"area": area, "kind": "decision", "topic": "test-drive", "text": "Test drive on Saturday.", "quote": "Die Probefahrt machen wir am Samstag.", "position": 2}],
            "log": [{"area": area, "done": "Read the whole chat again."}]}))
        .unwrap();
    assert!(
        out.changes
            .iter()
            .any(|c| c.what == "not_in_latest_note" && c.id == rid)
    );
    assert_eq!(w.records().len(), 2);
    let blocks = note_file(&w, "s-two");
    assert_eq!(blocks.len(), 3);
    assert!(blocks[2].reread);
    let log = std::fs::read_to_string(
        w.data
            .join("_europenny/sessions/logs/projects__car-purchase.md"),
    )
    .unwrap();
    assert!(
        log.contains("Read the whole chat again.") && !log.contains("Compared estate"),
        "{log}"
    );
}

/// Item 2: growth is whole lines; a grown part without a typed message is
/// read by the sweep itself; a note on such a session reaches the end;
/// counts are apart.
#[test]
fn a_grown_part_without_a_typed_message_needs_no_note() {
    let w = World::new();
    let p = w.transcript(
        "s-tail",
        &[typed("Wir bleiben noch ein Jahr hier.", &day(18, 9))],
    );
    w.mark("s-tail", &p);
    // The assistant answers after the digest: no typed message beyond.
    let stamp = w.stamp("s-tail");
    append(&p, &(reply("Notiert.", &day(18, 9), None) + "\n"));
    w.note(json!({"session": "s-tail", "stamp": stamp, "resolutions": [
        {"area": "wohnen", "kind": "decision", "topic": "stay", "text": "Stays a year.", "quote": "Wir bleiben noch ein Jahr hier.", "position": 1}]}))
        .unwrap();
    let len = std::fs::metadata(&p).unwrap().len();
    let e = queue_view(&w.data).unwrap().find("s-tail").unwrap().clone();
    assert_eq!(e.state, State::Read, "nothing typed beyond: read");
    assert_eq!(e.read_bytes, Some(len), "read to the end of the reply");
    // Gone now, it was not gone before it was read.
    let mut gone = e.clone();
    gone.state = State::Gone;
    assert!(!gone_before_read(&gone));
    // A line still being written is no growth; a whole tool line is no
    // typed message: the sweep reads both by itself.
    append(&p, "{\"type\":\"assistant\",\"mess");
    let rep = sweep(&w.data, NOW, false).unwrap();
    assert_eq!((rep.read_without_note, rep.back_to_new), (1, 0), "{rep:?}");
    assert_eq!(
        queue_view(&w.data).unwrap().find("s-tail").unwrap().state,
        State::Read
    );
    let q = std::fs::read_to_string(w.data.join(QUEUE_FILE)).unwrap();
    assert!(q.contains(&format!("\"read_bytes\":{len}")), "{q}");
    let mut text = std::fs::read_to_string(&p).unwrap();
    text.truncate(len as usize);
    std::fs::write(&p, text + &reply("Weiter.", &day(18, 10), None) + "\n").unwrap();
    sweep(&w.data, NOW, false).unwrap();
    let e = queue_view(&w.data).unwrap().find("s-tail").unwrap().clone();
    assert_eq!(e.state, State::Read);
    assert_eq!(e.read_bytes, Some(std::fs::metadata(&p).unwrap().len()));
    // A typed message: an unread part, counted apart from unread sessions.
    append(&p, &(typed("Doch nicht.", &day(18, 11)) + "\n"));
    w.transcript("s-fresh", &[typed("Hallo.", &day(18, 12))]);
    sweep(&w.data, NOW, false).unwrap();
    let cov = coverage(&w.data).unwrap();
    assert_eq!((cov.unread, cov.partly_read), (1, 1));
    assert!(
        cov.unread_line()
            .unwrap()
            .starts_with("sessions: 1 unread, 1 with unread parts"),
        "{:?}",
        cov.unread_line()
    );
    // nothing: true from an unattended run closes that part, though the
    // session has a record; the record stays.
    w.note_by(
        json!({"session": "s-tail", "stamp": w.stamp("s-tail"), "nothing": true}),
        By::Unattended,
    )
    .unwrap();
    assert_eq!(coverage(&w.data).unwrap().partly_read, 0);
    assert_eq!(w.records()[0].state, RecordState::Current);
}

/// Item 3b: a running session that no hook reported is found by its id
/// in the roots; the read-only profile says how to register it.
#[test]
fn a_running_session_is_found_by_its_id() {
    let w = World::new();
    w.transcript(
        "s-live2",
        &[typed("Wir kuendigen den Stellplatz zum Mai.", &day(18, 9))],
    );
    let e = session_digest(&w.data, "s-live2", DigestRequest::default())
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("is not registered") && e.contains("session sweep"),
        "{e}"
    );
    assert!(
        queue_view(&w.data).unwrap().find("s-live2").is_none(),
        "nothing written"
    );
    let d = session_digest(
        &w.data,
        "s-live2",
        DigestRequest {
            register: true,
            ..Default::default()
        },
    )
    .unwrap();
    let v = queue_view(&w.data).unwrap();
    assert_eq!(v.find("s-live2").unwrap().source, "lookup");
    assert!(
        read_journal(&w.data)
            .unwrap()
            .entries
            .iter()
            .any(|e| e.op == "session_register")
    );
    // A note for one not in the queue registers it too.
    w.transcript("s-live3", &[typed("Wir bleiben hier wohnen.", &day(18, 9))]);
    let t = read_transcript_file(&w.root.join("project-a/s-live3.jsonl"), u64::MAX, None).unwrap();
    w.note(json!({"session": "s-live3", "stamp": t.stamp(), "nothing": true}))
        .unwrap();
    assert_eq!(
        queue_view(&w.data).unwrap().find("s-live3").unwrap().state,
        State::Read
    );
    assert!(d.stamp.contains(':'));
    // Deeper or unknown: not found.
    let cfg = sessions_config(&w.data).unwrap();
    assert!(find_in_roots(&cfg, "s-none").is_none());
    assert!(find_in_roots(&cfg, "../x").is_none());
}

/// Item 4: a transcript rewritten or shrunk since its note is said so;
/// nothing shows as already noted; a note needs reread: true.
#[test]
fn a_rewritten_or_shrunk_transcript_needs_a_reread() {
    let w = World::new();
    let p = w.transcript(
        "s-rw",
        &[
            typed("Wir behalten das Auto.", &day(18, 9)),
            typed("Und die Garage auch.", &day(18, 10)),
        ],
    );
    w.mark("s-rw", &p);
    w.note(json!({"session": "s-rw", "stamp": w.stamp("s-rw"), "resolutions": [
        {"area": "auto", "kind": "decision", "topic": "keep-car", "text": "Keeps the car.", "quote": "Wir behalten das Auto.", "position": 1}]}))
        .unwrap();
    // Rewritten: the first message changed, then grown.
    std::fs::write(
        &p,
        [
            typed("Wir verkaufen das Auto.", &day(18, 9)),
            typed("Und die Garage auch.", &day(18, 10)),
            typed("Und den Anhaenger.", &day(18, 11)),
        ]
        .join("\n")
            + "\n",
    )
    .unwrap();
    let d = session_digest(&w.data, "s-rw", DigestRequest::default()).unwrap();
    assert!(
        d.notes.iter().any(|n| n.contains(REWRITTEN)),
        "{:?}",
        d.notes
    );
    assert!(d.turns.iter().all(|t| !t.noted), "nothing shown as noted");
    let draft = |reread: bool| {
        json!({"session": "s-rw", "stamp": d.stamp, "reread": reread, "resolutions": [
            {"area": "auto", "kind": "decision", "topic": "sell-car", "text": "Sells the car.", "quote": "Wir verkaufen das Auto.", "position": 1}]})
    };
    let e = w.note(draft(false)).unwrap_err().to_string();
    assert!(e.contains(REWRITTEN) && e.contains("reread: true"), "{e}");
    w.note(draft(true)).unwrap();
    assert_eq!(w.records().len(), 2, "earlier records are kept");
    // Shrunk: the sweep reports it the same way.
    std::fs::write(&p, typed("Wir verkaufen das Auto.", &day(18, 9)) + "\n").unwrap();
    sweep(&w.data, NOW, false).unwrap();
    let e = queue_view(&w.data).unwrap().find("s-rw").unwrap().clone();
    assert_eq!(e.state, State::Rewritten);
    assert_eq!(e.reason.as_deref(), Some(REWRITTEN));
    let d = session_digest(&w.data, "s-rw", DigestRequest::default()).unwrap();
    assert!(
        d.notes.iter().any(|n| n.contains(REWRITTEN)),
        "{:?}",
        d.notes
    );
}

/// Item 5: decisions without an area is one line per area and project.
#[test]
fn decisions_without_an_area_is_one_line_per_area() {
    let w = World::new();
    let p = w.transcript(
        "s-sum",
        &[typed(
            "Wir bleiben noch ein Jahr in der Wohnung.",
            &day(18, 9),
        )],
    );
    w.mark("s-sum", &p);
    w.decide(
        "s-sum",
        "stay-or-move",
        "Wir bleiben noch ein Jahr in der Wohnung.",
        1,
    )
    .unwrap();
    let s = decision_summary(&w.data).unwrap();
    assert_eq!(s.areas.len(), 1);
    assert_eq!(
        (
            s.areas[0].area.as_str(),
            s.areas[0].current,
            s.areas[0].proposed
        ),
        ("wohnen", 1, 0)
    );
    assert_eq!(s.areas[0].newest.as_deref(), Some("2026-12-18"));
    let t = s.render_text();
    assert!(
        t.contains("  wohnen: 1 current, 0 proposed, newest 2026-12-18"),
        "{t}"
    );
    assert!(!t.contains("Wir bleiben"), "no record without an area: {t}");
}

/// Item 7: a session sets up a project itself, in the same note as its
/// first decisions, and the person hears of it.
#[test]
fn a_note_sets_up_a_project_and_the_person_hears_of_it() {
    let w = World::new();
    let p = w.transcript(
        "s-new",
        &[typed(
            "Wir planen den Umzug nach Musterhausen im Sommer.",
            &day(18, 9),
        )],
    );
    w.mark("s-new", &p);
    let area = "projects/move-musterhausen";
    // The move came up in earlier sessions: those records are the evidence.
    let ev = earlier(&w, "the move");
    let out = w
        .note_by(
            json!({"session": "s-new", "stamp": w.stamp("s-new"),
                "new_projects": [{"slug": "move-musterhausen", "title": "Move to Musterhausen", "goal": "Move by summer.", "where": ["wohnen/umzug"], "evidence": ev}],
                "resolutions": [{"area": area, "kind": "decision", "topic": "move-date", "text": "Moves in summer.", "quote": "Wir planen den Umzug nach Musterhausen im Sommer.", "position": 1}],
                "log": [{"area": area, "done": "Set up the move."}]}),
            By::Unattended,
        )
        .unwrap();
    assert!(
        out.render_text().contains(
            "Tell the person in one line: set up project Move to Musterhausen (move-musterhausen)."
        ),
        "{}",
        out.render_text()
    );
    let ps = read_projects(&w.data).unwrap();
    assert_eq!(ps[0].created_by.as_deref(), Some("unattended"));
    assert_eq!(ps[0].session.as_deref(), Some("s-new"));
    assert_eq!(ps[0].since, NOW);
    assert_eq!(
        w.records()
            .iter()
            .find(|r| r.topic == "move-date")
            .unwrap()
            .area,
        area
    );
    // An unknown project without the declaration: refused with the hint.
    let e = w
        .note(json!({"session": "s-new", "stamp": w.stamp("s-new"), "log": [{"area": "projects/boat", "done": "x"}]}))
        .unwrap_err()
        .to_string();
    assert!(e.contains("records of an earlier session to cite"), "{e}");
    // The person hears: the digest's heading, the "new" mark until read.
    let cfg = w.cfg();
    let opts = europenny_intake::DigestOptions {
        since: europenny_intake::Since::Last,
        as_of: chrono::NaiveDate::from_ymd_opt(2026, 12, 19).unwrap(),
    };
    let g = europenny_intake::digest(&cfg, &opts, None).unwrap();
    let text = g.render_text();
    assert!(
        text.contains(&format!("new projects (1):\n  - set up project Move to Musterhausen (move-musterhausen): Move by summer. - by an unattended run, session s-new; from {} of earlier sessions", ev.join(", "))),
        "{text}"
    );
    let l = list_projects(&w.data, false).unwrap();
    assert_eq!(l.new, ["move-musterhausen"]);
    assert!(
        l.render_text()
            .contains("[new: not yet in a digest the person read]")
    );
    europenny_intake::mark_read(&cfg, &g.read_until).unwrap();
    assert!(list_projects(&w.data, false).unwrap().new.is_empty());
    let g2 = europenny_intake::digest(&cfg, &opts, None).unwrap();
    assert!(g2.events.is_empty());
    // Sprawl: a near title, a near slug, a path inside: refused with the
    // projects it resembles, nothing created; accepted with distinct_from.
    for v in [
        json!({"action": "create", "slug": "relocation", "title": "move to musterhausen!", "goal": "x"}),
        json!({"action": "create", "slug": "move-musterhasen", "title": "Something", "goal": "x"}),
        json!({"action": "create", "slug": "boxes", "title": "Boxes", "goal": "x", "where": ["wohnen/umzug"]}),
    ] {
        let e = set(&w, v.clone()).unwrap_err().to_string();
        assert!(
            e.contains("nothing was created")
                && e.contains("move-musterhausen")
                && e.contains("distinct_from"),
            "{v}: {e}"
        );
        let mut v = v;
        let all: Vec<String> = read_projects(&w.data)
            .unwrap()
            .into_iter()
            .map(|p| p.slug)
            .collect();
        v["distinct_from"] = json!(all);
        assert_eq!(set(&w, v).unwrap().what, "created");
    }
    assert_eq!(read_projects(&w.data).unwrap().len(), 4);
    // Unattended: may fill an empty field, may not replace one, may not
    // park, finish or reopen.
    let un = |v: serde_json::Value| {
        set_project(
            &w.data,
            &serde_json::from_value(v).unwrap(),
            NOW,
            By::Unattended,
        )
    };
    let e = un(json!({"action": "change", "slug": "move-musterhausen", "goal": "Move by August."}))
        .unwrap_err()
        .to_string();
    assert!(e.contains("replaces nothing"), "{e}");
    un(json!({"action": "change", "slug": "relocation", "where": ["wohnen/umzug-neu"]})).unwrap();
    let e = un(json!({"action": "change", "slug": "move-musterhausen", "state": "done"}))
        .unwrap_err()
        .to_string();
    assert!(e.contains("the person's call"), "{e}");
    // Undo by the person: done, "not a project"; nothing deleted.
    let out = set(
        &w,
        json!({"action": "change", "slug": "boxes", "state": "done", "reason": "not a project"}),
    )
    .unwrap();
    assert_eq!(
        out.project.unwrap().end_reason.as_deref(),
        Some("not a project")
    );
    assert_eq!(read_projects(&w.data).unwrap().len(), 4);
    assert!(
        list_projects(&w.data, false)
            .unwrap()
            .projects
            .iter()
            .all(|p| p.slug != "boxes")
    );
    assert_eq!(w.records().len(), 1);
    // Pure decisions on the names.
    assert!(alike("Move to Musterhausen", "move-to-musterhasen"));
    assert!(!alike("car", "boat"));
    assert!(
        resembling(
            "x",
            "Other",
            &["/a/b".into()],
            &read_projects(&w.data).unwrap(),
            "/d"
        )
        .blocking
        .is_empty()
    );
}

// ------------------------------------------------------------- fourth round

fn digest_now(w: &World) -> europenny_intake::Digest {
    let opts = europenny_intake::DigestOptions {
        since: europenny_intake::Since::Last,
        as_of: chrono::NaiveDate::from_ymd_opt(2026, 12, 19).unwrap(),
    };
    europenny_intake::digest(&w.cfg(), &opts, None).unwrap()
}

fn registry(w: &World) -> String {
    std::fs::read_to_string(w.data.join(PROJECTS_FILE)).unwrap()
}

/// Item 1: notes prepared from the same digest, each waiting for the lock:
/// each decides on what the one before stored. A message that got a record
/// is refused to the next, under another topic too; one without a record is
/// added. The queue never moves back.
#[test]
fn notes_from_one_digest_race_for_the_lock() {
    let w = World::new();
    let p = w.transcript(
        "s-race",
        &[
            typed("Wir behalten den Stellplatz.", &day(18, 9)),
            typed("Und die Kellerbox geben wir zurueck.", &day(18, 10)),
        ],
    );
    w.mark("s-race", &p);
    let stamp = w.stamp("s-race");
    let draft = |topic: &str, quote: &str, position: usize| -> NoteDraft {
        serde_json::from_value(json!({"session": "s-race", "stamp": stamp, "resolutions": [
            {"area": "wohnen", "kind": "decision", "topic": topic, "text": "x", "quote": quote, "position": position}]}))
        .unwrap()
    };
    let a = draft("parking", "Wir behalten den Stellplatz.", 1);
    let same = draft("parking-space", "Wir behalten den Stellplatz.", 1);
    let b = draft("cellar", "Und die Kellerbox geben wir zurueck.", 2);
    // All wait for the lock this test holds, then go one after the other.
    let held = JournalLock::acquire(&w.data).unwrap();
    let outcomes: Vec<Result<NoteOutcome, SessionError>> = std::thread::scope(|s| {
        let hs: Vec<_> = [a, same, b]
            .into_iter()
            .map(|d| {
                let cfg = w.cfg();
                s.spawn(move || note_session(&cfg, &d, NOW, By::Full))
            })
            .collect();
        std::thread::sleep(std::time::Duration::from_millis(400));
        drop(held);
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let ok: Vec<&NoteOutcome> = outcomes.iter().filter_map(|o| o.as_ref().ok()).collect();
    let refused: Vec<String> = outcomes
        .iter()
        .filter_map(|o| o.as_ref().err().map(|e| e.to_string()))
        .collect();
    assert_eq!((ok.len(), refused.len()), (2, 1), "{refused:?}");
    assert!(refused[0].contains("it has a record"), "{refused:?}");
    // Each message stored once, the queue at the stamp.
    let blocks = note_file(&w, "s-race");
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0].to_position, Some(2));
    let at: Vec<usize> = w.records().iter().map(|r| r.position).collect();
    assert!(
        at.len() == 2 && at.contains(&1) && at.contains(&2),
        "{at:?}"
    );
    let e = queue_view(&w.data).unwrap().find("s-race").unwrap().clone();
    let (bound, _) = parse_stamp(&stamp).unwrap();
    assert_eq!((e.read_bytes, e.read_position), (Some(bound), Some(2)));
    // An older stamp never moves the session back.
    append(&p, &(typed("Und das Fahrrad auch.", &day(18, 11)) + "\n"));
    let newer = w.stamp("s-race");
    w.note(json!({"session": "s-race", "stamp": newer, "resolutions": [
        {"area": "wohnen", "kind": "decision", "topic": "bike", "text": "x", "quote": "Und das Fahrrad auch.", "position": 3}]}))
        .unwrap();
    let e2 = w
        .note(json!({"session": "s-race", "stamp": stamp, "nothing": true}))
        .unwrap_err()
        .to_string();
    assert!(e2.contains("never moves the session back"), "{e2}");
    let q = queue_view(&w.data).unwrap().find("s-race").unwrap().clone();
    assert_eq!(q.read_position, Some(3));
    assert!(q.read_bytes.unwrap() > bound);
    // The same part as noted, with nothing: stores nothing at all.
    let out = w
        .note(json!({"session": "s-race", "stamp": newer, "nothing": true}))
        .unwrap();
    assert!(out.written.is_empty() && out.warnings[0].contains("noted already"));
    assert_eq!(note_file(&w, "s-race").len(), 3);
}

/// A chat that has ended keeps its digest: what a note of `nothing` missed
/// is added from that digest, message by message; sent again it changes
/// nothing.
#[test]
fn a_missed_statement_is_added_from_the_same_digest() {
    let w = World::new();
    let p = w.transcript(
        "s-end",
        &[
            typed("Ich bin 172 cm gross.", &day(18, 9)),
            typed("Wir behalten den Stellplatz.", &day(18, 10)),
        ],
    );
    w.mark("s-end", &p);
    let stamp = w.stamp("s-end");
    w.note(json!({"session": "s-end", "stamp": stamp, "nothing": true}))
        .unwrap();
    let add = |topic: &str, quote: &str, position: usize, by: By| {
        w.note_by(
            json!({"session": "s-end", "stamp": stamp, "resolutions": [
                {"area": "general", "kind": "fact", "topic": topic, "text": "Said in passing.", "quote": quote, "position": position}],
                "log": [{"area": "general", "done": format!("Added {topic}.")}]}),
            by,
        )
    };
    let height = |topic: &str, by: By| add(topic, "Ich bin 172 cm gross.", 1, by);
    let e = height("height", By::Unattended).unwrap_err().to_string();
    assert!(e.contains("message 1 was noted before"), "{e}");
    assert!(w.records().is_empty());
    assert_eq!(height("height", By::Full).unwrap().changes.len(), 1);
    let once = w.records();
    assert_eq!(height("height", By::Full).unwrap().changes.len(), 0);
    assert_eq!(w.records(), once);
    let e = height("body-size", By::Full).unwrap_err().to_string();
    assert!(e.contains("it has a record"), "{e}");
    add("parking", "Wir behalten den Stellplatz.", 2, By::Full).unwrap();
    assert_eq!(w.records().len(), 2);
    let adds: Vec<Vec<usize>> = note_file(&w, "s-end")
        .into_iter()
        .map(|b| b.adds_earlier)
        .collect();
    assert_eq!(adds, [vec![], vec![1], vec![2]]);
    let log = std::fs::read_to_string(w.data.join("_europenny/sessions/logs/general.md")).unwrap();
    for line in ["Added height.", "Added parking."] {
        assert_eq!(log.matches(line).count(), 1, "{log}");
    }
}

/// A decision an earlier note missed: in the full profile a normal note
/// adds its record, also with no new typed message since and from the same
/// digest, and leaves every other record, mark and log line alone; a
/// message that has a record is refused, and the unattended profile keeps
/// the refusal.
#[test]
fn a_note_adds_a_missed_decision_of_an_earlier_message() {
    let w = World::new();
    let p = w.transcript(
        "s-miss",
        &[
            typed("Wir behalten den Stellplatz.", &day(18, 9)),
            typed(
                "Die Kellerbox geben wir zum Monatsende zurueck.",
                &day(18, 10),
            ),
            typed("Das Fahrrad bleibt im Hof stehen.", &day(18, 11)),
            typed("Den Wagen lassen wir im Fruehjahr pruefen.", &day(18, 12)),
        ],
    );
    w.mark("s-miss", &p);
    let stamp = w.stamp("s-miss");
    let first = w
        .note(json!({"session": "s-miss", "stamp": stamp, "resolutions": [
            {"area": "wohnen", "kind": "decision", "topic": "parking", "text": "Keeps the parking space.", "quote": "Wir behalten den Stellplatz.", "position": 1},
            {"area": "auto", "kind": "decision", "topic": "inspection", "text": "Inspection in spring.", "quote": "Den Wagen lassen wir im Fruehjahr pruefen.", "position": 4}],
            "log": [{"area": "wohnen", "done": "Sorted the parking space."},
                    {"area": "auto", "done": "Planned the inspection."}]}))
        .unwrap();
    assert_eq!(first.changes.len(), 2);
    let read = |w: &World| {
        let e = queue_view(&w.data).unwrap().find("s-miss").unwrap().clone();
        (e.read_bytes, e.read_position, e.state)
    };
    let mark_before = read(&w);
    assert_eq!(mark_before.1, Some(4));
    let log = |area: &str| {
        std::fs::read_to_string(w.data.join(format!("_europenny/sessions/logs/{area}.md"))).unwrap()
    };
    let auto_before = log("auto");
    // The session goes on without a typed message (an answer of the
    // assistant): a later digest has a newer stamp.
    append(&p, &(reply("Notiert.", &day(18, 12), None) + "\n"));
    let later = w.stamp("s-miss");
    assert_ne!(later, stamp);
    // The unattended profile keeps the refusal, with no hint to re-read.
    let missed = |by: By| {
        w.note_by(
            json!({"session": "s-miss", "stamp": later, "resolutions": [
                {"area": "wohnen", "kind": "decision", "topic": "cellar", "text": "Returns the cellar box.", "quote": "Die Kellerbox geben wir zum Monatsende zurueck.", "position": 2}],
                "log": [{"area": "wohnen", "done": "Added the cellar decision."}]}),
            by,
        )
    };
    let e = missed(By::Unattended).unwrap_err().to_string();
    assert!(e.contains("message 2 was noted before"), "{e}");
    assert!(
        !e.contains("reread") && !e.contains("it has a record"),
        "{e}"
    );
    // The full profile adds it, with no new message since the last note.
    let out = missed(By::Full).unwrap();
    assert_eq!(out.changes.len(), 1, "{:?}", out.changes);
    assert_eq!(out.changes[0].what, "recorded");
    let rs = w.records();
    assert_eq!(rs.len(), 3);
    let added = rs.iter().find(|r| r.topic == "cellar").unwrap();
    assert_eq!((added.position, added.state), (2, RecordState::Current));
    assert!(
        rs.iter()
            .all(|r| !r.not_in_latest_note && r.state == RecordState::Current)
    );
    // The read mark stays; the earlier block stays; the new one says what
    // it adds.
    let mark = read(&w);
    assert_eq!(mark.1, mark_before.1);
    assert!(mark.0 >= mark_before.0, "{mark:?} {mark_before:?}");
    let blocks = note_file(&w, "s-miss");
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0].resolutions.len(), 2);
    assert_eq!(
        (blocks[1].after_position, blocks[1].to_position),
        (4, Some(4))
    );
    assert_eq!(blocks[1].adds_earlier, [2]);
    assert!(!blocks[1].reread);
    // The area log gains the line; the other area's log is untouched.
    let wohnen = log("wohnen");
    assert!(
        wohnen.contains("Sorted the parking space.")
            && wohnen.contains("Added the cellar decision.")
            && wohnen.contains("no new message, adds earlier message 2")
            && wohnen.contains(&added.id),
        "{wohnen}"
    );
    assert_eq!(log("auto"), auto_before);
    // The same note sent again finds its own block: nothing twice.
    missed(By::Full).unwrap();
    assert_eq!(note_file(&w, "s-miss").len(), 2);
    assert_eq!(w.records().len(), 3);
    // A message that has a record is refused, under another topic too.
    let e = w
        .note(json!({"session": "s-miss", "stamp": later, "resolutions": [
            {"area": "wohnen", "kind": "decision", "topic": "cellar-box", "text": "x", "quote": "Die Kellerbox geben wir zum Monatsende zurueck.", "position": 2}]}))
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("message 2 was noted before") && e.contains("it has a record"),
        "{e}"
    );
    // With a new message, a note covers it and adds an earlier one too;
    // the quote rules hold for the earlier one as for any.
    append(
        &p,
        &(typed("Die Garage kuendigen wir nicht.", &day(18, 13)) + "\n"),
    );
    let newer = w.stamp("s-miss");
    let e = w
        .note(json!({"session": "s-miss", "stamp": newer, "resolutions": [
            {"area": "wohnen", "kind": "decision", "topic": "bike", "text": "x", "quote": "Das Fahrrad bleibt", "position": 3}]}))
        .unwrap_err()
        .to_string();
    assert!(e.contains("resolution 1"), "{e}");
    let out = w
        .note(json!({"session": "s-miss", "stamp": newer, "resolutions": [
            {"area": "wohnen", "kind": "decision", "topic": "bike", "text": "Bike stays in the yard.", "quote": "Das Fahrrad bleibt im Hof stehen.", "position": 3},
            {"area": "wohnen", "kind": "decision", "topic": "garage", "text": "Keeps the garage.", "quote": "Die Garage kuendigen wir nicht.", "position": 5}]}))
        .unwrap();
    assert_eq!(out.changes.len(), 2, "{:?}", out.changes);
    let blocks = note_file(&w, "s-miss");
    assert_eq!(blocks.len(), 3);
    assert_eq!(
        (blocks[2].after_position, blocks[2].to_position),
        (4, Some(5))
    );
    assert_eq!(blocks[2].adds_earlier, [3]);
    assert_eq!(read(&w).1, Some(5));
    assert_eq!(w.records().len(), 5);
}

/// Four typed messages, the first note recording message 4 in `auto`; the
/// transcript and the note's stamp.
fn four_noted(w: &World, session: &str) -> (PathBuf, String) {
    let p = w.transcript(
        session,
        &[
            typed("Wir behalten den Stellplatz.", &day(18, 9)),
            typed(
                "Die Kellerbox geben wir zum Monatsende zurueck.",
                &day(18, 10),
            ),
            typed("Das Fahrrad bleibt im Hof stehen.", &day(18, 11)),
            typed("Den Wagen lassen wir im Fruehjahr pruefen.", &day(18, 12)),
        ],
    );
    w.mark(session, &p);
    let stamp = w.stamp(session);
    w.note(json!({"session": session, "stamp": stamp, "resolutions": [
        {"area": "auto", "kind": "decision", "topic": "inspection", "text": "Inspection in spring.", "quote": "Den Wagen lassen wir im Fruehjahr pruefen.", "position": 4}]}))
        .unwrap();
    (p, stamp)
}

/// How often `id` is listed in the blocks of `session`'s note.
fn listed(w: &World, session: &str, id: &str) -> usize {
    note_file(w, session)
        .iter()
        .flat_map(|b| b.resolutions.iter())
        .filter(|r| r.id == id)
        .count()
}

/// A forward note whose area logs failed, sent again corrected with an
/// addition for an earlier message, replaces its own block: message 5 is
/// covered once.
#[test]
fn a_corrected_resend_with_an_addition_replaces_its_block() {
    let w = World::new();
    let (p, _) = four_noted(&w, "s-fix");
    append(
        &p,
        &(typed("Die Garage kuendigen wir nicht.", &day(18, 13)) + "\n"),
    );
    let s2 = w.stamp("s-fix");
    let garage = json!({"area": "wohnen", "kind": "decision", "topic": "garage", "text": "Keeps the garage.", "quote": "Die Garage kuendigen wir nicht.", "position": 5});
    // The wohnen log is blocked by a folder of its name: the logs stage fails.
    let blocker = w.data.join("_europenny/sessions/logs/wohnen.md");
    std::fs::create_dir_all(&blocker).unwrap();
    let e = w
        .note(json!({"session": "s-fix", "stamp": s2, "resolutions": [garage.clone()]}))
        .unwrap_err()
        .to_string();
    assert!(e.contains("not stored: the area logs, the queue"), "{e}");
    std::fs::remove_dir(&blocker).unwrap();
    // Sent again, corrected: it also adds the missed message 3.
    w.note(json!({"session": "s-fix", "stamp": s2, "resolutions": [garage,
        {"area": "wohnen", "kind": "decision", "topic": "bike", "text": "Bike stays in the yard.", "quote": "Das Fahrrad bleibt im Hof stehen.", "position": 3}]}))
        .unwrap();
    let blocks = note_file(&w, "s-fix");
    assert_eq!(blocks.len(), 2, "{blocks:?}");
    assert_eq!(
        (blocks[1].after_position, blocks[1].to_position),
        (4, Some(5))
    );
    assert_eq!(blocks[1].adds_earlier, [3]);
    let rs = w.records();
    assert_eq!(rs.len(), 3);
    let garage_id = &rs.iter().find(|r| r.topic == "garage").unwrap().id;
    assert_eq!(listed(&w, "s-fix", garage_id), 1);
    let log = std::fs::read_to_string(&blocker).unwrap();
    assert_eq!(log.matches(garage_id.as_str()).count(), 1, "{log}");
}

/// The earlier messages a block names are those it got a record for: a
/// statement already recorded in another session (a fork) adds nothing,
/// and a note that repeats its own addition and adds another replaces its
/// block, so each record is listed once.
#[test]
fn a_block_names_only_the_earlier_messages_it_got_a_record_for() {
    let w = World::new();
    // A fork: message 1 is recorded in the original session.
    let line = typed(
        "Wir verlaengern den Leasingvertrag um ein Jahr.",
        &day(10, 9),
    );
    let a = w.transcript("s-orig", std::slice::from_ref(&line));
    let b = w.transcript(
        "s-fork",
        &[
            line.clone(),
            typed("Wir behalten den Stellplatz.", &day(12, 9)),
        ],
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
    w.decide("s-fork", "parking", "Wir behalten den Stellplatz.", 2)
        .unwrap();
    append(&b, &(reply("Notiert.", &day(12, 10), None) + "\n"));
    let out = w
        .note(json!({"session": "s-fork", "stamp": w.stamp("s-fork"), "resolutions": [
            {"area": "auto", "kind": "decision", "topic": "lease-term", "text": "Extends the lease.", "quote": "Wir verlaengern den Leasingvertrag um ein Jahr.", "position": 1}]}))
        .unwrap();
    assert!(out.not_added[0].contains("also in this session"), "{out:?}");
    let blocks = note_file(&w, "s-fork");
    let last = blocks.last().unwrap();
    assert!(last.adds_earlier.is_empty(), "{last:?}");
    assert!(last.resolutions.is_empty(), "{last:?}");
    assert_eq!(w.records().len(), 2);

    // Its own addition repeated, with another: one block, each record once.
    let (p, _) = four_noted(&w, "s-again");
    append(&p, &(reply("Notiert.", &day(18, 13), None) + "\n"));
    let s2 = w.stamp("s-again");
    let bike = json!({"area": "wohnen", "kind": "decision", "topic": "bike", "text": "Bike stays in the yard.", "quote": "Das Fahrrad bleibt im Hof stehen.", "position": 3});
    w.note(json!({"session": "s-again", "stamp": s2, "resolutions": [bike.clone()]}))
        .unwrap();
    w.note(json!({"session": "s-again", "stamp": s2, "resolutions": [bike,
        {"area": "wohnen", "kind": "decision", "topic": "cellar", "text": "Returns the cellar box.", "quote": "Die Kellerbox geben wir zum Monatsende zurueck.", "position": 2}]}))
        .unwrap();
    let blocks = note_file(&w, "s-again");
    assert_eq!(blocks.len(), 2, "{blocks:?}");
    assert_eq!(blocks[1].adds_earlier, [2, 3]);
    let rs = w.records();
    let bike_id = &rs
        .iter()
        .find(|r| r.session == "s-again" && r.topic == "bike")
        .unwrap()
        .id;
    assert_eq!(listed(&w, "s-again", bike_id), 1);
    let log = std::fs::read_to_string(w.data.join("_europenny/sessions/logs/wohnen.md")).unwrap();
    assert_eq!(log.matches(bike_id.as_str()).count(), 1, "{log}");
}

/// Item 2: creating and changing are distinct; a change answers with old
/// and new and the tell line, keeps them in the history and the run log,
/// and the digest lists it. An unattended run fills an empty field and
/// replaces none.
#[test]
fn creating_and_changing_a_project_are_distinct() {
    let w = World::new();
    set(
        &w,
        json!({"action": "create", "slug": "car-purchase", "title": "Next car", "goal": "Choose the next car."}),
    )
    .unwrap();
    let e = set(
        &w,
        json!({"action": "create", "slug": "car-purchase", "title": "Other", "goal": "Other."}),
    )
    .unwrap_err()
    .to_string();
    assert!(
        e.contains("exists already: car-purchase [active] Next car: Choose the next car.")
            && e.contains("send action change"),
        "{e}"
    );
    assert!(registry(&w).contains("- title: \"Next car\""));
    let e = set(
        &w,
        json!({"action": "change", "slug": "boat", "goal": "Sail."}),
    )
    .unwrap_err()
    .to_string();
    assert!(
        e.contains("no project boat to change") && e.contains("action create"),
        "{e}"
    );
    assert!(!registry(&w).contains("## boat"));
    // An unattended run: fills the empty where, replaces nothing.
    let e = set_by(
        &w,
        json!({"action": "change", "slug": "car-purchase", "goal": "Buy an estate.", "session": "s-night"}),
        By::Unattended,
    )
    .unwrap_err()
    .to_string();
    assert!(
        e.contains("replaces nothing") && e.contains("what the person stated wins"),
        "{e}"
    );
    assert!(registry(&w).contains("- goal: \"Choose the next car.\""));
    let out = set_by(
        &w,
        json!({"action": "change", "slug": "car-purchase", "where": ["auto/next"], "session": "s-night"}),
        By::Unattended,
    )
    .unwrap();
    assert_eq!(out.what, "changed");
    let e = set_by(
        &w,
        json!({"action": "change", "slug": "car-purchase", "where": ["auto/other"]}),
        By::Unattended,
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("the where of car-purchase has a value"), "{e}");
    for state in ["parked", "done"] {
        let e = set_by(
            &w,
            json!({"action": "change", "slug": "car-purchase", "state": state}),
            By::Unattended,
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("the person's call"), "{state}: {e}");
    }
    // The person's session replaces the goal: old and new, the tell line.
    let out = set(
        &w,
        json!({"action": "change", "slug": "car-purchase", "goal": "Buy an estate by March.", "session": "s-day"}),
    )
    .unwrap();
    let text = out.render_text();
    assert!(
        text.contains("goal \"Choose the next car.\" -> \"Buy an estate by March.\"")
            && text.trim_end().ends_with(
                "Tell the person in one line: changed project Next car (car-purchase): goal \"Choose the next car.\" -> \"Buy an estate by March.\"."
            ),
        "{text}"
    );
    let reg = registry(&w);
    assert!(
        reg.contains("\"by\":\"unattended\",\"field\":\"where\",\"new\":\"auto/next\",\"old\":\"\",\"session\":\"s-night\"")
            && reg.contains("\"by\":\"full\",\"field\":\"goal\",\"new\":\"Buy an estate by March.\",\"old\":\"Choose the next car.\",\"session\":\"s-day\""),
        "{reg}"
    );
    // Reopening is the person's too.
    set(
        &w,
        json!({"action": "change", "slug": "car-purchase", "state": "parked"}),
    )
    .unwrap();
    let e = set_by(
        &w,
        json!({"action": "change", "slug": "car-purchase", "state": "active"}),
        By::Unattended,
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("the person's call"), "{e}");
    // The digest: changed projects with field, old, new, who and session.
    let g = digest_now(&w);
    let text = g.render_text();
    assert!(
        text.contains("changed projects (3):")
            && text.contains("Next car (car-purchase): where \"\" -> \"auto/next\" - changed by an unattended run, session s-night")
            && text.contains("goal \"Choose the next car.\" -> \"Buy an estate by March.\" - changed by an attended run, session s-day"),
        "{text}"
    );
    // On the card the history is in the JSON only.
    let card = project_card(&w.data, "car-purchase").unwrap();
    assert!(card.project.history.iter().any(|c| c.field == "goal"));
    assert!(!card.render_text().contains("changed 2026"));
}

/// Items 3 and 4: `where` refusals reach the tool; an equal path refuses,
/// a nested one is a note; the year rule both ways.
#[test]
fn paths_and_names_decide_what_a_new_project_resembles() {
    let w = World::new();
    let data = w.data.to_string_lossy().into_owned();
    for bad in ["/", "C:/Users/anna", data.as_str()] {
        let e = set(
            &w,
            json!({"action": "create", "slug": "wide", "title": "Wide", "goal": "x", "where": [bad]}),
        )
        .unwrap_err()
        .to_string();
        assert!(
            e.contains("never one that holds everything else"),
            "{bad}: {e}"
        );
    }
    assert!(!w.data.join(PROJECTS_FILE).exists());
    set(
        &w,
        json!({"action": "create", "slug": "steuer-2026", "title": "Steuer 2026", "goal": "File the 2026 return.", "where": ["steuer/2026"]}),
    )
    .unwrap();
    set(
        &w,
        json!({"action": "create", "slug": "gartenhaus", "title": "Gartenhaus", "goal": "Build the garden house."}),
    )
    .unwrap();
    // Another year: a different undertaking, with a note.
    let out = set(
        &w,
        json!({"action": "create", "slug": "steuer-2027", "title": "Steuer 2027", "goal": "File the 2027 return."}),
    )
    .unwrap();
    assert_eq!(out.what, "created");
    assert!(
        out.render_text()
            .contains("note: steuer-2026 (Steuer 2026) has the same name with another number"),
        "{}",
        out.render_text()
    );
    // One with a number against one without: alike.
    let e = set(
        &w,
        json!({"action": "create", "slug": "gartenhaus-2027", "title": "Gartenhaus 2027", "goal": "x"}),
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("resembles gartenhaus"), "{e}");
    // A path inside another's folder: a note; the same path: refused.
    let out = set(
        &w,
        json!({"action": "create", "slug": "belege", "title": "Belege", "goal": "Collect receipts.", "where": ["steuer/2026/belege"]}),
    )
    .unwrap();
    assert!(
        out.notes
            .iter()
            .any(|n| n.contains("lies inside the folder of steuer-2026")),
        "{:?}",
        out.notes
    );
    let e = set(
        &w,
        json!({"action": "create", "slug": "receipts", "title": "Receipts", "goal": "x", "where": ["steuer/2026"]}),
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("is theirs too"), "{e}");
    let ps = read_projects(&w.data).unwrap();
    assert_eq!(ps.len(), 4);
    assert_eq!(
        cwd_projects(&ps, &format!("{data}/steuer/2026/belege/scan"), &data),
        ["belege"]
    );
}

/// Item 5: `distinct_from` is stored with who sent it and shown in the
/// digest and on the card; an unattended run cannot use it; a project the
/// person closed as "not a project" is never set up again without them.
#[test]
fn distinct_from_is_stored_shown_and_the_persons() {
    let w = World::new();
    set(
        &w,
        json!({"action": "create", "slug": "garden", "title": "Garden", "goal": "Plant the garden."}),
    )
    .unwrap();
    // Unattended: distinct_from is not taken; nothing is set up.
    let out = set_by(
        &w,
        json!({"action": "create", "slug": "gardens", "title": "Gardens", "goal": "x", "distinct_from": ["garden"], "session": "s-night"}),
        By::Unattended,
    )
    .unwrap();
    assert_eq!(out.what, "not_created");
    let why = out.why.unwrap();
    assert!(
        why.contains("resembles garden") && why.contains("note into projects/garden"),
        "{why}"
    );
    assert!(!registry(&w).contains("## gardens"));
    // Attended: stored with who and shown.
    set(
        &w,
        json!({"action": "create", "slug": "gardens", "title": "Gardens", "goal": "The allotment.", "distinct_from": ["garden"], "session": "s-day"}),
    )
    .unwrap();
    let reg = registry(&w);
    assert!(
        reg.contains(
            "- distinct_from: [{\"at\":\"2026-12-18T10:00:00.000Z\",\"by\":\"full\",\"session\":\"s-day\",\"slug\":\"garden\"}]"
        ),
        "{reg}"
    );
    let card = project_card(&w.data, "gardens").unwrap();
    let d = &card.project.distinct_from[0];
    assert_eq!((d.slug.as_str(), d.by.as_str()), ("garden", "full"));
    assert_eq!(d.session.as_deref(), Some("s-day"));
    let text = digest_now(&w).render_text();
    assert!(
        text.contains("set up project Gardens (gardens): The allotment. - by an attended run, session s-day; from d-")
            && text.contains("of earlier sessions; distinct from garden (stated by an attended run)"),
        "{text}"
    );
    // "not a project": the person closes one; a look-alike is refused
    // with that reason, then accepted with distinct_from; unattended never.
    set(
        &w,
        json!({"action": "create", "slug": "fitness", "title": "Fitness", "goal": "Train."}),
    )
    .unwrap();
    set(
        &w,
        json!({"action": "change", "slug": "fitness", "state": "done", "reason": "not a project"}),
    )
    .unwrap();
    assert!(registry(&w).contains("## fitness"), "nothing deleted");
    let new = json!({"action": "create", "slug": "fitness-plan", "title": "Fitness", "goal": "Train weekly."});
    let e = set(&w, new.clone()).unwrap_err().to_string();
    assert!(
        e.contains("the person closed it as not a project") && e.contains("distinct_from"),
        "{e}"
    );
    let out = set_by(&w, new.clone(), By::Unattended).unwrap();
    assert_eq!(out.what, "not_created");
    let mut v = new;
    v["distinct_from"] = json!(["fitness"]);
    assert_eq!(set(&w, v).unwrap().what, "created");
}

/// The second-session rule: what comes up in one session only is noted in
/// its area and set up as nothing; a direct call citing one session's
/// records sets up nothing, whatever session it names; a note of another
/// session citing a record sets it up, in an unattended run too; the
/// records stay where they are and the card shows them; a resend is done
/// already; a project's record is no evidence; the person's words
/// count in an attended run only; a quote that fails sets up nothing and is
/// no error. No brake and no candidates file remain.
#[test]
fn a_project_is_set_up_when_it_comes_up_in_another_session() {
    let w = World::new();
    let p = w.transcript(
        "s-one",
        &[typed(
            "Wir bauen naechstes Jahr ein Gartenhaus.",
            &day(17, 9),
        )],
    );
    w.mark("s-one", &p);
    let area = "projects/shed";
    let out = w
        .note(json!({"session": "s-one", "stamp": w.stamp("s-one"),
            "new_projects": [{"slug": "shed", "title": "Garden shed", "goal": "Build a shed next year.", "area": "wohnen"}],
            "resolutions": [{"area": area, "kind": "decision", "topic": "build-year", "text": "Builds next year.", "quote": "Wir bauen naechstes Jahr ein Gartenhaus.", "position": 1}],
            "log": [{"area": area, "done": "Talked about the shed."}]}))
        .unwrap();
    // A first sighting: nothing set up, no error, noted in the role's area.
    assert!(out.created_projects.is_empty());
    assert_eq!(
        out.not_created,
        [
            "shed is not set up (no evidence: it came up in this session only, and the person did not say it is a project): noted in wohnen; it becomes a project when it comes up in another session"
        ]
    );
    assert!(!w.data.join(PROJECTS_FILE).exists());
    let r = w.records()[0].clone();
    assert_eq!(
        (r.area.as_str(), r.topic.as_str()),
        ("wohnen", "shed-build-year")
    );
    let log = std::fs::read_to_string(w.data.join("_europenny/sessions/logs/wohnen.md")).unwrap();
    assert!(
        log.contains("- done: [shed] Talked about the shed.\n"),
        "{log}"
    );
    // An area that is no role is refused with the list.
    let e = w
        .note(json!({"session": "s-one", "stamp": w.stamp("s-one"), "nothing": true,
            "new_projects": [{"slug": "pond", "title": "Pond", "goal": "x", "area": "projects/shed"}]}))
        .unwrap_err()
        .to_string();
    assert!(e.contains("is not a role's area"), "{e}");
    // A direct call needs records of two sessions, by the session the tool
    // stamped on them: with no session named, with another session named
    // (the record was written a call earlier by s-one), nothing is set up.
    for session in [None, Some("s-other")] {
        let mut v = json!({"action": "create", "slug": "shed", "title": "Garden shed", "goal": "x", "evidence": [r.id]});
        if let Some(s) = session {
            v["session"] = json!(s);
        }
        let out = set_raw(&w, v, By::Full).unwrap();
        assert_eq!(out.what, "not_created");
        assert!(
            out.render_text()
                .contains("the records cited are of one session only"),
            "{}",
            out.render_text()
        );
    }
    assert!(!w.data.join(PROJECTS_FILE).exists());
    // Another session's note, unattended: one record of s-one is enough,
    // its own records being the second sighting. Nothing moves.
    let p2 = w.transcript(
        "s-two",
        &[typed("Das Gartenhaus soll aus Holz sein.", &day(18, 9))],
    );
    w.mark("s-two", &p2);
    let two = json!({"session": "s-two", "stamp": w.stamp("s-two"),
        "new_projects": [{"slug": "shed", "title": "Garden shed", "goal": "Build a shed next year.", "evidence": [r.id]}],
        "resolutions": [{"area": area, "kind": "decision", "topic": "material", "text": "Wood.", "quote": "Das Gartenhaus soll aus Holz sein.", "position": 1}]});
    let out = w.note_by(two, By::Unattended).unwrap();
    assert!(
        out.render_text()
            .contains("Tell the person in one line: set up project Garden shed (shed)."),
        "{}",
        out.render_text()
    );
    let before = w.records();
    assert_eq!(before.iter().find(|x| x.id == r.id).unwrap(), &r);
    assert_eq!(note_file(&w, "s-one")[0].log[0].area, "wohnen");
    let ps = read_projects(&w.data).unwrap();
    assert_eq!(ps[0].evidence, std::slice::from_ref(&r.id));
    let card = project_card(&w.data, "shed").unwrap();
    assert_eq!(card.current.len(), 1);
    let text = card.render_text();
    assert!(
        text.contains(&format!(
            "set up from (in their own areas): {} [wohnen] shed-build-year\n",
            r.id
        )),
        "{text}"
    );
    // Sent again: done already, nothing changes.
    let again = set_raw(
        &w,
        json!({"action": "create", "slug": "shed", "title": "Garden shed", "goal": "x", "evidence": [r.id]}),
        By::Full,
    )
    .unwrap();
    assert_eq!(again.what, "unchanged");
    assert_eq!(read_projects(&w.data).unwrap(), ps);
    // A record that belongs to a project is no evidence for another.
    let material = w
        .records()
        .into_iter()
        .find(|x| x.topic == "material")
        .unwrap();
    assert_eq!(material.area, area);
    let out = set_raw(
        &w,
        json!({"action": "create", "slug": "hut", "title": "Tool hut", "goal": "x", "evidence": [r.id, material.id]}),
        By::Full,
    )
    .unwrap();
    assert_eq!(out.what, "not_created");
    assert!(
        out.render_text()
            .contains("belongs to the project shed already"),
        "{}",
        out.render_text()
    );
    // The digest lists it under new projects with the line to tell.
    let text = digest_now(&w).render_text();
    assert!(
        text.contains("  - set up project Garden shed (shed): Build a shed next year. - by an unattended run, session s-two; from "),
        "{text}"
    );
    // The person's words: an unattended run cannot use them; an attended
    // one sets up from them and keeps them as the origin.
    let p3 = w.transcript(
        "s-three",
        &[typed(
            "Das Gartenhaus wird unser grosses Projekt fuer das naechste Jahr.",
            &day(18, 11),
        )],
    );
    w.mark("s-three", &p3);
    let said = json!({"action": "create", "slug": "garden-house", "title": "Garden house", "goal": "Build it next year.", "session": "s-three",
        "quote": "Das Gartenhaus wird unser grosses Projekt fuer das naechste Jahr.", "position": 1});
    let out = set_raw(&w, said.clone(), By::Unattended).unwrap();
    assert_eq!(out.what, "not_created");
    assert!(
        out.why
            .as_deref()
            .unwrap_or_default()
            .contains("a quote counts only in an attended run"),
        "{:?}",
        out.why
    );
    // A quote that fails the rules: nothing set up, no error.
    let mut wrong = said.clone();
    wrong["quote"] = json!("Das Gartenhaus wird klein.");
    let out = set_raw(&w, wrong, By::Full).unwrap();
    assert_eq!(out.what, "not_created");
    assert!(
        out.why
            .as_deref()
            .unwrap_or_default()
            .contains("the quote does not hold"),
        "{:?}",
        out.why
    );
    let out = set_raw(&w, said, By::Full).unwrap();
    assert_eq!(out.what, "created");
    let origin = out.project.unwrap().origin.unwrap();
    assert_eq!((origin.session.as_str(), origin.position), ("s-three", 1));
    let card = project_card(&w.data, "garden-house").unwrap();
    let said = card.project.origin.unwrap().quote;
    assert!(said.starts_with("Das Gartenhaus wird unser grosses Projekt"));
    // No brake: unattended runs set up every project that has evidence.
    for word in ["alpha", "bravo", "charlie", "delta", "echo", "foxtrot"] {
        let out = set_by(
            &w,
            json!({"action": "create", "slug": format!("{word}-plan"), "title": format!("Undertaking {word}"), "goal": "x"}),
            By::Unattended,
        )
        .unwrap();
        assert_eq!(out.what, "created", "{word}");
    }
    assert!(!w.data.join("_europenny/project-candidates.md").exists());
}

/// In a note, a record of another session sets a project up only when the
/// note itself carries a decision of the person on it, whose quote holds
/// with no reason to wait: `nothing`, a log line alone or a proposal set
/// up nothing and are no error; a quote that fails refuses the note.
#[test]
fn a_note_sets_up_a_project_only_with_a_decision_of_its_own() {
    let w = World::new();
    let area = "projects/pond";
    let pond = |ev: &[String]| json!([{"slug": "pond", "title": "Garden pond", "goal": "Dig a pond.", "evidence": ev}]);
    let session = |id: &str, text: &str| {
        let p = w.transcript(id, &[typed(text, &day(18, 9))]);
        w.mark(id, &p);
    };
    let not_set_up = |out: &NoteOutcome| {
        assert!(out.created_projects.is_empty(), "{out:?}");
        assert!(
            out.not_created
                .iter()
                .any(|l| l.contains("this session has no decision of the person on it")),
            "{:?}",
            out.not_created
        );
        assert!(read_projects(&w.data).unwrap().is_empty());
    };
    // nothing: true.
    session("s-a", "Wir graben einen Teich im Garten.");
    let ev = earlier(&w, "the pond");
    let out = w
        .note_by(
            json!({"session": "s-a", "stamp": w.stamp("s-a"), "nothing": true, "new_projects": pond(&ev)}),
            By::Unattended,
        )
        .unwrap();
    not_set_up(&out);
    // A log line alone: it goes to general, marked.
    session("s-b", "Wir graben einen Teich im Garten.");
    let out = w
        .note_by(
            json!({"session": "s-b", "stamp": w.stamp("s-b"), "new_projects": pond(&ev),
                "log": [{"area": area, "done": "Talked about the pond."}]}),
            By::Unattended,
        )
        .unwrap();
    not_set_up(&out);
    let log = std::fs::read_to_string(w.data.join("_europenny/sessions/logs/general.md")).unwrap();
    assert!(
        log.contains("- done: [pond] Talked about the pond."),
        "{log}"
    );
    // A quote that fails the rules: the whole note is refused.
    session("s-c", "Wir graben einen Teich im Garten.");
    let e = w
        .note_by(
            json!({"session": "s-c", "stamp": w.stamp("s-c"), "new_projects": pond(&ev),
                "resolutions": [{"area": area, "kind": "decision", "topic": "dig", "text": "Digs.", "quote": "Wir graben einen Brunnen.", "position": 1}]}),
            By::Unattended,
        )
        .unwrap_err()
        .to_string();
    assert!(e.contains("not in the person's own words"), "{e}");
    assert!(read_projects(&w.data).unwrap().is_empty());
    // A decision that waits for the person (a short answer with nothing
    // asked before it): stored as a proposal, nothing set up.
    session("s-d", "Ja.");
    let out = w
        .note_by(
            json!({"session": "s-d", "stamp": w.stamp("s-d"), "new_projects": pond(&ev),
                "resolutions": [{"area": area, "kind": "decision", "topic": "dig", "text": "Digs.", "quote": "Ja.", "position": 1}]}),
            By::Unattended,
        )
        .unwrap();
    not_set_up(&out);
    let r = w
        .records()
        .into_iter()
        .find(|r| r.session == "s-d")
        .unwrap();
    assert_eq!(
        (r.area.as_str(), r.state),
        ("general", RecordState::Proposed)
    );
    // One accepted decision of the person: set up.
    session("s-e", "Wir graben einen Teich im Garten.");
    let out = w
        .note_by(
            json!({"session": "s-e", "stamp": w.stamp("s-e"), "new_projects": pond(&ev),
                "resolutions": [{"area": area, "kind": "decision", "topic": "dig", "text": "Digs a pond.", "quote": "Wir graben einen Teich im Garten.", "position": 1}]}),
            By::Unattended,
        )
        .unwrap();
    assert_eq!(out.created_projects[0].slug, "pond");
    assert_eq!(read_projects(&w.data).unwrap()[0].evidence, ev);
}

/// Item 6: the digest lists every new project in full up to 20; marking it
/// read moves the "new" mark only for those it showed.
#[test]
fn the_digest_lists_projects_in_full_and_carries_the_rest() {
    let w = World::new();
    let words = [
        "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india",
        "juliett", "kilo", "lima", "mike", "november", "oscar", "papa", "quebec", "romeo",
        "sierra", "tango", "uniform", "victor",
    ];
    for word in words {
        set(
            &w,
            json!({"action": "create", "slug": format!("{word}-plan"), "title": format!("The {word} undertaking"), "goal": "x"}),
        )
        .unwrap();
    }
    let g = digest_now(&w);
    let text = g.render_text();
    assert!(text.contains("new projects (22):"), "{text}");
    assert!(text.contains("The alpha undertaking") && text.contains("The tango undertaking"));
    assert!(!text.contains("The uniform undertaking"), "{text}");
    assert!(
        text.contains(
            "  ... 2 more, in the next digest once this one is marked read; see projects"
        ),
        "{text}"
    );
    europenny_intake::mark_read(&w.cfg(), &g.read_until).unwrap();
    let l = list_projects(&w.data, false).unwrap();
    assert_eq!(l.new, ["uniform-plan", "victor-plan"]);
    let marker = std::fs::read_to_string(w.data.join(europenny_intake::MARKER_FILE)).unwrap();
    assert!(marker.contains("uniform-plan"), "{marker}");
    let g2 = digest_now(&w);
    let text = g2.render_text();
    assert!(
        text.contains("new projects (2):") && text.contains("The uniform undertaking"),
        "{text}"
    );
    europenny_intake::mark_read(&w.cfg(), &g2.read_until).unwrap();
    assert!(list_projects(&w.data, false).unwrap().new.is_empty());
}

/// A failure after the registry was written: the resend finds the project
/// it set up and finishes the note; nothing is created twice.
#[test]
fn a_note_that_set_up_a_project_and_failed_is_finished_by_the_resend() {
    let w = World::new();
    let p = w.transcript(
        "s-fail",
        &[typed("Wir planen eine Reise nach Rom.", &day(18, 9))],
    );
    w.mark("s-fail", &p);
    std::fs::create_dir_all(w.data.join("_europenny/sessions")).unwrap();
    std::fs::write(w.data.join("_europenny/sessions/logs"), "in the way").unwrap();
    let area = "projects/rome";
    let ev = earlier(&w, "Rome");
    let draft = json!({"session": "s-fail", "stamp": w.stamp("s-fail"),
        "new_projects": [{"slug": "rome", "title": "Rome trip", "goal": "Travel to Rome.", "evidence": ev}],
        "resolutions": [{"area": area, "kind": "decision", "topic": "trip", "text": "Travels to Rome.", "quote": "Wir planen eine Reise nach Rom.", "position": 1}],
        "log": [{"area": area, "done": "Planned the trip."}]});
    let e = w
        .note_by(draft.clone(), By::Unattended)
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("stored: the projects, the session note, the decision records"),
        "{e}"
    );
    assert!(registry(&w).contains("## rome"));
    std::fs::remove_file(w.data.join("_europenny/sessions/logs")).unwrap();
    let out = w.note_by(draft, By::Unattended).unwrap();
    assert!(out.created_projects.is_empty(), "set up once");
    assert_eq!(read_projects(&w.data).unwrap().len(), 1);
    assert_eq!(note_file(&w, "s-fail").len(), 1);
    assert_eq!(
        queue_view(&w.data).unwrap().find("s-fail").unwrap().state,
        State::Read
    );
    let created = read_journal(&w.data)
        .unwrap()
        .entries
        .iter()
        .filter(|e| e.op == "project_set" && e.outcome == "created")
        .count();
    assert_eq!(created, 1);
}

/// Items 7 and 8: a rewritten transcript has its own state and count, is
/// listed once in the digest, and an unattended run leaves it alone; a
/// re-read that leaves out a rejected record lists no change for it.
#[test]
fn a_rewritten_transcript_waits_for_an_attended_reread() {
    let w = World::new();
    let p = w.transcript(
        "s-rw2",
        &[
            typed("Wir behalten das Auto.", &day(18, 9)),
            typed("Und die Garage auch.", &day(18, 10)),
        ],
    );
    w.mark("s-rw2", &p);
    let out = w
        .note(json!({"session": "s-rw2", "stamp": w.stamp("s-rw2"), "resolutions": [
            {"area": "auto", "kind": "decision", "topic": "keep-car", "text": "Keeps the car.", "quote": "Wir behalten das Auto.", "position": 1},
            {"area": "auto", "kind": "decision", "topic": "garage", "text": "Keeps the garage.", "quote": "Und die Garage auch.", "position": 2}]}))
        .unwrap();
    let garage = out
        .changes
        .iter()
        .find(|c| c.topic == "garage")
        .unwrap()
        .id
        .clone();
    confirm(&w.data, &garage, false, NOW).unwrap();
    std::fs::write(
        &p,
        [
            typed("Wir verkaufen das Auto.", &day(18, 9)),
            typed("Und die Garage auch.", &day(18, 10)),
        ]
        .join("\n")
            + "\n",
    )
    .unwrap();
    let rep = sweep(&w.data, NOW, false).unwrap();
    assert_eq!(rep.rewritten, ["s-rw2"]);
    let cov = coverage(&w.data).unwrap();
    assert_eq!((cov.unread, cov.partly_read, cov.rewritten), (0, 0, 1));
    assert!(
        cov.lines()
            .iter()
            .any(|l| l
                .contains("1 rewritten since they were noted: an attended session re-reads them")),
        "{:?}",
        cov.lines()
    );
    let q = std::fs::read_to_string(w.data.join(QUEUE_FILE)).unwrap();
    assert!(q.contains("\"state\":\"rewritten\""), "{q}");
    // The next sweep leaves it as it is; the digest lists it once.
    let rep = sweep(&w.data, NOW, false).unwrap();
    assert!(rep.rewritten.is_empty());
    let g = digest_now(&w);
    let text = g.render_text();
    assert!(
        text.contains("sessions rewritten since they were noted")
            && text.contains("session s-rw2: this transcript was rewritten"),
        "{text}"
    );
    europenny_intake::mark_read(&w.cfg(), &g.read_until).unwrap();
    assert!(!digest_now(&w).render_text().contains("s-rw2"));
    // An unattended run cannot note it.
    let e = w
        .note_by(
            json!({"session": "s-rw2", "stamp": w.stamp("s-rw2"), "nothing": true}),
            By::Unattended,
        )
        .unwrap_err()
        .to_string();
    assert!(e.contains(REWRITTEN), "{e}");
    // The person's re-read: the rejected record is not listed as a change.
    let out = w
        .note(json!({"session": "s-rw2", "stamp": w.stamp("s-rw2"), "reread": true, "resolutions": [
            {"area": "auto", "kind": "decision", "topic": "sell-car", "text": "Sells the car.", "quote": "Wir verkaufen das Auto.", "position": 1}]}))
        .unwrap();
    assert!(
        out.changes.iter().all(|c| c.id != garage),
        "{:?}",
        out.changes
    );
    let rejected = w.records().into_iter().find(|r| r.id == garage).unwrap();
    assert!(!rejected.not_in_latest_note && rejected.state == RecordState::Rejected);
    let e = queue_view(&w.data).unwrap().find("s-rw2").unwrap().clone();
    assert_eq!(e.state, State::Read);
}

/// Item 8: a transcript outside the roots is never read, and its start
/// line says so, with the fix, instead of staying silent.
#[test]
fn a_refused_transcript_is_named_at_its_start() {
    let w = World::new();
    let inside = w.transcript("s-start", &[typed("Hallo.", &day(18, 9))]);
    let start = |path: &Path, id: &str| {
        json!({"session_id": id, "transcript_path": path, "hook_event_name": "SessionStart"})
            .to_string()
    };
    let line = mark_start(&w.data, start(&inside, "s-start").as_bytes(), NOW, false)
        .unwrap()
        .line;
    assert!(line.unwrap().contains("this chat is session s-start"));
    // Outside the transcript root: refused, kept in the spool, and the
    // start line says that the chat is not registered and how to fix it.
    let outside = w.data.parent().unwrap().join("elsewhere/s-out.jsonl");
    let m = mark_start(&w.data, start(&outside, "s-out").as_bytes(), NOW, false).unwrap();
    let line = m.line.unwrap();
    assert!(
        line.contains("session s-out) is not registered") && line.contains("to fix it, add"),
        "{line}"
    );
    let kept = std::fs::read_to_string(&m.spool).unwrap();
    assert!(
        kept.contains("not below a root named in [sessions] roots"),
        "{kept}"
    );
}

// ------------------------------------- a transcript that lost its messages

const HELLO: &str = "Wie beantworte ich eine Mail zur Wohnung?";
const STAYS: &str = "Wir bleiben noch ein Jahr in der Wohnung.";
/// The words every view gives a record whose message nothing holds.
const ASK: &str = "ask the person";

impl World {
    /// Turn the tool's own copy of typed messages off.
    fn without_archive(&self) {
        let p = self.data.join("_europenny/europenny.toml");
        let t = std::fs::read_to_string(&p).unwrap();
        std::fs::write(&p, t + "archive = false\n").unwrap();
    }

    /// A chat whose second message is a recorded decision; its transcript.
    fn stays(&self, id: &str) -> PathBuf {
        let p = self.transcript(id, &[typed(HELLO, &day(10, 9)), typed(STAYS, &day(10, 10))]);
        self.mark(id, &p);
        self.decide(id, "stay-or-move", STAYS, 2).unwrap();
        p
    }

    fn nothing_again(&self, id: &str) -> NoteOutcome {
        self.note(json!({"session": id, "stamp": self.stamp(id), "reread": true, "nothing": true}))
            .unwrap()
    }

    /// `decisions` of the area as text and as JSON.
    fn shown(&self) -> (String, String) {
        let l = list_decisions(&self.data, Some("wohnen"), true).unwrap();
        (l.render_text(), serde_json::to_string(&l).unwrap())
    }

    fn asks(&self) -> bool {
        let (text, json) = self.shown();
        assert_eq!(text.contains(ASK), json.contains(ASK), "{text}\n{json}");
        text.contains(ASK)
    }
}

/// Outside review, point 4: a transcript rewritten to its first message and
/// read again leaves a decision from the message it lost current, and says
/// that nothing holds its words any more. The person's yes settles it.
#[test]
fn a_shortened_transcript_marks_the_decision_it_lost() {
    let w = World::new();
    w.without_archive();
    let p = w.stays("s-cut");
    assert!(!w.asks());
    w.transcript("s-cut", &[typed(HELLO, &day(10, 9))]);
    // Before the re-read, decisions says that a chat was rewritten.
    sweep(&w.data, NOW, false).unwrap();
    assert!(w.shown().0.contains("1 rewritten since they were noted"));
    let out = w.nothing_again("s-cut");
    assert_eq!(out.changes.len(), 1, "{out:#?}");
    assert!(out.render_text().contains(ASK), "{}", out.render_text());
    let r = w.records().remove(0);
    assert_eq!(r.state, RecordState::Current, "history and state are kept");
    assert!(w.asks());
    assert!(digest_now(&w).render_text().contains(ASK));
    // It survives other notes of the session: a new message in its place.
    w.transcript(
        "s-cut",
        &[
            typed(HELLO, &day(10, 9)),
            typed("Danke, das reicht mir so fuer heute.", &day(11, 9)),
        ],
    );
    w.note(json!({"session": "s-cut", "stamp": w.stamp("s-cut"), "nothing": true}))
        .unwrap();
    assert!(w.asks());
    // The person's yes settles it, also for the next re-read.
    confirm(&w.data, &r.id, true, NOW).unwrap();
    assert!(!w.asks());
    w.transcript("s-cut", &[typed(HELLO, &day(10, 9))]);
    let out = w.nothing_again("s-cut");
    assert!(!out.render_text().contains(ASK), "{}", out.render_text());
    assert!(!w.asks());
    assert!(p.is_file());
}

/// Another message at its position is not its message; the message back in
/// the transcript, at whatever position, is, and so is a copy of the chat.
#[test]
fn a_message_is_looked_for_by_its_words_not_its_position() {
    let w = World::new();
    w.without_archive();
    w.stays("s-pos");
    w.transcript(
        "s-pos",
        &[
            typed(HELLO, &day(10, 9)),
            typed("Koennen wir das morgen klaeren, bitte?", &day(10, 10)),
        ],
    );
    w.nothing_again("s-pos");
    assert!(w.asks());
    w.transcript(
        "s-pos",
        &[
            typed(HELLO, &day(10, 9)),
            typed("Moment.", &day(10, 9)),
            typed(STAYS, &day(10, 10)),
        ],
    );
    w.nothing_again("s-pos");
    assert!(!w.asks(), "{}", w.shown().0);

    // A forked chat holds the same statement.
    let w = World::new();
    w.without_archive();
    let p = w.stays("s-orig");
    let copy = w.transcript(
        "s-fork",
        &[typed(HELLO, &day(10, 9)), typed(STAYS, &day(10, 10))],
    );
    w.mark("s-fork", &copy);
    w.decide("s-fork", "stay-or-move", STAYS, 2).unwrap();
    std::fs::write(&p, typed(HELLO, &day(10, 9)) + "\n").unwrap();
    w.nothing_again("s-orig");
    assert!(!w.asks(), "{}", w.shown().0);
    std::fs::write(&copy, typed(HELLO, &day(10, 9)) + "\n").unwrap();
    w.nothing_again("s-fork");
    assert!(w.asks(), "neither holds it now");
}

/// The tool's own copy still holds the message: its words are proven, and
/// nobody is asked. The listing says that the latest note does not state it.
#[test]
fn a_decision_the_archive_still_holds_needs_no_question() {
    let w = World::new();
    w.stays("s-kept");
    w.transcript("s-kept", &[typed(HELLO, &day(10, 9))]);
    w.nothing_again("s-kept");
    assert!(!w.asks());
    assert!(
        w.shown()
            .0
            .contains("not in the latest note of its session")
    );
    // Without that copy the next re-read asks.
    forget(&w.data, "s-kept", NOW, false).unwrap();
    w.nothing_again("s-kept");
    assert!(w.asks());
}

/// A project's card shows the mark on its decisions and on the records it
/// was set up from.
#[test]
fn the_project_card_shows_a_lost_message() {
    let w = World::new();
    w.without_archive();
    let area = "projects/umzug";
    set(
        &w,
        json!({"action": "create", "slug": "umzug", "title": "Umzug", "goal": "Move out by summer."}),
    )
    .unwrap();
    let p = w.transcript(
        "s-card",
        &[typed(HELLO, &day(10, 9)), typed(STAYS, &day(10, 10))],
    );
    w.mark("s-card", &p);
    w.note(json!({"session": "s-card", "stamp": w.stamp("s-card"), "resolutions": [
        {"area": area, "kind": "decision", "topic": "stay", "text": "Stays.", "quote": STAYS, "position": 2}]}))
        .unwrap();
    let card = |w: &World| {
        let c = project_card(&w.data, "umzug").unwrap();
        (c.render_text(), serde_json::to_string(&c).unwrap())
    };
    assert!(!card(&w).0.contains(ASK));
    w.transcript("s-card", &[typed(HELLO, &day(10, 9))]);
    sweep(&w.data, NOW, false).unwrap();
    let (text, json) = card(&w);
    assert!(text.contains(CHANGED) && json.contains(CHANGED), "{text}");
    w.nothing_again("s-card");
    let (text, json) = card(&w);
    assert!(text.contains(ASK) && json.contains(ASK), "{text}");
}

/// The words of a record whose message a re-read could not look for.
const UNCHECKED: &str = "not everything that may hold this message could be read";
/// The words of a record whose chat was rewritten and not read again.
const CHANGED: &str = "the chat was changed since this was noted";

/// Review, item 3: what cannot be read is not said to be gone. The tool's
/// copy is damaged, or a chat that holds a copy cannot be read: it is not
/// marked as gone, the note's answer says what could not be checked, and the
/// views say so until the message is found or the person says yes.
#[test]
fn a_read_error_marks_no_message_as_gone() {
    let doubted = |w: &World| {
        let (text, json) = w.shown();
        assert_eq!(text.contains(UNCHECKED), json.contains(UNCHECKED), "{text}");
        text.contains(UNCHECKED)
    };
    let w = World::new();
    w.stays("s-dam");
    std::fs::write(archive_path(&w.data, "s-dam"), "nothing of it\n").unwrap();
    w.transcript("s-dam", &[typed(HELLO, &day(10, 9))]);
    let out = w.nothing_again("s-dam");
    assert!(!w.asks(), "{}", w.shown().0);
    assert!(out.render_text().contains("could not be checked"));
    assert!(doubted(&w), "{}", w.shown().0);
    // Its archive deleted by the person: now nothing holds it.
    forget(&w.data, "s-dam", NOW, false).unwrap();
    w.nothing_again("s-dam");
    assert!(w.asks() && !doubted(&w));

    // One broken line in the transcript, no archive: found again by a later
    // re-read, or settled by the person.
    for found in [true, false] {
        let w = World::new();
        w.without_archive();
        w.stays("s-line");
        let hello = typed(HELLO, &day(10, 9));
        w.transcript("s-line", &[hello.clone(), "{broken".into()]);
        w.nothing_again("s-line");
        assert!(doubted(&w) && !w.asks(), "{}", w.shown().0);
        assert_eq!(w.records()[0].message_gone, None);
        if found {
            w.transcript("s-line", &[hello, typed(STAYS, &day(10, 10))]);
            w.nothing_again("s-line");
        } else {
            confirm(&w.data, &w.records()[0].id, true, NOW).unwrap();
            w.nothing_again("s-line");
        }
        assert!(!doubted(&w) && !w.asks(), "found {found}: {}", w.shown().0);
    }

    let w = World::new();
    w.without_archive();
    let p = w.stays("s-orig");
    let both = [typed(HELLO, &day(10, 9)), typed(STAYS, &day(10, 10))];
    let copy = w.transcript("s-fork", &both);
    w.mark("s-fork", &copy);
    w.decide("s-fork", "stay-or-move", STAYS, 2).unwrap();
    std::fs::remove_file(&copy).unwrap();
    std::fs::create_dir(&copy).unwrap();
    std::fs::write(&p, typed(HELLO, &day(10, 9)) + "\n").unwrap();
    w.nothing_again("s-orig");
    assert!(!w.asks(), "{}", w.shown().0);
    std::fs::remove_dir(&copy).unwrap();
    w.nothing_again("s-orig");
    assert!(w.asks(), "the copy is gone too");
}

/// Review, item 4: between the rewrite and the re-read every view says that
/// the chat changed; the re-read or the person's yes ends it.
#[test]
fn a_rewritten_chat_not_read_again_is_said_with_its_decisions() {
    let changed = |w: &World| {
        let (text, json) = w.shown();
        assert_eq!(text.contains(CHANGED), json.contains(CHANGED), "{text}");
        text.contains(CHANGED)
    };
    let w = World::new();
    w.stays("s-soft");
    let rewrite = |w: &World| {
        w.transcript("s-soft", &[typed(HELLO, &day(10, 9))]);
        sweep(&w.data, NOW, false).unwrap();
    };
    assert!(!changed(&w));
    rewrite(&w);
    assert!(changed(&w), "{}", w.shown().0);
    w.nothing_again("s-soft");
    assert!(!changed(&w));

    let w = World::new();
    w.stays("s-soft");
    rewrite(&w);
    confirm(&w.data, &w.records()[0].id, true, NOW).unwrap();
    assert!(!changed(&w), "the person's yes settles it");
}

/// Review, item 6: nobody relies on a rejected record, so nothing is asked
/// about it.
#[test]
fn a_rejected_record_asks_for_nothing() {
    let w = World::new();
    w.without_archive();
    w.stays("s-no");
    w.transcript("s-no", &[typed(HELLO, &day(10, 9))]);
    w.nothing_again("s-no");
    assert!(w.asks());
    confirm(&w.data, &w.records()[0].id, false, NOW).unwrap();
    assert!(!w.asks(), "{}", w.shown().0);
}

/// "Paid" names the deadline it settles: kept in the fields every program
/// knows, added to a record of the same words that lacked it, ended by a
/// later statement.
#[test]
fn what_a_statement_settles_is_kept_with_the_record() {
    let w = World::new();
    let sheet = w
        .data
        .join("auto/akten/2026-03-20-beispiel-leasing-bestaetigung.md");
    let text = std::fs::read_to_string(&sheet).unwrap();
    let due = "deadlines:\n  - {date: 2026-12-01, what: First rate due}\n---\nConfirmation.";
    std::fs::write(&sheet, text.replace("---\nConfirmation.", due)).unwrap();
    let paper = "2026-03-20-beispiel-leasing-bestaetigung";
    let say = |id: &str, quote: &str, at: &str, reread: bool, more: serde_json::Value| {
        let p = w.transcript(id, &[typed(quote, at)]);
        w.mark(id, &p);
        let mut r = json!({"area": "auto", "kind": "decision", "topic": "first-rate",
            "text": "The first rate.", "quote": quote, "position": 1});
        for (k, v) in more.as_object().unwrap() {
            r[k] = v.clone();
        }
        w.note(json!({"session": id, "stamp": w.stamp(id), "reread": reread, "resolutions": [r]}))
    };
    let quote = "The first lease rate is paid.";
    say("s-paid", quote, &day(10, 9), false, json!({})).unwrap();
    assert!(settled_deadlines(&w.data).unwrap().is_empty());
    let settles = json!({"settles": [paper]});
    say("s-paid", quote, &day(10, 9), false, settles.clone()).unwrap();
    let now = settled_deadlines(&w.data).unwrap();
    assert_eq!(
        now[0].0.to_string(),
        format!("{paper} | 2026-12-01 | First rate due | subject: lease-4711 | action: none")
    );
    assert!(now[0].1.contains(quote) && now[0].1.contains("2026-12-10, chat s-paid"));
    assert_eq!(w.records().len(), 1);
    let file = std::fs::read_to_string(w.data.join(DECISIONS_FILE)).unwrap();
    assert!(file.contains("- key: \"settles\"\n- value: \"2026-03-20-"));
    // Not beside a fact's fields, and never by a name that fits nothing.
    let both = json!({"settles": [paper], "kind": "fact", "subject": "lease-4711", "key": "x"});
    for (more, why) in [
        (both, "settles goes without subject"),
        (
            json!({"settles": ["2026"]}),
            "no open deadline of such a sheet",
        ),
    ] {
        let e = say(
            "s-no",
            "The second rate is paid too.",
            &day(11, 9),
            false,
            more,
        );
        assert!(e.unwrap_err().to_string().contains(why), "{why}");
    }
    let back = "No, that rate was sent back, it is open.";
    let out = say("s-back", back, &day(12, 9), false, json!({})).unwrap();
    assert!(
        out.warnings.iter().any(|x| x.starts_with("open again: ")),
        "{out:?}"
    );
    assert!(settled_deadlines(&w.data).unwrap().is_empty());
}

/// A strand's day may rest on a filed paper instead of the person's words:
/// one that states it as a deadline, not another day.
#[test]
fn a_day_may_rest_on_a_filed_paper() {
    let w = World::new();
    let sheet = "auto/akten/2026-03-20-beispiel-leasing-bestaetigung.md";
    let text = std::fs::read_to_string(w.data.join(sheet)).unwrap();
    let due = "deadlines:\n  - {date: 2026-12-30, what: Return the car}\n---\nConfirmation.";
    std::fs::write(w.data.join(sheet), text.replace("---\nConfirmation.", due)).unwrap();
    let p: Project = serde_json::from_value(json!({"title": "Birch", "goal": "Hand it over.",
        "state": "active", "since": "2026-10-01T08:00:00Z"}))
    .unwrap();
    let p = Project {
        slug: "birch".into(),
        ..p
    };
    std::fs::write(w.data.join(PROJECTS_FILE), render_projects(&[p])).unwrap();
    let chat = w.transcript("s-1", &[typed("The paper has the day.", &day(10, 9))]);
    w.mark("s-1", &chat);
    let note = |due: &str| {
        w.note(json!({"session": "s-1", "stamp": w.stamp("s-1"), "log": [{
            "area": "projects/birch", "strand": "return", "done": "Read it.", "open": "Return the car.",
            "position": 1, "due": due, "due_is": "set",
            "source": "2026-03-20-beispiel-leasing-bestaetigung"}]}))
    };
    assert!(
        note("2026-12-29")
            .unwrap_err()
            .to_string()
            .contains("log 1: source: ")
    );
    note("2026-12-30").unwrap();
    let s = &project_card(&w.data, "birch").unwrap().strands[0];
    assert_eq!(
        (s.due_is, s.due.as_deref()),
        (DueIs::Set, Some("2026-12-30"))
    );
    assert_eq!(
        s.due_rests_on.as_deref(),
        Some("2026-03-20-beispiel-leasing-bestaetigung")
    );
}

/// `settles` is added to one record of a noted chat by a normal note; the
/// other records and log lines stay, and only a re-read judges them.
#[test]
fn a_noted_record_gets_what_it_settles_and_the_rest_is_left_alone() {
    let w = World::new();
    let paper = "2026-12-01-bill";
    std::fs::write(
        w.data.join(format!("auto/akten/{paper}.md")),
        format!("---\nid: {paper}\ntitle: Bill\nvault: auto\ntype: invoice\nsubject: lease-4711\ncounterparty: Beispiel Leasing GmbH\ndoc_date: 2026-12-01\nsource: mail:x\nstatus: open\nreviewed: 2026-12-02\nfacts:\n  - {{key: invoice_total, value: 80.00, unit: EUR, level: document}}\ndeadlines:\n  - {{date: 2026-12-10, what: Bill due}}\n---\nBill.\n"),
    )
    .unwrap();
    let said = [
        "The bill for the car is paid.",
        "We keep the winter tyres on until April.",
        "The garage rent stays as it is.",
    ];
    let lines: Vec<String> = (10..)
        .zip(said)
        .map(|(d, x)| typed(x, &day(d, 9)))
        .collect();
    w.mark("s-long", &w.transcript("s-long", &lines));
    let res = |i: usize, topic: &str| {
        json!({"area": "auto", "kind": "decision", "topic": topic,
            "text": "What was said.", "quote": said[i], "position": i + 1})
    };
    let stamp = w.stamp("s-long");
    let note = |resolutions: serde_json::Value, reread: bool, done: Option<&str>, by: By| {
        let log: Vec<_> = done
            .iter()
            .map(|d| json!({"area": "auto", "done": d}))
            .collect();
        let d = json!({"session": "s-long", "stamp": stamp, "reread": reread,
            "resolutions": resolutions, "log": log});
        w.note_by(d, by)
    };
    let all = json!([res(0, "bill"), res(1, "tyres"), res(2, "garage")]);
    note(all, false, Some("Went through the car."), By::Full).unwrap();
    let was = w.records();
    let queue = || std::fs::read_to_string(w.data.join("_europenny/sessions/queue.jsonl")).unwrap();
    let read = queue().matches("\"read_position\":3").count();
    let mut paid = res(0, "bill");
    paid["settles"] = json!([paper]);
    // Not by an unattended run, other words, another topic, or without
    // anything to add; nothing is changed.
    let e = note(json!([paid]), false, None, By::Unattended).unwrap_err();
    assert!(e.to_string().contains("message 1 was noted before"), "{e}");
    let mut other = paid.clone();
    other["topic"] = json!("car-bill");
    let e = note(json!([other]), false, None, By::Full).unwrap_err();
    assert!(e.to_string().contains("topic bill: "), "{e}");
    let mut words = paid.clone();
    words["quote"] = json!("The bill is paid.");
    assert!(note(json!([words]), false, None, By::Full).is_err());
    assert!(note(json!([res(0, "bill")]), false, None, By::Full).is_err());
    assert_eq!(w.records(), was);
    // The same digest, one resolution: that record, and no other; sent
    // again it changes nothing.
    for (n, done) in [
        (1, "Added the bill."),
        (0, "Added the bill."),
        (0, "Looked again."),
    ] {
        let out = note(json!([paid]), false, Some(done), By::Full).unwrap();
        assert_eq!(out.changes.len(), n, "{out:?}");
        assert!(out.changes.iter().all(|c| c.what == "completed"
            && c.reason.as_deref() == Some("settles 2026-12-01-bill | 2026-12-10 | Bill due | subject: lease-4711 | action: none")));
        assert_eq!(settled_deadlines(&w.data).unwrap().len(), 1);
    }
    let mut now = w.records();
    for r in now.iter_mut().filter(|r| r.topic == "bill") {
        assert!(!r.settles().is_empty());
        (r.key, r.value) = (None, None);
    }
    assert_eq!(now, was);
    assert_eq!(queue().matches("\"read_position\":3").count(), read);
    let log = std::fs::read_to_string(w.data.join("_europenny/sessions/logs/auto.md")).unwrap();
    for line in ["Went through the car.", "Added the bill.", "Looked again."] {
        assert_eq!(log.matches(line).count(), 1, "{log}");
    }
    assert_eq!(log.matches("(tyres, current").count(), 1, "{log}");
    // A real re-read marks what it no longer states.
    let out = note(json!([paid]), true, None, By::Full).unwrap();
    let gone = out
        .changes
        .iter()
        .filter(|c| c.what == "not_in_latest_note");
    assert_eq!(gone.count(), 2, "{out:?}");
}
