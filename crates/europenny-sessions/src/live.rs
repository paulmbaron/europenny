//! Chats of a client without hooks while they run: which transcript is that
//! of the chat that is calling ([`current_session`]), and whether something
//! was typed since the archive last took a transcript in ([`Watch`]).

use std::collections::HashMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use europenny_intake::{JournalEntry, JournalLock};
use serde_json::Value;

use crate::client::{Client, ClientHomes, list_transcripts};
use crate::error::SessionError;
use crate::queue::{
    SessionsConfig, State, SweepReport, after_learned, closed, list_root, load_locked, read_queue,
    register, sessions_config, stat, store_locked, sweep_with,
};
use crate::transcript::{Probe, probe};

/// What a session tool takes for the chat that is calling it.
pub const CURRENT: &str = "current";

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
        let mark = format!("\"turn_id\":\"{turn}\"");
        files.retain(|(_, p)| scan(p, 0, &[&mark]).is_ok_and(|s| s.first.is_some()));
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
    upto: u64,
}

/// A transcript with something typed.
#[derive(Debug)]
struct Waiting {
    id: String,
    path: PathBuf,
    seen: Seen,
    /// In the queue at this path and read before: no sweep is needed.
    known: bool,
}

/// Looks for words typed since the archive last took a transcript in, in
/// the chats of the clients without hooks. One look lists their folders; a
/// file is opened only when it changed, and read from where the look before
/// ended. It writes nothing and takes no lock; [`Watch::take`] does.
#[derive(Debug, Default)]
pub struct Watch {
    seen: HashMap<PathBuf, Seen>,
    /// With something typed: passed over once it was taken in.
    waiting: Vec<Waiting>,
}

impl Watch {
    /// True when a transcript holds typed words (or takes some back) that
    /// the archive does not have.
    pub fn typed(&mut self, data_dir: &Path) -> Result<bool, SessionError> {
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
            let known = queue.iter().find(|e| e.session_id == id);
            let settled = match known {
                Some(e) => {
                    e.archived.as_deref() == Some(st.stamp.as_str())
                        || e.forgotten.is_some()
                        || matches!(e.state, State::Own | State::Refused)
                }
                None => since
                    .as_deref()
                    .is_some_and(|s| !after_learned(st.modified.as_deref(), s)),
            };
            let mut seen = Seen {
                stamp: st.stamp,
                upto: st.size,
            };
            if settled || crate::packed::is_packed(&path) {
                // Packed after some quiet days: the next sweep takes it.
                self.seen.insert(path, seen);
                continue;
            }
            let reach = || crate::archive::reach_of(data_dir, &id).unwrap_or(0);
            let mut from = self
                .seen
                .get(&path)
                .map_or_else(reach, |s| s.upto)
                .min(st.size);
            let marks = Client::of(&path.to_string_lossy()).typed_marks();
            let Ok(mut found) = scan(&path, from, marks) else {
                continue;
            };
            // Another server may have been first.
            if let Some(at) = found.first
                && let have = reach()
                && at < have
            {
                from = have.min(st.size);
                match scan(&path, from, marks) {
                    Ok(s) => found = s,
                    Err(_) => continue,
                }
            }
            seen.upto = found.end;
            if found.first.is_some() {
                let known = known.is_some_and(|e| {
                    Path::new(&e.transcript) == path && matches!(e.state, State::New | State::Read)
                });
                self.waiting.push(Waiting {
                    id,
                    path,
                    seen,
                    known,
                });
            } else {
                self.seen.insert(path, seen);
            }
        }
        Ok(!self.waiting.is_empty())
    }

    /// Take in what the last look found. A chat in the queue is read
    /// without the write lock, which is held only to store its new size and
    /// to append its words; with any other chat one ordinary sweep runs.
    /// When another write runs, or a chat grew meanwhile, it stays due and
    /// the next look finds it again; what there was a reason not to take is
    /// passed over until something is typed again.
    pub fn take(
        &mut self,
        data_dir: &Path,
        homes: &ClientHomes,
        now: &str,
    ) -> Result<(), SessionError> {
        let done = if self.waiting.iter().all(|w| w.known) {
            self.take_known(data_dir, now)
        } else {
            sweep_with(data_dir, now, false, homes, &mut || {}).map(|r| r.archive.remaining == 0)
        };
        if !matches!(&done, Ok(false)) && !done.as_ref().is_err_and(SessionError::is_busy) {
            self.swept();
        }
        done.map(|_| ())
    }

    /// False when a chat moved meanwhile.
    fn take_known(&self, data_dir: &Path, now: &str) -> Result<bool, SessionError> {
        let lock = JournalLock::acquire(data_dir)?;
        let mut l = load_locked(&lock)?;
        for w in &self.waiting {
            if let Some(st) = stat(&w.path) {
                let shown = w.path.to_string_lossy();
                let all = &mut l.queue.entries;
                register(all, &w.id, &shown, None, Some(&st), now, "sweep");
            }
        }
        store_locked(&lock, &l)?;
        drop(lock);
        let (mut all, mut chats, mut messages) = (true, 0, 0);
        for w in &self.waiting {
            if let Some((step, _)) =
                crate::archive::archive_one(data_dir, &w.id, now, &mut || {}, None)?
            {
                all &= !step.undecided;
                chats += usize::from(step.lines > 0);
                messages += step.messages;
            }
        }
        if chats > 0 {
            let _ = JournalLock::acquire(data_dir)?.note(
                &JournalEntry::new("session_archive", "ok")
                    .path(crate::archive::RAW_FOLDER, "")
                    .detail(format!(
                        "{chats} sessions archived while they run, {messages} typed messages"
                    )),
            );
        }
        Ok(all)
    }

    /// What waited was taken in: it is passed over. What was typed since
    /// the look lies behind it and is found by the next one.
    fn swept(&mut self) {
        self.seen
            .extend(self.waiting.drain(..).map(|w| (w.path, w.seen)));
    }
}

/// The folders to look through: those of the clients found without hooks,
/// and any the person configured.
fn hookless_roots(cfg: &SessionsConfig) -> Vec<(String, Option<String>)> {
    let by_hooks = if cfg.learned { cfg.roots.len() } else { 0 };
    cfg.listed_roots().into_iter().skip(by_hooks).collect()
}
