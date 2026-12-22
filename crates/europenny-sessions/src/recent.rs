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
use std::time::{Duration, Instant, SystemTime};

use europenny_facts::one_line;
use serde::Serialize;

use crate::agents::{add_agents, newest_agent};
use crate::archive::{ArchiveEnd, ChatArchive, ChatCache, ChatMessage, archived_chats_cached};
use crate::client::Client;
use crate::error::SessionError;
use crate::kinds::{FileKind, is_link, kind_of};
use crate::names::{is_network_or_device, transcript_path_problem};
use crate::pointers::pointers_due;
use crate::queue::{
    QueueEntry, SHORT_ID, SessionsConfig, State, hide_entry, newest, queue_view, sessions_config,
    stat,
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
/// The newest paths a call looks at; older ones are counted.
const MAX_PATHS: usize = 2_000;
/// The most characters shown of what the person asked.
const ASKED_CHARS: usize = 90;
/// Files listed per place; more words find the others.
const PLACE_FILES: usize = 4;
/// Other copies of a repository named on its line.
const COPIES: usize = 3;

/// The part of a chat read beyond its archive.
#[derive(Debug, Clone)]
pub(crate) struct LiveChat {
    /// What the files looked like when it was read.
    key: (String, Option<SystemTime>, Option<u64>),
    turns: Vec<ChatMessage>,
    /// Something between the archive and now was not read.
    partly: bool,
    failed: bool,
}

/// Every chat's turns: the archive's, with what was read beyond it.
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
    /// Chats or archive files that could not be read.
    pub unreadable: usize,
    /// Chats whose transcript went before it was archived.
    pub gone: usize,
    /// Archived before this kept what a chat worked on: read again by the
    /// next sweeps.
    pub to_reread: usize,
    /// The same, with the transcript gone: only what the file tools wrote.
    pub only_written: usize,
    /// The client's own folders: the parents of its transcript roots.
    #[serde(skip)]
    pub client: Vec<String>,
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
        .iter()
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
    entries.retain(|e| {
        !matches!(e.state, State::Own | State::Refused)
            && !cfg.is_ok_and(|c| c.left_out(Client::of(&e.transcript)))
            && transcript_path_problem(&e.transcript).is_none()
    });
    let mut out = ChatWork {
        unreadable: archive.unreadable.len(),
        not_reached: archive.not_searched,
        gone: entries.iter().filter(|e| e.state == State::Gone).count(),
        to_reread: entries.iter().filter(|e| pointers_due(e)).count(),
        only_written: entries
            .iter()
            .filter(|e| e.state == State::Archived && e.archived_pointers.is_none())
            .count(),
        ..ChatWork::default()
    };
    for e in &entries {
        let client = Client::of(&e.transcript);
        if client != Client::ClaudeCode {
            out.clients.insert(e.session_id.clone(), client);
        }
        if let Some(c) = client_folder(&e.transcript)
            && !out.client.contains(&c)
        {
            out.client.push(c);
        }
    }
    // What changed since it was archived, as the files are now.
    let mut due = Vec::new();
    for e in entries.iter().filter(|e| e.forgotten.is_none()) {
        let path = Path::new(&e.transcript);
        let Some(st) = stat(path) else { continue };
        let agent = newest_agent(path, &e.session_id);
        let archived = e.archived.as_deref();
        let agent_since = agent > archived.and_then(crate::agents::stamp_time);
        if archived == Some(st.stamp.as_str()) && !(agent.is_some() && agent_since) {
            continue;
        }
        let when = st.modified.clone().unwrap_or_else(|| newest(e).to_string());
        due.push((when, e, st, agent));
    }
    due.sort_by(|a, b| b.0.cmp(&a.0));
    let mut left = bytes;
    let mut live: HashMap<&str, Vec<ChatMessage>> = HashMap::new();
    for (_, e, st, agent) in due {
        let id = e.session_id.as_str();
        let end = archive.ends.get(id);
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
                            turns,
                            partly,
                            failed: false,
                        }
                    }
                    Err(_) => LiveChat {
                        key,
                        turns: Vec::new(),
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
    out.turns = archive
        .messages
        .into_iter()
        .filter(|m| {
            !live.get(m.session.as_str()).is_some_and(|l| {
                l.iter()
                    .any(|x| x.time.is_some() && x.time == m.time && x.text == m.text)
            })
        })
        .collect();
    out.turns.extend(live.into_values().flatten());
    let chats: std::collections::HashSet<&str> =
        out.turns.iter().map(|m| m.session.as_str()).collect();
    out.chats = chats.len();
    Ok(out)
}

// ------------------------------------------------------------------ paths

/// A path in one form: forward slashes, no `.` parts or slash at the end,
/// and on Windows (`windows`) Git Bash's `/c/x` as `C:/x`. A network path
/// keeps its two slashes. `None` for a relative one. A pure decision.
pub fn normal_path(p: &str, windows: bool) -> Option<String> {
    let mut s = one_line(p);
    let b = s.as_bytes();
    let drive = b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
    if drive || s.starts_with("\\\\") {
        s = s.replace('\\', "/");
    }
    let b = s.as_bytes();
    if windows
        && b.len() >= 2
        && b[0] == b'/'
        && b[1].is_ascii_alphabetic()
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

/// How two paths are told to be one: without case where the path has a
/// drive letter.
fn key_of(p: &str) -> String {
    if p.as_bytes().get(1) == Some(&b':') {
        p.to_lowercase()
    } else {
        p.to_string()
    }
}

/// The folder of a normal path.
fn parent(p: &str) -> Option<&str> {
    let i = p.rfind('/')?;
    let root = i == 0 || (i == 2 && p.as_bytes()[1] == b':');
    let up = if root { &p[..=i] } else { &p[..i] };
    (up.len() < p.len() && !up.ends_with("//") && up != "/").then_some(up)
}

/// The client's own folder: the one that holds the transcript root
/// (`<client>/projects/<project>/<session>.jsonl`).
fn client_folder(transcript: &str) -> Option<String> {
    let p = normal_path(transcript, cfg!(windows))?;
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
                .filter_map(|f| normal_path(f, cfg!(windows)))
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
    /// Every word must be in the path or in what the person asked in the
    /// turn; compared folded, as `search` does.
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
    /// Named in a shell command, which may have written or only read it.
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

/// A file a chat was given, wrote, named in a shell command or read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkFile {
    /// The whole path.
    pub path: String,
    /// Whether it is there now; absent for a network path, never asked.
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
    /// Worktrees and clones of the same repository that match too.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub copies: Vec<String>,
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
    /// then newest first. Without: newest first. In both, one that is not
    /// there any more, and one with only scripts in it, come later.
    pub places: Vec<WorkPlace>,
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
    /// Older matching paths not looked at.
    pub older_paths: usize,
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
    exists: Option<bool>,
    by_path: bool,
    turn: &'a ChatMessage,
}

impl Found<'_> {
    /// Not there, and nothing says that it ever was.
    fn weak(&self) -> bool {
        self.exists == Some(false) && !matches!(self.how, Reach::Written | Reach::WorkedIn)
    }

    /// What is there comes first, then what was, then what may never have
    /// been.
    fn missing(&self) -> u8 {
        u8::from(self.exists == Some(false)) + u8::from(self.weak())
    }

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

/// For a folder that is gone, the highest folder that went with it, so that
/// a deleted copy is one place; `folder` itself when it is there.
fn standing(folder: &str, there: &mut HashMap<String, bool>) -> String {
    let mut is = |p: &str| {
        *there
            .entry(key_of(p))
            .or_insert_with(|| exists(p) != Some(false))
    };
    let mut top = folder;
    while !is(top) {
        match parent(top) {
            Some(up) if is(up) => return top.to_string(),
            Some(up) => top = up,
            None => break,
        }
    }
    folder.to_string()
}

/// What the copies of one repository have in common: the address it was
/// cloned from, else the folder that holds its history (a worktree names it
/// in its `.git` file). Never shown: an address may hold a key.
fn family_of(root: &str) -> Option<String> {
    let small = |p: &Path| {
        let m = std::fs::symlink_metadata(p).ok()?;
        (m.is_file() && m.len() <= 256 * 1024 && !europenny_intake::not_local(&m))
            .then(|| std::fs::read_to_string(p).ok())
            .flatten()
    };
    let git = Path::new(root).join(".git");
    let history = match small(&git) {
        Some(f) => {
            let dir = f.lines().find_map(|l| l.strip_prefix("gitdir:"))?.trim();
            let dir = normal_path(dir, cfg!(windows))?;
            let end = dir.rfind("/worktrees/")?;
            dir.get(..end)?.to_string()
        }
        None => format!("{root}/.git"),
    };
    let config = small(&Path::new(&history).join("config")).unwrap_or_default();
    let origin = config
        .lines()
        .map(str::trim)
        .skip_while(|l| *l != "[remote \"origin\"]")
        .skip(1)
        .take_while(|l| !l.starts_with('['))
        .find_map(|l| l.strip_prefix("url")?.trim_start().strip_prefix('='))
        .map(|u| u.trim().trim_end_matches('/').trim_end_matches(".git"));
    Some(origin.map_or_else(|| key_of(&history), str::to_lowercase))
}

/// The nearest folder from `path` up that holds `.git` (a folder, or the
/// file of a worktree); `None` when there is none.
fn repo_of(path: &str, known: &mut HashMap<String, bool>) -> Option<String> {
    let mut at = Some(path);
    while let Some(p) = at {
        let holds = *known
            .entry(key_of(p))
            .or_insert_with(|| std::fs::symlink_metadata(Path::new(p).join(".git")).is_ok());
        if holds {
            return Some(p.to_string());
        }
        at = parent(p);
    }
    None
}

/// Whether a path is there; a network path is not asked for (it may hang).
fn exists(path: &str) -> Option<bool> {
    (!is_network_or_device(path)).then(|| std::fs::symlink_metadata(path).is_ok())
}

/// The recent work in `work`, for `req`, without the folders of `skip`
/// (unless nothing else matches words that were asked for).
pub fn recent_work(work: &ChatWork, skip: &Skip, req: &RecentRequest) -> RecentWork {
    let fold = |s: &str| europenny_facts::matching::fold(s);
    let words: Vec<String> = req
        .words
        .iter()
        .map(|w| fold(w).replace('\\', "/"))
        .collect();
    let origins = Origins::of(work);
    let touch = |m: &ChatMessage| origins.touch(m);
    let mut turns: Vec<&ChatMessage> = work
        .turns
        .iter()
        .filter(|m| match &req.since {
            Some(s) => when(m).is_some_and(|t| t >= s.as_str()),
            None => true,
        })
        .collect();
    turns.sort_by(|a, b| {
        when(b)
            .cmp(&when(a))
            .then_with(|| a.session.cmp(&b.session))
            .then_with(|| b.position.cmp(&a.position))
    });
    // The newest matching turn of every path and link.
    let mut paths: HashMap<&str, Option<(String, String)>> = HashMap::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut found: Vec<Found> = Vec::new();
    let mut pastes: Vec<WorkPaste> = Vec::new();
    for m in &turns {
        let asked = fold(&m.text);
        if m.pasted > 0 && !req.by_path_only && words.iter().all(|w| asked.contains(w.as_str())) {
            pastes.push(WorkPaste {
                chars: m.pasted,
                last: touch(m),
            });
        }
        let lists = [
            (&m.given, Reach::Given),
            (&m.files, Reach::Written),
            (&m.named, Reach::NamedInCommand),
            (&m.read, Reach::Read),
            (&m.folders, Reach::WorkedIn),
        ];
        let listed = lists
            .iter()
            .flat_map(|(l, how)| l.iter().map(|f| (f.as_str(), None, *how)));
        let pages = m
            .pages
            .iter()
            .map(|p| (p.url.as_str(), p.title.as_deref(), Reach::Written));
        for (raw, title, how) in listed.chain(pages) {
            let link = is_link(raw);
            let page = title.map(|t| (raw.to_string(), fold(&format!("{raw} {t}"))));
            let known = paths.entry(raw).or_insert_with(|| {
                let p = if link {
                    raw.to_string()
                } else {
                    normal_path(&at_home(raw), cfg!(windows))?
                };
                let f = fold(&p);
                Some((p, f))
            });
            let Some((path, folded)) = page.as_ref().or(known.as_ref()) else {
                continue;
            };
            let by_path = words.iter().all(|w| folded.contains(w.as_str()));
            let hit = by_path
                || (!req.by_path_only
                    && words
                        .iter()
                        .all(|w| folded.contains(w.as_str()) || asked.contains(w.as_str())));
            if !hit {
                continue;
            }
            // A folder the person names is one; it has no extension.
            let file = !link
                && how != Reach::WorkedIn
                && (how != Reach::Given || crate::commands::has_extension(path));
            match seen.get(&key_of(path)) {
                Some(i) => {
                    let f = &mut found[*i];
                    f.file |= file;
                    f.how = f.how.min(how);
                    f.by_path |= by_path;
                    if f.title.is_none() {
                        f.title = title.map(str::to_string);
                    }
                }
                None => {
                    seen.insert(key_of(path), found.len());
                    found.push(Found {
                        path: path.clone(),
                        title: title.map(str::to_string),
                        file,
                        how,
                        exists: None,
                        by_path,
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
    // Paths that match by themselves first: what the asking chat has just
    // typed matches its own words and is the newest of all.
    kept.sort_by_key(|f| !f.by_path);
    out.older_paths = kept.len().saturating_sub(MAX_PATHS);
    kept.truncate(MAX_PATHS);
    for f in kept.iter_mut().filter(|f| !is_link(&f.path)) {
        f.exists = exists(&f.path);
    }
    // How strong it is orders only what matches equally well.
    let strength = |how: Reach| if words.is_empty() { Reach::Given } else { how };
    kept.sort_by_key(|f| (!f.by_path, f.missing(), f.low(), strength(f.how)));
    let mut known = HashMap::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    let mut there = HashMap::new();
    // A place, its files, and the least that is missing and low in it.
    let mut places: Vec<(WorkPlace, Vec<Found>, u8, u8)> = Vec::new();
    for f in kept {
        let link = is_link(&f.path);
        let folder = if f.file { parent(&f.path) } else { None }.unwrap_or(&f.path);
        let repo = (!link && !is_network_or_device(&f.path))
            .then(|| repo_of(folder, &mut known))
            .flatten();
        let in_repo = repo.is_some();
        let kind = match (link, in_repo) {
            (true, _) => "link",
            (_, true) => "repo",
            _ => "folder",
        };
        let low = if link || in_repo { 0 } else { f.low() };
        let path = match repo {
            Some(r) => r,
            None if link => f.path.clone(),
            None => standing(folder, &mut there),
        };
        let i = *at.entry(key_of(&path)).or_insert_with(|| {
            places.push((
                WorkPlace {
                    kind,
                    path,
                    title: f.title.clone(),
                    how: f.how,
                    exists: None,
                    by_path: f.by_path,
                    last: touch(f.turn),
                    files: Vec::new(),
                    files_total: 0,
                    source_files: 0,
                    copies: Vec::new(),
                },
                Vec::new(),
                f.missing(),
                low,
            ));
            places.len() - 1
        });
        let (p, files, all_missing, all_low) = &mut places[i];
        *all_missing = f.missing().min(*all_missing);
        *all_low = low.min(*all_low);
        if !f.weak() {
            p.how = p.how.min(f.how);
            if when(f.turn) > p.last.time.as_deref() {
                p.last = touch(f.turn);
            }
        }
        if f.file && in_repo && kind_of(&f.path) == FileKind::Other {
            p.source_files += usize::from(!f.weak());
        } else if f.file {
            p.files_total += 1;
            files.push(f);
        }
    }
    places.sort_by(|(a, _, wa, la), (b, _, wb, lb)| {
        b.by_path
            .cmp(&a.by_path)
            .then_with(|| wa.cmp(wb))
            .then_with(|| la.cmp(lb))
            .then_with(|| strength(a.how).cmp(&strength(b.how)))
            .then_with(|| b.last.time.cmp(&a.last.time))
            .then_with(|| a.path.cmp(&b.path))
    });
    // Copies of one repository are one place: the first of them.
    let mut families: HashMap<String, usize> = HashMap::new();
    let mut apart: Vec<(WorkPlace, Vec<Found>, u8, u8)> = Vec::new();
    for x in places {
        let family = (x.0.kind == "repo").then(|| family_of(&x.0.path)).flatten();
        let first = family.map(|f| *families.entry(f).or_insert(apart.len()));
        match first.and_then(|i| apart.get_mut(i)) {
            Some(p) => p.0.copies.push(x.0.path),
            None => apart.push(x),
        }
    }
    out.places_total = apart.len();
    out.places = apart
        .into_iter()
        .take(req.limit)
        .map(|(mut p, files, _, _)| {
            if p.kind != "link" {
                p.exists = exists(&p.path);
            }
            p.files = files
                .into_iter()
                .take(PLACE_FILES)
                .map(|f| WorkFile {
                    exists: f.exists,
                    how: f.how,
                    indexed: None,
                    last: touch(f.turn),
                    path: f.path,
                })
                .collect();
            p
        })
        .collect();
    let cut: usize = turns.iter().map(|m| m.files_more).sum();
    let cut_named: usize = turns.iter().map(|m| m.named_more).sum();
    let cut_read: usize = turns.iter().map(|m| m.read_more).sum();
    out.not_covered = [
        (
            work.not_reached,
            "chats not read yet (the next sweep takes them)".to_string(),
        ),
        (
            work.partly,
            format!(
                "chats read only in their newest part (at most {} MB each)",
                LIVE_CHAT_BYTES / (1024 * 1024)
            ),
        ),
        (
            work.to_reread,
            "earlier chats known only by the files their file tools wrote (the next sweeps read them again, newest first)".to_string(),
        ),
        (
            work.only_written,
            "chats whose transcript is gone, known only by those".to_string(),
        ),
        (work.unreadable, "chats that could not be read".to_string()),
        (
            work.gone,
            "chats deleted before they were archived".to_string(),
        ),
        (
            cut,
            format!("files beyond {MAX_TURN_FILES} written in one turn"),
        ),
        (
            cut_named,
            format!("files beyond {MAX_TURN_NAMED} named in one turn's commands"),
        ),
        (
            cut_read,
            format!("documents beyond {MAX_TURN_READ} read in one turn"),
        ),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, what)| format!("{n} {what}"))
    .collect();
    out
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
        None => " [network path, not checked]",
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

impl RecentWork {
    /// Say of every document listed whether the index has an entry for it;
    /// `known` answers for a whole path.
    pub fn mark_indexed(&mut self, known: impl Fn(&str) -> bool) {
        for f in self.places.iter_mut().flat_map(|p| &mut p.files) {
            if kind_of(&f.path) == FileKind::Document {
                f.indexed = Some(known(&f.path));
            }
        }
    }

    /// The places, one line each; below it a few files, those of one message
    /// on one line, and where else the repository lies.
    pub fn render_places(&self) -> String {
        let mut s = String::new();
        let mut said = HashSet::new();
        for p in &self.places {
            let _ = writeln!(s, "{}", p.render_line(&mut said));
            let mut groups: Vec<(&WorkTouch, Vec<String>)> = vec![(&p.last, Vec::new())];
            for f in &p.files {
                let rel = f
                    .path
                    .strip_prefix(&p.path)
                    .map_or(f.path.as_str(), |r| r.trim_start_matches('/'));
                // Said of the whole place already.
                let gone = if p.exists == Some(false) {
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
            if !p.copies.is_empty() {
                let shown: Vec<&str> = p.copies.iter().take(COPIES).map(String::as_str).collect();
                let more = p.copies.len() - shown.len();
                let more = if more > 0 {
                    format!(", {more} more")
                } else {
                    String::new()
                };
                let _ = writeln!(s, "  other copies: {}{more}", shown.join(", "));
            }
        }
        s
    }

    pub fn render_text(&self) -> String {
        let mut s = if self.places.is_empty() {
            "nothing found in what the chats worked on: files and links the person named, files a chat wrote, named in a command or read\n".to_string()
        } else {
            format!(
                "{} place{}, {}newest first{}{}\n",
                self.places_total,
                if self.places_total == 1 { "" } else { "s" },
                if self.newest_first {
                    ""
                } else {
                    "matching paths before matching words, then by strength (given, written, named, read), "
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
        let docs = || self.places.iter().flat_map(|p| &p.files);
        let open = docs().filter(|f| f.indexed == Some(false)).count();
        if open > 0 {
            let _ = writeln!(
                s,
                "no index entry: {open} of the {} documents listed",
                docs().filter(|f| f.indexed.is_some()).count()
            );
        }
        if self.left_out + self.left_out_images > 0 {
            let _ = writeln!(
                s,
                "left out: {} paths and {} images in temporary folders or the client's own folder",
                self.left_out, self.left_out_images
            );
        }
        if self.older_paths > 0 {
            let _ = writeln!(s, "not listed: {} older paths; add words", self.older_paths);
        }
        let _ = write!(s, "scope: {} chats", self.chats);
        if !self.not_covered.is_empty() {
            let _ = write!(s, "; not covered: {}", self.not_covered.join(", "));
        }
        s.push('\n');
        s
    }
}
