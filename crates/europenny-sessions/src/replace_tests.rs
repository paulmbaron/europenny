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
    // While Berlin under the first topic is current beside it, the two would
    // be joined unsaid: refused. The second session says first that it
    // replaced Berlin.
    let third = json!({"session": "s-three", "stamp": stamp,
        "resolutions": [{"area": "general", "kind": "decision", "topic": "job-location",
            "text": "Hamburg only.", "quote": hamburg, "position": 1, "replaces": first_hamburg.id}]});
    let refused = w.note(third.clone(), By::Full).unwrap_err().to_string();
    assert!(refused.contains("one decision of 2"), "{refused}");
    let berlin_id = w.get(berlin).id;
    w.reread("s-two", "general", "relocation", hamburg, Some(&berlin_id))
        .unwrap();
    let out = w.note(third, By::Full).unwrap();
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
        "",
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

/// A sentence of approval as part of a longer message.
const RENEW: &str = "Please renew the contract for the storage room by one year.";

/// [`RENEW`] followed by `after` and a rest that makes it a long message.
fn renewal(after: &str, rest: &str) -> String {
    format!("{RENEW} {after} {rest}")
}

const AGREED: &str = "I have thought about it for a week and I am happy with the price.";
const REST: &str = "The room is dry, it is close to the flat, and the owner answers within a day when something breaks.";
const PRACTICE: &str = "That is only interview practice for the English course.";

impl World {
    /// An attended re-read of `id`, whose message 1 decides `topic` of
    /// `wohnen`, with the summary `text`.
    fn reread_as(&self, id: &str, topic: &str, quote: &str, text: &str) -> NoteOutcome {
        self.note(
            json!({"session": id, "stamp": self.digest(id).stamp, "reread": true,
                "resolutions": [{"area": "wohnen", "kind": "decision", "topic": topic,
                    "text": text, "quote": quote, "position": 1}]}),
            By::Full,
        )
        .unwrap()
    }
}

/// Outside review, fault 2: the same sentence with other words around it is
/// other evidence. A re-read stores a new version with the new context and
/// summary, says so, and does not carry the person's confirmation over.
#[test]
fn the_same_quote_with_other_words_around_it_is_a_new_version() {
    let practice = format!("{PRACTICE} Do not rely on that sentence.");
    for (now_says, after) in [
        // The next sentence changes.
        (renewal(&practice, REST), PRACTICE),
        // Only words further away change.
        (
            renewal(AGREED, &format!("{REST} But all of this is practice.")),
            AGREED,
        ),
    ] {
        for confirmed in [false, true] {
            let w = World::new();
            w.chat("s-one", &[typed(&renewal(AGREED, REST), &day(10, 9))]);
            w.decide("s-one", "wohnen", "storage", RENEW, 1, By::Full)
                .unwrap();
            let old = w.get(RENEW);
            if confirmed {
                confirm(&w.data, &old.id, true, NOW).unwrap();
            }
            w.chat("s-one", &[typed(&now_says, &day(10, 9))]);
            sweep(&w.data, NOW, false).unwrap();
            let out = w.reread_as("s-one", "storage", RENEW, "Only an exercise.");
            let said = out.render_text();
            assert!(
                said.contains(&format!(
                    "the words around the quote changed since {}",
                    old.id
                )),
                "{said}"
            );
            assert_eq!(said.contains("does not carry over"), confirmed, "{said}");
            let rs = w.records();
            assert_eq!(rs.len(), 2, "{rs:#?}");
            let new = rs.iter().find(|r| r.id != old.id).unwrap();
            let was = rs.iter().find(|r| r.id == old.id).unwrap();
            assert_eq!(new.previous.as_deref(), Some(old.id.as_str()));
            assert_eq!(new.state, RecordState::Current);
            assert_eq!(new.after.as_deref(), Some(after));
            assert_eq!(new.text, "Only an exercise.");
            assert!(new.confirmed.is_none());
            assert_eq!(was.state, RecordState::Superseded);
            assert_eq!(was.superseded_by.as_deref(), Some(new.id.as_str()));
            assert_eq!(was.after.as_deref(), Some(AGREED));
            // The same note again adds nothing and says nothing of it.
            let out = w.reread_as("s-one", "storage", RENEW, "Only an exercise.");
            assert!(out.not_added.is_empty(), "{out:#?}");
            assert_eq!(w.records().len(), 2);
        }
    }
}

/// Fault 2: a confirmed record gives way to another sentence of its message
/// once the message changed, though its own sentence is still there.
#[test]
fn a_changed_message_replaces_a_confirmed_record_that_it_still_holds() {
    let w = World::new();
    w.chat("s-one", &[typed(&renewal(AGREED, REST), &day(10, 9))]);
    w.decide("s-one", "wohnen", "storage", RENEW, 1, By::Full)
        .unwrap();
    confirm(&w.data, &w.get(RENEW).id, true, NOW).unwrap();
    w.chat("s-one", &[typed(&renewal(PRACTICE, REST), &day(10, 9))]);
    sweep(&w.data, NOW, false).unwrap();
    let out = w.reread_as("s-one", "storage", PRACTICE, "Only an exercise.");
    assert!(out.render_text().contains("does not carry over"));
    assert_eq!(w.get(PRACTICE).state, RecordState::Current);
    assert_eq!(w.get(RENEW).state, RecordState::Superseded);
}

/// Fault 2: for a short answer, what it answers is part of the evidence.
#[test]
fn a_short_answer_to_another_question_is_a_new_version() {
    let w = World::new();
    let lines = |q: &str| {
        [
            typed("What about the storage room?", &day(10, 8)),
            reply(q, &day(10, 8), None),
            typed("Yes.", &day(10, 9)),
        ]
    };
    let send = |text: &str| {
        w.note(
            json!({"session": "s-one", "stamp": w.digest("s-one").stamp, "reread": true,
                "resolutions": [{"area": "wohnen", "kind": "decision", "topic": "storage",
                    "text": text, "quote": "Yes.", "position": 2}]}),
            By::Full,
        )
        .unwrap()
    };
    w.chat("s-one", &lines("Shall I note that you keep it?"));
    send("Keeps it.");
    send("Keeps it.");
    assert_eq!(w.records().len(), 1);
    w.chat("s-one", &lines("Shall I note that you give it up?"));
    sweep(&w.data, NOW, false).unwrap();
    let said = send("Gives it up.").render_text();
    assert!(
        said.contains("what the message answers changed since"),
        "{said}"
    );
    let current = w.current("wohnen");
    assert_eq!(w.records().len(), 2);
    assert_eq!(current.len(), 1);
    assert_eq!(current[0].text, "Gives it up.");
    assert_eq!(
        current[0].asked.as_deref(),
        Some("Shall I note that you give it up?")
    );
}

/// Fault 2, false alarms: whitespace, a transcript that went on, the tool's
/// archive instead of the transcript, and a record from before the message's
/// own words were kept with it make no new version.
#[test]
fn unchanged_evidence_makes_no_new_version() {
    let w = World::new();
    let msg = renewal(AGREED, REST);
    let q = reply("Shall I note it?", &day(10, 8), None);
    let line = |m: &str| {
        vec![
            q.clone(),
            typed(m, &day(10, 9)),
            reply("Noted.", &day(10, 9), None),
        ]
    };
    w.chat("s-one", &line(&msg));
    w.decide("s-one", "wohnen", "storage", RENEW, 1, By::Full)
        .unwrap();
    let id = w.get(RENEW).id;
    let same = |what: &str| {
        let out = w.reread_as(
            "s-one",
            "storage",
            RENEW,
            "The person decided where to live.",
        );
        assert!(
            out.changes.is_empty() && out.not_added.is_empty(),
            "{what}: {out:#?}"
        );
        assert_eq!(w.records().len(), 1, "{what}");
        assert_eq!(w.get(RENEW).id, id, "{what}");
    };
    same("read again");
    w.chat("s-one", &line(&msg.replace(". ", ".  \n")));
    sweep(&w.data, NOW, false).unwrap();
    same("whitespace");
    let mut more = line(&msg);
    more.push(typed("And the bicycle stays there too.", &day(10, 10)));
    w.chat("s-one", &more);
    sweep(&w.data, NOW, false).unwrap();
    same("went on");
    // A record without the digest of the message is compared by its context.
    let file = w.data.join(DECISIONS_FILE);
    let text = std::fs::read_to_string(&file).unwrap();
    let old: Vec<&str> = text
        .lines()
        .filter(|l| !l.starts_with("- words: "))
        .collect();
    std::fs::write(&file, old.join("\n") + "\n").unwrap();
    same("an older record");
    std::fs::remove_file(w.root.join("project-a/s-one.jsonl")).unwrap();
    sweep(&w.data, NOW, false).unwrap();
    assert!(w.digest("s-one").from_archive.is_some());
    same("from the archive");
    // An older record whose stored context differs is replaced.
    w.chat("s-one", &line(&renewal(PRACTICE, REST)));
    sweep(&w.data, NOW, false).unwrap();
    w.reread_as("s-one", "storage", RENEW, "Only an exercise.");
    assert_eq!(w.records().len(), 2);
}

/// Fault 2: when only the summary differs, nothing is changed and the
/// answer says so.
#[test]
fn another_summary_of_the_same_words_is_said_not_stored() {
    let w = World::new();
    w.chat("s-one", &[typed(&renewal(AGREED, REST), &day(10, 9))]);
    w.decide("s-one", "wohnen", "storage", RENEW, 1, By::Full)
        .unwrap();
    let old = w.get(RENEW);
    let out = w.reread_as("s-one", "storage", RENEW, "Another summary.");
    assert!(out.changes.is_empty(), "{out:#?}");
    let said = out.render_text();
    assert!(
        said.contains(&format!("{} stays as it is", old.id)) && said.contains("text"),
        "{said}"
    );
    assert_eq!(w.get(RENEW), old);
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
    // A waiting or rejected record replaces nothing itself, and a name
    // reaches no other area.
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

/// The records joined by their version links, each id with its group's
/// smallest id: worked out apart from the code under test.
fn source_roots(rs: &[Record]) -> std::collections::BTreeMap<String, String> {
    let mut root: std::collections::BTreeMap<String, String> =
        rs.iter().map(|r| (r.id.clone(), r.id.clone())).collect();
    for _ in 0..rs.len() {
        for r in rs {
            let get = |id: &str| rs.iter().find(|x| x.id == id);
            if let Some(e) = crate::record::earlier_version(r, get) {
                let low = root[&r.id].clone().min(root[&e.id].clone());
                root.insert(r.id.clone(), low.clone());
                root.insert(e.id.clone(), low);
            }
        }
    }
    root
}

/// The area the latest version of `r` that counts was noted in.
fn standing_area(rs: &[Record], r: &Record) -> String {
    let mut v = r;
    while let Some(b) = v
        .superseded_by
        .as_deref()
        .and_then(|b| rs.iter().find(|x| x.id == b))
        && b.same_source(v)
    {
        v = b;
    }
    v.area.clone()
}

/// The source of the last record the name `id` leads to in `area` when none
/// on the way counts; for a circle the smallest of its sources.
fn dead_end(
    rs: &[Record],
    sources: &std::collections::BTreeMap<String, String>,
    area: &str,
    id: &str,
) -> Option<String> {
    let mut way: Vec<&Record> = Vec::new();
    let mut at = Some(id);
    while let Some(x) = at.and_then(|i| rs.iter().find(|r| r.id == i && r.area == area)) {
        if let Some(k) = way.iter().position(|w| w.id == x.id) {
            return way[k..].iter().map(|w| sources[&w.id].clone()).min();
        }
        way.push(x);
        at = x.replaces.as_deref();
    }
    way.last().map(|w| sources[&w.id].clone())
}

/// The record that counts to which the name `id` leads in `area`.
fn reached<'a>(
    rs: &'a [Record],
    sources: &std::collections::BTreeMap<String, String>,
    area: &str,
    id: &str,
    seen: &mut Vec<String>,
) -> Option<&'a Record> {
    let x = rs.iter().find(|r| r.id == id && r.area == area)?;
    if seen.contains(&x.id) {
        return None;
    }
    seen.push(x.id.clone());
    if let Some(v) = rs
        .iter()
        .find(|r| r.counts() && sources[&r.id] == sources[&x.id])
    {
        return Some(v);
    }
    x.replaces
        .as_deref()
        .and_then(|y| reached(rs, sources, area, y, seen))
        .or_else(|| {
            rs.iter().find(|r| {
                r.counts() && r.area == area && r.topic == x.topic && standing_area(rs, r) == area
            })
        })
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
    let mut through = 0;
    let mut dead_ends = 0;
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
        // A name leads to one current record too, also through records that
        // do not count: to what the named one replaced, else to its topic.
        let sources = source_roots(&one);
        let mut dead = std::collections::BTreeMap::new();
        for r in one.iter().filter(|r| r.counts()) {
            let Some(x) = r.replaces.as_deref() else {
                continue;
            };
            let end = |r: &Record| crate::record::current_for(&one, &r.id).unwrap().id.clone();
            let Some(t) = reached(&one, &sources, &r.area, x, &mut Vec::new()) else {
                // Names that end at the same record that does not count are
                // one decision.
                if standing_area(&one, r) == r.area
                    && let Some(k) = dead_end(&one, &sources, &r.area, x)
                {
                    let first = dead.entry((r.area.clone(), k)).or_insert_with(|| end(r));
                    dead_ends += usize::from(*first != r.id && end(r) != r.id);
                    assert_eq!(*first, end(r), "round {round}: {} dead end: {one:#?}", r.id);
                }
                continue;
            };
            if sources[&t.id] == sources[&r.id]
                || standing_area(&one, r) != r.area
                || standing_area(&one, t) != r.area
            {
                continue;
            }
            through += usize::from(!by_id(x).counts());
            assert_eq!(end(r), end(t), "round {round}: {} by name: {one:#?}", r.id);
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
    assert!(
        through > 100,
        "names of records that do not count: {through}"
    );
    assert!(dead_ends > 10, "names of one dead end: {dead_ends}");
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

/// Second review, item 1: a name of a record that does not count leads on to
/// what that one replaced: the person rejecting the middle one, or leaving
/// it waiting, leaves one current record.
#[test]
fn a_name_leads_through_a_record_that_does_not_count() {
    let (w, berlin) = three_cities();
    w.replace("s-two", "relocation", J_HAMBURG, &berlin.id, By::Full)
        .unwrap();
    let hamburg = w.get(J_HAMBURG);
    w.replace("s-three", "city", J_MUNICH, &hamburg.id, By::Full)
        .unwrap();
    confirm(&w.data, &hamburg.id, false, NOW).unwrap();
    let current = w.current("general");
    assert_eq!(current.len(), 1, "{current:#?}");
    assert_eq!(current[0].quote, J_MUNICH);

    // Waiting instead of rejected.
    let (w, berlin) = three_cities();
    w.replace("s-two", "relocation", J_HAMBURG, &berlin.id, By::Unattended)
        .unwrap();
    let hamburg = w.get(J_HAMBURG);
    assert_eq!(hamburg.state, RecordState::Proposed);
    w.replace("s-three", "city", J_MUNICH, &hamburg.id, By::Full)
        .unwrap();
    let current = w.current("general");
    assert_eq!(current.len(), 1, "{current:#?}");
    assert_eq!(current[0].quote, J_MUNICH);
    assert_eq!(w.get(J_HAMBURG).state, RecordState::Proposed);
}

/// Second review, item 1: names in a circle of records that do not count end
/// at a topic, or nowhere.
#[test]
fn a_circle_of_names_ends_at_the_topic() {
    use crate::record::tests::rec;
    let mut a = rec("s1", "2026-12-01T10:00:00.000Z", 1, "general", "a");
    let mut b = rec("s2", "2026-12-02T10:00:00.000Z", 1, "general", "b");
    a.replaces = Some(b.id.clone());
    b.replaces = Some(a.id.clone());
    for r in [&mut a, &mut b] {
        r.rejected = Some("2026-12-09T10:00:00Z".into());
    }
    let mut n = rec("s3", "2026-12-04T10:00:00.000Z", 1, "general", "n");
    n.replaces = Some(b.id.clone());
    let other = rec("s4", "2026-12-03T10:00:00.000Z", 1, "general", "b");
    let mut rs = vec![a.clone(), b.clone(), n.clone(), other.clone()];
    settle(&mut rs);
    let get = |id: &str| rs.iter().find(|r| r.id == id).unwrap();
    assert_eq!(get(&n.id).state, RecordState::Current);
    assert_eq!(get(&other.id).superseded_by.as_deref(), Some(n.id.as_str()));
    let mut rs = vec![a, b, n];
    settle(&mut rs);
    assert_eq!(
        rs.iter()
            .filter(|r| r.state == RecordState::Current)
            .count(),
        1
    );
}

/// Second review, item 1: a new record that names a rejected one is refused
/// in both profiles, with what is current now.
#[test]
fn naming_a_rejected_record_is_refused_with_the_current_one() {
    for by in [By::Full, By::Unattended] {
        let (w, berlin) = three_cities();
        w.replace("s-two", "relocation", J_HAMBURG, &berlin.id, By::Full)
            .unwrap();
        let hamburg = w.get(J_HAMBURG);
        confirm(&w.data, &hamburg.id, false, NOW).unwrap();
        let e = w
            .replace("s-three", "city", J_MUNICH, &hamburg.id, by)
            .unwrap_err()
            .to_string();
        assert!(e.contains("rejected") && e.contains(&berlin.id), "{e}");
        // Nothing is current in its place.
        confirm(&w.data, &berlin.id, false, NOW).unwrap();
        let e = w
            .replace("s-three", "city", J_MUNICH, &hamburg.id, by)
            .unwrap_err()
            .to_string();
        assert!(e.contains("nothing is current in its place"), "{e}");
    }
}

const SALARY: &str = "My salary has to reach the amount we wrote down.";
const PAY_OLD: &str = "I would take the lower pay for a job near home.";

/// Berlin under job-location and the salary are two live decisions; an older
/// chat, s-old, is not noted yet.
fn two_live() -> (World, Record, Record) {
    let (w, berlin) = three_cities();
    w.chat("s-pay", &[typed(SALARY, &day(9, 9))]);
    w.decide("s-pay", "general", "salary", SALARY, 1, By::Full)
        .unwrap();
    w.chat("s-old", &[typed(PAY_OLD, &day(1, 9))]);
    let salary = w.get(SALARY);
    (w, berlin, salary)
}

/// Second review, item 2: a new record that would join two decisions with a
/// current record each is refused in the full profile, naming both; under
/// a topic of its own it stands, also sent again.
#[test]
fn a_record_that_joins_two_live_decisions_is_refused() {
    let (w, berlin, salary) = two_live();
    let e = w
        .replace("s-old", "salary", PAY_OLD, &berlin.id, By::Full)
        .unwrap_err()
        .to_string();
    for want in [
        &berlin.id,
        &salary.id,
        J_BERLIN,
        SALARY,
        "job-location",
        "topic of its own",
    ] {
        assert!(e.contains(want), "{want}: {e}");
    }
    assert_eq!(w.current("general").len(), 2);
    w.replace("s-old", "pay", PAY_OLD, &berlin.id, By::Full)
        .unwrap();
    assert_eq!(w.current("general").len(), 2);
    w.reread("s-old", "general", "pay", PAY_OLD, Some(&berlin.id))
        .unwrap();
    assert_eq!(w.current("general").len(), 2);
    // Two resolutions of one note that join them together are refused too.
    let (w, berlin, salary) = two_live();
    w.chat(
        "s-old",
        &[typed(PAY_OLD, &day(1, 9)), typed(J_MUNICH, &day(1, 10))],
    );
    let r = |q: &str, p: usize, x: &str| {
        json!({"area": "general", "kind": "decision", "topic": "both", "text": "Both.",
            "quote": q, "position": p, "replaces": x})
    };
    let e = w
        .note(
            json!({"session": "s-old", "stamp": w.digest("s-old").stamp,
                "resolutions": [r(PAY_OLD, 1, &berlin.id), r(J_MUNICH, 2, &salary.id)]}),
            By::Full,
        )
        .unwrap_err()
        .to_string();
    assert!(e.contains(&berlin.id) && e.contains(&salary.id), "{e}");
}

/// Second review, item 2: confirming a proposal that joins two decisions
/// says of each displaced record of another topic why.
#[test]
fn confirming_a_record_that_joins_two_decisions_says_why() {
    let (w, berlin, salary) = two_live();
    w.replace("s-old", "salary", PAY_OLD, &berlin.id, By::Unattended)
        .unwrap();
    let old = w.get(PAY_OLD);
    assert_eq!(old.state, RecordState::Proposed);
    let out = confirm(&w.data, &old.id, true, NOW).unwrap();
    // Berlin is the later stated: the salary goes behind it.
    let c = out
        .changes
        .iter()
        .find(|c| c.what == "superseded" && c.id == salary.id)
        .unwrap();
    let why = c.reason.clone().unwrap_or_default();
    assert!(
        why.contains(&format!(
            "{} (salary) replaces {} (job-location)",
            old.id, berlin.id
        )) && why.contains(&format!("reject {}", old.id)),
        "{why}"
    );
    assert!(out.render_text().contains(&why));
    // The way back it names works.
    confirm(&w.data, &old.id, false, NOW).unwrap();
    assert_eq!(w.current("general").len(), 2);
}

/// Second review, item 2: a topic used again after its record was replaced
/// under another one supersedes that one, says why, and the way it names to
/// tell the two apart works.
#[test]
fn a_topic_used_again_says_why_and_can_be_undone() {
    let (w, berlin) = three_cities();
    w.replace("s-two", "relocation", J_HAMBURG, &berlin.id, By::Full)
        .unwrap();
    let hamburg = w.get(J_HAMBURG);
    let out = w
        .decide("s-three", "general", "job-location", J_MUNICH, 1, By::Full)
        .unwrap();
    let munich = w.get(J_MUNICH);
    let c = out
        .changes
        .iter()
        .find(|c| c.what == "superseded" && c.id == hamburg.id)
        .unwrap();
    let why = c.reason.clone().unwrap_or_default();
    assert!(
        why.contains(&format!(
            "{} (relocation) replaces {} (job-location)",
            hamburg.id, berlin.id
        )) && why.contains("topic of its own")
            && why.contains(&format!("then reject {}", munich.id)),
        "{why}"
    );
    // Under a topic of its own first, then the old one rejected.
    w.reread("s-three", "general", "holiday-home", J_MUNICH, None)
        .unwrap();
    confirm(&w.data, &munich.id, false, NOW).unwrap();
    let topics: Vec<String> = w.current("general").into_iter().map(|r| r.topic).collect();
    assert_eq!(topics, ["holiday-home", "relocation"]);
    // Rejected first, the message is kept out under any topic: the order
    // matters.
    let out = w
        .reread("s-three", "general", "another", J_MUNICH, None)
        .unwrap();
    assert!(!out.not_added.is_empty(), "{out:#?}");
}

/// Second review, item 3: a record without the digest of its message, whose
/// neighbours an older sentence rule cut longer or shorter than today's,
/// comes from an unchanged message: nothing changes, and a confirmation
/// stays.
#[test]
fn an_older_sentence_cut_is_no_changed_message() {
    let intro = "We talked about the storage room.";
    let msg = |then: &str| format!("{intro} {RENEW} \u{1f44d} {then} {REST}");
    let long = format!("{AGREED} The room is dry, it is clo...");
    for (before, after) in [
        (intro, long.as_str()),
        ("...about the storage room.", "I have thought about it"),
    ] {
        let w = World::new();
        w.chat("s-one", &[typed(&msg(AGREED), &day(10, 9))]);
        let quote = format!("{RENEW} \u{1f44d}");
        w.decide("s-one", "wohnen", "storage", &quote, 1, By::Full)
            .unwrap();
        confirm(&w.data, &w.records()[0].id, true, NOW).unwrap();
        let mut old = w.records();
        old[0].before = Some(before.into());
        old[0].after = Some(after.into());
        let file: String = render_decisions(&old)
            .lines()
            .filter(|l| !l.starts_with("- words: "))
            .map(|l| format!("{l}\n"))
            .collect();
        std::fs::write(w.data.join(DECISIONS_FILE), file).unwrap();
        let first = w.records();
        w.reread_as(
            "s-one",
            "storage",
            &quote,
            "The person decided where to live.",
        );
        assert_eq!(w.records(), first, "{after}");
        // Another sentence of it does not replace the confirmed one.
        assert!(
            w.reread("s-one", "wohnen", "storage", AGREED, None)
                .is_err()
        );
        // The message changed: a new version.
        w.chat("s-one", &[typed(&msg(PRACTICE), &day(10, 9))]);
        sweep(&w.data, NOW, false).unwrap();
        w.reread_as("s-one", "storage", &quote, "Only an exercise.");
        assert_eq!(w.records().len(), 2, "{after}");
    }
}

/// Second review, item 4: a resolution that is another session's record
/// already says that what it names in `replaces` was not taken over.
#[test]
fn a_dropped_replaces_of_a_forked_statement_is_said() {
    let (w, berlin) = three_cities();
    w.decide("s-two", "general", "relocation", J_HAMBURG, 1, By::Full)
        .unwrap();
    let hamburg = w.get(J_HAMBURG);
    w.chat("s-fork", &[typed(J_HAMBURG, &day(11, 9))]);
    let out = w
        .replace("s-fork", "relocation", J_HAMBURG, &berlin.id, By::Full)
        .unwrap();
    assert!(
        out.not_added.iter().any(|l| l.contains("`replaces`")
            && l.contains(&berlin.id)
            && l.contains("read session s-two again")),
        "{out:#?}"
    );
    assert_eq!(w.current("general").len(), 2);
    // Followed, the advice works; the fork then has nothing to say.
    w.reread(
        "s-two",
        "general",
        "relocation",
        J_HAMBURG,
        Some(&berlin.id),
    )
    .unwrap();
    assert_eq!(w.current("general").len(), 1);
    w.chat("s-fork-b", &[typed(J_HAMBURG, &day(11, 9))]);
    let out = w
        .replace("s-fork-b", "relocation", J_HAMBURG, &berlin.id, By::Full)
        .unwrap();
    assert!(
        out.not_added.iter().all(|l| !l.contains("`replaces`")),
        "{out:#?}"
    );
    assert_eq!(w.get(J_HAMBURG).id, hamburg.id);
}

/// Second review, item 4: the current record of a superseded one can lie in
/// another area (its later version was noted there); naming it from this
/// area would be refused, so the refusal says that instead.
#[test]
fn a_current_record_of_another_area_is_not_advised() {
    let (w, berlin) = three_cities();
    let bremen = "I will only consider jobs in Bremen.";
    w.chat("s-one", &[typed(bremen, &day(10, 9))]);
    sweep(&w.data, NOW, false).unwrap();
    w.reread("s-one", "wohnen", "job-location", bremen, None)
        .unwrap();
    let moved = w.get(bremen);
    let e = w
        .replace("s-two", "relocation", J_HAMBURG, &berlin.id, By::Full)
        .unwrap_err()
        .to_string();
    assert!(
        e.contains(&moved.id)
            && e.contains("of the area wohnen")
            && !e.contains(&format!("name {}", moved.id)),
        "{e}"
    );
}

/// Third review, A: two records that name the same one stay one decision
/// when the person rejects that one; named by one record only, the dead end
/// changes nothing.
#[test]
fn names_of_the_same_dead_end_stay_one_decision() {
    let (w, berlin) = three_cities();
    for (session, topic, quote) in [
        ("s-two", "relocation", J_HAMBURG),
        ("s-three", "city", J_MUNICH),
    ] {
        w.replace(session, topic, quote, &berlin.id, By::Unattended)
            .unwrap();
    }
    for q in [J_HAMBURG, J_MUNICH] {
        confirm(&w.data, &w.get(q).id, true, NOW).unwrap();
    }
    assert_eq!(w.current("general").len(), 1);
    confirm(&w.data, &berlin.id, false, NOW).unwrap();
    let current = w.current("general");
    assert_eq!(current.len(), 1, "{current:#?}");
    assert_eq!(current[0].quote, J_MUNICH);

    let (w, berlin) = three_cities();
    w.replace("s-two", "relocation", J_HAMBURG, &berlin.id, By::Full)
        .unwrap();
    w.decide("s-three", "general", "city", J_MUNICH, 1, By::Full)
        .unwrap();
    confirm(&w.data, &berlin.id, false, NOW).unwrap();
    assert_eq!(w.current("general").len(), 2);
}

/// Third review, A: two names that enter a circle at different records end
/// at the same place.
#[test]
fn names_into_one_circle_are_one_decision() {
    use crate::record::tests::rec;
    let mut a = rec("s1", "2026-12-01T10:00:00.000Z", 1, "general", "a");
    let mut b = rec("s2", "2026-12-02T10:00:00.000Z", 1, "general", "b");
    let mut m = rec("s3", "2026-12-03T10:00:00.000Z", 1, "general", "m");
    let mut n = rec("s4", "2026-12-04T10:00:00.000Z", 1, "general", "n");
    a.replaces = Some(b.id.clone());
    b.replaces = Some(a.id.clone());
    m.replaces = Some(a.id.clone());
    n.replaces = Some(b.id.clone());
    for r in [&mut a, &mut b] {
        r.rejected = Some("2026-12-09T10:00:00Z".into());
    }
    let mut rs = vec![a, b, m.clone(), n.clone()];
    settle(&mut rs);
    let m = rs.iter().find(|r| r.id == m.id).unwrap();
    assert_eq!(m.superseded_by.as_deref(), Some(n.id.as_str()));
}

/// Third review, A: the refusal names the resolution also when it joins two
/// decisions by its topic alone.
#[test]
fn a_joining_resolution_without_replaces_is_named() {
    use crate::record::tests::rec;
    let mut one = rec("s1", "2026-12-01T10:00:00.000Z", 1, "general", "d");
    let mut two = rec("s2", "2026-12-02T10:00:00.000Z", 1, "general", "d");
    for r in [&mut one, &mut two] {
        r.rejected = Some("2026-12-09T10:00:00Z".into());
    }
    let mut x = rec("s3", "2026-12-03T10:00:00.000Z", 1, "general", "x");
    let mut y = rec("s4", "2026-12-04T10:00:00.000Z", 1, "general", "y");
    x.replaces = Some(one.id.clone());
    y.replaces = Some(two.id.clone());
    let n = rec("s5", "2026-12-05T10:00:00.000Z", 7, "general", "d");
    let said = crate::note::joining_replaces(&[one, two, x, y], &[n]);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].starts_with("resolution for message 7 (d):"),
        "{said:?}"
    );
}

/// Third review, B: one statement that settles two live decisions: the way
/// the refusal names ends with one current record. An older statement does
/// not settle them, and is not told that way.
#[test]
fn one_statement_that_settles_two_decisions_can_be_noted() {
    let (w, berlin, _) = two_live();
    let e = w
        .replace("s-old", "salary", PAY_OLD, &berlin.id, By::Full)
        .unwrap_err()
        .to_string();
    assert!(!e.contains("without `replaces` first"), "{e}");
    let e = w
        .replace("s-three", "salary", J_MUNICH, &berlin.id, By::Full)
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("without `replaces` first") && e.contains("reread: true, attended"),
        "{e}"
    );
    w.decide("s-three", "general", "salary", J_MUNICH, 1, By::Full)
        .unwrap();
    assert_eq!(w.current("general").len(), 2);
    w.reread("s-three", "general", "salary", J_MUNICH, Some(&berlin.id))
        .unwrap();
    let current = w.current("general");
    assert_eq!(current.len(), 1, "{current:#?}");
    assert_eq!(current[0].quote, J_MUNICH);
}
