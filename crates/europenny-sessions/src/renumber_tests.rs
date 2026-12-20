//! The one-time renumbering (docs/SESSIONS.md, "Messages typed while the
//! assistant worked"), on a store a test builds under the earlier count, in
//! a temporary folder. Names and words are invented.

use std::path::PathBuf;

use europenny_intake::{IntakeConfig, read_journal};
use serde_json::json;

use crate::renumber::{Fits, Numbering, end_fits, quote_fits};
use crate::transcript::EARLIER_RULES;
use crate::transcript::tests::{echo, queued, reply, typed};
use crate::*;

const NOW: &str = "2026-12-18T10:00:00.000Z";
const LATER: &str = "2026-12-19T10:00:00.000Z";
const ID: &str = "s-moved";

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
        std::fs::create_dir_all(data.join("_europenny")).unwrap();
        std::fs::create_dir_all(root.join("project-a")).unwrap();
        let r = root.to_string_lossy().replace('\\', "/");
        std::fs::write(
            data.join("_europenny/europenny.toml"),
            format!("[sessions]\nroots = [\"{r}\"]\n"),
        )
        .unwrap();
        World {
            _tmp: tmp,
            data,
            root,
        }
    }

    fn path(&self, id: &str) -> PathBuf {
        self.root.join("project-a").join(format!("{id}.jsonl"))
    }

    fn write(&self, id: &str, lines: &[String], append: bool) {
        use std::io::Write as _;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(append)
            .write(true)
            .truncate(!append)
            .open(self.path(id))
            .unwrap();
        f.write_all((lines.join("\n") + "\n").as_bytes()).unwrap();
    }

    fn entry(&self, id: &str) -> QueueEntry {
        read_queue(&self.data)
            .unwrap()
            .entries
            .into_iter()
            .find(|e| e.session_id == id)
            .unwrap()
    }

    /// Read the session's digest and note one record from it.
    fn note(&self, id: &str, topic: &str, quote: &str, position: usize) {
        let d = session_digest(&self.data, id, DigestRequest::default()).unwrap();
        note_session(
            &IntakeConfig::new(&self.data),
            &serde_json::from_value(json!({
                "session": id, "stamp": d.stamp,
                "resolutions": [{"area": "wohnen", "kind": "decision", "topic": topic,
                    "text": "Decided.", "quote": quote, "position": position}]
            }))
            .unwrap(),
            NOW,
            By::Full,
        )
        .unwrap();
    }

    /// Every file of the store, by path: what a dry run must leave alone.
    fn files(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut stack = vec![self.data.join("_europenny")];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if !p.to_string_lossy().contains("journal") {
                    out.push((
                        p.to_string_lossy().into_owned(),
                        std::fs::read_to_string(&p).unwrap_or_default(),
                    ));
                }
            }
        }
        out.sort();
        out
    }
}

fn day(h: u32, m: u32) -> String {
    format!("2026-12-10T{h:02}:{m:02}:00Z")
}

/// Earlier count: 1 Umzug, 2 Jahr, 3 zwei Jahre. Current count: 1 Umzug,
/// 2 (typed while working), 3 Jahr, 4 zwei Jahre, 5 (typed while working).
fn part_a() -> Vec<String> {
    vec![
        typed("Wir planen den Umzug.", &day(9, 0)),
        reply("Ich sehe nach.", &day(9, 1), None),
        queued(
            json!("und wir nehmen den kleinen wagen."),
            "prompt",
            "human",
            &day(9, 2),
        ),
        echo("und wir nehmen den kleinen wagen.", &day(9, 3)),
        reply("Notiert.", &day(9, 4), None),
        typed("Wir bleiben noch ein Jahr in der Wohnung.", &day(9, 10)),
        reply("Gut.", &day(9, 11), None),
    ]
}

fn part_b() -> Vec<String> {
    vec![
        typed("Wir bleiben doch zwei Jahre in der Wohnung.", &day(10, 0)),
        reply("Ich trage es ein.", &day(10, 1), None),
        queued(
            json!("ach, und der keller bleibt."),
            "prompt",
            "human",
            &day(10, 2),
        ),
        echo("ach, und der keller bleibt.", &day(10, 3)),
        reply("Erledigt.", &day(10, 4), None),
    ]
}

/// The store as the earlier count left it: two notes, two records (the
/// second supersedes the first), a project whose origin and evidence point
/// at them, the queue's read mark, an archive cut by parser 1.
fn earlier_store(w: &World) {
    EARLIER_RULES.with(|c| c.set(true));
    w.write(ID, &part_a(), false);
    sweep(&w.data, NOW, false).unwrap();
    w.note(ID, "stay", "Wir bleiben noch ein Jahr in der Wohnung.", 2);
    w.write(ID, &part_b(), true);
    sweep(&w.data, NOW, false).unwrap();
    w.note(ID, "stay", "Wir bleiben doch zwei Jahre in der Wohnung.", 3);
    EARLIER_RULES.with(|c| c.set(false));
    let records = read_records(&w.data).unwrap();
    let mut ids: Vec<String> = records.iter().map(|r| r.id.clone()).collect();
    ids.sort();
    let mut want = vec![record_id(ID, 2, "stay"), record_id(ID, 3, "stay")];
    want.sort();
    assert_eq!(ids, want, "built under the earlier count");
    assert_eq!(w.entry(ID).read_position, Some(3));
    // The registry, as a project set up from the first record would be.
    let project = Project {
        slug: "move".into(),
        title: "Umzug".into(),
        goal: "Die Wohnung behalten.".into(),
        state: ProjectState::Active,
        since: "2026-12-10T00:00:00Z".into(),
        ended: None,
        began: None,
        finished: None,
        where_: vec![],
        created_by: Some("full".into()),
        session: Some(ID.into()),
        end_reason: None,
        distinct_from: vec![],
        history: vec![],
        evidence: vec![record_id(ID, 2, "stay")],
        origin: Some(Origin {
            session: ID.into(),
            position: 2,
            quote: "Wir bleiben noch ein Jahr in der Wohnung.".into(),
        }),
    };
    std::fs::write(
        w.data.join(PROJECTS_FILE),
        render_projects(std::slice::from_ref(&project)),
    )
    .unwrap();
    assert_eq!(read_projects(&w.data).unwrap(), [project]);
    // The archive was cut by parser 1.
    let a = archive_path(&w.data, ID);
    let text = std::fs::read_to_string(&a).unwrap();
    std::fs::write(&a, text.replace("\"parser\":2", "\"parser\":1")).unwrap();
    assert_eq!(
        read_archive(&w.data, ID)
            .unwrap()
            .unwrap()
            .latest()
            .unwrap()
            .parser,
        1
    );
}

#[test]
fn a_store_of_the_earlier_count_is_moved_once_to_the_same_messages() {
    let w = World::new();
    earlier_store(&w);
    // An unrelated session without stored positions, archived by parser 1:
    // the sweep archives it again.
    w.write("s-plain", &[typed("Hallo.", &day(11, 0))], false);
    sweep(&w.data, NOW, false).unwrap();
    let plain = archive_path(&w.data, "s-plain");
    let t = std::fs::read_to_string(&plain).unwrap();
    std::fs::write(&plain, t.replace("\"parser\":2", "\"parser\":1")).unwrap();

    // The dry run reports and writes nothing.
    let before = w.files();
    let dry = renumber(&w.data, LATER, true).unwrap();
    assert_eq!(w.files(), before, "a dry run writes nothing");
    assert_eq!(dry.moved.len(), 1, "{dry:?}");
    let m = &dry.moved[0];
    let mut pairs: Vec<(usize, usize)> = m.records.iter().map(|r| (r.2, r.3)).collect();
    pairs.sort();
    assert_eq!(pairs, [(2, 3), (3, 4)]);
    assert_eq!((m.queued, m.blocks), (2, 2));
    assert_eq!(m.inside_noted, [2, 5]);
    assert_eq!(m.read_position, Some((3, 5)));
    assert_eq!(m.origins, ["move"]);
    assert_eq!((dry.archived, dry.rearchive), (1, 1));
    let text = dry.render_text();
    assert!(text.contains("dry run, nothing written"), "{text}");
    assert!(text.contains("message 2 -> 3"), "{text}");
    assert!(text.contains("an attended re-read"), "{text}");

    // The run.
    let done = renumber(&w.data, LATER, false).unwrap();
    assert_eq!(done.moved, dry.moved);
    let records = read_records(&w.data).unwrap();
    let by_quote = |q: &str| records.iter().find(|r| r.quote.contains(q)).unwrap();
    let (first, second) = (by_quote("ein Jahr"), by_quote("zwei Jahre"));
    assert_eq!(first.id, record_id(ID, 3, "stay"));
    assert_eq!(first.position, 3);
    assert_eq!(second.id, record_id(ID, 4, "stay"));
    assert_eq!(second.position, 4);
    assert_eq!(first.superseded_by.as_deref(), Some(second.id.as_str()));
    // Each record points at the message it quoted, under the current count.
    let t = read_transcript_file(&w.path(ID), u64::MAX, Some(ID)).unwrap();
    for r in &records {
        let m = t.message(r.position).unwrap();
        assert!(m.holds_quote(&r.quote), "{r:?}");
        assert_eq!(m.time, r.stated);
    }
    let p = &read_projects(&w.data).unwrap()[0];
    assert_eq!(p.evidence, std::slice::from_ref(&first.id));
    assert_eq!(p.origin.as_ref().unwrap().position, 3);
    // The note blocks: ranges and resolutions under the current count.
    let notes = parse_note_file(
        &std::fs::read_to_string(w.data.join(format!("_europenny/sessions/notes/{ID}.md")))
            .unwrap(),
    )
    .unwrap();
    let ranges: Vec<(usize, Option<usize>)> = notes
        .iter()
        .map(|b| (b.after_position, b.to_position))
        .collect();
    assert_eq!(ranges, [(0, Some(3)), (3, Some(5))]);
    let rs: Vec<(String, usize)> = notes
        .iter()
        .flat_map(|b| b.resolutions.iter().map(|r| (r.id.clone(), r.position)))
        .collect();
    assert_eq!(rs, [(first.id.clone(), 3), (second.id.clone(), 4)]);
    let log = std::fs::read_to_string(w.data.join("_europenny/sessions/logs/wohnen.md")).unwrap();
    assert!(
        log.contains(&second.id) && !log.contains(&record_id(ID, 2, "stay")),
        "{log}"
    );
    // The read mark: nothing typed beyond it, nothing offered again.
    let e = w.entry(ID);
    assert_eq!(e.read_position, Some(5));
    let (n, h) = noted_part(&e).unwrap();
    let t = read_transcript_file_at(&w.path(ID), u64::MAX, Some(ID), &[n]).unwrap();
    assert_eq!(beyond_noted(&t, n, &h), Beyond::Nothing);
    // The archive: a new stretch by the current rules, with the messages
    // typed while working marked.
    let a = read_archive(&w.data, ID).unwrap().unwrap();
    let s = a.latest().unwrap();
    assert_eq!(s.parser, PARSER_VERSION);
    let queued: Vec<usize> = s
        .messages
        .iter()
        .filter(|m| m.queued)
        .map(|m| m.position)
        .collect();
    assert_eq!(queued, [2, 5]);
    // The plain session is archived again by the next sweep.
    assert_eq!(w.entry("s-plain").archived, None);
    sweep(&w.data, LATER, false).unwrap();
    let a = read_archive(&w.data, "s-plain").unwrap().unwrap();
    assert_eq!(a.latest().unwrap().parser, PARSER_VERSION);
    // One run log line, naming the new ids.
    let j = read_journal(&w.data).unwrap();
    let line = j
        .entries
        .iter()
        .find(|e| e.op == "session_renumber")
        .unwrap();
    assert!(line.ids.contains(&second.id), "{line:?}");
    assert!(!line.detail.as_deref().unwrap_or("").contains("Wohnung"));

    // A second run moves nothing and writes nothing.
    let after = w.files();
    let again = renumber(&w.data, LATER, false).unwrap();
    assert!(again.moved.is_empty(), "{again:?}");
    assert!(again.kept.is_empty(), "{again:?}");
    assert_eq!(again.unchanged, 1);
    assert!(again.written.is_empty());
    assert_eq!(w.files(), after);
}

#[test]
fn what_cannot_be_placed_is_left_as_it_is() {
    let w = World::new();
    earlier_store(&w);
    // A transcript rewritten since its notes: left whole, with the reason.
    let path = w.path(ID);
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("Umzug", "Umbau")).unwrap();
    let before = w.files();
    let rep = renumber(&w.data, LATER, false).unwrap();
    assert!(rep.moved.is_empty());
    assert_eq!(rep.kept.len(), 1, "{rep:?}");
    assert!(rep.kept[0].1.contains("rewritten"), "{rep:?}");
    // Its queue entry asks for an attended re-read.
    let e = w.entry(ID);
    assert_eq!(e.state, State::Rewritten);
    assert!(
        e.reason
            .as_deref()
            .is_some_and(|r| r.contains("the renumbering left it") && r.contains("reread"))
    );
    assert_eq!(
        w.files()
            .into_iter()
            .filter(|(p, _)| !p.ends_with("queue.jsonl"))
            .collect::<Vec<_>>(),
        before
            .into_iter()
            .filter(|(p, _)| !p.ends_with("queue.jsonl"))
            .collect::<Vec<_>>()
    );
    // A gone transcript: its archive and its records keep the earlier
    // count, which agree with each other.
    std::fs::remove_file(&path).unwrap();
    let rep = renumber(&w.data, LATER, true).unwrap();
    assert!(rep.kept[0].1.contains("gone"), "{rep:?}");
    assert!(rep.render_text().contains("left as it is: s-moved"));
}

#[test]
fn an_id_collision_leaves_only_its_session_and_archiving_off_archives_nothing() {
    let w = World::new();
    earlier_store(&w);
    // A second session that moves.
    w.write("s-other", &part_a(), false);
    EARLIER_RULES.with(|c| c.set(true));
    sweep(&w.data, NOW, false).unwrap();
    w.note(
        "s-other",
        "keep",
        "Wir bleiben noch ein Jahr in der Wohnung.",
        2,
    );
    EARLIER_RULES.with(|c| c.set(false));
    // The first session already holds, at its new position, a copy of a
    // record it would move there: two records would share one id.
    let mut rs = read_records(&w.data).unwrap();
    let mut copy = rs
        .iter()
        .find(|r| r.session == ID && r.position == 3)
        .unwrap()
        .clone();
    copy.position = 4;
    copy.id = record_id(ID, 4, &copy.topic);
    rs.push(copy);
    std::fs::write(w.data.join(DECISIONS_FILE), render_decisions(&rs)).unwrap();
    std::fs::write(
        w.data.join("_europenny/europenny.toml"),
        format!(
            "[sessions]\nroots = [\"{}\"]\narchive = false\n",
            w.root.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    let dry = renumber(&w.data, LATER, true).unwrap();
    assert_eq!(dry.kept.len(), 1, "{dry:?}");
    assert_eq!(dry.kept[0].0, ID);
    assert!(dry.kept[0].1.contains("two records would carry the id"));
    let moved: Vec<&str> = dry.moved.iter().map(|m| m.session.as_str()).collect();
    assert_eq!(moved, ["s-other"]);
    assert_eq!(dry.archived, 0, "archiving is off");
    let done = renumber(&w.data, LATER, false).unwrap();
    assert_eq!(done.moved, dry.moved);
    assert_eq!(w.entry(ID).state, State::Rewritten);
    // The other session moved (its statement is the first session's record,
    // `also_in`, so only its note and read mark carry positions).
    assert_eq!(w.entry("s-other").read_position, Some(3));
    assert_ne!(w.entry("s-other").state, State::Rewritten);
}

#[test]
fn the_two_counts_are_told_apart_on_the_transcript() {
    let lines = [part_a(), part_b()].concat();
    let t = read_transcript(
        (lines.join("\n") + "\n").as_bytes(),
        u64::MAX,
        MAX_LINE_BYTES,
        None,
    )
    .unwrap();
    let n = Numbering::of(&t);
    assert_eq!(n.queued(), 2);
    assert_eq!(n.current_of(0), Some(0));
    assert_eq!(n.current_of(2), Some(3));
    assert_eq!(n.current_of(3), Some(4));
    assert_eq!(n.current_of(4), None);
    assert_eq!(
        n.earlier_message(2).unwrap().display(),
        "Wir bleiben noch ein Jahr in der Wohnung."
    );
    assert_eq!(
        n.current_message(2).unwrap().display(),
        "und wir nehmen den kleinen wagen."
    );
    let jahr = "Wir bleiben noch ein Jahr in der Wohnung.";
    assert_eq!(quote_fits(&n, 2, jahr, None), Fits::Earlier);
    assert_eq!(quote_fits(&n, 3, jahr, None), Fits::Current);
    assert_eq!(quote_fits(&n, 1, "Wir planen den Umzug.", None), Fits::Both);
    assert_eq!(quote_fits(&n, 2, "nirgends.", None), Fits::Neither);
    // The time decides as well.
    let stated = n.earlier_message(2).unwrap().time.clone();
    assert_eq!(
        quote_fits(&n, 2, jahr, Some("2026-01-01T00:00:00.000Z")),
        Fits::Neither
    );
    assert_eq!(quote_fits(&n, 2, jahr, stated.as_deref()), Fits::Earlier);
    // A range end is the last message within the part its note read.
    let all = t.read_bytes;
    assert_eq!(n.last_within(all, true), 3);
    assert_eq!(n.last_within(all, false), 5);
    assert_eq!(end_fits(&n, 3, all), Fits::Earlier);
    assert_eq!(end_fits(&n, 5, all), Fits::Current);
    let first = t.messages[0].end;
    assert_eq!(end_fits(&n, 1, first), Fits::Both);
    assert_eq!(end_fits(&n, 4, all), Fits::Neither);
    assert!(
        RenumberReport::default()
            .render_text()
            .contains("0 sessions moved")
    );
}
