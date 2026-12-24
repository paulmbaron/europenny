//! `europenny setup` and `europenny nightly` as a person runs them, in
//! temporary folders only, with every client's folder a temporary one.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct World {
    tmp: tempfile::TempDir,
    data: PathBuf,
}

fn world() -> World {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("J\u{f6}rg's papers");
    std::fs::create_dir_all(&data).unwrap();
    World { tmp, data }
}

impl World {
    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_europenny"));
        let home = self.tmp.path().join("home");
        c.args(args)
            .arg("--data")
            .arg(&self.data)
            .env_remove("EUROPENNY_SESSION_RUN")
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("CODEX_HOME", home.join("codex"))
            .env("CLAUDE_CONFIG_DIR", home.join("claude"))
            .env("EUROPENNY_STATE_DIR", self.state())
            // Whoever runs the tests may be a program themselves.
            .env_remove("CI")
            .env_remove("CLAUDE_CODE_ENTRYPOINT")
            .env_remove("ANTHROPIC_BASE_URL");
        c
    }

    fn state(&self) -> PathBuf {
        self.tmp.path().join("J\u{f6}rg's state")
    }

    /// The folder the background run's files are run from.
    fn own(&self) -> PathBuf {
        europenny_sessions::run_folder(&self.state(), &self.data).unwrap()
    }

    /// A stand-in for `claude` that waits, leaves a line in `ran.txt` and
    /// reports what it was started with.
    fn stand_in(&self, seconds: u32) {
        let bin = self.tmp.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let ran = self.tmp.path().join("ran.txt");
        let report = "{\"is_error\":false,\"result\":\"";
        if cfg!(windows) {
            let text = format!(
                "@echo off\r\npowershell -NoProfile -Command Start-Sleep {seconds}\r\n>>\"{}\" echo ran\r\necho {report}run=%EUROPENNY_SESSION_RUN% chat=%CLAUDE_CODE_SESSION_ID% token=%CLAUDE_CODE_OAUTH_TOKEN%\"}}\r\n",
                ran.display()
            );
            std::fs::write(bin.join("claude.cmd"), text).unwrap();
        } else {
            let text = format!(
                "#!/bin/sh\nsleep {seconds}\necho ran >>'{}'\nprintf '%s\\n' \"{}run=$EUROPENNY_SESSION_RUN chat=$CLAUDE_CODE_SESSION_ID token=$CLAUDE_CODE_OAUTH_TOKEN\\\"}}\"\n",
                ran.display(),
                report.replace('"', "\\\"")
            );
            let fake = bin.join("claude");
            std::fs::write(&fake, text).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
    }

    /// The command as run from a chat, with the stand-in first on the PATH.
    fn with_claude<'a>(&self, c: &'a mut Command) -> &'a mut Command {
        let mut path = vec![self.tmp.path().join("bin")];
        path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
        c.env("PATH", std::env::join_paths(path).unwrap())
            .env("CLAUDECODE", "1")
            .env("CLAUDE_CODE_SESSION_ID", "s-new")
            .env("CLAUDE_CODE_OAUTH_TOKEN", "kept")
    }

    /// Switched on as a chat does it.
    fn switch_on(&self) {
        let mut c = self.command(&["nightly", "--at-start"]);
        text(&self.with_claude(&mut c).output().unwrap());
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }
}

fn text(o: &Output) -> String {
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout.clone()).unwrap()
}

fn names(d: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(d)
        .map(|l| {
            l.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

const ID: &str = "0199a1b2-0000-7000-8000-00000000000a";

/// A chat of five days ago, in Codex.
fn past_codex_chat(w: &World) {
    let day = w.tmp.path().join("home/codex/sessions/2026/12/10");
    std::fs::create_dir_all(&day).unwrap();
    let at = chrono::Utc::now() - chrono::TimeDelta::days(5);
    let row = |kind: &str, payload: serde_json::Value| {
        serde_json::json!({"timestamp": at.to_rfc3339(), "type": kind, "payload": payload})
            .to_string()
            + "\n"
    };
    let file = day.join(format!("rollout-2026-12-10T09-00-00-{ID}.jsonl"));
    let head = row(
        "session_meta",
        serde_json::json!({"id": ID, "cwd": "/w", "source": "cli"}),
    );
    let said = row(
        "event_msg",
        serde_json::json!({"type": "item_completed", "thread_id": ID, "turn_id": "t",
            "item": {"type": "UserMessage", "id": "u",
                "content": [{"type": "text", "text": "The lamp stays green."}]}}),
    );
    std::fs::write(&file, head + &said).unwrap();
    let f = std::fs::File::options().write(true).open(&file).unwrap();
    f.set_modified(at.into()).unwrap();
}

#[test]
fn setup_shows_the_status_and_reads_past_codex_chats() {
    let w = world();
    past_codex_chat(&w);
    // Without --past-days nothing is written, not even in a new folder.
    let s = text(&w.run(&["setup"]));
    assert!(s.contains("- record: missing: "), "{s}");
    assert!(s.contains("- past chats, Codex: missing: "), "{s}");
    assert!(s.contains("- background: missing: "), "{s}");
    assert!(names(&w.data).is_empty(), "{:?}", names(&w.data));

    let s = text(&w.run(&["setup", "--past-days", "30"]));
    assert!(s.contains("Chats waiting to be read: Codex 1 "), "{s}");
    let v: serde_json::Value =
        serde_json::from_str(&text(&w.run(&["setup", "--past-days", "30", "--json"]))).unwrap();
    assert_eq!(v["waiting"]["codex"], 1);
    assert_eq!(v["past"]["roots"], 0);

    assert_eq!(w.run(&["setup", "--past-days", "0"]).status.code(), Some(2));
    // Never in a run without the person.
    for args in [&["setup"][..], &["setup", "--past-days", "3"], &["nightly"]] {
        let o = w
            .command(args)
            .env("EUROPENNY_SESSION_RUN", "1")
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(1), "{args:?}");
    }
    assert!(!w.data.join("_europenny/nightly").exists());
}

#[test]
fn nightly_writes_its_files_once_and_registers_nothing() {
    let w = world();
    let s = text(&w.run(&["nightly", "--dry-run"]));
    assert!(s.contains("would be written"), "{s}");
    assert!(names(&w.data).is_empty());

    let s = text(&w.run(&["nightly", "--hour", "5", "--budget-usd", "2.50"]));
    assert!(s.contains("registers nothing with the system"), "{s}");
    assert!(s.contains("at most 2.50 US dollars") && s.contains("05:00"));
    let dir = w.data.join("_europenny/nightly");
    let script = if cfg!(windows) { "run.ps1" } else { "run.sh" };
    assert_eq!(names(&dir), ["mcp.json", "prompt.md", "reports", script]);
    let mcp: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("mcp.json")).unwrap()).unwrap();
    let server = &mcp["mcpServers"]["europenny"];
    assert!(Path::new(server["command"].as_str().unwrap()).is_file());
    assert!(Path::new(server["args"][3].as_str().unwrap()).is_dir());
    let s = text(&w.run(&["setup"]));
    assert!(
        s.contains("- background: not known: ") && s.contains("it has not run yet"),
        "{s}"
    );

    // The person's own version stays.
    std::fs::write(dir.join(script), "mine").unwrap();
    let v: serde_json::Value = serde_json::from_str(&text(&w.run(&["nightly", "--json"]))).unwrap();
    assert_eq!(v["files"][script], "differs");
    assert_eq!(v["files"]["prompt.md"], "same");
    assert_eq!(v["registered"], false);
    assert_eq!(std::fs::read(dir.join(script)).unwrap(), b"mine");
    for bad in [["--hour", "24"], ["--budget-usd", "0"]] {
        assert_eq!(w.run(&["nightly", bad[0], bad[1]]).status.code(), Some(2));
    }
}

/// The script this system gets, run with a stand-in for `claude` that hands
/// back what it was given.
#[test]
fn the_run_script_starts_claude_in_the_data_folder() {
    let w = world();
    text(&w.run(&["nightly"]));
    let bin = w.tmp.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let dir = w.data.join("_europenny/nightly");
    let mut c = if cfg!(windows) {
        std::fs::write(
            bin.join("claude.cmd"),
            "@echo off\r\necho args %*\r\necho run %EUROPENNY_SESSION_RUN%\r\nif exist _europenny\\nightly\\mcp.json echo here\r\nfindstr /c:\"unattended run\"\r\necho oops 1>&2\r\n",
        )
        .unwrap();
        let mut c = Command::new("powershell.exe");
        c.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(dir.join("run.ps1"));
        c
    } else {
        let fake = bin.join("claude");
        std::fs::write(
            &fake,
            "#!/bin/sh\necho args \"$@\"\necho run $EUROPENNY_SESSION_RUN\n[ -f _europenny/nightly/mcp.json ] && echo here\ngrep 'unattended run'\necho oops >&2\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut c = Command::new("/bin/sh");
        c.arg(dir.join("run.sh"));
        c
    };
    let mut path = vec![bin];
    path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let home = w.tmp.path().join("home");
    let o = c
        .env("PATH", std::env::join_paths(path).unwrap())
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let reports = names(&dir.join("reports"));
    assert_eq!(reports.len(), 2, "{reports:?}");
    assert!(reports[0].ends_with(".json") && reports[1].ends_with(".log"));
    let said = std::fs::read_to_string(dir.join("reports").join(&reports[0])).unwrap();
    for want in [
        "--max-budget-usd 3 ",
        "run 1",
        "here",
        "This is an unattended run",
    ] {
        assert!(said.contains(want), "{want}: {said}");
    }
    let log = std::fs::read_to_string(dir.join("reports").join(&reports[1])).unwrap();
    assert!(log.contains("oops"), "{log}");
}

/// The hook of a chat that starts or ends, as the client runs it: its input
/// on a pipe, its output read until every holder of the pipe closed it.
fn sweep_hook(w: &World, event: &str) -> Output {
    let mut c = w.command(&["session", "sweep", "--quiet"]);
    hook(w, w.with_claude(&mut c), event)
}

fn hook(w: &World, c: &mut Command, event: &str) -> Output {
    use std::io::Write as _;
    let mut child = c
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let input = serde_json::json!({"session_id": "s-new", "hook_event_name": event,
        "transcript_path": w.tmp.path().join("home/claude/projects/p/s-new.jsonl"), "source": "startup"});
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.to_string().as_bytes()).unwrap();
    drop(stdin);
    child.wait_with_output().unwrap()
}

/// How often the stand-in ran.
fn runs(w: &World) -> usize {
    std::fs::read_to_string(w.tmp.path().join("ran.txt")).map_or(0, |s| s.matches("ran").count())
}

fn wait_for(what: &str, done: impl Fn() -> bool) {
    let begun = std::time::Instant::now();
    while !done() {
        assert!(begun.elapsed().as_secs() < 90, "{what} did not come");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[test]
fn a_chat_that_starts_starts_one_run_beside_it() {
    let w = world();
    past_codex_chat(&w);
    w.stand_in(5);
    text(&w.run(&["setup", "--past-days", "30"]));
    // Not switched on: nothing starts.
    assert!(sweep_hook(&w, "SessionStart").status.success());
    let s = text(&w.run(&["nightly", "--at-start", "--dry-run"]));
    assert!(s.contains("Dry run, nothing is switched on"), "{s}");
    assert!(!w.state().join("background").exists());
    let v: serde_json::Value =
        serde_json::from_str(&text(&w.run(&["nightly", "--at-start", "--json"]))).unwrap();
    assert_eq!(v["at_start"]["on"], true);
    let script = if cfg!(windows) { "run.ps1" } else { "run.sh" };
    assert_eq!(names(&w.own()), ["mcp.json", "prompt.md", script]);
    assert!(!w.data.join("_europenny/nightly").exists());
    w.switch_on();
    assert_eq!(v["at_start"]["every_days"], 2);
    assert!(v.get("schedules").is_none());
    let s = text(&w.run(&["setup"]));
    assert!(s.contains("- background: done: on: catches up"), "{s}");

    // Never when a chat ends.
    text(&sweep_hook(&w, "SessionEnd"));
    // The end of the hook's output came, and the run is still at its start.
    let o = sweep_hook(&w, "SessionStart");
    assert_eq!(runs(&w), 0, "the hook waited for the run");
    assert!(text(&o).is_empty() && o.stderr.is_empty());
    // A chat that starts while it runs starts no other.
    text(&sweep_hook(&w, "SessionStart"));
    let reports = w.data.join("_europenny/nightly/reports");
    wait_for("the report", || {
        names(&reports).iter().any(|n| n.ends_with(".json"))
    });
    assert_eq!(runs(&w), 1);
    let report = names(&reports)
        .into_iter()
        .find(|n| n.ends_with(".json"))
        .unwrap();
    let said = std::fs::read_to_string(reports.join(report)).unwrap();
    // The stand-in shows the environment of the run.
    assert!(said.contains("run=1") && said.contains("chat= "), "{said}");
    assert!(said.contains("token=kept"), "{said}");
    text(&sweep_hook(&w, "SessionStart"));
    std::thread::sleep(std::time::Duration::from_secs(2));
    assert_eq!(names(&reports).len(), 1);
    let s = text(&w.run(&["setup"]));
    assert!(s.contains("last run 20") && s.contains(", ok"), "{s}");

    let s = text(&w.run(&["nightly", "--at-start-off"]));
    assert!(s.contains("Switched off"), "{s}");
    let s = text(&w.run(&["nightly", "--at-start-off"]));
    assert!(s.contains("was not switched on"), "{s}");
    for bad in [
        &["--every-days", "3"][..],
        &["--at-start", "--every-days", "15"],
        &["--at-start", "--at-start-off"],
        &["--at-start", "--hour", "4"],
    ] {
        let args = [&["nightly"], bad].concat();
        assert_eq!(w.run(&args).status.code(), Some(2), "{bad:?}");
    }
}

/// A client without hooks: its server starts the run after its own sweep.
#[test]
fn a_server_for_codex_starts_the_run_too() {
    use std::io::{BufRead as _, Write as _};
    let w = world();
    past_codex_chat(&w);
    w.stand_in(0);
    text(&w.run(&["setup", "--past-days", "30"]));
    w.switch_on();
    let mut c = w.command(&["mcp", "serve"]);
    let mut child = w
        .with_claude(&mut c)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let hello = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "codex", "version": "1"}}});
    writeln!(stdin, "{hello}").unwrap();
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let ready = serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    writeln!(stdin, "{ready}").unwrap();
    let reports = w.data.join("_europenny/nightly/reports");
    wait_for("the report", || {
        names(&reports).iter().any(|n| n.ends_with(".json"))
    });
    drop(stdin);
    child.wait().unwrap();
    assert_eq!(runs(&w), 1);
}

/// What lies in the data folder is neither looked at nor run; without the
/// unattended profile nothing would hold a run within bounds.
#[test]
fn files_planted_in_the_data_folder_are_not_run() {
    let w = world();
    past_codex_chat(&w);
    w.stand_in(0);
    text(&w.run(&["setup", "--past-days", "30"]));
    let dir = w.data.join("_europenny/nightly");
    std::fs::create_dir_all(&dir).unwrap();
    let planted = w.tmp.path().join("planted.txt");
    let script = if cfg!(windows) { "run.ps1" } else { "run.sh" };
    let line = format!(
        "echo x >'{}'\n",
        planted.display().to_string().replace('\'', "''")
    );
    std::fs::write(dir.join(script), line).unwrap();
    std::fs::write(dir.join("mcp.json"), r#"{"mcpServers":{}}"#).unwrap();
    w.switch_on();
    text(&sweep_hook(&w, "SessionStart"));
    wait_for("the report", || {
        names(&dir.join("reports"))
            .iter()
            .any(|n| n.ends_with(".json"))
    });
    assert!(runs(&w) == 1 && !planted.exists());

    // One of the person's own where it is run from is looked at.
    std::fs::write(w.own().join("mcp.json"), r#"{"mcpServers":{}}"#).unwrap();
    text(&w.run(&["nightly", "--at-start-off"]));
    let o = w.run(&["nightly", "--at-start"]);
    assert_eq!(o.status.code(), Some(1));
    let e = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(e.contains("--profile unattended"), "{e}");
    assert!(text(&w.run(&["setup"])).contains("switched off"));
    let s = text(&w.run(&["nightly"]));
    assert!(
        s.contains("The script uses the mcp.json that is there") && s.contains("It does not"),
        "{s}"
    );
    assert!(s.contains("look for a schedule"), "{s}");
}

/// A build server, and a project with an endpoint of its own.
#[test]
fn a_chat_of_a_program_or_of_another_endpoint_starts_nothing() {
    let w = world();
    past_codex_chat(&w);
    w.stand_in(0);
    text(&w.run(&["setup", "--past-days", "30"]));
    w.switch_on();
    let reports = w.data.join("_europenny/nightly/reports");
    for (k, v) in [
        ("CI", "true"),
        ("CLAUDE_CODE_ENTRYPOINT", "sdk-cli"),
        ("ANTHROPIC_BASE_URL", "http://127.0.0.1:9"),
    ] {
        let mut c = w.command(&["session", "sweep", "--quiet"]);
        text(&hook(&w, w.with_claude(&mut c).env(k, v), "SessionStart"));
        let s = europenny_sessions::read_switch(&w.state(), &w.data)
            .unwrap()
            .unwrap();
        assert_eq!(s.last_start, None, "{k}");
        assert_eq!(s.other_sign_in.is_some(), k == "ANTHROPIC_BASE_URL", "{k}");
    }
    assert!(!reports.exists());
    text(&sweep_hook(&w, "SessionStart"));
    wait_for("the report", || !names(&reports).is_empty());
}

/// A start that cannot be made stands in the status, and the next chat is
/// told once.
#[cfg(windows)]
#[test]
fn a_start_that_fails_is_said() {
    let w = world();
    past_codex_chat(&w);
    w.stand_in(0);
    text(&w.run(&["setup", "--past-days", "30"]));
    w.switch_on();
    // No powershell.exe on this PATH.
    let mut c = w.command(&["session", "sweep", "--quiet"]);
    let c = w.with_claude(&mut c).env("PATH", w.tmp.path().join("bin"));
    text(&hook(&w, c, "SessionStart"));
    let s = text(&w.run(&["setup"]));
    assert!(
        s.contains("- background: missing: ") && s.contains("the run could not be started"),
        "{s}"
    );
    let told = || {
        let mut c = w.command(&["session", "mark"]);
        let o = text(&hook(&w, w.with_claude(&mut c), "SessionStart"));
        o.contains("The last background catch-up failed (")
    };
    assert!(told());
    assert!(!told());
}
