//! A write killed in the middle: the OS lock dies with the process, so the
//! next write proceeds at once and recovers what the killed one left.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc::channel;
use std::time::Duration;

fn europenny() -> &'static str {
    env!("CARGO_BIN_EXE_europenny")
}

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let target = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_tree(&e.path(), &target);
        } else {
            std::fs::copy(e.path(), &target).unwrap();
        }
    }
}

const PAGES: [&str; 2] = [
    "eingang/2026-11-28-fitness-brief.jpg",
    "eingang/2026-11-28-fitness-brief-2.jpg",
];
const STAGING: &str = "eingang/.europenny-staging-2026-11-28-beispiel-fitness-beitrag";

fn write_args<'a>(data: &'a str, draft: &'a str) -> Vec<&'a str> {
    vec![
        "intake",
        "write",
        draft,
        "--data",
        data,
        "--unchecked",
        "--original",
        PAGES[0],
        "--original",
        PAGES[1],
    ]
}

fn run(args: &[&str]) -> Output {
    Command::new(europenny()).args(args).output().unwrap()
}

#[test]
fn a_killed_write_never_blocks_the_next_one() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    copy_tree(&fixtures().join("data"), &data);
    copy_tree(&fixtures().join("intake/eingang"), &data.join("eingang"));
    let d = data.to_string_lossy().into_owned();
    let draft = fixtures()
        .join("intake/drafts/gym-price-letter.md")
        .to_string_lossy()
        .into_owned();
    // A write that stops after copying the first original and waits there.
    let mut child = Command::new(europenny())
        .args(write_args(&d, &draft))
        .env("EUROPENNY_TEST_PAUSE_AT", "copied:0")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stderr = child.stderr.take().unwrap();
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let line = rx
        .recv_timeout(Duration::from_secs(60))
        .expect("the write did not pause");
    assert!(line.contains("paused at copied:0"), "{line}");
    assert!(data.join(STAGING).join("europenny-manifest.json").exists());
    // While it lives: a second write and a recovery are refused at once.
    let started = std::time::Instant::now();
    let second = run(&write_args(&d, &draft));
    assert_eq!(second.status.code(), Some(2));
    let msg = String::from_utf8_lossy(&second.stderr);
    assert!(msg.contains("another europenny write is running"), "{msg}");
    let rec = run(&["intake", "recover", "--data", &d]);
    assert_eq!(rec.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&rec.stderr).contains("another europenny write is running"),
        "{}",
        String::from_utf8_lossy(&rec.stderr)
    );
    assert!(started.elapsed() < Duration::from_secs(30));
    // Killed: the lock dies with it. The next write recovers and files.
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(data.join(STAGING).exists());
    let again = run(&write_args(&d, &draft));
    let out = String::from_utf8_lossy(&again.stdout);
    assert_eq!(
        again.status.code(),
        Some(1),
        "{out}{}",
        String::from_utf8_lossy(&again.stderr)
    );
    assert!(
        out.contains("written: vertraege/akten/2026-11-28-beispiel-fitness-beitrag.md"),
        "{out}"
    );
    assert!(
        out.contains("recovered first:") && out.contains("not filed, will be moved back"),
        "{out}"
    );
    assert!(!data.join(STAGING).exists());
    let rec = run(&["intake", "recover", "--data", &d]);
    assert_eq!(rec.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&rec.stdout).starts_with("nothing to recover"));
}
