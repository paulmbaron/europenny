//! What a person hands over in a chat, from the message to the index:
//! described where it lies, without a second reading where that is proven,
//! and named until it is described. Every path lies in a temporary folder of
//! the test.

use std::path::PathBuf;

use chrono::{DateTime, Duration, Utc};
use serde_json::{Map, Value, json};

use crate::context::{BankCache, Ctx, ServerRun, Settings, ToolProfile};
use crate::tools::{ToolOutput, call_tool};

struct Env {
    tmp: tempfile::TempDir,
    s: Settings,
    start: DateTime<Utc>,
    /// The lines of the chat s1.
    lines: Vec<String>,
    /// How long a sweep waits for the disk, when not as ever.
    wait_with: Option<std::time::Duration>,
}

/// A data folder with a folder `papers`, a folder `out` beside it, and the
/// folder of the transcripts. No folder on the way is hidden: nothing is
/// taken from one. The path is the one on disk, as an entry has to give it:
/// Windows may name the temporary folder in the short form (`RUNNER~1`).
fn env() -> Env {
    let mut b = tempfile::Builder::new();
    let base = std::fs::canonicalize(std::env::temp_dir()).unwrap();
    let base = europenny_intake::shown(&base);
    let tmp = b.prefix("given").tempdir_in(base).unwrap();
    europenny_sessions::ensure_data_dir(&tmp.path().join("data")).unwrap();
    for d in ["data/papers", "root/p", "out"] {
        std::fs::create_dir_all(tmp.path().join(d)).unwrap();
    }
    let root = tmp.path().join("root").to_string_lossy().replace('\\', "/");
    std::fs::write(
        tmp.path().join("data/_europenny/europenny.toml"),
        format!("[sessions]\nroots = [\"{root}\"]\n"),
    )
    .unwrap();
    let mut s = Settings::new(tmp.path().join("data"));
    s.db_path = tmp.path().join("missing.db");
    let e = Env {
        tmp,
        s,
        start: Utc::now(),
        lines: Vec::new(),
        wait_with: None,
    };
    // From here on what is handed over counts.
    e.sweep();
    e
}

impl Env {
    /// A document outside the data folder.
    fn out(&self, name: &str, text: &str) -> String {
        let p = self.tmp.path().join("out").join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        p.to_string_lossy().replace('\\', "/")
    }

    fn data(&self, rel: &str) -> PathBuf {
        self.tmp.path().join("data").join(rel)
    }

    /// The person types `text`, after everything the test did so far.
    fn says(&mut self, text: &str) {
        let at = Utc::now() + Duration::seconds(2 + self.lines.len() as i64);
        let at = at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        self.lines.push(
            json!({"type": "user", "timestamp": at, "isSidechain": false,
                "origin": {"kind": "human", "promptSource": "typed"},
                "message": {"role": "user", "content": text}})
            .to_string(),
        );
        let t = self.tmp.path().join("root/p/s1.jsonl");
        std::fs::write(&t, self.lines.join("\n") + "\n").unwrap();
        let input = json!({"session_id": "s1", "transcript_path": t}).to_string();
        let now = at.as_str();
        europenny_sessions::mark(&self.s.data_dir, input.as_bytes(), now, false).unwrap();
        self.sweep();
    }

    fn sweep(&self) {
        let now = europenny_sessions::now_text();
        europenny_sessions::sweep(&self.s.data_dir, &now, false).unwrap();
        let settle = |ctx: &Ctx<'_>| match self.wait_with {
            Some(t) => crate::handed::settle_within(ctx, t),
            None => crate::settle_handed_over(ctx),
        };
        self.ctx_do(settle).unwrap();
    }

    fn ctx_do<T>(&self, f: impl FnOnce(&Ctx<'_>) -> T) -> T {
        f(&Ctx {
            settings: &self.s,
            today: self.start.date_naive(),
            now: Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
            cache: &BankCache::new(),
            run: &ServerRun::new(),
        })
    }

    fn call(&self, name: &str, args: Value) -> ToolOutput {
        let args: Map<String, Value> = args.as_object().unwrap().clone();
        self.ctx_do(|ctx| call_tool(ctx, name, Some(&args)))
    }

    fn ok(&self, name: &str, args: Value) -> String {
        let r = self.call(name, args);
        assert!(!r.is_error, "{name}: {}", r.text);
        r.text
    }

    fn digest(&self) -> String {
        self.ok("session_digest", json!({"session": "s1"}))
    }

    /// The last line of the answer to a note that holds nothing.
    fn note(&self) -> String {
        let d: Value = serde_json::from_str(
            &self.ok("session_digest", json!({"session": "s1", "format": "json"})),
        )
        .unwrap();
        let args = json!({"session": "s1", "stamp": d["stamp"], "nothing": true});
        self.ok("session_note", args)
    }

    /// What the overview says of what waits.
    fn count(&self) -> String {
        self.ctx_do(crate::handed::overview_line)
            .unwrap_or_default()
    }

    fn todo(&self) -> String {
        self.ok("index_todo", json!({}))
    }

    /// What the assistant is told with `prompt` as the person sends it in
    /// the chat whose transcript is `chat`.
    fn sent_in(&self, chat: &str, prompt: &str) -> String {
        self.sent_with(chat, prompt, "cli")
    }

    /// The same in a chat started by way of `entry`.
    fn sent_with(&self, chat: &str, prompt: &str, entry: &str) -> String {
        let input = json!({"session_id": "s1", "transcript_path": self.tmp.path().join(chat),
            "cwd": self.tmp.path().join("out"), "hook_event_name": "UserPromptSubmit",
            "prompt": prompt});
        let input = input.to_string();
        let var = |k: &str| (k == "CLAUDE_CODE_ENTRYPOINT").then(|| entry.into());
        crate::with_message(&self.s.data_dir, input.as_bytes(), var).unwrap_or_default()
    }

    /// The same for a message that names the file at `path`.
    fn sent(&self, path: &str) -> String {
        self.sent_in("root/p/s1.jsonl", &format!("Read \"{path}\"."))
    }

    /// Write an entry of a file of the data folder, with its stamp.
    fn describe(&self, rel: &str) {
        let args = json!({"path": rel, "format": "json"});
        let stat: Value = serde_json::from_str(&self.ok("index_stat", args)).unwrap();
        let sha = stat["source_sha256"].as_str().unwrap();
        let stamp = format!("---\nsource_sha256: {sha}\n");
        let text = draft(rel).replacen("---\n", &stamp, 1);
        self.ok("index_write", json!({"draft": text}));
    }
}

fn draft(path: &str) -> String {
    let area = if europenny_facts::is_outside(path) {
        "area: papers\n"
    } else {
        ""
    };
    format!(
        "---\npath: \"{path}\"\n{area}read: {{extent: full, deadlines: checked}}\nkind: contract\ntitle: Liability policy\nsummary: The policy and what it costs.\nsubjects: [policy-88]\nfacts:\n  - {{key: yearly_cost, value: 61.20, unit: EUR, level: document}}\ndeadlines:\n  - {{date: 2099-03-01, what: Cancel the policy}}\n---\n"
    )
}

const NET: &str = "not described yet";

#[test]
fn a_document_handed_over_is_named_until_it_is_described() {
    let mut e = env();
    let policy = e.out("policy.pdf", "%PDF policy 88-1\n");
    e.says(&format!("What does this cost me a year? \"{policy}\""));
    let statement = format!("handed over in this chat and {NET}: {policy}");
    for (what, said) in [("digest", e.digest()), ("note", e.note())] {
        assert_eq!(said.lines().last().unwrap(), statement, "{what}: {said}");
    }
    assert_eq!(
        e.count(),
        "chats: 1 handed-over document not described yet (index_todo)"
    );
    assert!(e.todo().contains(&policy) && e.todo().contains("chat s1"));
    let v: Value = serde_json::from_str(&e.ok("index_todo", json!({"format": "json"}))).unwrap();
    assert_eq!(v["handed_over"]["files"][0]["path"], json!(policy));
    // An unattended run cannot describe it, and is not told. The path tells
    // it nothing of what the entry holds.
    let d = json!({"draft": draft(&policy), "session": "s1"});
    e.s.profile = ToolProfile::Unattended;
    for said in [e.digest(), e.count(), e.todo()] {
        assert!(!said.contains(NET), "{said}");
    }
    assert!(e.call("index_write", d.clone()).is_error);
    e.s.profile = ToolProfile::Full;

    // Described without a stamp: it lay there unchanged before the person
    // named it. The check only says so, and the file is only read.
    let without = e.call("index_write", json!({"draft": draft(&policy)}));
    assert!(without.is_error && without.text.contains("source_sha256"));
    let c = e.ok("index_check", d.clone());
    assert!(c.contains("stamp taken now"), "{c}");
    assert!(e.digest().contains(NET));
    e.ok("index_write", d);
    assert!(
        std::fs::read_dir(e.data("papers"))
            .unwrap()
            .next()
            .is_none()
    );
    for said in [e.digest(), e.note(), e.count(), e.todo()] {
        assert!(!said.contains(NET), "{said}");
    }
    e.s.profile = ToolProfile::Unattended;
    for (tool, args) in [
        ("files", json!({"path": policy})),
        ("index_stat", json!({"path": policy})),
        (
            "index_check",
            json!({"draft": draft(&policy).replace("61.20", "1")}),
        ),
    ] {
        let said = e.call(tool, args).text;
        assert!(!said.contains("61.2"), "{tool}: {said}");
    }
}

/// What the answers show of a file outside, there, changed and gone.
#[test]
fn a_file_outside_is_shown_like_any_other_and_said_to_be_gone() {
    let mut e = env();
    let policy = e.out("policy.pdf", "%PDF policy 88-1\n");
    e.says(&format!("Keep \"{policy}\" in mind."));
    e.ok(
        "index_write",
        json!({"draft": draft(&policy), "session": "s1"}),
    );
    let answers = |e: &Env| {
        [
            ("search", e.ok("search", json!({"query": "liability"}))),
            ("files", e.ok("files", json!({"folder": "papers"}))),
            ("entry", e.ok("files", json!({"path": policy}))),
            ("subject", e.ok("subject", json!({"subject": "policy-88"}))),
            (
                "deadlines",
                e.ok(
                    "deadlines",
                    json!({"area": "papers", "as_of": "2099-02-01", "within_days": 60}),
                ),
            ),
        ]
    };
    for (what, said) in answers(&e) {
        assert!(said.contains(&policy), "{what}: {said}");
        assert!(!said.contains("gone") && !said.contains("stale"), "{said}");
    }
    std::fs::write(&policy, "%PDF policy 88-2, another one\n").unwrap();
    for (what, said) in answers(&e) {
        assert!(said.contains("stale"), "{what}: {said}");
    }
    std::fs::remove_file(&policy).unwrap();
    for (what, said) in answers(&e) {
        assert!(
            said.contains(&policy) && said.contains("gone"),
            "{what}: {said}"
        );
    }
    let card = e.ok("subject", json!({"subject": "policy-88"}));
    assert!(
        card.contains("61.2") && !card.contains("not shown"),
        "{card}"
    );
    // Moved and handed over again: one entry, at the new place.
    let moved = e.out("kept/policy.pdf", "%PDF policy 88-1\n");
    e.says(&format!("It lies at \"{moved}\" now."));
    let w = e.ok(
        "index_write",
        json!({"draft": draft(&moved), "session": "s1"}),
    );
    assert!(w.contains(&policy), "{w}");
    let files = e.ok("files", json!({"folder": "papers"}));
    assert!(
        files.contains(&moved) && !files.contains(&policy),
        "{files}"
    );
    // A run without the person sees none of it.
    e.s.profile = ToolProfile::Unattended;
    let files = e.ok("files", json!({"folder": "papers"}));
    assert!(!files.contains(&moved), "{files}");
}

#[test]
fn a_document_not_worth_keeping_is_named_again_only_with_other_content() {
    let mut e = env();
    let ad = e.out("ad.pdf", "%PDF buy now\n");
    e.says(&format!("Is \"{ad}\" of any use?"));
    assert!(e.digest().contains(NET));
    let skip = json!({"draft": format!("---\npath: \"{ad}\"\nskip: an advertisement\n---\n")});
    e.ok("index_check", skip.clone());
    assert!(e.digest().contains(NET));
    e.ok("index_write", skip);
    assert!(!e.digest().contains(NET));
    e.says(&format!("And \"{ad}\" again?"));
    assert!(!e.digest().contains(NET) && e.count().is_empty());
    let roots = e.ok("files", json!({}));
    assert!(roots.contains("(no area): 1"), "{roots}");
    // Other content alone is not handed over.
    std::fs::write(&ad, "%PDF the new contract, longer\n").unwrap();
    e.sweep();
    assert!(e.count().is_empty());
    e.says(&format!("Read \"{ad}\"."));
    assert!(e.digest().contains(NET) && e.count().contains(NET));
}

/// A disk that does not answer in time: nothing new is named, and that the
/// list is not whole is said. The next sweep goes on with it.
#[test]
fn what_was_not_compared_is_said() {
    let mut e = env();
    let policy = e.out("policy.pdf", "%PDF policy 88-1\n");
    e.says("Hello.");
    e.wait_with = Some(std::time::Duration::ZERO);
    e.says(&format!("Read \"{policy}\"."));
    let line = "handed over in this chat and 1 not compared (index_todo)";
    assert_eq!(e.digest().lines().last().unwrap(), line);
    let count = "list of handed-over documents incomplete: 1 not compared";
    assert!(e.count().contains(count), "{}", e.count());
    // The list itself names it, and why.
    let todo = e.todo();
    assert!(todo.contains(count) && todo.contains(&policy), "{todo}");
    assert!(todo.contains("chat s1; not compared yet"), "{todo}");
    e.wait_with = None;
    e.sweep();
    assert!(e.digest().contains(&policy));
    // Chats the sweep has not reached yet are said too.
    let mut n = europenny_sessions::Waiting::default();
    assert_eq!(crate::waiting_text(&n, 5), "");
    n.chats_left = 2;
    let said = crate::waiting_text(&n, 5);
    assert!(said.contains("incomplete: 2 chats not read yet"), "{said}");
}

/// At most three paths, then a count.
#[test]
fn many_are_counted() {
    let mut e = env();
    // An entry, so that the overview has something to tell.
    std::fs::write(e.data("papers/notes.md"), "Notes.\n").unwrap();
    e.describe("papers/notes.md");
    let paths: Vec<String> = (1..=5)
        .map(|n| e.out(&format!("letter-{n}.pdf"), &format!("%PDF letter {n}\n")))
        .collect();
    e.says(&format!("Read \"{}\"", paths.join("\" and \"")));
    let said = e.digest();
    let last = said.lines().last().unwrap();
    let named = paths.iter().filter(|p| last.contains(*p)).count();
    assert_eq!(named, 3, "{last}");
    assert!(last.contains("and 2 more (index_todo)"), "{last}");
    let count = "5 handed-over documents not described yet (index_todo)";
    assert!(e.ok("overview", json!({})).contains(count));
    // The start of a chat says nothing of it: it nags for what nobody there
    // can clear.
    let brief = e.ctx_do(|ctx| crate::start_brief(ctx, false)).unwrap();
    assert!(!brief.contains("handed-over"), "{brief}");
}

/// What is told with a message as the person sends it. Nothing is written.
#[test]
fn a_document_is_named_with_the_message_that_hands_it_over() {
    let mut e = env();
    e.says("Hello.");
    let policy = e.out("my policy.pdf", "%PDF policy 88-1\n");
    let letters = "in/letter-1.pdf in/letter-2.pdf in/letter-3.pdf in/letter-4.pdf";
    let all: Vec<String> = letters.split(' ').map(|n| e.out(n, "%PDF\n")).collect();
    let files = || {
        let mut out = Vec::new();
        let mut left = vec![e.tmp.path().to_path_buf()];
        while let Some(d) = left.pop() {
            for f in std::fs::read_dir(d).unwrap() {
                let p = f.unwrap().path();
                left.extend(p.is_dir().then(|| p.clone()));
                out.push((std::fs::metadata(&p).unwrap().modified().unwrap(), p));
            }
        }
        out.sort();
        out
    };
    let before = files();
    assert_eq!(
        e.sent(&policy),
        format!(
            "europenny: handed over in this message, with no entry under this path: {policy}. Once read, it goes in this turn, before you answer, also when the question is about something else: index_guide, a formal paper intake_guide. Not if it is filed already (the check says so) or only input for a job (to convert, say)."
        )
    );
    // By a path below the folder the chat works in; many are counted.
    let said = e.sent_in("root/p/s1.jsonl", letters);
    let three = format!(": {} and 1 more. Once", all[..3].join(", "));
    assert!(said.contains(&three), "{said}");
    assert!(files() == before, "something was written");
}

/// What a message names and needs nothing: it is told nothing of it.
#[test]
fn a_message_is_told_nothing_of_what_needs_no_entry() {
    let mut e = env();
    let policy = e.out("policy.pdf", "%PDF policy 88-1\n");
    e.says(&format!("What does \"{policy}\" say?"));
    assert!(e.sent(&policy).contains(&policy));
    let elsewhere = e.sent_in("other/p/s1.jsonl", &format!("Read \"{policy}\"."));
    assert_eq!(elsewhere, "", "a chat europenny does not read");
    let run = e.sent_with("root/p/s1.jsonl", &format!("Read \"{policy}\"."), "sdk-cli");
    assert_eq!(run, "", "a chat a program runs");
    // No document, a repository, the inbox, the papers' folder, not there.
    std::fs::create_dir_all(e.tmp.path().join("out/repo/.git")).unwrap();
    let own = |rel: &str| {
        std::fs::create_dir_all(e.data(rel).parent().unwrap()).unwrap();
        std::fs::write(e.data(rel), "Text.\n").unwrap();
        e.data(rel).to_string_lossy().replace('\\', "/")
    };
    for p in [
        e.out("shot.png", "png"),
        e.out("repo/README.md", "# A tool\n"),
        own(&format!("{}/scan.pdf", e.s.inbox_dir)),
        own(&format!("papers/{}/2026-10-01-policy.pdf", e.s.sheets_dir)),
        policy.replace("policy", "gone"),
    ] {
        assert_eq!(e.sent(&p), "", "{p}");
    }
    // Described, also when it changed since.
    let offer = own("papers/offer.txt");
    assert!(e.sent(&offer).contains(&offer));
    e.describe("papers/offer.txt");
    assert_eq!(e.sent(&offer), "");
    e.ok(
        "index_write",
        json!({"draft": draft(&policy), "session": "s1"}),
    );
    assert_eq!(e.sent(&policy), "");
    std::fs::write(&policy, "%PDF policy 88-2, another\n").unwrap();
    assert_eq!(e.sent(&policy), "");
    // Not worth keeping: only while it is the same.
    let flyer = e.out("flyer.pdf", "%PDF a flyer\n");
    let skip = format!("---\npath: \"{flyer}\"\nskip: an advert\n---\n");
    e.ok("index_write", json!({"draft": skip}));
    let later = |p: &str| {
        let f = std::fs::File::options().write(true).open(p).unwrap();
        let at = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        f.set_modified(at).unwrap();
    };
    later(&flyer);
    assert_eq!(e.sent(&flyer), "");
    std::fs::write(&flyer, "%PDF the new flyer\n").unwrap();
    assert!(e.sent(&flyer).contains(&flyer));
    // Imported or filed: no entry tells, but it is kept in mind.
    let table = e.out("bank.csv", "a;b\n1;2\n");
    assert!(e.sent(&table).contains(&table));
    crate::described(&e.s.data_dir, &table, true);
    assert_eq!(e.sent(&table), "");
    later(&table);
    assert!(e.sent(&table).contains(&table));
}

/// A paper filed before is handed over from its old place: the check says
/// that it is filed, and it waits no longer.
#[test]
fn a_filed_paper_goes_off_the_list_when_it_is_checked() {
    let mut e = env();
    let text = "%PDF policy 88-1\n";
    let paths = ["a.pdf", "b.pdf"].map(|n| e.out(n, text));
    e.says(&format!("Compare \"{}\" and \"{}\".", paths[0], paths[1]));
    assert!(e.digest().contains(&paths[0]) && e.sent(&paths[1]).contains(&paths[1]));
    let id = "2026-10-01-insurer-policy";
    let sheets = format!("papers/{}", e.s.sheets_dir);
    std::fs::create_dir_all(e.data(&sheets)).unwrap();
    std::fs::write(e.data(&format!("{sheets}/{id}.pdf")), text).unwrap();
    let sha = europenny_facts::sha256_hex(text.as_bytes());
    let sheet = format!(
        "---\nid: {id}\ntitle: Policy\nvault: papers\ntype: policy\nsubject: policy-88\ncounterparty: Insurer\ndoc_date: 2026-10-01\nsource: x\nread: {{extent: full, deadlines: checked}}\nstatus: open\nreviewed: false\noriginals:\n  - {{file: {sheets}/{id}.pdf, sha256: {sha}}}\n---\n"
    );
    std::fs::write(e.data(&format!("{sheets}/{id}.md")), sheet).unwrap();
    for (path, tool) in paths.iter().zip(["index_check", "index_write"]) {
        assert!(e.digest().contains(path) && e.sent(path).contains(path));
        let said = e.call(tool, json!({"draft": draft(path)})).text;
        let filed = format!("filed already as {id}; nothing to do");
        assert!(said.contains(&filed), "{tool}: {said}");
        assert!(!e.digest().contains(&format!("{NET}: {path}")), "{tool}");
        assert_eq!(e.sent(path), "", "{tool}");
    }
    assert!(!e.digest().contains(NET));
}

/// Nothing handed over, or nothing that is knowledge: no line anywhere.
#[test]
fn a_chat_without_documents_gets_no_line() {
    let mut e = env();
    let shot = e.out("screen.png", "png");
    let code = e.out("tool.rs", "fn main() {}\n");
    std::fs::create_dir_all(e.tmp.path().join("out/repo/.git")).unwrap();
    let readme = e.out("repo/README.md", "# A tool\n");
    let empty = e.out("empty.pdf", "");
    let gone = e.out("gone.pdf", "%PDF\n");
    std::fs::remove_file(&gone).unwrap();
    e.says("How are you?");
    e.says(&format!(
        "See \"{shot}\", \"{code}\", \"{readme}\", \"{empty}\" and \"{gone}\""
    ));
    let all = [
        e.digest(),
        e.note(),
        e.count(),
        e.todo(),
        e.ok("overview", json!({})),
    ];
    for said in &all {
        assert!(
            !said.contains(NET) && !said.contains("handed over"),
            "{said}"
        );
    }
    let v = e.ok("session_digest", json!({"session": "s1", "format": "json"}));
    assert!(!v.contains("handed"), "{v}");
}

/// What the chat itself read or wrote is not handed over.
#[test]
fn a_file_the_chat_chose_itself_is_not_named() {
    let mut e = env();
    let read = e.out("manual.pdf", "%PDF manual\n");
    e.lines.push(
        json!({"type": "assistant", "timestamp": Utc::now().to_rfc3339(),
            "message": {"role": "assistant", "content": [{"type": "tool_use", "name": "Read",
                "input": {"file_path": read}}]}})
        .to_string(),
    );
    e.says("Go on.");
    assert!(!e.digest().contains(NET) && e.count().is_empty());
}

/// Changed after the person named it: what the chat read is not proven, so
/// the present rule stays. That the chat read it is no proof either.
#[test]
fn a_file_changed_since_it_was_handed_over_needs_a_stamp() {
    let mut e = env();
    let policy = e.out("policy.pdf", "%PDF policy 88-1\n");
    e.says(&format!("Read \"{policy}\""));
    let d = json!({"draft": draft(&policy), "session": "s1"});
    let f = std::fs::File::options().write(true).open(&policy).unwrap();
    f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(60))
        .unwrap();
    drop(f);
    let r = e.call("index_write", d);
    assert!(r.is_error && r.text.contains("source_sha256"), "{}", r.text);
    // A chat that is not known proves nothing.
    let other = json!({"draft": draft(&policy), "session": "s2"});
    let c = e.ok("index_check", other);
    assert!(c.contains("no stamp could be taken"), "{c}");
}

#[test]
fn an_entry_of_the_folder_does_not_describe_a_file_of_it() {
    let mut e = env();
    std::fs::write(e.data("papers/offer.txt"), "An offer.\n").unwrap();
    e.describe("papers/");
    let offer = e.data("papers/offer.txt");
    let offer = offer.to_string_lossy().replace('\\', "/");
    e.says(&format!("What of \"{offer}\"?"));
    assert!(e.digest().contains(&offer));
    let work = || -> Value {
        serde_json::from_str(&e.ok("recent_work", json!({"format": "json"}))).unwrap()
    };
    let known = |v: Value| v["places"][0]["files"][0]["indexed"].clone();
    assert_eq!(known(work()), json!(false));
    e.describe("papers/offer.txt");
    assert!(!e.digest().contains(NET));
    assert_eq!(known(work()), json!(true));
}
