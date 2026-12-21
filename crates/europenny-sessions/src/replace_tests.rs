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
    /// An attended re-read of `id` with one resolution.
    fn reread(
        &self,
        id: &str,
        area: &str,
        topic: &str,
        quote: &str,
        replaces: Option<&str>,
    ) -> Result<NoteOutcome, SessionError> {
        let mut r = json!({"area": area, "kind": "decision", "topic": topic,
            "text": "The person decided.", "quote": quote, "position": 1});
        if let Some(x) = replaces {
            r["replaces"] = json!(x);
        }
        self.note(
            json!({"session": id, "stamp": self.digest(id).stamp, "reread": true, "resolutions": [r]}),
            By::Full,
        )
    }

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

/// Fault F: the topics of an area are named to the reading session, a
/// resolution may name the record it replaces whatever its topic, and a new
/// topic beside current ones is said.
#[test]
fn a_decision_under_another_topic_name_is_replaced_by_name() {
    let w = World::new();
    let berlin = "I will only consider jobs in Berlin.";
    let hamburg = "I will only consider jobs in Hamburg.";
    w.chat(
        "s-one",
        &[
            typed(berlin, &day(10, 9)),
            reply("Noted.", &day(10, 9), None),
        ],
    );
    w.decide("s-one", "general", "job-location", berlin, 1, By::Full)
        .unwrap();
    w.chat(
        "s-two",
        &[
            typed(hamburg, &day(11, 9)),
            reply("Noted.", &day(11, 9), None),
        ],
    );
    // The digest of a session without records counts the topics of the
    // other areas and says how to list them (review item 3).
    let text = w.digest("s-two").render_text();
    assert!(!text.contains("general: job-location"), "{text}");
    assert!(
        text.contains("1 current topic in 1 other area not listed here; the decisions tool"),
        "{text}"
    );
    let out = w
        .decide("s-two", "general", "relocation", hamburg, 1, By::Full)
        .unwrap();
    let said = out.render_text();
    assert!(
        said.contains("new topic relocation in general") && said.contains("job-location"),
        "{said}"
    );
    let first_hamburg = w.get(hamburg);
    // Now it has records in general: their topics are named.
    let text = w.digest("s-two").render_text();
    assert!(text.contains("general: job-location (d-"), "{text}");
    assert!(!text.contains("other area"), "{text}");
    // A third session reuses the first topic and names the record it
    // replaces under the other one.
    w.chat(
        "s-three",
        &[
            typed(hamburg, &day(12, 9)),
            reply("Noted.", &day(12, 9), None),
        ],
    );
    let stamp = w.digest("s-three").stamp;
    let refused = w
        .note(
            json!({"session": "s-three", "stamp": stamp,
                "resolutions": [{"area": "wohnen", "kind": "decision", "topic": "job-location",
                    "text": "Hamburg only.", "quote": hamburg, "position": 1, "replaces": first_hamburg.id}]}),
            By::Full,
        )
        .unwrap_err()
        .to_string();
    assert!(refused.contains("another area"), "{refused}");
    let refused = w
        .note(
            json!({"session": "s-three", "stamp": stamp,
                "resolutions": [{"area": "general", "kind": "decision", "topic": "job-location",
                    "text": "Hamburg only.", "quote": hamburg, "position": 1, "replaces": "d-0000000000"}]}),
            By::Full,
        )
        .unwrap_err()
        .to_string();
    assert!(refused.contains("no record d-0000000000"), "{refused}");
    let out = w
        .note(
            json!({"session": "s-three", "stamp": stamp,
                "resolutions": [{"area": "general", "kind": "decision", "topic": "job-location",
                    "text": "Hamburg only.", "quote": hamburg, "position": 1, "replaces": first_hamburg.id}]}),
            By::Full,
        )
        .unwrap();
    let current = w.current("general");
    assert_eq!(current.len(), 1, "{current:#?}");
    assert_eq!(current[0].session, "s-three");
    let old = w
        .records()
        .into_iter()
        .find(|r| r.id == first_hamburg.id)
        .unwrap();
    assert_eq!(old.state, RecordState::Superseded);
    assert_eq!(old.superseded_by.as_deref(), Some(current[0].id.as_str()));
    assert_eq!(
        current[0].replaces.as_deref(),
        Some(first_hamburg.id.as_str())
    );
    assert!(
        out.changes
            .iter()
            .any(|c| c.what == "superseded" && c.id == first_hamburg.id),
        "{out:#?}"
    );
    // The answer names the topics of the area it wrote to.
    assert!(
        out.render_text().contains("current topics in general"),
        "{}",
        out.render_text()
    );
}

/// Fault F with fault D: an unattended note that names a current record to
/// replace waits for the person.
#[test]
fn an_unattended_replacement_by_name_waits_for_the_person() {
    let w = World::new();
    let berlin = "I will only consider jobs in Berlin.";
    let hamburg = "I will only consider jobs in Hamburg.";
    w.chat(
        "s-one",
        &[
            typed(berlin, &day(10, 9)),
            reply("Noted.", &day(10, 9), None),
        ],
    );
    w.decide("s-one", "general", "job-location", berlin, 1, By::Full)
        .unwrap();
    let first = w.get(berlin);
    w.chat(
        "s-two",
        &[
            typed(hamburg, &day(11, 9)),
            reply("Noted.", &day(11, 9), None),
        ],
    );
    let stamp = w.digest("s-two").stamp;
    w.note(
        json!({"session": "s-two", "stamp": stamp,
            "resolutions": [{"area": "general", "kind": "decision", "topic": "relocation",
                "text": "Hamburg only.", "quote": hamburg, "position": 1, "replaces": first.id}]}),
        By::Unattended,
    )
    .unwrap();
    assert_eq!(w.get(hamburg).state, RecordState::Proposed);
    assert_eq!(w.get(berlin).state, RecordState::Current);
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
    settle(&mut rs);
    let get = |rs: &[Record], id: &str| rs.iter().find(|r| r.id == id).unwrap().clone();
    assert_eq!(get(&rs, &old.id).state, RecordState::Superseded);
    assert_eq!(
        get(&rs, &old.id).superseded_by.as_deref(),
        Some(new.id.as_str())
    );
    assert_eq!(get(&rs, &new.id).state, RecordState::Current);
    // Stated before the record it names: that one stays, and replaces it.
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
    v2.id = version_id(
        &old.session,
        old.position,
        &old.topic,
        "other words",
        &old.id,
    );
    v2.quote = "other words".into();
    v2.previous = Some(old.id.clone());
    let mut rs = vec![v2.clone(), old.clone()];
    settle(&mut rs);
    assert_eq!(get(&rs, &v2.id).state, RecordState::Current);
    assert_eq!(
        get(&rs, &old.id).superseded_by.as_deref(),
        Some(v2.id.as_str())
    );
}

/// The topics line names the current topics per area with their ids, and
/// counts what lies beyond its bound. A pure function.
#[test]
fn the_topics_line_names_current_topics_with_ids() {
    use crate::record::tests::rec;
    let mut rs: Vec<Record> = (0..45)
        .map(|i| {
            rec(
                "s1",
                "2026-12-01T10:00:00.000Z",
                i + 1,
                "general",
                &format!("t-{i:02}"),
            )
        })
        .collect();
    rs.push(rec("s2", "2026-12-01T10:00:00.000Z", 1, "wohnen", "rent"));
    settle(&mut rs);
    assert_eq!(current_topics(&rs, "wohnen").len(), 1);
    assert_eq!(current_topics(&rs, "general")[0].0, "t-00");
    let one: std::collections::BTreeSet<String> = ["wohnen".to_string()].into();
    let l = topics_line(&rs, &one).unwrap();
    assert!(l.starts_with("wohnen: rent (d-"), "{l}");
    let both: std::collections::BTreeSet<String> =
        ["general".to_string(), "wohnen".to_string()].into();
    let l = topics_line(&rs, &both).unwrap();
    // Each area capped on its own (review item 3).
    assert!(l.contains("t-14 (d-") && !l.contains("t-15 (d-"), "{l}");
    assert!(l.contains("and 30 more; wohnen: rent (d-"), "{l}");
    assert_eq!(
        other_topics_line(&rs, &one).as_deref(),
        Some(
            "45 current topics in 1 other area not listed here; the decisions tool lists an area's topics with their ids"
        )
    );
    assert!(other_topics_line(&rs, &both).is_none());
    assert!(topic_list(&[]).is_empty());
    let none: std::collections::BTreeSet<String> = ["steuer".to_string()].into();
    assert!(topics_line(&rs, &none).is_none());
}

/// Review item 2: a named `replaces` is kept beside the version chain. The
/// advice of a new topic beside current ones can be followed: a re-read with
/// the same words naming the record applies it; one naming another record
/// than it names already is refused with why; a later version keeps both.
#[test]
fn a_named_replacement_is_kept_beside_the_versions() {
    let w = World::new();
    let berlin = "I will only consider jobs in Berlin.";
    let hamburg = "I will only consider jobs in Hamburg.";
    let bremen = "I will only consider jobs in Hamburg or Bremen.";
    w.chat("s-one", &[typed(berlin, &day(10, 9))]);
    w.decide("s-one", "general", "job-location", berlin, 1, By::Full)
        .unwrap();
    let first = w.get(berlin);
    w.chat("s-two", &[typed(hamburg, &day(11, 9))]);
    let said = w
        .decide("s-two", "general", "relocation", hamburg, 1, By::Full)
        .unwrap()
        .render_text();
    assert!(said.contains("reread: true"), "{said}");
    // The advice followed: the same words, now naming the record.
    let out = w
        .reread("s-two", "general", "relocation", hamburg, Some(&first.id))
        .unwrap();
    assert!(
        out.changes
            .iter()
            .any(|c| c.what == "superseded" && c.id == first.id),
        "{out:#?}"
    );
    let h = w.get(hamburg);
    assert_eq!(h.replaces.as_deref(), Some(first.id.as_str()));
    assert_eq!(w.get(berlin).state, RecordState::Superseded);
    assert_eq!(w.records().len(), 2);
    // Naming another record as well is refused, with why.
    w.chat(
        "s-three",
        &[typed("I will rent a flat near work.", &day(9, 9))],
    );
    w.decide(
        "s-three",
        "general",
        "flat",
        "I will rent a flat near work.",
        1,
        By::Full,
    )
    .unwrap();
    let other = w.get("I will rent a flat near work.");
    let e = w
        .reread("s-two", "general", "relocation", hamburg, Some(&other.id))
        .unwrap_err()
        .to_string();
    assert!(e.contains(&format!("replaces {} already", first.id)), "{e}");
    // The message rewritten: the new version keeps the name and its chain.
    w.chat("s-two", &[typed(bremen, &day(11, 9))]);
    sweep(&w.data, NOW, false).unwrap();
    w.reread("s-two", "general", "relocation", bremen, Some(&first.id))
        .unwrap();
    let b = w.get(bremen);
    assert_eq!(b.previous.as_deref(), Some(h.id.as_str()));
    assert_eq!(b.replaces.as_deref(), Some(first.id.as_str()));
    assert_eq!(b.state, RecordState::Current);
    assert_eq!(w.get(hamburg).state, RecordState::Superseded);
    assert_eq!(w.get(berlin).state, RecordState::Superseded);
}

/// Review item 2: "the same words" is matched against the latest version
/// only: a message rewritten from A to B and back to A makes A current
/// again.
#[test]
fn words_that_come_back_are_current_again() {
    let w = World::new();
    w.chat("s-one", &[typed(BERLIN, &day(10, 9))]);
    w.decide("s-one", "wohnen", "residence", BERLIN, 1, By::Full)
        .unwrap();
    for (words, n) in [(MUNICH, 2), (BERLIN, 3)] {
        w.chat("s-one", &[typed(words, &day(10, 9))]);
        sweep(&w.data, NOW, false).unwrap();
        w.reread("s-one", "wohnen", "residence", words, None)
            .unwrap();
        assert_eq!(w.records().len(), n);
    }
    let current = w.current("wohnen");
    assert_eq!(current.len(), 1, "{current:#?}");
    assert_eq!(current[0].quote, BERLIN);
    let munich = w.get(MUNICH);
    assert_eq!(current[0].previous.as_deref(), Some(munich.id.as_str()));
    assert_eq!(munich.state, RecordState::Superseded);
    // A retry adds nothing.
    w.reread("s-one", "wohnen", "residence", BERLIN, None)
        .unwrap();
    assert_eq!(w.records().len(), 3);
}

/// Review item 8: a confirmed record is replaced only by other words of a
/// changed message or by naming it; another sentence of the same unchanged
/// message under its topic is refused with why.
#[test]
fn a_confirmed_record_survives_another_sentence_of_its_message() {
    let w = World::new();
    w.chat("s-one", &[typed(&rehearsal(), &day(10, 9))]);
    w.decide("s-one", "wohnen", "residence", MUNICH, 1, By::Full)
        .unwrap();
    let munich = w.get(MUNICH);
    confirm(&w.data, &munich.id, true, NOW).unwrap();
    let other = "That was only the interview rehearsal, I am not moving anywhere.";
    let e = w
        .reread("s-one", "wohnen", "residence", other, None)
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("was confirmed by the person") && e.contains("topic of its own"),
        "{e}"
    );
    assert_eq!(w.get(MUNICH).state, RecordState::Current);
    // Named, it replaces it.
    w.reread("s-one", "wohnen", "residence", other, Some(&munich.id))
        .unwrap();
    assert_eq!(w.get(other).state, RecordState::Current);
    assert_eq!(w.get(MUNICH).state, RecordState::Superseded);
    // A changed message replaces a confirmed record without a name.
    let w = World::new();
    w.chat("s-one", &[typed(BERLIN, &day(10, 9))]);
    w.decide("s-one", "wohnen", "residence", BERLIN, 1, By::Full)
        .unwrap();
    confirm(&w.data, &w.get(BERLIN).id, true, NOW).unwrap();
    w.chat("s-one", &[typed(MUNICH, &day(10, 9))]);
    sweep(&w.data, NOW, false).unwrap();
    w.reread("s-one", "wohnen", "residence", MUNICH, None)
        .unwrap();
    assert_eq!(w.get(MUNICH).state, RecordState::Current);
    assert_eq!(w.get(BERLIN).state, RecordState::Superseded);
}

impl World {
    /// One record named in `replaces`, `id` the session.
    fn replace(
        &self,
        id: &str,
        topic: &str,
        quote: &str,
        replaces: &str,
        by: By,
    ) -> Result<NoteOutcome, SessionError> {
        self.note(
            json!({"session": id, "stamp": self.digest(id).stamp,
                "resolutions": [{"area": "general", "kind": "decision", "topic": topic,
                    "text": "Where the person works.", "quote": quote, "position": 1, "replaces": replaces}]}),
            by,
        )
    }
}

const J_BERLIN: &str = "I will only consider jobs in Berlin.";
const J_HAMBURG: &str = "I will only consider jobs in Hamburg.";
const J_MUNICH: &str = "I will only consider jobs in Munich.";

/// Three chats, one decision each; Berlin is noted.
fn three_cities() -> (World, Record) {
    let w = World::new();
    for (id, q, d) in [
        ("s-one", J_BERLIN, 10),
        ("s-two", J_HAMBURG, 11),
        ("s-three", J_MUNICH, 12),
    ] {
        w.chat(id, &[typed(q, &day(d, 9))]);
    }
    w.decide("s-one", "general", "job-location", J_BERLIN, 1, By::Full)
        .unwrap();
    let berlin = w.get(J_BERLIN);
    (w, berlin)
}

/// Outside review, fault 3: a new record that names a superseded one is
/// refused in both profiles with the record that is current now; naming
/// that one works, and unattended it waits for the person.
#[test]
fn naming_a_superseded_record_is_refused_with_the_current_one() {
    for by in [By::Full, By::Unattended] {
        let (w, berlin) = three_cities();
        w.replace("s-two", "relocation", J_HAMBURG, &berlin.id, By::Full)
            .unwrap();
        let hamburg = w.get(J_HAMBURG);
        let e = w
            .replace("s-three", "city", J_MUNICH, &berlin.id, by)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("is superseded already") && e.contains(&hamburg.id) && e.contains(J_HAMBURG),
            "{e}"
        );
        assert_eq!(w.records().len(), 2);
        w.replace("s-three", "city", J_MUNICH, &hamburg.id, by)
            .unwrap();
        let current = w.current("general");
        assert_eq!(current.len(), 1, "{current:#?}");
        let unattended = by == By::Unattended;
        assert_eq!(current[0].id == hamburg.id, unattended);
        assert_eq!(w.get(J_MUNICH).state == RecordState::Proposed, unattended);
        // Sent again as a re-read, the first replacement still stands.
        w.reread(
            "s-two",
            "general",
            "relocation",
            J_HAMBURG,
            Some(&berlin.id),
        )
        .unwrap();
    }
}

/// Fault 3: a note whose later stage failed is finished by sending it
/// again, though the record it names is superseded by now: by itself.
#[test]
fn a_replacement_sent_again_after_a_failed_stage_is_finished() {
    let (w, berlin) = three_cities();
    let logs = w.data.join("_europenny/sessions/logs");
    std::fs::remove_dir_all(&logs).unwrap();
    std::fs::write(&logs, "in the way").unwrap();
    let note = json!({"session": "s-two", "stamp": w.digest("s-two").stamp,
        "resolutions": [{"area": "general", "kind": "decision", "topic": "relocation",
            "text": "Hamburg.", "quote": J_HAMBURG, "position": 1, "replaces": berlin.id}]});
    let e = w.note(note.clone(), By::Full).unwrap_err().to_string();
    assert!(e.contains("not stored: the area logs"), "{e}");
    assert_eq!(w.get(J_BERLIN).state, RecordState::Superseded);
    std::fs::remove_file(&logs).unwrap();
    w.note(note, By::Full).unwrap();
    assert_eq!(w.records().len(), 2);
    assert_eq!(w.current("general").len(), 1);
}

/// Fault 3: two resolutions of one note cannot replace the same record.
#[test]
fn two_resolutions_of_a_note_name_a_record_once() {
    for by in [By::Full, By::Unattended] {
        let (w, berlin) = three_cities();
        let two = [typed(J_HAMBURG, &day(11, 9)), typed(J_MUNICH, &day(11, 10))];
        w.chat("s-two", &two);
        let r = |topic: &str, q: &str, p: usize| {
            json!({"area": "general", "kind": "decision", "topic": topic, "text": "Where.",
                "quote": q, "position": p, "replaces": berlin.id})
        };
        let e = w
            .note(
                json!({"session": "s-two", "stamp": w.digest("s-two").stamp,
                    "resolutions": [r("relocation", J_HAMBURG, 1), r("city", J_MUNICH, 2)]}),
                by,
            )
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("two resolutions name") && e.contains(&berlin.id),
            "{e}"
        );
        assert_eq!(w.records().len(), 1);
    }
}

/// Fault 3: two proposals that name the same record, both confirmed, leave
/// one current record, whichever is confirmed first.
#[test]
fn two_confirmed_proposals_for_one_record_leave_one_current() {
    for order in [[J_HAMBURG, J_MUNICH], [J_MUNICH, J_HAMBURG]] {
        let (w, berlin) = three_cities();
        for (id, topic, q) in [
            ("s-two", "relocation", J_HAMBURG),
            ("s-three", "city", J_MUNICH),
        ] {
            w.replace(id, topic, q, &berlin.id, By::Unattended).unwrap();
            assert_eq!(w.get(q).state, RecordState::Proposed);
        }
        for q in order {
            confirm(&w.data, &w.get(q).id, true, NOW).unwrap();
        }
        let current = w.current("general");
        assert_eq!(current.len(), 1, "{current:#?}");
        assert_eq!(current[0].quote, J_MUNICH, "the latest stated");
    }
}

/// Fault 3 with the unattended rule: an unattended record older than a
/// current one of its topic, naming a third, would join two decisions and
/// so displace one: it waits.
#[test]
fn an_unattended_record_that_joins_two_decisions_waits() {
    let (w, berlin) = three_cities();
    w.decide("s-three", "general", "city", J_MUNICH, 1, By::Full)
        .unwrap();
    w.replace("s-two", "city", J_HAMBURG, &berlin.id, By::Unattended)
        .unwrap();
    assert_eq!(w.get(J_HAMBURG).state, RecordState::Proposed);
    assert_eq!(w.current("general").len(), 2);
}

/// Fault 3, settling: records of one area linked by topic or by name are
/// one decision with one current record, the latest stated.
#[test]
fn records_linked_by_topic_or_name_have_one_current() {
    use crate::record::tests::rec;
    let get = |rs: &[Record], id: &str| rs.iter().find(|r| r.id == id).unwrap().clone();
    let berlin = rec("s1", "2026-12-01T10:00:00.000Z", 1, "general", "a");
    let mut hamburg = rec("s2", "2026-12-02T10:00:00.000Z", 1, "general", "b");
    hamburg.replaces = Some(berlin.id.clone());
    let mut munich = rec("s3", "2026-12-03T10:00:00.000Z", 1, "general", "c");
    munich.replaces = Some(berlin.id.clone());
    let mut rs = vec![munich.clone(), berlin.clone(), hamburg.clone()];
    settle(&mut rs);
    assert_eq!(get(&rs, &munich.id).state, RecordState::Current);
    for x in [&berlin, &hamburg] {
        assert_eq!(
            get(&rs, &x.id).superseded_by.as_deref(),
            Some(munich.id.as_str())
        );
    }
    // A record that names one stated after it is superseded by that one.
    let mut early = rec("s4", "2026-11-01T10:00:00.000Z", 1, "general", "d");
    early.replaces = Some(berlin.id.clone());
    let mut rs = vec![berlin.clone(), early.clone()];
    settle(&mut rs);
    assert_eq!(get(&rs, &berlin.id).state, RecordState::Current);
    assert_eq!(
        get(&rs, &early.id).superseded_by.as_deref(),
        Some(berlin.id.as_str())
    );
    // A waiting or rejected record links nothing, and a name reaches no
    // other area.
    for change in [0, 1, 2] {
        let mut x = hamburg.clone();
        match change {
            0 => x.proposal_reason = Some("waits".into()),
            1 => x.rejected = Some("2026-12-04T10:00:00Z".into()),
            _ => x.area = "wohnen".into(),
        }
        let mut rs = vec![berlin.clone(), x];
        settle(&mut rs);
        assert_eq!(get(&rs, &berlin.id).state, RecordState::Current, "{change}");
    }
}

/// `r` as the next version of `of`, stated `stated`.
fn next_version(of: &Record, stated: &str, n: usize) -> Record {
    let mut v = of.clone();
    v.id = record_id(&format!("version-{n}-of-{}", of.id), n, "v");
    v.quote = format!("other words {n}");
    v.stated = Some(stated.into());
    v.previous = Some(of.id.clone());
    v.replaces = None;
    v
}

/// Outside review, fault 4: a rewritten message whose time was corrected to
/// an earlier one: the later version is current and no two records
/// supersede each other. The version is compared with other sources, by its
/// own time.
#[test]
fn a_version_with_an_earlier_time_makes_no_cycle() {
    use crate::record::tests::rec;
    let get = |rs: &[Record], id: &str| rs.iter().find(|r| r.id == id).unwrap().clone();
    let v1 = rec("s1", "2026-12-05T10:00:00.000Z", 1, "general", "a");
    let v2 = next_version(&v1, "2026-12-03T10:00:00.000Z", 2);
    // As a record from before `previous` existed holds it.
    let mut older = v2.clone();
    older.replaces = older.previous.take();
    for v2 in [v2, older] {
        let mut rs = vec![v1.clone(), v2.clone()];
        settle(&mut rs);
        assert_eq!(get(&rs, &v2.id).state, RecordState::Current);
        assert_eq!(get(&rs, &v2.id).superseded_by, None);
        assert_eq!(
            get(&rs, &v1.id).superseded_by.as_deref(),
            Some(v2.id.as_str())
        );
        // Another source stated between the two times is later than v2.
        let other = rec("s2", "2026-12-04T10:00:00.000Z", 1, "general", "a");
        let mut rs = vec![v1.clone(), other.clone(), v2.clone()];
        settle(&mut rs);
        assert_eq!(get(&rs, &other.id).state, RecordState::Current);
        assert_eq!(
            get(&rs, &v2.id).superseded_by.as_deref(),
            Some(other.id.as_str())
        );
        // The head rejected or waiting: the version before it stands.
        for wait in [true, false] {
            let mut head = v2.clone();
            if wait {
                head.proposal_reason = Some("waits".into());
            } else {
                head.rejected = Some("2026-12-06T10:00:00Z".into());
            }
            let mut rs = vec![other.clone(), head, v1.clone()];
            settle(&mut rs);
            assert_eq!(get(&rs, &v1.id).state, RecordState::Current);
        }
    }
}

/// A small deterministic generator (xorshift): no dependency.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

/// Fault 4: over many generated sets of versions, times, topics, names,
/// proposals and rejections: every superseded record leads to a current
/// one; every area and topic with a record that counts leads to exactly one
/// current record; the input's order changes nothing.
#[test]
fn every_decision_settles_on_one_current_record() {
    use crate::record::tests::rec;
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut moved = 0;
    for round in 0..4_000 {
        let n = 1 + rng.below(9);
        let mut rs: Vec<Record> = Vec::new();
        for i in 0..n {
            // Few distinct times and sessions: ties are frequent.
            let stated = format!("2026-12-{:02}T10:00:00.000Z", 1 + rng.below(4));
            let mut r = if !rs.is_empty() && rng.below(3) == 0 {
                let of = rs[rng.below(rs.len())].clone();
                let mut v = next_version(&of, &stated, i);
                match rng.below(8) {
                    0 | 1 => v.replaces = v.previous.take(),
                    2 => v.area = "wohnen".into(),
                    _ => {}
                }
                v
            } else {
                let mut r = rec(
                    ["s1", "s2"][rng.below(2)],
                    &stated,
                    1 + rng.below(3),
                    ["general", "wohnen"][rng.below(2)],
                    ["a", "b", "c", "d"][rng.below(4)],
                );
                r.id = record_id("generated", i, &round.to_string());
                r
            };
            if r.replaces.is_none() && !rs.is_empty() && rng.below(3) == 0 {
                r.replaces = Some(rs[rng.below(rs.len())].id.clone());
            }
            match rng.below(8) {
                0 => r.proposal_reason = Some("waits".into()),
                1 => r.rejected = Some("2026-12-20T10:00:00Z".into()),
                2 => {
                    r.proposal_reason = Some("waited".into());
                    r.confirmed = Some("2026-12-20T10:00:00Z".into());
                }
                _ => {}
            }
            rs.push(r);
        }
        // A name that points forward, as a hand-made file may hold.
        if rng.below(4) == 0 {
            let (i, j) = (rng.below(n), rng.below(n));
            let id = rs[j].id.clone();
            rs[i].replaces = Some(id);
        }
        let mut one = rs.clone();
        settle(&mut one);
        let by_id = |id: &str| one.iter().find(|r| r.id == id).unwrap();
        let mut groups: std::collections::BTreeMap<(String, String), Vec<String>> =
            std::collections::BTreeMap::new();
        for r in &one {
            assert_eq!(
                r.counts(),
                matches!(r.state, RecordState::Current | RecordState::Superseded)
            );
            assert_eq!(
                r.superseded_by.is_some(),
                r.state == RecordState::Superseded
            );
            if !r.counts() {
                continue;
            }
            let mut end = r;
            let mut steps = 0;
            while let Some(b) = &end.superseded_by {
                end = by_id(b);
                steps += 1;
                assert!(steps <= n, "round {round}: a cycle: {one:#?}");
            }
            assert_eq!(end.state, RecordState::Current, "round {round}");
            // A record whose later version was noted in another area has left
            // this one: the version stands there.
            let mut version = r;
            while let Some(b) = version.superseded_by.as_deref().map(by_id)
                && b.same_source(version)
            {
                version = b;
            }
            if version.area != r.area {
                moved += 1;
                continue;
            }
            groups
                .entry((r.area.clone(), r.topic.clone()))
                .or_default()
                .push(end.id.clone());
        }
        for (k, mut ends) in groups {
            ends.sort();
            ends.dedup();
            assert_eq!(ends.len(), 1, "round {round}, {k:?}: {one:#?}");
        }
        for _ in 0..3 {
            let mut other = rs.clone();
            for i in (1..other.len()).rev() {
                other.swap(i, rng.below(i + 1));
            }
            settle(&mut other);
            assert_eq!(one, other, "round {round}: the order matters");
        }
    }
    assert!(moved > 0, "versions across areas are covered");
}

/// Outside review, fault 5: a superseded record carries one tag.
#[test]
fn a_superseded_record_carries_one_tag() {
    let w = World::new();
    w.chat("s-one", &[typed(BERLIN, &day(10, 9))]);
    w.chat("s-two", &[typed(MUNICH, &day(11, 9))]);
    w.decide("s-one", "wohnen", "residence", BERLIN, 1, By::Full)
        .unwrap();
    w.decide("s-two", "wohnen", "residence", MUNICH, 1, By::Full)
        .unwrap();
    let text = list_decisions(&w.data, Some("wohnen"), true)
        .unwrap()
        .render_text();
    let new = w.get(MUNICH).id;
    assert!(text.contains(&format!("[superseded by {new}]\n")), "{text}");
    assert!(!text.contains("[superseded]"), "{text}");
}
