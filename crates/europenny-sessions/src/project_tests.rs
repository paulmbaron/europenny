//! The project card on invented engagements: consulting for clients that do
//! not exist, noted as a chat notes itself.

mod history;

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
        // A strand's line rests on the last message, unless the test says.
        let p = self.root.join("p").join(format!("{id}.jsonl"));
        let last = std::fs::read_to_string(p).unwrap().lines().count();
        for l in d
            .get_mut("log")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            if l.get("strand").is_some() && l.get("position").is_none() {
                l["position"] = json!(last);
            }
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
             "waits_for": "Me", "to": "Jo", "due": "2027-01-09", "due_is": "agreed", "quote": said},
            {"area": AREA, "strand": "test-data", "done": "Asked for it.", "open": "Load the test data.", "waits_for": "Birch"},
            {"area": AREA, "done": "Tidied the folder."}]}))
        .unwrap();
    assert_eq!(
        out.strands[0],
        "strand birch / export-spec, 2026-12-10: Send the export spec. [due 2027-01-09, for Jo, waits for me]; the day rests on \"I promised Jo the export spec by the ninth of January.\" (if it was not agreed or set: one line with due_is = \"proposed\" makes it a target, one with due = \"\" takes it back)"
    );
    let t = w.card("birch");
    assert!(
        t.contains("open strands (2; the sessions' words):\n  export-spec, 2026-12-10: Send the export spec. [due 2027-01-09, for Jo, waits for me]\n  test-data, 2026-12-10: Load the test data. [waits for Birch since 2026-12-10]\n"),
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
    chat.push(("Sent it to Jo this morning.", "2026-12-14T09:00:00Z"));
    w.chat("s-1", &chat);
    let end = |quote: Option<&str>| {
        let mut l = json!({"area": AREA, "strand": "export-spec", "done": "Spec is in docs/export.md.", "ended": true, "position": 3});
        if let Some(q) = quote {
            l["quote"] = json!(q);
        }
        json!({"session": "s-1", "stamp": w.stamp("s-1"), "log": [l]})
    };
    for (quote, why) in [
        (None, "ended needs quote"),
        (
            Some("Done, the spec went out."),
            "not in the person's own words",
        ),
        (Some("Sent it"), "quote it whole"),
    ] {
        let e = w.send(end(quote), NOW, By::Full).unwrap_err().to_string();
        assert!(e.contains(why), "{why}: {e}");
    }
    let e = w.send(
        end(Some("Sent it to Jo this morning.")),
        NOW,
        By::Unattended,
    );
    assert!(
        e.unwrap_err()
            .to_string()
            .contains("leave out ended, quote")
    );
    assert!(strand_of(&w, "export-spec").is_live());
    let out = w
        .send(end(Some("Sent it to Jo this morning.")), NOW, By::Full)
        .unwrap();
    assert_eq!(
        out.strands[0],
        "strand birch / export-spec ended: \"Sent it to Jo this morning.\" (if these words leave something open: the same line without quote, with ended = false)"
    );
    // The same note again: said, and not asked again.
    let again = end(Some("Sent it to Jo this morning."));
    let mut other = again.clone();
    other["log"][0]["done"] = json!("Spec is in docs/export.txt.");
    let out = w.send(other, NOW, By::Full).unwrap();
    assert_eq!(
        out.strands[0],
        "strand birch / export-spec ended: \"Sent it to Jo this morning.\""
    );
    w.send(again, NOW, By::Full).unwrap();
    let t = w.card("birch");
    assert!(t.contains("  export-spec ended 2026-12-14 by \"Sent it to Jo this morning.\": Send the export spec. [due 2027-01-09, for Jo, waits for me]\n"), "{t}");
    let later = europenny_facts::parse_iso_date("2026-12-29");
    let c = project_card_cached(&w.data, "birch", later, &mut ViewCache::default()).unwrap();
    assert!(
        c.render_text()
            .contains("ended strands: export-spec 2026-12-14\n")
    );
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
        "- ended by the person's words (export-spec): Sent it to Jo this morning.",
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
    d["log"][0]["position"] = json!(1);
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
                // A writer waits only so long for the others, then is told that
                // nothing was changed; on a slow machine it tries again.
                for _ in 0..20 {
                    let d = line(&format!("Step {i}."), &format!("Open {i}."));
                    match w.note(&format!("s-par-{i}"), d) {
                        Err(e) if e.is_busy() => {}
                        out => return drop(out.unwrap()),
                    }
                }
                panic!("chat {i} never got its turn");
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
            "resembles `audit-export` of birch (live). Is it the same matter?",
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
            "quote goes with ended = true, or with due_is",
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
            "has two lines on one message",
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
        Some("Write the offer.; target 2027-01-20; for Lin")
    );
    assert!(l.strand.is_none());
}

/// A project that falls silent says what is still open in it: all when it
/// is done, what someone waits for or a day binds when it is parked. So does
/// a note into it.
#[test]
fn what_falls_silent_is_said() {
    let w = World::new(&["birch"]);
    w.chat("s-1", &[("The report goes to Jo.", "2026-11-10T09:00:00Z")]);
    w.note(
        "s-1",
        json!({"log": [
        {"area": AREA, "strand": "report", "done": "x", "open": "Send it.", "to": "Jo"},
        {"area": AREA, "strand": "handbook", "done": "x", "open": "Write it."}]}),
    )
    .unwrap();
    let set = |state: &str| {
        let d = json!({"action": "change", "slug": "birch", "state": state});
        set_project(&w.data, &serde_json::from_value(d).unwrap(), NOW, By::Full)
            .unwrap()
            .notes
    };
    assert_eq!(
        set("parked"),
        ["still open in birch, which is silent from now on: report, 2026-11-10: Send it. [for Jo]"]
    );
    assert_eq!(set("done").len(), 2);
    w.chat("s-2", &[("Alex gets a copy too.", "2026-12-19T09:00:00Z")]);
    let d = json!({"log": [{"area": AREA, "strand": "copy", "done": "x", "open": "Send a copy.", "to": "Alex"}]});
    let out = w.note("s-2", d).unwrap();
    assert!(
        out.strands[0].ends_with("; birch is done: nothing in it shows among what matters now"),
        "{:?}",
        out.strands
    );
}

/// One strand of the invented record: project, name, the day of its line,
/// whose turn, for whom, the agreed day (`~`: a target), what is open;
/// empty for none.
type Row = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);

/// Five engagements, internal work and a certification on 2026-12-20: 40
/// live strands, two ended ones and one of a parked project.
#[rustfmt::skip]
const RECORD: [Row; 43] = [
    ("birch", "audit-export", "2026-12-08", "me", "J. Okafor", "2026-12-17", "Send the export spec"),
    ("birch", "workshop", "2026-12-14", "me", "", "2026-12-24", "Send the agenda"),
    ("birch", "access-list", "2026-12-15", "Birch", "", "2026-12-27", "Names of the test users"),
    ("birch", "price-list", "2026-12-09", "me", "J. Okafor", "", "Explain the new prices"),
    ("birch", "test-data", "2026-12-04", "Birch", "", "", "Export of the test data"),
    ("birch", "legal-review", "2026-12-19", "Birch", "", "", "Answer on the contract annex"),
    ("birch", "schema", "2026-12-18", "", "", "", "Map the last six fields"),
    ("birch", "dashboards", "2026-12-11", "", "", "", "Build the second page"),
    ("birch", "kickoff", "2026-12-02", "ENDED", "", "2026-12-03", "Hold the first meeting"),
    ("cedar", "invoice-data", "2026-12-12", "Cedar", "", "2026-12-19", "Sample of the invoice data"),
    ("cedar", "audit", "2026-12-10", "me", "", "2027-02-01", "Prepare the audit"),
    ("cedar", "test-users", "2026-12-06", "Cedar", "", "", "Create the test users"),
    ("cedar", "migration", "2026-12-17", "", "", "", "Move the second half"),
    ("cedar", "training", "2026-12-13", "", "", "", "Write the exercises"),
    ("cedar", "handbook", "2026-11-30", "me", "", "", "Finish chapter two"),
    ("alder", "go-live", "2026-12-16", "me", "M. Lindqvist", "2026-12-23", "Confirm the date"),
    ("alder", "rate-limit", "2026-12-12", "me", "P. Novak", "", "Answer on the call limits"),
    ("alder", "renewal", "2026-12-12", "", "", "2027-01-15", "Renew the certificate"),
    ("alder", "sso", "2026-12-15", "Alder", "", "", "Settings of the login"),
    ("alder", "connector", "2026-12-18", "", "", "", "Retry on time-outs"),
    ("alder", "monitoring", "2026-12-11", "", "", "", "Choose the alarms"),
    ("alder", "pilot", "2026-12-01", "ENDED", "P. Novak", "2026-12-01", "Report on the pilot"),
    ("dahlia", "contract", "2026-11-30", "Dahlia", "", "", "Signed contract"),
    ("dahlia", "sessions", "2026-11-26", "me", "", "~2026-12-22", "Plan the training sessions"),
    ("dahlia", "firewall", "2026-12-16", "Dahlia", "", "", "Open the port"),
    ("dahlia", "reporting", "2026-12-17", "", "", "", "Add the monthly view"),
    ("dahlia", "mailbox", "2026-12-09", "", "", "", "Sort the old mails"),
    ("dahlia", "archive", "2026-10-05", "", "", "", "Look at the old archive"),
    ("elm", "summary", "2026-12-15", "me", "T. Vale", "", "Send the summary of the visit"),
    ("elm", "kickoff", "2026-12-18", "", "", "2026-12-28", "Hold the first meeting"),
    ("elm", "licences", "2026-12-18", "Elm", "", "", "Number of licences"),
    ("elm", "discovery", "2026-12-18", "", "", "", "Read the process map"),
    ("elm", "offer", "2026-12-18", "me", "", "", "Price the second phase"),
    ("elm", "glossary", "2026-12-07", "", "", "~2026-12-15", "Collect the terms"),
    ("internal", "laptop-order", "2026-12-10", "the IT desk", "", "", "Delivery date"),
    ("internal", "demo", "2026-12-16", "", "", "", "Shorten the demo"),
    ("internal", "onboarding", "2026-12-14", "", "", "", "Finish the last course"),
    ("internal", "wiki", "2026-10-10", "me", "", "", "Tidy the team page"),
    ("certification", "exam", "2026-12-13", "me", "", "2026-12-22", "Sit the exam"),
    ("certification", "second-exam", "2026-12-13", "", "", "2027-03-10", "Book the second exam"),
    ("certification", "labs", "2026-12-12", "", "", "", "Do labs four to six"),
    ("certification", "notes", "2026-12-01", "", "", "", "Sort the notes"),
    ("fir", "report", "2026-12-01", "me", "K. Aho", "2026-12-05", "Send the last report"),
];

/// The answer key: written from the rules of the view before it was run.
const KEY: [&str; 7] = [
    "overdue 3 days  birch / audit-export: Send the export spec, for J. Okafor [me]",
    "overdue 1 day  cedar / invoice-data: Sample of the invoice data [waits for Cedar]",
    "due 2026-12-22  certification / exam: Sit the exam [me]",
    "due 2026-12-23  alder / go-live: Confirm the date, for M. Lindqvist [me]",
    "due 2026-12-24  birch / workshop: Send the agenda [me]",
    "due 2026-12-27  birch / access-list: Names of the test users [waits for Birch]",
    // Birch has its three lines: its older promise is counted.
    "awaited  alder / rate-limit: Answer on the call limits, for P. Novak [me, since 2026-12-12]",
];
const KEY_COUNTS: &str = "not shown: 2 meant for someone, no day agreed, 4 waiting for the person, 2 waiting for others over 14 days, 3 due later, 6 waiting for others up to 14 days, 2 untouched over 60 days, 14 moving";

/// Writes `rows` as the notes of one chat each.
fn record(w: &World, rows: &[Row]) {
    let notes = w.data.join("_europenny/sessions/notes");
    std::fs::create_dir_all(&notes).unwrap();
    for (i, (project, name, day, turn, to, due, open)) in rows.iter().enumerate() {
        let some = |s: &str| (!s.is_empty()).then(|| s.to_string());
        let at = format!("{day}T09:00:00.000Z");
        let line = NoteLog {
            area: format!("projects/{project}"),
            done: "Worked on it.".into(),
            open: some(open),
            strand: some(name),
            waits_for: some(turn).filter(|t| t != "ENDED"),
            due: some(due.trim_start_matches('~')),
            due_is: match due.is_empty() || due.starts_with('~') {
                true => DueIs::Proposed,
                false => DueIs::Agreed,
            },
            to: some(to),
            at: some(&at),
            ..NoteLog::default()
        };
        let mut log = vec![line];
        if *turn == "ENDED" {
            log.push(NoteLog {
                open: None,
                due: None,
                due_is: DueIs::Proposed,
                to: None,
                ended: Some(true),
                quote: Some("That is done.".into()),
                at: some(&format!("{day}T10:00:00.000Z")),
                ..log[0].clone()
            });
        }
        let id = format!("s-{i:02}");
        let v = json!({"session": id, "transcript": "/t/x.jsonl", "stamp": "1:0", "format": "origin",
            "ended": at, "noted": at, "nothing": false});
        let mut n: SessionNote = serde_json::from_value(v).unwrap();
        n.log = log;
        std::fs::write(notes.join(format!("{id}.md")), render_note_file(&[n])).unwrap();
    }
}

fn view(w: &World, today: &str) -> String {
    let today = europenny_facts::parse_iso_date(today).unwrap();
    projects_view(&w.data, false, today).unwrap().render_text()
}

/// The view over 40 strands against the key: the bar was six of seven lines
/// and nothing overdue missing.
#[test]
fn what_matters_now_over_all_projects() {
    let w = World::new(&[
        "alder",
        "birch",
        "cedar",
        "certification",
        "dahlia",
        "elm",
        "fir",
        "internal",
    ]);
    let short = view(&w, "2026-12-20");
    assert!(short.starts_with("alder [active]"), "{short}");
    record(&w, &RECORD);
    let park = json!({"action": "change", "slug": "fir", "state": "parked"});
    set_project(
        &w.data,
        &serde_json::from_value(park).unwrap(),
        NOW,
        By::Full,
    )
    .unwrap();
    let t = view(&w, "2026-12-20");
    let mut lines = t.lines();
    assert_eq!(
        lines.next(),
        Some("now (7 of 40 live strands; the sessions' words):"),
        "{t}"
    );
    let got: Vec<&str> = lines.by_ref().take(7).map(str::trim).collect();
    assert_eq!(got, KEY, "{t}");
    assert_eq!(lines.next(), Some(KEY_COUNTS), "{t}");
    // What is overdue is never cut, however much there is.
    let late = view(&w, "2027-03-20");
    assert_eq!(late.matches("  overdue ").count(), 10, "{late}");
    // A chat about one engagement sees its own card only.
    let card = w.card("alder");
    assert!(!card.contains("birch") && !card.contains("exam"), "{card}");
}

/// What an older version cannot place is said, not left out.
#[test]
fn a_view_with_an_unreadable_note_says_so() {
    let w = World::new(&["birch"]);
    record(&w, &RECORD[..1]);
    std::fs::write(w.data.join("_europenny/sessions/notes/s-99.md"), "- torn").unwrap();
    let t = view(&w, "2026-12-20");
    assert!(
        t.contains("now (1 of 1") && t.contains("warning: 1 session notes could not be read"),
        "{t}"
    );
    assert!(w.card("birch").contains("warning: 1 session notes"));
}

/// A new strand asks once to look into the other projects; a known one, one
/// that is over at once, a single project and an unattended run do not.
#[test]
fn a_new_strand_asks_to_look_elsewhere_once() {
    let ask = "Search the other projects by problem, technique and product";
    let said = |out: NoteOutcome| out.render_text().matches(ask).count();
    let line = |v: Value| {
        let mut l = json!({"area": AREA, "strand": "rate-limit", "done": "x"});
        l.as_object_mut()
            .unwrap()
            .extend(v.as_object().unwrap().clone());
        json!({"log": [l]})
    };
    let w = World::new(&["alder", "birch"]);
    let chat = [("The calls are throttled.", "2026-12-10T09:00:00Z")];
    w.chat("s-0", &chat);
    let fixed = (
        "The typo is gone, I looked at the page.",
        "2026-12-10T10:00:00Z",
    );
    w.chat("s-0", &[chat[0], fixed]);
    let over = json!({"log": [a_line("typo", 1, json!({"open": "Fix it."})),
        a_line("typo", 2, json!({"ended": true, "quote": fixed.0}))]});
    assert_eq!(said(w.note("s-0", over).unwrap()), 0);
    w.chat("s-1", &chat);
    assert_eq!(said(w.note("s-1", line(json!({"open": "y"}))).unwrap()), 1);
    w.chat("s-2", &[("Still throttled.", "2026-12-11T09:00:00Z")]);
    assert_eq!(said(w.note("s-2", line(json!({"open": "z"}))).unwrap()), 0);
    w.chat("s-3", &[("The login fails.", "2026-12-12T09:00:00Z")]);
    let mut d = line(json!({"strand": "login", "open": "y"}));
    d["session"] = json!("s-3");
    d["log"][0]["position"] = json!(1);
    d["stamp"] = json!(w.stamp("s-3"));
    assert_eq!(said(w.send(d, NOW, By::Unattended).unwrap()), 0);
    let alone = World::new(&["birch"]);
    alone.chat("s-1", &chat);
    assert_eq!(
        said(alone.note("s-1", line(json!({"open": "y"}))).unwrap()),
        0
    );
}

/// A line counts from the message it rests on, not from the end of the part
/// the note covers: a chat that goes on later does not make its old words
/// new, whichever note is written first.
#[test]
fn a_line_counts_from_its_message() {
    let line = |pos: usize, open: &str| json!({"log": [{"area": AREA, "strand": "go-live", "done": "x", "open": open, "position": pos}]});
    let march = [
        ("We go live in March.", "2026-12-01T09:00:00Z"),
        ("Good morning again.", "2026-12-07T09:00:00Z"),
    ];
    let april = [("We go live in April after all.", "2026-12-04T09:00:00Z")];
    let open = |w: &World| strand_of(w, "go-live").open;
    for late in [true, false] {
        let w = World::new(&["birch"]);
        w.chat("s-a", &march);
        w.chat("s-b", &april);
        if late {
            w.note("s-b", line(1, "Prepare for April.")).unwrap();
        }
        w.note("s-a", line(1, "Prepare for March.")).unwrap();
        if !late {
            w.note("s-b", line(1, "Prepare for April.")).unwrap();
        }
        assert_eq!(open(&w).as_deref(), Some("Prepare for April."), "{late}");
        // Read again as a whole: the same.
        let mut d = line(1, "Prepare for the first of March.");
        d["reread"] = json!(true);
        w.note("s-a", d).unwrap();
        assert_eq!(open(&w).as_deref(), Some("Prepare for April."), "{late}");
    }
    // Two lines of one strand in a note, each at its message.
    let w = World::new(&["birch"]);
    w.chat("s-a", &march);
    let mut d = line(2, "Book the room.");
    d["log"]
        .as_array_mut()
        .unwrap()
        .push(line(1, "Prepare for March.")["log"][0].clone());
    let out = w.note("s-a", d).unwrap();
    assert_eq!(
        out.strands
            .iter()
            .filter(|l| l.starts_with("strand "))
            .count(),
        1
    );
    assert_eq!(open(&w).as_deref(), Some("Book the room."));
    // The message must be there, typed, and in the part read.
    w.chat("s-b", &april);
    let send = |pos: Value, by: By| {
        let mut l = line(1, "y")["log"][0].clone();
        l["position"] = pos;
        w.send(
            json!({"session": "s-b", "stamp": w.stamp("s-b"), "log": [l]}),
            NOW,
            by,
        )
        .map_err(|e| e.to_string())
    };
    assert!(
        send(Value::Null, By::Full)
            .unwrap_err()
            .contains("needs position")
    );
    assert!(
        send(json!(2), By::Full)
            .unwrap_err()
            .contains("no typed message at position 2")
    );
}

/// An end is as old as the words it quotes: what was opened after them stays
/// open, and the older end is kept as history in both orders of noting.
#[test]
fn an_older_end_does_not_close_newer_work() {
    let sent = [
        ("I sent the draft to Alex.", "2026-12-02T09:00:00Z"),
        ("Good morning again.", "2026-12-07T09:00:00Z"),
    ];
    let wants = [("Alex wants a revision.", "2026-12-04T09:00:00Z")];
    let line = |more: Value| {
        let mut l = json!({"area": AREA, "strand": "draft", "done": "x", "position": 1});
        l.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        json!({"log": [l]})
    };
    let end = || line(json!({"ended": true, "quote": sent[0].0}));
    for end_first in [true, false] {
        let w = World::new(&["birch"]);
        w.chat(
            "s-0",
            &[("Alex gets a draft from me.", "2026-12-01T09:00:00Z")],
        );
        w.note("s-0", line(json!({"open": "Send the draft."})))
            .unwrap();
        w.chat("s-a", &sent);
        w.chat("s-b", &wants);
        if end_first {
            w.note("s-a", end()).unwrap();
            assert!(!strand_of(&w, "draft").is_live());
        }
        w.note("s-b", line(json!({"open": "Revise the draft."})))
            .unwrap();
        if !end_first {
            let out = w.note("s-a", end()).unwrap();
            assert!(
                out.strands[0].contains("older than the newest one"),
                "{:?}",
                out.strands
            );
        }
        let s = strand_of(&w, "draft");
        assert!(s.is_live(), "{end_first}");
        assert_eq!(s.open.as_deref(), Some("Revise the draft."));
    }
}

/// The person rewinds the chat past a noted message: the line that rests on
/// it no longer counts, and the strand stands as the lines before left it.
#[test]
fn a_line_on_words_taken_back_does_not_count() {
    use crate::rewind_tests::{chat, rewound, typed};
    let w = World::new(&["birch"]);
    let put = |lines: &[String]| {
        let p = w.root.join("p/s-rewound.jsonl");
        std::fs::write(&p, lines.join("\n") + "\n").unwrap();
        sweep(&w.data, NOW, false).unwrap();
    };
    let line = |name: &str, pos: usize, open: &str| json!({"area": AREA, "strand": name, "done": format!("Did {open}"), "open": open, "position": pos});
    let mut lines = chat();
    put(&lines);
    w.note("s-rewound", json!({"log": [line("sale", 1, "Sell the boat."), line("sale", 2, "Sell the car."), line("papers", 2, "Find the papers.")]}))
        .unwrap();
    assert_eq!(strand_of(&w, "sale").open.as_deref(), Some("Sell the car."));
    lines.push(typed("m3", "d1", 5, json!("Not under 4000.")));
    lines.push(rewound());
    put(&lines);
    assert_eq!(
        strand_of(&w, "sale").open.as_deref(),
        Some("Sell the boat.")
    );
    let card = project_card(&w.data, "birch").unwrap();
    assert_eq!((card.strands.len(), card.ended_strands.len()), (1, 0));
    // The line itself is kept and says so.
    let (all, _) = log_lines(&w.data).unwrap();
    let l = all.iter().find(|l| l.done == "Did Sell the car.").unwrap();
    assert_eq!(
        l.strand_state.as_deref(),
        Some("line not counted: its message was taken back")
    );
    let e = w.note("s-rewound", json!({"log": [line("sale", 2, "Sell it.")]}));
    assert!(
        e.unwrap_err()
            .to_string()
            .contains("message 2 was taken back")
    );
}

/// What does not end a strand: a word with nothing before it, a sentence
/// before a question of three words, one out of a long text that may be a
/// paste; also in an earlier part of the chat.
#[test]
fn a_doubtful_end_is_asked_about() {
    let w = World::new(&["birch"]);
    w.chat(
        "s-0",
        &[("Jo gets the export spec by Friday.", "2026-12-01T09:00:00Z")],
    );
    w.note("s-0", json!({"log": [{"area": AREA, "strand": "export-spec", "done": "x", "open": "Send it.", "to": "Jo"}]}))
        .unwrap();
    let long = format!(
        "{} The spec went out last week. And so on.",
        "Some notes of the call follow here. ".repeat(80)
    );
    let mut chat = vec![("Done.", "2026-12-02T09:00:00Z")];
    w.chat("s-1", &chat);
    w.note(
        "s-1",
        json!({"log": [{"area": "general", "done": "Booked the dentist."}]}),
    )
    .unwrap();
    chat.push(("ok", "2026-12-03T09:00:00Z"));
    chat.push((
        "It went out I think. Can you check?",
        "2026-12-04T09:00:00Z",
    ));
    chat.push((&long, "2026-12-05T09:00:00Z"));
    w.chat("s-1", &chat);
    for (pos, quote, why) in [
        (1, "Done.", "a short answer"),
        (2, "ok", "a short answer"),
        (3, "It went out I think.", QUESTION_FOLLOWS),
        (
            4,
            "The spec went out last week.",
            "a paste the client did not mark",
        ),
    ] {
        let d = json!({"log": [{"area": AREA, "strand": "export-spec", "done": "x", "ended": true, "quote": quote, "position": pos}]});
        let e = w.note("s-1", d).unwrap_err().to_string();
        assert!(e.contains(why), "{why}: {e}");
    }
    assert!(strand_of(&w, "export-spec").is_live());
}

/// A question of its own after the person's words changes nothing: they end
/// a strand and make a day bind.
#[test]
fn an_end_and_a_day_stand_before_another_question() {
    let w = World::new(&["birch"]);
    let agreed = "Jo and I agreed on the ninth of January.";
    let sent = "The export spec went out to Jo today.";
    let day_said = format!("{agreed} what is still missing in it?");
    let sent_said = format!("{sent} what does the next one need?");
    let chat = [
        (day_said.as_str(), "2026-12-01T09:00:00Z"),
        (sent_said.as_str(), "2026-12-04T09:00:00Z"),
    ];
    w.chat("s-1", &chat[..1]);
    w.note(
        "s-1",
        json!({"log": [a_line("export-spec", 1, json!({"open": "Send it.", "to": "Jo",
            "due": "2027-01-09", "due_is": "agreed", "quote": agreed}))]}),
    )
    .unwrap();
    let s = strand_of(&w, "export-spec");
    assert!(s.line().contains("[due 2027-01-09"), "{}", s.line());
    w.chat("s-1", &chat);
    w.note(
        "s-1",
        json!({"log": [a_line("export-spec", 2, json!({"ended": true, "quote": sent}))]}),
    )
    .unwrap();
    assert!(!strand_of(&w, "export-spec").is_live());
}

/// An unattended line is a hint: noted before or after the attended ones,
/// about an earlier or a later message, it changes nothing they set, wakes
/// nothing and is no sign of life.
#[test]
fn an_unattended_line_is_a_hint() {
    let agreed = "Jo and I agreed on the fifth of January.";
    let sent = "The draft is with Alex now.";
    for night_first in [true, false] {
        let w = World::new(&["birch"]);
        w.chat(
            "s-1",
            &[
                (agreed, "2026-12-01T09:00:00Z"),
                (sent, "2026-12-04T09:00:00Z"),
            ],
        );
        w.chat(
            "s-n",
            &[(
                "Jo gets it on the fifth of May I guess.",
                "2026-12-08T09:00:00Z",
            )],
        );
        let day = || {
            let spec = json!({"open": "Send it.", "waits_for": "Jo", "due": "2027-01-05", "due_is": "agreed", "quote": agreed});
            w.note(
                "s-1",
                json!({"log": [a_line("spec", 1, spec),
                a_line("draft", 1, json!({"open": "Send the draft.", "to": "Alex"})),
                a_line("draft", 2, json!({"ended": true, "quote": sent}))]}),
            )
            .unwrap();
        };
        if !night_first {
            day();
        }
        let d = json!({"session": "s-n", "stamp": w.stamp("s-n"), "log": [
            a_line("spec", 1, json!({"open": "Send it on 5 May, perhaps."})),
            a_line("draft", 1, json!({"open": "Send the draft again."}))]});
        let out = w.send(d, NOW, By::Unattended).unwrap();
        if night_first {
            day();
        } else {
            assert!(
                out.strands.iter().all(|x| x.contains("a hint")),
                "{:?}",
                out.strands
            );
        }
        let s = strand_of(&w, "spec");
        assert_eq!(
            (s.open.as_deref(), s.due.as_deref()),
            (Some("Send it."), Some("2027-01-05")),
            "{night_first}"
        );
        assert!(s.last.starts_with("2026-12-01"), "{}", s.last);
        assert_eq!(
            strand_of(&w, "draft").ended_on.as_deref(),
            Some("2026-12-04")
        );
        assert!(!w.card("birch").contains("by an unattended run"));
    }
}

/// What only unattended runs noted is live, with what they say is open and
/// marked as theirs; an attended line that leaves that out keeps it.
#[test]
fn a_strand_of_unattended_runs_is_marked() {
    let w = World::new(&["birch"]);
    w.chat(
        "s-n",
        &[("Look at the roof some day.", "2026-12-01T09:00:00Z")],
    );
    by_night(
        &w,
        "s-n",
        a_line("roof", 1, json!({"open": "Look at the roof."})),
    )
    .unwrap();
    let mark = "Look at the roof. (noted by an unattended run";
    assert!(w.card("birch").contains(mark), "{}", w.card("birch"));
    w.chat("s-1", &[("The roof is on me.", "2026-12-03T09:00:00Z")]);
    w.note(
        "s-1",
        json!({"log": [a_line("roof", 1, json!({"waits_for": "me"}))]}),
    )
    .unwrap();
    assert!(view(&w, "2026-12-05").contains(&format!("{mark}) [me, 2 days]")));
    w.chat(
        "s-2",
        &[("Roof: call the roofer first.", "2026-12-04T09:00:00Z")],
    );
    w.note(
        "s-2",
        json!({"log": [a_line("roof", 1, json!({"open": "Call the roofer."}))]}),
    )
    .unwrap();
    assert!(!w.card("birch").contains("by an unattended run"));
}

/// A target is no agreed day: it is never due or late, and only the
/// person's plain statement or a filed paper makes a day bind.
#[test]
fn a_target_is_no_agreed_day() {
    let w = World::new(&["birch"]);
    let chat = [
        (
            "Could we try for Friday the eleventh with Jo? It is only a goal, nothing is fixed yet.",
            "2026-12-01T09:00:00Z",
        ),
        (
            "Jo and I agreed on the ninth of January.",
            "2026-12-02T09:00:00Z",
        ),
        (
            "Maybe we manage it before Christmas.",
            "2026-12-03T09:00:00Z",
        ),
    ];
    w.chat("s-1", &chat);
    let line = |pos: usize, more: Value| {
        let mut l = json!({"area": AREA, "strand": "spec", "done": "x", "position": pos});
        l.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        l
    };
    let day = europenny_facts::parse_iso_date("2026-12-20").unwrap();
    for (more, why) in [
        (
            json!({"open": "Send it.", "due": "2026-12-11", "due_is": "agreed"}),
            "needs quote",
        ),
        (
            json!({"open": "Send it.", "due_is": "agreed", "quote": chat[0].0}),
            "due_is goes with due",
        ),
        (
            json!({"open": "Send it.", "due": "2026-12-11", "due_is": "agreed", "quote": "Could we try for Friday the eleventh with Jo?"}),
            "question",
        ),
        (
            json!({"open": "Send it.", "due": "2026-12-11", "due_is": "set", "source": "exam-letter"}),
            "source: ",
        ),
    ] {
        let e = w
            .note("s-1", json!({"log": [line(1, more)]}))
            .unwrap_err()
            .to_string();
        assert!(e.contains(why), "{why}: {e}");
    }
    let target = line(
        1,
        json!({"open": "Send it.", "due": "2026-12-11", "to": "Jo", "waits_for": "me"}),
    );
    w.note("s-1", json!({"log": [target]})).unwrap();
    let t = w.card("birch");
    assert!(
        t.contains("spec, 2026-12-01: Send it. [target 2026-12-11, for Jo, waits for me]"),
        "{t}"
    );
    let now = projects_view(&w.data, false, day).unwrap().render_text();
    assert!(
        now.contains("  awaited  birch / spec: Send it., for Jo [me, since 2026-12-01]"),
        "{now}"
    );
    assert!(!now.contains("overdue"), "{now}");
    // Agreed, with the words it rests on; a later wish does not undo it.
    w.chat("s-2", &chat);
    let agreed = line(
        2,
        json!({"due": "2027-01-09", "due_is": "agreed", "quote": chat[1].0}),
    );
    w.note(
        "s-2",
        json!({"log": [agreed, line(3, json!({"due": "2026-12-23"}))]}),
    )
    .unwrap();
    let s = strand_of(&w, "spec");
    assert_eq!(
        (s.due.as_deref(), s.due_is),
        (Some("2027-01-09"), DueIs::Agreed)
    );
    assert_eq!(s.due_rests_on.as_deref(), Some(chat[1].0));
    let v = serde_json::to_value(project_card(&w.data, "birch").unwrap()).unwrap();
    assert_eq!(v["strands"][0]["due_rests_on"], chat[1].0);
}

/// A decision whose quote is a bare "yes" shows what the session made of it.
#[test]
fn a_bare_yes_shows_the_summary() {
    let w = World::new(&["birch"]);
    w.chat(
        "s-1",
        &[
            ("Yes.", "2026-12-01T09:00:00Z"),
            ("We keep the weekly call on Monday.", "2026-12-02T09:00:00Z"),
        ],
    );
    let r = |topic: &str, text: &str, quote: &str, pos: usize| json!({"area": AREA, "kind": "decision", "topic": topic, "text": text, "quote": quote, "position": pos});
    w.note("s-1", json!({"resolutions": [r("format", "Takes CSV.", "Yes.", 1), r("call", "Monday stays.", "We keep the weekly call on Monday.", 2)]}))
        .unwrap();
    let t = w.card("birch");
    assert!(
        t.contains(": \"Yes.\" (the session's summary: Takes CSV.)\n"),
        "{t}"
    );
    assert!(!t.contains("Monday stays."), "{t}");
}

/// What is on record is not lost without a word: an unattended run cannot
/// clear it, an attended one is told what went, a reread cannot leave a
/// strand out, and a wrong end is taken back whole.
#[test]
fn nothing_is_lost_without_a_word() {
    let w = World::new(&["birch"]);
    let line = |more: Value| {
        let mut l = json!({"area": AREA, "strand": "spec", "done": "x"});
        l.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        json!({"log": [l]})
    };
    let agreed = "Jo and I agreed on the ninth of January.";
    w.chat("s-1", &[(agreed, "2026-12-01T09:00:00Z")]);
    let first = line(
        json!({"open": "Send it.", "waits_for": "me", "to": "Jo", "due": "2027-01-09", "due_is": "agreed", "quote": agreed}),
    );
    w.note("s-1", first).unwrap();
    // Unattended.
    let mut chat = vec![("Jo is away until March.", "2026-12-02T09:00:00Z")];
    w.chat("s-2", &chat);
    for f in ["waits_for", "due", "to"] {
        let mut d = line(json!({f: "", "position": 1}));
        (d["session"], d["stamp"]) = (json!("s-2"), json!(w.stamp("s-2")));
        let e = w.send(d, NOW, By::Unattended).unwrap_err().to_string();
        assert!(e.contains(&format!("leave out {f}")), "{e}");
    }
    // A wrong end, taken back: day and promise are there again.
    let end = "The spec is with Jo now.";
    chat.push((end, "2026-12-03T09:00:00Z"));
    w.chat("s-2", &chat);
    w.note("s-2", line(json!({"ended": true, "quote": end})))
        .unwrap();
    chat.push(("No, that was another paper.", "2026-12-04T09:00:00Z"));
    w.chat("s-2", &chat);
    w.note("s-2", line(json!({"ended": false}))).unwrap();
    let s = strand_of(&w, "spec");
    assert_eq!(
        (s.is_live(), s.due.as_deref(), s.to.as_deref()),
        (true, Some("2027-01-09"), Some("Jo"))
    );
    // Opened again as new work: what fell away is named. So when cleared.
    let gone =
        "; no longer: due 2027-01-09, for Jo, waits for me (give it again if it still holds)";
    let more = [
        ("Now it is with Jo for good.", "2026-12-05T09:00:00Z"),
        ("Jo wants another chapter.", "2026-12-06T09:00:00Z"),
    ];
    chat.push(more[0]);
    w.chat("s-2", &chat);
    w.note("s-2", line(json!({"ended": true, "quote": more[0].0})))
        .unwrap();
    chat.push(more[1]);
    w.chat("s-2", &chat);
    let out = w
        .note(
            "s-2",
            line(json!({"open": "Write the chapter.", "to": "Jo"})),
        )
        .unwrap();
    assert!(
        out.strands[0].contains("; no longer: due 2027-01-09, waits for me (give"),
        "{:?}",
        out.strands
    );
    let clear = World::new(&["birch"]);
    clear.chat("s-1", &[(agreed, "2026-12-01T09:00:00Z")]);
    let first = line(
        json!({"open": "Send it.", "waits_for": "me", "to": "Jo", "due": "2027-01-09", "due_is": "agreed", "quote": agreed}),
    );
    clear.note("s-1", first).unwrap();
    clear.chat("s-2", &[("No date any more.", "2026-12-02T09:00:00Z")]);
    let out = clear
        .note("s-2", line(json!({"waits_for": "", "due": "", "to": ""})))
        .unwrap();
    assert!(out.strands[0].ends_with(gone), "{:?}", out.strands);
    // A reread that forgets the strand.
    let e = w.note(
        "s-1",
        json!({"reread": true, "log": [{"area": AREA, "done": "Read again."}]}),
    );
    let e = e.unwrap_err().to_string();
    assert!(
        e.contains("leaves out the strands spec (projects/birch)"),
        "{e}"
    );
}

/// What someone waits for does not fade, whoever's turn it is, and open
/// lines without a strand are counted.
#[test]
fn the_view_leaves_nothing_uncounted() {
    let w = World::new(&["birch"]);
    w.chat("s-1", &[("Three things are open.", "2026-08-01T09:00:00Z")]);
    w.note("s-1", json!({"log": [
        {"area": AREA, "strand": "report", "done": "x", "open": "Send it.", "to": "Jo"},
        {"area": AREA, "strand": "licence", "done": "x", "open": "Get the key.", "to": "Alex", "waits_for": "Birch"},
        {"area": AREA, "strand": "archive", "done": "x", "open": "Look at it."},
        {"area": AREA, "done": "x", "open": "Tidy the folder."}]}))
        .unwrap();
    assert_eq!(
        view(&w, "2026-12-20").lines().take(4).collect::<Vec<_>>(),
        [
            "now (2 of 3 live strands; the sessions' words):",
            "  awaited  birch / report: Send it., for Jo [since 2026-08-01]",
            "  chase  birch / licence: Get the key., for Alex [waits for Birch, 141 days]",
            "not shown: 1 untouched over 60 days, 1 open lines without a strand (project)",
        ]
    );
}

/// A line for `name` on the message `position`.
fn a_line(name: &str, position: usize, more: Value) -> Value {
    let mut l = json!({"area": AREA, "strand": name, "done": "x", "position": position});
    l.as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    l
}

/// Notes one line for the chat `id` in an unattended run.
fn by_night(w: &World, id: &str, line: Value) -> Result<NoteOutcome, String> {
    let d = json!({"session": id, "stamp": w.stamp(id), "log": [line]});
    w.send(d, NOW, By::Unattended).map_err(|e| e.to_string())
}

/// A day agreed after an end opens the strand again, in either order of
/// noting, and what is opened later keeps it.
#[test]
fn a_day_agreed_after_an_end_opens_the_strand() {
    let agreed = "Jo and I agreed on the ninth of January.";
    for end_first in [true, false] {
        let w = World::new(&["birch"]);
        w.chat("s-1", &[("Jo needs the spec.", "2026-12-01T09:00:00Z")]);
        w.chat("s-2", &[("The spec is finished.", "2026-12-02T09:00:00Z")]);
        w.chat(
            "s-3",
            &[
                (agreed, "2026-12-04T09:00:00Z"),
                ("It needs a table.", "2026-12-05T09:00:00Z"),
            ],
        );
        let send = |id: &str, l: Value| w.note(id, json!({"log": [l]})).unwrap();
        let end = || {
            send(
                "s-2",
                a_line(
                    "spec",
                    1,
                    json!({"ended": true, "quote": "The spec is finished."}),
                ),
            )
        };
        send(
            "s-1",
            a_line("spec", 1, json!({"open": "Send it.", "to": "Jo"})),
        );
        if end_first {
            end();
        }
        let day = json!({"due": "2027-01-09", "due_is": "agreed", "quote": agreed});
        send("s-3", a_line("spec", 1, day));
        if !end_first {
            end();
        }
        let s = strand_of(&w, "spec");
        assert!(s.is_live(), "{end_first}");
        assert_eq!((s.due.as_deref(), s.to), (Some("2027-01-09"), None));
        w.note("s-3", json!({"reread": true, "log": [a_line("spec", 1, json!({"due": "2027-01-09", "due_is": "agreed", "quote": agreed})),
            a_line("spec", 2, json!({"open": "Add a table."}))]}))
            .unwrap();
        assert_eq!(strand_of(&w, "spec").due.as_deref(), Some("2027-01-09"));
    }
}

/// An unattended run gives a strand `done` and `open`, nothing else: the
/// refusal says what to leave out and where it goes.
#[test]
fn an_unattended_run_gives_only_words() {
    let said = "Jo may get it on the fifth of May I guess.";
    let w = World::new(&["birch"]);
    w.chat("s-n", &[(said, "2026-12-05T09:00:00Z")]);
    for (more, why) in [
        (
            json!({"due": "2027-05-05", "due_is": "agreed", "quote": said}),
            "leave out due, due_is, quote",
        ),
        (json!({"due": "2027-05-05"}), "leave out due;"),
        (json!({"to": "Ines"}), "leave out to;"),
        (json!({"waits_for": "me"}), "leave out waits_for;"),
        (json!({"ended": false}), "leave out ended;"),
    ] {
        let mut l = a_line("spec", 1, more);
        l["open"] = json!("Send it.");
        let e = by_night(&w, "s-n", l).map(|o| o.strands);
        assert!(
            e.as_ref()
                .is_err_and(|e| e.contains(why) && e.contains("words into open")),
            "{why}: {e:?}"
        );
    }
}

/// What a night run has read the person ends the next morning, without a
/// new message and without a re-read; the same note twice adds nothing.
#[test]
fn an_end_on_what_a_night_run_read() {
    let sent = "The export spec is with Jo now.";
    let w = World::new(&["birch"]);
    w.chat(
        "s-1",
        &[
            ("Jo needs the export spec.", "2026-12-01T09:00:00Z"),
            (sent, "2026-12-02T09:00:00Z"),
        ],
    );
    by_night(
        &w,
        "s-1",
        a_line("spec", 2, json!({"open": "Send it, or is it sent?"})),
    )
    .unwrap();
    let end = || {
        w.note(
            "s-1",
            json!({"log": [a_line("spec", 2, json!({"ended": true, "quote": sent}))]}),
        )
    };
    end().unwrap();
    assert_eq!(strand_of(&w, "spec").ended.as_deref(), Some(sent));
    assert!(end().unwrap_err().to_string().contains("noted already"));
}

/// In the view what is promised stands before what is only the person's
/// turn, also when it waits for someone else.
#[test]
fn a_promise_comes_before_the_persons_turn() {
    let w = World::new(&["alder", "birch", "cedar"]);
    let day = "The migration is agreed for the first of March.";
    w.chat("s-1", &[(day, "2026-12-01T09:00:00Z")]);
    w.chat("s-2", &[("These are all mine.", "2026-11-20T09:00:00Z")]);
    let promise = json!({"open": "Move it.", "waits_for": "Cedar", "due": "2027-03-01", "due_is": "agreed", "quote": day});
    let mut l = [
        a_line("move", 1, promise),
        a_line(
            "offer",
            1,
            json!({"open": "Price it.", "to": "Jo", "waits_for": "Jo"}),
        ),
    ];
    l[0]["area"] = json!("projects/cedar");
    l[1]["area"] = json!("projects/cedar");
    w.note("s-1", json!({"log": l})).unwrap();
    let mine: Vec<Value> = ["alder", "birch"]
        .iter()
        .flat_map(|p| {
            ["one-task", "second-job", "third-thing"].map(|n| {
                let mut l = a_line(n, 1, json!({"open": "Do it.", "waits_for": "me"}));
                l["area"] = json!(format!("projects/{p}"));
                l
            })
        })
        .collect();
    w.note("s-2", json!({"log": mine})).unwrap();
    let v = view(&w, "2026-12-20");
    assert_eq!(
        v.lines().skip(1).take(3).collect::<Vec<_>>(),
        [
            "  chase  cedar / move: Move it. [waits for Cedar, 19 days, due 2027-03-01]",
            "  chase  cedar / offer: Price it., for Jo [waits for Jo, 19 days]",
            "  yours  alder / one-task: Do it. [me, 30 days]",
        ],
        "{v}"
    );
    assert!(v.contains("not shown: 1 waiting for the person\n"), "{v}");
}

/// Without its project a line keeps all it says, as words, and its quote is
/// checked all the same.
#[test]
fn nothing_is_dropped_without_the_project() {
    let w = World::new(&["birch"]);
    let said = "Jo gets the form on the eighth of January.";
    w.chat("s-1", &[(said, "2026-12-01T09:00:00Z")]);
    let send = |quote: &str| {
        let mut l = a_line(
            "form",
            1,
            json!({"to": "Jo", "due": "2027-01-08", "due_is": "agreed", "quote": quote}),
        );
        (l["area"], l["done"]) = (json!("projects/cedar"), json!("Took it on."));
        w.note("s-1", json!({"new_projects": [{"slug": "cedar", "title": "Cedar", "goal": "Help Cedar."}], "log": [l]}))
    };
    assert!(send("Jo gets it in January.").is_err());
    send(said).unwrap();
    let (lines, _) = log_lines(&w.data).unwrap();
    assert_eq!(
        lines[0].done,
        format!(
            "[cedar / form] Took it on.; due 2027-01-08 (agreed); for Jo; the person: \"{said}\""
        )
    );
    let note = std::fs::read_to_string(w.data.join("_europenny/sessions/notes/s-1.md")).unwrap();
    assert!(
        !note.contains("- at:") && !note.contains("- strand:"),
        "{note}"
    );
}

/// What waits for the person is shown as long as there is room, however
/// fresh it is.
#[test]
fn what_waits_for_the_person_fills_the_view() {
    let w = World::new(&["birch"]);
    w.chat("s-1", &[("Two things are mine.", "2026-12-18T09:00:00Z")]);
    w.chat(
        "s-2",
        &[(
            "And an older one, the handbook by the first of March.",
            "2026-12-15T09:00:00Z",
        )],
    );
    w.note(
        "s-1",
        json!({"log": [a_line("slides", 1, json!({"open": "Draw them.", "waits_for": "me"})),
        a_line("roof", 1, json!({"open": "Look at it."}))]}),
    )
    .unwrap();
    w.note("s-2", json!({"log": [a_line("handbook", 1, json!({"open": "Write it.", "waits_for": "me", "due": "2027-03-01", "due_is": "agreed", "quote": "And an older one, the handbook by the first of March."}))]}))
        .unwrap();
    assert_eq!(
        view(&w, "2026-12-20").lines().take(4).collect::<Vec<_>>(),
        [
            "now (2 of 3 live strands; the sessions' words):",
            "  yours  birch / handbook: Write it. [me, 5 days, due 2027-03-01]",
            "  yours  birch / slides: Draw them. [me, 2 days]",
            "not shown: 1 moving",
        ]
    );
}

/// The answer names the words a day rests on, and a day or a person that
/// another took the place of.
#[test]
fn a_replaced_day_is_named() {
    let days = [
        "Jo and I agreed on the fifth of January.",
        "Now it is the ninth, Jo agreed.",
    ];
    let w = World::new(&["birch"]);
    let day = |i: usize, due: &str, to: &str| {
        w.chat(
            &format!("s-{i}"),
            &[(days[i], &format!("2026-12-0{}T09:00:00Z", i + 1))],
        );
        let l = a_line(
            "spec",
            1,
            json!({"open": "Send it.", "to": to, "due": due, "due_is": "agreed", "quote": days[i]}),
        );
        w.note(&format!("s-{i}"), json!({"log": [l]}))
            .unwrap()
            .strands[0]
            .clone()
    };
    let t = day(0, "2027-01-05", "Jo");
    assert!(
        t.contains(&format!("; the day rests on \"{}\"", days[0])),
        "{t}"
    );
    let t = day(1, "2027-01-09", "Alex");
    assert!(
        t.contains("; no longer: due 2027-01-05, for Jo (give"),
        "{t}"
    );
}

/// One message that ends a piece and names the next: the refusal says how to
/// note it, and that way the old day is gone.
#[test]
fn an_end_and_new_work_in_one_message() {
    let w = World::new(&["birch"]);
    let said = "The deck is sent. Now they want a German version, which I will do next week and then send as well, together with the notes for the speaker. Nothing else is planned for it at the moment, and nobody waits. The rest of the material stays as it is until the summer, and then we will see.";
    w.chat(
        "s-1",
        &[
            ("Jo gets the deck on the fifth.", "2026-12-01T09:00:00Z"),
            (said, "2026-12-02T09:00:00Z"),
        ],
    );
    let first = a_line(
        "deck",
        1,
        json!({"open": "Send it.", "to": "Jo", "due": "2027-01-05", "due_is": "agreed", "quote": "Jo gets the deck on the fifth."}),
    );
    let two = |b: Value, c: Value| w.note("s-1", json!({"log": [first, b, c]}));
    let e = two(
        a_line(
            "deck",
            2,
            json!({"ended": true, "quote": "The deck is sent."}),
        ),
        a_line("deck", 2, json!({"open": "Translate it."})),
    );
    let e = e.unwrap_err().to_string();
    assert!(e.contains("due = \"\" and to = \"\""), "{e}");
    two(
        a_line(
            "deck",
            2,
            json!({"open": "Translate it.", "due": "", "to": ""}),
        ),
        json!({"area": AREA, "done": "x"}),
    )
    .unwrap();
    let s = strand_of(&w, "deck");
    assert_eq!(
        (s.open.as_deref(), s.due, s.to),
        (Some("Translate it."), None, None)
    );
}

/// Whether words end a piece of work is the session's to judge: no word in
/// them decides. The answer asks back, and the end is taken back on the
/// same message, whole.
#[test]
fn the_session_judges_whether_words_end_a_strand() {
    let w = World::new(&["birch"]);
    let agreed = "Jo and I agreed on the ninth of January.";
    for (i, s) in [
        "We shipped the fast path this morning.",
        "The still image export is finished.",
        "The report went out today.",
        "We are not doing the webinar any more.",
        "I believe in short lists, and this one is done.",
        "Das fast leere Lager ist verkauft.",
        "Der noch offene Betrag ist bezahlt, die Sache ist erledigt.",
        "Habe ich heute abgeschickt.",
        "Das machen wir nicht mehr.",
    ]
    .into_iter()
    .enumerate()
    {
        let (id, name) = (format!("s-{i}"), format!("matter-{i}"));
        let said = [
            (agreed, "2026-12-01T09:00:00Z"),
            (s, "2026-12-02T09:00:00Z"),
        ];
        w.chat(&id, &said);
        let open = json!({"open": "Do it.", "to": "Jo", "due": "2027-01-09", "due_is": "agreed", "quote": agreed});
        let end = a_line(&name, 2, json!({"ended": true, "quote": s}));
        by_night(&w, &id, end.clone()).unwrap_err();
        let out = w
            .note(&id, json!({"log": [a_line(&name, 1, open), end]}))
            .unwrap();
        assert_eq!(
            out.strands[0],
            format!(
                "strand birch / {name} ended: \"{s}\" (if these words leave something open: the same line without quote, with ended = false)"
            )
        );
        assert!(!strand_of(&w, &name).is_live());
        // The words did not mean that.
        let back = a_line(&name, 2, json!({"ended": false}));
        by_night(&w, &id, back.clone()).unwrap_err();
        let out = w.note(&id, json!({"log": [back]})).unwrap();
        assert!(
            out.strands[0].contains(&format!("(open again; it had ended: \"{s}\")")),
            "{out:?}"
        );
        let now = strand_of(&w, &name);
        assert_eq!(
            (now.open.as_deref(), now.due.as_deref(), now.to.as_deref()),
            (Some("Do it."), Some("2027-01-09"), Some("Jo"))
        );
        assert!(now.is_live() && now.due_is == DueIs::Agreed);
    }
    // With the quote it is refused, and the refusal says why.
    let line = a_line("matter-0", 2, json!({"ended": false, "quote": "x"}));
    let e = w.note("s-0", json!({"log": [line]})).unwrap_err();
    assert!(
        e.to_string().contains("quote goes with ended = true"),
        "{e}"
    );
    // They did after all.
    let quote = "We shipped the fast path this morning.";
    let line = a_line("matter-0", 2, json!({"ended": true, "quote": quote}));
    w.note("s-0", json!({"log": [line]})).unwrap();
    assert!(!strand_of(&w, "matter-0").is_live());
}

/// In a live chat a short question after the words holds up no
/// end and no day; of a chat read later it does.
#[test]
fn a_short_question_after_an_end_counts_only_later() {
    let sent = "The export spec went out to Jo today.";
    let agreed = "Jo and I agreed on the ninth of January.";
    for (at, live) in [
        ("2026-12-20T17:55:00Z", true),
        ("2026-12-20T17:54:59Z", false),
    ] {
        let w = World::new(&["birch"]);
        let said = [format!("{agreed} oder?"), format!("{sent} right?")];
        w.chat("s-1", &[(&said[0], "2026-12-20T17:00:00Z"), (&said[1], at)]);
        let day = a_line(
            "export-spec",
            1,
            json!({"open": "Send it.", "due": "2027-01-09", "due_is": "agreed", "quote": agreed}),
        );
        let end = a_line("export-spec", 2, json!({"ended": true, "quote": sent}));
        for line in [day, end] {
            let r = w.note("s-1", json!({"log": [line]}));
            match live {
                true => drop(r.unwrap()),
                false => {
                    let e = r.unwrap_err().to_string();
                    assert!(e.contains(QUESTION_FOLLOWS), "{e}");
                }
            }
        }
    }
}

/// The queue gives the newest chat first: an end comes before the promise it
/// ends, is kept, and the answer names what is open there in case it is the
/// same matter.
#[test]
fn an_end_noted_before_its_opening_is_kept() {
    let agreed = "Jo and I agreed on the fourth of December.";
    let sent = "The onboarding deck is with Jo.";
    let w = World::new(&["birch"]);
    w.chat("s-1", &[("The handbook is next.", "2026-12-01T09:00:00Z")]);
    w.note(
        "s-1",
        json!({"log": [a_line("handbook", 1, json!({"open": "Write it."}))]}),
    )
    .unwrap();
    w.chat("s-2", &[(sent, "2026-12-03T09:00:00Z")]);
    let out = w
        .note(
            "s-2",
            json!({"log": [a_line("deck", 1, json!({"ended": true, "quote": sent}))]}),
        )
        .unwrap();
    assert!(
        out.strands[0].contains("no line opened it so far")
            && out.strands[0].contains("live in birch: handbook"),
        "{:?}",
        out.strands
    );
    w.chat("s-0", &[(agreed, "2026-12-02T09:00:00Z")]);
    let open =
        json!({"open": "Send the deck.", "due": "2026-12-04", "due_is": "agreed", "quote": agreed});
    let out = w
        .note("s-0", json!({"log": [a_line("deck", 1, open)]}))
        .unwrap();
    assert!(
        out.strands[0].starts_with("strand birch / deck ended: "),
        "{:?}",
        out.strands
    );
    let s = strand_of(&w, "deck");
    assert_eq!(
        (s.ended.as_deref(), s.open.as_deref()),
        (Some(sent), Some("Send the deck."))
    );
    assert!(!view(&w, "2026-12-20").contains("overdue"));
}

/// What only a night run read reaches the person: beside the state of its
/// strand, also of an ended one, and in the view, until an attended line on
/// the same or a later message settles it.
#[test]
fn a_hint_of_a_night_run_is_shown_until_it_is_settled() {
    let agreed = "Jo and I agreed on the fifth of January.";
    let sent = "The draft is with Alex now.";
    let night =
        "Jo wants the spec by the third, Alex a second draft, and the form is due on the eighth.";
    let w = World::new(&["birch"]);
    w.chat(
        "s-1",
        &[
            (agreed, "2026-12-01T09:00:00Z"),
            (sent, "2026-12-04T09:00:00Z"),
        ],
    );
    w.note("s-1", json!({"log": [
        a_line("spec", 1, json!({"open": "Send it.", "due": "2027-01-05", "due_is": "agreed", "quote": agreed})),
        a_line("draft", 1, json!({"open": "Send the draft."})),
        a_line("draft", 2, json!({"ended": true, "quote": sent}))]}))
        .unwrap();
    w.chat("s-n", &[(night, "2026-12-08T09:00:00Z")]);
    let d = json!({"session": "s-n", "stamp": w.stamp("s-n"), "log": [
        a_line("spec", 1, json!({"open": "Now by 3 January."})),
        a_line("draft", 1, json!({"open": "Send a second draft."})),
        a_line("form", 1, json!({"open": "Send the form by 8 January."}))]});
    w.send(d, NOW, By::Unattended).unwrap();
    let ask = "(night run, 2026-12-08; ask the person)";
    let v = view(&w, "2027-02-20");
    assert_eq!(
        v.lines().take(5).map(str::trim).collect::<Vec<_>>(),
        [
            "now (2 of 2 live strands; the sessions' words):",
            "overdue 46 days  birch / spec: Send it.",
            &format!("unconfirmed  birch / draft: \"Send a second draft.\" {ask}"),
            &format!("unconfirmed  birch / form: \"Send the form by 8 January.\" {ask}"),
            "not shown: 1 noted by a night run, unconfirmed",
        ],
        "{v}"
    );
    let c = w.card("birch");
    assert!(c.contains("due 2027-01-05"), "{c}");
    for hint in [
        format!("spec: \"Now by 3 January.\" {ask}"),
        format!("draft: \"Send a second draft.\" {ask}"),
    ] {
        assert!(c.contains(&hint), "{hint}: {c}");
    }
    assert!(!strand_of(&w, "draft").is_live());
    // Asked, the person says that the third holds and the draft is nothing.
    let answer = "The third holds, the draft is nothing and the form goes out.";
    w.chat("s-4", &[(answer, "2026-12-21T09:00:00Z")]);
    let moved =
        json!({"hint_settled": true, "due": "2027-01-03", "due_is": "agreed", "quote": answer});
    let out = w.note("s-4", json!({"log": [a_line("spec", 1, moved), a_line("draft", 1, json!({"hint_settled": true})), a_line("form", 1, json!({"open": "Send the form.", "hint_settled": true}))]})).unwrap();
    assert!(
        out.strands
            .iter()
            .any(|x| x.contains("settles what a night run noted: \"Now by 3 January.\"")),
        "{:?}",
        out.strands
    );
    assert!(
        !w.card("birch").contains("night run") && !view(&w, "2026-12-20").contains("unconfirmed")
    );
}

/// A person it is for opens a strand as a day that binds does: an older end
/// noted last does not end it.
#[test]
fn a_person_named_after_an_end_opens_the_strand() {
    let sent = "The spec went out this morning.";
    let w = World::new(&["birch"]);
    w.chat(
        "s-1",
        &[
            ("A spec is needed.", "2026-12-01T09:00:00Z"),
            ("Jo needs it as well.", "2026-12-05T09:00:00Z"),
        ],
    );
    w.note("s-1", json!({"log": [a_line("spec", 1, json!({"open": "Send it."})), a_line("spec", 2, json!({"to": "Jo"}))]})).unwrap();
    w.chat("s-2", &[(sent, "2026-12-03T09:00:00Z")]);
    w.note(
        "s-2",
        json!({"log": [a_line("spec", 1, json!({"ended": true, "quote": sent}))]}),
    )
    .unwrap();
    let s = strand_of(&w, "spec");
    assert_eq!((s.is_live(), s.to.as_deref()), (true, Some("Jo")));
}

/// The same message noted again: a corrected day goes in, also back again;
/// the same line does not.
#[test]
fn a_corrected_line_on_the_same_message_goes_in() {
    let said = "Jo and I agreed on the ninth of January, or was it the sixth.";
    let w = World::new(&["birch"]);
    w.chat("s-1", &[(said, "2026-12-01T09:00:00Z")]);
    let day = |d: &str| {
        let l = a_line(
            "spec",
            1,
            json!({"open": "Send it.", "due": d, "due_is": "agreed", "quote": said}),
        );
        w.note("s-1", json!({"log": [l]}))
            .map_err(|e| e.to_string())
    };
    for d in ["2027-01-09", "2027-01-06", "2027-01-09"] {
        day(d).unwrap();
        assert_eq!(strand_of(&w, "spec").due.as_deref(), Some(d));
        assert!(day(d).unwrap_err().contains("noted already"));
    }
}

/// Work done while waiting does not reset the wait for someone: it runs from
/// the message at which the name was given.
#[test]
fn the_wait_for_someone_has_its_own_start() {
    let w = World::new(&["birch"]);
    let mut said: Vec<(String, String)> = Vec::new();
    let mut line = |day: u32, more: Value| {
        said.push((
            format!("Statement of day {day}."),
            format!("2026-12-{day:02}T09:00:00Z"),
        ));
        let chat: Vec<(&str, &str)> = said.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        w.chat("s-1", &chat);
        w.note(
            "s-1",
            json!({"log": [a_line("accounts", said.len(), more)]}),
        )
        .unwrap();
        view(&w, "2026-12-23")
    };
    let chase = |v: &str, days: u32| {
        v.contains(&format!(
            "  chase  birch / accounts: Get the accounts. [waits for Alder, {days} days]"
        ))
    };
    line(
        7,
        json!({"open": "Get the accounts.", "waits_for": "Alder"}),
    );
    let v = line(12, json!({}));
    assert!(chase(&v, 16), "{v}");
    let v = line(13, json!({"waits_for": "Alder"}));
    assert!(chase(&v, 16), "{v}");
    let c = w.card("birch");
    assert!(
        c.contains("[waits for Alder since 2026-12-07] (last line 2026-12-13)"),
        "{c}"
    );
    let sent = json!({"ended": true, "quote": "Statement of day 14."});
    assert!(!line(14, sent).contains("chase"));
    assert!(chase(&line(15, json!({"ended": false})), 16));
    // Another name, a cleared one and new work after an end start anew.
    let v = line(16, json!({"waits_for": "Cedar"}));
    assert!(!v.contains("chase"), "{v}");
    line(17, json!({"waits_for": ""}));
    line(18, json!({"waits_for": "Alder"}));
    assert_eq!(
        strand_of(&w, "accounts")
            .line()
            .matches("since 2026-12-18")
            .count(),
        1
    );
    line(19, json!({"ended": true, "quote": "Statement of day 19."}));
    line(20, json!({"open": "Get new ones.", "waits_for": "Alder"}));
    assert!(
        strand_of(&w, "accounts")
            .line()
            .contains("since 2026-12-20")
    );
}

/// A hint stays through other work until an attended line says it is
/// settled, or a later end. When the answer was noted does not matter, only
/// that it was given after the night run noted the hint.
#[test]
fn a_hint_stays_until_it_is_settled() {
    let agreed = "Jo and I agreed on the twelfth of January.";
    let night = "Jo moved the day to the twenty-fourth of December.";
    let hint = "Now due 24 December.";
    for settled_first in [false, true] {
        let w = World::new(&["birch"]);
        w.chat("s-1", &[(agreed, "2026-12-01T09:00:00Z")]);
        w.note("s-1", json!({"log": [a_line("spec", 1, json!({"open": "Send it.", "due": "2027-01-12", "due_is": "agreed", "quote": agreed}))]})).unwrap();
        w.chat("s-n", &[(night, "2026-12-08T09:00:00Z")]);
        w.chat(
            "s-2",
            &[
                ("Now the examples.", "2026-12-09T09:00:00Z"),
                ("That move was another paper.", "2026-12-10T09:00:00Z"),
            ],
        );
        let read = || {
            let line = a_line("spec", 1, json!({"open": hint}));
            by_night_at(&w, "s-n", "2026-12-09T03:00:00.000Z", line)
        };
        let send = |l: Value| w.note("s-2", json!({"log": [l]})).unwrap().strands[0].clone();
        if !settled_first {
            read();
            let t = send(a_line("spec", 1, json!({"done": "Updated the examples."})));
            assert!(t.contains(hint) && t.contains("hint_settled = true"), "{t}");
            assert!(w.card("birch").contains(hint) && view(&w, "2026-12-20").contains(hint));
        }
        let t = send(a_line("spec", 2, json!({"hint_settled": true})));
        assert_eq!(
            t.contains("no hint was noted before this message"),
            settled_first,
            "{t}"
        );
        if settled_first {
            read();
        }
        assert!(!w.card("birch").contains(hint), "{settled_first}");
        assert_eq!(strand_of(&w, "spec").due.as_deref(), Some("2027-01-12"));
        // Not by a night run.
        w.chat("s-m", &[("Something else.", "2026-12-11T09:00:00Z")]);
        let e = by_night(&w, "s-m", a_line("spec", 1, json!({"hint_settled": true})));
        assert!(e.unwrap_err().contains("leave out hint_settled"));
        // A later end settles it; taken back, the hint stands again.
        by_night(
            &w,
            "s-m",
            a_line("spec", 1, json!({"open": "Perhaps a table."})),
        )
        .unwrap();
        let end = "The spec is with Jo now.";
        w.chat(
            "s-3",
            &[
                (end, "2026-12-12T09:00:00Z"),
                ("No, that was another one.", "2026-12-13T09:00:00Z"),
            ],
        );
        w.note(
            "s-3",
            json!({"log": [a_line("spec", 1, json!({"ended": true, "quote": end}))]}),
        )
        .unwrap();
        assert!(!w.card("birch").contains("Perhaps a table."));
        w.note(
            "s-3",
            json!({"log": [a_line("spec", 2, json!({"ended": false}))]}),
        )
        .unwrap();
        assert!(w.card("birch").contains("Perhaps a table."));
    }
}

/// A day wrongly taken as agreed is taken back in one line, to a target or
/// to nothing; the answer beside the quoted words says how.
#[test]
fn a_wrong_agreed_day_is_taken_back_in_one_line() {
    let said = "Jo hopes to have it by the ninth of January.";
    for (fix, due) in [
        (
            json!({"due": "2027-01-09", "due_is": "proposed"}),
            Some("2027-01-09"),
        ),
        (json!({"due": ""}), None),
    ] {
        let w = World::new(&["birch"]);
        w.chat("s-1", &[(said, "2026-12-01T09:00:00Z")]);
        let day =
            json!({"open": "Send it.", "due": "2027-01-09", "due_is": "agreed", "quote": said});
        let t = w
            .note("s-1", json!({"log": [a_line("spec", 1, day)]}))
            .unwrap()
            .strands[0]
            .clone();
        assert!(
            t.contains(said) && t.contains("due_is = \"proposed\"") && t.contains("due = \"\""),
            "{t}"
        );
        let t = w
            .note("s-1", json!({"log": [a_line("spec", 1, fix)]}))
            .unwrap()
            .strands[0]
            .clone();
        assert!(t.contains("no longer: due 2027-01-09"), "{t}");
        let s = strand_of(&w, "spec");
        assert_eq!(
            (s.due.as_deref(), s.due_is.is_firm(), s.due_rests_on),
            (due, false, None)
        );
        assert!(!view(&w, "2027-02-20").contains("overdue"));
    }
}

/// Notes one line for the chat `id` in an unattended run at `now`.
fn by_night_at(w: &World, id: &str, now: &str, line: Value) {
    let d = json!({"session": id, "stamp": w.stamp(id), "log": [line]});
    w.send(d, now, By::Unattended).unwrap();
}

/// A suggestion of a night run that is all its strand rests on, answered
/// with no: nothing is open there, on the card, in the view and in search.
/// Its history stays, and a new suggestion or real work opens it again.
#[test]
fn a_rejected_suggestion_leaves_nothing_open() {
    let hint = "Send Jo the payroll export.";
    let w = World::new(&["birch"]);
    w.chat("s-n", &[("Jo talked of payroll.", "2026-12-08T09:00:00Z")]);
    let line = a_line("payroll", 1, json!({"open": hint}));
    by_night_at(&w, "s-n", "2026-12-09T03:00:00.000Z", line);
    assert!(strand_of(&w, "payroll").is_live());
    w.chat(
        "s-1",
        &[
            ("No, Jo needs no export.", "2026-12-10T09:00:00Z"),
            ("Now we do send Jo an export.", "2026-12-14T09:00:00Z"),
        ],
    );
    let no = a_line(
        "payroll",
        1,
        json!({"done": "No export.", "hint_settled": true}),
    );
    let told = w.note("s-1", json!({"log": [no]})).unwrap().strands[0].clone();
    assert!(
        told.contains("payroll closed: nothing is open in it"),
        "{told}"
    );
    let card = w.card("birch");
    assert!(!card.contains(hint), "{card}");
    assert!(card.contains("ended strands: payroll 2026-12-10"), "{card}");
    let v = view(&w, "2026-12-20");
    assert!(!v.contains("payroll") && !v.contains("live strands"), "{v}");
    let states = || -> Vec<String> {
        let (lines, _) = crate::note::log_lines(&w.data).unwrap();
        lines.into_iter().filter_map(|l| l.strand_state).collect()
    };
    let is = states();
    assert!(
        is.len() == 2 && is.iter().all(|s| s.starts_with("ended 2026-12-10")),
        "{is:?}"
    );
    // A later suggestion is asked about again.
    w.chat("s-m", &[("Jo asked once more.", "2026-12-12T09:00:00Z")]);
    let again = a_line("payroll", 1, json!({"open": "Ask Jo again."}));
    by_night_at(&w, "s-m", "2026-12-13T03:00:00.000Z", again);
    let s = strand_of(&w, "payroll");
    assert_eq!(
        (s.is_live(), s.open.as_deref()),
        (true, Some("Ask Jo again."))
    );
    let yes = a_line(
        "payroll",
        2,
        json!({"open": "Send it.", "hint_settled": true}),
    );
    w.note("s-1", json!({"log": [yes]})).unwrap();
    let s = strand_of(&w, "payroll");
    assert_eq!((s.is_live(), s.open.as_deref()), (true, Some("Send it.")));
}

/// An answer settles the suggestions there were when it was given, not one
/// from an older chat that a night run reads afterwards.
#[test]
fn an_answer_does_not_settle_a_suggestion_not_yet_made() {
    let w = World::new(&["birch"]);
    w.chat("s-1", &[("A spec is needed.", "2026-12-01T09:00:00Z")]);
    let open = a_line("spec", 1, json!({"open": "Write it."}));
    w.note("s-1", json!({"log": [open]})).unwrap();
    w.chat("s-a", &[("Is approval needed.", "2026-12-08T09:00:00Z")]);
    w.chat("s-b", &[("Jo needs it sooner.", "2026-12-09T09:00:00Z")]);
    w.chat("s-2", &[("No approval needed.", "2026-12-10T09:00:00Z")]);
    let hint = |s: &str| a_line("spec", 1, json!({"open": s}));
    by_night_at(
        &w,
        "s-a",
        "2026-12-09T03:00:00.000Z",
        hint("Check the approval."),
    );
    let no = a_line("spec", 1, json!({"hint_settled": true}));
    let told = w.note("s-2", json!({"log": [no.clone()]})).unwrap();
    assert!(told.strands[0].contains("settles what a night run noted: \"Check"));
    by_night_at(
        &w,
        "s-b",
        "2026-12-11T03:00:00.000Z",
        hint("Jo needs it by 3 January."),
    );
    let card = w.card("birch");
    assert!(!card.contains("Check the approval."), "{card}");
    assert!(card.contains("Jo needs it by 3 January."), "{card}");
    assert!(view(&w, "2026-12-20").contains("Jo needs it by 3 January."));
    // The older answer cannot be used for it; one given afterwards can.
    w.chat("s-3", &[("Yes, by the third.", "2026-12-12T09:00:00Z")]);
    let told = w.note("s-3", json!({"log": [no]})).unwrap();
    assert!(told.strands[0].contains("settles what a night run noted: \"Jo needs"));
    assert!(!w.card("birch").contains("night run"));
}

/// Without an answer the day it closed is that of its last line, never empty.
#[test]
fn a_suggestion_covered_by_an_old_end_closes_on_a_day() {
    let end = "The menu went out to everyone this morning.";
    let day = "Jo and I agreed on the ninth of January.";
    let w = World::new(&["birch"]);
    w.chat("s-n", &[("A menu perhaps.", "2026-12-02T09:00:00Z")]);
    let hint = a_line("menu", 1, json!({"open": "Write the menu."}));
    by_night_at(&w, "s-n", "2026-12-03T03:00:00.000Z", hint);
    w.chat(
        "s-1",
        &[
            (end, "2026-12-04T09:00:00Z"),
            (day, "2026-12-05T09:00:00Z"),
            ("No day after all.", "2026-12-06T09:00:00Z"),
        ],
    );
    let agreed = json!({"due": "2027-01-09", "due_is": "agreed", "quote": day});
    let log = [
        a_line("menu", 1, json!({"ended": true, "quote": end})),
        a_line("menu", 2, agreed),
        a_line("menu", 3, json!({"due": ""})),
    ];
    w.note("s-1", json!({"log": log})).unwrap();
    let s = strand_of(&w, "menu");
    assert_eq!(s.ended_on.as_deref(), Some("2026-12-06"));
}
