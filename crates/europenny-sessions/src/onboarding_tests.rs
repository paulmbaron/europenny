//! Setting europenny up: past chats read on the person's yes, and the status
//! that changes nothing. Every folder is a temporary one.

use std::path::{Path, PathBuf};

use serde_json::json;

use crate::onboarding::EARLIER_POINTERS;
use crate::transcript::codex_tests::{THREAD, head, user};
use crate::*;

const LEARNED: &str = "2026-12-20T09:00:00.000Z";
const NOW: &str = "2026-12-20T12:00:00.000Z";

struct World {
    tmp: tempfile::TempDir,
    data: PathBuf,
    claude: PathBuf,
    codex: PathBuf,
}

fn typed(text: &str, at: &str) -> String {
    json!({"type": "user", "timestamp": at, "isSidechain": false,
        "origin": {"kind": "human", "promptSource": "typed"},
        "message": {"role": "user", "content": text}})
    .to_string()
        + "\n"
}

fn set_time(p: &Path, t: &str) {
    let t: std::time::SystemTime = chrono::DateTime::parse_from_rfc3339(t).unwrap().into();
    let f = std::fs::File::options().write(true).open(p).unwrap();
    f.set_modified(t).unwrap();
}

impl World {
    fn new() -> World {
        let tmp = tempfile::tempdir().unwrap();
        let w = World {
            data: tmp.path().join("data"),
            claude: tmp.path().join("claude"),
            codex: tmp.path().join("codex"),
            tmp,
        };
        ensure_data_dir(&w.data).unwrap();
        w
    }

    /// A Claude Code chat last written at `modified`.
    fn chat(&self, id: &str, lines: &[String], modified: &str) -> PathBuf {
        let p = self.claude.join("projects/p").join(format!("{id}.jsonl"));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, lines.concat()).unwrap();
        set_time(&p, modified);
        p
    }

    /// No client without hooks keeps chats here.
    fn no_homes(&self) -> Outside {
        Outside {
            homes: ClientHomes::none(),
            ..self.outside()
        }
    }

    /// The start hook of a chat: teaches the root at [`LEARNED`].
    fn hook(&self, id: &str, transcript: &Path) {
        let input = json!({"session_id": id, "transcript_path": transcript,
            "hook_event_name": "SessionStart"});
        let state = self.outside().state;
        let input = input.to_string();
        mark_start_with(
            &self.data,
            input.as_bytes(),
            LEARNED,
            false,
            state.as_deref(),
        )
        .unwrap();
    }

    fn codex_chat(&self, id: &str, at: &str, words: &str) -> PathBuf {
        let day = self.codex.join("sessions/2026/12/10");
        std::fs::create_dir_all(&day).unwrap();
        let p = day.join(format!("rollout-2026-12-10T09-00-00-{id}.jsonl"));
        let lines = [head(at, id, json!({})), user(at, id, words)];
        std::fs::write(&p, lines.join("\n") + "\n").unwrap();
        set_time(&p, at);
        p
    }

    fn outside(&self) -> Outside {
        Outside {
            claude: Some(self.claude.clone()),
            homes: ClientHomes::none().with(Client::Codex, &self.codex),
            state: Some(self.tmp.path().join("state")),
        }
    }

    fn past(&self, days: i64) -> Past {
        read_past(&self.data, days, NOW, &self.outside()).unwrap()
    }

    fn sweep(&self) -> SweepReport {
        sweep_with(&self.data, NOW, false, &self.outside(), &mut || {}).unwrap()
    }

    fn entry(&self, id: &str) -> QueueEntry {
        let q = read_queue(&self.data).unwrap().entries;
        q.into_iter().find(|e| e.session_id == id).unwrap()
    }

    fn settings(&self, text: &str) {
        std::fs::write(self.data.join("_europenny/europenny.toml"), text).unwrap();
    }

    fn check(&self, item: &str) -> Check {
        let all = setup_checks(&self.data, &self.outside(), NOW);
        let one = all.iter().find(|c| c.item == item);
        one.unwrap_or_else(|| panic!("{item}: {all:?}")).clone()
    }

    /// Every file below the data folder with its bytes.
    fn files(&self) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        fn walk(d: &Path, out: &mut std::collections::BTreeMap<PathBuf, Vec<u8>>) {
            for e in std::fs::read_dir(d).unwrap().map(Result::unwrap) {
                if e.path().is_dir() {
                    walk(&e.path(), out);
                } else {
                    out.insert(e.path(), std::fs::read(e.path()).unwrap());
                }
            }
        }
        let mut out = std::collections::BTreeMap::new();
        walk(&self.data, &mut out);
        out
    }
}

/// Three chats: one from before the root was learned, one that spans it, one
/// whose words all lie before but whose hook ran since.
fn three_chats() -> World {
    let w = World::new();
    w.chat(
        "s-old",
        &[typed("We sell the boat in May.", "2026-12-10T08:00:00Z")],
        "2026-12-10T08:00:00Z",
    );
    let span = w.chat(
        "s-span",
        &[
            typed("The lamp stays green.", "2026-12-11T08:00:00Z"),
            typed("The shed gets a new roof.", "2026-12-20T10:00:00Z"),
        ],
        "2026-12-20T10:00:00Z",
    );
    let settled = w.chat(
        "s-settled",
        &[typed("No carpet in the hall.", "2026-12-12T08:00:00Z")],
        "2026-12-12T08:00:00Z",
    );
    w.hook("s-span", &span);
    w.hook("s-settled", &settled);
    w.sweep();
    w
}

fn words(data: &Path) -> Vec<String> {
    let mut out: Vec<String> = archived_chats(data)
        .unwrap()
        .chats
        .iter()
        .flat_map(|c| c.messages.iter().map(|m| m.text.clone()))
        .collect();
    out.sort();
    out
}

#[test]
fn past_chats_are_read_on_a_yes_and_doing_it_again_changes_nothing() {
    let w = three_chats();
    assert_eq!(words(&w.data), ["The shed gets a new roof."]);
    assert_eq!(w.entry("s-settled").state, State::Read);
    let p = w.past(30);
    assert_eq!((p.roots, p.chats, p.configured), (1, 2, false));
    assert_eq!(p.since, "2026-11-20T12:00:00.000Z");
    let r = w.sweep();
    assert_eq!((r.added, r.unread), (1, 3), "{r:?}");
    // The copy holds the earlier words too, each once.
    let all = [
        "No carpet in the hall.",
        "The lamp stays green.",
        "The shed gets a new roof.",
        "We sell the boat in May.",
    ];
    assert_eq!(words(&w.data), all);
    assert_eq!(chats_waiting(&w.data).unwrap(), [(Client::ClaudeCode, 3)]);
    let d = session_digest(&w.data, "s-span", DigestRequest::default()).unwrap();
    assert!(d.render_text().contains("The lamp stays green."));
    // Again, later, and for fewer days: never forward.
    let before = w.files();
    for days in [30, 3] {
        let p = read_past(&w.data, days, "2026-12-20T13:00:00.000Z", &w.outside()).unwrap();
        assert_eq!((p.roots, p.chats), (0, 0));
    }
    assert_eq!(w.files(), before);
    w.sweep();
    assert_eq!(words(&w.data), all);
    // Further back goes further.
    assert_eq!(w.past(60).roots, 1);
}

#[test]
fn a_copy_without_its_transcript_keeps_the_earlier_words() {
    let w = three_chats();
    w.past(30);
    w.sweep();
    std::fs::remove_file(w.claude.join("projects/p/s-span.jsonl")).unwrap();
    w.sweep();
    let d = session_digest(&w.data, "s-span", DigestRequest::default()).unwrap();
    assert!(d.render_text().contains("The lamp stays green."));
}

#[test]
fn a_noted_chat_stays_as_it_is_and_a_forgotten_one_too() {
    let w = three_chats();
    let d = session_digest(&w.data, "s-span", DigestRequest::default()).unwrap();
    let draft = json!({"session": "s-span", "stamp": d.stamp, "nothing": true});
    note_session(
        &europenny_intake::IntakeConfig::new(&w.data),
        &serde_json::from_value(draft).unwrap(),
        NOW,
        By::Full,
    )
    .unwrap();
    forget(&w.data, "s-settled", NOW, false).unwrap();
    let before = (w.entry("s-span"), w.entry("s-settled"));
    let p = w.past(30);
    assert_eq!((p.chats, p.noted), (0, 1));
    assert_eq!((w.entry("s-span"), w.entry("s-settled")), before);
    w.sweep();
    assert_eq!(w.entry("s-span").state, State::Read);
    assert_eq!(w.entry("s-settled").forgotten, before.1.forgotten);
}

#[test]
fn codex_alone_works_and_a_client_left_out_stays_out() {
    // No hook ever ran and no sweep either.
    let w = World::new();
    w.codex_chat(
        THREAD,
        "2026-12-10T08:00:00.000Z",
        "We sell the boat in May.",
    );
    let c = w.check("past chats, Codex");
    assert_eq!(c.state, Standing::Missing);
    assert!(
        c.text.contains("1 chat file of the last 30 days lies"),
        "{c:?}"
    );
    assert_eq!(w.past(30).roots, 1);
    w.sweep();
    assert_eq!(chats_waiting(&w.data).unwrap(), [(Client::Codex, 1)]);
    assert_eq!(words(&w.data), ["We sell the boat in May."]);
    assert_eq!(w.check("past chats, Codex").state, Standing::Done);

    let w = World::new();
    w.codex_chat(
        THREAD,
        "2026-12-10T08:00:00.000Z",
        "We sell the boat in May.",
    );
    w.sweep();
    w.settings("[sessions]\nleave_out = [\"codex\"]\n");
    let found = found_clients(&w.data).unwrap();
    let p = w.past(30);
    assert_eq!((p.roots, p.chats, p.left_out), (0, 0, vec!["Codex"]));
    // The yes is kept for a client that is not left out, and only that.
    assert!(p.no_folder);
    assert_eq!(found_clients(&w.data).unwrap(), found);
    w.sweep();
    assert_eq!(found_clients(&w.data).unwrap(), found);
    assert!(w.check("past chats, Codex").text.contains("left out"));
}

#[test]
fn configured_roots_are_read_whole_and_nothing_changes() {
    let w = three_chats();
    let root = w
        .claude
        .join("projects")
        .to_string_lossy()
        .replace('\\', "/");
    w.settings(&format!("[sessions]\nroots = [\"{root}\"]\n"));
    let before = w.files();
    assert!(w.past(30).configured);
    assert_eq!(w.files(), before);
    let c = w.check("past chats, Claude Code");
    assert!(
        c.state == Standing::Done && c.text.contains("read whole"),
        "{c:?}"
    );
}

#[test]
fn no_copy_is_kept_with_the_archive_off() {
    let w = World::new();
    w.settings("[sessions]\narchive = false\n");
    let p = w.chat(
        "s1",
        &[typed("The lamp stays green.", "2026-12-11T08:00:00Z")],
        "2026-12-11T08:00:00Z",
    );
    w.hook("s1", &p);
    w.sweep();
    assert_eq!(w.entry("s1").state, State::Read);
    assert_eq!(w.past(30).chats, 1);
    let r = w.sweep();
    assert!(r.archive.off);
    assert_eq!(w.entry("s1").state, State::New);
    assert!(!archive_path(&w.data, "s1").exists());
}

#[test]
fn what_cannot_be_used_is_refused_before_anything_changes() {
    let w = three_chats();
    for days in [0, -1, 366] {
        let e = read_past(&w.data, days, NOW, &Outside::default()).unwrap_err();
        assert!(e.to_string().contains("1 to 365"), "{e}");
    }
    std::fs::write(w.data.join(LEARNED_ROOT_FILE), "nope").unwrap();
    let before = w.files();
    let e = read_past(&w.data, 30, NOW, &Outside::default()).unwrap_err();
    assert!(e.to_string().contains("nothing was changed"), "{e}");
    assert_eq!(w.files(), before);
    // Damaged is not known, never missing or done.
    let c = w.check("past chats, Claude Code");
    assert_eq!(c.state, Standing::NotKnown, "{c:?}");
}

#[test]
fn the_status_counts_past_chats_by_name_and_changes_nothing() {
    let w = three_chats();
    // A subagent's file, and a chat too old to count.
    w.chat("agent-a1b2", &["x".into()], "2026-12-12T08:00:00Z");
    w.chat("s-ancient", &["x".into()], "2026-06-01T08:00:00Z");
    let before = w.files();
    let c = w.check("past chats, Claude Code");
    assert_eq!(c.state, Standing::Missing);
    assert_eq!(
        c.text,
        "read from 2026-12-20 09:00 UTC on; 2 chat files of the last 30 days lie before that"
    );
    assert_eq!(w.files(), before);
    w.past(30);
    assert_eq!(w.check("past chats, Claude Code").state, Standing::Done);
    // The folder went: not known.
    std::fs::rename(w.claude.join("projects"), w.claude.join("gone")).unwrap();
    assert_eq!(w.check("past chats, Claude Code").state, Standing::NotKnown);
}

#[test]
fn no_client_and_a_client_no_hook_has_named() {
    let w = World::new();
    assert_eq!(w.check("past chats").state, Standing::Missing);
    w.chat("s1", &["x".into()], "2026-12-19T08:00:00Z");
    let c = w.check("past chats, Claude Code");
    assert!(
        c.state == Standing::Missing && c.text.contains("1 chat file"),
        "{c:?}"
    );
    let none = setup_checks(&w.data, &Outside::default(), NOW);
    let p = none.iter().find(|c| c.item == "pointer, Claude Code");
    assert_eq!(p.unwrap().state, Standing::NotKnown);
}

#[test]
fn the_pointer_is_told_by_its_two_marks_alone() {
    let w = World::new();
    let file = w.claude.join("CLAUDE.md");
    std::fs::create_dir_all(&w.claude).unwrap();
    let state = || w.check("pointer, Claude Code").state;
    assert_eq!(state(), Standing::Missing);
    for (text, want) in [
        ("my secret rule", Standing::Missing),
        ("a\n<!-- europenny -->\nb", Standing::Missing),
        ("<!-- /europenny --> <!-- europenny -->", Standing::Missing),
        (
            "a\n<!-- europenny -->\nb\n<!-- /europenny -->\n",
            Standing::Done,
        ),
    ] {
        std::fs::write(&file, text).unwrap();
        assert_eq!(state(), want, "{text}");
        assert!(!w.check("pointer, Claude Code").text.contains("secret"));
    }
    // A block as an earlier release gave it is offered the present one, also
    // with Windows line ends; one the person changed is theirs.
    let old = |inner: &str| format!("a\r\n{POINTER_START}\r\n{inner}\r\n{POINTER_END}\r\nb");
    for inner in EARLIER_POINTERS {
        std::fs::write(&file, old(inner)).unwrap();
        let c = w.check("pointer, Claude Code");
        assert_eq!(c.state, Standing::Missing, "{inner}");
        assert!(c.text.contains("replace it"), "{}", c.text);
        assert!(!POINTER_BLOCK.contains(inner));
        std::fs::write(&file, old(&format!("{inner} And my cat."))).unwrap();
        assert_eq!(state(), Standing::Done, "{inner}");
    }
    std::fs::write(&file, POINTER_BLOCK).unwrap();
    assert_eq!(state(), Standing::Done);
    // A folder in its place cannot be read.
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    assert_eq!(state(), Standing::NotKnown);
}

#[test]
fn codex_lines_only_where_codex_is() {
    let w = World::new();
    let all = setup_checks(&w.data, &w.outside(), NOW);
    let codex = |c: &Check| c.item.ends_with("Codex") || c.item.starts_with("Codex");
    assert!(!all.iter().any(codex), "{all:?}");
    std::fs::create_dir_all(&w.codex).unwrap();
    assert_eq!(w.check("pointer, Codex").state, Standing::Missing);
    assert_eq!(w.check("Codex connected").state, Standing::Missing);
    // Who has no Claude Code folder needs no pointer there.
    let all = setup_checks(&w.data, &w.outside(), NOW);
    assert!(!all.iter().any(|c| c.item == "pointer, Claude Code"));
    let config = |args: &str| {
        std::fs::write(
            w.codex.join("config.toml"),
            format!(
                "model = \"x\"\n[mcp_servers.europenny]\ncommand = \"europenny\"\nargs = {args}\n"
            ),
        )
        .unwrap();
        w.check("Codex connected")
    };
    let here = w.data.to_string_lossy().into_owned();
    let other = w.tmp.path().join("other").to_string_lossy().into_owned();
    let args = |d: &str| json!(["mcp", "serve", "--data", d]).to_string();
    assert_eq!(config(&args(&here)).state, Standing::Done);
    assert_eq!(
        config(&json!(["mcp", format!("--data={here}")]).to_string()).state,
        Standing::Done
    );
    let c = config(&args(&other));
    assert!(c.state == Standing::Missing && c.text.contains("another folder"));
    assert_eq!(config(&args("papers")).state, Standing::NotKnown);
    assert_eq!(config("[]").state, Standing::NotKnown);
    assert_eq!(config("[").state, Standing::NotKnown);
}

#[test]
fn codex_settings_are_read_for_one_entry() {
    let data = Path::new(if cfg!(windows) {
        "C:/none/p"
    } else {
        "/none/p"
    });
    assert_eq!(codex_server("", data).0, Standing::Missing);
    assert_eq!(codex_server("x = \"secret", data).0, Standing::NotKnown);
    let off = "[mcp_servers.europenny]\nenabled = false\n";
    assert_eq!(codex_server(off, data).0, Standing::Missing);
}

#[test]
fn the_clients_folders_come_from_the_variables_given() {
    let home_var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let o = Outside::from_env(|k| (k == home_var).then(|| "/none/h".into()));
    assert_eq!(o.claude, Some(Path::new("/none/h").join(".claude")));
    let codex = Path::new("/none/h").join(".codex");
    assert_eq!(o.homes.home(Client::Codex), Some(codex.as_path()));
    let o = Outside::from_env(|k| (k == "CLAUDE_CONFIG_DIR").then(|| "/none/c".into()));
    assert_eq!(o.claude, Some(PathBuf::from("/none/c")));
    assert_eq!(Outside::from_env(|_| None), Outside::default());
}

#[test]
fn only_a_chat_never_noted_moves_back() {
    let mut entries = Vec::new();
    register(
        &mut entries,
        "s1",
        "/t/projects/p/s1.jsonl",
        None,
        None,
        NOW,
        "hook",
    );
    let mut e = entries.remove(0);
    let since = "2026-12-01T00:00:00.000Z";
    assert!(!move_back(&mut e, since), "no time was fixed yet");
    e.read_from = Some(ReadFrom::Whole);
    assert!(!move_back(&mut e, since));
    e.read_from = Some(ReadFrom::Since(LEARNED.into()));
    for state in [State::Own, State::Refused] {
        let mut own = QueueEntry { state, ..e.clone() };
        assert!(!move_back(&mut own, since));
    }
    assert!(move_back(&mut e, since));
    assert!(!move_back(&mut e, since) && !move_back(&mut e, LEARNED));
    let check = Check::new("background", Standing::NotKnown, "a\nb");
    assert_eq!(check.render(), "background: not known: a / b");
}

/// The yes comes before any chat folder is known: it is kept, and the first
/// folder found is read from then on.
#[test]
fn a_yes_before_any_folder_is_known_is_kept() {
    let w = World::new();
    let p = read_past(&w.data, 30, NOW, &w.no_homes()).unwrap();
    assert!(p.no_folder && p.kept && p.roots == 0, "{p:?}");
    let said = [typed("We sell the boat in May.", "2026-12-10T08:00:00Z")];
    let old = w.chat("s-old", &said, "2026-12-10T08:00:00Z");
    // Learned from the hook of a chat, after the yes.
    w.hook("s-old", &old);
    assert_eq!(learned_roots(&w.data)[0].learned, p.since);
    w.codex_chat(THREAD, "2026-12-11T08:00:00Z", "The lamp stays green.");
    w.sweep();
    assert_eq!(found_clients(&w.data).unwrap()[0].found, p.since);
    assert_eq!(
        chats_waiting(&w.data)
            .unwrap()
            .iter()
            .map(|c| c.1)
            .sum::<usize>(),
        2
    );
    // Never forward by a smaller number, and further back by a larger one.
    let kept = |d| read_past(&w.data, d, NOW, &w.outside()).unwrap().since;
    assert_eq!(kept(3), p.since);
    assert!(kept(60) < p.since);
    let kept = w.tmp.path().join("state/past-chats");
    let file = std::fs::read_dir(kept).unwrap().next().unwrap().unwrap();
    std::fs::write(file.path(), "{\"since\":\"soon\"}").unwrap();
    assert!(read_past(&w.data, 3, NOW, &w.no_homes()).is_err());
}

/// The yes is about this person's chats: a copy of the data folder does not
/// bring it to another computer.
#[test]
fn a_yes_does_not_travel_with_the_folder() {
    let w = World::new();
    let p = read_past(&w.data, 30, NOW, &w.no_homes()).unwrap();
    assert!(p.kept);
    w.codex_chat(THREAD, "2026-12-15T08:00:00Z", "The lamp stays green.");
    let other = |state: Option<PathBuf>| Outside {
        state,
        ..w.outside()
    };
    let there = other(Some(w.tmp.path().join("other-state")));
    let r = sweep_with(&w.data, NOW, false, &there, &mut || {}).unwrap();
    assert_eq!((r.added, r.archive.sessions), (0, 0), "{r:?}");
    assert_eq!(found_clients(&w.data).unwrap()[0].found, NOW);
    assert!(r.render_text().contains("since 2026-12-20 12:00 UTC"));
    let before = chrono::DateTime::parse_from_rfc3339(&p.since).unwrap();
    // On this computer it counts, and the sweep says from when.
    std::fs::remove_file(w.data.join(CLIENTS_FILE)).unwrap();
    let r = w.sweep();
    let from = before.format("since %Y-%m-%d %H:%M UTC").to_string();
    assert!(r.render_text().contains(&from), "{}", r.render_text());
    assert_eq!(r.found_since, [p.since]);
    // Without a state folder it cannot be kept, nor inside the data folder.
    for state in [None, Some(w.data.join("state"))] {
        let e = World::new();
        let state = state.map(|_| e.data.join("state"));
        let warned = state.is_some();
        let nowhere = Outside {
            state,
            ..Outside::default()
        };
        match read_past(&e.data, 30, NOW, &nowhere) {
            Ok(p) => assert!(p.no_folder && !p.kept && !warned, "{p:?}"),
            Err(why) => assert!(warned && why.to_string().contains("inside"), "{why}"),
        }
    }
}

#[test]
fn a_folder_found_later_respects_what_is_left_out() {
    let w = World::new();
    w.settings("[sessions]\nleave_out = [\"claude-code\", \"codex\"]\n");
    w.past(30);
    let said = [typed("We sell the boat in May.", "2026-12-10T08:00:00Z")];
    let old = w.chat("s-old", &said, "2026-12-10T08:00:00Z");
    w.hook("s-old", &old);
    assert!(learned_roots(&w.data).iter().all(|r| r.learned == LEARNED));
    w.codex_chat(THREAD, "2026-12-11T08:00:00Z", "The lamp stays green.");
    w.sweep();
    assert!(found_clients(&w.data).unwrap().is_empty());
}

/// Roots of one client only: the status of the other has the line to add.
#[test]
fn a_client_the_roots_do_not_name_gets_its_line() {
    let w = World::new();
    let said = [typed("We sell the boat in May.", "2026-12-10T08:00:00Z")];
    w.chat("s-old", &said, "2026-12-10T08:00:00Z");
    w.codex_chat(THREAD, "2026-12-11T08:00:00Z", "The lamp stays green.");
    let quoted = |p: PathBuf| toml::Value::from(p.to_string_lossy().into_owned()).to_string();
    let claude = quoted(w.claude.join("projects"));
    let codex = quoted(w.codex.join("sessions"));
    let take = |c: &Check| {
        let line = c.text.split_once("europenny.toml: ").unwrap().1.to_string();
        w.settings(&format!("[sessions]\n{line}\n"));
    };
    w.settings(&format!("[sessions]\nroots = [{claude}]\n"));
    w.sweep();
    assert_eq!(w.check("past chats, Claude Code").state, Standing::Done);
    let c = w.check("past chats, Codex");
    assert_eq!(c.state, Standing::Missing, "{c:?}");
    // The line works as it stands.
    take(&c);
    assert_eq!(w.check("past chats, Codex").state, Standing::Done);
    w.settings(&format!("[sessions]\nroots = [{codex}]\n"));
    let c = w.check("past chats, Claude Code");
    assert_eq!(c.state, Standing::Missing, "{c:?}");
    take(&c);
    assert_eq!(w.check("past chats, Claude Code").state, Standing::Done);
    assert_eq!(w.check("past chats, Codex").state, Standing::Done);
}

/// The settings are read again once nobody else writes: a client left out
/// and a time moved back while the sweep listed the folders count at once.
#[test]
fn a_sweep_goes_by_the_settings_under_its_lock() {
    let w = World::new();
    let said = [typed("We sell the boat in May.", "2026-12-10T08:00:00Z")];
    let old = w.chat("s-old", &said, "2026-12-10T08:00:00Z");
    w.hook("s-new", &old.with_file_name("s-new.jsonl"));
    w.codex_chat(THREAD, NOW, "The lamp stays green.");
    w.sweep();
    w.chat("s-two", &said, "2026-12-10T08:00:00Z");
    let other = THREAD.replace(&THREAD[30..], "00000f");
    w.codex_chat(&other, NOW, "The lamp stays green.");
    let lock = europenny_intake::JournalLock::acquire(&w.data).unwrap();
    std::thread::scope(|s| {
        let sweep = s.spawn(|| w.sweep());
        // It has listed the folders by now and waits for the lock.
        std::thread::sleep(std::time::Duration::from_millis(700));
        w.settings("[sessions]\nleave_out = [\"codex\"]\n");
        crate::setup::move_roots_back(&lock, |_| true, "2026-12-01T00:00:00.000Z").unwrap();
        drop(lock);
        sweep.join().unwrap();
    });
    let q = read_queue(&w.data).unwrap().entries;
    let ids: Vec<&str> = q.iter().map(|e| e.session_id.as_str()).collect();
    assert!(ids.contains(&"s-two"), "{ids:?}");
    assert!(!ids.contains(&other.as_str()), "{ids:?}");
}

/// Many short chats at once: the queue is written once for a batch of them,
/// not once for each.
#[test]
fn a_first_look_at_many_chats_writes_the_queue_seldom() {
    let w = World::new();
    for i in 0..120 {
        w.codex_chat(
            &format!("{}{i:06}", &THREAD[..30]),
            NOW,
            "The lamp stays green.",
        );
    }
    let stored = || crate::queue::STORED.with(std::cell::Cell::get);
    let before = stored();
    let r = w.sweep();
    assert_eq!((r.archive.sessions, r.archive.remaining), (120, 0));
    assert!(stored() - before <= 30, "{}", stored() - before);
}

/// Three chats read for the copy, not put in yet.
fn read_for_copy() -> (World, Vec<crate::archive::PreRead>) {
    let w = World::new();
    w.settings("[sessions]\narchive = false\n");
    for i in 0..3 {
        w.codex_chat(&chat_id(i), NOW, "The lamp stays green.");
    }
    w.sweep();
    w.settings("");
    let q = read_queue(&w.data).unwrap().entries;
    let read = |e| crate::archive::look(&w.data, e, None).unwrap().unwrap();
    let batch: Vec<_> = q.iter().map(read).collect();
    assert_eq!(batch.len(), 3);
    (w, batch)
}

fn chat_id(i: usize) -> String {
    format!("{}{i:06}", &THREAD[..30])
}

/// However long the queue takes to read, each time under the lock takes a
/// chat in; what another chat wrote in between stands.
#[test]
fn a_slow_queue_still_takes_every_chat_in() {
    let (w, batch) = read_for_copy();
    forget(&w.data, &chat_id(1), NOW, false).unwrap();
    let mut a = ArchiveSweep::default();
    let none = std::time::Duration::ZERO;
    let before = crate::queue::STORED.with(std::cell::Cell::get);
    crate::archive::put_in(&w.data, batch, NOW, none, &mut a).unwrap();
    let stored = crate::queue::STORED.with(std::cell::Cell::get) - before;
    assert_eq!((a.sessions, a.remaining, stored), (2, 1, 2), "{a:?}");
    assert!(w.entry(&chat_id(1)).forgotten.is_some());
    assert!(w.entry(&chat_id(1)).archived.is_none());
    assert!(w.entry(&chat_id(2)).archived.is_some());
}

/// A queue that cannot be read once costs the rest of the copy, not the
/// sweep.
#[test]
fn a_queue_that_cannot_be_read_does_not_end_the_sweep() {
    let (w, batch) = read_for_copy();
    let file = w.data.join(QUEUE_FILE);
    let bytes = std::fs::read(&file).unwrap();
    let break_it = || {
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
    };
    break_it();
    let mut a = ArchiveSweep::default();
    let left = crate::archive::put_in(&w.data, batch, NOW, std::time::Duration::ZERO, &mut a);
    assert_eq!(left.unwrap_err().0, 3);
    std::fs::remove_dir(&file).unwrap();
    std::fs::write(&file, bytes).unwrap();
    let homes = w.outside();
    let r = sweep_with(&w.data, NOW, false, &homes, &mut || break_it()).unwrap();
    assert!(
        r.archive
            .warnings
            .iter()
            .any(|w| w.contains("not complete")),
        "{r:?}"
    );
}
