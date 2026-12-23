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
