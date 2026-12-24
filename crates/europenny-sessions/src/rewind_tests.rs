//! Messages a Claude Code chat was rewound before, from the transcript to
//! the archive, the digest and a note. Synthetic transcripts, in the shape
//! the client writes: every line names the one before it.

use std::path::PathBuf;

use serde_json::{Value, json};

use crate::archive::ArchiveLine;
use crate::transcript::MAX_LINE_BYTES;
use crate::*;

const NOW: &str = "2026-12-20T12:00:00.000Z";
const ID: &str = "s-rewound";
const BOAT: &str = "We sell the boat in May.";
const CAR: &str = "I decided to sell my car.";
const PRICE: &str = "Not under 4000.";

/// The line `id` after `up` (none: the start), `n` minutes into the chat.
fn row(id: &str, up: &str, n: u32, more: Value) -> String {
    let mut o = json!({"uuid": id, "parentUuid": (!up.is_empty()).then_some(up),
        "sessionId": ID, "timestamp": format!("2026-12-20T10:{n:02}:00.000Z"),
        "cwd": "/model/project", "isSidechain": false});
    let all = o.as_object_mut().unwrap();
    all.extend(more.as_object().unwrap().clone());
    o.to_string()
}

pub(crate) fn typed(id: &str, up: &str, n: u32, words: Value) -> String {
    let more = json!({"type": "user", "promptSource": "typed", "origin": {"kind": "human"},
        "message": {"role": "user", "content": words}});
    row(id, up, n, more)
}

fn reply(id: &str, up: &str, n: u32, words: &str) -> String {
    let more = json!({"type": "assistant", "message": {"role": "assistant",
        "content": [{"type": "text", "text": words}]}});
    row(id, up, n, more)
}

fn done(id: &str, up: &str, n: u32) -> String {
    let more = json!({"type": "system", "subtype": "turn_duration", "durationMs": 1});
    row(id, up, n, more)
}

/// The client's line with the first message after a rewind.
pub(crate) fn rewound() -> String {
    json!({"type": "last-prompt", "explicit": true, "sessionId": ID,
        "leafUuid": "00000000-0000-0000-0000-000000000000"})
    .to_string()
}

/// Two turns, the second one about the car.
pub(crate) fn chat() -> Vec<String> {
    vec![
        typed("m1", "", 1, json!(BOAT)),
        reply("a1", "m1", 2, "And the car?"),
        done("d1", "a1", 2),
        typed("m2", "d1", 3, json!(CAR)),
        reply("a2", "m2", 4, "Noted, for how much?"),
        done("d2", "a2", 4),
    ]
}

fn read(lines: &[String]) -> Transcript {
    let text = lines.join("\n") + "\n";
    read_transcript(text.as_bytes(), u64::MAX, MAX_LINE_BYTES, Some(ID)).unwrap()
}

/// The words that count, and how many were taken back and kept aside.
fn left(lines: &[String]) -> (Vec<String>, u64, u64) {
    let t = read(lines);
    let words = t.messages.iter().map(TypedMessage::own_text);
    let words = words.filter(|w| !w.is_empty()).collect();
    (words, t.stats.taken_back, t.stats.branched)
}

struct World {
    _tmp: tempfile::TempDir,
    data: PathBuf,
    path: PathBuf,
}

impl World {
    fn new() -> World {
        let tmp = tempfile::tempdir().unwrap();
        let (data, root) = (tmp.path().join("data"), tmp.path().join("chats"));
        std::fs::create_dir_all(data.join("auto")).unwrap();
        std::fs::create_dir_all(data.join("_europenny")).unwrap();
        std::fs::create_dir_all(root.join("p")).unwrap();
        let r = root.to_string_lossy().replace('\\', "/");
        let set = format!("[sessions]\nroots = [\"{r}\"]\n");
        std::fs::write(data.join("_europenny/europenny.toml"), set).unwrap();
        let path = root.join("p").join(format!("{ID}.jsonl"));
        World {
            _tmp: tmp,
            data,
            path,
        }
    }

    fn put(&self, lines: &[String]) -> SweepReport {
        std::fs::write(&self.path, lines.join("\n") + "\n").unwrap();
        sweep(&self.data, NOW, false).unwrap()
    }

    fn digest(&self) -> SessionDigest {
        session_digest(&self.data, ID, DigestRequest::default()).unwrap()
    }

    fn note(&self, stamp: &str, position: usize, quote: &str) -> Result<NoteOutcome, SessionError> {
        let d = json!({"session": ID, "stamp": stamp,
            "resolutions": [{"area": "auto", "kind": "decision", "topic": "car",
                "text": "The person decided about the car.", "quote": quote,
                "position": position}]});
        note_session(
            &europenny_intake::IntakeConfig::new(&self.data),
            &serde_json::from_value(d).unwrap(),
            NOW,
            By::Full,
        )
    }

    fn searched(&self) -> Vec<String> {
        let c = archived_chats(&self.data).unwrap();
        let words = c.messages().map(|m| m.text.clone());
        words.filter(|t| !t.is_empty()).collect()
    }

    fn raw(&self) -> String {
        std::fs::read_to_string(archive_path(&self.data, ID)).unwrap()
    }
}

#[test]
fn a_rewound_message_keeps_its_place_without_words() {
    let paste = json!([{"type": "text",
        "text": format!("{CAR}\n<pasted_content>\nIBAN of the buyer\n</pasted_content>")}]);
    let mut lines = chat();
    lines[3] = typed("m2", "d1", 3, paste);
    lines.push(typed("m3", "d1", 5, json!(PRICE)));
    lines.push(rewound());
    let t = read(&lines);
    let m = t.message(2).unwrap();
    assert!(m.taken_back && m.pastes.is_empty() && m.pasted().next().is_none());
    assert_eq!(m.check_quote(CAR), QuoteCheck::NotFound);
    // The next one answers what the first one taken back did.
    let next = t.message(3).unwrap();
    assert_eq!(next.asked.as_deref(), Some("And the car?"));
    assert_eq!(left(&lines), (vec![BOAT.into(), PRICE.into()], 1, 0));
    // A rewind over several turns, what was typed while it worked, and an
    // earlier rewind; then one to the very start.
    let queued = json!({"type": "attachment", "attachment": {"type": "queued_command",
        "prompt": "And the anchor.", "commandMode": "prompt", "origin": {"kind": "human"}}});
    lines.push(reply("a3", "m3", 6, "Fine."));
    lines.push(row("q3", "a3", 6, queued));
    lines.push(typed("m4", "q3", 7, json!("Cash only.")));
    lines.push(typed("m5", "d1", 8, json!("Keep both.")));
    lines.push(rewound());
    assert_eq!(left(&lines), (vec![BOAT.into(), "Keep both.".into()], 4, 0));
    let t = read(&lines);
    let last = t.messages.last().unwrap();
    assert_eq!(
        (last.position, last.asked.as_deref()),
        (6, Some("And the car?"))
    );
    // What the client puts before the message does not hide it.
    lines.push(row(
        "h",
        "",
        9,
        json!({"type": "attachment", "attachment": {"type": "date"}}),
    ));
    lines.push(typed("m6", "h", 9, json!("Start over.")));
    lines.push(rewound());
    assert_eq!(left(&lines), (vec!["Start over.".into()], 6, 0));
}

/// What branches or breaks the chain and is no rewind, or not surely one:
/// every word stays.
#[test]
fn a_branch_that_is_no_rewind_takes_nothing_back() {
    let all = |more: &str| vec![BOAT.to_string(), CAR.into(), more.into()];
    // The client's line is missing: kept, and said.
    let mut lines = chat();
    lines.push(typed("m3", "d1", 5, json!(PRICE)));
    assert_eq!(left(&lines), (all(PRICE), 0, 1));
    // It comes with a later message: not this one's.
    lines.push(typed("m4", "m3", 6, json!("Cash.")));
    lines.push(rewound());
    assert_eq!(left(&lines).1, 0);
    // The other branch goes on after the rewind: two windows on one chat.
    let mut lines = chat();
    lines.push(typed("m3", "d1", 5, json!(PRICE)));
    lines.push(rewound());
    lines.push(typed("m4", "d2", 6, json!("Cash.")));
    let (words, back, aside) = left(&lines);
    assert_eq!((words.len(), back, aside), (4, 0, 1));
    // A compaction: a new start that names the line before it.
    let mut lines = chat();
    lines.push(row(
        "c",
        "",
        5,
        json!({"type": "system", "subtype": "compact_boundary",
        "logicalParentUuid": "d2"}),
    ));
    lines.push(row(
        "s",
        "c",
        5,
        json!({"type": "user", "isCompactSummary": true,
        "message": {"role": "user", "content": "Summary."}}),
    ));
    lines.push(typed("m3", "s", 6, json!(PRICE)));
    assert_eq!(left(&lines), (all(PRICE), 0, 0));
    // Parallel calls whose results branch, with a message typed meanwhile.
    let result = |id: &str, up: &str| {
        row(
            id,
            up,
            5,
            json!({"type": "user", "message": {"role": "user", "content": [
            {"type": "tool_result", "content": "ok"}]}}),
        )
    };
    let queued = json!({"type": "attachment", "attachment": {"type": "queued_command",
        "prompt": PRICE, "commandMode": "prompt", "origin": {"kind": "human"}}});
    let mut lines = chat();
    lines.extend([
        reply("t1", "d2", 5, "One."),
        reply("t2", "t1", 5, "Two."),
        result("r1", "t1"),
        row("q", "r1", 5, queued),
        result("r2", "t2"),
        typed("m4", "r2", 6, json!("Go on.")),
        rewound(),
    ]);
    let (words, back, aside) = left(&lines);
    assert_eq!((words.len(), back, aside), (4, 0, 0));
    // A line between that cannot be read: nothing is judged.
    let mut lines = chat();
    lines.push(typed("m3", "lost", 5, json!(PRICE)));
    lines.push(rewound());
    assert_eq!(left(&lines).1, 0);
    // An error, and the same said again after it.
    let mut lines = chat();
    lines.push(reply("e", "d2", 5, "API Error"));
    lines.push(typed("m3", "e", 6, json!(CAR)));
    assert_eq!(left(&lines), (all(CAR), 0, 0));
}

/// Archived, noted, then rewound: the archive is only added to, the words
/// count for nothing, the record and the positions stay.
#[test]
fn words_archived_before_a_rewind_are_no_evidence() {
    let w = World::new();
    let mut lines = chat();
    w.put(&lines);
    let stamp = w.digest().stamp;
    w.note(&stamp, 2, CAR).unwrap();
    let noted = read_records(&w.data).unwrap();
    let first = w.raw();
    assert_eq!(w.searched(), [BOAT, CAR]);
    // The message after the rewind is there before the client's line.
    lines.push(typed("m3", "d1", 5, json!(PRICE)));
    w.put(&lines);
    let d = w.digest().render_text();
    assert!(d.contains("1 messages stand on a side branch"), "{d}");
    assert_eq!(w.searched(), [BOAT, CAR, PRICE]);
    lines.push(rewound());
    lines.push(reply("a3", "m3", 6, "Fine."));
    let rep = w.put(&lines);
    assert_eq!(rep.archive.stretches, 0);
    assert_eq!(w.searched(), [BOAT, PRICE]);
    assert!(w.raw().starts_with(&first));
    assert_eq!(read_records(&w.data).unwrap(), noted);
    let d = w.digest();
    let text = d.render_text();
    assert!(text.contains("1 messages were taken back") && !text.contains("side branch"));
    for s in [&stamp, &d.stamp] {
        assert!(w.note(s, 2, CAR).is_err());
    }
    // From the archive alone, and with a later message.
    lines.push(typed("m4", "a3", 7, json!("Cash only.")));
    w.put(&lines);
    std::fs::remove_file(&w.path).unwrap();
    sweep(&w.data, NOW, false).unwrap();
    assert_eq!(w.searched(), [BOAT, PRICE, "Cash only."]);
    w.note(&w.digest().stamp, 3, PRICE).unwrap();
    assert_eq!(read_records(&w.data).unwrap().len(), 2);
}

/// A chat rewound and archived before the program knew rewinds is read once
/// more: no stretch starts, and stamps stay valid.
#[test]
fn an_earlier_archive_learns_of_its_rewinds() {
    let w = World::new();
    let mut lines = chat();
    lines.push(typed("m3", "d1", 5, json!(PRICE)));
    lines.push(rewound());
    // As the earlier version kept it: the words, and an older mark.
    w.put(&lines);
    let full = read(&chat());
    let old: Vec<String> = w
        .raw()
        .lines()
        .map(|l| match serde_json::from_str::<ArchiveLine>(l).unwrap() {
            ArchiveLine::Message(mut m) if m.position == 2 => {
                m.segments.clone_from(&full.messages[1].segments);
                m.taken_back = false;
                serde_json::to_string(&ArchiveLine::Message(m)).unwrap()
            }
            _ => l
                .replace("\"work\":3", "\"work\":2")
                .replace("\"taken_back\":1,", ""),
        })
        .collect();
    let old = old.join("\n") + "\n";
    std::fs::write(archive_path(&w.data, ID), &old).unwrap();
    assert_eq!(w.searched(), [BOAT, CAR, PRICE]);
    let rep = sweep(&w.data, NOW, false).unwrap();
    assert_eq!((rep.archive.reread, rep.archive.stretches), (1, 0));
    assert_eq!(w.searched(), [BOAT, PRICE]);
    assert!(w.raw().starts_with(&old));
    let a = read_archive(&w.data, ID).unwrap().unwrap();
    assert_eq!((a.stretches.len(), a.skipped), (1, 0));
    // Once only.
    let raw = w.raw();
    sweep(&w.data, NOW, false).unwrap();
    assert_eq!(w.raw(), raw);
}

fn queued(id: &str, up: &str, n: u32, words: &str) -> String {
    let more = json!({"type": "attachment", "attachment": {"type": "queued_command",
        "prompt": words, "commandMode": "prompt", "origin": {"kind": "human"}}});
    row(id, up, n, more)
}

/// Two windows and one rewind: which branch it left nothing tells.
#[test]
fn a_rewind_takes_back_one_branch_only() {
    let mut lines = chat();
    lines.push(typed("m3", "d1", 5, json!(PRICE)));
    lines.push(typed("m4", "d1", 6, json!("Cash.")));
    lines.push(rewound());
    let (words, back, aside) = left(&lines);
    assert_eq!((words.len(), back, aside), (4, 0, 2));
    // Told by where the chat goes on: the rewind went back to a line of the
    // second window.
    let mut lines = chat();
    lines.push(typed("m3", "d1", 5, json!(PRICE)));
    lines.push(done("d3", "m3", 5));
    lines.push(typed("m4", "d3", 6, json!("Cash.")));
    lines.push(typed("m5", "d3", 7, json!("Transfer.")));
    lines.push(rewound());
    let (words, back, aside) = left(&lines);
    assert_eq!((back, aside), (1, 1));
    assert_eq!(words, [BOAT, CAR, PRICE, "Transfer."]);
    // One line of the branch, and beside it what an earlier rewind left.
    let mut lines = chat();
    lines.push(typed("m3", "d1", 5, json!(PRICE)));
    lines.push(rewound());
    lines.push(typed("m4", "d1", 6, json!("Cash.")));
    lines.push(rewound());
    assert_eq!(left(&lines), (vec![BOAT.into(), "Cash.".into()], 2, 0));
}

/// The client's line belongs to the message just typed: once the assistant
/// answered, it is not that message's.
#[test]
fn a_late_line_of_the_client_takes_nothing_back() {
    let mut lines = chat();
    lines.push(typed("m3", "d1", 5, json!(PRICE)));
    lines.push(reply("a3", "m3", 6, "Fine."));
    lines.push(reply("a4", "d2", 6, "And more."));
    lines.push(rewound());
    let (words, back, aside) = left(&lines);
    assert_eq!((words.len(), back, aside), (3, 0, 1));
}

#[test]
fn a_line_written_twice_is_taken_back_twice() {
    for late in [false, true] {
        let mut lines = chat();
        let copy = lines[3].clone();
        if !late {
            lines.push(copy.clone());
        }
        lines.push(typed("m3", "d1", 5, json!(PRICE)));
        lines.push(rewound());
        if late {
            lines.push(copy);
        }
        assert_eq!(left(&lines), (vec![BOAT.into(), PRICE.into()], 2, 0));
    }
}

/// A line of the old branch that cannot be read: what stands behind it is
/// kept, and counted.
#[test]
fn a_message_behind_an_unreadable_line_is_counted() {
    let mut lines = chat();
    lines[4] = "{broken".into();
    lines.push(typed("m3", "d2", 5, json!(PRICE)));
    lines.push(typed("m4", "d1", 6, json!("Cash.")));
    lines.push(rewound());
    let (words, back, aside) = left(&lines);
    assert_eq!((words.len(), back, aside), (4, 0, 2));
    // On the way to both: what stands before it is not on a side branch.
    let mut lines = chat();
    lines[1] = "{broken".into();
    lines.push(typed("m3", "d1", 5, json!(PRICE)));
    lines.push(rewound());
    assert_eq!(left(&lines), (vec![BOAT.into(), PRICE.into()], 1, 0));
}

/// What a message answers is what stands above it, not what another branch
/// said in between.
#[test]
fn a_message_answers_its_own_branch() {
    let mut lines = chat();
    lines.push(typed("m3", "d1", 5, json!(PRICE)));
    lines.push(rewound());
    lines.push(reply("a3", "m3", 6, "Shall I cancel the lease?"));
    lines.push(typed("m4", "d2", 7, json!("yes")));
    let t = read(&lines);
    let asked = |p: usize| t.message(p).unwrap().asked.clone().unwrap_or_default();
    assert_eq!(asked(4), "Noted, for how much?");
    assert_eq!(asked(3), "And the car?");
    assert_eq!(asked(2), "And the car?");
    // The lines of two windows, one after the other.
    let mut lines = chat();
    lines.extend([
        typed("m3", "d1", 5, json!(PRICE)),
        reply("a3", "m3", 6, "Cancel the lease?"),
        reply("b2", "d2", 6, "To whom?"),
        queued("q", "b2", 7, "To Mia."),
    ]);
    let t = read(&lines);
    assert_eq!(
        t.message(4).unwrap().asked.as_deref(),
        Some("Noted, for how much?\nTo whom?")
    );
}

/// Back on the old branch after a sweep took its words out: they are the
/// person's again, in the archive too.
#[test]
fn going_back_to_the_old_branch_restores_its_words() {
    let w = World::new();
    let mut lines = chat();
    w.put(&lines);
    lines.push(typed("m3", "d1", 5, json!(PRICE)));
    lines.push(rewound());
    w.put(&lines);
    assert_eq!(w.searched(), [BOAT, PRICE]);
    let first = w.raw();
    lines.push(typed("m4", "d2", 6, json!("Cash only.")));
    let rep = w.put(&lines);
    assert_eq!((rep.archive.messages, rep.archive.stretches), (1, 0));
    assert_eq!(w.searched(), [BOAT, CAR, PRICE, "Cash only."]);
    assert!(w.raw().starts_with(&first));
    let a = read_archive(&w.data, ID).unwrap().unwrap();
    assert_eq!(a.skipped, 0);
    let kept = a.latest().unwrap().transcript(ID, None).messages;
    assert_eq!(kept, read(&lines).messages);
    // Once, and again after another rewind.
    let raw = w.raw();
    sweep(&w.data, NOW, false).unwrap();
    assert_eq!(w.raw(), raw);
    lines.push(typed("m5", "d1", 7, json!("Keep both.")));
    lines.push(rewound());
    w.put(&lines);
    let left = read(&lines);
    let left: Vec<String> = left.messages.iter().map(TypedMessage::own_text).collect();
    let left: Vec<&String> = left.iter().filter(|x| !x.is_empty()).collect();
    assert_eq!(w.searched().iter().collect::<Vec<_>>(), left);
    // Archived first when it was taken back already.
    let w = World::new();
    let mut lines = chat();
    lines.push(typed("m3", "d1", 5, json!(PRICE)));
    lines.push(rewound());
    w.put(&lines);
    lines.push(typed("m4", "d2", 6, json!("Cash only.")));
    w.put(&lines);
    assert_eq!(w.searched(), [BOAT, CAR, PRICE, "Cash only."]);
}

/// The assistant's answer to a message taken back repeats what it said.
#[test]
fn the_digest_leaves_out_the_reply_to_a_message_taken_back() {
    let w = World::new();
    let mut lines = chat();
    lines[4] = reply("a2", "m2", 4, "You sell the car, noted.");
    lines.push(typed("m3", "d1", 5, json!(PRICE)));
    lines.push(rewound());
    lines.push(reply("a3", "m3", 6, "Fine."));
    w.put(&lines);
    let d = w.digest().render_text();
    assert!(!d.contains("sell the car") && d.contains("Fine."), "{d}");
}

/// After the upgrade: how many chats wait for the second read is said, and
/// a chat that was noted stays read.
#[test]
fn chats_that_wait_for_the_second_read_are_said() {
    let w = World::new();
    w.put(&chat());
    w.note(&w.digest().stamp, 2, CAR).unwrap();
    let waits = || {
        let c = coverage(&w.data).unwrap();
        let v = queue_view(&w.data).unwrap().coverage(1);
        assert_eq!((c.unread, c.partly_read, v.unread), (0, 0, 0));
        assert_eq!(c.lines(), v.lines());
        c.lines().iter().any(|l| l.contains("1 earlier chats wait"))
    };
    assert!(!waits());
    // Taken in by a digest first: not an earlier chat.
    let raw = w.raw();
    std::fs::write(archive_path(&w.data, ID), raw.replace(",\"work\":3", "")).unwrap();
    assert!(!waits());
    let old = raw.replace("\"work\":3", "\"work\":2");
    std::fs::write(archive_path(&w.data, ID), old).unwrap();
    assert!(waits());
    let rep = sweep(&w.data, NOW, false).unwrap();
    assert_eq!((rep.archive.reread, rep.unread), (1, 0));
    assert!(!waits());
}

/// A version that knows no rewinds took the chat in after the person went
/// back to the old branch: the second read gives the words back.
#[test]
fn the_second_read_restores_what_an_older_version_missed() {
    let w = World::new();
    let mut lines = chat();
    lines.push(typed("m3", "d1", 5, json!(PRICE)));
    lines.push(rewound());
    w.put(&lines);
    lines.push(typed("m4", "d2", 6, json!("Cash only.")));
    w.put(&lines);
    // As the older version leaves it: no such line, and its own mark.
    let old: Vec<String> = w
        .raw()
        .lines()
        .filter(|l| !l.contains("\"kind\":\"restored\""))
        .map(|l| l.replace("\"work\":3", "\"work\":2") + "\n")
        .collect();
    std::fs::write(archive_path(&w.data, ID), old.concat()).unwrap();
    assert_eq!(w.searched(), [BOAT, PRICE, "Cash only."]);
    let rep = sweep(&w.data, NOW, false).unwrap();
    assert_eq!((rep.archive.reread, rep.archive.stretches), (1, 0));
    let all = [BOAT, CAR, PRICE, "Cash only."];
    assert_eq!(w.searched(), all);
    assert!(w.raw().starts_with(&old.concat()));
    let raw = w.raw();
    sweep(&w.data, NOW, false).unwrap();
    assert_eq!(w.raw(), raw);
    std::fs::remove_file(&w.path).unwrap();
    sweep(&w.data, NOW, false).unwrap();
    assert_eq!(w.searched(), all);
    assert!(w.digest().render_text().contains(CAR));
}
