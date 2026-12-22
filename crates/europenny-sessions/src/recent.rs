//! Recent work: which folders, repositories and files the person's chats
//! worked on, when, in which chat, and what the person asked there.
//!
//! A view, no store of its own: it is made from the archive of typed
//! messages (each keeps the files and folders of its turn) and, for a chat
//! that is running or ended after the last sweep, from the end of its
//! transcript, read here within a bound and written nowhere. Paths, times
//! and the person's own words only, never what a file holds; the disk is
//! asked only whether a path exists and where the nearest `.git` is.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use europenny_facts::one_line;
use serde::Serialize;

use crate::agents::{add_agents, newest_agent};
use crate::archive::{ArchiveEnd, ChatArchive, ChatCache, ChatMessage, archived_chats_cached};
use crate::error::SessionError;
use crate::names::{is_network_or_device, transcript_path_problem};
use crate::queue::{
    QueueEntry, SessionsConfig, State, hide_entry, newest, queue_view, sessions_config, stat,
};
use crate::transcript::{
    MAX_TURN_FILES, MAX_TURN_NAMED, Touched, Transcript, TranscriptError, TranscriptFormat,
    TypedMessage, read_tail,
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
const ASKED_CHARS: usize = 120;
/// Files listed per place in text and in JSON.
const TEXT_FILES: usize = 5;
const JSON_FILES: usize = 20;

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
    /// Chats of which only the newest part was read.
    pub partly: usize,
    /// Changed chats the bound left out.
    pub not_reached: usize,
    /// Chats or archive files that could not be read.
    pub unreadable: usize,
    /// Chats whose transcript went before it was archived.
    pub gone: usize,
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
            && transcript_path_problem(&e.transcript).is_none()
    });
    let mut out = ChatWork {
        unreadable: archive.unreadable.len(),
        not_reached: archive.not_searched,
        gone: entries.iter().filter(|e| e.state == State::Gone).count(),
        ..ChatWork::default()
    };
    for e in &entries {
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
    let root = parent(parent(&p)?)?;
    root.ends_with("/projects")
        .then(|| parent(root).map(key_of))
        .flatten()
}

/// The folders whose files are nobody's work: the systems' temporary
/// folders and the client's own.
#[derive(Debug, Clone, Default)]
pub struct Skip(Vec<String>);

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
        Skip::of(
            std::iter::once(temp.as_str())
                .chain(fixed)
                .chain(client.iter().map(String::as_str)),
        )
    }

    /// These folders.
    pub fn of<'a>(folders: impl Iterator<Item = &'a str>) -> Skip {
        Skip(
            folders
                .filter_map(|f| normal_path(f, cfg!(windows)))
                .map(|f| key_of(&f))
                .collect(),
        )
    }

    /// True when a normal path lies in one of them, or in the temporary
    /// folder of any Windows user.
    pub fn holds(&self, path: &str) -> bool {
        let k = key_of(path);
        k.contains("/appdata/local/temp/")
            || k.ends_with("/appdata/local/temp")
            || self.0.iter().any(|f| {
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
    /// The typed message; absent when its number is not known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<usize>,
    /// The start of what the person typed; empty when no own words of the
    /// turn were read.
    pub asked: String,
}

/// A file a chat wrote, or named in a shell command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkFile {
    /// The whole path.
    pub path: String,
    /// Whether it is there now; absent for a network path, never asked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exists: Option<bool>,
    /// True when no file tool wrote it and it was only named in a shell
    /// command, which may have written or only read it.
    pub only_named: bool,
    #[serde(flatten)]
    pub last: WorkTouch,
}

/// A git repository, or a folder in none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkPlace {
    /// `repo` or `folder`.
    pub kind: &'static str,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exists: Option<bool>,
    /// True when a path here holds every word asked for, not only what the
    /// person typed.
    pub by_path: bool,
    #[serde(flatten)]
    pub last: WorkTouch,
    pub files: Vec<WorkFile>,
    pub files_total: usize,
}

/// The answer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RecentWork {
    /// Places with a matching path first, then newest first; one known only
    /// from commands that name files which are not there comes last.
    pub places: Vec<WorkPlace>,
    pub places_total: usize,
    /// Matching paths in temporary folders or the client's own.
    pub left_out: usize,
    /// Nothing else matched, so those are what is listed.
    pub only_left_out: bool,
    /// Older matching paths not looked at.
    pub older_paths: usize,
    pub chats: usize,
    /// What the answer does not cover; empty when nothing is missing.
    pub not_covered: Vec<String>,
}

struct Found<'a> {
    path: String,
    file: bool,
    /// Written by a file tool.
    written: bool,
    /// Asked of the disk for a path only named in a command.
    exists: Option<bool>,
    by_path: bool,
    turn: &'a ChatMessage,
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

fn touch(m: &ChatMessage) -> WorkTouch {
    WorkTouch {
        time: when(m).map(str::to_string),
        session: m.session.clone(),
        position: (m.position > 0).then_some(m.position),
        asked: start_of(&m.text),
    }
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
    // The newest matching turn of every path.
    let mut paths: HashMap<&str, Option<(String, String)>> = HashMap::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut found: Vec<Found> = Vec::new();
    for m in &turns {
        let asked = fold(&m.text);
        let all = m.files.iter().map(|f| (f, true, true));
        let named = m.named.iter().map(|f| (f, true, false));
        let folders = m.folders.iter().map(|f| (f, false, false));
        for (raw, file, written) in all.chain(named).chain(folders) {
            let Some((path, folded)) = paths.entry(raw).or_insert_with(|| {
                normal_path(&at_home(raw), cfg!(windows)).map(|p| {
                    let f = fold(&p);
                    (p, f)
                })
            }) else {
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
            match seen.get(&key_of(path)) {
                Some(i) => {
                    found[*i].file |= file;
                    found[*i].written |= written;
                }
                None => {
                    seen.insert(key_of(path), found.len());
                    found.push(Found {
                        path: path.clone(),
                        file,
                        written,
                        exists: None,
                        by_path,
                        turn: m,
                    });
                }
            }
        }
    }
    let (noise, mut kept): (Vec<Found>, Vec<Found>) =
        found.into_iter().partition(|f| skip.holds(&f.path));
    let mut out = RecentWork {
        left_out: noise.len(),
        chats: work.chats,
        ..RecentWork::default()
    };
    if kept.is_empty() && !words.is_empty() && !noise.is_empty() {
        out.only_left_out = true;
        out.left_out = 0;
        kept = noise;
    }
    // Paths that match by themselves first: what the asking chat has just
    // typed matches its own words and is the newest of all.
    kept.sort_by_key(|f| !f.by_path);
    out.older_paths = kept.len().saturating_sub(MAX_PATHS);
    kept.truncate(MAX_PATHS);
    // A path only named in a command counts for less when it is not there.
    for f in kept.iter_mut().filter(|f| f.file && !f.written) {
        f.exists = exists(&f.path);
    }
    let weak = |f: &Found| f.exists == Some(false);
    kept.sort_by_key(|f| (!f.by_path, weak(f)));
    let mut known = HashMap::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    // A place, its files, and whether anything there is more than a name.
    let mut places: Vec<(WorkPlace, Vec<Found>, bool)> = Vec::new();
    for f in kept {
        let folder = if f.file { parent(&f.path) } else { None }.unwrap_or(&f.path);
        let repo = (!is_network_or_device(&f.path))
            .then(|| repo_of(folder, &mut known))
            .flatten();
        let kind = if repo.is_some() { "repo" } else { "folder" };
        let path = repo.unwrap_or_else(|| folder.to_string());
        let i = *at.entry(key_of(&path)).or_insert_with(|| {
            places.push((
                WorkPlace {
                    kind,
                    path,
                    exists: None,
                    by_path: f.by_path,
                    last: touch(f.turn),
                    files: Vec::new(),
                    files_total: 0,
                },
                Vec::new(),
                weak(&f),
            ));
            places.len() - 1
        });
        let (p, files, _) = &mut places[i];
        if !weak(&f) && when(f.turn) > p.last.time.as_deref() {
            p.last = touch(f.turn);
        }
        if f.file {
            p.files_total += 1;
            files.push(f);
        }
    }
    places.sort_by(|(a, _, wa), (b, _, wb)| {
        b.by_path
            .cmp(&a.by_path)
            .then_with(|| wa.cmp(wb))
            .then_with(|| b.last.time.cmp(&a.last.time))
            .then_with(|| a.path.cmp(&b.path))
    });
    out.places_total = places.len();
    out.places = places
        .into_iter()
        .take(req.limit)
        .map(|(mut p, files, _)| {
            p.exists = exists(&p.path);
            p.files = files
                .into_iter()
                .take(JSON_FILES)
                .map(|f| WorkFile {
                    exists: exists(&f.path),
                    only_named: !f.written,
                    last: touch(f.turn),
                    path: f.path,
                })
                .collect();
            p
        })
        .collect();
    let cut: usize = turns.iter().map(|m| m.files_more).sum();
    let cut_named: usize = turns.iter().map(|m| m.named_more).sum();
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
    fn render(&self) -> String {
        let asked = if self.asked.is_empty() {
            "(what was asked there was not read)".to_string()
        } else {
            format!("\"{}\"", self.asked)
        };
        format!(
            "{}, chat {}: {asked}",
            minute(self.time.as_deref()),
            self.session
        )
    }
}

impl WorkPlace {
    /// `repo <path>, <time>, chat <id>: "<asked>"`.
    pub fn render_line(&self) -> String {
        format!(
            "{} {}{}, {}",
            self.kind,
            self.path,
            gone(self.exists),
            self.last.render()
        )
    }
}

impl RecentWork {
    /// The places, one line each with their newest files below.
    pub fn render_places(&self) -> String {
        let mut s = String::new();
        for p in &self.places {
            let _ = writeln!(s, "{}", p.render_line());
            for f in p.files.iter().take(TEXT_FILES) {
                let rel = f
                    .path
                    .strip_prefix(&p.path)
                    .map_or(f.path.as_str(), |r| r.trim_start_matches('/'));
                let last = if f.last == p.last {
                    String::new()
                } else if f.last.session == p.last.session && f.last.position == p.last.position {
                    format!(", {}", minute(f.last.time.as_deref()))
                } else {
                    format!(", {}", f.last.render())
                };
                let named = if f.only_named {
                    " [named in a command]"
                } else {
                    ""
                };
                let _ = writeln!(s, "  {rel}{named}{}{last}", gone(f.exists));
            }
            if p.files_total > TEXT_FILES {
                let _ = writeln!(s, "  +{} more files", p.files_total - TEXT_FILES);
            }
        }
        s
    }

    pub fn render_text(&self) -> String {
        let mut s = if self.places.is_empty() {
            "nothing found in what the chats worked on; a file no chat wrote with its file tools or named in a command is not listed here\n".to_string()
        } else {
            format!(
                "{} place{}, {}newest first{}{}\n",
                self.places_total,
                if self.places_total == 1 { "" } else { "s" },
                if self.places.iter().all(|p| p.by_path) {
                    ""
                } else {
                    "matching paths before matching words, "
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
        if self.left_out > 0 {
            let _ = writeln!(
                s,
                "left out: {} paths in temporary folders or the client's own folder",
                self.left_out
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
