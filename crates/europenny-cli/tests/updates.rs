//! A new version: how the person hears of it once, how an older program
//! takes a newer plugin's command line, and what it says about files a
//! newer version wrote. Through the real binary, in temporary folders only.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

/// The program's own version.
const OWN: &str = env!("CARGO_PKG_VERSION");
/// What every refusal of newer data says.
const NEWER: &str = "this was written by a newer europenny; restart this chat, and if that does not help say \"update europenny\"";

/// The bank crate depends on no other crate and holds its own copy.
#[test]
fn every_crate_says_the_same() {
    assert_eq!(europenny_facts::NEWER_VERSION, NEWER);
    assert_eq!(europenny_bank::NEWER_VERSION, NEWER);
}

fn run(args: &[&str], stdin: &str, reading_run: bool) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_europenny"));
    c.args(args)
        .env_remove("EUROPENNY_SESSION_RUN")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if reading_run {
        c.env("EUROPENNY_SESSION_RUN", "1");
    }
    let mut child = c.spawn().unwrap();
    let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
    child.wait_with_output().unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// A transcript line of what the person typed.
fn typed(content: &str) -> String {
    let line = json!({"type": "user", "timestamp": "2099-12-10T09:00:00Z", "isSidechain": false,
        "origin": {"kind": "human", "promptSource": "typed"},
        "message": {"role": "user", "content": content}});
    format!("{line}\n")
}

struct World {
    _tmp: tempfile::TempDir,
    data: PathBuf,
    chat: PathBuf,
}

impl World {
    /// A chat's transcript and a data folder that does not exist yet.
    fn new() -> World {
        let tmp = tempfile::tempdir().unwrap();
        let chat = tmp.path().join("projects/p/s-1.jsonl");
        std::fs::create_dir_all(chat.parent().unwrap()).unwrap();
        std::fs::write(&chat, typed("Wir behalten den Stellplatz.")).unwrap();
        World {
            data: tmp.path().join("papers"),
            _tmp: tmp,
            chat,
        }
    }

    /// The same after the first chat, which said that europenny is on.
    fn used() -> World {
        let w = World::new();
        let first = w.start(&[]);
        assert!(text(&first.stdout).contains("europenny is on."));
        w
    }

    fn data(&self) -> &str {
        self.data.to_str().unwrap()
    }

    fn hook(&self, event: &str, more: &[&str], reading_run: bool) -> Output {
        let input = json!({"session_id": "s-1", "transcript_path": self.chat,
            "hook_event_name": event})
        .to_string();
        let mut args = vec!["session", "mark", "--data", self.data()];
        args.extend(more);
        let out = run(&args, &input, reading_run);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        out
    }

    fn start(&self, more: &[&str]) -> Output {
        self.hook("SessionStart", more, false)
    }

    fn write(&self, rel: &str, content: &str) {
        let p = self.data.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    }

    fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.data.join(rel)).unwrap()
    }

    /// Every file of the data folder with its bytes.
    fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(d: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for e in std::fs::read_dir(d).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    walk(&p, out);
                } else {
                    let b = std::fs::read(&p).unwrap();
                    out.insert(p, b);
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(&self.data, &mut out);
        out
    }

    fn spool(&self) -> usize {
        std::fs::read_dir(self.data.join("_europenny/sessions/spool")).map_or(0, |r| r.count())
    }
}

/// The two texts of a hook's JSON answer; `None` when it is plain lines.
fn hint(out: &Output) -> Option<(String, String)> {
    let v: Value = serde_json::from_slice(&out.stdout).ok()?;
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "SessionStart");
    Some((
        v["systemMessage"].as_str().unwrap().to_string(),
        v["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .to_string(),
    ))
}

#[test]
fn a_newer_plugin_is_told_once_per_version() {
    let w = World::used();
    let plain = text(&w.start(&[]).stdout);
    let (person, model) = hint(&w.start(&["--plugin-version", "99.10.0"])).unwrap();
    assert_eq!(
        person,
        format!("europenny 99.10.0 is available, this computer runs {OWN}. Say: update europenny.")
    );
    // The chat still gets its line and the brief, then one line more.
    let (before, last) = model.rsplit_once('\n').unwrap();
    assert_eq!(before, plain.trim_end());
    assert!(last.contains("99.10.0") && last.contains(OWN), "{last}");
    assert!(last.contains("only when the person asks"), "{last}");
    // Told once; the next version is told again, once.
    assert_eq!(
        text(&w.start(&["--plugin-version", "99.10.0"]).stdout),
        plain
    );
    let next = ["--plugin-version", "99.11.0"];
    assert!(hint(&w.start(&next)).unwrap().0.contains("99.11.0"));
    assert_eq!(text(&w.start(&next).stdout), plain);
}

/// Still older two weeks later: said once more, then never again.
#[test]
fn a_newer_plugin_is_told_again_after_two_weeks() {
    let w = World::used();
    let plain = text(&w.start(&[]).stdout);
    let new = ["--plugin-version", "99.0.0"];
    let person = hint(&w.start(&new)).unwrap().0;
    let told = "_europenny/sessions/update-told-99.0.0";
    let ago = |days: i64| {
        (chrono::Utc::now() - chrono::Duration::days(days))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    };
    assert_eq!(&w.read(told)[..10], &ago(0)[..10]);
    for quiet in [ago(13), ago(-30), String::new(), "x".into()] {
        w.write(told, &quiet);
        assert_eq!(text(&w.start(&new).stdout), plain, "{quiet}");
    }
    w.write(told, &ago(15));
    assert_eq!(hint(&w.start(&new)).unwrap().0, person);
    assert_eq!(text(&w.start(&new).stdout), plain);
    w.write(told, &ago(400));
    assert_eq!(text(&w.start(&new).stdout), plain);
}

#[test]
fn the_hint_is_silent_without_a_newer_version() {
    let w = World::used();
    let plain = text(&w.start(&[]).stdout);
    for v in [
        OWN,
        "0.0.1",
        "",
        "99",
        "99.0",
        "99.0.0.0",
        "99.0.x",
        "+99.0.0",
        "99.0.0-beta",
        "99999999999999999999999.0.0",
        "${version}",
    ] {
        let out = w.start(&["--plugin-version", v]);
        assert_eq!(text(&out.stdout), plain, "{v}");
        assert!(out.stderr.is_empty(), "{v}: {}", text(&out.stderr));
    }
    // A version left out at the end of the line.
    assert_eq!(text(&w.start(&["--plugin-version"]).stdout), plain);
}

#[test]
fn the_hint_waits_for_its_turn() {
    let new = ["--plugin-version", "99.0.0"];
    // The first chat hears that europenny is on, and nothing else.
    let w = World::new();
    let (person, model) = hint(&w.start(&new)).unwrap();
    assert!(person.starts_with("europenny is on."), "{person}");
    assert!(!person.contains("99.0.0") && !model.contains("99.0.0"));
    // Neither another event nor a reading run uses it up.
    assert!(w.hook("SessionEnd", &new, false).stdout.is_empty());
    assert!(w.hook("PreCompact", &new, false).stdout.is_empty());
    assert!(w.hook("SessionStart", &new, true).stdout.is_empty());
    // A chat that is not registered says that alone.
    let toml = w.read("_europenny/europenny.toml");
    w.write(
        "_europenny/europenny.toml",
        &format!("{toml}\n[sessions]\nroots = [\"/elsewhere/projects\"]\n"),
    );
    let refused = text(&w.start(&new).stdout);
    assert!(refused.contains("is not registered"), "{refused}");
    assert!(!refused.contains("99.0.0"), "{refused}");
    w.write("_europenny/europenny.toml", &toml);
    assert!(hint(&w.start(&new)).unwrap().0.contains("99.0.0"));
}

#[test]
fn an_option_of_a_later_plugin_does_not_lose_the_registration() {
    let w = World::used();
    let plain = text(&w.start(&[]).stdout);
    let at = w.spool();
    let input = json!({"session_id": "s-1", "transcript_path": w.chat,
        "hook_event_name": "SessionStart"})
    .to_string();
    for (n, args) in [
        vec!["--later", "--data", w.data()],
        vec!["--data", w.data(), "--later", "value", "--other=1"],
        vec!["--later", "value", "--data", w.data(), "more"],
    ]
    .into_iter()
    .enumerate()
    {
        let mut all = vec!["session", "mark"];
        all.extend(&args);
        let out = run(&all, &input, false);
        assert_eq!(out.status.code(), Some(0));
        assert_eq!(text(&out.stdout), plain, "{args:?}");
        assert_eq!(w.spool(), at + n + 1, "{args:?}");
        let err = text(&out.stderr);
        assert_eq!(err.lines().count(), 1, "{err}");
        assert!(err.contains("--later"), "{err}");
    }
    // Only there: the other commands refuse what they do not know.
    let out = run(
        &["session", "sweep", "--data", w.data(), "--later"],
        "",
        false,
    );
    assert_eq!(out.status.code(), Some(2));
}

/// The draft of a note on the chat as it is now, with one decision.
fn draft(w: &World, topic: &str, quote: &str, position: usize) -> String {
    let d = run(
        &["session", "digest", "s-1", "--data", w.data(), "--json"],
        "",
        false,
    );
    let v: Value = serde_json::from_slice(&d.stdout).unwrap();
    let stamp = v["stamp"].as_str().unwrap();
    format!(
        "session = \"s-1\"\nstamp = \"{stamp}\"\n\n[[resolutions]]\narea = \"general\"\nkind = \"decision\"\ntopic = \"{topic}\"\ntext = \"What the person decided.\"\nquote = \"{quote}\"\nposition = {position}\n"
    )
}

/// A data folder with one noted chat, and the draft of its next note.
fn noted() -> (World, String) {
    let w = World::used();
    let sweep = run(&["session", "sweep", "--data", w.data()], "", false);
    assert_eq!(sweep.status.code(), Some(0), "{}", text(&sweep.stderr));
    let first = draft(&w, "parking-space", "Wir behalten den Stellplatz.", 1);
    let out = note(&w, &first);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let quote = "Wir behalten den Keller.";
    let chat = std::fs::read_to_string(&w.chat).unwrap();
    std::fs::write(&w.chat, chat + &typed(quote)).unwrap();
    let next = draft(&w, "cellar", quote, 2);
    (w, next)
}

fn note(w: &World, draft: &str) -> Output {
    run(&["session", "note", "-", "--data", w.data()], draft, false)
}

/// The refusal says it in plain words, keeps the detail, writes nothing.
fn refuses(w: &World, args: &[&str], stdin: &str, detail: &str) {
    let before = w.files();
    let mut all = args.to_vec();
    all.extend(["--data", w.data()]);
    let out = run(&all, stdin, false);
    let err = text(&out.stderr);
    assert_ne!(out.status.code(), Some(0), "{args:?}: {err}");
    assert!(err.contains(NEWER), "{args:?}: {err}");
    assert!(
        err.find(detail) > err.find(NEWER),
        "{args:?}: {detail}: {err}"
    );
    let mut after = w.files();
    // The start brief is a cache every sweep makes anew.
    let brief = w.data.join("_europenny/sessions/brief.json");
    if let Some(b) = before.get(&brief) {
        after.insert(brief, b.clone());
    }
    let changed: Vec<&PathBuf> = before
        .keys()
        .chain(after.keys())
        .filter(|p| before.get(*p) != after.get(*p))
        // Taking the write lock is no write.
        .filter(|p| !p.to_string_lossy().contains(".europenny-write."))
        .collect();
    assert!(changed.is_empty(), "{args:?} {detail}: {changed:?}");
}

#[test]
fn files_of_a_newer_version_are_refused_in_plain_words() {
    let (w, draft) = noted();
    let field = "unknown field `later`";
    let decisions = "_europenny/decisions.md";
    let good = w.read(decisions);
    w.write(decisions, &format!("{good}- later: 1\n"));
    refuses(&w, &["decisions"], "", field);
    refuses(&w, &["session", "note", "-"], &draft, field);
    // So does a value this version does not know in a field it knows.
    let state = "- state: \"current\"";
    assert!(good.contains(state));
    w.write(decisions, &good.replace(state, "- state: \"later\""));
    refuses(&w, &["decisions"], "", "unknown variant `later`");
    // Damage keeps its own message: broken lines, a value of a wrong type.
    for bad in [
        format!("{good}later\n"),
        good.replace(state, "- state: 5"),
        good.replace(state, "- state: later"),
    ] {
        w.write(decisions, &bad);
        let out = run(&["decisions", "--data", w.data()], "", false);
        let err = text(&out.stderr);
        assert!(
            err.contains("undo the hand edit") && !err.contains(NEWER),
            "{err}"
        );
    }
    w.write(decisions, &good);

    let projects = "_europenny/projects.md";
    w.write(projects, "# Projects\n\n## move-out\n- later: 1\n");
    refuses(&w, &["projects"], "", field);
    refuses(&w, &["session", "note", "-"], &draft, field);
    std::fs::remove_file(w.data.join(projects)).unwrap();

    // The note of another chat: the area logs are made from all of them.
    let own = w.read("_europenny/sessions/notes/s-1.md");
    let other = "_europenny/sessions/notes/s-2.md";
    w.write(
        other,
        &own.replace("\"s-1\"", "\"s-2\"")
            .replace("- stamp:", "- later: 1\n- stamp:"),
    );
    refuses(&w, &["session", "note", "-"], &draft, field);
    std::fs::remove_file(w.data.join(other)).unwrap();

    let queue = "_europenny/sessions/queue.jsonl";
    let lines = w.read(queue);
    w.write(queue, &lines.replacen('{', "{\"later\":1,", 1));
    refuses(&w, &["session", "queue"], "", field);
    refuses(&w, &["session", "sweep"], "", field);
    refuses(&w, &["session", "note", "-"], &draft, field);
    w.write(
        queue,
        &lines.replacen("\"state\":\"", "\"state\":\"later-", 1),
    );
    refuses(&w, &["session", "sweep"], "", "unknown variant");
    w.write(queue, &lines);
    // With every file back as it was, the same note is stored.
    let out = note(&w, &draft);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));

    let archive = "_europenny/sessions/raw/s-1.jsonl";
    let raw = w.read(archive);
    w.write(archive, &raw.replacen("\"version\":1", "\"version\":2", 1));
    std::fs::remove_file(&w.chat).unwrap();
    refuses(&w, &["session", "digest", "s-1"], "", "version 2");
    w.write(archive, &format!("{raw}{{\"kind\":\"later\"}}\n"));
    refuses(&w, &["session", "digest", "s-1"], "", "unknown variant");
}

#[test]
fn learned_folders_of_a_newer_version_are_not_set_aside() {
    let w = World::used();
    let rel = "_europenny/sessions/transcript-root.json";
    let newer = w.read(rel).replacen('{', "{\"later\": 1,", 1);
    w.write(rel, &newer);
    let line = text(&w.start(&[]).stdout);
    assert!(
        line.contains("is not registered") && line.contains(NEWER),
        "{line}"
    );
    assert!(!line.contains("remove"), "{line}");
    assert_eq!(w.read(rel), newer);
    let aside = w
        .files()
        .keys()
        .filter(|p| p.to_string_lossy().contains("set-aside"))
        .count();
    assert_eq!(aside, 0);
}

#[test]
fn a_bank_store_and_a_profile_of_a_newer_version() {
    let w = World::used();
    let db = w.data.join("_europenny/europenny.db");
    europenny_bank::Store::create_at_version(&db, europenny_bank::SCHEMA_VERSION).unwrap();
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute(
            "INSERT INTO schema_migrations (version, name) VALUES (99, 'later')",
            [],
        )
        .unwrap();
    refuses(&w, &["bank", "findings"], "", "99");
    let bank = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/bank");
    let csv = bank.join("musterbank-west-2025-10-to-2026-08.csv");
    let profile = std::fs::read_to_string(bank.join("profiles/musterbank-west.toml")).unwrap();
    w.write("_europenny/profiles/west.toml", &profile);
    let import = ["bank", "import", csv.to_str().unwrap(), "--profile", "west"];
    refuses(&w, &import, "", "99");
    w.write(
        "_europenny/profiles/west.toml",
        &format!("later = 1\n{profile}"),
    );
    refuses(&w, &import, "", "unknown field `later`");
}
