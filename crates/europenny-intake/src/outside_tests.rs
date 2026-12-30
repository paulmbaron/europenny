//! Entries of files outside the data folder, the stamp taken afterwards and
//! what is described already. Every path lies in a temporary folder of the
//! test.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, Utc};
use europenny_facts::{Config, IndexBase, OUTSIDE_DIR, Unchecked};

use crate::config::IntakeConfig;
use crate::drop::SystemDirs;
use crate::held::{HeldCheck, Standing};
use crate::index_scope::{EntryChecker, EntryState, TodoOptions, index_todo};
use crate::index_write::{
    HadSince, check_entry, check_entry_seen, index_stat, prune_index, write_entry, write_entry_seen,
};
use crate::outside::{TakenFor, locate_for, path_refusal};
use crate::testutil::{copy_tree, dir_link, fixtures, tree_digest_all};

/// A temporary folder with a data folder `data` and a folder `out` beside it.
struct Env {
    tmp: tempfile::TempDir,
    cfg: IntakeConfig,
}

const POLICY: &str = "Policy 88-1, liability, 61.20 EUR a year, from 2027-01-01.\n";

/// Like [`crate::testutil::tempdir`], with a name that is not hidden: a file
/// in a hidden folder is never described.
fn tempdir() -> tempfile::TempDir {
    let base = std::fs::canonicalize(std::env::temp_dir()).unwrap();
    let base = PathBuf::from(crate::safety::shown(&base));
    let mut b = tempfile::Builder::new();
    b.prefix("given").tempdir_in(base).unwrap()
}

fn env() -> Env {
    let tmp = tempdir();
    let data = tmp.path().join("data");
    copy_tree(&fixtures().join("data"), &data);
    copy_tree(&fixtures().join("intake/eingang"), &data.join("eingang"));
    std::fs::create_dir(tmp.path().join("out")).unwrap();
    let cfg = IntakeConfig::new(&data)
        .with_system_dirs(SystemDirs::none())
        .with_facts(Config::default().with_outside(true))
        .with_person_present(true);
    Env { tmp, cfg }
}

impl Env {
    fn data(&self, rel: &str) -> PathBuf {
        self.tmp.path().join("data").join(rel)
    }

    /// A file outside the data folder and its path as a draft gives it.
    fn out(&self, name: &str, text: &str) -> String {
        let p = self.tmp.path().join("out").join(name);
        std::fs::write(&p, text).unwrap();
        text_of(&p)
    }

    fn index(&self) -> IndexBase {
        IndexBase::load(&self.cfg.data_dir, &self.cfg.facts).unwrap()
    }

    /// The outside entries: path and state.
    fn states(&self) -> Vec<(String, EntryState)> {
        let (index, check) = (self.index(), EntryChecker::new(&self.cfg).unwrap());
        let outside = index.entries().iter().filter(|e| e.is_outside());
        outside
            .map(|e| (e.path.clone(), check.state(&index, e)))
            .collect()
    }

    fn write(&self, path: &str) -> String {
        let w = write_entry(&self.cfg, &draft(path, Some(&stamp(self, path)))).unwrap();
        w.render_text()
    }
}

fn text_of(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

fn draft(path: &str, stamp: Option<&str>) -> String {
    format!(
        "---\npath: \"{path}\"\narea: auto\n{}read: {{extent: full, deadlines: checked}}\nkind: contract\ntitle: Liability policy\nsummary: The policy and what it costs.\nsubjects: [policy-88-1]\nfacts:\n  - {{key: yearly_premium, value: 61.20, unit: EUR, level: document}}\n---\n",
        stamp.map_or(String::new(), |s| format!("source_sha256: {s}\n"))
    )
}

fn stamp(e: &Env, path: &str) -> String {
    index_stat(&e.cfg, path).unwrap().source_sha256
}

fn errors(e: &Env, text: &str) -> String {
    check_entry(&e.cfg, text).unwrap().blocking().join("; ")
}

fn skip(path: &str, why: &str) -> String {
    format!("---\npath: \"{path}\"\nskip: {why}\n---\n")
}

#[test]
fn a_file_outside_is_described_where_it_lies() {
    let e = env();
    let path = e.out("Policy 88-1.txt", POLICY);
    let text = draft(&path, Some(&stamp(&e, &path)));
    let before = tree_digest_all(e.tmp.path());
    let c = check_entry(&e.cfg, &text).unwrap();
    assert!(
        c.can_write() && c.warnings().is_empty(),
        "{}",
        c.render_text()
    );
    assert!(tree_digest_all(e.tmp.path()) == before);
    let w = write_entry(&e.cfg, &text).unwrap();
    assert!(w.location.starts_with(OUTSIDE_DIR), "{}", w.location);
    // One entry file is new, apart from the index; nothing is copied.
    let new: Vec<String> = tree_digest_all(e.tmp.path())
        .into_iter()
        .filter(|x| before.get(&x.0) != Some(&x.1) && !x.0.ends_with('/'))
        .map(|(k, _)| k)
        .collect();
    let own = |k: &String| !k.contains("journal") && !k.contains("lock") && !k.contains("holder");
    let new: Vec<&String> = new.iter().filter(|k| own(k)).collect();
    assert_eq!(new, [&format!("data/{}", w.location)]);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), POLICY);
    let index = e.index();
    let entry = index.get(&path).unwrap();
    assert_eq!((entry.root(), entry.facts.len()), ("auto", 1));
    assert_eq!(e.states(), [(path.clone(), EntryState::Unchanged)]);
    // An update names the entry's revision, as anywhere.
    assert!(!errors(&e, &text).contains("entry_revision"), "sent twice");
    let more = text.replace("61.20", "70.00");
    assert!(errors(&e, &more).contains("entry_revision"));
    let rev = format!("entry_revision: {}\nread:", w.entry_revision);
    write_entry(&e.cfg, &more.replacen("read:", &rev, 1)).unwrap();
}

#[test]
fn its_state_is_changed_gone_or_its_drive_is_away() {
    let e = env();
    let path = e.out("policy.txt", POLICY);
    e.write(&path);
    let todo = |e: &Env| index_todo(&e.cfg, &TodoOptions::default()).unwrap();
    assert!(todo(&e).outside_changed.is_empty());
    std::fs::write(&path, "another text\n").unwrap();
    assert_eq!(e.states()[0].1, EntryState::Changed);
    let t = todo(&e);
    assert_eq!(t.outside_changed, std::slice::from_ref(&path));
    assert!(t.render_text().contains(&path), "{}", t.render_text());
    // Coverage counts the data folder only.
    let alone = e.cfg.clone().with_facts(Config::default());
    let base = index_todo(&alone, &TodoOptions::default()).unwrap();
    assert_eq!((t.total, &t.orphans), (base.total, &base.orphans));
    assert!(base.outside_changed.is_empty());
    std::fs::remove_file(&path).unwrap();
    assert_eq!(e.states(), [(path.clone(), EntryState::Gone)]);
    // Gone is no orphan to clear away: the entry stays.
    let p = prune_index(&e.cfg).unwrap();
    assert!(p.orphans.iter().all(|o| o.path != path));
    // A drive that is not there says nothing of the file.
    if cfg!(windows)
        && let Some(d) = ('D'..='Z').find(|d| std::fs::metadata(format!("{d}:/")).is_err())
    {
        let at = format!("{d}:/x/policy.txt");
        let text = draft(&at, Some(&"0".repeat(64)));
        let entry = europenny_facts::parse_entry(&text, None, &e.cfg.facts)
            .entry
            .unwrap();
        let state = EntryChecker::new(&e.cfg).unwrap().state(&e.index(), &entry);
        assert_eq!(state, EntryState::Unchecked(Unchecked::NoDrive));
    }
}

/// The entry an answer says is kept, whole.
fn kept(e: &Env, said: &str) -> String {
    let at = said.find("_europenny/replaced/").expect(said);
    let end = said[at..].find(".md").unwrap() + at + 3;
    std::fs::read_to_string(e.data(&said[at..end])).unwrap()
}

fn kept_files(e: &Env) -> usize {
    std::fs::read_dir(e.data("_europenny/replaced")).map_or(0, |d| d.count())
}

fn journal(e: &Env) -> String {
    std::fs::read_to_string(e.data("_europenny/journal.jsonl")).unwrap()
}

/// `draft` as a change of the entry with the revision `rev`.
fn change(draft: &str, rev: &str) -> String {
    draft.replacen("---\n", &format!("---\nentry_revision: {rev}\n"), 1)
}

#[test]
fn a_file_moved_and_handed_over_again_takes_the_place_of_the_old_one() {
    let e = env();
    let old = e.out("policy.txt", POLICY);
    // The same keys and dates as the new entry, and more that it does not say.
    let more = draft(&old, Some(&stamp(&e, &old)))
        .replace("61.20", "58.00")
        .replace("Liability policy", "The old title")
        + "What the person noted.\n";
    let w = write_entry(&e.cfg, &more).unwrap();
    let whole = std::fs::read_to_string(e.data(&w.location)).unwrap();
    // Both are there: only said.
    let new = e.out("policy 2027.txt", POLICY);
    let c = check_entry(&e.cfg, &draft(&new, Some(&stamp(&e, &new)))).unwrap();
    assert!(c.can_write(), "{}", c.render_text());
    let said = c.notes().join("\n");
    assert!(
        said.contains("described already") && said.contains(&old),
        "{said}"
    );
    std::fs::remove_file(&old).unwrap();
    let said = e.write(&new);
    assert!(said.contains(&old) && said.contains("gives way"), "{said}");
    assert_eq!(kept(&e, &said), whole);
    assert_eq!(kept(&e, &journal(&e)), whole);
    assert_eq!(e.states(), [(new.clone(), EntryState::Unchanged)]);
    // Moved into the data folder: the same.
    std::fs::rename(&new, e.data("auto/policy.txt")).unwrap();
    let inside =
        draft("auto/policy.txt", Some(&stamp(&e, "auto/policy.txt"))).replace("area: auto\n", "");
    let w = write_entry(&e.cfg, &inside).unwrap();
    assert!(w.render_text().contains("gives way"), "{}", w.render_text());
    assert!(kept(&e, &w.render_text()).contains("61.20"));
    assert!(e.states().is_empty());
}

#[test]
fn what_is_not_worth_keeping_needs_only_its_path_and_why() {
    let e = env();
    let path = e.out("ad.txt", "Buy now.\n");
    write_entry(&e.cfg, &skip(&path, "an advertisement")).unwrap();
    let index = e.index();
    let entry = index.get(&path).unwrap();
    assert_eq!(entry.skip.as_deref(), Some("an advertisement"));
    assert_eq!(entry.sha256, Some(stamp(&e, &path)));
    // Other content there: said again, or described after all.
    std::fs::write(&path, POLICY).unwrap();
    write_entry(&e.cfg, &skip(&path, "still nothing")).unwrap();
    e.write(&path);
    let index = e.index();
    assert_eq!(index.get(&path).unwrap().skip, None);
    // The same of a file or folder of the data folder.
    std::fs::write(e.data("auto/ad.txt"), "Buy now.\n").unwrap();
    std::fs::create_dir(e.data("auto/ads")).unwrap();
    std::fs::write(e.data("auto/ads/a.txt"), "Buy.\n").unwrap();
    for p in ["auto/ad.txt", "auto/ads/"] {
        let w = write_entry(&e.cfg, &skip(p, "an advertisement")).unwrap();
        // Whole, so that an older version reads it.
        let text = std::fs::read_to_string(e.data(&w.location)).unwrap();
        for field in ["kind: ", "title: ", "summary: ", "source_sha256: "] {
            assert!(text.contains(field), "{text}");
        }
        let index = e.index();
        assert!(index.get(p).unwrap().skip.is_some(), "{p}");
    }
}

/// A described file said not to be worth keeping: as any change of an entry
/// it names the entry's state, and the entry is kept aside whole.
#[test]
fn a_described_file_not_worth_keeping_leaves_its_entry_aside() {
    let mut e = env();
    let path = e.out("policy.txt", POLICY);
    std::fs::write(e.data("auto/policy.txt"), "another text\n").unwrap();
    for p in [path.as_str(), "auto/policy.txt"] {
        let mut text = draft(p, Some(&stamp(&e, p)));
        if p.starts_with("auto") {
            text = text.replace("area: auto\n", "");
        }
        let w = write_entry(&e.cfg, &text).unwrap();
        let whole = std::fs::read_to_string(e.data(&w.location)).unwrap();
        let no = skip(p, "of no use any more");
        assert!(errors(&e, &no).contains("entry_revision"), "{p}");
        let yes = change(&no, &w.entry_revision);
        if p.starts_with("auto") {
            e.cfg = e.cfg.with_person_present(false);
            assert!(errors(&e, &yes).contains("the person"), "{p}");
            e.cfg = e.cfg.with_person_present(true);
        }
        let w = write_entry(&e.cfg, &yes).unwrap();
        assert_eq!(kept(&e, &w.render_text()), whole);
        let text = std::fs::read_to_string(e.data(&w.location)).unwrap();
        assert!(!text.contains("61.20") && !text.contains("entry_revision"));
        assert!(e.index().get(p).unwrap().skip.is_some());
    }
}

/// The entry of a file outside that is gone: the person can have it removed.
#[test]
fn the_entry_of_a_gone_file_can_be_removed() {
    let mut e = env();
    let path = e.out("policy.txt", POLICY);
    let w = write_entry(&e.cfg, &draft(&path, Some(&stamp(&e, &path)))).unwrap();
    let whole = std::fs::read_to_string(e.data(&w.location)).unwrap();
    std::fs::remove_file(&path).unwrap();
    let no = skip(&path, "sold");
    assert!(errors(&e, &no).contains("entry_revision"));
    assert!(errors(&e, &change(&no, "e1-0000")).contains("changed since"));
    let yes = change(&no, &w.entry_revision);
    e.cfg = e.cfg.with_person_present(false);
    assert!(write_entry(&e.cfg, &yes).is_err());
    e.cfg = e.cfg.with_person_present(true);
    let c = check_entry(&e.cfg, &yes).unwrap();
    assert!(c.can_write(), "{}", c.render_text());
    assert_eq!((kept_files(&e), e.states().len()), (0, 1));
    let said = write_entry(&e.cfg, &yes).unwrap().render_text();
    assert_eq!(kept(&e, &said), whole);
    assert_eq!(kept(&e, &journal(&e)), whole);
    assert!(e.states().is_empty());
    // Nothing there any more: a file that is gone is not described.
    assert!(errors(&e, &yes).contains("is not there"));
}

/// Without the person nothing is told of what the entry of a file outside
/// holds, whatever the draft is.
#[test]
fn a_run_without_the_person_learns_nothing_of_an_outside_entry() {
    let mut e = env();
    let path = e.out("policy.txt", POLICY);
    let w = write_entry(&e.cfg, &draft(&path, Some(&stamp(&e, &path)))).unwrap();
    e.cfg = e.cfg.with_person_present(false);
    let other =
        "area: auto\nread: {extent: full, deadlines: checked}\nkind: note\ntitle: T\nsummary: S\n";
    let facts = "subjects: [policy-88-1]\nfacts:\n  - {key: yearly_premium, value: 1, unit: EUR, level: document}\n";
    let drafts = [
        skip(&path, "no"),
        change(&skip(&path, "no"), &w.entry_revision),
        format!("---\npath: \"{path}\"\n{other}{facts}---\n"),
        format!(
            "---\npath: \"{path}\"\nentry_revision: {}\n{facts}---\n",
            w.entry_revision
        ),
        format!("---\npath: \"{path}\"\nnew_document: x\n{other}---\n"),
        format!("---\npath: \"{path}\"\ndrop: [{{key: yearly_premium, why: x}}]\n---\n"),
        format!("---\npath: \"{path}\"\ndrop: [{{key: nothing, why: x}}]\n---\n"),
    ];
    for d in &drafts {
        let c = check_entry(&e.cfg, d).unwrap();
        let said = [
            c.render_text(),
            serde_json::to_string(&c).unwrap(),
            write_entry(&e.cfg, d).unwrap_err().to_string(),
        ];
        for s in &said {
            assert!(s.contains("only in a chat with the person"), "{d}{s}");
            for word in [
                "61.2",
                "Liability",
                "what it costs",
                "entry changed",
                "no entry",
            ] {
                assert!(!s.contains(word), "{word}: {d}{s}");
            }
        }
    }
}

/// Strings only: nothing here is opened.
#[test]
fn which_paths_an_entry_may_describe() {
    let dirs = SystemDirs {
        trees: vec![PathBuf::from("/etc")],
        every_appdata: true,
        hidden_folders: true,
        ..SystemDirs::default()
    };
    let why = |p: &str| path_refusal(p, false, &dirs, TakenFor::Entry);
    for ok in [
        r"C:\Users\anna\Downloads\table.xlsx",
        "C:/Users/anna/Desktop/notes.md",
        "/home/anna/Downloads/page.html",
        "/home/anna/Downloads/statement.csv",
    ] {
        assert_eq!(why(ok), None, "{ok}");
    }
    for (bad, want) in [
        (r"\\server\share\x.md", "network"),
        ("//server/share/x.docx", "network"),
        (r"\\?\C:\x.md", "network"),
        (r"C:\Users\anna\..\ben\x.md", "`..`"),
        (r"C:\Windows\x.md", "system folder"),
        ("/etc/x.md", "system folder"),
        (r"C:\Users\anna\AppData\Local\x.md", "AppData"),
        ("/home/anna/.ssh/notes.md", "hidden"),
        ("/home/anna/.env.md", "hidden"),
        ("/home/anna/id_rsa", "no document"),
        ("/home/anna/wallet.kdbx", "no document"),
        ("/home/anna/tool.exe", "no document"),
        ("/home/anna/settings.json", "no document"),
        ("/home/anna/all.zip", "no document"),
    ] {
        let said = why(bad).unwrap_or_default();
        assert!(said.contains(want), "{bad}: {said}");
    }
    // An original of a sheet stays an image, a PDF or a mail.
    for sheet in ["/home/anna/notes.md", "/home/anna/table.xlsx"] {
        assert!(path_refusal(sheet, false, &dirs, TakenFor::Sheet).is_some());
    }
}

#[test]
fn a_file_that_may_not_be_described_is_refused() {
    let mut e = env();
    let path = e.out("policy.txt", POLICY);
    let s = stamp(&e, &path);
    let before = tree_digest_all(e.tmp.path());
    let refused = |e: &Env, path: &str, why: &str| {
        let text = draft(path, Some(&s));
        let said = errors(e, &text);
        assert!(said.contains(why), "{path}: {said}");
        assert!(write_entry(&e.cfg, &text).is_err());
    };
    refused(&e, &path.replace("policy", "gone"), "is not there");
    let dir = text_of(&e.tmp.path().join("out"));
    refused(&e, &format!("{dir}/../out/policy.txt"), "`..`");
    refused(&e, &path.replace('/', "\\\\"), "forward slashes");
    let own = text_of(&e.data("auto/CAR-LEDGER.md"));
    refused(&e, &own, "its path is `auto/CAR-LEDGER.md`");
    let paper = std::fs::read_dir(e.data("eingang"))
        .unwrap()
        .map(|f| f.unwrap().path())
        .find(|p| p.is_file() && p.extension().is_some_and(|x| x != "md"))
        .unwrap();
    refused(&e, &text_of(&paper), "waits in the inbox");
    if cfg!(windows) {
        refused(&e, &path.replace("policy", "POLICY"), "is spelled");
        // The stamp is asked for as typed and answered as spelled.
        let asked = path.replace('/', "\\").replace("policy", "Policy");
        assert_eq!(index_stat(&e.cfg, &asked).unwrap().path, path);
    }
    let area = draft(&path, Some(&s)).replace("area: auto", "area: nowhere");
    let c = check_entry(&e.cfg, &area).unwrap();
    assert!(c.warnings().join(" ").contains("no area `nowhere`; it has"));
    let link = e.tmp.path().join("link");
    if dir_link(&link, &e.tmp.path().join("out")) {
        refused(&e, &text_of(&link.join("policy.txt")), "link or junction");
        std::fs::remove_dir(&link)
            .or_else(|_| std::fs::remove_file(&link))
            .unwrap();
    }
    // Without the person nothing outside is described or read.
    e.cfg = e.cfg.with_person_present(false);
    refused(&e, &path, "only in a chat with the person");
    assert!(write_entry(&e.cfg, &skip(&path, "an advertisement")).is_err());
    assert!(index_stat(&e.cfg, &path).is_err());
    assert!(tree_digest_all(e.tmp.path()) == before);
}

/// The client may clear its uploads folder: the entry is for a copy.
#[test]
fn an_upload_of_the_client_is_described_as_a_copy() {
    let mut e = env();
    let home = e.tmp.path().join("home");
    let dir = home.join(".claude/uploads/0a1b2c3d-4e5f-6789-abcd-ef0123456789");
    std::fs::create_dir_all(&dir).unwrap();
    e.cfg.system_dirs.profile = Some(home);
    let path = text_of(&dir.join("1f2e3d4c-policy.txt"));
    std::fs::write(&path, POLICY).unwrap();
    let text = draft(&path, Some(&"0".repeat(64)));
    let before = tree_digest_all(e.tmp.path());
    let said = errors(&e, &text);
    assert!(said.contains("Copy it (do not move it)"), "{said}");
    assert!(!said.contains("ask the person"), "{said}");
    assert!(write_entry(&e.cfg, &text).is_err());
    assert!(index_stat(&e.cfg, &path).is_err());
    assert!(tree_digest_all(e.tmp.path()) == before);
}

/// A link among the uploads gets the refusal of a sheet, never the advice to
/// copy what it leads to.
#[test]
fn a_link_among_the_uploads_is_refused() {
    let mut e = env();
    let home = e.tmp.path().join("home");
    let uploads = home.join(".claude/uploads");
    let real = uploads.join("0a1b2c3d-4e5f-6789-abcd-ef0123456789");
    let other = home.join(".claude/projects");
    for dir in [&real, &other] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("x.pdf"), "x").unwrap();
    }
    e.cfg.system_dirs.profile = Some(home);
    e.cfg.system_dirs.hidden_folders = true;
    let refused = |path: PathBuf| {
        for what in [TakenFor::Sheet, TakenFor::Entry] {
            let said = locate_for(&e.cfg, &text_of(&path), what).unwrap_err();
            assert!(!said.contains("uploads folder"), "{said}");
        }
    };
    // A session folder that leads out of the uploads, or to another session.
    for (name, to) in [("1", &other), ("2", &real)] {
        let linked = uploads.join(format!("{name}a1b2c3d-4e5f-6789-abcd-ef0123456789"));
        if dir_link(&linked, to) {
            refused(linked.join("x.pdf"));
        }
    }
    // A link in place of the uploaded file.
    for (name, to) in [
        ("out.pdf", other.join("x.pdf")),
        ("in.pdf", real.join("x.pdf")),
    ] {
        let link = real.join(name);
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(to, &link).is_ok();
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(to, &link).is_ok();
        if made {
            refused(link);
        }
    }
}

/// A stamp taken afterwards counts only when the file was last changed
/// before the chat can have read it.
#[test]
fn the_stamp_is_taken_afterwards_only_where_that_is_proven() {
    let e = env();
    let path = e.out("policy.txt", POLICY);
    let text = draft(&path, None);
    let at = |t: DateTime<Utc>| move |_: &Path| Ok::<_, String>(t);
    let later = at(Utc::now() + Duration::hours(1));
    let earlier = at(Utc::now() - Duration::hours(1));
    let unknown = |_: &Path| Err::<DateTime<Utc>, _>("a forked chat".to_string());
    assert!(errors(&e, &text).contains("no `source_sha256`"));
    let cases: [(HadSince<'_>, &str); 2] = [
        (&earlier, "can have read it since"),
        (&unknown, "a forked chat"),
    ];
    for (seen, why) in cases {
        let c = check_entry_seen(&e.cfg, &text, Some(seen)).unwrap();
        assert!(c.blocking().join(" ").contains("no `source_sha256`"));
        assert!(c.notes().join(" ").contains(why), "{:?}", c.notes());
        assert!(write_entry_seen(&e.cfg, &text, Some(seen)).is_err());
    }
    let c = check_entry_seen(&e.cfg, &text, Some(&later)).unwrap();
    assert!(c.can_write(), "{}", c.render_text());
    assert!(c.render_text().contains("stamp taken now"));
    // A stamp the draft gives is never replaced.
    let wrong = draft(&path, Some(&"0".repeat(64)));
    let c = check_entry_seen(&e.cfg, &wrong, Some(&later)).unwrap();
    assert!(!c.can_write());
    let w = write_entry_seen(&e.cfg, &text, Some(&later)).unwrap();
    let entry = std::fs::read_to_string(e.data(&w.location)).unwrap();
    assert!(entry.contains(&format!("source_sha256: {}", w.sha256)));

    // The same for a file of the data folder; a folder is never stamped so.
    let own = draft("auto/CAR-LEDGER.md", None).replace("area: auto\n", "");
    let named = std::cell::RefCell::new(Vec::new());
    let seen = |p: &Path| {
        named.borrow_mut().push(text_of(p));
        Ok(Utc::now() + Duration::hours(1))
    };
    let c = check_entry_seen(&e.cfg, &own, Some(&seen)).unwrap();
    assert!(c.can_write(), "{}", c.render_text());
    assert_eq!(*named.borrow(), [text_of(&e.data("auto/CAR-LEDGER.md"))]);
    let folder = own.replace("auto/CAR-LEDGER.md", "auto/");
    let c = check_entry_seen(&e.cfg, &folder, Some(&later)).unwrap();
    assert!(c.blocking().join(" ").contains("no `source_sha256`"));
}

fn standing(e: &Env, path: &str) -> Standing {
    let base = e.cfg.load_base().unwrap();
    let c = HeldCheck::new(&e.cfg).unwrap();
    c.with_record(&base, &e.index()).of(path)
}

/// What the entry of its own path says, without the record.
fn alone(e: &Env, path: &str) -> Standing {
    HeldCheck::new(&e.cfg).unwrap().of(path)
}

/// What the person handed over is open until it is described or filed.
#[test]
fn a_document_is_open_until_it_is_described_or_filed() {
    let e = env();
    let path = e.out("policy.txt", POLICY);
    let both = |p: &str| (standing(&e, p), alone(&e, p));
    let (open, done) = (
        (Standing::Open, Standing::Open),
        (Standing::Done, Standing::Done),
    );
    assert_eq!(both(&path), open);
    write_entry(&e.cfg, &skip(&path, "an advertisement")).unwrap();
    assert_eq!(both(&path), done);
    // Touched, it is the same; what was not worth keeping gives way to
    // other content.
    let set = |days: i64| {
        let f = std::fs::File::options().write(true).open(&path).unwrap();
        f.set_modified((Utc::now() - Duration::days(days)).into())
            .unwrap();
    };
    set(1);
    assert_eq!(both(&path), done);
    std::fs::write(&path, "another policy\n").unwrap();
    set(2);
    assert_eq!(both(&path), open);
    // A described one stays described, also when it changed since: that it
    // is stale is said elsewhere.
    e.write(&path);
    std::fs::write(&path, "changed again\n").unwrap();
    assert_eq!(both(&path), done);
    // By its content: a copy of what an entry holds. The hook leaves that to
    // the write.
    let copy = e.out("copy.md", "");
    std::fs::copy(e.data("auto/CAR-LEDGER.md"), &copy).unwrap();
    assert_eq!(both(&copy), open);
    let own = draft("auto/CAR-LEDGER.md", Some(&stamp(&e, "auto/CAR-LEDGER.md")));
    write_entry(&e.cfg, &own.replace("area: auto\n", "")).unwrap();
    assert_eq!(both(&copy), (Standing::Done, Standing::Open));
    assert_eq!(both(&text_of(&e.data("auto/CAR-LEDGER.md"))), done);
}

/// A paper that is filed needs no entry at the place it came from: the check
/// says so before anything else of the draft, also without a stamp. Said not
/// to be worth keeping it may be.
#[test]
fn a_filed_paper_is_refused_an_entry_outside() {
    let e = env();
    let path = e.out("policy.txt", POLICY);
    let id = "2026-03-02-beispiel-leasing-antrag";
    let sheet = e.data(&format!("auto/akten/{id}.md"));
    std::fs::write(e.data("auto/akten/policy.txt"), POLICY).unwrap();
    let text = std::fs::read_to_string(&sheet).unwrap();
    let original = format!(
        "originals:\n  - {{file: auto/akten/policy.txt, sha256: {}}}\nfacts:",
        stamp(&e, &path)
    );
    std::fs::write(&sheet, text.replacen("facts:", &original, 1)).unwrap();
    let before = tree_digest_all(e.tmp.path());
    let said = format!("filed already as {id}; nothing to do");
    for d in [draft(&path, Some(&stamp(&e, &path))), draft(&path, None)] {
        assert_eq!(errors(&e, &d), said);
        let refused = write_entry(&e.cfg, &d).unwrap_err().to_string();
        assert!(refused.contains(&said), "{refused}");
    }
    assert_eq!(tree_digest_all(e.tmp.path()), before);
    write_entry(&e.cfg, &skip(&path, "filed")).unwrap();
    // A copy in the data folder is a file of its own there: only a note.
    std::fs::write(e.data("auto/copy.txt"), POLICY).unwrap();
    let copy = draft("auto/copy.txt", Some(&stamp(&e, "auto/copy.txt")));
    let c = check_entry(&e.cfg, &copy.replace("area: auto\n", "")).unwrap();
    assert!(c.can_write() && c.render_text().contains(id), "{c:?}");
}

/// What is not compared, and why. A file of the size and time of its entry
/// is not read at all.
#[test]
fn what_is_not_compared_says_why() {
    let e = env();
    let path = e.out("ad.txt", "Buy now.\n");
    write_entry(&e.cfg, &skip(&path, "an advertisement")).unwrap();
    let copy = e.out("copy.txt", "Buy now.\n");
    let (base, index) = (e.cfg.load_base().unwrap(), e.index());
    let mut c = HeldCheck::new(&e.cfg).unwrap().with_record(&base, &index);
    c.set_left(5);
    assert_eq!(c.of(&copy), Standing::TooLarge);
    assert_eq!(c.of(&path), Standing::Done);
    if cfg!(windows)
        && let Some(d) = ('D'..='Z').find(|d| std::fs::metadata(format!("{d}:/")).is_err())
    {
        assert_eq!(c.of(&format!("{d}:/x/policy.txt")), Standing::NoDrive);
    }
    let why = [Standing::NoDrive, Standing::TooLarge, Standing::Open].map(Standing::not_compared);
    assert!(why[0].unwrap().contains("drive") && why[1].unwrap().contains("large"));
    assert_eq!(why[2], None);
}

/// Gone, empty, hidden, europenny's own: nothing to name.
#[test]
fn what_no_entry_may_describe_is_not_named() {
    let e = env();
    let hidden = e.tmp.path().join("out/.keys");
    std::fs::create_dir(&hidden).unwrap();
    std::fs::write(hidden.join("a.txt"), "x").unwrap();
    for p in [
        e.tmp.path().join("out/gone.pdf"),
        PathBuf::from(e.out("empty.pdf", "")),
        hidden.join("a.txt"),
        e.data("auto/akten/2026-03-02-beispiel-leasing-antrag.md"),
        e.data("_europenny/OPEN-ITEMS.md"),
    ] {
        let p = text_of(&p);
        assert_eq!(standing(&e, &p), Standing::Done, "{p}");
        assert_eq!(alone(&e, &p), Standing::Done, "{p}");
    }
}
