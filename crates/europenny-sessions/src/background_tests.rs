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
    for n in ["prompt.md", "mcp.json", RUN_SCRIPT] {
        w.file(n, n);
    }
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

    fn file(&self, name: &str, text: &str) {
        std::fs::create_dir_all(self.dir()).unwrap();
        std::fs::write(self.dir().join(name), text).unwrap();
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
        sweep_with(&self.data, NOW, false, &ClientHomes::none(), &mut || {}).unwrap();
    }

    fn on(&self) -> Switch {
        switch_on(&self.state, &self.data, 2, NOW).unwrap()
    }

    fn claim(&self, now: &str) -> Result<Claim, NotDue> {
        claim(&self.state, &self.data, None, now).unwrap()
    }

    fn check(&self, now: &str) -> Check {
        background_check(&self.data, Some(&self.state), now)
    }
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
    let changed = ["prompt.md".to_string()];
    let now = time(NOW);
    let two = "2026-12-18T12:00:00Z";
    let short = "2026-12-18T12:00:01Z";
    let day = "2026-12-19T12:00:00Z";
    let next = |t: &str, d: i64| Err(NotDue::TooSoon(time(t) + TimeDelta::days(d)));
    type Case<'a> = (
        bool,
        u8,
        &'a [String],
        Option<LastRun>,
        usize,
        Result<(), NotDue>,
    );
    let cases: Vec<Case<'_>> = vec![
        (true, 2, &[], None, 1, Ok(())),
        (false, 2, &[], None, 1, Err(NotDue::Off)),
        (
            true,
            2,
            &changed,
            None,
            1,
            Err(NotDue::Changed(changed.to_vec())),
        ),
        (true, 2, &[], None, 0, Err(NotDue::NothingWaits)),
        (true, 2, &[], Some(run(two, RunResult::Ok)), 1, Ok(())),
        (
            true,
            2,
            &[],
            Some(run(short, RunResult::Ok)),
            1,
            next(short, 2),
        ),
        // Stopped without a report: the whole interval, never a loop.
        (
            true,
            2,
            &[],
            Some(run(day, RunResult::NotKnown)),
            1,
            next(day, 2),
        ),
        // Failed before it used anything: after a day.
        (true, 2, &[], Some(run(day, failed(false))), 1, Ok(())),
        (true, 14, &[], Some(run(day, failed(false))), 1, Ok(())),
        (
            true,
            2,
            &[],
            Some(run("2026-12-19T12:01:00Z", failed(false))),
            1,
            next("2026-12-19T12:01:00Z", 1),
        ),
        // Failed at its limit, on the person's plan: the whole interval.
        (true, 2, &[], Some(run(day, failed(true))), 1, next(day, 2)),
        (true, 1, &[], Some(run(day, RunResult::Ok)), 1, Ok(())),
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
    assert!(!w.state.exists(), "a look leaves nothing behind");
    w.on();
    let c = w.claim(NOW).unwrap();
    assert!(c.script.ends_with(RUN_SCRIPT) && c.script.is_file());
    assert!(matches!(w.claim(&later(1, 0)), Err(NotDue::TooSoon(_))));
    assert!(w.check(NOW).text.contains("its result is not known"));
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
        claim(&w.state, &w.data, Some("s-old"), NOW).unwrap(),
        Err(NotDue::NothingWaits)
    );
    w.chat("s-now", NOW);
    assert_eq!(waiting_for_run(&w.data, None, at).unwrap(), 1);
}

#[test]
fn a_changed_file_stops_it_until_it_is_switched_on_again() {
    let w = world();
    w.on();
    for n in ["prompt.md", "mcp.json", RUN_SCRIPT] {
        w.file(n, "changed");
        assert_eq!(w.claim(NOW), Err(NotDue::Changed(vec![n.into()])));
        let c = w.check(NOW);
        assert_eq!(c.state, Standing::Missing);
        assert!(c.text.contains(n) && c.text.contains("changed since you switched it on"));
        w.file(n, n);
    }
    std::fs::remove_file(w.dir().join("mcp.json")).unwrap();
    assert!(matches!(w.claim(NOW), Err(NotDue::Changed(_))));
    assert!(
        switch_on(&w.state, &w.data, 2, NOW).is_err(),
        "a file is missing"
    );
    w.file("mcp.json", "mine");
    w.on();
    assert!(w.claim(NOW).is_ok());
}

#[test]
fn a_copied_folder_starts_nothing() {
    let w = world();
    w.on();
    // On another computer: the same folder, another state folder.
    let other = w.tmp.path().join("other-state");
    assert_eq!(claim(&other, &w.data, None, NOW).unwrap(), Err(NotDue::Off));
    assert_eq!(read_switch(&other, &w.data).unwrap(), None);
    // Here: a copy beside it is another folder.
    let copy = w.tmp.path().join("copy");
    std::fs::rename(&w.data, &copy).unwrap();
    assert_eq!(claim(&w.state, &copy, None, NOW).unwrap(), Err(NotDue::Off));
    // Two folders on one computer have a switch each.
    ensure_data_dir(&w.data).unwrap();
    switch_on(&w.state, &copy, 3, NOW).unwrap();
    assert_eq!(read_switch(&w.state, &copy).unwrap().unwrap().every_days, 3);
    assert_eq!(
        read_switch(&w.state, &w.data).unwrap().unwrap().every_days,
        2
    );
    // Never inside the data folder, where it would be copied along.
    let inside = copy.join("state");
    assert!(switch_on(&inside, &copy, 2, NOW).is_err());
    assert_eq!(read_switch(&inside, &copy).unwrap(), None);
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
        assert!(switch_on(&w.state, &w.data, bad, NOW).is_err());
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
    assert!(claim(&w.state, &w.data, None, NOW).is_err());
    assert_eq!(w.check(NOW).state, Standing::NotKnown);
    assert!(switch_off(&w.state, &w.data, NOW).unwrap());
    assert_eq!(read_switch(&w.state, &w.data).unwrap(), None);
}

#[test]
fn the_status_says_who_starts_it_and_how_it_went() {
    let w = world();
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
        RunResult::NotKnown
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
