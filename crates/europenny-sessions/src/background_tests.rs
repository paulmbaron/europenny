//! The background start: when it is due, who gets it, and what the status
//! says of it. Every folder is a temporary one; nothing is ever started.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use chrono::{DateTime, TimeDelta, Utc};
use serde_json::json;

use crate::background::background_check;
use crate::*;

const NOW: &str = "2026-12-20T12:00:00.000Z";

fn time(t: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(t).unwrap().to_utc()
}

fn later(days: i64, minutes: i64) -> String {
    (time(NOW) + TimeDelta::days(days) + TimeDelta::minutes(minutes)).to_rfc3339()
}

struct World {
    tmp: tempfile::TempDir,
    data: PathBuf,
    state: PathBuf,
}

/// A data folder with the three files of a run and one chat that waits.
fn world() -> World {
    let tmp = tempfile::tempdir().unwrap();
    let w = World {
        data: tmp.path().join("J\u{f6}rg's papers"),
        state: tmp.path().join("state"),
        tmp,
    };
    ensure_data_dir(&w.data).unwrap();
    w.files();
    w.chat("s-old", "2026-12-20T08:00:00Z");
    w
}

fn set_time(p: &Path, t: &str) {
    let f = std::fs::File::options().write(true).open(p).unwrap();
    f.set_modified(time(t).into()).unwrap();
}

impl World {
    fn dir(&self) -> PathBuf {
        self.data.join("_europenny").join(NIGHTLY_DIR)
    }

    /// The folder the run's files are run from.
    fn own(&self) -> PathBuf {
        run_folder(&self.state, &self.data).unwrap()
    }

    fn mcp(&self, program: &Path) -> String {
        json!({"mcpServers": {"europenny": {"command": program}}}).to_string()
    }

    /// The three files, with this very test as the program.
    fn files(&self) {
        std::fs::create_dir_all(self.own()).unwrap();
        let server = self.mcp(&std::env::current_exe().unwrap());
        for (n, text) in [
            ("prompt.md", "p"),
            ("mcp.json", &*server),
            (RUN_SCRIPT, "r"),
        ] {
            std::fs::write(self.own().join(n), text).unwrap();
        }
    }

    fn report(&self, name: &str, text: &str, at: &str) {
        let p = self.dir().join(REPORTS_DIR);
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(p.join(name), text).unwrap();
        set_time(&p.join(name), at);
    }

    /// A registered chat of the person, last written at `modified`.
    fn chat(&self, id: &str, modified: &str) {
        let p = self.tmp.path().join(format!("projects/p/{id}.jsonl"));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        let line = json!({"type": "user", "timestamp": "2099-12-10T09:00:00Z", "isSidechain": false,
            "origin": {"kind": "human", "promptSource": "typed"},
            "message": {"role": "user", "content": "The lamp stays green."}});
        std::fs::write(&p, format!("{line}\n")).unwrap();
        set_time(&p, modified);
        let input =
            json!({"session_id": id, "transcript_path": p, "hook_event_name": "SessionStart"});
        mark(&self.data, input.to_string().as_bytes(), NOW, false).unwrap();
        sweep_with(&self.data, NOW, false, &Outside::default(), &mut || {}).unwrap();
    }

    fn on(&self) -> Switch {
        switch_on(&self.state, &self.data, 2, NOW, &usual()).unwrap()
    }

    fn claim(&self, now: &str) -> Result<Claim, NotDue> {
        claim(&self.state, &self.data, None, now, &usual()).unwrap()
    }

    /// [`World::claim`] while no chat waits.
    fn for_files(&self, now: &str) -> Result<Claim, NotDue> {
        claim(&self.state, &self.data, Some("s-old"), now, &usual()).unwrap()
    }

    /// A paper of the person, last changed at `modified`.
    fn paper(&self, name: &str, text: &str, modified: &str) {
        let p = self.data.join("garten").join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        set_time(&p, modified);
    }

    /// The run read that paper: it is in the index.
    fn read(&self, name: &str) {
        let (cfg, path) = (
            europenny_intake::IntakeConfig::new(&self.data),
            format!("garten/{name}"),
        );
        let sha = europenny_intake::index_stat(&cfg, &path)
            .unwrap()
            .source_sha256;
        let entry = format!(
            "---\npath: {path}\nsource_sha256: {sha}\nread: {{extent: full, deadlines: checked}}\nkind: note\ntitle: T\nsummary: A note.\n---\n"
        );
        europenny_intake::write_entry(&cfg, &entry).unwrap();
    }

    /// The run's report, written half an hour after it started at `start`.
    fn reported(&self, text: &str, start: &str) {
        let at = time(start) + TimeDelta::minutes(30);
        self.report("a.json", text, &at.to_rfc3339());
    }

    /// The folder's files cannot be listed: its settings name a root that
    /// can be none.
    fn no_list(&self, broken: bool) {
        let p = self.data.join("_europenny/europenny.toml");
        let text = std::fs::read_to_string(&p).unwrap_or_default();
        let bad = "\n[index]\nroots = [\"a/b\"]\n";
        let text = match broken {
            true => text + bad,
            false => text.replace(bad, ""),
        };
        std::fs::write(&p, text).unwrap();
    }

    fn check(&self, now: &str) -> Check {
        background_check(&self.data, Some(&self.state), now)
    }
}

const OK: &str = r#"{"is_error":false}"#;

fn vars(all: &[(&str, &str)]) -> SignIn {
    SignIn::from_vars(all.iter().map(|(k, v)| (k.into(), v.into())))
}

/// How the person's chats are signed in.
fn usual() -> SignIn {
    vars(&[("PATH", "/bin"), ("ANTHROPIC_API_KEY", "a key")])
}

fn run(at: &str, result: RunResult) -> LastRun {
    LastRun {
        at: time(at),
        written: time(at),
        result,
    }
}

fn failed(used: bool) -> RunResult {
    RunResult::Failed {
        why: "x".into(),
        used,
    }
}

#[test]
fn when_a_run_is_due() {
    let now = time(NOW);
    let two = "2026-12-18T12:00:00Z";
    let short = "2026-12-18T12:00:01Z";
    let day = "2026-12-19T12:00:00Z";
    let next = |t: &str, d: i64| Err(NotDue::TooSoon(time(t) + TimeDelta::days(d)));
    type Case<'a> = (
        bool,
        u8,
        Option<&'a str>,
        Option<LastRun>,
        usize,
        Result<(), NotDue>,
    );
    let cases: Vec<Case<'_>> = vec![
        (true, 2, None, None, 1, Ok(())),
        (false, 2, None, None, 1, Err(NotDue::Off)),
        (
            true,
            2,
            Some("gone"),
            None,
            1,
            Err(NotDue::Broken("gone".into())),
        ),
        (true, 2, None, None, 0, Err(NotDue::NothingWaits)),
        (true, 2, None, Some(run(two, RunResult::Ok)), 1, Ok(())),
        (
            true,
            2,
            None,
            Some(run(short, RunResult::Ok)),
            1,
            next(short, 2),
        ),
        // Stopped without a report: the whole interval, never a loop.
        (
            true,
            2,
            None,
            Some(run(day, RunResult::NoReport)),
            1,
            next(day, 2),
        ),
        // Failed before it used anything: after a day.
        (true, 2, None, Some(run(day, failed(false))), 1, Ok(())),
        (true, 14, None, Some(run(day, failed(false))), 1, Ok(())),
        (
            true,
            2,
            None,
            Some(run("2026-12-19T12:01:00Z", failed(false))),
            1,
            next("2026-12-19T12:01:00Z", 1),
        ),
        // Failed at its limit, on the person's plan: the whole interval.
        (true, 2, None, Some(run(day, failed(true))), 1, next(day, 2)),
        (true, 1, None, Some(run(day, RunResult::Ok)), 1, Ok(())),
    ];
    for (i, (on, days, files, last, waiting, want)) in cases.into_iter().enumerate() {
        assert_eq!(
            due(on, days, files, last.as_ref(), waiting, now),
            want,
            "case {i}"
        );
    }
}

#[test]
fn one_start_per_interval_and_none_while_nothing_waits() {
    let w = world();
    assert_eq!(w.claim(NOW), Err(NotDue::Off));
    assert!(
        !w.own().with_extension("lock").exists(),
        "a look leaves nothing behind"
    );
    w.on();
    let c = w.claim(NOW).unwrap();
    assert!(c.script.ends_with(RUN_SCRIPT) && c.script.is_file());
    assert!(matches!(w.claim(&later(1, 0)), Err(NotDue::TooSoon(_))));
    assert!(w.check(NOW).text.contains("has not reported yet"));
    assert!(w.claim(&later(2, 0)).is_ok());
    // Switching it on again does not forget the last start.
    w.on();
    assert!(matches!(w.claim(&later(3, 0)), Err(NotDue::TooSoon(_))));
    // What a scheduler ran counts as well.
    w.report("a.json", r#"{"is_error":false}"#, &later(5, 0));
    assert!(matches!(w.claim(&later(6, 0)), Err(NotDue::TooSoon(_))));
    // A start that could not be made is tried again after a day.
    assert!(w.claim(&later(7, 0)).is_ok());
    start_failed(&w.state, &w.data, "no shell\nmore").unwrap();
    let check = w.check(&later(7, 0));
    assert!(check.state == Standing::Missing && check.text.contains("failed: no shell"));
    assert!(matches!(w.claim(&later(7, 60)), Err(NotDue::TooSoon(_))));
    assert!(w.claim(&later(8, 0)).is_ok());
    // A clock that was wrong once does not stop every run.
    assert!(w.claim(&later(900, 0)).is_ok());
    assert!(w.claim(&later(20, 0)).is_ok());
}

#[test]
fn a_running_chat_does_not_wait() {
    let w = world();
    let at = time(NOW);
    assert_eq!(waiting_for_run(&w.data, None, at).unwrap(), 1);
    assert_eq!(waiting_for_run(&w.data, Some("s-old"), at).unwrap(), 0);
    assert_eq!(
        waiting_for_run(&w.data, None, time("2026-12-20T08:10:00Z")).unwrap(),
        0
    );
    w.on();
    assert_eq!(
        claim(&w.state, &w.data, Some("s-old"), NOW, &usual()).unwrap(),
        Err(NotDue::NothingWaits)
    );
    w.chat("s-now", NOW);
    assert_eq!(waiting_for_run(&w.data, None, at).unwrap(), 1);
}

/// New files are read without a chat that waits, once: what the run left is
/// no reason for the next one, a file added, changed or removed since is.
#[test]
fn new_files_alone_start_a_run_once() {
    let w = world();
    w.on();
    assert_eq!(w.for_files(NOW), Err(NotDue::NothingWaits));
    assert_eq!(files_waiting(&w.data).unwrap(), None);
    w.paper("hecke.md", "The hedge is 120 long.", "2026-12-01T08:00:00Z");
    w.paper("zaun.md", "The fence is green.", "2026-12-01T08:00:00Z");
    assert!(w.for_files(NOW).is_ok());
    w.reported(OK, NOW);
    assert!(matches!(w.for_files(&later(1, 0)), Err(NotDue::TooSoon(_))));
    for d in [3, 4, 30] {
        assert_eq!(w.for_files(&later(d, 0)), Err(NotDue::NothingWaits));
    }
    // One added; one changed at the same length; one gone.
    w.paper("tor.md", "The gate is red.", "2026-12-02T08:00:00Z");
    assert!(w.for_files(&later(31, 0)).is_ok());
    w.reported(OK, &later(31, 0));
    assert_eq!(w.for_files(&later(34, 0)), Err(NotDue::NothingWaits));
    w.paper("hecke.md", "The hedge is 130 long.", "2026-12-03T08:00:00Z");
    assert!(w.for_files(&later(34, 0)).is_ok());
    w.reported(OK, &later(34, 0));
    assert_eq!(w.for_files(&later(37, 0)), Err(NotDue::NothingWaits));
    // A run for a chat starts with the files that wait as well.
    w.paper("beet.md", "The bed is new.", "2026-12-04T08:00:00Z");
    assert!(w.claim(&later(37, 0)).is_ok());
    w.reported(OK, &later(37, 0));
    assert_eq!(w.for_files(&later(40, 0)), Err(NotDue::NothingWaits));
    // Nothing is left: nothing waits, and the next file is new.
    std::fs::remove_dir_all(w.data.join("garten")).unwrap();
    assert_eq!(w.for_files(&later(40, 0)), Err(NotDue::NothingWaits));
}

/// A run stops early by its budget, by the entry limit or by itself: what it
/// left after it read something gets one more run, and when that one reads
/// nothing more, none until a file is added, changed or removed.
#[test]
fn what_a_run_left_after_progress_gets_one_more() {
    let w = world();
    w.on();
    let scan = |text: &str, at: &str| w.paper("scan.md", text, at);
    scan("Nobody can read this.", "2026-12-01T08:00:00Z");
    w.paper("zaun.md", "The fence is green.", "2026-12-01T08:00:00Z");
    assert!(w.for_files(NOW).is_ok());
    w.read("zaun.md");
    w.reported(OK, NOW);
    assert!(matches!(w.for_files(&later(1, 0)), Err(NotDue::TooSoon(_))));
    // One more for the rest; it reads nothing.
    assert!(w.for_files(&later(3, 0)).is_ok());
    w.reported(OK, &later(3, 0));
    for d in [6, 9, 60] {
        assert_eq!(w.for_files(&later(d, 0)), Err(NotDue::NothingWaits));
    }
    // A new file, read: the unreadable one costs one more run, then none.
    w.paper("tor.md", "The gate is red.", "2026-12-02T08:00:00Z");
    assert!(w.for_files(&later(61, 0)).is_ok());
    w.read("tor.md");
    w.reported(OK, &later(61, 0));
    assert!(w.for_files(&later(64, 0)).is_ok());
    w.reported(OK, &later(64, 0));
    assert_eq!(w.for_files(&later(67, 0)), Err(NotDue::NothingWaits));
    scan("Now it can be read.", "2026-12-03T08:00:00Z");
    w.paper("plan.md", "Nor this.", "2026-12-03T08:00:00Z");
    assert!(w.for_files(&later(67, 0)).is_ok());
    w.reported(OK, &later(67, 0));
    assert_eq!(w.for_files(&later(70, 0)), Err(NotDue::NothingWaits));
    // One of those left is gone: the rest is tried again, once.
    std::fs::remove_file(w.data.join("garten/plan.md")).unwrap();
    assert!(w.for_files(&later(70, 0)).is_ok());
    w.reported(OK, &later(70, 0));
    assert_eq!(w.for_files(&later(73, 0)), Err(NotDue::NothingWaits));
}

/// A run that used nothing or left no report has tried none of the files.
#[test]
fn files_a_run_never_tried_wait_on() {
    let bad =
        |cost: &str| format!(r#"{{"is_error":true,"result":"stopped","total_cost_usd":{cost}}}"#);
    for (report, again) in [
        (Some(OK.to_string()), false),
        (Some(bad("3.01")), false),
        // Of another form: it ran.
        (Some("{}".into()), false),
        (Some(bad("0")), true),
        (None, true),
    ] {
        let w = world();
        w.on();
        w.paper("hecke.md", "The hedge is 120 long.", "2026-12-01T08:00:00Z");
        assert!(w.for_files(NOW).is_ok());
        if let Some(text) = &report {
            w.reported(text, NOW);
        }
        assert_eq!(w.for_files(&later(3, 0)).is_ok(), again, "{report:?}");
    }
    // A start that could not be made: after a day.
    let w = world();
    w.on();
    w.paper("hecke.md", "The hedge is 120 long.", "2026-12-01T08:00:00Z");
    assert!(w.for_files(NOW).is_ok());
    start_failed(&w.state, &w.data, "no shell").unwrap();
    assert!(w.for_files(&later(1, 0)).is_ok());
}

#[test]
fn when_files_alone_are_due() {
    let ok = run(NOW, RunResult::Ok);
    let none = run(NOW, RunResult::NoReport);
    for (now, then, last, want) in [
        (None, None, None, false),
        (None, Some("a"), Some(&none), false),
        (Some("a"), None, None, true),
        (Some("a"), Some("a"), None, true),
        (Some("a"), None, Some(&ok), true),
        (Some("a"), Some("a"), Some(&ok), false),
        (Some("b"), Some("a"), Some(&ok), true),
        (Some("a"), Some("a"), Some(&none), true),
        (Some("a"), Some("a"), Some(&run(NOW, failed(false))), true),
        (Some("a"), Some("a"), Some(&run(NOW, failed(true))), false),
    ] {
        assert_eq!(
            files_due(now, then, last),
            want,
            "{now:?} {then:?} {last:?}"
        );
    }
}

/// The files are looked at only when all else is due. A list that cannot be
/// made is said, and holds up no run for a chat.
#[test]
fn files_that_cannot_be_listed_are_said_and_stop_no_chat() {
    let w = world();
    w.no_list(true);
    let program = w.own().join("mcp.json");
    let text = std::fs::read_to_string(&program).unwrap();
    w.on();
    std::fs::remove_file(&program).unwrap();
    assert!(matches!(w.for_files(NOW), Err(NotDue::Broken(_))));
    let problem = || {
        read_switch(&w.state, &w.data)
            .unwrap()
            .unwrap()
            .look_problem
    };
    assert_eq!(problem(), None, "not looked at");
    std::fs::write(&program, text).unwrap();
    // Due, and nobody can say whether a file waits.
    let e = claim(&w.state, &w.data, Some("s-old"), NOW, &usual()).unwrap_err();
    assert!(e.to_string().contains("could not be listed"), "{e}");
    let says = |c: &Check| {
        c.state == Standing::Missing
            && c.text.contains("could not look at everything")
            && c.text.contains("the files that wait could not be listed")
    };
    assert!(says(&w.check(NOW)), "{:?}", w.check(NOW));
    // A chat waits: the run starts, and it is said all the same.
    assert!(w.claim(NOW).is_ok());
    assert!(says(&w.check(NOW)), "{:?}", w.check(NOW));
    assert!(matches!(w.for_files(&later(0, 9)), Err(NotDue::TooSoon(_))));
    assert_eq!(problem(), None, "not looked at");
    // Without a mark the files count as new once they can be listed.
    w.reported(OK, NOW);
    w.no_list(false);
    w.paper("hecke.md", "The hedge is 120 long.", "2026-12-01T08:00:00Z");
    assert!(w.for_files(&later(3, 0)).is_ok());
    assert_eq!(w.check(&later(3, 0)).state, Standing::Done);
}

/// Versions up to 0.1.4 refuse a switch with a field they do not know, and
/// they may still run, or be put back: the files of the last run are kept
/// beside it.
#[test]
fn the_switch_stays_one_that_older_versions_read() {
    let w = world();
    w.on();
    w.paper("hecke.md", "The hedge is 120 long.", "2026-12-01T08:00:00Z");
    assert!(w.for_files(NOW).is_ok());
    start_failed(&w.state, &w.data, "no shell").unwrap();
    let (json_file, mark) = (
        w.own().with_extension("json"),
        w.own().with_extension("files"),
    );
    let text = std::fs::read_to_string(&json_file).unwrap();
    let kept: serde_json::Map<String, serde_json::Value> = serde_json::from_str(&text).unwrap();
    let known = [
        "v",
        "data",
        "on",
        "every_days",
        "changed",
        "salt",
        "sign_in",
        "last_start",
        "start_problem",
        "look_problem",
        "other_sign_in",
        "told",
    ];
    assert!(kept.keys().all(|k| known.contains(&k.as_str())), "{text}");
    assert_eq!(
        std::fs::read_to_string(&mark).unwrap(),
        files_waiting(&w.data).unwrap().unwrap()
    );
    let real = std::fs::canonicalize(&w.data).unwrap();
    assert!(!std::fs::canonicalize(&mark).unwrap().starts_with(real));
    // One as 0.1.4 wrote it, every field set, and no mark beside it.
    std::fs::remove_file(&mark).unwrap();
    let mut old = kept.clone();
    for k in ["look_problem", "other_sign_in", "told", "start_problem"] {
        old.insert(k.into(), json!("2026-12-19T12:00:00.000Z"));
    }
    std::fs::write(&json_file, json!(old).to_string()).unwrap();
    let s = read_switch(&w.state, &w.data).unwrap().unwrap();
    assert!(s.on && s.told.is_some());
    assert!(w.for_files(&later(3, 0)).is_ok());
    // A mark that cannot be read counts as none.
    w.reported(OK, &later(3, 0));
    assert_eq!(w.for_files(&later(6, 0)), Err(NotDue::NothingWaits));
    std::fs::write(&mark, [0xff, 0xfe]).unwrap();
    assert!(w.for_files(&later(6, 0)).is_ok());
}

/// Whoever switches it off or on starts afresh: no file counts as tried.
#[test]
fn switching_forgets_which_files_were_tried() {
    for off in [true, false] {
        let w = world();
        w.on();
        w.paper("hecke.md", "The hedge is 120 long.", "2026-12-01T08:00:00Z");
        assert!(w.for_files(NOW).is_ok());
        w.reported(OK, NOW);
        assert_eq!(w.for_files(&later(3, 0)), Err(NotDue::NothingWaits));
        let mark = w.own().with_extension("files");
        assert!(mark.is_file());
        if off {
            assert!(switch_off(&w.state, &w.data, NOW).unwrap());
            assert!(!mark.exists());
        }
        w.on();
        assert!(!mark.exists());
        assert!(matches!(w.for_files(&later(1, 0)), Err(NotDue::TooSoon(_))));
        assert!(w.for_files(&later(3, 0)).is_ok());
        // Also when the switch itself cannot be understood.
        std::fs::write(w.own().with_extension("json"), "{").unwrap();
        assert!(mark.is_file() && switch_off(&w.state, &w.data, NOW).unwrap());
        assert!(!mark.exists());
    }
}

/// Whoever can write into the data folder cannot have anything started.
#[test]
fn nothing_in_the_data_folder_is_run() {
    let w = world();
    std::fs::create_dir_all(w.dir()).unwrap();
    for n in ["prompt.md", "mcp.json", RUN_SCRIPT] {
        std::fs::write(w.dir().join(n), "planted").unwrap();
    }
    std::fs::remove_dir_all(w.own()).unwrap();
    let e = switch_on(&w.state, &w.data, 2, NOW, &usual()).unwrap_err();
    assert!(e.to_string().contains("there is no prompt.md"), "{e}");
    w.files();
    w.on();
    assert_eq!(w.claim(NOW).unwrap().script, w.own().join(RUN_SCRIPT));
    let real = std::fs::canonicalize(&w.data).unwrap();
    let state = std::fs::canonicalize(w.own()).unwrap();
    assert!(!state.starts_with(real));
}

/// The state folder lies inside the data folder: what is there came with it.
#[test]
fn a_switch_inside_the_data_folder_starts_nothing() {
    let w = world();
    w.on();
    let inside = w.data.join("state");
    std::fs::rename(&w.state, &inside).unwrap();
    assert!(claim(&inside, &w.data, None, NOW, &usual()).is_err());
    assert!(switch_on(&inside, &w.data, 2, NOW, &usual()).is_err());
    assert!(run_folder(&inside, &w.data).is_err());
    assert!(read_switch(&inside, &w.data).is_err());
    let c = background_check(&w.data, Some(&inside), NOW);
    assert!(
        c.state == Standing::Missing && c.text.contains("inside the data folder"),
        "{c:?}"
    );
}

#[test]
fn a_program_that_is_gone_starts_nothing_and_a_new_one_in_its_place_does() {
    let w = world();
    let program = w.tmp.path().join("europenny.exe");
    std::fs::write(&program, "old").unwrap();
    std::fs::write(w.own().join("mcp.json"), w.mcp(&program)).unwrap();
    w.on();
    std::fs::remove_file(&program).unwrap();
    assert!(matches!(w.claim(NOW), Err(NotDue::Broken(_))));
    let c = w.check(NOW);
    assert!(
        c.state == Standing::Missing
            && c.text.contains("europenny.exe")
            && c.text.contains("not there"),
        "{c:?}"
    );
    std::fs::write(&program, "new").unwrap();
    assert_eq!(w.check(NOW).state, Standing::Done);
    assert!(w.claim(NOW).is_ok());
    // A further server, and no program at all.
    let two = r#"{"mcpServers":{"europenny":{"command":"/x"},"b":{"command":"/y"}}}"#;
    assert!(server_command(two).unwrap_err().contains("another server"));
    assert!(server_command(r#"{"mcpServers":{"europenny":{}}}"#).is_err());
    assert!(server_command(r#"{"mcpServers":{"b":{"command":"/y"}}}"#).is_err());
    assert_eq!(
        server_command(r#"{"mcpServers":{"europenny":{"command":"/x"}}}"#).as_deref(),
        Ok("/x")
    );
}

#[test]
fn a_copied_folder_starts_nothing() {
    let w = world();
    w.on();
    // On another computer: the same folder, another state folder.
    let other = w.tmp.path().join("other-state");
    assert_eq!(
        claim(&other, &w.data, None, NOW, &usual()).unwrap(),
        Err(NotDue::Off)
    );
    assert_eq!(read_switch(&other, &w.data).unwrap(), None);
    // Here: a copy beside it is another folder.
    let copy = w.tmp.path().join("copy");
    std::fs::rename(&w.data, &copy).unwrap();
    assert_eq!(
        claim(&w.state, &copy, None, NOW, &usual()).unwrap(),
        Err(NotDue::Off)
    );
    assert_eq!(read_switch(&w.state, &copy).unwrap(), None);
}

/// A chat of a project with an endpoint or a key of its own starts nothing;
/// the next usual one does.
#[test]
fn a_chat_signed_in_elsewhere_starts_nothing() {
    let w = world();
    let s = w.on();
    let kept = serde_json::to_string(&s).unwrap();
    assert!(
        !kept.contains("a key") && !kept.contains("ANTHROPIC"),
        "{kept}"
    );
    let other = vars(&[
        ("ANTHROPIC_API_KEY", "a key"),
        ("ANTHROPIC_BASE_URL", "http://elsewhere"),
    ]);
    let from = |v: &SignIn, now: &str| claim(&w.state, &w.data, None, now, v).unwrap();
    assert_eq!(from(&other, NOW), Err(NotDue::OtherSignIn));
    assert_eq!(w.check(NOW).state, Standing::Done, "no interval went by");
    let c = w.check(&later(3, 0));
    assert!(
        c.state == Standing::Missing && c.text.contains("signed in elsewhere"),
        "{c:?}"
    );
    assert!(from(&usual(), &later(3, 0)).is_ok());
    assert_eq!(w.check(&later(3, 1)).state, Standing::Done);
}

#[test]
fn what_counts_as_signed_in_elsewhere() {
    let same = |a: &[(&str, &str)], b: &[(&str, &str)]| vars(a) == vars(b);
    for k in [
        "ANTHROPIC_BASE_URL",
        "ANTHROPIC_API_KEY",
        "CLAUDE_CONFIG_DIR",
        "CLAUDE_CODE_USE_BEDROCK",
        "ANTHROPIC_BEDROCK_BASE_URL",
        "anthropic_base_url",
    ] {
        assert!(
            !same(&[(k, "1")], &[]) && !same(&[(k, "1")], &[(k, "2")]),
            "{k}"
        );
        assert!(same(&[(k, "")], &[]), "{k}");
    }
    // Tokens are renewed: only that there is one counts.
    for k in ["ANTHROPIC_AUTH_TOKEN", "CLAUDE_CODE_OAUTH_TOKEN"] {
        assert!(
            !same(&[(k, "1")], &[]) && same(&[(k, "1")], &[(k, "2")]),
            "{k}"
        );
    }
    for k in [
        "PATH",
        "CLAUDE_CODE_SESSION_ID",
        "CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR",
    ] {
        assert!(same(&[(k, "1")], &[]), "{k}");
    }
    // Two switches with the same sign-in do not look the same.
    let (a, b) = (world(), world());
    assert_ne!(
        serde_json::to_value(a.on()).unwrap()["sign_in"],
        serde_json::to_value(b.on()).unwrap()["sign_in"]
    );
}

/// What keeps it from working stands in the status, with the reason.
#[test]
fn the_status_says_why_it_does_not_work() {
    let w = world();
    w.on();
    // The look itself fails.
    let queue = w.data.join(QUEUE_FILE);
    let bytes = std::fs::read(&queue).unwrap();
    std::fs::remove_file(&queue).unwrap();
    std::fs::create_dir(&queue).unwrap();
    assert!(claim(&w.state, &w.data, None, NOW, &usual()).is_err());
    std::fs::remove_dir(&queue).unwrap();
    std::fs::write(&queue, bytes).unwrap();
    let c = w.check(NOW);
    assert!(
        c.state == Standing::Missing && c.text.contains("could not look"),
        "{c:?}"
    );
    // A start that left no report.
    assert!(w.claim(NOW).is_ok());
    assert_eq!(w.check(&later(0, 59)).state, Standing::Done);
    let c = w.check(&later(0, 61));
    assert!(
        c.state == Standing::Missing && c.text.contains("left no report"),
        "{c:?}"
    );
    w.report("a.json", r#"{"is_error":false}"#, &later(0, 5));
    assert_eq!(w.check(&later(0, 61)).state, Standing::Done);
    // The state folder cannot be written.
    let new = w.own().with_extension("new");
    std::fs::create_dir(&new).unwrap();
    let c = w.check(NOW);
    assert!(
        c.state == Standing::Missing && c.text.contains("cannot be written"),
        "{c:?}"
    );
    std::fs::remove_dir(&new).unwrap();
    assert_eq!(w.check(&later(0, 61)).state, Standing::Done);
    assert!(!new.exists());
}

#[test]
fn a_failed_run_is_told_once_a_day() {
    let w = world();
    let tell = |now: &str| failure_to_tell(&w.state, &w.data, now);
    let bad = r#"{"is_error":true,"result":"Please run /login","total_cost_usd":0}"#;
    w.report("a.json", bad, "2026-12-20T10:00:00Z");
    assert_eq!(tell(NOW), None, "not switched on");
    w.on();
    assert_eq!(tell(NOW).as_deref(), Some("2026-12-20"));
    assert_eq!(tell(NOW), None);
    assert_eq!(tell(&later(1, 0)).as_deref(), Some("2026-12-20"));
    w.report("b.json", r#"{"is_error":false}"#, &later(1, 5));
    assert_eq!(tell(&later(2, 0)), None);
}

/// Without a report the log says whether the plan was used.
#[test]
fn a_log_alone_counts_as_unused_only_when_claude_never_began() {
    let w = world();
    for (i, (log, used)) in [
        ("claude was not found on the PATH of this run", false),
        ("claude: command not found", false),
        ("Not logged in", false),
        ("Invalid API key. Please run /login", false),
        ("the connection was lost", true),
    ]
    .into_iter()
    .enumerate()
    {
        w.report("a.log", log, &later(0, i as i64));
        let r = last_report(&w.data).unwrap().unwrap().result;
        assert!(
            matches!(r, RunResult::Failed { used: u, .. } if u == used),
            "{log}: {r:?}"
        );
    }
}

#[test]
fn a_chat_dated_in_the_future_is_not_running() {
    let w = world();
    w.chat("s-ahead", "2027-12-20T08:00:00Z");
    assert_eq!(waiting_for_run(&w.data, None, time(NOW)).unwrap(), 2);
}

#[test]
fn chats_that_start_at_once_start_one_run() {
    let w = world();
    w.on();
    let gate = std::sync::Barrier::new(8);
    let started = std::thread::scope(|s| {
        let all: Vec<_> = (0..8)
            .map(|_| {
                s.spawn(|| {
                    gate.wait();
                    w.claim(NOW).is_ok()
                })
            })
            .collect();
        all.into_iter()
            .map(|t| t.join().unwrap())
            .filter(|x| *x)
            .count()
    });
    assert_eq!(started, 1);
}

#[test]
fn off_is_off() {
    let w = world();
    assert!(!switch_off(&w.state, &w.data, NOW).unwrap());
    w.on();
    assert!(switch_off(&w.state, &w.data, NOW).unwrap());
    assert!(!switch_off(&w.state, &w.data, NOW).unwrap());
    assert_eq!(w.claim(NOW), Err(NotDue::Off));
    let c = w.check(NOW);
    assert!(c.state == Standing::Missing && c.text.contains("switched off"));
    for bad in [0, 15] {
        assert!(switch_on(&w.state, &w.data, bad, NOW, &usual()).is_err());
    }
    // A switch that cannot be understood starts nothing, and can be reset.
    w.on();
    let folder = w.state.join("background");
    let file = std::fs::read_dir(&folder)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|x| x == "json"))
        .unwrap();
    std::fs::write(&file, "{").unwrap();
    assert!(claim(&w.state, &w.data, None, NOW, &usual()).is_err());
    assert_eq!(w.check(NOW).state, Standing::Missing);
    assert!(switch_off(&w.state, &w.data, NOW).unwrap());
    assert_eq!(read_switch(&w.state, &w.data).unwrap(), None);
}

#[test]
fn the_status_says_who_starts_it_and_how_it_went() {
    let w = world();
    assert_eq!(w.check(NOW).state, Standing::Missing, "no switch");
    std::fs::create_dir_all(w.dir()).unwrap();
    std::fs::write(w.dir().join("run.sh"), "r").unwrap();
    assert_eq!(w.check(NOW).state, Standing::NotKnown, "files, no switch");
    // A run set up by hand that fails every night is not done.
    w.report(
        "a.json",
        r#"{"is_error":false,"result":"private words"}"#,
        "2026-12-17T03:00:00Z",
    );
    let c = w.check(NOW);
    assert!(
        c.state == Standing::Done && c.text.contains("last run 2026-12-17, ok"),
        "{c:?}"
    );
    assert!(!c.text.contains("private"));
    // The running log of somebody's own script.
    w.report("all.log", "started", "2026-12-17T03:05:00Z");
    assert_eq!(w.check(NOW).state, Standing::Done);
    w.report(
        "b.log",
        "\nclaude was not found\nmore",
        "2026-12-18T12:00:00Z",
    );
    let c = w.check(NOW);
    assert_eq!(c.state, Standing::Missing);
    assert!(
        c.text
            .contains("the last run on 2026-12-18 failed: claude was not found"),
        "{c:?}"
    );
    w.report(
        "c.json",
        "a line before\n{\"is_error\":true,\"result\":\"Please run /login\",\"total_cost_usd\":0}",
        "2026-12-19T12:00:00Z",
    );
    let c = w.check(NOW);
    assert!(
        c.state == Standing::Missing && c.text.contains("Please run /login"),
        "{c:?}"
    );
    assert_eq!(
        last_report(&w.data).unwrap().unwrap().result,
        RunResult::Failed {
            why: "Please run /login".into(),
            used: false
        }
    );
    w.report(
        "d.json",
        r#"{"is_error":true,"subtype":"error_max_budget_usd","total_cost_usd":3.01}"#,
        "2026-12-20T10:00:00Z",
    );
    assert_eq!(
        last_report(&w.data).unwrap().unwrap().result,
        RunResult::Failed {
            why: "error_max_budget_usd".into(),
            used: true
        }
    );
    // A report of another form, and warnings beside a report.
    w.report("e.md", "done", "2026-12-20T11:00:00Z");
    w.report("e.log", "a warning", "2026-12-20T11:30:00Z");
    assert_eq!(
        last_report(&w.data).unwrap().unwrap().result,
        RunResult::NotKnown
    );
    assert_eq!(w.check(NOW).state, Standing::Done);
    assert_eq!(w.check(&later(20, 0)).state, Standing::NotKnown, "long ago");
    // Switched on, a failure is no more done than by hand.
    w.on();
    assert_eq!(w.check(NOW).state, Standing::Done);
    assert!(w.check(NOW).text.contains("at most every 2 days"));
    let empty = tempfile::tempdir().unwrap();
    assert_eq!(
        background_check(empty.path(), None, NOW).state,
        Standing::Missing
    );
    assert_eq!(last_report(empty.path()).unwrap(), None);
    assert_eq!(every(1), "every day");
}

/// The run names its report after the time it started.
#[test]
fn a_report_named_after_a_time_started_then() {
    let w = world();
    w.report(
        "2026-12-18-030000.json",
        r#"{"is_error":false}"#,
        "2026-12-18T09:00:00Z",
    );
    let r = last_report(&w.data).unwrap().unwrap();
    assert!(r.at < r.written);
    // Still running: nothing written but the empty files.
    w.report("2026-12-19-030000.log", "", "2026-12-19T09:00:00Z");
    assert_eq!(
        last_report(&w.data).unwrap().unwrap().result,
        RunResult::NoReport
    );
}

#[test]
fn only_a_chat_that_starts_is_a_start() {
    let hook = |event: &str, source: &str| {
        chat_started(
            json!({"session_id": "s", "hook_event_name": event, "source": source})
                .to_string()
                .as_bytes(),
        )
    };
    assert_eq!(hook("SessionStart", "startup").as_deref(), Some("s"));
    assert_eq!(hook("SessionStart", "resume").as_deref(), Some("s"));
    assert_eq!(hook("SessionStart", "compact"), None);
    assert_eq!(hook("SessionEnd", "exit"), None);
    assert_eq!(chat_started(b""), None);
}

fn one(name: &'static str, value: &'static str) -> impl Fn(&str) -> Option<OsString> {
    move |k| (k == name).then(|| value.into())
}

#[test]
fn a_chat_without_a_person_starts_nothing() {
    assert!(!started_by_program(|_| None));
    for (k, v) in [
        ("CI", "true"),
        (RUN_ENV, "1"),
        ("CLAUDE_CODE_ENTRYPOINT", "sdk-cli"),
        ("CLAUDE_CODE_ENTRYPOINT", "claude-code-github-action"),
    ] {
        assert!(started_by_program(one(k, v)), "{k}={v}");
    }
    for (k, v) in [
        ("CI", "false"),
        ("CI", ""),
        ("CLAUDE_CODE_ENTRYPOINT", "cli"),
        ("CLAUDE_CODE_ENTRYPOINT", "claude-desktop"),
    ] {
        assert!(!started_by_program(one(k, v)), "{k}={v}");
    }
}

#[test]
fn the_run_keeps_the_sign_in_and_not_the_chat() {
    for gone in [
        "CLAUDECODE",
        "CLAUDE_CODE_SESSION_ID",
        "CLAUDE_CODE_ENTRYPOINT",
        "CLAUDE_CODE_MESSAGING_TOKEN",
        "CLAUDE_CODE_CHILD_SESSION",
        "CLAUDE_PID",
        "CLAUDE_PROJECT_DIR",
        "claudecode",
        "CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR",
    ] {
        assert!(session_variable(gone), "{gone}");
    }
    for kept in [
        "CLAUDE_CODE_OAUTH_TOKEN",
        "CLAUDE_CODE_USE_BEDROCK",
        "CLAUDE_CODE_SKIP_VERTEX_AUTH",
        "CLAUDE_CODE_CLIENT_CERT",
        "CLAUDE_CONFIG_DIR",
        "ANTHROPIC_API_KEY",
        "PATH",
        "HOME",
    ] {
        assert!(!session_variable(kept), "{kept}");
    }
}

/// A test never reaches the person's folder: a build like this one has none
/// unless a test names it.
#[test]
fn the_state_folder_of_this_computer() {
    let home = std::env::temp_dir();
    let dir = home.join("named");
    let all = |k: &str| (k != STATE_ENV).then(|| home.clone().into_os_string());
    assert_eq!(state_folder(all), None);
    let named = |k: &str| (k == STATE_ENV).then(|| dir.clone().into_os_string());
    assert_eq!(state_folder(named), Some(dir.clone()));
    assert_eq!(state_folder(one(STATE_ENV, "relative")), None);
    use crate::background::state_folder_on;
    assert_eq!(state_folder_on("windows", true, all), None);
    assert_eq!(
        state_folder_on("windows", false, all),
        Some(home.join("europenny"))
    );
    assert_eq!(
        state_folder_on("macos", false, all),
        Some(home.join("Library/Application Support/europenny"))
    );
    assert_eq!(
        state_folder_on("linux", false, all),
        Some(home.join("europenny"))
    );
    let only_home = |k: &str| (k == "HOME").then(|| home.clone().into_os_string());
    assert_eq!(
        state_folder_on("linux", false, only_home),
        Some(home.join(".local/state/europenny"))
    );
    assert_eq!(state_folder_on("windows", false, only_home), None);
}
