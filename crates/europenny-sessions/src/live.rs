//! Chats of a client without hooks while they run: which transcript is that
//! of the chat that is calling ([`current_session`]), and what was typed
//! since the archive last took a transcript in, looked for before a lookup
//! is answered ([`Watch`]).

use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use chrono::{DateTime, TimeDelta, Utc};
use europenny_intake::{JournalEntry, JournalLock};
use serde_json::Value;

use crate::client::{Client, list_transcripts};
use crate::error::SessionError;
use crate::queue::{
    SessionsConfig, State, SweepReport, after_learned, closed, list_root, load_locked, read_queue,
    register, sessions_config, stamp_read_from, stat, store_locked, thread_forgotten,
};
use crate::transcript::{Probe, probe};

/// What a session tool takes for the chat that is calling it.
pub const CURRENT: &str = "current";

/// Whether something was written to a chat, `last`, at most `minutes` ago. A
/// time well ahead of the clock is a mistake, not a chat at work. A pure
/// decision.
pub(crate) fn written_within(last: Option<&str>, now: DateTime<Utc>, minutes: i64) -> bool {
    last.and_then(|t| DateTime::parse_from_rfc3339(t).ok())
        .is_some_and(|t| (now - t.to_utc()).abs() <= TimeDelta::minutes(minutes))
}

/// The chat that sent a call, as its client says beside the call, where the
/// model has no hand in it. It only finds the transcript: what the person
/// decided is still proven by the quote in that file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub thread: String,
    /// The turn the call was made in, from clients that name it.
    pub turn: Option<String>,
}

impl Caller {
    /// From the `_meta` of an MCP call. Codex sends `threadId` with every
    /// call since April 2026 (openai/codex, `core/src/mcp_tool_call.rs`)
    /// and the turn in `x-codex-turn-metadata`. `None` without a thread
    /// that has the form of one. A pure decision.
    pub fn from_meta(meta: &serde_json::Map<String, Value>) -> Option<Caller> {
        let id = |v: Option<&Value>| {
            v.and_then(Value::as_str)
                .filter(|s| crate::client::is_uuid(s))
                .map(str::to_string)
        };
        Some(Caller {
            thread: id(meta.get("threadId"))?,
            turn: id(meta
                .get("x-codex-turn-metadata")
                .and_then(|t| t.get("turn_id"))),
        })
    }
}

/// The session id of the chat that is calling: the one transcript of its
/// thread that holds the turn the call was made in. A thread that was set
/// back has a file for each time, and only one goes on. Refused, with what
/// to do, when no file or more than one fits, when the client is left out,
/// and when the person did not start the thread.
pub fn current_session(data_dir: &Path, caller: Option<&Caller>) -> Result<String, SessionError> {
    let no = |why: String| Err(SessionError::refused(why));
    let Some(c) = caller else {
        return no("the client did not say which chat is calling, so \"current\" names none. Claude Code gives the chat its session id at the start: send that. An older Codex gives none: a sweep copies this chat, and a later session notes it from session_queue; never send another chat's id for it".into());
    };
    let cfg = sessions_config(data_dir)?;
    // Any name of the client's form: whether it is closed goes by the client.
    let named = format!("rollout-2026-01-01T00-00-00-{}.jsonl", c.thread);
    if let Some(why) = closed(Ok(&cfg), &named) {
        return no(why);
    }
    let of_thread = |id: &str| {
        id.strip_prefix(c.thread.as_str())
            .is_some_and(|r| r.is_empty() || r.starts_with('_'))
    };
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for root in cfg.all_roots() {
        let Some(l) = list_transcripts(Path::new(&root), &cfg) else {
            continue;
        };
        for (id, path, _) in l.files {
            // A packed file is not one the client is writing to.
            if of_thread(&id)
                && !Client::of(&path.to_string_lossy()).has_hooks()
                && !crate::packed::is_packed(&path)
                && !files.iter().any(|(_, p)| *p == path)
            {
                files.push((id, path));
            }
        }
    }
    let found = files.len();
    if let Some(turn) = &c.turn {
        // Unescaped, so never a message that quotes such a line.
        let marks = ["", " "].map(|gap| format!("\"turn_id\":{gap}\"{turn}\""));
        let marks = marks.each_ref().map(String::as_str);
        files.retain(|(_, p)| scan(p, 0, &marks).is_ok_and(|s| s.first.is_some()));
    }
    let (id, path) = match files.as_slice() {
        [one] => one,
        [] if found == 0 => {
            return no("no transcript of this chat is in the folders europenny reads: it is not written yet, the chat keeps none, or Codex uses another home than the server was given (CODEX_HOME). Try once more; else say that this is not recorded".into());
        }
        [] => {
            return no(
                "the transcript of this chat does not hold this turn yet; call again".into(),
            );
        }
        _ => {
            return no(format!(
                "{} transcripts fit this chat (it was set back), and which one goes on cannot be told; a later session notes it from session_queue",
                files.len()
            ));
        }
    };
    if let Probe::NotThePersons(why) = probe(path, crate::queue::PROBE_BYTES) {
        return no(format!("this chat is never read or noted: {why}"));
    }
    Ok(id.clone())
}

/// What a look through a part of a file found.
struct Scan {
    /// Where the first of the marks starts in a whole line.
    first: Option<u64>,
    /// The end of the last whole line.
    end: u64,
}

/// Look for `marks` in the whole lines of the file from byte `from`, the
/// start of a line. In pieces: no line is held whole.
fn scan(path: &Path, from: u64, marks: &[&str]) -> std::io::Result<Scan> {
    use std::io::Seek as _;
    const PIECE: usize = 256 * 1024;
    let mut out = Scan {
        first: None,
        end: from,
    };
    if europenny_intake::not_local(&std::fs::symlink_metadata(path)?) {
        return Ok(out);
    }
    let mut f = std::fs::File::open(path)?;
    f.seek(std::io::SeekFrom::Start(from))?;
    let find: Vec<_> = marks
        .iter()
        .map(|m| memchr::memmem::Finder::new(m.as_bytes()))
        .collect();
    let keep = marks.iter().map(|m| m.len()).max().unwrap_or(1) - 1;
    let mut buf = vec![0u8; keep + PIECE];
    // `buf[..held]` is the end of the piece before; `at` is where it starts.
    let (mut held, mut at) = (0usize, from);
    let mut hit: Option<u64> = None;
    loop {
        let n = match f.read(&mut buf[held..]) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            n => n?,
        };
        if n == 0 {
            break;
        }
        let have = &buf[..held + n];
        if hit.is_none() {
            hit = find
                .iter()
                .filter_map(|m| m.find(have))
                .min()
                .map(|p| at + p as u64);
        }
        if let Some(p) = memchr::memrchr(b'\n', have) {
            out.end = out.end.max(at + p as u64 + 1);
        }
        if hit.is_some_and(|h| h < out.end) {
            break;
        }
        let len = held + n;
        let next = len.min(keep);
        buf.copy_within(len - next..len, 0);
        at += (len - next) as u64;
        held = next;
    }
    out.first = hit.filter(|h| *h < out.end);
    Ok(out)
}

/// How far a transcript was looked through.
#[derive(Debug, Clone)]
struct Seen {
    stamp: String,
    /// The end of the last whole line looked at; `None` when only the
    /// queue said that the archive has it: then the archive says how far.
    upto: Option<u64>,
}

/// A transcript with something typed that the archive does not have.
#[derive(Debug)]
struct Waiting {
    id: String,
    path: PathBuf,
    modified: Option<String>,
    seen: Seen,
}

/// What became of one waiting transcript.
enum Taken {
    /// The archive has it.
    Yes,
    /// Another write came first, or it could not be read now.
    Later,
    /// There is a reason not to take it, and the queue or the next sweep
    /// says it.
    No,
}

/// Looks, when it is asked to, for words typed in the chats of the clients
/// without hooks since the archive last took them in, and takes them in.
/// Each look lists every folder of those clients: a chat resumed after
/// weeks goes on in the folder of its first day, and may never have been in
/// the queue. A file is opened only when it changed, and read from where
/// the look before ended.
#[derive(Debug, Default)]
pub struct Watch {
    seen: HashMap<PathBuf, Seen>,
    /// Newest first. A look finds again what stays here.
    waiting: Vec<Waiting>,
}

impl Watch {
    /// Look, and take in what is found until `until`, at least one chat.
    /// How many chats hold typed words that are still not in the archive.
    /// A running write is never waited for: then all of them wait.
    pub fn look(
        &mut self,
        data_dir: &Path,
        now: &str,
        until: Instant,
    ) -> Result<usize, SessionError> {
        if !self.typed(data_dir)? {
            return Ok(0);
        }
        match self.take(data_dir, now, until) {
            Err(e) if !e.is_busy() => Err(e),
            _ => Ok(self.waiting.len()),
        }
    }

    /// True when a transcript holds typed words (or takes some back) that
    /// the archive does not have. Writes nothing and takes no lock.
    pub(crate) fn typed(&mut self, data_dir: &Path) -> Result<bool, SessionError> {
        self.waiting.clear();
        let cfg = sessions_config(data_dir)?;
        if !cfg.archive_on() {
            return Ok(false);
        }
        let mut changed = Vec::new();
        for (root, since) in hookless_roots(&cfg) {
            if std::fs::symlink_metadata(&root).is_err() {
                continue;
            }
            for (id, path, st) in list_root(&root, &cfg, &mut SweepReport::default()).files {
                let same = self.seen.get(&path).is_some_and(|s| s.stamp == st.stamp);
                if !same && !Client::of(&path.to_string_lossy()).has_hooks() {
                    changed.push((id, path, st, since.clone()));
                }
            }
        }
        if changed.is_empty() {
            return Ok(false);
        }
        let queue = read_queue(data_dir)?.entries;
        for (id, path, st, since) in changed {
            let settled = match queue.iter().find(|e| e.session_id == id) {
                Some(e) => {
                    let same = Some(st.stamp.as_str());
                    e.archived.as_deref() == same
                        || (e.state == State::Unreadable && e.stamp.as_deref() == same)
                        || e.forgotten.is_some()
                        || matches!(e.state, State::Own | State::Refused)
                }
                None => {
                    thread_forgotten(&queue, &id).is_some()
                        || since
                            .as_deref()
                            .is_some_and(|s| !after_learned(st.modified.as_deref(), s))
                }
            };
            let before = self.seen.get(&path).and_then(|s| s.upto);
            let mut seen = Seen {
                stamp: st.stamp,
                upto: before,
            };
            if settled || crate::packed::is_packed(&path) {
                // Packed after some quiet days: the next sweep takes it.
                self.seen.insert(path, seen);
                continue;
            }
            let reach = || crate::archive::reach_of(data_dir, &id).unwrap_or(0);
            let from = before.unwrap_or_else(reach).min(st.size);
            let marks = Client::of(&path.to_string_lossy()).typed_marks();
            // One that cannot be read now is looked at again.
            let Ok(mut found) = scan(&path, from, marks) else {
                continue;
            };
            // Another server may have been first.
            if let Some(at) = found.first
                && let have = reach()
                && at < have
            {
                match scan(&path, have.min(st.size), marks) {
                    Ok(s) => found = s,
                    Err(_) => continue,
                }
            }
            seen.upto = Some(found.end);
            if found.first.is_some() {
                self.waiting.push(Waiting {
                    id,
                    path,
                    modified: st.modified,
                    seen,
                });
            } else {
                self.seen.insert(path, seen);
            }
        }
        self.waiting.sort_by(|a, b| b.modified.cmp(&a.modified));
        Ok(!self.waiting.is_empty())
    }

    /// Take in what waits, each chat on its own: read without the write
    /// lock, which is held only to put the chats into the queue and to
    /// append their words. Only a chat the archive took in is passed over.
    pub(crate) fn take(
        &mut self,
        data_dir: &Path,
        now: &str,
        until: Instant,
    ) -> Result<(), SessionError> {
        let registered = self.register(data_dir, now)?;
        let (mut chats, mut messages) = (0, 0);
        for (i, w) in std::mem::take(&mut self.waiting).into_iter().enumerate() {
            let taken = if !registered.contains(&w.id) {
                Taken::No
            } else if i > 0 && Instant::now() >= until {
                Taken::Later
            } else {
                match crate::archive::archive_one(data_dir, &w.id, now, &mut || {}, None) {
                    Ok(Some((step, _))) if !step.undecided => {
                        chats += usize::from(step.lines > 0);
                        messages += step.messages;
                        Taken::Yes
                    }
                    Ok(Some(_)) => Taken::Later,
                    Ok(None) | Err(SessionError::Unreadable { .. }) => Taken::No,
                    Err(_) => Taken::Later,
                }
            };
            match taken {
                Taken::Yes => {
                    self.seen.insert(w.path, w.seen);
                }
                Taken::Later => self.waiting.push(w),
                Taken::No => {}
            }
        }
        if chats > 0
            && let Ok(lock) = JournalLock::try_acquire(data_dir)
        {
            let _ = lock.note(
                &JournalEntry::new("session_archive", "ok")
                    .path(crate::archive::RAW_FOLDER, "")
                    .detail(format!(
                        "{chats} sessions archived before a lookup, {messages} typed messages"
                    )),
            );
        }
        Ok(())
    }

    /// Put the waiting chats into the queue as they are now, as a sweep
    /// does: those that are to be read.
    fn register(&self, data_dir: &Path, now: &str) -> Result<HashSet<String>, SessionError> {
        let mut looked = Vec::new();
        for w in &self.waiting {
            if let Some(st) = stat(&w.path) {
                looked.push((w, st, probe(&w.path, crate::queue::PROBE_BYTES)));
            }
        }
        let lock = JournalLock::try_acquire(data_dir)?;
        let cfg = sessions_config(data_dir)?;
        let mut l = load_locked(&lock)?;
        let mut out = HashSet::new();
        for (w, st, probed) in looked {
            let shown = w.path.to_string_lossy();
            if closed(Ok(&cfg), &shown).is_some() {
                continue;
            }
            let entries = &mut l.queue.entries;
            register(entries, &w.id, &shown, None, Some(&st), now, "sweep");
            let Some(e) = entries.iter_mut().find(|e| e.session_id == w.id) else {
                continue;
            };
            if stamp_read_from(e, Ok(&cfg)).is_err() {
                continue;
            }
            match probed {
                // What lies beyond a noted part is for the next sweep.
                Probe::Readable | Probe::Undecided => {}
                Probe::Unreadable(why) => {
                    e.state = State::Unreadable;
                    e.reason = Some(why);
                }
                Probe::NotThePersons(why) => {
                    e.state = State::Own;
                    e.reason = Some(why);
                }
            }
            out.insert(w.id.clone());
        }
        store_locked(&lock, &l)?;
        Ok(out)
    }
}

/// The folders to look through: those of the clients found without hooks,
/// and any the person configured.
fn hookless_roots(cfg: &SessionsConfig) -> Vec<(String, Option<String>)> {
    let by_hooks = if cfg.learned { cfg.roots.len() } else { 0 };
    cfg.listed_roots().into_iter().skip(by_hooks).collect()
}
