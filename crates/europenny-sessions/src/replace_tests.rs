//! When a record replaces another: a corrected message (fault C), an
//! unattended note against a decision that counts (fault D), and the same
//! decision under two topic names (fault F). Synthetic transcripts in
//! temporary folders; names and words are invented.

use std::path::PathBuf;

use europenny_intake::IntakeConfig;
use serde_json::json;

use crate::transcript::tests::{reply, typed};
use crate::*;

const NOW: &str = "2026-12-18T10:00:00.000Z";
const BERLIN: &str = "I decided to stay in Berlin for another year.";
const MUNICH: &str = "I have decided to move to Munich next month.";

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
        std::fs::create_dir_all(data.join("wohnen")).unwrap();
        std::fs::create_dir_all(data.join("_europenny")).unwrap();
        std::fs::create_dir_all(root.join("project-a")).unwrap();
        std::fs::write(
            data.join("_europenny/europenny.toml"),
            format!(
                "[sessions]\nroots = [\"{}\"]\n",
                root.to_string_lossy().replace('\\', "/")
            ),
        )
        .unwrap();
        World {
            _tmp: tmp,
            data,
            root,
        }
    }

    /// Write the transcript of `id` and register it.
    fn chat(&self, id: &str, lines: &[String]) {
        let p = self.root.join("project-a").join(format!("{id}.jsonl"));
        std::fs::write(&p, lines.join("\n") + "\n").unwrap();
        let input =
            json!({"session_id": id, "transcript_path": p, "hook_event_name": "SessionEnd"});
        mark(&self.data, input.to_string().as_bytes(), NOW, false).unwrap();
    }

    fn digest(&self, id: &str) -> SessionDigest {
        session_digest(&self.data, id, DigestRequest::default()).unwrap()
    }

    fn note(&self, d: serde_json::Value, by: By) -> Result<NoteOutcome, SessionError> {
        note_session(
            &IntakeConfig::new(&self.data),
            &serde_json::from_value(d).unwrap(),
            NOW,
            by,
        )
    }

    /// One resolution of `id` at `position`.
    fn decide(
        &self,
        id: &str,
        area: &str,
        topic: &str,
        quote: &str,
        position: usize,
        by: By,
    ) -> Result<NoteOutcome, SessionError> {
        self.note(
            json!({"session": id, "stamp": self.digest(id).stamp,
                "resolutions": [{"area": area, "kind": "decision", "topic": topic,
                    "text": "The person decided where to live.", "quote": quote, "position": position}]}),
            by,
        )
    }

    fn records(&self) -> Vec<Record> {
        read_records(&self.data).unwrap()
    }

    fn get(&self, quote: &str) -> Record {
        self.records()
            .into_iter()
            .find(|r| r.quote == quote)
            .unwrap_or_else(|| panic!("no record of {quote}: {:#?}", self.records()))
    }

    fn current(&self, area: &str) -> Vec<Record> {
        self.records()
            .into_iter()
            .filter(|r| r.area == area && r.state == RecordState::Current)
            .collect()
    }
}

fn day(d: u32, h: u32) -> String {
    format!("2026-12-{d:02}T{h:02}:00:00Z")
}

/// Fault C: an attended re-read of a rewritten message records the new
/// words as a new version that supersedes the old one; both are kept, and an
/// identical retry adds nothing.
#[test]
fn a_corrected_message_supersedes_the_old_record() {
    let w = World::new();
    w.chat(
        "s-one",
        &[
            typed(BERLIN, &day(10, 9)),
            reply("Noted.", &day(10, 9), None),
        ],
    );
    w.decide("s-one", "wohnen", "residence", BERLIN, 1, By::Full)
        .unwrap();
    // The client rewrote the message.
    w.chat(
        "s-one",
        &[
            typed(MUNICH, &day(10, 9)),
            reply("Noted.", &day(10, 9), None),
        ],
    );
    sweep(&w.data, NOW, false).unwrap();
    let d = w.digest("s-one");
    assert!(d.render_text().contains(MUNICH));
    let reread = json!({"session": "s-one", "stamp": d.stamp, "reread": true,
        "resolutions": [{"area": "wohnen", "kind": "decision", "topic": "residence",
            "text": "The person decided to move.", "quote": MUNICH, "position": 1}]});
    let out = w.note(reread.clone(), By::Full).unwrap();
    assert!(
        out.changes
            .iter()
            .any(|c| c.what == "recorded" && c.quote == MUNICH),
        "{out:#?}"
    );
    let new = w.get(MUNICH);
    let old = w.get(BERLIN);
    assert_ne!(new.id, old.id);
    assert_eq!(new.state, RecordState::Current);
    assert_eq!(old.state, RecordState::Superseded);
    assert_eq!(old.superseded_by.as_deref(), Some(new.id.as_str()));
    assert_eq!(w.current("wohnen").len(), 1);
    // The decisions view shows the old one as superseded by the new one.
    let all = list_decisions(&w.data, Some("wohnen"), true)
        .unwrap()
        .render_text();
    assert!(all.contains(&format!("superseded by {}", new.id)), "{all}");
    // The same note sent again: nothing new.
    w.note(reread, By::Full).unwrap();
    assert_eq!(w.records().len(), 2);
}

/// A message of more than 200 characters, so that one sentence of it may be
/// quoted: the move is a rehearsal, disavowed in the next sentence.
fn rehearsal() -> String {
    format!(
        "{MUNICH} That was only the interview rehearsal, I am not moving anywhere. The recruiter wanted to hear how I would answer a relocation question, and I gave the answer they expect."
    )
}

/// Fault D: an unattended note does not replace a decision that counts; the
/// record waits for the person, and the decisions view shows what the
/// message goes on to say.
#[test]
fn an_unattended_note_proposes_what_would_replace_a_current_decision() {
    let w = World::new();
    w.chat(
        "s-one",
        &[
            typed(BERLIN, &day(10, 9)),
            reply("Noted.", &day(10, 9), None),
        ],
    );
    w.decide("s-one", "wohnen", "residence", BERLIN, 1, By::Full)
        .unwrap();
    let berlin = w.get(BERLIN);
    confirm(&w.data, &berlin.id, true, NOW).unwrap();
    w.chat(
        "s-two",
        &[
            typed(&rehearsal(), &day(12, 9)),
            reply("Good luck.", &day(12, 9), None),
        ],
    );
    let out = w
        .decide("s-two", "wohnen", "residence", MUNICH, 1, By::Unattended)
        .unwrap();
    assert!(out.changes.iter().any(|c| c.what == "proposed"), "{out:#?}");
    let munich = w.get(MUNICH);
    assert_eq!(munich.state, RecordState::Proposed);
    let why = munich.proposal_reason.clone().unwrap();
    assert!(
        why.contains(&format!("it would replace {}", berlin.id)) && why.contains("unattended"),
        "{why}"
    );
    assert_eq!(w.get(BERLIN).state, RecordState::Current);
    assert_eq!(
        munich.after.as_deref(),
        Some("That was only the interview rehearsal, I am not moving anywhere.")
    );
    let text = list_decisions(&w.data, Some("wohnen"), false)
        .unwrap()
        .render_text();
    assert!(
        text.contains(
            "the message goes on: \"That was only the interview rehearsal, I am not moving anywhere.\""
        ),
        "{text}"
    );
    // The person's yes makes it count.
    confirm(&w.data, &munich.id, true, NOW).unwrap();
    assert_eq!(w.get(MUNICH).state, RecordState::Current);
    assert_eq!(w.get(BERLIN).state, RecordState::Superseded);
}

/// An unattended note that replaces nothing that counts is applied as
/// before.
#[test]
fn an_unattended_note_on_a_new_topic_is_applied() {
    let w = World::new();
    w.chat(
        "s-one",
        &[
            typed(BERLIN, &day(10, 9)),
            reply("Noted.", &day(10, 9), None),
        ],
    );
    w.decide("s-one", "wohnen", "residence", BERLIN, 1, By::Unattended)
        .unwrap();
    assert_eq!(w.get(BERLIN).state, RecordState::Current);
}

/// The order of settling: a replacement by name takes effect only for a
/// record that counts and is not stated after its replacer. A pure
/// decision on the records.
#[test]
fn a_named_replacement_is_settled_like_a_same_topic_one() {
    use crate::record::tests::rec;
    let old = rec("s1", "2026-12-01T10:00:00.000Z", 1, "general", "a");
    let mut new = rec("s2", "2026-12-02T10:00:00.000Z", 1, "general", "b");
    new.replaces = Some(old.id.clone());
    let mut rs = vec![old.clone(), new.clone()];
    assert_eq!(named_replacements(&rs).get(&old.id), Some(&new.id));
    settle(&mut rs);
    let get = |rs: &[Record], id: &str| rs.iter().find(|r| r.id == id).unwrap().clone();
    assert_eq!(get(&rs, &old.id).state, RecordState::Superseded);
    assert_eq!(
        get(&rs, &old.id).superseded_by.as_deref(),
        Some(new.id.as_str())
    );
    assert_eq!(get(&rs, &new.id).state, RecordState::Current);
    // Stated before the record it names: no replacement.
    let mut early = rec("s3", "2026-11-01T10:00:00.000Z", 1, "general", "c");
    early.replaces = Some(old.id.clone());
    let mut rs = vec![old.clone(), early.clone()];
    settle(&mut rs);
    assert_eq!(get(&rs, &old.id).state, RecordState::Current);
    // A proposal replaces nothing until it is confirmed.
    let mut waiting = new.clone();
    waiting.proposal_reason = Some("waits".into());
    let mut rs = vec![old.clone(), waiting];
    settle(&mut rs);
    assert_eq!(get(&rs, &old.id).state, RecordState::Current);
    // A version of the same message and topic wins over the one it
    // replaces, also at the same time.
    let mut v2 = old.clone();
    v2.id = version_id(&old.session, old.position, &old.topic, "other words");
    v2.quote = "other words".into();
    v2.replaces = Some(old.id.clone());
    let mut rs = vec![v2.clone(), old.clone()];
    settle(&mut rs);
    assert_eq!(get(&rs, &v2.id).state, RecordState::Current);
    assert_eq!(
        get(&rs, &old.id).superseded_by.as_deref(),
        Some(v2.id.as_str())
    );
}
