//! What the person hands over in a chat: the documents that wait to be
//! described or filed, and since when a chat can have read a file. Both from
//! the turns as `recent_work` has them, so what counts as handed over is the
//! same everywhere: [`Reach::Given`].
//!
//! What waits is a small list in a file of its own. Taking a chat into the
//! archive adds what was handed over in it, from the time this list was begun
//! on and for [`KEPT_DAYS`] days; whether it is described already is decided
//! by the caller, once ([`settle_handed`]); `index_write` and its like take a
//! path off ([`take_off`]). Everything that says what waits only reads it.
//!
//! [`handed_in_prompt`] is the same decision on a message as it is sent: it
//! puts nothing on the list.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::path::Path;

use chrono::{DateTime, TimeDelta, Utc};
use europenny_intake::{JournalLock, Standing};
use serde::{Deserialize, Serialize};

use crate::archive::ChatMessage;
use crate::client::Client;
use crate::digest::read_or_archive;
use crate::disk::key_of;
use crate::error::SessionError;
use crate::kinds::{FileKind, kind_of};
use crate::live::written_within;
use crate::queue::{
    SESSIONS_DIR, State, below_root, closed, entry_from_roots, now_text, queue_view, read_own_file,
    read_queue, sessions_config,
};
use crate::recent::{at_home, normal_path};
use crate::transcript::{Transcript, TypedMessage, segments_of};

/// The list, relative to the data folder.
pub const HANDED_FILE: &str = "_europenny/sessions/handed-over.json";
const HANDED_NAME: &str = "handed-over.json";
/// For how long a document handed over is named.
pub const KEPT_DAYS: i64 = 30;

/// A document the person handed over: they named its path, or put it into a
/// message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handed {
    /// The whole path, in one form ([`normal_path`]).
    pub path: String,
    /// When, the last time.
    pub at: DateTime<Utc>,
    /// The chat it was last handed over in; empty when that is not known.
    pub session: String,
    pub standing: Standing,
}

/// The list as it is stored.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct List {
    /// What was handed over before is not on it: europenny did not keep
    /// this list then.
    since: DateTime<Utc>,
    /// Chats the last sweep left for the next one.
    #[serde(default)]
    chats_left: usize,
    #[serde(default)]
    files: Vec<Handed>,
}

fn time(t: &str) -> Option<DateTime<Utc>> {
    Some(DateTime::parse_from_rfc3339(t).ok()?.to_utc())
}

impl List {
    /// From when on something handed over is named.
    fn from(&self, now: DateTime<Utc>) -> DateTime<Utc> {
        self.since.max(now - TimeDelta::days(KEPT_DAYS))
    }

    fn find(&mut self, path: &str) -> Option<&mut Handed> {
        let key = key_of(path);
        self.files.iter_mut().find(|i| key_of(&i.path) == key)
    }

    /// Put `h` on the list, or note that it was handed over again.
    fn add(&mut self, h: Handed) {
        match self.find(&h.path) {
            Some(i) if i.at >= h.at => {}
            Some(i) => *i = h,
            None => self.files.push(h),
        }
    }
}

/// The stored list, `None` before the first one. One that does not read is
/// begun anew.
fn read_list(data: &Path) -> Result<Option<List>, SessionError> {
    let text = read_own_file(&data.join(HANDED_FILE))?;
    Ok(text.and_then(|t| serde_json::from_str(&t).ok()))
}

/// Change the list under `lock`, one begun at `now` where there is none;
/// written only when it changed.
fn change(
    lock: &JournalLock,
    now: DateTime<Utc>,
    f: impl FnOnce(&mut List),
) -> Result<(), SessionError> {
    let before = read_list(lock.data_dir())?;
    let mut list = before.clone().unwrap_or(List {
        since: now,
        ..List::default()
    });
    f(&mut list);
    let from = list.from(now);
    list.files.retain(|i| i.at >= from);
    if before.as_ref() != Some(&list) {
        let bytes =
            serde_json::to_vec_pretty(&list).map_err(|e| SessionError::refused(e.to_string()))?;
        lock.replace_tool_file(&[SESSIONS_DIR], HANDED_NAME, &bytes)?;
    }
    Ok(())
}

/// The documents the person hands over in `m`, a message of `client`.
/// Pictures are not among them: a photo of a letter cannot be told from a
/// screenshot. Codex marks no paste, so a message there from the length on
/// from which it may be one hands over only the files put into it. `home` is
/// the person's home folder, `~`. A pure decision.
fn documents_in(client: Client, m: &TypedMessage, home: Option<&Path>) -> Vec<String> {
    let own = m.own_text().chars().count();
    let given = if client == Client::Codex && own > client.plain_chars() {
        m.handed.clone()
    } else {
        ChatMessage::of("", m.clone()).given
    };
    let mut out: Vec<String> = Vec::new();
    let whole = |g: &String| normal_path(&at_home(g, home), "");
    for p in given.iter().filter_map(whole) {
        if kind_of(&p) == FileKind::Document && !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// The documents the person hands over in the message `prompt` as they send
/// it in Claude Code, in a chat that works in the folder `cwd`: as
/// [`documents_in`] finds them, of their own words only. A paste may come
/// without a mark, so the length counts as for Codex; a slash command
/// (`/review plan.md`) is no message. A pure decision.
fn in_prompt(prompt: &str, cwd: Option<&str>, home: Option<&Path>) -> Vec<String> {
    let m = TypedMessage {
        segments: segments_of(prompt),
        folders: cwd.map(str::to_string).into_iter().collect(),
        ..TypedMessage::default()
    };
    let words = m.own_text();
    let first = words.split_whitespace().next().unwrap_or_default();
    if first.starts_with('/') && first.matches('/').count() == 1 {
        return Vec::new();
    }
    documents_in(Client::Codex, &m, home)
}

/// The documents handed over in the message a `UserPromptSubmit` hook of
/// Claude Code reports in `input`, with the chat's id: the client runs it
/// when the person sends one, before the assistant sees it. `None` when there
/// is none, and for a chat europenny does not read. Reads the settings and
/// the queue, and those only for a message that names a document; writes
/// nothing and takes no lock.
pub fn handed_in_prompt(data: &Path, input: &[u8]) -> Option<Vec<String>> {
    let v: serde_json::Value = serde_json::from_slice(input).ok()?;
    let text = |k: &str| v.get(k).and_then(serde_json::Value::as_str);
    let prompt = text("prompt").filter(|p| p.contains(['/', '\\']))?;
    let found = in_prompt(prompt, text("cwd"), std::env::home_dir().as_deref());
    if found.is_empty() {
        return None;
    }
    let transcript = text("transcript_path")?;
    let cfg = sessions_config(data).ok()?;
    let read = below_root(transcript, &cfg.all_roots()) && closed(Ok(&cfg), transcript).is_none();
    let queue = read_queue(data).ok().filter(|_| read)?;
    let session = text("session_id")?;
    let never = queue.entries.iter().any(|e| {
        e.session_id == session
            && (matches!(e.state, State::Own | State::Refused) || e.forgotten.is_some())
    });
    (!never).then_some(found)
}

/// When the file at the absolute `path` was taken off the list the last
/// time, or handed over before it was; `None` when it is not known there or
/// waits. Only reads.
pub fn done_since(data: &Path, path: &str) -> Option<DateTime<Utc>> {
    let mut l = read_list(data).ok()??;
    let i = l.find(path)?;
    (i.standing == Standing::Done).then_some(i.at)
}

/// Put what was handed over in the chat `session` on the list, as its
/// messages are taken into the archive; what the person took back goes off.
pub(crate) fn note_handed(
    lock: &JournalLock,
    client: Client,
    session: &str,
    t: &Transcript,
    now: &str,
) -> Result<(), SessionError> {
    let now = time(now).unwrap_or_else(Utc::now);
    let from = read_list(lock.data_dir())?.map_or(now, |l| l.from(now));
    let timed = t.messages.iter().filter_map(|m| {
        let at = m.time.as_deref().and_then(time)?;
        (at >= from).then_some((at, m))
    });
    let home = std::env::home_dir();
    let mut found: Vec<Handed> = Vec::new();
    let mut back: Vec<DateTime<Utc>> = Vec::new();
    for (at, m) in timed {
        if m.taken_back {
            back.push(at);
            continue;
        }
        let given = documents_in(client, m, home.as_deref());
        found.extend(given.into_iter().map(|path| Handed {
            path,
            at,
            session: session.to_string(),
            standing: Standing::New,
        }));
    }
    if found.is_empty() && back.is_empty() {
        return Ok(());
    }
    change(lock, now, |l| {
        l.files
            .retain(|i| i.session != session || !back.contains(&i.at));
        for h in found {
            l.add(h);
        }
    })
}

/// A sweep ended and left `chats_left` chats for the next one: the list
/// begins with the first of them.
pub(crate) fn swept(data: &Path, now: &str, chats_left: usize) -> Result<(), SessionError> {
    if read_list(data)?.is_some_and(|l| l.chats_left == chats_left) {
        return Ok(());
    }
    let lock = JournalLock::acquire(data)?;
    let now = time(now).unwrap_or_else(Utc::now);
    change(&lock, now, |l| l.chats_left = chats_left)
}

/// The documents handed over that wait to be described or filed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Waiting {
    /// Open or not compared, the last handed over first.
    pub files: Vec<Handed>,
    /// Chats not read yet, which may have handed over more.
    #[serde(skip_serializing_if = "is_zero")]
    pub chats_left: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

impl Waiting {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.chats_left == 0
    }
}

/// What waits, in the chat `session` only when one is given. Reads the list
/// and nothing else.
pub fn handed_waiting(
    data: &Path,
    session: Option<&str>,
    now: DateTime<Utc>,
) -> Result<Waiting, SessionError> {
    let Some(l) = read_list(data)? else {
        return Ok(Waiting::default());
    };
    let from = l.from(now);
    let mut files = l.files;
    files.retain(|i| {
        i.at >= from && i.standing != Standing::Done && session.is_none_or(|s| i.session == s)
    });
    files.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.path.cmp(&b.path)));
    Ok(Waiting {
        files,
        chats_left: l.chats_left,
    })
}

/// Note how these stand now, unless one was handed over again meanwhile.
pub fn settle_handed(data: &Path, found: &[Handed]) -> Result<(), SessionError> {
    if found.is_empty() {
        return Ok(());
    }
    let lock = JournalLock::acquire(data)?;
    change(&lock, Utc::now(), |l| {
        for h in found {
            if let Some(i) = l.find(&h.path).filter(|i| i.at == h.at) {
                i.standing = h.standing;
            }
        }
    })
}

/// The file at the absolute `path` was described, filed or imported now: it
/// waits no longer. With `always` that is kept also when it is not on the
/// list, for what no entry of its own tells: the chat it was handed over in
/// comes into the archive later. Else no lock is taken then.
pub fn take_off(data: &Path, path: &str, always: bool) -> Result<(), SessionError> {
    let Some(path) = normal_path(path, "") else {
        return Ok(());
    };
    let waits = |l: &mut List| l.find(&path).is_some_and(|i| i.standing != Standing::Done);
    if !always && !read_list(data)?.as_mut().is_some_and(waits) {
        return Ok(());
    }
    let lock = JournalLock::acquire(data)?;
    let now = Utc::now();
    change(&lock, now, |l| {
        if let Some(i) = l.find(&path) {
            (i.standing, i.at) = (Standing::Done, now);
        } else if always {
            l.files.push(Handed {
                path,
                at: now,
                session: String::new(),
                standing: Standing::Done,
            });
        }
    })
}

/// The person deleted these chats: what they handed over there is forgotten
/// with them.
pub(crate) fn forget_handed(
    lock: &JournalLock,
    sessions: &[&str],
    now: &str,
) -> Result<(), SessionError> {
    if read_list(lock.data_dir())?.is_none() {
        return Ok(());
    }
    change(lock, time(now).unwrap_or_else(Utc::now), |l| {
        l.files.retain(|i| !sessions.contains(&i.session.as_str()));
    })
}

/// Since when a chat can have read each file: since the person handed it
/// over, else since the chat began.
#[derive(Debug, Clone, Default)]
struct Since {
    began: Option<DateTime<Utc>>,
    /// By [`key_of`], the first time; `None` in a message without a time.
    given: HashMap<String, Option<DateTime<Utc>>>,
}

/// A chat whose transcript was last written longer ago than this is not the
/// one that calls a tool now.
const AT_WORK_MINUTES: i64 = 60;

impl Since {
    fn of(client: Client, t: &Transcript) -> Since {
        let home = std::env::home_dir();
        let mut given: HashMap<String, Option<DateTime<Utc>>> = HashMap::new();
        for m in t.messages.iter().filter(|m| !m.taken_back) {
            let at = m.time.as_deref().and_then(time);
            for p in documents_in(client, m, home.as_deref()) {
                let first = given.entry(key_of(&p)).or_insert(at);
                *first = first.zip(at).map(|(a, b)| a.min(b));
            }
        }
        Since {
            began: t.first_time.as_deref().and_then(time),
            given,
        }
    }

    fn of_file(&self, path: &Path) -> Result<DateTime<Utc>, String> {
        let key = normal_path(&path.to_string_lossy(), "").map(|p| key_of(&p));
        let given = key.and_then(|k| self.given.get(&k)).copied();
        given
            .unwrap_or(self.began)
            .ok_or_else(|| "the chat's transcript does not tell the time".to_string())
    }
}

/// Since when the chat `session`, which is at work `now`, can have read a
/// file; its transcript is read once, and only when the first file is asked
/// for. What it read is no proof: a file read twice may have changed between.
/// Refused for a chat that is not at work (what it read is not what the
/// caller read), a forked one and one of which a part is not read: the file
/// may have been handed over there. Reads only.
pub fn had_since(
    data: &Path,
    session: &str,
    now: DateTime<Utc>,
) -> impl Fn(&Path) -> Result<DateTime<Utc>, String> {
    let read = OnceCell::new();
    move |file| {
        let all = read.get_or_init(|| since_of(data, session, now).map_err(|e| e.to_string()));
        all.as_ref().map_err(String::clone)?.of_file(file)
    }
}

fn since_of(data: &Path, session: &str, now: DateTime<Utc>) -> Result<Since, SessionError> {
    let view = queue_view(data)?;
    if let Some(why) = view.closed_why(session) {
        return Err(SessionError::refused(why));
    }
    let found;
    let e = match view.find(session) {
        Some(e) => e,
        None => {
            found = entry_from_roots(data, session, &now_text())?
                .ok_or_else(|| crate::digest::not_registered(session, false))?;
            &found.0
        }
    };
    if matches!(e.state, State::Own | State::Refused) {
        return Err(SessionError::refused("this session is never read"));
    }
    let (t, _, archived, hidden) = read_or_archive(data, e, &[])?;
    let refused = |why: &str| Err(SessionError::refused(why));
    if archived.is_some() || !written_within(t.last_time.as_deref(), now, AT_WORK_MINUTES) {
        return refused("the chat `session` names is not at work now; give the id of this chat");
    }
    if t.forked || t.stats.foreign_session > 0 {
        return refused("this chat was forked from another, where the file may have been read");
    }
    if hidden.count + hidden.untimed > 0 || t.stats.too_long + t.stats.unparsable > 0 {
        return refused("a part of this chat is not read, and may tell more of the file");
    }
    Ok(Since::of(Client::of(&e.transcript), &t))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sweep;

    const BEFORE: &str = "2026-12-20T08:00:00.000Z";
    const START: &str = "2026-12-20T09:00:00.000Z";
    const T1: &str = "2026-12-20T10:00:00.000Z";
    const T2: &str = "2026-12-20T11:00:00.000Z";

    fn at(t: &str) -> DateTime<Utc> {
        time(t).unwrap()
    }

    /// A data folder that reads the chats of one folder.
    struct World {
        _tmp: tempfile::TempDir,
        data: std::path::PathBuf,
        root: std::path::PathBuf,
    }

    impl World {
        fn new() -> World {
            let tmp = tempfile::tempdir().unwrap();
            let data = tmp.path().join("data");
            crate::ensure_data_dir(&data).unwrap();
            let root = tmp.path().join("root");
            std::fs::create_dir_all(root.join("p")).unwrap();
            let shown = root.to_string_lossy().replace('\\', "/");
            std::fs::write(
                data.join("_europenny/europenny.toml"),
                format!("[sessions]\nroots = [\"{shown}\"]\n"),
            )
            .unwrap();
            World {
                _tmp: tmp,
                data,
                root,
            }
        }

        /// The chat `id` with these typed messages; `more` on every line.
        fn put(&self, id: &str, typed: &[(Option<&str>, &str)], more: &serde_json::Value) {
            let mut text = String::new();
            for (t, words) in typed {
                let mut line = serde_json::json!({"type": "user", "isSidechain": false,
                    "origin": {"kind": "human"}, "promptSource": "typed",
                    "message": {"role": "user", "content": words}});
                if let Some(t) = t {
                    line["timestamp"] = (*t).into();
                }
                for (k, v) in more.as_object().unwrap() {
                    line[k] = v.clone();
                }
                text += &format!("{line}\n");
            }
            std::fs::write(self.root.join(format!("p/{id}.jsonl")), text).unwrap();
        }

        fn sweep(&self, now: &str) {
            let r = sweep(&self.data, now, false).unwrap();
            assert_eq!(r.archive.warnings, Vec::<String>::new());
        }

        fn waiting(&self, now: &str) -> Waiting {
            handed_waiting(&self.data, None, at(now)).unwrap()
        }

        fn new_ones(&self, now: &str) -> Vec<(String, String)> {
            let mut files = self.waiting(now).files;
            files.retain(|h| h.standing == Standing::New);
            files.into_iter().map(|h| (h.path, h.session)).collect()
        }

        fn since(&self, session: &str, file: &str, now: &str) -> Result<DateTime<Utc>, String> {
            had_since(&self.data, session, at(now))(Path::new(file))
        }
    }

    fn none() -> serde_json::Value {
        serde_json::json!({})
    }

    fn two(a: (&str, &str), b: (&str, &str)) -> Vec<(String, String)> {
        [a, b].map(|(x, y)| (x.into(), y.into())).to_vec()
    }

    #[test]
    fn the_list_begins_with_the_first_sweep_and_forgets_after_a_month() {
        let w = World::new();
        let old = (Some(BEFORE), "Read \"/w/in/old.pdf\".");
        w.put("s1", &[old], &none());
        w.sweep(START);
        assert_eq!(w.waiting(START), Waiting::default());
        assert!(w.data.join(HANDED_FILE).exists());
        // The same chat goes on, another names one of them later.
        let next = "Read \"/w/in/a.pdf\" and \"/w/in/b.md\", \"/w/shot.png\", /w/src/main.rs.";
        w.put("s1", &[old, (Some(T1), next)], &none());
        w.put("s2", &[(Some(T2), "Again \"/w/in/a.pdf\".")], &none());
        w.sweep(T2);
        let both = two(("/w/in/a.pdf", "s2"), ("/w/in/b.md", "s1"));
        assert_eq!(w.new_ones(T2), both);
        assert_eq!(w.new_ones("2027-01-19T10:30:00Z"), both[..1]);
        assert_eq!(w.waiting("2027-01-20T00:00:00Z"), Waiting::default());
        // Chats a sweep left are said until one leaves none.
        for left in [3, 0] {
            swept(&w.data, T2, left).unwrap();
            assert_eq!(w.waiting(T2).chats_left, left);
        }
        assert_eq!(w.new_ones(T2), both);
        // A list that does not read is begun anew.
        std::fs::write(w.data.join(HANDED_FILE), "x").unwrap();
        assert_eq!(w.waiting(T2), Waiting::default());
    }

    #[test]
    fn what_was_found_stands_until_it_is_handed_over_again() {
        let w = World::new();
        // `settle_handed` and `take_off` read the clock and drop what is older
        // than the list keeps: times just past, not fixed ones.
        let ago = |hours| (Utc::now() - TimeDelta::hours(hours)).to_rfc3339();
        let (start, t1, t2) = (ago(3), ago(2), ago(1));
        let (start, t1, t2) = (start.as_str(), t1.as_str(), t2.as_str());
        w.sweep(start);
        let first = (Some(t1), "Read \"/w/in/a.pdf\" and \"/w/in/b.md\".");
        w.put("s1", &[first], &none());
        w.sweep(t1);
        let stands = |h: &Handed, standing| Handed {
            standing,
            ..h.clone()
        };
        let new = w.waiting(t1).files;
        let open = stands(&new[0], Standing::Open);
        settle_handed(&w.data, std::slice::from_ref(&open)).unwrap();
        // Only what is on the list, and as it was handed over then.
        let other = Handed {
            at: at(t2),
            ..stands(&new[1], Standing::Done)
        };
        settle_handed(&w.data, &[other]).unwrap();
        let now = w.waiting(t1);
        assert_eq!(now.files, [open, new[1].clone()]);
        let of = |s: &str| handed_waiting(&w.data, Some(s), at(t1)).unwrap();
        assert_eq!(of("s1"), now);
        assert_eq!(of("s2"), Waiting::default());
        // Described: off the list, also after the chat went on.
        assert_eq!(done_since(&w.data, "/w/in/a.pdf"), None);
        take_off(&w.data, "/w/in/./a.pdf", false).unwrap();
        take_off(&w.data, "/w/in/none.pdf", false).unwrap();
        take_off(&w.data, "in/a.pdf", true).unwrap();
        w.put("s1", &[first, (Some(t2), "Go on.")], &none());
        w.sweep(t2);
        assert_eq!(w.new_ones(t2).len(), 1);
        assert!(done_since(&w.data, "/w/in/a.pdf").is_some());
        assert_eq!(done_since(&w.data, "/w/in/none.pdf"), None);
        // Imported before its chat comes into the archive.
        take_off(&w.data, "/w/in/c.csv", true).unwrap();
        w.put("s1", &[first, (Some(t2), "Take \"/w/in/c.csv\".")], &none());
        w.sweep(t2);
        assert_eq!(w.new_ones(t2).len(), 1);
        let later = &(Utc::now() + TimeDelta::minutes(1)).to_rfc3339();
        let again = [first, (Some(later), "Now \"/w/in/a.pdf\" again.")];
        w.put("s1", &again, &none());
        w.sweep(later);
        assert_eq!(w.new_ones(later)[0].0, "/w/in/a.pdf");
        // The person deletes the chat.
        crate::forget(&w.data, "s1", later, false).unwrap();
        assert_eq!(w.waiting(later), Waiting::default());
        let list = std::fs::read_to_string(w.data.join(HANDED_FILE)).unwrap();
        assert!(!list.contains("a.pdf"), "{list}");
    }

    /// Strings only.
    #[test]
    fn what_a_message_hands_over_as_it_is_sent() {
        let home = Path::new("/home/ann");
        let long = format!("\"/w/a.pdf\" {}", "word ".repeat(200));
        for (prompt, want) in [
            (
                "What does \"/w/in/my lease.pdf\" say?",
                vec!["/w/in/my lease.pdf"],
            ),
            (
                "~/In/a.pdf and docs/b.md",
                vec!["/home/ann/In/a.pdf", "/w/docs/b.md"],
            ),
            ("/w/a.pdf C:\\In\\b.docx", vec!["/w/a.pdf", "C:/In/b.docx"]),
            (
                "/w/shot.png /w/main.rs https://example.org/a.pdf /w/dir",
                vec![],
            ),
            // Not a message of theirs, or not their words.
            ("/review docs/b.md", vec![]),
            (
                "<ide_opened_file>/w/a.pdf is open</ide_opened_file>\n/review docs/b.md",
                vec![],
            ),
            (
                "<pasted_content id=\"ab12\">/w/a.pdf</pasted_content id=\"ab12\"> See /w/b.pdf",
                vec!["/w/b.pdf"],
            ),
            (
                "<ide_opened_file>/w/a.pdf is open</ide_opened_file> Why?",
                vec![],
            ),
            (
                "<task-notification>\n/w/a.pdf\n</task-notification>",
                vec![],
            ),
            (
                "<ide_selection>/w/a.pdf</ide_selection>See /w/b.pdf",
                vec!["/w/b.pdf"],
            ),
            (
                "<ide_opened_file>x</ide_opened_file>\nLook.\n<pasted_content id=\"ab12\">A </ide_opened_file> /w/a.pdf holds it</pasted_content id=\"ab12\"> See /w/b.pdf",
                vec!["/w/b.pdf"],
            ),
            (&long, vec![]),
        ] {
            assert_eq!(in_prompt(prompt, Some("/w"), Some(home)), want, "{prompt}");
        }
        assert!(in_prompt("docs/b.md ~/c.md", None, None).is_empty());
    }

    #[test]
    fn a_message_of_a_chat_that_is_never_read_hands_nothing_over() {
        let w = World::new();
        let ask = |data: &Path, session: &str, root: &Path| {
            let input = serde_json::json!({"session_id": session, "cwd": "/w",
                "transcript_path": root.join("p/x.jsonl"),
                "hook_event_name": "UserPromptSubmit", "prompt": "Read \"/w/a.pdf\"."});
            handed_in_prompt(data, input.to_string().as_bytes())
        };
        assert_eq!(ask(&w.data, "s1", &w.root), Some(vec!["/w/a.pdf".into()]));
        assert_eq!(ask(&w.data, "s1", &w.data), None);
        assert_eq!(ask(&w.root, "s1", &w.root), None);
        w.put("s1", &[(Some(T1), "Hello.")], &none());
        w.sweep(T1);
        assert!(ask(&w.data, "s1", &w.root).is_some());
        crate::forget(&w.data, "s1", T1, false).unwrap();
        assert_eq!(ask(&w.data, "s1", &w.root), None);
        let off = w.data.join("_europenny/europenny.toml");
        let mut text = std::fs::read_to_string(&off).unwrap();
        text += "leave_out = [\"claude-code\"]\n";
        std::fs::write(&off, text).unwrap();
        assert_eq!(ask(&w.data, "s2", &w.root), None);
        for bad in ["", "[]", "{\"prompt\": 3}"] {
            assert_eq!(handed_in_prompt(&w.data, bad.as_bytes()), None);
        }
    }

    #[test]
    fn a_chat_can_have_read_a_file_since_it_was_handed_over_or_since_it_began() {
        let w = World::new();
        let typed = [
            (Some(START), "Hello."),
            (Some(T1), "Look at \"/w/in/a.pdf\"."),
            (Some(T2), "Again \"/w/in/a.pdf\"."),
        ];
        w.put("s1", &typed, &none());
        assert_eq!(w.since("s1", "/w/in/a.pdf", T2), Ok(at(T1)));
        assert_eq!(w.since("s1", "/w/in/b.pdf", T2), Ok(at(START)));
        // Only a chat at work speaks for itself.
        assert!(w.since("s1", "/w/in/a.pdf", "2026-12-20T12:00:00Z").is_ok());
        let over = w.since("s1", "/w/in/a.pdf", "2026-12-20T12:00:01Z");
        assert!(over.unwrap_err().contains("not at work now"));
        assert!(w.since("s3", "/w/in/a.pdf", T2).is_err());
        // Asked for only: nothing is registered by it.
        assert!(crate::read_queue(&w.data).unwrap().entries.is_empty());
        // A message without a time tells nothing of its files.
        w.put(
            "s2",
            &[typed[0], (None, "Take \"/w/in/a.pdf\"."), typed[2]],
            &none(),
        );
        let untimed = w.since("s2", "/w/in/a.pdf", T2).unwrap_err();
        assert!(untimed.contains("does not tell"), "{untimed}");
    }

    #[test]
    fn a_forked_or_partly_read_chat_proves_nothing() {
        let w = World::new();
        let typed = [(Some(T1), "Look at \"/w/in/a.pdf\".")];
        let from = serde_json::json!({"forkedFrom": {"sessionId": "s0", "messageUuid": "u"}});
        w.put("s1", &typed, &from);
        let e = w.since("s1", "/w/in/a.pdf", T1).unwrap_err();
        assert!(e.contains("forked"), "{e}");
        w.put("s2", &typed, &none());
        assert!(w.since("s2", "/w/in/a.pdf", T1).is_ok());
        let p = w.root.join("p/s2.jsonl");
        let mut text = std::fs::read_to_string(&p).unwrap();
        text.insert_str(0, "{\"type\": \"user\", broken\n");
        std::fs::write(&p, text).unwrap();
        let e = w.since("s2", "/w/in/a.pdf", T1).unwrap_err();
        assert!(e.contains("not read"), "{e}");
    }
}
