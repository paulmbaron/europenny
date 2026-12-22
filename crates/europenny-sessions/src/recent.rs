//! Recent work: which folders, repositories and files the person's chats
//! worked on, when, in which chat, and what the person asked there.
//!
//! A view, no store of its own: it is made from the archive of typed
//! messages (each keeps the files and folders of its turn) and, for a chat
//! that is running or ended after the last sweep, from the end of its
//! transcript, read here within a bound and written nowhere. Paths, times
//! and the person's own words only, never what a file holds; the disk is
//! asked only whether a path exists and where the nearest `.git` is.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use europenny_facts::one_line;
use serde::Serialize;

use crate::agents::{add_agents, newest_agent, stamp_time};
use crate::archive::{
    ArchiveEnd, ArchivedChat, ChatArchive, ChatCache, ChatMessage, Sums, archived_chats_cached,
};
use crate::client::Client;
use crate::disk::{Disk, key_of, parent};
use crate::error::SessionError;
use crate::kinds::{FileKind, folded, is_link, kind_of};
use crate::names::transcript_path_problem;
use crate::pointers::{at_hand, may_reread};
use crate::queue::{
    QueueEntry, QueueView, SHORT_ID, SessionsConfig, State, hide_entry, newest, not_started,
    queue_view, sessions_config, stat, unregistered,
};
use crate::transcript::{
    MAX_TURN_FILES, MAX_TURN_NAMED, MAX_TURN_READ, Touched, Transcript, TranscriptError,
    TranscriptFormat, TypedMessage, read_tail,
};

/// The most bytes read of one chat beyond its archive: its newest part.
pub const LIVE_CHAT_BYTES: u64 = 16 * 1024 * 1024;
/// The most bytes one call reads of all such chats, newest chat first.
pub const LIVE_BYTES: u64 = 64 * 1024 * 1024;
/// The most time one call spends on it.
pub const LIVE_TIME: Duration = Duration::from_secs(2);
/// The most characters shown of what the person asked.
const ASKED_CHARS: usize = 90;
/// Files listed per place; more words find the others.
const PLACE_FILES: usize = 4;

/// The part of a chat read beyond its archive.
#[derive(Debug, Clone)]
pub(crate) struct LiveChat {
    /// What the files looked like when it was read.
    key: (String, Option<SystemTime>, Option<u64>),
    turns: Arc<Vec<ChatMessage>>,
    /// Something between the archive and now was not read.
    partly: bool,
    failed: bool,
}

/// The turns of the chats, and what is not among them.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ChatWork {
    pub turns: Vec<ChatMessage>,
    /// Chats with at least one turn.
    pub chats: usize,
    /// The chats of clients other than Claude Code, by session.
    #[serde(skip)]
    pub clients: BTreeMap<String, Client>,
    /// Chats of which only the newest part was read.
    pub partly: usize,
    /// Changed chats the bound left out.
    pub not_reached: usize,
    /// Older archive files the bound left out.
    pub older: usize,
    /// Chats or archive files that could not be read.
    pub unreadable: usize,
    /// Chats whose transcript went before it was archived.
    pub gone: usize,
    /// Chats registered whose transcript has not appeared.
    pub not_started: usize,
    /// Chats outside the transcript roots.
    pub refused: usize,
    /// Transcripts in the roots no hook or sweep has registered.
    pub unregistered: usize,
    /// Archived before this kept what a chat worked on, the transcript at
    /// hand.
    pub to_reread: usize,
    /// The same, with the transcript gone: only what the file tools wrote.
    pub only_written: usize,
    /// What the turns touched beyond what is kept of them.
    pub sums: Sums,
    /// The archive is on: the next sweep takes in what is left.
    pub archiving: bool,
    /// The client's own folders: the parents of its transcript roots.
    #[serde(skip)]
    pub client: Vec<String>,
    /// The ids of all chats, where `turns` has not all of them.
    #[serde(skip)]
    pub sessions: Vec<String>,
}

impl ChatWork {
    /// What the queue and the archive alone tell.
    fn known(entries: &[QueueEntry], archive: &ChatArchive, archiving: bool) -> ChatWork {
        let mut out = ChatWork {
            chats: archive
                .chats
                .iter()
                .filter(|c| !c.messages.is_empty())
                .count(),
            refused: entries.iter().filter(|e| e.state == State::Refused).count(),
            sessions: archive.chats.iter().map(|c| c.session.clone()).collect(),
            archiving,
            ..ChatWork::default()
        };
        for c in &archive.chats {
            out.sums.add(c.sums);
        }
        let kept: HashSet<&str> = archive
            .chats
            .iter()
            .filter(|c| c.end.as_ref().is_some_and(|x| x.work))
            .map(|c| c.session.as_str())
            .collect();
        for e in entries {
            let client = Client::of(&e.transcript);
            if client != Client::ClaudeCode {
                out.clients.insert(e.session_id.clone(), client);
            }
            if let Some(c) = client_folder(&e.transcript)
                && !out.client.contains(&c)
            {
                out.client.push(c);
            }
            if may_reread(e) && !kept.contains(e.session_id.as_str()) {
                *(if at_hand(e) {
                    &mut out.to_reread
                } else {
                    &mut out.only_written
                }) += 1;
            }
        }
        out
    }

    /// What an answer made from this does not cover, one clause each.
    pub fn not_covered(&self) -> Vec<String> {
        let sweep = |what: &str, then: &str| {
            let then = if self.archiving { then } else { "" };
            format!("{what}{then}")
        };
        [
            (
                self.not_reached,
                sweep("chats not read yet", " (the next sweep takes them)"),
            ),
            (
                self.older,
                "older archive files not read yet (asking again reads on)".into(),
            ),
            (
                self.partly,
                format!(
                    "chats read only in their newest part (at most {} MB each)",
                    LIVE_CHAT_BYTES / (1024 * 1024)
                ),
            ),
            (
                self.to_reread,
                sweep(
                    "earlier chats known only by the files their file tools wrote",
                    " (the next sweeps read them again, newest first)",
                ),
            ),
            (
                self.only_written,
                "chats whose transcript is gone, known only by the files their file tools wrote"
                    .into(),
            ),
            (self.unreadable, "chats that could not be read".into()),
            (self.gone, "chats deleted before they were archived".into()),
            (
                self.not_started,
                "chats registered that have no transcript yet".into(),
            ),
            (
                self.refused,
                "chats outside the transcript roots, never read".into(),
            ),
            (
                self.unregistered,
                "chats not registered yet (the next sweep registers them)".into(),
            ),
            (
                self.sums.files,
                format!("files beyond {MAX_TURN_FILES} written in one turn"),
            ),
            (
                self.sums.named,
                format!("files beyond {MAX_TURN_NAMED} written by one turn's commands"),
            ),
            (
                self.sums.read,
                format!("documents beyond {MAX_TURN_READ} read in one turn"),
            ),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect()
    }
}

/// For `search`: from the archive alone, the turns that touched a path or
/// link with every one of `words` in it, with only those paths. Nothing is
/// read, and only what matches is copied.
pub fn archived_work(archive: &ChatArchive, view: &QueueView, words: &[String]) -> ChatWork {
    let words = asked_for(words);
    let mut out = ChatWork::known(&view.entries, archive, false);
    for c in &archive.chats {
        let hits: HashSet<&str> = c
            .paths
            .iter()
            .filter(|(_, text)| words.iter().all(|w| text.contains(w.as_str())))
            .map(|(p, _)| p.as_str())
            .collect();
        if hits.is_empty() {
            continue;
        }
        let only = |l: &[String]| -> Vec<String> {
            l.iter()
                .filter(|p| hits.contains(p.as_str()))
                .cloned()
                .collect()
        };
        let mut words_of: Option<&ChatMessage> = None;
        for m in &c.messages {
            let said = !m.text.is_empty();
            if m.touched().any(|(p, _, _)| hits.contains(p)) {
                // The words a turn without its own is shown with.
                if let Some(w) = words_of.take_if(|_| !said) {
                    out.turns.push(bare(w));
                }
                out.turns.push(ChatMessage {
                    files: only(&m.files),
                    named: only(&m.named),
                    given: only(&m.given),
                    read: only(&m.read),
                    folders: only(&m.folders),
                    pages: m
                        .pages
                        .iter()
                        .filter(|p| hits.contains(p.url.as_str()))
                        .cloned()
                        .collect(),
                    ..bare(m)
                });
            }
            if said {
                words_of = Some(m);
            }
        }
    }
    out
}

/// A turn without what it touched.
fn bare(m: &ChatMessage) -> ChatMessage {
    ChatMessage {
        session: m.session.clone(),
        position: m.position,
        time: m.time.clone(),
        text: m.text.clone(),
        until: m.until.clone(),
        ..ChatMessage::default()
    }
}

fn asked_for(words: &[String]) -> Vec<String> {
    words.iter().map(|w| folded(w).replace('\\', "/")).collect()
}

/// Read what lies beyond the archive of one chat.
fn read_live(
    e: &QueueEntry,
    cfg: Result<&SessionsConfig, &str>,
    size: u64,
    end: Option<&ArchiveEnd>,
    budget: u64,
    deadline: Instant,
) -> Result<(Vec<ChatMessage>, bool, u64), TranscriptError> {
    let path = Path::new(&e.transcript);
    // From where the archive ends; a shorter file was rewritten.
    let end = end.filter(|x| x.reach <= size);
    let from = end.map_or(0, |x| x.reach);
    let start = from.max(size.saturating_sub(budget.min(LIVE_CHAT_BYTES)));
    let last = end.and_then(|x| x.last.as_ref());
    let known = (
        end.map_or(TranscriptFormat::Origin, |x| x.format),
        last.map_or(0, |m| m.position),
    );
    let mut t = if start < size || from == 0 {
        read_tail(path, start, size, &e.session_id, known, deadline)?
    } else {
        // Only a subagent wrote since.
        Transcript::empty(known.0)
    };
    let mut partly = start > from || Instant::now() >= deadline;
    if start > from {
        // How many were typed in the part not read is not known.
        for m in &mut t.messages {
            m.position = 0;
        }
    }
    // The turn the read began in: the last archived message's, or one
    // whose words were not read.
    let before = std::mem::take(&mut t.before_first);
    if let Some(m) = last.filter(|_| start == from) {
        let mut m = m.clone();
        m.touch(before);
        t.messages.insert(0, m);
    } else if before != Touched::default() {
        let mut m = TypedMessage::unread(t.first_time.clone());
        m.touch(before);
        t.messages.insert(0, m);
    }
    let read = size - start;
    let agents = add_agents(
        &mut t,
        path,
        &e.session_id,
        None,
        budget.saturating_sub(read),
        Some(deadline),
    );
    partly |= t.agents_unread > 0;
    // The chat's boundary holds here as everywhere.
    hide_entry(e, cfg, &mut t).map_err(TranscriptError::Unreadable)?;
    let turns = t
        .messages
        .into_iter()
        .map(|m| ChatMessage::of(&e.session_id, m))
        .collect();
    Ok((turns, partly, read + agents))
}

/// The turns of every chat: the archive read through `cache` (at most
/// `bound` bytes afresh), and beyond it what the transcripts hold now,
/// newest chat first, at most [`LIVE_CHAT_BYTES`] per chat, [`LIVE_BYTES`]
/// in all and [`LIVE_TIME`]. Reads only.
pub fn chat_work(data: &Path, cache: &mut ChatCache, bound: u64) -> Result<ChatWork, SessionError> {
    let archive = archived_chats_cached(data, cache, bound)?;
    chat_work_within(data, cache, archive, LIVE_BYTES, Instant::now() + LIVE_TIME)
}

pub(crate) fn chat_work_within(
    data: &Path,
    cache: &mut ChatCache,
    archive: ChatArchive,
    bytes: u64,
    deadline: Instant,
) -> Result<ChatWork, SessionError> {
    let cfg = sessions_config(data).map_err(|e| e.to_string());
    let cfg = cfg.as_ref().map_err(String::as_str);
    let mut entries = queue_view(data)?.entries;
    let archiving = cfg.is_ok_and(SessionsConfig::archive_on);
    let mut out = ChatWork {
        unreadable: archive.unreadable.len(),
        older: archive.not_searched,
        gone: entries.iter().filter(|e| e.state == State::Gone).count(),
        not_started: entries.iter().filter(|e| not_started(e)).count(),
        unregistered: cfg.map_or(0, |c| unregistered(c, &entries)),
        ..ChatWork::known(&entries, &archive, archiving)
    };
    entries.retain(|e| {
        !matches!(e.state, State::Own | State::Refused)
            && transcript_path_problem(&e.transcript).is_none()
    });
    let archived: HashMap<&str, &ArchivedChat> = archive
        .chats
        .iter()
        .map(|c| (c.session.as_str(), c.as_ref()))
        .collect();
    // What changed since it was archived, as the files are now.
    let mut due = Vec::new();
    for e in entries.iter().filter(|e| e.forgotten.is_none()) {
        let path = Path::new(&e.transcript);
        let Some(st) = stat(path) else { continue };
        let agent = newest_agent(path, &e.session_id);
        let archived = e.archived.as_deref();
        let agent_since = agent > archived.and_then(stamp_time);
        if archived == Some(st.stamp.as_str()) && !(agent.is_some() && agent_since) {
            continue;
        }
        let when = st.modified.clone().unwrap_or_else(|| newest(e).to_string());
        due.push((when, e, st, agent));
    }
    due.sort_by(|a, b| b.0.cmp(&a.0));
    let mut left = bytes;
    let mut live: HashMap<&str, Arc<Vec<ChatMessage>>> = HashMap::new();
    for (_, e, st, agent) in due {
        let id = e.session_id.as_str();
        let end = archived.get(id).and_then(|c| c.end.as_ref());
        let key = (st.stamp.clone(), agent, end.map(|x| x.reach));
        let hit = cache.live.get(id).filter(|c| c.key == key).cloned();
        let chat = match hit {
            Some(c) => c,
            None => {
                if left == 0 || Instant::now() >= deadline {
                    out.not_reached += 1;
                    continue;
                }
                let not_local = std::fs::symlink_metadata(&e.transcript)
                    .is_ok_and(|m| europenny_intake::not_local(&m));
                let read = if not_local {
                    Err(TranscriptError::Unreadable("not on this machine".into()))
                } else {
                    read_live(e, cfg, st.size, end, left, deadline)
                };
                let c = match read {
                    Ok((turns, partly, n)) => {
                        left = left.saturating_sub(n);
                        LiveChat {
                            key,
                            turns: Arc::new(turns),
                            partly,
                            failed: false,
                        }
                    }
                    Err(_) => LiveChat {
                        key,
                        turns: Arc::default(),
                        partly: false,
                        failed: true,
                    },
                };
                // A read the clock cut short is tried again.
                if Instant::now() < deadline {
                    cache.live.insert(id.to_string(), c.clone());
                }
                c
            }
        };
        out.partly += usize::from(chat.partly);
        out.unreadable += usize::from(chat.failed);
        live.insert(id, chat.turns);
    }
    // A turn read now replaces the archive's line of it.
    for c in &archive.chats {
        let now: HashSet<(&str, &str)> = live
            .get(c.session.as_str())
            .into_iter()
            .flat_map(|l| l.iter())
            .filter_map(|m| Some((m.time.as_deref()?, m.text.as_str())))
            .collect();
        let old = |m: &&ChatMessage| {
            m.time
                .as_deref()
                .is_none_or(|t| !now.contains(&(t, m.text.as_str())))
        };
        out.turns.extend(c.messages.iter().filter(old).cloned());
    }
    for l in live.values() {
        out.turns.extend(l.iter().cloned());
    }
    out.sums = Sums::of(&out.turns);
    let chats: HashSet<&str> = out.turns.iter().map(|m| m.session.as_str()).collect();
    out.chats = chats.len();
    Ok(out)
}

// ------------------------------------------------------------------ paths

/// A path in one form: forward slashes, no `.` parts or slash at the end,
/// and Git Bash's `/c/x` as `C:/x` for the letters in `drives`: elsewhere
/// `/w/x` is a folder like any other. A network path keeps its two slashes.
/// `None` for a relative one. A pure decision.
pub fn normal_path(p: &str, drives: &str) -> Option<String> {
    let mut s = one_line(p);
    let b = s.as_bytes();
    let drive = b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
    if drive || s.starts_with("\\\\") {
        s = s.replace('\\', "/");
    }
    let b = s.as_bytes();
    if b.len() >= 2
        && b[0] == b'/'
        && drives.contains(b[1].to_ascii_uppercase() as char)
        && b.get(2).is_none_or(|c| *c == b'/')
    {
        s = format!(
            "{}:/{}",
            s[1..2].to_ascii_uppercase(),
            s.get(3..).unwrap_or("")
        );
    }
    let drive = s.as_bytes().get(1) == Some(&b':') && s.as_bytes().get(2) == Some(&b'/');
    let head = if s.starts_with("//") {
        "//".to_string()
    } else if s.starts_with('/') {
        "/".to_string()
    } else if drive {
        format!("{}:/", s[..1].to_ascii_uppercase())
    } else {
        return None;
    };
    let body = if drive {
        &s[3..]
    } else {
        s.trim_start_matches('/')
    };
    let mut parts: Vec<&str> = Vec::new();
    for x in body.split('/') {
        match x {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            x => parts.push(x),
        }
    }
    Some(format!("{head}{}", parts.join("/")))
}

/// A path below `~` with the home folder of this machine.
fn at_home(p: &str) -> std::borrow::Cow<'_, str> {
    match p.strip_prefix('~').filter(|r| r.starts_with(['/', '\\'])) {
        Some(r) => match std::env::home_dir() {
            Some(h) => format!("{}{r}", h.to_string_lossy()).into(),
            None => p.into(),
        },
        None => p.into(),
    }
}

/// The letters of the drives the chats work on: of the folders and files
/// their client names with one.
fn drives_of(turns: &[ChatMessage]) -> String {
    let mut out = String::new();
    for p in turns.iter().flat_map(|m| m.folders.iter().chain(&m.files)) {
        if let [c, b':', ..] = p.as_bytes()
            && c.is_ascii_alphabetic()
            && !out.contains(c.to_ascii_uppercase() as char)
        {
            out.push(c.to_ascii_uppercase() as char);
        }
    }
    out
}

/// The client's own folder: the one that holds the transcript root
/// (`<client>/projects/<project>/<session>.jsonl`).
fn client_folder(transcript: &str) -> Option<String> {
    let p = normal_path(transcript, "")?;
    if Client::of(transcript) == Client::Codex {
        let mut at = parent(&p)?;
        while !at.ends_with("/sessions") && !at.ends_with("/archived_sessions") {
            at = parent(at)?;
        }
        return parent(at).map(key_of);
    }
    let root = parent(parent(&p)?)?;
    root.ends_with("/projects")
        .then(|| parent(root).map(key_of))
        .flatten()
}

/// The folders whose files are nobody's work: the systems' temporary
/// folders and the client's own.
#[derive(Debug, Clone, Default)]
pub struct Skip {
    folders: Vec<String>,
    /// Also the temporary folder of any Windows user.
    windows_temp: bool,
}

impl Skip {
    /// The temporary folders of this machine and `client`'s folders.
    pub fn here(client: &[String]) -> Skip {
        let temp = std::env::temp_dir().to_string_lossy().into_owned();
        let fixed = [
            "/tmp",
            "/private/tmp",
            "/var/tmp",
            "/var/folders",
            "/private/var/folders",
        ];
        let all = std::iter::once(temp.as_str())
            .chain(fixed)
            .chain(client.iter().map(String::as_str));
        Skip {
            windows_temp: true,
            ..Skip::of(all)
        }
    }

    /// These folders.
    pub fn of<'a>(folders: impl Iterator<Item = &'a str>) -> Skip {
        Skip {
            folders: folders
                .filter_map(|f| normal_path(f, ""))
                .map(|f| key_of(&f))
                .collect(),
            windows_temp: false,
        }
    }

    /// True when a normal path lies in one of them.
    pub fn holds(&self, path: &str) -> bool {
        let k = key_of(path);
        let temp = k.contains("/appdata/local/temp/") || k.ends_with("/appdata/local/temp");
        (self.windows_temp && temp)
            || self.folders.iter().any(|f| {
                k.strip_prefix(f.as_str())
                    .is_some_and(|r| r.is_empty() || r.starts_with('/'))
            })
    }
}

// ------------------------------------------------------------------- view

/// What is asked for.
#[derive(Debug, Clone, Default)]
pub struct RecentRequest {
    /// Every word must be in the path, or in what the person typed in the
    /// turn or, for what the chat made, earlier in the chat; compared folded,
    /// as `search` does.
    pub words: Vec<String>,
    /// Only turns that ended at or after this time (UTC, RFC 3339).
    pub since: Option<String>,
    /// Most places listed.
    pub limit: usize,
    /// Only places whose path holds every word.
    pub by_path_only: bool,
}

/// The newest turn that touched a path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkTouch {
    /// When that turn ended, as far as read.
    pub time: Option<String>,
    pub session: String,
    /// The id as text shows it: its start where no other chat has the same.
    #[serde(skip)]
    pub short: String,
    /// The client the chat was typed in, when not Claude Code.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client: Option<Client>,
    /// The typed message; absent when its number is not known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<usize>,
    /// The start of what the person typed; empty when no own words of the
    /// chat up to here are known.
    pub asked: String,
    /// The turn's message has no own words that are known: `asked` is from
    /// the nearest message before it that has.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub asked_earlier: bool,
}

/// How a chat came by something, the strongest first: what the person
/// showed is taken to matter most, what the chat read by itself least.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reach {
    /// The person named its path or link in a typed message.
    Given,
    /// The chat wrote or published it.
    Written,
    /// Written to by the form of a shell command, which may have failed.
    NamedInCommand,
    /// A document the chat read.
    Read,
    /// A folder the chat worked in.
    WorkedIn,
}

impl Reach {
    fn tag(self) -> &'static str {
        match self {
            Reach::Given => " [given by the person]",
            Reach::NamedInCommand => " [named in a command]",
            Reach::Read => " [read]",
            Reach::Written | Reach::WorkedIn => "",
        }
    }
}

/// A file a chat was given, wrote or read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkFile {
    /// The whole path.
    pub path: String,
    /// Whether it is there now; absent when it was not checked: a network
    /// path, or a drive that does not answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exists: Option<bool>,
    /// The strongest way any chat came by it.
    pub how: Reach,
    /// For a document: whether the index has an entry for it. Absent for
    /// other files and where the index was not asked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub indexed: Option<bool>,
    #[serde(flatten)]
    pub last: WorkTouch,
}

/// A git repository, a folder in none, or a page on the web.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkPlace {
    /// `repo`, `folder` or `link`.
    pub kind: &'static str,
    /// The path, or the link.
    pub path: String,
    /// The title of a page, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The strongest way any chat came by something here.
    pub how: Reach,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exists: Option<bool>,
    /// True when a path here holds every word asked for, not only what the
    /// person typed.
    pub by_path: bool,
    #[serde(flatten)]
    pub last: WorkTouch,
    pub files: Vec<WorkFile>,
    pub files_total: usize,
    /// Files of a repository that are no documents or pictures: the repository stands
    /// for them.
    pub source_files: usize,
    /// A worktree of a repository whose main checkout is elsewhere.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub worktree: bool,
}

/// A turn whose message held pasted text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkPaste {
    /// Its length; the content is not kept.
    pub chars: usize,
    #[serde(flatten)]
    pub last: WorkTouch,
}

/// The answer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RecentWork {
    /// With words: places with a matching path first, then by [`Reach`],
    /// then newest first, a worktree after the main checkouts. Without:
    /// newest first. In both, one that is not there any more, and one with
    /// only scripts in it, come later.
    pub places: Vec<WorkPlace>,
    /// The disk is asked only about the first ones: what lies beyond is
    /// counted by folder, not by repository.
    pub places_total: usize,
    /// Turns with pasted text whose own words hold every word asked for;
    /// none are listed when no words are asked for.
    pub pastes: Vec<WorkPaste>,
    pub pastes_total: usize,
    /// Matching paths in temporary folders or the client's own, images
    /// (screenshots) apart.
    pub left_out: usize,
    pub left_out_images: usize,
    /// Nothing else matched, so those are what is listed.
    pub only_left_out: bool,
    /// When nothing matches: the words that match alone.
    pub alone: Vec<String>,
    pub chats: usize,
    /// No words were asked for: time alone orders.
    #[serde(skip)]
    newest_first: bool,
    /// What the answer does not cover; empty when nothing is missing.
    pub not_covered: Vec<String>,
}

struct Found<'a> {
    path: String,
    title: Option<String>,
    file: bool,
    how: Reach,
    /// How well it matches: 0 by its path, 1 with what the person typed in
    /// the turn, 2 with what they typed earlier in the chat.
    level: u8,
    turn: &'a ChatMessage,
}

impl Found<'_> {
    /// 0 for a document or link, 1 for a picture, 2 for a script or a folder
    /// in which nothing else is known.
    fn low(&self) -> u8 {
        match (self.how, kind_of(&self.path)) {
            (Reach::Given, _) => 0,
            (Reach::WorkedIn, _) => 2,
            _ if !self.file => 0,
            (_, FileKind::Document) => 0,
            (_, FileKind::Image) => 1,
            (_, FileKind::Other) => 2,
        }
    }
}

/// A place while its files are gathered.
struct Gathered<'a> {
    place: WorkPlace,
    files: Vec<Found<'a>>,
    level: u8,
    low: u8,
    missing: bool,
}

fn when(m: &ChatMessage) -> Option<&str> {
    m.until.as_deref().or(m.time.as_deref())
}

fn start_of(text: &str) -> String {
    if text.chars().count() <= ASKED_CHARS {
        return text.to_string();
    }
    text.chars().take(ASKED_CHARS).collect::<String>() + "..."
}

/// What the origin of a file is told from: the chats' own words in order,
/// and their short ids.
struct Origins<'a> {
    chats: HashMap<&'a str, (String, Vec<&'a ChatMessage>)>,
    clients: &'a BTreeMap<String, Client>,
}

impl<'a> Origins<'a> {
    fn of(work: &'a ChatWork) -> Origins<'a> {
        let mut chats: HashMap<&str, (String, Vec<&ChatMessage>)> = HashMap::new();
        for id in &work.sessions {
            chats.entry(id).or_default();
        }
        for m in &work.turns {
            let c = chats.entry(m.session.as_str()).or_default();
            if !m.text.is_empty() {
                c.1.push(m);
            }
        }
        let start = |id: &str| id.get(..SHORT_ID).unwrap_or(id).to_string();
        let mut starts: HashMap<String, usize> = HashMap::new();
        for id in chats.keys() {
            *starts.entry(start(id)).or_default() += 1;
        }
        for (id, c) in &mut chats {
            let s = start(id);
            c.0 = if starts.get(&s) == Some(&1) {
                s
            } else {
                id.to_string()
            };
            c.1.sort_by(|a, b| a.time.cmp(&b.time));
        }
        Origins {
            chats,
            clients: &work.clients,
        }
    }

    fn touch(&self, m: &ChatMessage) -> WorkTouch {
        let chat = self.chats.get(m.session.as_str());
        let earlier = chat
            .filter(|_| m.text.is_empty())
            .and_then(|(_, said)| said.iter().rev().find(|x| x.time.as_deref() <= when(m)));
        let said = earlier.copied().unwrap_or(m);
        WorkTouch {
            time: when(m).map(str::to_string),
            session: m.session.clone(),
            client: self.clients.get(&m.session).copied(),
            short: chat.map_or_else(|| m.session.clone(), |c| c.0.clone()),
            position: (said.position > 0).then_some(said.position),
            asked: start_of(&said.text),
            asked_earlier: earlier.is_some(),
        }
    }
}

/// The recent work in `work`, for `req`, without the folders of `skip`
/// (unless nothing else matches words that were asked for). The disk has
/// `disk_time` ([`DISK_TIME`]) to answer; what it did not say by then is not
/// checked, never gone.
pub fn recent_work(
    work: &ChatWork,
    skip: &Skip,
    req: &RecentRequest,
    disk_time: Duration,
) -> RecentWork {
    recent_work_on(work, skip, req, &mut Disk::new(disk_time))
}

/// A path in one form, its key, and which words are in it.
type Spelled = (String, String, Vec<bool>);

/// Which words the person typed in a turn, and which in it or earlier.
type Typed = (Vec<bool>, Vec<bool>);

/// Per turn, in the order of `turns`, which of `words` the person typed in
/// it, and which in it or earlier in the chat.
fn typed_words(turns: &[ChatMessage], words: &[String]) -> Vec<Typed> {
    let mut order: Vec<usize> = (0..turns.len()).collect();
    order.sort_by(|a, b| {
        let key = |i: usize| (&turns[i].session, &turns[i].time, turns[i].position);
        key(*a).cmp(&key(*b))
    });
    let mut out = vec![(Vec::new(), Vec::new()); turns.len()];
    let mut chat = "";
    let mut before = vec![false; words.len()];
    for i in order {
        let m = &turns[i];
        if m.session != chat {
            chat = &m.session;
            before.fill(false);
        }
        let text = folded(&m.text);
        let own: Vec<bool> = words.iter().map(|w| text.contains(w.as_str())).collect();
        for (b, o) in before.iter_mut().zip(&own) {
            *b |= o;
        }
        out[i] = (own, before.clone());
    }
    out
}

pub(crate) fn recent_work_on(
    work: &ChatWork,
    skip: &Skip,
    req: &RecentRequest,
    disk: &mut Disk,
) -> RecentWork {
    let words = asked_for(&req.words);
    let holds = |text: &str| -> Vec<bool> {
        let text = folded(text);
        words.iter().map(|w| text.contains(w.as_str())).collect()
    };
    let origins = Origins::of(work);
    let touch = |m: &ChatMessage| origins.touch(m);
    let drives = drives_of(&work.turns);
    let typed = if req.by_path_only || words.is_empty() {
        vec![(vec![false; words.len()], vec![false; words.len()]); work.turns.len()]
    } else {
        typed_words(&work.turns, &words)
    };
    let mut turns: Vec<(&ChatMessage, &Typed)> = work
        .turns
        .iter()
        .zip(&typed)
        .filter(|(m, _)| match &req.since {
            Some(s) => when(m).is_some_and(|t| t >= s.as_str()),
            None => true,
        })
        .collect();
    turns.sort_by(|(a, _), (b, _)| {
        when(b)
            .cmp(&when(a))
            .then_with(|| a.session.cmp(&b.session))
            .then_with(|| b.position.cmp(&a.position))
    });
    // Every path and link once, with the newest turn that matches best; per
    // spelling its path, key and the words in it.
    let mut paths: HashMap<&str, Option<Spelled>> = HashMap::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut found: Vec<Found> = Vec::new();
    let mut pastes: Vec<WorkPaste> = Vec::new();
    let mut alone = vec![false; words.len()];
    for (m, (own, before)) in turns {
        if m.pasted > 0 && !req.by_path_only && own.iter().all(|x| *x) {
            pastes.push(WorkPaste {
                chars: m.pasted,
                last: touch(m),
            });
        }
        for (a, o) in alone.iter_mut().zip(own) {
            *a |= o;
        }
        for (raw, title, how) in m.touched() {
            let link = is_link(raw);
            let known = paths.entry(raw).or_insert_with(|| {
                let p = if link {
                    raw.to_string()
                } else {
                    normal_path(&at_home(raw), &drives)?
                };
                Some((p.clone(), key_of(&p), holds(&p)))
            });
            let Some((path, key, in_path)) = known else {
                continue;
            };
            if let Some(t) = title {
                for (p, t) in in_path.iter_mut().zip(holds(t)) {
                    *p |= t;
                }
            }
            for (a, p) in alone.iter_mut().zip(in_path.iter()) {
                *a |= p;
            }
            let with = |said: &[bool]| in_path.iter().zip(said).all(|(p, s)| *p || *s);
            // Earlier words say what a chat makes, not what it looks at.
            let made = !matches!(how, Reach::Read | Reach::WorkedIn);
            let level = if in_path.iter().all(|p| *p) {
                0
            } else if with(own) {
                1
            } else if made && with(before) {
                2
            } else {
                continue;
            };
            // A folder the person names is one; it has no extension.
            let file = !link
                && how != Reach::WorkedIn
                && (how != Reach::Given || crate::commands::has_extension(path));
            match seen.get(key) {
                Some(i) => {
                    let f = &mut found[*i];
                    f.file |= file;
                    f.how = f.how.min(how);
                    if level < f.level {
                        (f.level, f.turn) = (level, m);
                    }
                    if f.title.is_none() {
                        f.title = title.map(str::to_string);
                    }
                }
                None => {
                    seen.insert(key.clone(), found.len());
                    found.push(Found {
                        path: path.clone(),
                        title: title.map(str::to_string),
                        file,
                        how,
                        level,
                        turn: m,
                    });
                }
            }
        }
    }
    let (noise, mut kept): (Vec<Found>, Vec<Found>) = found
        .into_iter()
        .partition(|f| !is_link(&f.path) && skip.holds(&f.path));
    let images = noise
        .iter()
        .filter(|f| kind_of(&f.path) == FileKind::Image)
        .count();
    let mut out = RecentWork {
        left_out: noise.len() - images,
        left_out_images: images,
        chats: work.chats,
        pastes_total: pastes.len(),
        newest_first: words.is_empty(),
        not_covered: work.not_covered(),
        ..RecentWork::default()
    };
    if !words.is_empty() {
        pastes.truncate(req.limit);
        out.pastes = pastes;
    }
    if kept.is_empty() && !words.is_empty() && !noise.is_empty() {
        out.only_left_out = true;
        (out.left_out, out.left_out_images) = (0, 0);
        kept = noise;
    }
    if kept.is_empty() && out.pastes.is_empty() {
        out.alone = req
            .words
            .iter()
            .zip(alone)
            .filter(|(_, a)| *a && words.len() > 1)
            .map(|(w, _)| w.clone())
            .collect();
    }
    // How strong it is orders only what matches equally well.
    let strength = |how: Reach| if words.is_empty() { Reach::Given } else { how };
    kept.sort_by_key(|f| (f.level, strength(f.how)));
    let (mut places, beyond) = gather(kept, req.limit.saturating_mul(2), &touch, disk);
    // The folder a chat worked in says nothing beside a file.
    if places
        .iter()
        .any(|p| !p.files.is_empty() || p.place.kind == "link")
    {
        places.retain(|p| {
            p.place.kind != "folder" || p.place.how != Reach::WorkedIn || !p.files.is_empty()
        });
    }
    places.sort_by(|a, b| {
        let worktree = |p: &WorkPlace| p.worktree && !words.is_empty();
        a.level
            .cmp(&b.level)
            .then_with(|| a.missing.cmp(&b.missing))
            .then_with(|| worktree(&a.place).cmp(&worktree(&b.place)))
            .then_with(|| a.low.cmp(&b.low))
            .then_with(|| strength(a.place.how).cmp(&strength(b.place.how)))
            .then_with(|| b.place.last.time.cmp(&a.place.last.time))
            .then_with(|| a.place.path.cmp(&b.place.path))
    });
    out.places_total = places.len() + beyond;
    places.truncate(req.limit);
    out.places = places.into_iter().map(|p| p.place).collect();
    if out.places.is_empty() && work.sums.unresolved > 0 {
        out.not_covered.push(format!(
            "{} files written by commands under a path that is not known (a variable, a pattern, a network path)",
            work.sums.unresolved
        ));
    }
    out
}

/// The places `found` lies in, the first `most` of them, each with its
/// first files, and how many folders lie beyond. Only for those places the
/// disk is asked: twice what is listed, so that what is gone can make room.
fn gather<'a>(
    found: Vec<Found<'a>>,
    most: usize,
    touch: &impl Fn(&ChatMessage) -> WorkTouch,
    disk: &mut Disk,
) -> (Vec<Gathered<'a>>, usize) {
    let mut places: Vec<Gathered> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    // The place of a folder met before.
    let mut folders: HashMap<String, usize> = HashMap::new();
    let mut beyond: HashSet<String> = HashSet::new();
    for f in found {
        let link = is_link(&f.path);
        let folder = if f.file { parent(&f.path) } else { None }.unwrap_or(&f.path);
        let key = key_of(folder);
        // The nearest place above it, without asking the disk.
        let above = || {
            let mut up = parent(folder).filter(|_| !link);
            while let Some(p) = up {
                if let Some(i) = at.get(&key_of(p)) {
                    return Some(*i);
                }
                up = parent(p);
            }
            None
        };
        // Below a folder that is gone nothing is left to ask for.
        let known = folders
            .get(&key)
            .copied()
            .or_else(|| above().filter(|i| disk.exists(&places[*i].place.path) == Some(false)));
        let i = match known {
            Some(i) => i,
            None if places.len() < most => {
                let repo = (!link).then(|| disk.repo_of(folder)).flatten();
                let (kind, path, worktree) = match repo {
                    _ if link => ("link", f.path.clone(), false),
                    Some((root, worktree)) => ("repo", root, worktree),
                    None => ("folder", disk.standing(folder), false),
                };
                let i = *at.entry(key_of(&path)).or_insert_with(|| {
                    places.push(Gathered {
                        place: WorkPlace {
                            kind,
                            path,
                            title: f.title.clone(),
                            how: f.how,
                            exists: None,
                            by_path: false,
                            last: touch(f.turn),
                            files: Vec::new(),
                            files_total: 0,
                            source_files: 0,
                            worktree,
                        },
                        files: Vec::new(),
                        level: f.level,
                        low: 2,
                        missing: false,
                    });
                    places.len() - 1
                });
                folders.insert(key, i);
                i
            }
            None => match above() {
                Some(i) => i,
                None => {
                    if f.how != Reach::WorkedIn {
                        beyond.insert(key);
                    }
                    continue;
                }
            },
        };
        let g = &mut places[i];
        let p = &mut g.place;
        p.how = p.how.min(f.how);
        if when(f.turn) > p.last.time.as_deref() {
            p.last = touch(f.turn);
        }
        g.level = g.level.min(f.level);
        g.low = g.low.min(if p.kind == "folder" { f.low() } else { 0 });
        if f.file && p.kind == "repo" && kind_of(&f.path) == FileKind::Other {
            p.source_files += 1;
        } else if f.file {
            p.files_total += 1;
            g.files.push(f);
        }
    }
    for g in &mut places {
        let p = &mut g.place;
        p.by_path = g.level == 0;
        if p.kind == "link" {
            continue;
        }
        p.exists = disk.exists(&p.path);
        g.files.sort_by_cached_key(|f| (f.level, f.low(), f.how));
        let mut files: Vec<WorkFile> = g
            .files
            .iter()
            .take(2 * PLACE_FILES)
            .map(|f| WorkFile {
                exists: disk.exists(&f.path),
                how: f.how,
                indexed: None,
                last: touch(f.turn),
                path: f.path.clone(),
            })
            .collect();
        files.sort_by_key(|f| f.exists == Some(false));
        g.missing = p.exists == Some(false)
            || (p.kind == "folder" && files.first().is_some_and(|f| f.exists == Some(false)));
        files.truncate(PLACE_FILES);
        p.files = files;
    }
    (places, beyond.len())
}

fn minute(t: Option<&str>) -> String {
    match t {
        Some(t) => format!(
            "{} {} UTC",
            t.get(..10).unwrap_or(t),
            t.get(11..16).unwrap_or("")
        ),
        None => "time unknown".into(),
    }
}

fn gone(exists: Option<bool>) -> &'static str {
    match exists {
        Some(false) => " [no longer there]",
        Some(true) => "",
        None => " [not checked]",
    }
}

impl WorkTouch {
    /// `<time>, chat <short id>: "<asked>"`, the words left out when `said`
    /// has this message already.
    fn render(&self, said: &mut HashSet<(String, Option<usize>)>) -> String {
        let origin = format!(
            "{}, {}chat {}",
            minute(self.time.as_deref()),
            self.client
                .map_or(String::new(), |c| format!("{} ", c.label())),
            self.short
        );
        if !said.insert((self.session.clone(), self.position)) {
            return origin;
        }
        let earlier = if self.asked_earlier { " earlier" } else { "" };
        if self.asked.is_empty() {
            format!("{origin}: (nothing typed there is known)")
        } else {
            format!("{origin}:{earlier} \"{}\"", self.asked)
        }
    }
}

impl WorkPlace {
    /// The place without its files, on one line.
    pub fn line(&self) -> String {
        self.render_line(&mut HashSet::new())
    }

    /// `repo <path>, <time>, chat <id>: "<asked>"`; a link with its title.
    fn render_line(&self, said: &mut HashSet<(String, Option<usize>)>) -> String {
        let (title, note) = if self.kind == "link" {
            let title = self.title.iter().map(|t| format!("\"{t}\" ")).collect();
            (title, self.how.tag())
        } else {
            (String::new(), gone(self.exists))
        };
        format!(
            "{} {title}{}{note}, {}",
            self.kind,
            self.path,
            self.last.render(said)
        )
    }
}

/// The places, one line each; below it a few files, those of one message
/// on one line.
pub fn render_places(places: &[WorkPlace]) -> String {
    let mut s = String::new();
    let mut said = HashSet::new();
    for p in places {
        let _ = writeln!(s, "{}", p.render_line(&mut said));
        let mut groups: Vec<(&WorkTouch, Vec<String>)> = vec![(&p.last, Vec::new())];
        for f in &p.files {
            let rel = f
                .path
                .strip_prefix(&p.path)
                .map_or(f.path.as_str(), |r| r.trim_start_matches('/'));
            // Said of the whole place already.
            let gone = if p.exists != Some(true) {
                ""
            } else {
                gone(f.exists)
            };
            let name = format!("{rel}{}{gone}", f.how.tag());
            match groups.iter_mut().find(|(l, _)| **l == f.last) {
                Some(g) => g.1.push(name),
                None => groups.push((&f.last, vec![name])),
            }
        }
        for (last, names) in groups.iter().filter(|g| !g.1.is_empty()) {
            let names = names.join(", ");
            let _ = if **last == p.last {
                writeln!(s, "  {names}")
            } else {
                writeln!(s, "  {names} ({})", last.render(&mut said))
            };
        }
        let more = p.files_total - p.files.len();
        let rest: Vec<String> = [(more, "more files"), (p.source_files, "source files")]
            .into_iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, what)| format!("{n} {what}"))
            .collect();
        if !rest.is_empty() {
            let _ = writeln!(s, "  + {}", rest.join(", "));
        }
    }
    s
}

impl RecentWork {
    /// Take in what another wording of the same question found.
    pub fn join(&mut self, more: RecentWork, limit: usize) {
        for p in more.places {
            if !self.places.iter().any(|q| q.path == p.path) {
                self.places.push(p);
            }
        }
        self.places_total = self
            .places_total
            .max(more.places_total)
            .max(self.places.len());
        self.places.truncate(limit);
        for p in more.pastes {
            if !self.pastes.contains(&p) {
                self.pastes.push(p);
            }
        }
        self.pastes_total = self.pastes_total.max(self.pastes.len());
        self.only_left_out &= more.only_left_out;
        self.alone.extend(more.alone);
        if !self.places.is_empty() || !self.pastes.is_empty() {
            self.alone.clear();
        }
    }

    /// Say of every document listed whether the index has an entry for it;
    /// `known` answers for a whole path.
    pub fn mark_indexed(&mut self, known: impl Fn(&str) -> bool) {
        for f in self.places.iter_mut().flat_map(|p| &mut p.files) {
            if kind_of(&f.path) == FileKind::Document {
                f.indexed = Some(known(&f.path));
            }
        }
    }

    pub fn render_places(&self) -> String {
        render_places(&self.places)
    }

    pub fn render_text(&self) -> String {
        let mut s = if self.places.is_empty() {
            "nothing found in what the chats worked on: files and links the person named, files a chat wrote or read; files a script wrote by itself are not seen\n".to_string()
        } else {
            format!(
                "{} place{}{}{}{}\n",
                self.places_total,
                if self.places_total == 1 { "" } else { "s" },
                if self.newest_first {
                    ", newest first"
                } else {
                    ""
                },
                if self.places_total > self.places.len() {
                    format!(", showing {}", self.places.len())
                } else {
                    String::new()
                },
                if self.only_left_out {
                    "; only in temporary folders or the client's own"
                } else {
                    ""
                }
            )
        };
        if !self.alone.is_empty() {
            let _ = writeln!(
                s,
                "each of these words matches alone: {}",
                self.alone.join(", ")
            );
        }
        s.push_str(&self.render_places());
        for p in &self.pastes {
            let _ = writeln!(
                s,
                "pasted text, {} characters, content not kept, {}",
                p.chars,
                p.last.render(&mut HashSet::new())
            );
        }
        if self.pastes_total > self.pastes.len() {
            let _ = writeln!(
                s,
                "pasted text in {} more messages; add words the person typed beside it",
                self.pastes_total - self.pastes.len()
            );
        }
        if self.left_out + self.left_out_images > 0 {
            let _ = writeln!(
                s,
                "left out: {} paths and {} images in temporary folders or the client's own folder",
                self.left_out, self.left_out_images
            );
        }
        let _ = write!(s, "scope: {} chats", self.chats);
        if !self.not_covered.is_empty() {
            let _ = write!(s, "; not covered: {}", self.not_covered.join(", "));
        }
        s.push('\n');
        s
    }
}
