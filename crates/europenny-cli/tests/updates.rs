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
        // Never the chats of whoever runs the tests.
        .env(
            "CODEX_HOME",
            std::env::temp_dir().join("europenny-no-codex"),
        )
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
    // A file without a time counts from when it was written.
    for quiet in [ago(13), ago(-30), String::new(), "x".into()] {
        w.write(told, &quiet);
        assert_eq!(text(&w.start(&new).stdout), plain, "{quiet}");
    }
    w.write(told, "");
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(15 * 24 * 3600);
    let file = std::fs::File::options()
        .write(true)
        .open(w.data.join(told))
        .unwrap();
    file.set_modified(old).unwrap();
    drop(file);
    assert_eq!(hint(&w.start(&new)).unwrap().0, person);
    std::fs::remove_file(w.data.join("_europenny/sessions/update-reminded-99.0.0")).unwrap();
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
    // A block this version does not know, there and in the chat's own note.
    let block = "\n## later thing\n- area: \"general\"\n";
    w.write(other, &(own.replace("\"s-1\"", "\"s-2\"") + block));
    refuses(
        &w,
        &["session", "note", "-"],
        &draft,
        "unknown block `later",
    );
    std::fs::remove_file(w.data.join(other)).unwrap();
    let rel = "_europenny/sessions/notes/s-1.md";
    w.write(rel, &format!("{own}{block}"));
    refuses(
        &w,
        &["session", "note", "-"],
        &draft,
        "unknown block `later",
    );
    w.write(rel, &own);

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

/// The list is left as it is, the chat is registered all the same: from a
/// folder the list names, and from one only the newer version could add.
#[test]
fn learned_folders_of_a_newer_version_are_not_set_aside() {
    let rel = "_europenny/sessions/transcript-root.json";
    let field = |good: &str| good.replacen('{', "{\"later\": 1,", 1);
    let many = |good: &str| {
        let mut v: Value = serde_json::from_str(good).unwrap();
        let roots = v["roots"].as_array_mut().unwrap();
        for i in 0..8 {
            let mut r = roots[0].clone();
            let root = r["root"].as_str().unwrap().replace("projects", "other");
            r["root"] = format!("{root}{i}/projects").into();
            roots.push(r);
        }
        v.to_string()
    };
    let elsewhere = |good: &str| field(good).replace("projects", "other/projects");
    type Newer<'a> = &'a dyn Fn(&str) -> String;
    let long = |good: &str| format!("{good}{}", " ".repeat(64 * 1024));
    let cases: [(Newer, &str); 4] = [
        (&long, "larger than"),
        (&field, "unknown field `later`"),
        (&many, "more than 8"),
        (&elsewhere, "unknown field `later`"),
    ];
    for (newer, detail) in cases {
        let w = World::used();
        let newer = newer(&w.read(rel));
        w.write(rel, &newer);
        let at = w.spool();
        let line = text(&w.start(&[]).stdout);
        assert!(!line.contains("is not registered"), "{line}");
        assert!(line.contains(NEWER) && line.contains(detail), "{line}");
        assert!(!line.contains("remove"), "{line}");
        assert_eq!(w.spool(), at + 1);
        // What is read of the chat waits for the newer version.
        run(&["session", "sweep", "--data", w.data()], "", false);
        let out = run(&["session", "digest", "s-1", "--data", w.data()], "", false);
        let said = text(&out.stdout) + &text(&out.stderr);
        assert!(said.contains(NEWER), "{said}");
        assert!(!said.contains("or name the transcripts folder"), "{said}");
        assert_eq!(w.read(rel), newer);
        let aside = |p: &&PathBuf| p.to_string_lossy().contains("set-aside");
        assert_eq!(w.files().keys().filter(aside).count(), 0);
    }
}

/// The names of the folders: a record of a newer version is left as it is.
/// With both names in the settings everything works; without, the refusal
/// does not send the person to the plugin's settings.
#[test]
fn a_folder_record_of_a_newer_version() {
    let (w, draft) = noted();
    let rel = "_europenny/folders.json";
    let newer = w.read(rel).replacen('{', "{\"later\": 1,", 1);
    w.write(rel, &newer);
    let line = text(&w.start(&[]).stdout);
    assert!(!line.contains("is not registered"), "{line}");
    let sweep = run(&["session", "sweep", "--data", w.data()], "", false);
    assert_eq!(sweep.status.code(), Some(0), "{}", text(&sweep.stderr));
    let out = note(&w, &draft);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(w.read(rel), newer);
    w.write("_europenny/europenny.toml", "");
    let line = text(&w.start(&[]).stdout);
    assert!(
        line.contains("is not registered") && line.contains(NEWER),
        "{line}"
    );
    assert!(!line.contains("set the data folder"), "{line}");
    assert_eq!(w.read(rel), newer);
}

/// A chat the newer version archived, cut by its newer rules: the older one
/// reads and notes the chat, and leaves the archive and what the queue says
/// of it alone.
#[test]
fn an_archive_cut_by_newer_rules_is_not_added_to() {
    let raw = "_europenny/sessions/raw/s-1.jsonl";
    let queue = "_europenny/sessions/queue.jsonl";
    let newer = |t: &str, key: &str| {
        let own = format!("\"{key}\":{}", europenny_sessions::PARSER_VERSION);
        assert!(t.contains(&own), "{t}");
        t.replace(&own, &format!("\"{key}\":99"))
    };
    for (in_raw, in_queue) in [(true, true), (true, false), (false, true)] {
        let (w, _) = noted();
        if in_raw {
            w.write(raw, &newer(&w.read(raw), "parser"));
        }
        if in_queue {
            w.write(queue, &newer(&w.read(queue), "archived_parser"));
        }
        let kept = w.read(raw);
        let archived = |w: &World| {
            let v: Value = serde_json::from_str(w.read(queue).lines().next().unwrap()).unwrap();
            ["archived", "archived_parser", "archived_position"].map(|k| v[k].clone())
        };
        let entry = archived(&w);
        let quote = "Wir behalten die Garage.";
        let chat = std::fs::read_to_string(&w.chat).unwrap();
        std::fs::write(&w.chat, chat + &typed(quote)).unwrap();
        for _ in 0..2 {
            let sweep = run(&["session", "sweep", "--data", w.data()], "", false);
            let said = text(&sweep.stdout);
            assert_eq!(sweep.status.code(), Some(0), "{}", text(&sweep.stderr));
            assert!(!said.contains("archive:"), "{said}");
        }
        let out = note(&w, &draft(&w, "garage", quote, 3));
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        assert!(!text(&out.stdout).contains("not archived"));
        assert_eq!(w.read(raw), kept, "{in_raw} {in_queue}");
        assert_eq!(archived(&w), entry, "{in_raw} {in_queue}");
    }
}

/// A setting this version does not know does not lose the registration.
#[test]
fn an_unknown_setting_keeps_the_chat_registered() {
    let w = World::used();
    let rel = "_europenny/europenny.toml";
    let toml = w.read(rel);
    let older = "or this europenny is older than the setting";
    w.write(rel, &format!("{toml}\n[sessions]\nlater = 1\n"));
    let at = w.spool();
    let line = text(&w.start(&[]).stdout);
    assert!(!line.contains("is not registered"), "{line}");
    assert!(line.contains("`later`") && line.contains(older), "{line}");
    assert_eq!(w.spool(), at + 1);
    let sweep = run(&["session", "sweep", "--data", w.data()], "", false);
    let err = text(&sweep.stderr);
    assert!(err.contains(older), "{err}");
    // The rest still counts, and other mistakes are mistakes.
    for bad in ["later = 1\nroots = [\"/elsewhere/projects\"]", "roots = 5"] {
        w.write(rel, &format!("{toml}\n[sessions]\n{bad}\n"));
        let line = text(&w.start(&[]).stdout);
        assert!(line.contains("is not registered"), "{line}");
    }
    assert!(!text(&w.start(&[]).stdout).contains(older));
}

/// The first message says the chats are copied only when they are, also
/// beside a setting this version does not know.
#[test]
fn the_first_message_tells_no_copy_that_is_off() {
    for (more, copied) in [("archive = false\n", false), ("", true)] {
        let w = World::new();
        w.write(
            "_europenny/europenny.toml",
            &format!("[sessions]\n{more}later = 1\n"),
        );
        let first = text(&w.start(&[]).stdout);
        assert!(first.contains("europenny is on."), "{first}");
        assert_eq!(first.contains("is copied there"), copied, "{first}");
    }
}

#[test]
fn a_bank_store_and_a_profile_of_a_newer_version() {
    let w = World::used();
    newer_store(&w);
    refuses(&w, &["bank", "findings"], "", "version 99");
    let bank = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/bank");
    let csv = bank.join("musterbank-west-2025-10-to-2026-08.csv");
    let profile = std::fs::read_to_string(bank.join("profiles/musterbank-west.toml")).unwrap();
    w.write("_europenny/profiles/west.toml", &profile);
    let import = ["bank", "import", csv.to_str().unwrap(), "--profile", "west"];
    refuses(&w, &import, "", "version 99");
    w.write(
        "_europenny/profiles/west.toml",
        &format!("later = 1\n{profile}"),
    );
    refuses(&w, &import, "", "unknown field `later`");
}

/// The files europenny reads back that a newer version may have left: what
/// each is called, how it differs, and whether the older program goes on
/// without a word.
fn future(w: &World) -> Vec<(&'static str, String, bool)> {
    const RAW: &str = "_europenny/sessions/raw/s-1.jsonl";
    const QUEUE: &str = "_europenny/sessions/queue.jsonl";
    const NOTE: &str = "_europenny/sessions/notes/s-1.md";
    const ROOTS: &str = "_europenny/sessions/transcript-root.json";
    let field = |t: String| t.replacen('{', "{\"later\": 1,", 1);
    let parser = |t: String, key: &str| {
        let own = format!("\"{key}\":{}", europenny_sessions::PARSER_VERSION);
        assert!(t.contains(&own), "{t}");
        t.replace(&own, &format!("\"{key}\":99"))
    };
    let block = "\n## later thing\n- area: \"general\"\n";
    let note = w.read(NOTE);
    let raw = w.read(RAW);
    let write = "{\"europenny_manifest\": 2, \"later\": 1}";
    let pull = "{\"version\": 2, \"kind\": \"pull\", \"later\": 1}";
    let bank = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/bank/profiles");
    let profile = std::fs::read_to_string(bank.join("musterbank-west.toml")).unwrap();
    vec![
        (QUEUE, parser(w.read(QUEUE), "archived_parser"), true),
        (RAW, parser(raw.clone(), "parser"), true),
        (
            RAW,
            raw.replacen("\"version\":1", "\"version\":2", 1),
            false,
        ),
        (RAW, format!("{raw}{{\"kind\":\"later\"}}\n"), false),
        (QUEUE, field(w.read(QUEUE)), false),
        (NOTE, format!("{note}{block}"), false),
        (
            "_europenny/sessions/notes/s-2.md",
            note.replace("\"s-1\"", "\"s-2\"") + block,
            false,
        ),
        (
            "_europenny/decisions.md",
            w.read("_europenny/decisions.md") + "- later: 1\n",
            false,
        ),
        (
            "_europenny/projects.md",
            "# Projects\n\n## move-out\n- later: 1\n".into(),
            false,
        ),
        (ROOTS, field(w.read(ROOTS)), false),
        (
            "_europenny/folders.json",
            field(w.read("_europenny/folders.json")),
            true,
        ),
        (
            "inbox/.europenny-staging-2026-01-01-later/europenny-manifest.json",
            write.into(),
            false,
        ),
        (
            "inbox/.europenny-pull-later/europenny-manifest.json",
            pull.into(),
            false,
        ),
        (
            "_europenny/profiles/west.toml",
            format!("later = 1\n{profile}"),
            false,
        ),
    ]
}

/// Every hook event, then every command a chat or the hooks run. Whatever a
/// command says, `kept` stays as it is byte for byte; what it refuses, it
/// refuses with the way out. True when any of them said so.
fn older_program_runs(w: &World, draft: &str, kept: &[(&str, Vec<u8>)], case: &str) -> bool {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    let sheet = fixtures.join("intake/drafts/gym-price-letter.md");
    let csv = fixtures.join("bank/musterbank-west-2025-10-to-2026-08.csv");
    let pages = [
        "2026-11-28-fitness-brief.jpg",
        "2026-11-28-fitness-brief-2.jpg",
    ];
    std::fs::create_dir_all(w.data.join("inbox")).unwrap();
    for p in pages {
        std::fs::copy(
            fixtures.join("intake/eingang").join(p),
            w.data.join("inbox").join(p),
        )
        .unwrap();
    }
    std::fs::create_dir_all(w.data.join("vertraege")).unwrap();
    let pages = pages.map(|p| format!("inbox/{p}"));
    let same = |what: &str| {
        for (rel, bytes) in kept {
            let now = std::fs::read(w.data.join(rel)).ok();
            assert!(now.as_ref() == Some(bytes), "{case}: {what} changed {rel}");
        }
    };
    let mut said = false;
    for (event, more) in [
        ("SessionStart", vec![]),
        ("SessionStart", vec!["--plugin-version", "99.0.0"]),
        ("PreCompact", vec![]),
        ("SessionEnd", vec![]),
    ] {
        // Exit code 0 is asserted there.
        let line = text(&w.hook(event, &more, false).stdout);
        if line.contains("is not registered") {
            assert!(line.contains("update europenny"), "{case}: {line}");
        }
        assert!(!line.contains("set the data folder"), "{case}: {line}");
        said |= line.contains("written by a newer europenny");
        same(event);
    }
    let commands: [&[&str]; 12] = [
        &["session", "sweep", "--report"],
        &["session", "queue"],
        &["session", "digest", "s-1"],
        &["session", "note", "-"],
        &["decisions"],
        &["projects"],
        &["intake", "list"],
        &["intake", "recover"],
        &[
            "intake",
            "write",
            sheet.to_str().unwrap(),
            "--unchecked",
            "--original",
            &pages[0],
            "--original",
            &pages[1],
        ],
        &["bank", "import", csv.to_str().unwrap(), "--profile", "west"],
        &["bank", "findings"],
        &["digest"],
    ];
    for c in commands {
        let mut args = c.to_vec();
        args.extend(["--data", w.data()]);
        let stdin = if c.contains(&"note") { draft } else { "" };
        let out = run(&args, stdin, false);
        let (answer, err) = (text(&out.stdout), text(&out.stderr));
        // 1 is "done, with something to look at" for the filing commands.
        if out.status.code() != Some(0) && answer.is_empty() {
            // After an import that was refused there is nothing to ask.
            let empty = c[0] == "bank" && err.contains("no bank data");
            assert!(empty || err.contains(NEWER), "{case}: {c:?}: {err}");
        }
        said |= answer.contains(NEWER) || err.contains(NEWER);
        same(&c.join(" "));
    }
    said
}

/// This version meets what later ones leave in the data folder: each file
/// alone, then all at once.
#[test]
fn this_version_meets_the_future() {
    let (w, draft) = noted();
    w.write(
        "_europenny/profiles/west.toml",
        &std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../fixtures/bank/profiles/musterbank-west.toml"),
        )
        .unwrap(),
    );
    let good = w.files();
    let restore = || {
        std::fs::remove_dir_all(&w.data).unwrap();
        for (p, b) in &good {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b).unwrap();
        }
    };
    // As it is, everything works and says nothing of it.
    assert!(!older_program_runs(&w, &draft, &[], "today"));
    restore();
    let cases = future(&w);
    for (rel, newer, silent) in &cases {
        w.write(rel, newer);
        let kept = match (*rel, silent) {
            // The entry's archive fields stay, the rest is this version's.
            ("_europenny/sessions/queue.jsonl", true) => vec![],
            _ => vec![(*rel, newer.clone().into_bytes())],
        };
        let case = format!("{rel}: {}", newer.lines().last().unwrap());
        assert_eq!(
            older_program_runs(&w, &draft, &kept, &case),
            !silent,
            "{case}"
        );
        if kept.is_empty() {
            let q = w.read(rel);
            assert!(q.contains("\"archived_parser\":99"), "{q}");
            let raw = "_europenny/sessions/raw/s-1.jsonl";
            assert_eq!(w.read(raw).as_bytes(), good[&w.data.join(raw)]);
        }
        restore();
    }
    // All at once: of two forms of one file the later one.
    let mut kept: BTreeMap<&str, Vec<u8>> = BTreeMap::new();
    for (rel, newer, _) in &cases {
        w.write(rel, newer);
        kept.insert(rel, newer.clone().into_bytes());
    }
    let db = "_europenny/europenny.db";
    newer_store(&w);
    kept.insert(db, std::fs::read(w.data.join(db)).unwrap());
    let kept: Vec<_> = kept.into_iter().collect();
    assert!(older_program_runs(&w, &draft, &kept, "all"));
}

/// A bank store with a schema version this program does not know.
fn newer_store(w: &World) {
    let db = w.data.join("_europenny/europenny.db");
    europenny_bank::Store::create_at_version(&db, europenny_bank::SCHEMA_VERSION).unwrap();
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute(
            "INSERT INTO schema_migrations (version, name) VALUES (99, 'later')",
            [],
        )
        .unwrap();
}
