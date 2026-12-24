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
            .env("CLAUDE_CONFIG_DIR", home.join("claude"));
        c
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

#[test]
fn setup_shows_the_status_and_reads_past_codex_chats() {
    let w = world();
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

    // Without --past-days nothing is written, not even in a new folder.
    let s = text(&w.run(&["setup"]));
    assert!(s.contains("- record: missing: "), "{s}");
    assert!(s.contains("- past chats, Codex: missing: "), "{s}");
    assert!(s.contains("- nightly run: missing: "), "{s}");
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
        s.contains("- nightly run: done: ") && s.contains("no report yet"),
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
