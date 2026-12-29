//! What the chats worked on: capture, the view, running chats, noise.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::archive::{ChatCache, ChatMessage, Sums, archived_chats_cached};
use crate::disk::Disk;
use crate::recent::{
    ChatWork, LIVE_BYTES, Reach, RecentRequest, RecentWork, Skip, chat_work_within, normal_path,
    recent_work_on,
};
use crate::transcript::{MAX_TURN_FILES, MAX_TURN_NAMED, read_transcript};
use crate::{State, mark_start, queue_view, read_archive, read_queue, sweep};

const NOW: &str = "2026-12-20T12:00:00.000Z";

/// The view of what `ask` names: only paths and titles that hold each of
/// its words, on a disk that has all the time it needs.
fn recent_work(work: &ChatWork, skip: &Skip, ask: &Ask) -> RecentWork {
    crate::recent::recent_work(&ask.only(work), skip, &ask.req(), Duration::from_secs(120))
}

fn typed(text: &str, ts: &str, cwd: &str) -> String {
    json!({"type": "user", "timestamp": ts, "isSidechain": false, "cwd": cwd,
        "origin": {"kind": "human", "promptSource": "typed"},
        "message": {"role": "user", "content": text}})
    .to_string()
}

fn tool(name: &str, input: serde_json::Value, ts: &str, cwd: &str, side: bool) -> String {
    json!({"type": "assistant", "timestamp": ts, "isSidechain": side, "cwd": cwd,
        "message": {"role": "assistant", "content": [
            {"type": "tool_use", "name": name, "input": input}]}})
    .to_string()
}

fn write(file: &str, ts: &str, cwd: &str) -> String {
    tool(
        "Write",
        json!({"file_path": file, "content": "SECRET CONTENT"}),
        ts,
        cwd,
        false,
    )
}

struct World {
    tmp: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        let w = World {
            tmp: tempfile::tempdir().unwrap(),
        };
        for d in ["data/_europenny", "client/projects/p", "work"] {
            std::fs::create_dir_all(w.tmp.path().join(d)).unwrap();
        }
        std::fs::write(
            w.data().join("_europenny/europenny.toml"),
            format!("[sessions]\nroots = [\"{}\"]\n", w.path("client/projects")),
        )
        .unwrap();
        w
    }
    fn data(&self) -> PathBuf {
        self.tmp.path().join("data")
    }
    fn path(&self, p: &str) -> String {
        self.tmp.path().join(p).to_string_lossy().replace('\\', "/")
    }
    fn file(&self, p: &str) -> String {
        let f = self.tmp.path().join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, "x").unwrap();
        self.path(p)
    }
    fn chat(&self, id: &str, lines: &[String]) {
        let mut s = lines.join("\n");
        s.push('\n');
        std::fs::write(self.transcript(id), s).unwrap();
    }
    fn transcript(&self, id: &str) -> PathBuf {
        self.tmp
            .path()
            .join(format!("client/projects/p/{id}.jsonl"))
    }
    fn more(&self, id: &str, line: &str) {
        use std::io::Write as _;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(self.transcript(id))
            .unwrap();
        writeln!(f, "{line}").unwrap();
    }
    fn work(&self) -> ChatWork {
        // A debug build reads slowly: only the bound in bytes holds here.
        let mut c = ChatCache::default();
        let a = archived_chats_cached(&self.data(), &mut c, u64::MAX).unwrap();
        let end = Instant::now() + Duration::from_secs(120);
        chat_work_within(&self.data(), &mut c, a, LIVE_BYTES, end).unwrap()
    }
    /// The world lies in the temporary folder, so only the client's folder
    /// is left out here.
    fn find(&self, words: &str) -> RecentWork {
        let w = self.work();
        let skip = Skip::default().with_client(&w.client);
        recent_work(&w, &skip, &ask(words))
    }
}

#[derive(Clone)]
struct Ask {
    words: Vec<String>,
    since: Option<String>,
    limit: usize,
}

fn ask(words: &str) -> Ask {
    Ask {
        words: words.split_whitespace().map(str::to_lowercase).collect(),
        since: None,
        limit: 10,
    }
}

impl Ask {
    fn req(&self) -> RecentRequest {
        RecentRequest {
            since: self.since.clone(),
            limit: self.limit,
        }
    }
    fn only(&self, work: &ChatWork) -> ChatWork {
        let holds = |p: &str| {
            let p = p.replace('\\', "/").to_lowercase();
            self.words.iter().all(|w| p.contains(w.as_str()))
        };
        let mut work = work.clone();
        for t in &mut work.turns {
            for l in [
                &mut t.files,
                &mut t.named,
                &mut t.given,
                &mut t.read,
                &mut t.folders,
            ] {
                l.retain(|p| holds(p));
            }
            let title = |p: &crate::kinds::Page| p.title.clone().unwrap_or_default();
            t.pages
                .retain(|p| holds(&format!("{} {}", p.url, title(p))));
        }
        work
    }
}

fn paths(r: &RecentWork) -> Vec<String> {
    r.places
        .iter()
        .flat_map(|p| p.files.iter().map(|f| f.path.clone()))
        .collect()
}

#[test]
fn a_file_one_chat_wrote_is_found_by_the_next_archived_or_not() {
    let w = World::new();
    std::fs::create_dir_all(w.tmp.path().join("work/pump-planner/.git")).unwrap();
    let f = w.file("work/pump-planner/src/depth.rs");
    let home = w.path("work");
    w.chat(
        "a",
        &[
            typed("Fix the depth table.", "2026-12-20T09:00:00Z", &home),
            write(&f, "2026-12-20T09:05:00Z", &home),
        ],
    );
    let check = |r: &RecentWork| {
        let p = &r.places[0];
        assert_eq!(
            (p.kind, p.path.as_str()),
            ("repo", w.path("work/pump-planner").as_str())
        );
        assert_eq!(p.exists, Some(true));
        assert_eq!((p.last.session.as_str(), p.last.position), ("a", Some(1)));
        assert_eq!(p.last.asked, "Fix the depth table.");
        assert_eq!(p.last.time.as_deref(), Some("2026-12-20T09:05:00.000Z"));
        // Inside a repository the repository stands for a source file.
        assert_eq!(
            (p.files.len(), p.source_files, p.how),
            (0, 1, Reach::Written)
        );
        assert!(!r.render_text().contains("SECRET"));
    };
    // Registered, not archived: the sweep did not come to it.
    let input = json!({"session_id": "a", "transcript_path": w.transcript("a"),
        "hook_event_name": "SessionStart"});
    mark_start(&w.data(), input.to_string().as_bytes(), NOW, false).unwrap();
    assert!(read_archive(&w.data(), "a").unwrap().is_none());
    check(&w.find("Pump PLANNER"));
    assert!(
        read_archive(&w.data(), "a").unwrap().is_none(),
        "nothing is written"
    );
    // Archived.
    sweep(&w.data(), NOW, false).unwrap();
    check(&w.find("depth.rs"));
    // It goes on: what it writes now is found, by path and by words, and
    // the asking chat's own words come after the path.
    let g = w.file("work/pump-planner/docs/new.md");
    w.more("a", &write(&g, "2026-12-20T11:00:00Z", &home));
    w.chat(
        "b",
        &[typed(
            "Where is new.md of the planner?",
            "2026-12-20T11:30:00Z",
            &home,
        )],
    );
    sweep_registers(&w, "b");
    let r = w.find("new.md");
    assert_eq!(paths(&r), [g]);
    assert_eq!(r.places[0].last.session, "a");
    // The folder the asking chat works in is no line beside a file.
    assert_eq!(r.places.len(), 1);
    std::fs::remove_file(w.transcript("a")).unwrap();
    check(&w.find("depth.rs"));
    assert!(w.find("nothing-like-this").places.is_empty());
}

fn sweep_registers(w: &World, id: &str) {
    let input = json!({"session_id": id, "transcript_path": w.transcript(id),
        "hook_event_name": "SessionStart"});
    mark_start(&w.data(), input.to_string().as_bytes(), NOW, false).unwrap();
}

#[test]
fn files_from_commands_and_subagents_and_no_git() {
    let w = World::new();
    let cwd = w.path("work");
    let made = w.file("work/out/table.csv");
    let agent = w.file("work/lib/agent.rs");
    w.chat(
        "a",
        &[
            typed("Make the table.", "2026-12-20T09:00:00Z", &cwd),
            tool(
                "Bash",
                json!({"command": "TOKEN=hunter2 python gen.py > out/table.csv && cp out/table.csv out/gone.csv"}),
                "2026-12-20T09:01:00Z",
                &cwd,
                false,
            ),
            typed("And the library.", "2026-12-20T10:00:00Z", &cwd),
        ],
    );
    let sub = w.tmp.path().join("client/projects/p/a/subagents");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(
        sub.join("agent-1.jsonl"),
        write(&agent, "2026-12-20T10:10:00Z", &w.path("work/lib")).replace("false", "true") + "\n",
    )
    .unwrap();
    sweep_registers(&w, "a");
    for _ in 0..2 {
        let r = w.find("table");
        assert_eq!(paths(&r)[0], made, "{r:?}");
        let f = &r.places[0].files[0];
        assert!(f.how == Reach::NamedInCommand && f.exists == Some(true));
        assert_eq!(r.places[0].kind, "folder");
        assert!(
            r.render_text().contains("table.csv [named in a command]"),
            "{}",
            r.render_text()
        );
        let r = w.find("agent.rs");
        assert_eq!(paths(&r), [agent.as_str()]);
        assert_eq!(r.places[0].last.position, Some(2));
        let r = w.find("gone.csv");
        let gone = &r.places[0];
        let files = (gone.files.len(), gone.files_total, gone.files_gone);
        assert_eq!(files, (0, 1, 1));
        assert!(r.render_text().contains("  + 1 no longer there\n"));
        sweep(&w.data(), NOW, false).unwrap();
        let raw = std::fs::read_to_string(crate::archive_path(&w.data(), "a")).unwrap();
        assert!(
            !raw.contains("hunter2") && !raw.contains("gen.py >"),
            "{raw}"
        );
        assert!(raw.contains("agent.rs"), "{raw}");
    }
}

#[test]
fn a_huge_transcript_stays_within_the_bound_and_its_end_is_read() {
    let w = World::new();
    let cwd = w.path("work");
    let f = w.file("work/late.rs");
    let filler = json!({"type": "user", "timestamp": "2026-12-20T09:01:00Z", "isSidechain": false,
        "cwd": cwd, "message": {"role": "user", "content": [
            {"type": "tool_result", "content": "x".repeat(100_000)}]}})
    .to_string();
    let mut lines = vec![typed("One long job.", "2026-12-20T09:00:00Z", &cwd)];
    lines.extend(std::iter::repeat_n(filler.clone(), 200));
    lines.push(write(&f, "2026-12-20T11:00:00Z", &cwd));
    w.chat("a", &lines);
    sweep_registers(&w, "a");
    let r = w.find("late.rs");
    assert_eq!(paths(&r), [f.as_str()]);
    assert_eq!(r.places[0].last.position, None);
    assert!(r.render_text().contains("nothing typed there is known"));
    assert!(
        r.not_covered[0].contains("only in their newest part"),
        "{r:?}"
    );
    // Archived once, only what grew is read: the turn has its words.
    sweep(&w.data(), NOW, false).unwrap();
    let g = w.file("work/later.rs");
    w.more("a", &write(&g, "2026-12-20T11:10:00Z", &cwd));
    let r = w.find("later.rs");
    assert_eq!(r.places[0].last.asked, "One long job.");
    assert!(r.not_covered.is_empty(), "{r:?}");
    // No time and no bytes left: said, never silent.
    for (bytes, deadline) in [
        (0, Instant::now() + Duration::from_secs(60)),
        (LIVE_BYTES, Instant::now()),
    ] {
        let mut c = ChatCache::default();
        let a = archived_chats_cached(&w.data(), &mut c, u64::MAX).unwrap();
        let work = chat_work_within(&w.data(), &mut c, a, bytes, deadline).unwrap();
        assert_eq!(work.not_reached, 1);
        let r = recent_work(&work, &Skip::default(), &ask("later.rs"));
        assert!(r.places.is_empty() && r.render_text().contains("1 chats not read yet"));
    }
}

fn hook(w: &World, id: &str, event: &str, at: &str) {
    let input = json!({"session_id": id, "transcript_path": w.transcript(id),
        "hook_event_name": event});
    mark_start(&w.data(), input.to_string().as_bytes(), at, false).unwrap();
}

#[test]
fn a_chat_before_its_transcript_is_neither_gone_nor_unread() {
    let w = World::new();
    let now = crate::now_text();
    hook(&w, "s", "SessionStart", &now);
    let rep = sweep(&w.data(), &now, false).unwrap();
    assert_eq!((rep.gone, rep.unread), (0, 0));
    let counts = || {
        let v = queue_view(&w.data()).unwrap();
        (v.gone().len(), v.unread().len(), v.not_started())
    };
    assert_eq!(counts(), (0, 0, 1));
    let r = w.find("").render_text();
    assert!(
        r.contains("1 chats registered that have no transcript yet"),
        "{r}"
    );
    // What an earlier version wrote is set right.
    let q = w.data().join(crate::QUEUE_FILE);
    let text = std::fs::read_to_string(&q).unwrap();
    std::fs::write(
        &q,
        text.replace(
            "\"state\":\"new\"",
            "\"state\":\"gone\",\"reason\":\"the transcript is no longer at its path\"",
        ),
    )
    .unwrap();
    assert_eq!(read_queue(&w.data()).unwrap().entries[0].state, State::Gone);
    assert_eq!(crate::coverage(&w.data()).unwrap().gone_unread, 0);
    assert_eq!(counts(), (0, 0, 1));
    // The transcript appears: normal without a sweep, and after one.
    w.chat("s", &[typed("Hello there.", "2026-12-20T09:00:00Z", "/w")]);
    assert_eq!(crate::coverage(&w.data()).unwrap().unread, 1);
    assert_eq!(counts(), (0, 1, 0));
    sweep(&w.data(), &now, false).unwrap();
    assert_eq!(read_queue(&w.data()).unwrap().entries[0].state, State::New);
    // Seen once and deleted: gone (its archive answers).
    std::fs::remove_file(w.transcript("s")).unwrap();
    sweep(&w.data(), &now, false).unwrap();
    assert_eq!(
        read_queue(&w.data()).unwrap().entries[0].state,
        State::Archived
    );
}

#[test]
fn what_the_disk_did_not_say_in_time_is_not_gone() {
    let w = World::new();
    let cwd = w.path("work");
    let lines: Vec<String> = ["a/plan.md", "b/plan.md", "c/plan.csv"]
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let ts = format!("2026-12-20T1{i}:00:00Z");
            typed("Go on.", &ts, &cwd) + "\n" + &write(&w.file(&format!("work/{f}")), &ts, &cwd)
        })
        .collect();
    w.chat("a", &lines);
    sweep_registers(&w, "a");
    let work = w.work();
    for words in ["", "plan"] {
        let r = recent_work(&work, &Skip::default(), &ask(words));
        let late = crate::recent::recent_work(
            &ask(words).only(&work),
            &Skip::default(),
            &ask(words).req(),
            Duration::ZERO,
        );
        assert_eq!(paths(&r).len(), 3);
        assert_eq!(paths(&late), paths(&r));
        assert!(r.places.iter().all(|p| p.exists == Some(true)));
        let mut files = late.places.iter().flat_map(|p| &p.files);
        assert!(files.all(|f| f.exists.is_none()));
        let text = late.render_text();
        assert!(text.contains("[not checked]") && !text.contains("no longer there"));
    }
}

#[test]
fn only_a_compacted_chat_without_a_transcript_is_gone() {
    let w = World::new();
    let now = crate::now_text();
    hook(&w, "ended", "SessionStart", &now);
    hook(&w, "ended", "SessionEnd", &now);
    // What comes after the compaction does not take the proof back.
    hook(&w, "compacted", "PreCompact", &now);
    hook(&w, "compacted", "SessionEnd", &now);
    hook(&w, "old", "SessionStart", "2026-01-01T00:00:00.000Z");
    hook(&w, "old", "SessionEnd", "2026-01-01T00:01:00.000Z");
    hook(&w, "new", "SessionStart", &now);
    // Folded in memory, stored by a sweep, and stable after it.
    for i in 0..3 {
        let v = queue_view(&w.data()).unwrap();
        let gone: Vec<&str> = v.gone().iter().map(|e| e.session_id.as_str()).collect();
        assert_eq!(gone, ["compacted"]);
        assert_eq!((v.unread().len(), v.not_started()), (0, 2));
        // Opened and closed a day ago: no longer listed.
        assert!(v.find("old").is_none());
        let c = crate::coverage(&w.data()).unwrap();
        assert_eq!((c.gone_unread, c.unread), (usize::from(i > 0), 0));
        sweep(&w.data(), &now, false).unwrap();
    }
    let r = w.find("").render_text();
    assert!(
        r.contains("1 chats deleted before they were archived, 2 chats registered"),
        "{r}"
    );
    // Those that go on after all are ordinary chats.
    for id in ["ended", "old"] {
        w.chat(id, &[typed("Hello there.", "2026-12-20T09:00:00Z", "/w")]);
    }
    let v = queue_view(&w.data()).unwrap();
    assert_eq!((v.gone().len(), v.unread().len()), (1, 2));
}

#[test]
fn the_cap_per_turn_counts_what_it_cuts() {
    let mut lines = vec![typed("Many.", "2026-12-20T09:00:00Z", "/w")];
    for i in 0..MAX_TURN_FILES + 5 {
        lines.push(write(&format!("/w/f{i}.rs"), "2026-12-20T09:01:00Z", "/w"));
    }
    for i in 0..MAX_TURN_NAMED + 3 {
        let c = json!({"command": format!("touch n{i}.txt")});
        lines.push(tool("Bash", c, "2026-12-20T09:02:00Z", "/w", false));
    }
    let t = read_transcript(lines.join("\n").as_bytes(), u64::MAX, 1 << 20, None).unwrap();
    let m = &t.messages[0];
    assert_eq!((m.files.len(), m.files_more), (MAX_TURN_FILES, 5));
    assert_eq!((m.named.len(), m.named_more), (MAX_TURN_NAMED, 3));
    assert_eq!(m.until.as_deref(), Some("2026-12-20T09:02:00.000Z"));
    let turns = vec![ChatMessage::of("a", m.clone())];
    let work = ChatWork {
        sums: Sums::of(&turns),
        turns,
        ..ChatWork::default()
    };
    let r = recent_work(&work, &Skip::default(), &ask("")).render_text();
    assert!(
        r.contains("5 files beyond 200") && r.contains("3 files beyond 100"),
        "{r}"
    );
}

fn turn(session: &str, time: &str, text: &str, files: &[&str], folders: &[&str]) -> ChatMessage {
    let own = |l: &[&str]| l.iter().map(|x| x.to_string()).collect();
    ChatMessage {
        session: session.into(),
        position: 1,
        time: Some(time.into()),
        text: text.into(),
        files: own(files),
        folders: own(folders),
        ..ChatMessage::default()
    }
}

#[test]
fn the_view_orders_filters_and_leaves_noise_out() {
    let tmp = tempfile::tempdir().unwrap();
    let base = normal_path(&tmp.path().to_string_lossy(), "").unwrap();
    let file = format!("{base}/none/app/a.rs");
    let odd = format!("{base}/none/./app//a.rs");
    let gone = format!("{base}/none");
    let work = ChatWork {
        turns: vec![
            turn(
                "a",
                "2026-12-01T09:00:00Z",
                "Größe ändern",
                &[&odd],
                &[&gone],
            ),
            turn(
                "b",
                "2026-12-10T09:00:00Z",
                "again",
                &[&file, "/scratch/x/a.rs"],
                &[],
            ),
            turn(
                "c",
                "2026-12-11T09:00:00Z",
                "plan",
                &[
                    "/home/m/.claude/projects/p/0a1b2c3d-1111-4222-8333-444455556666/tool-results/p.md",
                ],
                &[],
            ),
        ],
        ..ChatWork::default()
    };
    let skip = Skip::of(std::iter::once("/scratch")).with_client(&["/home/m/.claude".into()]);
    let r = recent_work(&work, &skip, &ask(""));
    // One file under two spellings, its newest chat first; the folder that
    // went with it is the place; both noise out.
    assert_eq!(r.places[0].path, gone);
    assert_eq!(
        (r.places[0].files_total, r.places[0].last.session.as_str()),
        (1, "b")
    );
    assert_eq!((r.places_total, r.left_out), (1, 2));
    assert_eq!(r.places[0].files[0].exists, Some(false));
    let text = r.render_text();
    assert!(
        text.contains("none [no longer there], ") && text.contains("  app/a.rs\n"),
        "{text}"
    );
    let since = Ask {
        since: Some("2026-12-09T00:00:00".into()),
        ..ask("a.rs")
    };
    assert_eq!(recent_work(&work, &skip, &since).places_total, 1);
    let since = Ask {
        since: Some("2026-12-11T00:00:00".into()),
        ..since
    };
    assert!(recent_work(&work, &skip, &since).places.is_empty());
}

#[test]
fn paths_in_one_form() {
    for (p, drives, want) in [
        ("C:\\a\\.\\b\\..\\c\\", "", Some("C:/a/c")),
        ("c:/a", "", Some("C:/a")),
        ("/c/Users/m", "DC", Some("C:/Users/m")),
        ("/c/Users/m", "", Some("/c/Users/m")),
        ("/w/pump.md", "C", Some("/w/pump.md")),
        ("/home/m//x", "C", Some("/home/m/x")),
        ("\\\\host\\share\\x", "C", Some("//host/share/x")),
        ("a/b", "", None),
        ("", "", None),
    ] {
        assert_eq!(normal_path(p, drives).as_deref(), want, "{p}");
    }
    // Git Bash's form is one path with the client's, on a drive in use.
    let work = ChatWork {
        turns: vec![
            turn("a", "2026-12-01T09:00:00Z", "x", &["/q/p/a.md"], &["Q:\\p"]),
            turn(
                "a",
                "2026-12-02T09:00:00Z",
                "y",
                &["Q:\\p\\a.md", "/w/a.md"],
                &[],
            ),
        ],
        ..ChatWork::default()
    };
    let mut disk = Disk::with(std::time::Duration::ZERO, |_| None);
    let r = recent_work_on(
        &ask("a.md").only(&work),
        &Skip::default(),
        &ask("a.md").req(),
        &mut disk,
    );
    let mut found = paths(&r);
    found.sort();
    assert_eq!(found, ["/w/a.md", "Q:/p/a.md"]);
    assert!(r.places.iter().all(|p| p.exists.is_none()));
    assert!(r.render_text().contains("folder Q:/p [not checked], "));
    let s = Skip::here(&[]);
    assert!(s.holds("C:/Users/m/AppData/Local/Temp/x/y"));
    assert!(!s.holds("C:/Users/m/temporary/y"));
    let t = std::env::temp_dir().join("x");
    assert!(s.holds(&normal_path(&t.to_string_lossy(), "").unwrap()));
    assert!(!Skip::of(["/tmp"].into_iter()).holds("/tmpfile/x"));
    // In the client's folder only what is a session's own.
    let s = Skip::here(&["C:/Users/eva/.claude".to_string()]);
    let id = "0a1b2c3d-1111-4222-8333-444455556666";
    for (path, want) in [
        ("projects/x/memory/project_ski.md".to_string(), false),
        ("projects/x/memory".into(), false),
        ("CLAUDE.md".into(), false),
        ("plans/roof.md".into(), false),
        (format!("projects/x/{id}.jsonl"), true),
        (format!("projects/x/{id}/scratchpad/a.md"), true),
        (format!("file-history/{id}/a@v1"), true),
    ] {
        assert_eq!(
            s.holds(&format!("C:/Users/eva/.claude/{path}")),
            want,
            "{path}"
        );
    }
    assert!(!s.holds(&format!("C:/Users/eva/work/{id}/a.md")));
}

/// Timing on an 80 MB transcript; run with `--release --ignored`.
#[test]
#[ignore = "writes 80 MB"]
fn timing_on_80_mb() {
    let w = World::new();
    let cwd = w.path("work");
    let filler = json!({"type": "user", "timestamp": "2026-12-20T09:01:00Z", "isSidechain": false,
        "cwd": cwd, "message": {"role": "user", "content": [
            {"type": "tool_result", "content": "word ".repeat(1_000)}]}})
    .to_string();
    let mut lines = Vec::new();
    for i in 0..5_300 {
        lines.push(typed(&format!("Step {i}."), "2026-12-20T09:00:00Z", &cwd));
        lines.push(write(
            &format!("{cwd}/f{i}.rs"),
            "2026-12-20T09:00:30Z",
            &cwd,
        ));
        lines.extend(std::iter::repeat_n(filler.clone(), 3));
    }
    w.chat("a", &lines);
    let size = std::fs::metadata(w.transcript("a")).unwrap().len() / 1_000_000;
    sweep_registers(&w, "a");
    let timed = |what: &str, f: &mut dyn FnMut()| {
        let t = Instant::now();
        f();
        eprintln!("{size} MB, {what}: {:?}", t.elapsed());
    };
    timed("never archived, its last 16 MB", &mut || {
        w.find("f5299.rs");
    });
    timed("sweep, whole", &mut || {
        sweep(&w.data(), NOW, false).unwrap();
    });
    timed("archived, nothing new", &mut || {
        w.find("f5299.rs");
    });
    w.more(
        "a",
        &write(&format!("{cwd}/new.rs"), "2026-12-20T10:00:00Z", &cwd),
    );
    timed("archived, grown", &mut || {
        assert_eq!(w.find("new.rs").places.len(), 1);
    });
}

#[test]
fn what_came_in_is_before_what_was_made_and_read() {
    let w = World::new();
    std::fs::create_dir_all(w.tmp.path().join("work/repo/.git")).unwrap();
    let cwd = w.path("work/repo");
    let given = w.file("papers/lease offer.pdf");
    let made = w.file("notes/lease.md");
    let read = w.file("old/lease.docx");
    let doc = w.file("work/repo/docs/lease.md");
    let script = w.file("bin/lease.py");
    let shot = w.file("shots/lease.png");
    let src = w.file("work/repo/src/lease.rs");
    let paste = format!(
        "Compare it with this.\n<pasted_content>{}</pasted_content>",
        "PRIVATE ".repeat(100)
    );
    let at = |m: u32| format!("2026-12-20T09:{m:02}:00Z");
    let call = json!({"type": "assistant", "timestamp": at(6), "isSidechain": false, "cwd": cwd,
        "message": {"role": "assistant", "content": [{"type": "tool_use", "id": "t1",
            "name": "mcp__pages__publish_version", "input": {"title": "Lease summary"}}]}})
    .to_string();
    let result = json!({"type": "user", "timestamp": at(7), "isSidechain": false, "cwd": cwd,
        "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1",
            "content": [{"type": "text", "text": "OUTPUT at https://example.org/p/7 done"}]}]}})
    .to_string();
    w.chat(
        "a",
        &[
            typed(
                &format!("Read \"{given}\" and https://example.org/lease/terms please."),
                &at(1),
                &cwd,
            ),
            write(&made, &at(2), &cwd),
            write(&doc, &at(3), &cwd),
            write(&src, &at(3), &cwd),
            write(&script, &at(3), &cwd),
            write(&shot, &at(3), &cwd),
            tool("Read", json!({"file_path": read}), &at(4), &cwd, false),
            tool("Read", json!({"file_path": src}), &at(4), &cwd, false),
            call,
            result,
            typed(&paste, &at(8), &cwd),
        ],
    );
    sweep_registers(&w, "a");
    for _ in 0..2 {
        let r = w.find("lease");
        let order: Vec<(&str, Reach)> = r.places.iter().map(|p| (p.kind, p.how)).collect();
        // One turn, so equal strength is ordered by path. The picture the
        // chat made comes after the documents, the script last.
        assert_eq!(
            order,
            [
                ("folder", Reach::Given),
                ("page", Reach::Given),
                ("folder", Reach::Written),
                ("repo", Reach::Written),
                ("page", Reach::Written),
                ("folder", Reach::Read),
                ("folder", Reach::Written),
                ("folder", Reach::Written),
            ],
            "{r:#?}"
        );
        assert_eq!(
            paths(&r),
            [&given, &made, &doc, &read, &shot, &script].map(String::clone)
        );
        assert_eq!(r.places[4].title.as_deref(), Some("Lease summary"));
        assert_eq!(r.places[4].path, "https://example.org/p/7");
        assert_eq!(r.places[3].source_files, 1);
        // The same picture in a temporary folder is left out, and counted
        // apart.
        let temp = w.path("shots");
        let skip = Skip::of(std::iter::once(temp.as_str()));
        let r = recent_work(&w.work(), &skip, &ask("lease"));
        assert_eq!((r.left_out, r.left_out_images), (0, 1));
        assert!(r.render_text().contains("0 paths and 1 images in"));
        sweep(&w.data(), NOW, false).unwrap();
        let raw = std::fs::read_to_string(crate::archive_path(&w.data(), "a")).unwrap();
        assert_eq!(raw.matches("PRIVATE PRIVATE").count(), 50, "kept once");
        assert!(!raw.contains("OUTPUT"), "{raw}");
    }
    let mut r = w.find("lease");
    r.mark_indexed(|p, _| p == given);
    assert_eq!(r.places[0].files[0].indexed, Some(true));
    assert_eq!(r.places[1].files.len(), 0);
}

impl World {
    /// The archive and the queue as a version left them that kept only the
    /// files of the file tools.
    fn as_before_pointers(&self) {
        let strip = |p: PathBuf, keys: &[&str]| {
            let text = std::fs::read_to_string(&p).unwrap();
            let lines: Vec<String> = text
                .lines()
                .map(|l| {
                    let mut v: serde_json::Value = serde_json::from_str(l).unwrap();
                    v.as_object_mut()
                        .unwrap()
                        .retain(|k, _| !keys.contains(&k.as_str()));
                    v.to_string() + "\n"
                })
                .collect();
            std::fs::write(&p, lines.concat()).unwrap();
        };
        let work = [
            "files_more",
            "named",
            "named_more",
            "read",
            "read_more",
            "pages",
            "folders",
            "until",
            "pastes",
            "pointers",
            "unresolved",
            "work",
        ];
        for e in read_queue(&self.data()).unwrap().entries {
            let raw = crate::archive_path(&self.data(), &e.session_id);
            if raw.exists() {
                strip(raw, &work);
            }
        }
    }
    fn raw(&self, id: &str) -> String {
        std::fs::read_to_string(crate::archive_path(&self.data(), id)).unwrap()
    }
}

/// A chat archived before this version is read again once: what it worked
/// on is found, everything else stays as it was.
#[test]
fn an_earlier_archive_gains_what_the_chat_worked_on() {
    let w = World::new();
    let cwd = w.path("work");
    let shell = |c: &str, ts: &str| tool("Bash", json!({"command": c}), ts, &cwd, false);
    for (id, day) in [("old", 10), ("mid", 12), ("gone", 14)] {
        let at = |h: u32| format!("2026-12-{day}T{h:02}:00:00Z");
        w.chat(
            id,
            &[
                typed("We keep the garden shed for now.", &at(9), &cwd),
                shell(&format!("make > first-{id}.csv"), &at(10)),
                typed("And now the table, please.", &at(11), &cwd),
                write(&format!("{cwd}/{id}.md"), &at(12), &cwd),
                shell(&format!("make > second-{id}.csv"), &at(13)),
            ],
        );
    }
    sweep(&w.data(), NOW, false).unwrap();
    let digest = |id: &str| {
        let d = crate::session_digest(&w.data(), id, crate::DigestRequest::default()).unwrap();
        (d.stamp.clone(), d.render_text())
    };
    let note = json!({"session": "old", "stamp": digest("old").0, "resolutions": [
        {"area": "general", "kind": "decision", "topic": "shed", "text": "The shed stays.",
            "quote": "We keep the garden shed for now.", "position": 1}]});
    crate::note_session(
        &europenny_intake::IntakeConfig::new(w.data()),
        &serde_json::from_value(note).unwrap(),
        NOW,
        crate::By::Full,
    )
    .unwrap();
    for f in ["first-old", "second-old", "first-mid", "second-mid"] {
        w.file(&format!("work/{f}.csv"));
    }
    w.file("work/gone.md");
    w.as_before_pointers();
    std::fs::remove_file(w.transcript("gone")).unwrap();
    let state = || {
        let mut q = read_queue(&w.data()).unwrap().entries;
        q.retain(|e| e.session_id != "gone");
        for e in &mut q {
            e.probed = None;
        }
        let notes = w.data().join("_europenny/sessions/notes/old.md");
        (
            q,
            std::fs::read_to_string(notes).unwrap(),
            std::fs::read_to_string(w.data().join("_europenny/decisions.md")).unwrap(),
            ["old", "mid"].map(digest),
        )
    };
    let before = (state(), ["old", "mid", "gone"].map(|i| w.raw(i)));
    assert!(w.find("first-old").places.is_empty());
    let scope = w.find("old").render_text();
    assert!(
        scope.contains("2 earlier chats known only by") && scope.contains("(the next sweeps read"),
        "{scope}"
    );

    // The newest first, one per sweep under a small bound.
    let step = || {
        let cfg = crate::queue::sessions_config(&w.data()).unwrap();
        let mut rep = crate::SweepReport::default();
        crate::pointers::sweep_pointers(&w.data(), &cfg, NOW, false, &mut rep, 1).unwrap();
        (rep.archive.reread, rep.archive.reread_left)
    };
    sweep(&w.data(), NOW, true).unwrap();
    assert_eq!(w.raw("mid"), before.1[1], "a dry run writes nothing");
    // The deleted transcript does not wait; `mid` comes before `old`.
    assert_eq!(step(), (1, 1));
    assert!(!w.find("first-mid").places.is_empty());
    assert!(w.find("first-old").places.is_empty());
    let rep = sweep(&w.data(), NOW, false).unwrap();
    assert_eq!((rep.archive.reread, rep.archive.reread_left), (1, 0));
    assert_eq!((rep.archive.sessions, rep.archive.stretches), (0, 0));
    for f in ["first-old", "second-old", "first-mid", "second-mid"] {
        let r = w.find(f);
        assert_eq!(paths(&r), [format!("{cwd}/{f}.csv")], "{f}");
    }
    let first = &w.find("first-old").places[0].last;
    assert_eq!(first.position, Some(1));

    // Everything else is what it was; the archive was only added to.
    assert_eq!(state(), before.0);
    for (i, id) in ["old", "mid"].into_iter().enumerate() {
        assert!(w.raw(id).starts_with(&before.1[i]));
        let a = read_archive(&w.data(), id).unwrap().unwrap();
        assert_eq!((a.stretches.len(), a.skipped), (1, 0));
    }
    assert_eq!(w.raw("gone"), before.1[2]);
    assert_eq!(paths(&w.find("gone.md")), [format!("{cwd}/gone.md")]);
    let scope = w.find("gone.md").render_text();
    assert!(
        scope.contains("1 chats whose transcript is gone"),
        "{scope}"
    );
    // Once only, and a chat that goes on keeps it.
    let raw = w.raw("old");
    let rep = sweep(&w.data(), NOW, false).unwrap();
    assert_eq!((rep.archive.reread, rep.archive.reread_left), (0, 0));
    assert_eq!(w.raw("old"), raw);
    w.more(
        "old",
        &write(&format!("{cwd}/late.md"), "2026-12-20T10:00:00Z", &cwd),
    );
    sweep(&w.data(), NOW, false).unwrap();
    assert_eq!(w.find("second-old").places.len(), 1);
    assert_eq!(w.find("first-old").places.len(), 1);
    assert_eq!(w.find("late.md").places.len(), 1);
}

/// 80 chats of 3.75 MB archived by an earlier version, the hook's bound;
/// run with `--release --ignored`.
#[test]
#[ignore = "writes 300 MB"]
fn timing_of_the_second_read_of_80_chats() {
    let w = World::new();
    let cwd = w.path("work");
    let result = json!({"type": "user", "timestamp": "2026-12-20T09:01:00Z", "isSidechain": false,
        "cwd": cwd, "message": {"role": "user", "content": [
            {"type": "tool_result", "content": "word ".repeat(1_000)}]}})
    .to_string();
    for c in 0..80 {
        let mut lines = Vec::new();
        for i in 0..240 {
            lines.push(typed(&format!("Step {i}."), "2026-12-20T09:00:00Z", &cwd));
            let cmd = json!({"command": format!("make > f{c}-{i}.csv")});
            lines.push(tool("Bash", cmd, "2026-12-20T09:00:30Z", &cwd, false));
            lines.extend(std::iter::repeat_n(result.clone(), 3));
        }
        w.chat(&format!("c{c}"), &lines);
    }
    while sweep(&w.data(), NOW, false).unwrap().archive.remaining > 0 {}
    w.as_before_pointers();
    for n in 1.. {
        let t = Instant::now();
        let a = sweep(&w.data(), NOW, false).unwrap().archive;
        eprintln!(
            "sweep {n}: {:?}, {} read, {} wait",
            t.elapsed(),
            a.reread,
            a.reread_left
        );
        if a.reread == 0 && a.reread_left == 0 {
            break;
        }
    }
    let t = Instant::now();
    assert_eq!(w.find("f7-3.csv").places.len(), 1);
    eprintln!("recent_work, cold: {:?}", t.elapsed());
}

#[test]
fn worktrees_are_places_of_their_own() {
    let w = World::new();
    w.file("tool/.git/HEAD");
    for t in ["one", "two"] {
        w.file(&format!("wt/{t}/tool-notes.md"));
        // Where it points is never asked.
        std::fs::write(
            w.tmp.path().join(format!("wt/{t}/.git")),
            "gitdir: //host/share/tool/.git/worktrees/x\n",
        )
        .unwrap();
    }
    let main: Vec<String> = (0..9)
        .map(|i| w.file(&format!("tool/tool-{i}.md")))
        .collect();
    let main: Vec<&str> = main.iter().map(String::as_str).collect();
    let far = [
        w.path("wt/one/tool-notes.md"),
        w.path("wt/two/tool-notes.md"),
    ];
    let far: Vec<&str> = far.iter().map(String::as_str).collect();
    let (a, b) = ("aaaaaaaa-1111-2222", "bbbbbbbb-1111-2222");
    let work = ChatWork {
        turns: vec![
            turn(b, "2026-12-02T09:00:00Z", "Then these.", &main[..2], &[]),
            turn(a, "2026-12-03T09:00:00Z", "Go on.", &main[2..], &[]),
            turn(a, "2026-12-04T09:00:00Z", "The branches.", &far, &[]),
        ],
        ..ChatWork::default()
    };
    let r = recent_work(&work, &Skip::default(), &ask("tool"));
    let shown: Vec<(&str, bool)> = r
        .places
        .iter()
        .map(|p| (p.path.as_str(), p.worktree))
        .collect();
    let [main_at, one, two] = ["tool", "wt/one", "wt/two"].map(|p| w.path(p));
    assert_eq!(
        shown,
        [(one.as_str(), true), (&two, true), (&main_at, false)]
    );
    assert_eq!((r.places[2].files.len(), r.places[2].files_total), (4, 9));
    let text = r.render_text();
    let want = format!(
        "repo {main_at}, 2026-12-03 09:00 UTC, chat aaaaaaaa\n  tool-2.md, tool-3.md, tool-4.md, tool-5.md\n  + 5 more files\n",
    );
    assert!(text.contains(&want), "{text}\n{want}");
    let r = recent_work(&work, &Skip::default(), &ask("tool-1.md"));
    assert!(r.render_text().contains("chat bbbbbbbb: \"Then these.\""));
    // Two chats that start alike keep their whole ids.
    let mut alike = work.clone();
    alike.turns[0].session = "aaaaaaaa-9999".into();
    let r = recent_work(&alike, &Skip::default(), &ask("tool-1.md"));
    assert!(r.render_text().contains("chat aaaaaaaa-9999:"));
}

#[test]
fn what_lies_beyond_the_listed_places_is_counted_and_not_asked_for() {
    let files: Vec<String> = (0..50).map(|i| format!("Q:/d{i}/x.md")).collect();
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    let work = ChatWork {
        turns: vec![turn("a", "2026-12-01T09:00:00Z", "x", &files, &["Q:/d1"])],
        ..ChatWork::default()
    };
    let few = Ask {
        limit: 3,
        ..ask("x.md")
    };
    let mut disk = Disk::with(std::time::Duration::ZERO, |_| None);
    let r = recent_work_on(&few.only(&work), &Skip::default(), &few.req(), &mut disk);
    assert_eq!((r.places.len(), r.places_total), (3, 50));
    assert!(
        r.render_text()
            .starts_with("50 places, newest first, showing 3\n")
    );
}

/// Files that are gone make room and are counted; the files of a place are
/// those of its recent chats; a folder in which the recent chat touched none
/// is no place.
#[test]
fn a_place_shows_what_is_there_and_recent() {
    let w = World::new();
    let old = w.file("home/old.md");
    let new = w.file("plans/new.md");
    let before = w.file("plans/before.md");
    let gone: Vec<String> = (0..12).map(|i| w.path(&format!("plans/a{i}.md"))).collect();
    let mut last: Vec<&str> = gone.iter().map(String::as_str).collect();
    last.push(&new);
    let mut work = ChatWork {
        turns: vec![
            turn(
                "a",
                "2026-04-02T09:00:00Z",
                "Note it.",
                &[&old, &before],
                &[],
            ),
            turn("b", "2026-12-18T09:00:00Z", "Write the plan.", &last, &[]),
            turn(
                "c",
                "2026-12-20T09:00:00Z",
                "What is a yard?",
                &[],
                &[&w.path("home")],
            ),
        ],
        ..ChatWork::default()
    };
    let r = recent_work(&work, &Skip::default(), &ask(""));
    let text = r.render_text();
    assert_eq!((r.places.len(), r.places_total), (1, 1), "{text}");
    assert_eq!(paths(&r), [new.as_str()]);
    assert!(
        text.contains("  new.md\n  + 1 more files, 12 no longer there\n"),
        "{text}"
    );
    // With a file of a recent chat the folder is one again.
    let made = w.file("home/yard.md");
    work.turns[2].files = vec![made.clone()];
    let r = recent_work(&work, &Skip::default(), &ask(""));
    assert_eq!(paths(&r), [made, new]);
    assert!(!r.render_text().contains("old.md"));
}

/// A cut falls between characters, never inside one of two parts; a
/// replacement character shown was in the message.
#[test]
fn a_cut_quote_keeps_its_characters_whole() {
    let w = World::new();
    let file = w.file("work/a.md");
    let cwd = w.path("work");
    for n in 156..164 {
        let text = "x".repeat(n) + &"\u{1f600}".repeat(9);
        let at = "2026-12-20T09:00:00Z";
        let w = World::new();
        w.chat("a", &[typed(&text, at, &cwd), write(&file, at, &cwd)]);
        sweep(&w.data(), NOW, false).unwrap();
        let text = w.find("").render_text();
        assert!(text.contains("xxx") && !text.contains('\u{fffd}'), "{text}");
    }
}

#[test]
fn a_turn_without_words_shows_the_message_before_it() {
    let mut image = turn("a", "2026-12-02T09:00:00Z", "", &["/gone/x.md"], &[]);
    image.position = 2;
    let work = ChatWork {
        turns: vec![
            image,
            turn("a", "2026-12-01T09:00:00Z", "Draw the plan.", &[], &[]),
            turn("b", "2026-12-01T10:00:00Z", "Another chat.", &[], &[]),
            turn("c", "2026-12-01T10:00:00Z", "", &["/gone/y.md"], &[]),
        ],
        ..ChatWork::default()
    };
    let r = recent_work(&work, &Skip::default(), &ask("x.md"));
    let last = &r.places[0].last;
    assert_eq!((last.position, last.asked_earlier), (Some(1), true));
    assert!(
        r.render_text()
            .contains("chat a: earlier \"Draw the plan.\"")
    );
    let r = recent_work(&work, &Skip::default(), &ask("y.md"));
    assert!(r.render_text().contains("(nothing typed there is known)"));
}

#[test]
fn a_session_is_found_by_an_unambiguous_start_of_its_id() {
    let w = World::new();
    for id in ["abcdefgh-1", "abcdefgh-2", "bbcdefgh-1"] {
        w.chat(id, &[typed("Hello there.", "2026-12-20T09:00:00Z", "/w")]);
        sweep_registers(&w, id);
    }
    let v = queue_view(&w.data()).unwrap();
    let id = |s: &str| v.find(s).map(|e| e.session_id.clone());
    assert_eq!(id("bbcdefgh").as_deref(), Some("bbcdefgh-1"));
    assert_eq!(id("abcdefgh-2").as_deref(), Some("abcdefgh-2"));
    assert_eq!((id("abcdefgh"), id("bbcdefg")), (None, None));
    let d = crate::session_digest(&w.data(), "bbcdefgh", crate::DigestRequest::default());
    let d = d.unwrap();
    assert_eq!(d.session, "bbcdefgh-1");
    // The note takes the same start, and stores the whole id.
    let note = |session: &str| {
        let draft = json!({"session": session, "stamp": d.stamp, "resolutions": [
            {"area": "general", "kind": "decision", "topic": "greeting", "text": "Hello.",
                "quote": "Hello there.", "position": 1}]});
        crate::note_session(
            &europenny_intake::IntakeConfig::new(w.data()),
            &serde_json::from_value(draft).unwrap(),
            NOW,
            crate::By::Full,
        )
    };
    assert!(note("abcdefgh").is_err());
    note("bbcdefgh").unwrap();
    let stored = std::fs::read_to_string(w.data().join("_europenny/decisions.md")).unwrap();
    assert!(stored.contains("bbcdefgh-1"), "{stored}");
}

/// The queue in the form the version before this one reads: it refuses a
/// field it does not know, so every chat open during an update would fail.
#[test]
fn the_queue_has_no_field_an_older_program_refuses() {
    const KNOWN: [&str; 22] = [
        "session_id",
        "transcript",
        "cwd",
        "first_seen",
        "last_marked",
        "size",
        "modified",
        "stamp",
        "state",
        "reason",
        "noted",
        "noted_stamp",
        "read_bytes",
        "read_position",
        "probed",
        "source",
        "archived",
        "archived_parser",
        "archived_position",
        "forgotten",
        "lost_bytes",
        "read_from",
    ];
    let w = World::new();
    w.chat("a", &[typed("Hello there.", "2026-12-20T09:00:00Z", "/w")]);
    sweep(&w.data(), NOW, false).unwrap();
    w.as_before_pointers();
    let rep = sweep(&w.data(), NOW, false).unwrap();
    assert_eq!(rep.archive.reread, 1);
    crate::archive::forget(&w.data(), "a", NOW, false).unwrap();
    let text = std::fs::read_to_string(w.data().join(crate::QUEUE_FILE)).unwrap();
    for l in text.lines().filter(|l| l.contains("session_id")) {
        let v: serde_json::Value = serde_json::from_str(l).unwrap();
        for k in v.as_object().unwrap().keys() {
            assert!(KNOWN.contains(&k.as_str()), "{k}");
        }
    }
}

/// A digest takes a chat in without reading its subagents' transcripts,
/// page by page; the next sweep reads the chat again for them.
#[test]
fn a_digest_leaves_the_subagents_to_the_sweep() {
    let w = World::new();
    let cwd = w.path("work");
    w.chat("a", &[typed("Plan it.", "2026-12-20T08:00:00Z", &cwd)]);
    sweep(&w.data(), NOW, false).unwrap();
    assert!(w.raw("a").contains("\"work\":3"));
    w.more("a", &typed("Make it.", "2026-12-20T09:00:00Z", &cwd));
    let sub = w.tmp.path().join("client/projects/p/a/subagents");
    std::fs::create_dir_all(&sub).unwrap();
    let line = write(&format!("{cwd}/by-agent.md"), "2026-12-20T09:10:00Z", &cwd);
    std::fs::write(sub.join("agent-1.jsonl"), line + "\n").unwrap();
    let req = crate::DigestRequest {
        register: true,
        ..crate::DigestRequest::default()
    };
    let d = crate::session_digest(&w.data(), "a", req).unwrap();
    assert!(!d.render_text().contains("by-agent.md"));
    let raw = w.raw("a");
    let last = raw.lines().last().unwrap();
    assert!(raw.contains("Make it.") && !raw.contains("by-agent.md"));
    assert!(
        last.contains("\"read\"") && !last.contains("\"work\""),
        "{last}"
    );
    let a = sweep(&w.data(), NOW, false).unwrap().archive;
    assert_eq!((a.reread, a.reread_left), (1, 0));
    w.file("work/by-agent.md");
    assert_eq!(paths(&w.find("by-agent")), [format!("{cwd}/by-agent.md")]);
    let a = sweep(&w.data(), NOW, false).unwrap().archive;
    assert_eq!((a.reread, a.reread_left), (0, 0));
}

#[test]
fn the_scope_names_chats_left_out_and_promises_no_sweep_when_the_archive_is_off() {
    let w = World::new();
    let say = |id: &str| w.chat(id, &[typed("Hello there.", "2026-12-20T09:00:00Z", "/w")]);
    say("kept");
    sweep(&w.data(), NOW, false).unwrap();
    w.as_before_pointers();
    say("fresh");
    let outside = json!({"session_id": "out", "hook_event_name": "SessionStart",
        "transcript_path": w.tmp.path().join("elsewhere/p/out.jsonl")});
    mark_start(&w.data(), outside.to_string().as_bytes(), NOW, false).unwrap();
    let scope = || w.find("nothing").render_text();
    let on = scope();
    for part in [
        "1 chats outside the transcript roots, never read",
        "1 chats not registered yet",
        "(the next sweeps read them again, newest first)",
    ] {
        assert!(on.contains(part), "{part}: {on}");
    }
    let toml = w.data().join("_europenny/europenny.toml");
    let text = std::fs::read_to_string(&toml).unwrap();
    std::fs::write(
        &toml,
        text.replace("[sessions]\n", "[sessions]\narchive = false\n"),
    )
    .unwrap();
    let off = scope();
    assert!(
        off.contains("1 earlier chats known only by") && !off.contains("read them again"),
        "{off}"
    );
}

/// What `search` takes from the archive is what `recent_work` finds there.
#[test]
fn search_finds_by_path_what_is_archived() {
    let w = World::new();
    let cwd = w.path("work");
    let f = w.file("work/pump/plan.md");
    let image = json!({"type": "user", "timestamp": "2026-12-20T10:00:00Z", "isSidechain": false,
        "cwd": cwd, "origin": {"kind": "human", "promptSource": "typed"},
        "message": {"role": "user", "content": [{"type": "image", "source": {}}]}})
    .to_string();
    w.chat(
        "a",
        &[
            typed("Draw the plan.", "2026-12-20T09:00:00Z", &cwd),
            image,
            write(&f, "2026-12-20T10:01:00Z", &cwd),
            write(&format!("{cwd}/other.md"), "2026-12-20T10:01:00Z", &cwd),
        ],
    );
    sweep(&w.data(), NOW, false).unwrap();
    let archive = crate::archived_chats(&w.data()).unwrap();
    let view = queue_view(&w.data()).unwrap();
    // Search has the turns from the archive, the rest from here.
    let found = ChatWork {
        turns: archive.messages().cloned().collect(),
        ..crate::archived_work(&archive, &view)
    };
    let r = recent_work(&found, &Skip::default(), &ask("Pump plan"));
    assert_eq!(paths(&r), [f.as_str()]);
    assert_eq!(r.places[0].last.asked, "Draw the plan.");
    let now = recent_work(&w.work(), &Skip::default(), &ask("Pump plan"));
    assert_eq!(r.places, now.places);
    // Every path once, with each turn that touched it.
    let turns: Vec<&ChatMessage> = found.turns.iter().collect();
    let t = crate::traces(&turns);
    let plan = t.iter().find(|t| t.path == f).unwrap();
    assert!(plan.file && plan.how == Reach::Written);
    assert_eq!(plan.turns, [(1, Reach::Written)]);
    assert!(t.iter().any(|t| !t.file && t.path == cwd));
}
