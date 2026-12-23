//! The project card on invented engagements: consulting for clients that do
//! not exist, noted as a chat notes itself.

use std::path::PathBuf;

use serde_json::{Value, json};

use crate::transcript::tests::typed;
use crate::*;

/// The time every note is written, unless a test says otherwise.
const NOW: &str = "2026-12-20T18:00:00.000Z";

/// A data folder with projects, and a folder of transcripts.
struct World {
    _tmp: tempfile::TempDir,
    data: PathBuf,
    root: PathBuf,
}

impl World {
    /// With the projects `slugs`, active.
    fn new(slugs: &[&str]) -> World {
        let tmp = tempfile::tempdir().unwrap();
        let (data, root) = (tmp.path().join("data"), tmp.path().join("transcripts"));
        std::fs::create_dir_all(data.join("_europenny")).unwrap();
        std::fs::create_dir_all(root.join("p")).unwrap();
        std::fs::write(
            data.join("_europenny/europenny.toml"),
            format!(
                "[sessions]\nroots = [\"{}\"]\n",
                root.to_string_lossy().replace('\\', "/")
            ),
        )
        .unwrap();
        let ps: Vec<Project> = slugs
            .iter()
            .map(|s| {
                let v = json!({"title": format!("{s} engagement"), "goal": format!("Bring {s} live."),
                    "state": "active", "since": "2026-10-01T08:00:00Z"});
                let mut p: Project = serde_json::from_value(v).unwrap();
                p.slug = s.to_string();
                p
            })
            .collect();
        std::fs::write(data.join(PROJECTS_FILE), render_projects(&ps)).unwrap();
        World {
            _tmp: tmp,
            data,
            root,
        }
    }

    /// The chat `id` as it stands: typed messages, each with its time.
    fn chat(&self, id: &str, said: &[(&str, &str)]) {
        let p = self.root.join("p").join(format!("{id}.jsonl"));
        let lines: Vec<String> = said.iter().map(|(t, at)| typed(t, at)).collect();
        std::fs::write(&p, lines.join("\n") + "\n").unwrap();
        let input =
            json!({"session_id": id, "transcript_path": p, "hook_event_name": "SessionEnd"});
        mark(&self.data, input.to_string().as_bytes(), NOW, false).unwrap();
        sweep(&self.data, NOW, false).unwrap();
    }

    fn stamp(&self, id: &str) -> String {
        let d = session_digest(&self.data, id, DigestRequest::default());
        d.unwrap().stamp
    }

    /// Notes `d` for the chat `id`, read to its end.
    fn note(&self, id: &str, mut d: Value) -> Result<NoteOutcome, SessionError> {
        d["session"] = json!(id);
        if d.get("stamp").is_none() {
            d["stamp"] = json!(self.stamp(id));
        }
        self.send(d, NOW, By::Full)
    }

    fn send(&self, d: Value, now: &str, by: By) -> Result<NoteOutcome, SessionError> {
        let cfg = europenny_intake::IntakeConfig::new(&self.data);
        note_session(&cfg, &serde_json::from_value(d).unwrap(), now, by)
    }

    fn card(&self, slug: &str) -> String {
        project_card(&self.data, slug).unwrap().render_text()
    }
}

/// 45 decisions and 14 chats with something open: what is open and what was
/// decided last stand on the card, which stays short.
#[test]
fn the_card_of_a_large_project_shows_what_is_open() {
    let w = World::new(&["birch"]);
    for i in 0..45 {
        let (id, at) = (
            format!("s-{i:02}"),
            format!("2026-{:02}-{:02}T09:00:00Z", 10 + i / 20, 1 + i % 20),
        );
        let quote = format!("For part {i} of the rollout we take the second variant.");
        w.chat(&id, &[(&quote, &at)]);
        let mut d = json!({"resolutions": [{"area": "projects/birch", "kind": "decision",
            "topic": format!("rollout-part-{i:02}"), "text": "Second variant.", "quote": quote, "position": 1}],
            "log": [{"area": "projects/birch", "done": format!("Built part {i}.")}]});
        if i % 3 == 0 || i > 43 {
            d["log"][0]["open"] =
                json!(format!("Check part {i} with the operations team at Birch."));
        }
        w.note(&id, d).unwrap();
    }
    let t = w.card("birch");
    assert!(t.chars().count() < 2_500, "{}: {t}", t.chars().count());
    // Of the newest ten blocks (35 to 44): 36, 39, 42 and 44.
    let open = t.find("open (4; the sessions' words):").unwrap();
    let decisions = t.find("newest decisions (5 of 45").unwrap();
    assert!(open < decisions, "{t}");
    for want in [
        "  2026-12-05: Check part 44 with",
        "  2026-11-17: Check part 36 with",
        "  12 more open lines in blocks before the newest 10",
        "rollout-part-44, 2026-12-05: \"For part 44 of the rollout",
        "rollout-part-40, 2026-12-01: \"",
        "also decided (40; decisions of projects/birch): rollout-part-39, ",
        "rollout-part-00\n",
        "last log 2026-12-05, session s-44:\n  done: Built part 44.\n",
    ] {
        assert!(t.contains(want), "{want}: {t}");
    }
    assert!(!t.contains("set up by") && !t.contains("changed 20"), "{t}");
    // Longer names make room; what is open never does.
    let mut card = project_card(&w.data, "birch").unwrap();
    for r in &mut card.current {
        r.topic = format!("{}-with-a-rather-long-name-for-a-topic", r.topic);
    }
    let long = card.render_text();
    assert!(long.chars().count() < 2_600, "{}", long.chars().count());
    assert!(
        long.contains("... ") && long.contains(" more\nlast log"),
        "{long}"
    );
    assert!(long.contains("Check part 36"), "{long}");
}

const AREA: &str = "projects/birch";

fn strand_of(w: &World, name: &str) -> Strand {
    let card = project_card(&w.data, "birch").unwrap();
    let all = card.strands.into_iter().chain(card.ended_strands);
    all.into_iter().find(|s| s.name == name).unwrap()
}

/// The life of a strand: opened with a promise, worked on, ended by the
/// person's word only, opened again.
#[test]
fn a_strand_lives_until_the_person_ends_it() {
    let w = World::new(&["birch"]);
    let said = "I promised Jo the export spec by the ninth of January.";
    let mut chat = vec![(said, "2026-12-10T09:00:00Z")];
    w.chat("s-1", &chat);
    let out = w
        .note("s-1", json!({"log": [
            {"area": AREA, "strand": "export-spec", "done": "Listed the fields.", "open": "Send the export spec.",
             "waits_for": "Me", "to": "Jo", "due": "2027-01-09"},
            {"area": AREA, "strand": "test-data", "done": "Asked for it.", "open": "Load the test data.", "waits_for": "Birch"},
            {"area": AREA, "done": "Tidied the folder."}]}))
        .unwrap();
    assert_eq!(
        out.strands[0],
        "strand birch / export-spec, 2026-12-10: Send the export spec. [due 2027-01-09, to Jo, waits for me]"
    );
    let t = w.card("birch");
    assert!(
        t.contains("open strands (2; the sessions' words):\n  export-spec, 2026-12-10: Send the export spec. [due 2027-01-09, to Jo, waits for me]\n  test-data, 2026-12-10: Load the test data. [waits for Birch]\n"),
        "{t}"
    );
    // A line without `open` leaves the text, the date and the promise.
    chat.push(("The format is CSV.", "2026-12-12T09:00:00Z"));
    w.chat("s-1", &chat);
    w.note(
        "s-1",
        json!({"log": [{"area": AREA, "strand": "export-spec", "done": "Fixed the format."}]}),
    )
    .unwrap();
    let s = strand_of(&w, "export-spec");
    assert_eq!(s.open.as_deref(), Some("Send the export spec."));
    assert_eq!(s.due.as_deref(), Some("2027-01-09"));
    assert!(s.line().ends_with("(last line 2026-12-12)"), "{}", s.line());
    // Ending: the person's words, checked, and never unattended.
    chat.push(("Sent it to Jo. What is next?", "2026-12-14T09:00:00Z"));
    w.chat("s-1", &chat);
    let end = |quote: Option<&str>| {
        let mut l = json!({"area": AREA, "strand": "export-spec", "done": "Spec is in docs/export.md.", "ended": true});
        if let Some(q) = quote {
            l["quote"] = json!(q);
        }
        json!({"session": "s-1", "stamp": w.stamp("s-1"), "log": [l]})
    };
    for (quote, why) in [
        (None, "ended needs quote"),
        (
            Some("Done, the spec went out."),
            "only the person ends a strand",
        ),
        (Some("What is next?"), "question"),
    ] {
        let e = w.send(end(quote), NOW, By::Full).unwrap_err().to_string();
        assert!(e.contains(why), "{why}: {e}");
    }
    let e = w.send(end(Some("Sent it to Jo.")), NOW, By::Unattended);
    assert!(e.unwrap_err().to_string().contains("only the person ends"));
    assert!(strand_of(&w, "export-spec").is_live());
    let out = w.send(end(Some("Sent it to Jo.")), NOW, By::Full).unwrap();
    assert_eq!(
        out.strands[0],
        "strand birch / export-spec ended: \"Sent it to Jo.\""
    );
    let t = w.card("birch");
    assert!(t.contains("ended strands: export-spec 2026-12-14\n"), "{t}");
    // A later line without `open` does not wake it; one with `open` does,
    // and the old promise is gone.
    chat.push(("The spec has a typo.", "2026-12-15T09:00:00Z"));
    w.chat("s-1", &chat);
    w.note(
        "s-1",
        json!({"log": [{"area": AREA, "strand": "export-spec", "done": "Found a typo."}]}),
    )
    .unwrap();
    assert!(!strand_of(&w, "export-spec").is_live());
    chat.push(("Jo needs two more fields.", "2026-12-16T09:00:00Z"));
    w.chat("s-1", &chat);
    let out = w
        .note("s-1", json!({"log": [{"area": AREA, "strand": "export-spec", "done": "Read the mail.", "open": "Add two fields."}]}))
        .unwrap();
    assert!(
        out.strands[0].contains("(open again; it had ended:"),
        "{:?}",
        out.strands
    );
    let s = strand_of(&w, "export-spec");
    assert!(s.is_live() && s.due.is_none() && s.to.is_none());
    // The log for people names the strand.
    let log = std::fs::read_to_string(w.data.join("_europenny/sessions/logs/projects__birch.md"));
    let log = log.unwrap();
    for want in [
        "- open (export-spec): Send the export spec.",
        "- due (export-spec): 2027-01-09",
        "- ended by the person's words (export-spec): Sent it to Jo.",
        "- done: Tidied the folder.",
    ] {
        assert!(log.contains(want), "{want}: {log}");
    }
    // Search shows how a strand stands now, not on the day of the line.
    let (lines, unreadable) = log_lines(&w.data).unwrap();
    assert_eq!(unreadable, 0);
    let first = lines
        .iter()
        .find(|l| l.done == "Listed the fields.")
        .unwrap();
    assert_eq!(
        first.strand_state.as_deref(),
        Some("open, newest line 2026-12-16")
    );
}

/// The order of writing does not decide: an older chat noted late, a chat
/// that ran on for days, a chat noted twice, and two at once.
#[test]
fn the_newest_line_is_the_one_said_last() {
    let w = World::new(&["birch"]);
    let line = |done: &str, open: &str| json!({"log": [{"area": AREA, "strand": "go-live", "done": done, "open": open}]});
    // One chat over six days; its first part is noted when it is over.
    w.chat(
        "s-long",
        &[
            ("We go live in March.", "2026-12-01T09:00:00Z"),
            ("Good morning again.", "2026-12-07T09:00:00Z"),
        ],
    );
    let whole = w.stamp("s-long");
    let first = {
        let p = w.root.join("p/s-long.jsonl");
        let text = std::fs::read(&p).unwrap();
        let end = text.iter().position(|b| *b == b'\n').unwrap() + 1;
        format!("{end}:{}", &europenny_facts::sha256_hex(&text[..end])[..20])
    };
    w.chat(
        "s-mid",
        &[("We go live in April after all.", "2026-12-04T09:00:00Z")],
    );
    w.note("s-mid", line("Moved it.", "Prepare for April."))
        .unwrap();
    let mut d = line("Planned.", "Prepare for March.");
    d["stamp"] = json!(first);
    let out = w.note("s-long", d).unwrap();
    assert!(
        out.strands[0].contains("older than the newest one"),
        "{:?}",
        out.strands
    );
    assert_eq!(
        strand_of(&w, "go-live").open.as_deref(),
        Some("Prepare for April.")
    );
    // Its second part is the newest.
    let mut d = line("Checked.", "Book the room for April.");
    d["stamp"] = json!(whole);
    w.note("s-long", d).unwrap();
    assert_eq!(
        strand_of(&w, "go-live").open.as_deref(),
        Some("Book the room for April.")
    );
    // Read again from the start: the lines it replaces are gone.
    let mut d = line("Read again.", "Book the big room.");
    d["reread"] = json!(true);
    w.note("s-long", d).unwrap();
    let s = strand_of(&w, "go-live");
    assert_eq!(
        (s.open.as_deref(), s.done.as_str()),
        (Some("Book the big room."), "Read again.")
    );
    // Two chats write at once: both lines are kept, the one said last counts.
    let texts: Vec<String> = (0..6)
        .map(|i| format!("Point {i} for the start."))
        .collect();
    for (i, t) in texts.iter().enumerate() {
        w.chat(
            &format!("s-par-{i}"),
            &[(t, &format!("2026-12-1{i}T09:00:00Z"))],
        );
    }
    std::thread::scope(|scope| {
        for i in (0..6).rev() {
            let (w, line) = (&w, &line);
            scope.spawn(move || {
                w.note(
                    &format!("s-par-{i}"),
                    line(&format!("Step {i}."), &format!("Open {i}.")),
                )
                .unwrap()
            });
        }
    });
    assert_eq!(strand_of(&w, "go-live").open.as_deref(), Some("Open 5."));
    let (lines, _) = log_lines(&w.data).unwrap();
    assert_eq!(
        lines.iter().filter(|l| l.done.starts_with("Step")).count(),
        6
    );
}

/// What a strand's line is refused for, and what becomes of one whose
/// project is not set up.
#[test]
fn a_strand_line_is_checked() {
    let w = World::new(&["birch"]);
    w.chat("s-1", &[("Let us begin.", "2026-12-10T09:00:00Z")]);
    w.note("s-1", json!({"log": [{"area": AREA, "strand": "audit-export", "done": "x", "open": "Write it."}]}))
        .unwrap();
    w.chat("s-2", &[("Go on with the export.", "2026-12-11T09:00:00Z")]);
    let l = |v: Value| {
        let mut l = json!({"area": AREA, "done": "x"});
        l.as_object_mut()
            .unwrap()
            .extend(v.as_object().unwrap().clone());
        l
    };
    for (lines, why) in [
        (
            vec![l(json!({"strand": "audit-exports", "open": "y"}))],
            "resembles `audit-export` of birch (live)",
        ),
        (
            vec![l(json!({"strand": "Go Live", "open": "y"}))],
            "kebab-case",
        ),
        (
            vec![l(json!({"strand": "go-live"}))],
            "a new strand says in open",
        ),
        (
            vec![l(
                json!({"strand": "go-live", "open": "y", "due": "2027-01"}),
            )],
            "YYYY-MM-DD",
        ),
        (
            vec![l(
                json!({"strand": "go-live", "open": "y", "due": "2027-02-30"}),
            )],
            "YYYY-MM-DD",
        ),
        (vec![l(json!({"waits_for": "me"}))], "go with a strand"),
        (
            vec![l(
                json!({"strand": "go-live", "open": "y", "quote": "Let us begin."}),
            )],
            "quote goes with ended",
        ),
        (
            vec![
                l(json!({"strand": "go-live", "open": "y"})),
                l(json!({"strand": "golive", "open": "y"})),
            ],
            "resembles `go-live`",
        ),
        (
            vec![
                l(json!({"strand": "go-live", "open": "y"})),
                l(json!({"strand": "go-live", "open": "z"})),
            ],
            "appears twice",
        ),
        (
            vec![json!({"area": "general", "done": "x", "open": "y", "strand": "go-live"})],
            "belongs to a project",
        ),
    ] {
        let e = w
            .note("s-2", json!({"log": lines}))
            .unwrap_err()
            .to_string();
        assert!(e.contains(why), "{why}: {e}");
    }
    // Names that differ in a number are two strands.
    w.note("s-2", json!({"log": [l(json!({"strand": "audit-export", "done": "y"})),
        l(json!({"strand": "release-1", "open": "Ship it."})), l(json!({"strand": "release-2", "open": "Plan it."}))]}))
        .unwrap();
    // The same note sent again is no second line.
    assert_eq!(project_card(&w.data, "birch").unwrap().strands.len(), 3);
    // Without its project the line goes to the area named, as words.
    w.chat(
        "s-3",
        &[("Maybe we help Cedar too.", "2026-12-12T09:00:00Z")],
    );
    w.note("s-3", json!({"new_projects": [{"slug": "cedar", "title": "Cedar", "goal": "Help Cedar."}],
        "log": [{"area": "projects/cedar", "strand": "offer", "done": "Talked.", "open": "Write the offer.", "due": "2027-01-20", "to": "Lin"}]}))
        .unwrap();
    let (lines, _) = log_lines(&w.data).unwrap();
    let l = lines.iter().find(|l| l.area == "general").unwrap();
    assert_eq!(
        l.open.as_deref(),
        Some("Write the offer.; due 2027-01-20; to Lin")
    );
    assert!(l.strand.is_none());
}

/// A note names the strand of its project that is quiet longest, and says
/// when there are many; a project set to done lists what is still open.
#[test]
fn what_is_quiet_and_what_is_left_is_said() {
    let w = World::new(&["birch"]);
    w.chat("s-1", &[("Two things to do.", "2026-11-10T09:00:00Z")]);
    w.note("s-1", json!({"log": [
        {"area": AREA, "strand": "training", "done": "x", "open": "Plan the sessions.", "waits_for": "me"},
        {"area": AREA, "strand": "handbook", "done": "x", "open": "Write it."}]}))
        .unwrap();
    w.chat("s-2", &[("Now the handbook.", "2026-12-19T09:00:00Z")]);
    let d = json!({"log": [{"area": AREA, "strand": "handbook", "done": "Wrote a page."}]});
    let out = w.note("s-2", d).unwrap();
    assert!(
        out.strands.iter().any(|l| l.starts_with("quiet for 40 days in birch: training, 2026-11-10: Plan the sessions. [waits for me]. If it fits, ask")),
        "{:?}", out.strands
    );
    w.chat("s-3", &[("And seven more.", "2026-12-20T09:00:00Z")]);
    let names = ["roof", "cellar", "window", "garden", "kitchen", "stairs"];
    let logs: Vec<Value> = names
        .iter()
        .map(|n| json!({"area": AREA, "strand": n, "done": "x", "open": "Do it."}))
        .collect();
    let out = w.note("s-3", json!({"log": logs})).unwrap();
    assert!(
        out.strands
            .iter()
            .any(|l| l.contains("birch has 8 live strands")),
        "{:?}",
        out.strands
    );
    let done = json!({"action": "change", "slug": "birch", "state": "done"});
    let out = set_project(
        &w.data,
        &serde_json::from_value(done).unwrap(),
        NOW,
        By::Full,
    )
    .unwrap();
    assert_eq!(out.notes.len(), 8, "{:?}", out.notes);
    assert!(out.notes.iter().any(|n| {
        n.starts_with("still open in birch, which is silent from now on: training, 2026-11-10")
    }));
    assert_eq!(project_card(&w.data, "birch").unwrap().strands.len(), 8);
}
