//! Registering sessions: the spool a hook writes to, the queue the sweep
//! folds it into, and the transcript roots the sweep lists.
//!
//! `mark` takes no lock and reads no transcript: it writes one small spool
//! file with exclusive create and ends. Everything else runs under the
//! data folder's write lock: the sweep folds the spool into the queue,
//! lists the configured roots for transcripts the hook missed and takes a
//! short look at new ones; a note folds the spool too before it acts.
//! Reading tools fold the spool in memory and write nothing.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use europenny_intake::{JournalEntry, JournalLock};
use serde::{Deserialize, Serialize};

use crate::client::{Client, FoundClient, found_clients, list_transcripts};
use crate::error::{SessionError, io_err};
use crate::names::{root_problem, session_id_problem, transcript_path_problem};
use crate::onboarding::Outside;
use crate::transcript::{Probe, probe, read_transcript_file_at};

/// The folder below `_europenny` that holds everything of this crate.
pub const SESSIONS_DIR: &str = "sessions";
/// The queue, relative to the data folder.
pub const QUEUE_FILE: &str = "_europenny/sessions/queue.jsonl";
const QUEUE_NAME: &str = "queue.jsonl";
const SPOOL_DIR: &str = "spool";
/// The environment variable a reading run sets: `session mark` and
/// `session sweep` then do nothing.
pub const RUN_ENV: &str = "EUROPENNY_SESSION_RUN";

/// True when a reading run set [`RUN_ENV`]: nobody is there to ask.
pub fn in_reading_run() -> bool {
    std::env::var_os(RUN_ENV).is_some_and(|v| !v.is_empty())
}
/// The most bytes of hook input `mark` reads.
pub const MAX_HOOK_INPUT: usize = 64 * 1024;
/// The most bytes the sweep reads of one new transcript to decide whether
/// it is one at all.
pub(crate) const PROBE_BYTES: u64 = 4 * 1024 * 1024;
/// The most bytes one sweep reads for such looks in all.
const PROBE_TOTAL: u64 = 64 * 1024 * 1024;
/// The largest spool file read.
const MAX_SPOOL_BYTES: u64 = 64 * 1024;

/// Where a registered session stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Registered, not read yet (or grown since it was read).
    New,
    /// A session noted it.
    Read,
    /// It cannot be read as a transcript: `reason` says why.
    Unreadable,
    /// The transcript is no longer at its path.
    Gone,
    /// The reading run's own session: never queued for reading.
    Own,
    /// A hook named a transcript outside the configured roots: never read.
    Refused,
    /// Noted before, and the part its notes read is not what it was: the
    /// transcript was rewritten or shrank. Only an attended session re-reads
    /// it (`reread: true`); not counted as unread.
    Rewritten,
    /// The transcript is gone, and the tool's archive keeps the person's
    /// typed messages: read from there, counted as unread.
    Archived,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::New => "new",
            State::Read => "read",
            State::Unreadable => "unreadable",
            State::Gone => "gone",
            State::Own => "own",
            State::Refused => "refused",
            State::Rewritten => "rewritten",
            State::Archived => "archived",
        }
    }

    /// New, unreadable or archived: a place where the record may be behind.
    pub fn is_unread(self) -> bool {
        matches!(self, State::New | State::Unreadable | State::Archived)
    }
}

/// One line of the queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueueEntry {
    pub session_id: String,
    /// The transcript path as the hook or the sweep gave it.
    pub transcript: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// When it was first registered.
    pub first_seen: String,
    /// When a hook or the sweep last registered it.
    pub last_marked: String,
    /// Size of the transcript when last registered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Modification time of the transcript then (RFC 3339, UTC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,
    /// Size and time in one: what a note is bound to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stamp: Option<String>,
    pub state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// When a session last noted it; kept when it goes back to new.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noted: Option<String>,
    /// The stamp that note was bound to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noted_stamp: Option<String>,
    /// How far the last note read: bytes of the transcript, and the last
    /// typed position within them. A session that grew beyond is new
    /// again, partly read: from the next position on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_position: Option<usize>,
    /// The stamp the sweep last looked at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probed: Option<String>,
    /// `hook`, `sweep` or `note`: who registered it first.
    pub source: String,
    /// The transcript's stat stamp when the tool's archive last took it in:
    /// the sweep archives it again only when the stamp differs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<String>,
    /// The reader version ([`crate::PARSER_VERSION`]) the archive last took
    /// it in by: the sweep takes it in again under a newer one, also when
    /// the stamp is the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_parser: Option<u32>,
    /// The last typed position the archive holds (its latest stretch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_position: Option<usize>,
    /// When the person deleted the session's archive (`session forget`):
    /// it is never archived again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forgotten: Option<String>,
    /// Bytes of the transcript the archive never took in before the
    /// transcript went: what was typed there is lost. Set when found and
    /// never cleared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lost_bytes: Option<u64>,
    /// From when its typed messages are read, fixed when it is first
    /// registered and never moved: under a learned root the time that root
    /// was learned, from a configured root all of it. Absent on an entry
    /// registered before this was kept ([`entry_read_from`] decides).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_from: Option<ReadFrom>,
}

/// From when a chat's typed messages are read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ReadFrom {
    /// All of it (a configured root, or a chat noted before the time was
    /// kept).
    Whole,
    /// What was typed from this moment on (UTC, RFC 3339).
    Since(String),
}

impl ReadFrom {
    /// The moment, if there is one.
    pub fn since(&self) -> Option<&str> {
        match self {
            ReadFrom::Whole => None,
            ReadFrom::Since(s) => Some(s),
        }
    }
}

/// Size and time of a transcript as stat gives them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stat {
    pub size: u64,
    pub modified: Option<String>,
    /// `<size>-<seconds>.<nanoseconds>`.
    pub stamp: String,
}

/// The stat of a regular file, not following a link; `None` for anything
/// else or when it cannot be read.
pub fn stat(path: &Path) -> Option<Stat> {
    let m = std::fs::symlink_metadata(path).ok()?;
    (m.is_file() && !m.file_type().is_symlink()).then(|| stat_at(path, &m))
}

/// The stat of the transcript at `path` with its metadata read: of a packed
/// one, what the plain file's was ([`crate::packed`]).
pub(crate) fn stat_at(path: &Path, m: &std::fs::Metadata) -> Stat {
    sized(m, crate::packed::content_size(path, m))
}

/// The stat of metadata already read.
pub fn stat_of(m: &std::fs::Metadata) -> Stat {
    sized(m, m.len())
}

fn sized(m: &std::fs::Metadata, size: u64) -> Stat {
    let t = m.modified().ok();
    let since = t.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    Stat {
        size,
        modified: t.map(|t| {
            chrono::DateTime::<chrono::Utc>::from(t)
                .format("%Y-%m-%dT%H:%M:%SZ")
                .to_string()
        }),
        stamp: match since {
            Some(d) => format!("{size}-{}.{:09}", d.as_secs(), d.subsec_nanos()),
            None => format!("{size}-0"),
        },
    }
}

/// What a hook wrote: one registration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpoolMark {
    pub session_id: String,
    pub transcript: String,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub event: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    pub marked: String,
    #[serde(default)]
    pub size: Option<u64>,
    #[serde(default)]
    pub modified: Option<String>,
    #[serde(default)]
    pub stamp: Option<String>,
    /// Written while `EUROPENNY_SESSION_RUN` was set: the reading run's own
    /// session, registered as `own` and never queued for reading.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own: bool,
    /// Why the transcript is not registered for reading (a path outside
    /// the configured roots). Such a transcript is never read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

/// The time format of the queue: sorts as text.
pub fn now_text() -> String {
    chrono::Utc::now()
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

/// The registration in a hook's JSON (`session_id`, `transcript_path`,
/// `cwd`, `hook_event_name`, `reason`; unknown fields ignored), or why it
/// is not one. A pure decision on the bytes.
pub fn parse_hook_input(input: &[u8], now: &str) -> Result<SpoolMark, String> {
    if input.len() > MAX_HOOK_INPUT {
        return Err(format!(
            "the hook input is longer than {MAX_HOOK_INPUT} bytes"
        ));
    }
    let v: serde_json::Value =
        serde_json::from_slice(input).map_err(|e| format!("the hook input is not JSON: {e}"))?;
    let obj = v.as_object().ok_or("the hook input is not a JSON object")?;
    let text = |k: &str| {
        obj.get(k).and_then(serde_json::Value::as_str).map(|s| {
            europenny_facts::one_line(s)
                .chars()
                .take(200)
                .collect::<String>()
        })
    };
    let raw = |k: &str| {
        obj.get(k)
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    };
    let id = raw("session_id").ok_or("the hook input has no session_id")?;
    if let Some(p) = session_id_problem(&id) {
        return Err(p);
    }
    let path = raw("transcript_path").ok_or("the hook input has no transcript_path")?;
    if let Some(p) = transcript_path_problem(&path) {
        return Err(p);
    }
    Ok(SpoolMark {
        session_id: id,
        transcript: path,
        cwd: raw("cwd").filter(|c| !c.chars().any(char::is_control)),
        event: text("hook_event_name"),
        reason: text("reason"),
        marked: now.to_string(),
        size: None,
        modified: None,
        stamp: None,
        own: false,
        refused: None,
    })
}

/// True when `path` lies below one of `roots`, compared component by
/// component (case-insensitively on Windows), without touching the disk.
/// A path with `.` or `..` components is never below a root. A pure
/// decision on strings.
pub fn below_root(path: &str, roots: &[String]) -> bool {
    use std::path::Component;
    let comps = |p: &str| -> Option<Vec<String>> {
        let mut out = Vec::new();
        for c in Path::new(p).components() {
            match c {
                Component::CurDir | Component::ParentDir => return None,
                Component::RootDir => out.push("/".to_string()),
                Component::Prefix(x) => out.push(x.as_os_str().to_string_lossy().into_owned()),
                Component::Normal(x) => out.push(x.to_string_lossy().into_owned()),
            }
        }
        Some(out)
    };
    let same = |a: &str, b: &str| {
        if cfg!(windows) {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        }
    };
    let Some(p) = comps(path) else {
        return false;
    };
    roots.iter().any(|r| {
        root_problem(r).is_none()
            && comps(r).is_some_and(|rc| {
                !rc.is_empty() && p.len() > rc.len() && rc.iter().zip(&p).all(|(a, b)| same(a, b))
            })
    })
}

/// The first link (a symbolic link or a junction) on the way from the
/// root that holds `path` down to `path`, the root included; `None` when
/// there is none or `path` is below no root. Stops at the first part that
/// does not exist.
pub fn link_on_the_way(path: &str, roots: &[String]) -> Option<String> {
    let root = roots
        .iter()
        .filter(|r| below_root(path, std::slice::from_ref(*r)))
        .max_by_key(|r| Path::new(r.as_str()).components().count())?;
    let depth = Path::new(root.as_str()).components().count();
    let mut cur = PathBuf::new();
    for (i, c) in Path::new(path).components().enumerate() {
        cur.push(c.as_os_str());
        if i + 1 < depth {
            continue;
        }
        match std::fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() => return Some(europenny_intake::shown(&cur)),
            Ok(_) => {}
            Err(_) => return None,
        }
    }
    None
}

/// Register a session from a hook's JSON: one spool file, written under a
/// temporary name and renamed into place, so a sweep never sees it half
/// written and nothing existing is ever written. Takes no lock and reads
/// no transcript (only its size and time, and only below a configured
/// root, or below a root learned from the hooks when none is configured:
/// another path is recorded as refused, with the fix, and never looked
/// at). A missing data folder is made when its parent exists. With
/// `own` (the reading run's variable is set) the session is registered as
/// the reading run's own. The spool file written.
pub fn mark(data_dir: &Path, input: &[u8], now: &str, own: bool) -> Result<PathBuf, SessionError> {
    mark_start(data_dir, input, now, own).map(|m| m.spool)
}

/// What [`mark_start`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkStart {
    /// The spool file written.
    pub spool: PathBuf,
    /// The line a starting session is told ([`start_line`]).
    pub line: Option<String>,
    /// True when the data folder was made by this call.
    pub made: bool,
    /// What the person is told, at the first registered start of a chat on
    /// a data folder europenny was never on before, and never again.
    pub person: Option<String>,
    /// False when the transcript was refused: `line` says why.
    pub registered: bool,
}

/// [`mark_start_with`] without a state folder.
pub fn mark_start(
    data_dir: &Path,
    input: &[u8],
    now: &str,
    own: bool,
) -> Result<MarkStart, SessionError> {
    mark_start_with(data_dir, input, now, own, None)
}

/// [`mark`], with the line a starting session is told and whether the
/// data folder was made just now. `state` is the person's state folder: a
/// chat folder learned now is read from when they agreed to there
/// ([`crate::read_past`]).
pub fn mark_start_with(
    data_dir: &Path,
    input: &[u8],
    now: &str,
    own: bool,
    state: Option<&Path>,
) -> Result<MarkStart, SessionError> {
    let mut m = parse_hook_input(input, now).map_err(SessionError::refused)?;
    // A data folder that does not exist yet is made (its parent must
    // exist), with its _europenny folder: the first chat sets it up.
    let made = crate::setup::ensure_data_dir(data_dir)?;
    m.own = own;
    let mut note = None;
    if !own {
        // The roots: the configured ones, else the ones learned from the
        // hooks, this one included.
        let mut settings = configured_sessions(data_dir);
        // A key this version does not know does not cost the registration
        // when the rest of the settings can be used; it is said.
        let mut unknown = None;
        if let Err(e) = &settings
            && let Some(c) = known_settings(data_dir)
        {
            unknown = Some(settings_refusal(e));
            settings = Ok(c);
        }
        let roots = match settings {
            Err(e) => Err(settings_refusal(&e)),
            Ok(c) if !c.roots.is_empty() => {
                if below_root(&m.transcript, &c.roots) {
                    Ok(c.roots)
                } else {
                    Err(crate::setup::refusal(
                        "the transcript is not below a root named in [sessions] roots of _europenny/europenny.toml",
                        "add the folder that holds this chat's project folder to those roots",
                    ))
                }
            }
            Ok(_) => {
                let h = crate::setup::learn_from_hook(
                    data_dir,
                    &m.transcript,
                    &m.session_id,
                    now,
                    state,
                );
                note = h.note;
                h.roots
            }
        };
        if let Some(u) = unknown {
            note = Some(match note {
                Some(n) => format!("{u}. {n}"),
                None => u,
            });
        }
        match roots {
            Err(why) => m.refused = Some(why),
            Ok(roots) => {
                if let Some(l) = link_on_the_way(&m.transcript, &roots) {
                    m.refused = Some(crate::setup::refusal(
                        &format!(
                            "the transcript path passes through a link ({l}), which may lead outside the transcript root, so it is not read"
                        ),
                        "name the folder the link leads to in [sessions] roots of _europenny/europenny.toml in the data folder",
                    ));
                } else if let Some(s) = stat(Path::new(&m.transcript)) {
                    m.size = Some(s.size);
                    m.modified = s.modified;
                    m.stamp = Some(s.stamp);
                }
            }
        }
    }
    let dir = europenny_intake::tool_subdir(data_dir, &[SESSIONS_DIR, SPOOL_DIR])
        .map_err(SessionError::refused)?;
    let bytes = serde_json::to_vec(&m).map_err(|e| SessionError::refused(e.to_string()))?;
    let spool = write_new(&dir, &m.session_id, &bytes)?;
    let line = start_line(&m, own, note.as_deref());
    let person = (line.is_some() && m.refused.is_none())
        .then(|| {
            // With a key this version does not know, what is known counts.
            let copies = configured_sessions(data_dir)
                .ok()
                .or_else(|| known_settings(data_dir))
                .is_none_or(|c| c.archive_on());
            crate::setup::tell_person_once(data_dir, made, copies)
        })
        .flatten();
    Ok(MarkStart {
        spool,
        line,
        person,
        made,
        registered: m.refused.is_none(),
    })
}

/// The one line `session mark` prints for a session that starts (hook
/// event `SessionStart`): its own id, or that it is not registered, why,
/// and the fix; `note` (a learned-roots file set aside) is added. `None`
/// for every other event and under the reading run's variable (`own`).
pub fn start_line(m: &SpoolMark, own: bool, note: Option<&str>) -> Option<String> {
    if own || m.event.as_deref() != Some("SessionStart") {
        return None;
    }
    let mut line = match &m.refused {
        None => format!(
            "europenny: this chat is session {}; record what the person decides with session_note (session_guide).",
            m.session_id
        ),
        Some(why) => format!(
            "europenny: this chat (session {}) is not registered, so what is decided here is not collected: {why}.",
            m.session_id
        ),
    };
    if let Some(n) = note {
        line.push_str(&format!(" Note: {n}."));
    }
    Some(europenny_facts::one_line(&line))
}

/// Why `[sessions]` cannot be used, with the fix.
fn settings_refusal(e: &SessionError) -> String {
    crate::setup::refusal(
        &format!("the settings cannot be read ({e})"),
        "correct [sessions] in _europenny/europenny.toml in the data folder",
    )
}

/// The line for a starting session whose registration failed outright
/// (`why`: the data folder cannot be made or written, or the hook input
/// is not understood), with the fix unless `why` holds it (files of a newer
/// version); `None` unless the input names the
/// event `SessionStart`. A pure decision on the bytes.
pub fn start_refusal(input: &[u8], why: &str, own: bool) -> Option<String> {
    if own {
        return None;
    }
    let v: serde_json::Value = serde_json::from_slice(input).ok()?;
    if v.get("hook_event_name").and_then(serde_json::Value::as_str) != Some("SessionStart") {
        return None;
    }
    let id = v
        .get("session_id")
        .and_then(serde_json::Value::as_str)
        .filter(|s| session_id_problem(s).is_none());
    let fix = if parse_hook_input(input, "").is_err() {
        "update europenny: this Claude Code sends hook input it does not read"
    } else {
        "set the data folder of the europenny plugin to a folder that exists, or one whose parent exists, and that can be written"
    };
    let own_fix =
        why.contains(europenny_facts::NEWER_VERSION) || why.contains(crate::client::CLIENTS_FILE);
    let fix = if own_fix {
        String::new()
    } else {
        format!("; to fix it, {fix}")
    };
    let who = id.map_or("this chat".to_string(), |i| {
        format!("this chat (session {i})")
    });
    Some(europenny_facts::one_line(&format!(
        "europenny: {who} is not registered, so what is decided here is not collected: {why}{fix}."
    )))
}

/// The prefix of a spool file still being written.
pub const SPOOL_TMP_PREFIX: &str = ".tmp-";
/// How long a temporary spool file is left alone as one being written.
const SPOOL_TMP_GRACE: std::time::Duration = std::time::Duration::from_secs(60);

/// Write `bytes` as a new spool file in `dir`: first under a temporary name
/// made with exclusive create, then renamed to a fresh final name that does
/// not exist. A name that exists (a link included) is never opened.
fn write_new(dir: &Path, id: &str, bytes: &[u8]) -> Result<PathBuf, SessionError> {
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let short: String = id.chars().take(36).collect();
    for _ in 0..16 {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let name = format!("{nanos}-{}-{n}-{short}.json", std::process::id());
        let tmp = dir.join(format!("{SPOOL_TMP_PREFIX}{name}"));
        let path = dir.join(&name);
        if std::fs::symlink_metadata(&path).is_ok() {
            continue;
        }
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Ok(mut f) => {
                let r = f.write_all(bytes).and_then(|()| f.sync_all());
                drop(f);
                let r = r.and_then(|()| {
                    if std::fs::symlink_metadata(&path).is_ok() {
                        Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists))
                    } else {
                        std::fs::rename(&tmp, &path)
                    }
                });
                if let Err(e) = r {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(io_err(&path)(e));
                }
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(io_err(&tmp)(e)),
        }
    }
    Err(SessionError::refused(
        "no free spool file name after 16 tries",
    ))
}

/// The queue as read: its entries and the lines that did not parse (kept
/// as they are when the queue is written again, and reported).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueueFile {
    pub entries: Vec<QueueEntry>,
    pub bad_lines: Vec<String>,
}

/// A plain file's text below the tool folder: `None` when missing; a link
/// is refused.
pub(crate) fn read_own_file(path: &Path) -> Result<Option<String>, SessionError> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_err(path)(e)),
        Ok(m) if m.file_type().is_symlink() || !m.is_file() => {
            return Err(SessionError::refused(format!(
                "{} is a link or not a regular file; it is not read",
                europenny_intake::shown(path)
            )));
        }
        Ok(_) => {}
    }
    std::fs::read_to_string(path)
        .map(Some)
        .map_err(io_err(path))
}

fn queue_path(data_dir: &Path) -> PathBuf {
    data_dir
        .join("_europenny")
        .join(SESSIONS_DIR)
        .join(QUEUE_NAME)
}

/// Read the queue; a missing queue is empty. A line with a field or
/// a value this version does not know is an error: taken for a damaged one, its chat
/// would be registered a second time.
pub fn read_queue(data_dir: &Path) -> Result<QueueFile, SessionError> {
    let mut q = QueueFile::default();
    let Some(text) = read_own_file(&queue_path(data_dir))? else {
        return Ok(q);
    };
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        match serde_json::from_str::<QueueEntry>(line) {
            Ok(e) if session_id_problem(&e.session_id).is_none() => q.entries.push(e),
            Err(e) if europenny_facts::is_newer_data(&e.to_string()) => {
                return Err(SessionError::refused(europenny_facts::newer_version(
                    QUEUE_FILE,
                    &e.to_string(),
                )));
            }
            _ => q.bad_lines.push(line.to_string()),
        }
    }
    // Here, so that nothing that decides on an entry can miss it.
    let marked: Vec<QueueEntry> = q
        .entries
        .iter()
        .filter(|e| e.forgotten.is_some())
        .cloned()
        .collect();
    for e in &mut q.entries {
        if e.forgotten.is_none() {
            e.forgotten = thread_forgotten(&marked, &e.session_id);
        }
    }
    Ok(q)
}

/// When the person had the thread of the chat `id` forgotten: a thread that
/// was set back goes on as `<thread>_<rollout>` and can repeat the turns
/// from before, so a mark on any of its chats stands for all. A pure
/// decision.
pub(crate) fn thread_forgotten(entries: &[QueueEntry], id: &str) -> Option<String> {
    let thread = crate::client::thread_of(id);
    entries
        .iter()
        .filter(|e| crate::client::thread_of(&e.session_id) == thread)
        .find_map(|e| e.forgotten.clone())
}

/// The queue as text, one line per entry, then the lines kept as they were.
fn queue_text(q: &QueueFile) -> Result<String, SessionError> {
    let mut s = String::new();
    for e in &q.entries {
        s.push_str(&serde_json::to_string(e).map_err(|e| SessionError::refused(e.to_string()))?);
        s.push('\n');
    }
    for l in &q.bad_lines {
        s.push_str(l);
        s.push('\n');
    }
    Ok(s)
}

/// The spool as read: the marks with their file names, the names of files
/// that are not marks (moved to `spool/bad/` by the next write), the
/// files still being written and the entries left alone (links, folders).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Spool {
    pub marks: Vec<(String, SpoolMark)>,
    pub bad: Vec<String>,
    /// Temporary files younger than a minute: a mark being written.
    pub in_progress: usize,
    /// Links and folders in the spool: never read, moved or removed.
    pub left: usize,
}

/// The folder below `_europenny/sessions/spool` that bad files go to.
pub const SPOOL_BAD_DIR: &str = "bad";

fn spool_dir(data_dir: &Path) -> PathBuf {
    data_dir
        .join("_europenny")
        .join(SESSIONS_DIR)
        .join(SPOOL_DIR)
}

/// The entries of the spool folder (names only), without reading any:
/// what the overview counts. A missing folder is empty; the `bad` folder
/// and temporary files are not counted.
pub fn spool_waiting(data_dir: &Path) -> usize {
    std::fs::read_dir(spool_dir(data_dir)).map_or(0, |rd| {
        rd.filter_map(Result::ok)
            .filter(|e| {
                let n = e.file_name();
                let n = n.to_string_lossy();
                n != SPOOL_BAD_DIR && !n.starts_with(SPOOL_TMP_PREFIX)
            })
            .count()
    })
}

/// Read the spool folder; a missing one is empty. Links and folders in it
/// are left alone and counted; a temporary file younger than a minute is a
/// mark being written and is left alone too.
pub fn read_spool(data_dir: &Path) -> Result<Spool, SessionError> {
    let dir = spool_dir(data_dir);
    let mut s = Spool::default();
    match std::fs::symlink_metadata(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(s),
        Err(e) => return Err(io_err(&dir)(e)),
        Ok(m) if m.file_type().is_symlink() || !m.is_dir() => {
            return Err(SessionError::refused(format!(
                "{} is a link or not a folder; it is not read",
                europenny_intake::shown(&dir)
            )));
        }
        Ok(_) => {}
    }
    let mut names: Vec<(String, PathBuf)> = std::fs::read_dir(&dir)
        .map_err(io_err(&dir))?
        .filter_map(Result::ok)
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .collect();
    names.sort();
    for (name, path) in names {
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            if name != SPOOL_BAD_DIR {
                s.left += 1;
            }
            continue;
        }
        if name.starts_with(SPOOL_TMP_PREFIX) {
            let young = tmp_is_young(meta.modified().ok(), std::time::SystemTime::now());
            if young {
                s.in_progress += 1;
            } else {
                s.bad.push(name);
            }
            continue;
        }
        let mark = (meta.len() <= MAX_SPOOL_BYTES)
            .then(|| std::fs::read(&path).ok())
            .flatten()
            .and_then(|b| serde_json::from_slice::<SpoolMark>(&b).ok())
            .filter(|m| {
                session_id_problem(&m.session_id).is_none()
                    && transcript_path_problem(&m.transcript).is_none()
            });
        match mark {
            Some(m) if name.ends_with(".json") => s.marks.push((name, m)),
            _ => s.bad.push(name),
        }
    }
    Ok(s)
}

/// What registering a transcript changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Registered {
    None,
    Added,
    /// Known, with a new size or time.
    Updated,
    /// It was read, unreadable or gone and has changed: new again.
    BackToNew,
}

/// Register `id` at `transcript` with what stat said, at `when`, by
/// `source`. A pure decision on the entries: a new id is added as new; a
/// known one takes the newer size and time, and goes back to new when it
/// was read, unreadable or gone (a read session keeps its earlier note).
/// The reading run's own session stays its own. An older registration
/// (a smaller size) changes nothing but the time.
#[allow(clippy::too_many_arguments)]
pub fn register(
    entries: &mut Vec<QueueEntry>,
    id: &str,
    transcript: &str,
    cwd: Option<&str>,
    st: Option<&Stat>,
    when: &str,
    source: &str,
) -> Registered {
    let Some(e) = entries.iter_mut().find(|e| e.session_id == id) else {
        let forgotten = thread_forgotten(entries, id);
        entries.push(QueueEntry {
            session_id: id.to_string(),
            transcript: transcript.to_string(),
            cwd: cwd.map(str::to_string),
            first_seen: when.to_string(),
            last_marked: when.to_string(),
            size: st.map(|s| s.size),
            modified: st.and_then(|s| s.modified.clone()),
            stamp: st.map(|s| s.stamp.clone()),
            state: State::New,
            reason: None,
            noted: None,
            noted_stamp: None,
            read_bytes: None,
            read_position: None,
            probed: None,
            source: source.to_string(),
            archived: None,
            archived_parser: None,
            archived_position: None,
            forgotten,
            lost_bytes: None,
            read_from: None,
        });
        return Registered::Added;
    };
    if when > e.last_marked.as_str() {
        e.last_marked = when.to_string();
    }
    if e.cwd.is_none() {
        e.cwd = cwd.map(str::to_string);
    }
    if e.state == State::Own {
        return Registered::None;
    }
    let Some(s) = st else {
        return Registered::None;
    };
    // A hook's mark may be older than what is known; the sweep's own look
    // is the file as it is now, so a smaller size there is a shrink.
    let older = source != "sweep" && e.size.is_some_and(|old| s.size < old);
    if older || e.stamp.as_deref() == Some(s.stamp.as_str()) {
        return Registered::None;
    }
    e.transcript = transcript.to_string();
    e.size = Some(s.size);
    e.modified.clone_from(&s.modified);
    e.stamp = Some(s.stamp.clone());
    if matches!(
        e.state,
        State::Read | State::Unreadable | State::Gone | State::Refused | State::Archived
    ) {
        e.state = State::New;
        e.reason = None;
        Registered::BackToNew
    } else {
        Registered::Updated
    }
}

/// Fold spool marks into the entries, oldest mark first. A mark of the
/// reading run makes its session `own`; a refused mark registers the
/// session as `refused` unless it is known otherwise.
fn fold(entries: &mut Vec<QueueEntry>, marks: &[(String, SpoolMark)]) -> usize {
    let mut sorted: Vec<&SpoolMark> = marks.iter().map(|(_, m)| m).collect();
    sorted.sort_by(|a, b| a.marked.cmp(&b.marked));
    let mut changed = 0;
    for m in sorted {
        let st = match (m.size, &m.stamp, &m.refused, m.own) {
            (Some(size), Some(stamp), None, false) => Some(Stat {
                size,
                modified: m.modified.clone(),
                stamp: stamp.clone(),
            }),
            _ => None,
        };
        let c = register(
            entries,
            &m.session_id,
            &m.transcript,
            m.cwd.as_deref(),
            st.as_ref(),
            &m.marked,
            "hook",
        );
        if c != Registered::None {
            changed += 1;
        }
        let Some(e) = entries.iter_mut().find(|e| e.session_id == m.session_id) else {
            continue;
        };
        if m.own && e.state != State::Own {
            e.state = State::Own;
            e.reason = Some("the reading run's own session (EUROPENNY_SESSION_RUN was set)".into());
            changed += 1;
        } else if let Some(r) = &m.refused
            && e.stamp.is_none()
            && matches!(e.state, State::New | State::Unreadable)
        {
            e.state = State::Refused;
            e.reason = Some(r.clone());
            changed += 1;
        }
        // A compaction proves that something was typed; a chat that only
        // began, or ended too, may hold nothing.
        if e.stamp.is_none() && matches!(e.state, State::New | State::Gone) {
            let compacted = m.event.as_deref() == Some("PreCompact")
                || e.reason.as_deref() == Some(COMPACTED_UNSEEN);
            e.state = if compacted { State::Gone } else { State::New };
            e.reason = compacted.then(|| COMPACTED_UNSEEN.to_string());
        }
    }
    changed
}

/// The queue with the spool folded in, in memory: what reading tools show.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueueView {
    pub entries: Vec<QueueEntry>,
    /// Marks in the spool that no sweep has folded yet.
    pub pending_marks: usize,
    pub bad_lines: usize,
    /// Spool files that are not marks (moved to `spool/bad/` by the next
    /// write), and links or folders left in the spool.
    pub bad_spool: usize,
    /// Marks still being written.
    pub in_progress: usize,
    /// Files in `spool/bad/`: kept for a look, never read again.
    pub bad_kept: usize,
    /// Chats that are in the queue and not open to any view, with why
    /// ([`closed`]). Not among `entries`.
    pub closed: Vec<(QueueEntry, String)>,
    /// What keeps chats from being read: a line each ([`Coverage::notes`]).
    pub notes: Vec<String>,
}

/// The characters of a session id an answer shows where they name one
/// session.
pub(crate) const SHORT_ID: usize = 8;

impl QueueView {
    /// The entry of a session, by its id or by a start of it, at least
    /// [`SHORT_ID`] characters long, that no other session has.
    pub fn find(&self, id: &str) -> Option<&QueueEntry> {
        let whole = self.entries.iter().find(|e| e.session_id == id);
        let mut starts = self
            .entries
            .iter()
            .filter(|e| id.len() >= SHORT_ID && e.session_id.starts_with(id));
        whole.or_else(|| starts.next().filter(|_| starts.next().is_none()))
    }

    /// Why the chat `id` is not open, when it is in the queue and is not.
    pub fn closed_why(&self, id: &str) -> Option<&str> {
        let mut of = self.closed.iter().filter(|(e, _)| {
            e.session_id == id || (id.len() >= SHORT_ID && e.session_id.starts_with(id))
        });
        of.next().map(|(_, why)| why.as_str())
    }

    /// Chats registered at their start that have not written a transcript:
    /// running with nothing typed yet, or closed that way. Neither unread
    /// nor gone, and after a day not among the entries any more.
    pub fn not_started(&self) -> usize {
        self.entries.iter().filter(|e| not_started(e)).count()
    }

    fn with_state(&self, s: State) -> Vec<&QueueEntry> {
        let mut v: Vec<&QueueEntry> = self.entries.iter().filter(|e| e.state == s).collect();
        v.sort_by(|a, b| newest(b).cmp(newest(a)));
        v
    }

    /// Sessions not yet read (new or unreadable), newest first.
    pub fn unread(&self) -> Vec<&QueueEntry> {
        let mut v: Vec<&QueueEntry> = self
            .entries
            .iter()
            .filter(|e| e.state.is_unread() && !not_started(e))
            .collect();
        v.sort_by(|a, b| newest(b).cmp(newest(a)));
        v
    }

    /// Sessions whose transcript is gone, newest first.
    pub fn gone(&self) -> Vec<&QueueEntry> {
        self.with_state(State::Gone)
    }

    /// Sessions a hook named outside the configured roots, newest first.
    pub fn refused(&self) -> Vec<&QueueEntry> {
        self.with_state(State::Refused)
    }

    /// How many are read.
    pub fn read_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.state == State::Read)
            .count()
    }

    /// The counts every coverage line is made of.
    pub fn coverage(&self, roots: usize) -> Coverage {
        let unread = self.unread();
        Coverage {
            registered: self.entries.len(),
            unread: unread.iter().filter(|e| !partly_read(e)).count(),
            partly_read: unread.iter().filter(|e| partly_read(e)).count(),
            unread_since: unread.iter().map(|e| newest(e).to_string()).min(),
            gone_unread: gone_unread(&self.entries),
            refused: self.refused().len(),
            rewritten: self.with_state(State::Rewritten).len(),
            archived: self.with_state(State::Archived).len(),
            lost_end: self
                .entries
                .iter()
                .filter(|e| e.lost_bytes.is_some())
                .count(),
            waiting: self.pending_marks,
            roots,
            notes: self.notes.clone(),
        }
    }

    /// The unread count and the date of the oldest unread one; `None` when
    /// nothing is unread.
    pub fn unread_line(&self) -> Option<String> {
        self.coverage(1).unread_line()
    }
}

/// True when a temporary spool file may still be being written: its time
/// is known, not in the future, and less than [`SPOOL_TMP_GRACE`] ago. A
/// pure decision.
pub fn tmp_is_young(modified: Option<std::time::SystemTime>, now: std::time::SystemTime) -> bool {
    modified
        .and_then(|t| now.duration_since(t).ok())
        .is_some_and(|age| age < SPOOL_TMP_GRACE)
}

/// True when a session went away before a note read all of it: never
/// noted, or grown since its note.
pub fn gone_before_read(e: &QueueEntry) -> bool {
    e.state == State::Gone
        && (e.noted.is_none()
            || match e.read_bytes {
                Some(r) => e.size.is_some_and(|s| s > r),
                None => e.noted_stamp != e.stamp,
            })
}

/// True when a session was noted up to a point and has grown since: new
/// again, from the position after [`QueueEntry::read_position`] on.
pub fn partly_read(e: &QueueEntry) -> bool {
    e.state.is_unread() && e.noted.is_some() && e.read_bytes.is_some()
}

/// What a transcript holds beyond the part its notes read, decided on the
/// transcript as read now. A pure decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Beyond {
    /// No typed message of the person beyond the noted part (no whole line,
    /// or only the assistant and tool lines): nothing to note.
    Nothing,
    /// Typed messages beyond it: the session has an unread part.
    Typed,
    /// The noted part is not what it was: the transcript was rewritten or
    /// shrank, so positions may have changed.
    Rewritten,
}

/// Why a session's positions are not trusted: said by the digest, the queue
/// and a refused note alike.
pub const REWRITTEN: &str = "this transcript was rewritten since it was noted: positions may have changed; earlier records are kept";

/// The part of the transcript the notes of an entry read: its length and
/// hash, when the entry carries them (a note of the current form).
pub fn noted_part(e: &QueueEntry) -> Option<(u64, String)> {
    let (n, h) = crate::transcript::parse_stamp(e.noted_stamp.as_deref()?)?;
    (e.read_bytes == Some(n)).then_some((n, h))
}

/// What lies beyond `n` bytes hashed `hash` in `t`, which was read with
/// `n` among its marks. A message the person took back is nothing to note.
pub fn beyond_noted(t: &crate::transcript::Transcript, n: u64, hash: &str) -> Beyond {
    if t.hash_at(n) != Some(hash) {
        Beyond::Rewritten
    } else if t.messages.iter().any(|m| m.end > n && !m.taken_back) {
        Beyond::Typed
    } else {
        Beyond::Nothing
    }
}

/// Settle an entry on what lies beyond its noted part: with nothing typed
/// beyond, it is read and the read part reaches as far as `t` was read;
/// typed messages beyond leave it new with an unread part; a rewritten one
/// has its own state, `rewritten`, with the reason. A pure decision on the
/// entry.
pub fn settle_beyond(e: &mut QueueEntry, t: &crate::transcript::Transcript, b: Beyond) {
    match b {
        Beyond::Nothing => {
            e.state = State::Read;
            e.reason = None;
            if e.read_bytes.is_none_or(|r| t.read_bytes > r) {
                e.read_bytes = Some(t.read_bytes);
                e.noted_stamp = Some(t.stamp());
            }
            e.read_position = t.messages.last().map(|m| m.position).or(e.read_position);
        }
        Beyond::Typed => {
            e.state = State::New;
            e.reason = None;
        }
        Beyond::Rewritten => {
            e.state = State::Rewritten;
            e.reason = Some(REWRITTEN.to_string());
        }
    }
}

/// The transcript `<id>.jsonl` directly inside a project folder of one of
/// the roots of `cfg` (no deeper; links are not followed), with its stat. No
/// chat of a client left out is looked at.
pub fn find_in_roots(cfg: &SessionsConfig, id: &str) -> Option<(PathBuf, Stat)> {
    if session_id_problem(id).is_some() {
        return None;
    }
    let name = format!("{id}.jsonl");
    for root in &cfg.all_roots() {
        if root_problem(root).is_some() {
            continue;
        }
        let plain_dir = |p: &Path| {
            std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
        };
        if !plain_dir(Path::new(root)) {
            continue;
        }
        let Ok(projects) = std::fs::read_dir(root) else {
            continue;
        };
        for p in projects.filter_map(Result::ok) {
            if !plain_dir(&p.path()) {
                continue;
            }
            let f = p.path().join(&name);
            if closed(Ok(cfg), &f.to_string_lossy()).is_none()
                && let Some(st) = stat(&f)
            {
                return Some((f, st));
            }
        }
        // Another client's file carries more than the id in its name.
        let named = list_transcripts(Path::new(root), cfg)
            .and_then(|l| l.files.into_iter().find(|(i, _, _)| i == id));
        if let Some((_, f, st)) = named {
            return Some((f, st));
        }
    }
    None
}

/// The entry of a session no hook has reported yet (a running one: its end
/// hook has not run), from the configured roots, with the file as it is.
/// `Ok(None)` when no root holds `<id>.jsonl`. Stores nothing.
pub(crate) fn entry_from_roots(
    data_dir: &Path,
    id: &str,
    now: &str,
) -> Result<Option<(QueueEntry, Stat)>, SessionError> {
    if let Some(why) = queue_view(data_dir)?.closed_why(id) {
        return Err(SessionError::refused(why));
    }
    let cfg = sessions_config(data_dir)?;
    let roots = cfg.all_roots();
    let Some((path, st)) = find_in_roots(&cfg, id) else {
        return Ok(None);
    };
    let shown = path.to_string_lossy().into_owned();
    if let Some(l) = link_on_the_way(&shown, &roots) {
        return Err(SessionError::refused(format!(
            "the transcript path passes through a link ({l}); it is not read"
        )));
    }
    // Its boundary is decided now and kept on its entry; when it cannot be
    // decided, it is not registered (fail closed).
    let from = boundary_for_new(&cfg, &shown).map_err(SessionError::refused)?;
    let mut entries = Vec::new();
    register(&mut entries, id, &shown, None, Some(&st), now, "lookup");
    Ok(entries.pop().map(|mut e| {
        e.read_from = Some(from);
        (e, st)
    }))
}

/// Register the session [`entry_from_roots`] finds, under the write lock
/// with a run log line. Under a learned root, a chat with no typed message
/// since the root was learned is not registered: the entry it would get is
/// returned, not stored.
pub fn register_from_roots(
    data_dir: &Path,
    id: &str,
    now: &str,
) -> Result<Option<QueueEntry>, SessionError> {
    let Some((found, st)) = entry_from_roots(data_dir, id, now)? else {
        return Ok(None);
    };
    // Under a learned root, a chat with nothing typed since the root was
    // learned holds nothing the tool reads: it is not registered (so it is
    // neither archived nor counted as unread), and the entry is handed back
    // as it would be, for the digest to say so.
    if let Some(since) = found.read_from.as_ref().and_then(ReadFrom::since) {
        let typed_since = crate::digest::read_queued_at(id, &found.transcript, &[])
            .map(|(mut t, _)| {
                hide_before(&mut t, since);
                !t.messages.is_empty()
            })
            .unwrap_or(true);
        if !typed_since {
            return Ok(Some(found));
        }
    }
    let lock = JournalLock::acquire(data_dir)?;
    let mut l = load_locked(&lock)?;
    if l.queue.entries.iter().all(|e| e.session_id != id) {
        register(
            &mut l.queue.entries,
            id,
            &found.transcript,
            None,
            Some(&st),
            now,
            "lookup",
        );
        if let Some(e) = l.queue.entries.iter_mut().find(|e| e.session_id == id) {
            e.read_from = found.read_from;
        }
        store_locked(&lock, &l)?;
        let _ = lock.note(
            &JournalEntry::new("session_register", "lookup")
                .id(id.to_string())
                .path(QUEUE_FILE, "")
                .detail("found in a transcript root by its id; no hook had reported it yet"),
        );
    }
    Ok(l.queue.entries.into_iter().find(|e| e.session_id == id))
}

/// True for a chat a hook registered whose transcript nobody has seen yet: the client writes the file only with the first
/// message, after the SessionStart hook ran.
pub fn not_started(e: &QueueEntry) -> bool {
    e.state == State::New && e.stamp.is_none()
}

/// A chat that has not started within a day of its last hook: a window opened
/// and closed. No view lists it.
fn never_started(e: &QueueEntry, now: &str) -> bool {
    let time = |t: &str| chrono::DateTime::parse_from_rfc3339(t).ok();
    not_started(e)
        && time(now)
            .zip(time(&e.last_marked))
            .is_some_and(|(n, m)| n - m > chrono::TimeDelta::days(1))
}

/// Why a chat is gone that a hook reported as compacted, without a
/// transcript.
const COMPACTED_UNSEEN: &str = "it was compacted, and no transcript is at its path";

/// Look again at the chats whose transcript was never seen: one that is
/// there now is an ordinary new chat. Any other has not started, and is gone
/// only when a hook reported a compaction. An entry an earlier version called
/// gone too soon is set right. In memory; a sweep stores it. A chat that is
/// not open ([`closed`]) is left as it is.
fn look_for_unseen(entries: &mut [QueueEntry], cfg: Result<&SessionsConfig, &str>) {
    for e in entries {
        if e.stamp.is_some()
            || closed(cfg, &e.transcript).is_some()
            || !matches!(e.state, State::New | State::Gone)
            || transcript_path_problem(&e.transcript).is_some()
        {
            continue;
        }
        let compacted = e.reason.as_deref() == Some(COMPACTED_UNSEEN);
        (e.state, e.reason) = (State::New, None);
        if let Some(s) = stat(Path::new(&e.transcript)) {
            e.size = Some(s.size);
            e.modified = s.modified;
            e.stamp = Some(s.stamp);
        } else if compacted {
            e.state = State::Gone;
            e.reason = Some(COMPACTED_UNSEEN.to_string());
        }
    }
}

/// A transcript its client packed or unpacked since is at its other name.
/// In memory, and whether one was; a sweep stores it. Not looked for when the
/// chat is not open ([`closed`]): telling its size opens the file.
fn follow_packing(entries: &mut [QueueEntry], cfg: Result<&SessionsConfig, &str>) -> bool {
    let mut moved = false;
    for e in entries {
        if Client::of(&e.transcript) == Client::Codex
            && closed(cfg, &e.transcript).is_none()
            && transcript_path_problem(&e.transcript).is_none()
            && std::fs::symlink_metadata(&e.transcript).is_err()
        {
            let other = crate::packed::other_name(&e.transcript);
            if stat(Path::new(&other)).is_some() {
                e.transcript = other;
                moved = true;
            }
        }
    }
    moved
}

/// True for a chat with user messages of which none could be taken.
fn none_typed(e: &QueueEntry) -> bool {
    e.state == State::Unreadable
        && e.reason
            .as_deref()
            .is_some_and(|r| r.starts_with(crate::transcript::NONE_TYPED))
}

/// One line per reason why chats of `which` cannot be read, the most
/// frequent first, at most [`MAX_REASONS`] and how many more.
fn unreadable_lines(entries: &[QueueEntry], which: fn(&QueueEntry) -> bool) -> Vec<String> {
    let mut by: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for e in entries
        .iter()
        .filter(|e| e.state == State::Unreadable && which(e))
    {
        *by.entry(e.reason.as_deref().unwrap_or("no reason was kept"))
            .or_default() += 1;
    }
    let mut by: Vec<(&str, usize)> = by.into_iter().collect();
    by.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    let more: usize = by.iter().skip(MAX_REASONS).map(|(_, n)| n).sum();
    let mut out: Vec<String> = by
        .into_iter()
        .take(MAX_REASONS)
        .map(|(why, n)| {
            format!(
                "{n} chat(s) cannot be read: {}",
                europenny_facts::one_line(why)
            )
        })
        .collect();
    if more > 0 {
        out.push(format!(
            "{more} more chat(s) cannot be read; see session_queue"
        ));
    }
    out
}

/// Reasons named at most where chats cannot be read.
const MAX_REASONS: usize = 3;

/// Sessions whose transcript went away before any note read them.
fn gone_unread(entries: &[QueueEntry]) -> usize {
    entries.iter().filter(|e| gone_before_read(e)).count()
}

/// Where the record of chats may be behind: the counts behind the lines of
/// `overview`, `decisions` and `session_queue`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Coverage {
    /// Sessions in the queue.
    pub registered: usize,
    /// Never read (new or unreadable, no note yet).
    pub unread: usize,
    /// Noted up to a point and grown since by typed messages: sessions
    /// with unread parts. Not counted in `unread`.
    pub partly_read: usize,
    pub unread_since: Option<String>,
    /// Gone before any note read them: what they held is not in the record.
    pub gone_unread: usize,
    /// Named by a hook outside the configured roots: never read.
    pub refused: usize,
    /// Rewritten since they were noted: an attended session re-reads them.
    /// Not counted in `unread`.
    pub rewritten: usize,
    /// Unread sessions whose transcript is gone, kept in the tool's archive:
    /// counted in `unread` or `partly_read` too.
    pub archived: usize,
    /// Sessions whose transcript went before the archive took in its end:
    /// what was typed there is lost.
    pub lost_end: usize,
    /// Registrations in the spool waiting for a sweep.
    pub waiting: usize,
    /// Transcript roots configured.
    pub roots: usize,
    /// What keeps chats from being read, a line each: settings or a record
    /// that cannot be read, chats that cannot be read and why, a sweep that failed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

impl Coverage {
    /// The line about unread sessions, or `None`.
    pub fn unread_line(&self) -> Option<String> {
        let oldest = self.unread_since.as_deref()?;
        (self.unread + self.partly_read > 0).then(|| {
            format!(
                "sessions: {} unread, {} with unread parts (noted up to a message, typed messages since), the oldest from {}; the record may be behind there - see session_queue",
                self.unread,
                self.partly_read,
                oldest.get(..10).unwrap_or(oldest)
            )
        })
    }

    /// The line about unread sessions kept only in the tool's archive, or
    /// `None`.
    pub fn archived_line(&self) -> Option<String> {
        (self.archived > 0).then(|| {
            format!(
                "sessions: {} of the unread are kept only in the tool's archive: the transcript is gone, session_digest reads the archive",
                self.archived
            )
        })
    }

    /// Every line worth saying, in a fixed order; empty when every
    /// registered session is read and nothing is waiting.
    pub fn lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.registered == 0 && self.waiting == 0 {
            out.push(if self.roots == 0 {
                "sessions: no session is registered: no hook has reported and no transcript root is configured or learned, so decisions from chats are not being collected (the europenny plugin registers every chat)".to_string()
            } else {
                format!(
                    "sessions: no session is registered yet; {} transcript root(s) configured, run europenny session sweep",
                    self.roots
                )
            });
        }
        // Archived sessions are unread like any other; session_queue names
        // them (archived_line), the overview's budget does not.
        out.extend(self.unread_line());
        // Lost whole, or lost at the end (typed after the last archiving,
        // before the transcript went).
        if self.gone_unread > 0 {
            out.push(format!(
                "sessions: {} gone before they were read, not in the record",
                self.gone_unread
            ));
        }
        if self.lost_end > 0 {
            out.push(format!(
                "{} chats: the end was deleted before it was read",
                self.lost_end
            ));
        }
        if self.rewritten > 0 {
            out.push(format!(
                "sessions: {} rewritten since they were noted: an attended session re-reads them (session_digest, then session_note with reread: true)",
                self.rewritten
            ));
        }
        if self.refused > 0 {
            out.push(format!(
                "sessions: {} named by a hook outside the transcript roots, not read - see session_queue",
                self.refused
            ));
        }
        if self.waiting > 0 {
            out.push(format!(
                "sessions: {} registrations waiting for a sweep",
                self.waiting
            ));
        }
        out.extend(self.notes.iter().cloned());
        out
    }
}

/// The coverage without reading the spool's files: the queue, the number
/// of spool entries, the configured roots and the end of each archive. What `overview` uses on
/// every call.
pub fn coverage(data_dir: &Path) -> Result<Coverage, SessionError> {
    if !data_dir.is_dir() {
        return Err(SessionError::DataNotFound(europenny_intake::shown(
            data_dir,
        )));
    }
    let mut q = read_queue(data_dir)?;
    let cfg = sessions_config(data_dir).map_err(|e| e.to_string());
    let cfg = cfg.as_ref().map_err(String::as_str);
    look_for_unseen(&mut q.entries, cfg);
    let roots = cfg.map_or(0, |c| c.all_roots().len());
    let view = QueueView {
        pending_marks: spool_waiting(data_dir),
        ..open_view(data_dir, q.entries, cfg)
    };
    Ok(view.coverage(roots))
}

/// The time a session is sorted by: its transcript's time, else when it
/// was last registered.
pub fn newest(e: &QueueEntry) -> &str {
    e.modified.as_deref().unwrap_or(&e.last_marked)
}

fn bad_kept(data_dir: &Path) -> usize {
    std::fs::read_dir(spool_dir(data_dir).join(SPOOL_BAD_DIR)).map_or(0, |rd| rd.count())
}

/// The chats of `entries` that are open, the closed ones apart, and what
/// keeps chats from being read.
fn open_view(
    data: &Path,
    entries: Vec<QueueEntry>,
    cfg: Result<&SessionsConfig, &str>,
) -> QueueView {
    let mut v = QueueView::default();
    let now = now_text();
    for e in entries {
        if never_started(&e, &now) {
            continue;
        }
        match closed(cfg, &e.transcript) {
            Some(why) => v.closed.push((e, why)),
            None => v.entries.push(e),
        }
    }
    match cfg {
        Err(why) => v.notes.push(format!(
            "sessions: no sweep reads any chat, and no chat of a client without hooks is opened, until the settings can be read: {why}"
        )),
        Ok(c) => {
            let n = crate::pointers::waiting(data, c, &v.entries);
            if n > 0 {
                v.notes.push(format!(
                    "sessions: {n} earlier chats wait to be read again for messages taken back by a rewind; until then such a message still counts there (europenny session sweep takes {} MB at a time)",
                    crate::archive::SWEEP_ARCHIVE_BYTES / (1024 * 1024)
                ));
            }
            if let Some(why) = &c.clients_problem {
                v.notes.push(format!(
                    "sessions: chats of clients without hooks are not read: {why}"
                ));
            }
        }
    }
    v.notes.extend(
        unreadable_lines(&v.entries, |_| true)
            .into_iter()
            .map(|l| format!("sessions: {l}")),
    );
    v
}

/// The queue with the spool folded in, without writing anything.
pub fn queue_view(data_dir: &Path) -> Result<QueueView, SessionError> {
    if !data_dir.is_dir() {
        return Err(SessionError::DataNotFound(europenny_intake::shown(
            data_dir,
        )));
    }
    let q = read_queue(data_dir)?;
    let spool = read_spool(data_dir)?;
    let mut entries = q.entries;
    fold(&mut entries, &spool.marks);
    // Which chats are open is known before any of their files is looked at.
    let cfg = sessions_config(data_dir).map_err(|e| e.to_string());
    let cfg = cfg.as_ref().map_err(String::as_str);
    follow_packing(&mut entries, cfg);
    look_for_unseen(&mut entries, cfg);
    Ok(QueueView {
        pending_marks: spool.marks.len(),
        bad_lines: q.bad_lines.len(),
        bad_spool: spool.bad.len() + spool.left,
        in_progress: spool.in_progress,
        bad_kept: bad_kept(data_dir),
        ..open_view(data_dir, entries, cfg)
    })
}

/// The queue under the held lock, with the spool folded in, and the spool
/// files that were folded (removed after the queue is written).
pub(crate) struct Locked {
    pub queue: QueueFile,
    pub consumed: Vec<String>,
    pub bad_spool: Vec<String>,
    pub folded: usize,
    /// A transcript was found at its other name ([`follow_packing`]).
    pub packed: bool,
    pub left: usize,
    pub in_progress: usize,
}

pub(crate) fn load_locked(lock: &JournalLock) -> Result<Locked, SessionError> {
    load(lock.data_dir())
}

/// The queue with the spool folded in, and what to do with the spool files.
fn load(data: &Path) -> Result<Locked, SessionError> {
    let mut queue = read_queue(data)?;
    let spool = read_spool(data)?;
    let folded = fold(&mut queue.entries, &spool.marks);
    let cfg = sessions_config(data).map_err(|e| e.to_string());
    let cfg = cfg.as_ref().map_err(String::as_str);
    let packed = follow_packing(&mut queue.entries, cfg);
    // A chat's boundary is fixed at the first write after it was
    // registered; one that cannot be decided yet stays open (and unread).
    for e in &mut queue.entries {
        let _undecided = stamp_read_from(e, cfg);
    }
    Ok(Locked {
        queue,
        consumed: spool.marks.into_iter().map(|(n, _)| n).collect(),
        bad_spool: spool.bad,
        folded,
        packed,
        left: spool.left,
        in_progress: spool.in_progress,
    })
}

/// Write the queue under the held lock; then remove the spool files this
/// run folded into it (only those, only after the queue is written) and
/// move the spool files that are not marks to `spool/bad/` (never
/// deleted). A crash between the steps folds the same marks again next
/// time, which changes nothing.
pub(crate) fn store_locked(lock: &JournalLock, l: &Locked) -> Result<Vec<String>, SessionError> {
    lock.replace_tool_file(
        &[SESSIONS_DIR],
        QUEUE_NAME,
        queue_text(&l.queue)?.as_bytes(),
    )?;
    let mut warnings = Vec::new();
    for name in &l.consumed {
        if let Err(e) = lock.remove_tool_file(&[SESSIONS_DIR, SPOOL_DIR], name) {
            warnings.push(format!("the spool file {name} was not removed: {e}"));
        }
    }
    for name in &l.bad_spool {
        if let Err(e) = lock.move_tool_file(
            &[SESSIONS_DIR, SPOOL_DIR],
            name,
            &[SESSIONS_DIR, SPOOL_DIR, SPOOL_BAD_DIR],
        ) {
            warnings.push(format!(
                "the spool file {name} was not moved to spool/bad: {e}"
            ));
        }
    }
    Ok(warnings)
}

/// Write the queue alone under the held lock, the spool left for the next
/// sweep: what the archive changes in an entry.
pub(crate) fn store_queue(lock: &JournalLock, q: &QueueFile) -> Result<(), SessionError> {
    #[cfg(test)]
    STORED.with(|n| n.set(n.get() + 1));
    lock.replace_tool_file(&[SESSIONS_DIR], QUEUE_NAME, queue_text(q)?.as_bytes())?;
    Ok(())
}

#[cfg(test)]
thread_local! {
    /// How often this thread wrote the queue alone.
    pub(crate) static STORED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// `[sessions]` of `europenny.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionsConfig {
    /// Folders the client keeps transcripts in, one project folder each.
    #[serde(default)]
    pub roots: Vec<String>,
    /// `false` turns the tool's archive of typed messages off; on when
    /// absent.
    #[serde(default)]
    pub archive: Option<bool>,
    /// True when `roots` is not configured and holds the roots the tool
    /// learned from the hooks ([`crate::setup::learned_roots`]).
    #[serde(skip)]
    pub learned: bool,
    /// With `learned`: when each root was learned, in the order of
    /// `roots`. The sweep lists no older transcript from it.
    #[serde(skip)]
    pub learned_since: Vec<String>,
    /// Without configured roots: why the learned roots cannot be read (a
    /// damaged or unreadable file). Then no boundary can be decided for a
    /// chat not registered yet, and none is assumed.
    #[serde(skip)]
    pub learned_problem: Option<String>,
    /// Clients never read, by name (`codex`).
    #[serde(default)]
    pub leave_out: Vec<String>,
    /// The clients without hooks a sweep found, without the ones left out:
    /// their folders are read beside `roots`, each from when it was found.
    #[serde(skip)]
    pub clients: Vec<FoundClient>,
    /// Why the record of them cannot be read: then no boundary can be
    /// decided for a new chat of one.
    #[serde(skip)]
    pub clients_problem: Option<String>,
}

impl SessionsConfig {
    /// True unless `archive = false`.
    pub fn archive_on(&self) -> bool {
        self.archive != Some(false)
    }

    /// True when the person leaves the client out.
    pub fn left_out(&self, client: Client) -> bool {
        self.leave_out.iter().any(|c| c == client.as_str())
    }

    /// Every transcript folder with the time its chats are read from:
    /// configured or learned, then those of the found clients that no
    /// configured one holds.
    pub fn listed_roots(&self) -> Vec<(String, Option<String>)> {
        let since = |k: usize| self.learned_since.get(k).filter(|_| self.learned).cloned();
        let mut out: Vec<(String, Option<String>)> = self
            .roots
            .iter()
            .enumerate()
            .map(|(k, r)| (r.clone(), since(k)))
            .collect();
        for c in &self.clients {
            for r in c.roots() {
                if !self.roots.iter().any(|x| crate::setup::same_root(x, &r)) {
                    out.push((r, Some(c.found.clone())));
                }
            }
        }
        out
    }

    fn take_clients(&mut self, found: Vec<FoundClient>) {
        self.clients = found
            .into_iter()
            .filter(|c| !self.left_out(c.client))
            .collect();
    }

    /// The folders of [`SessionsConfig::listed_roots`].
    pub fn all_roots(&self) -> Vec<String> {
        self.listed_roots().into_iter().map(|(r, _)| r).collect()
    }

    /// When the client without hooks that keeps `transcript` was found;
    /// `None` below a configured root and for any other transcript.
    fn found_since(&self, transcript: &str) -> Option<&str> {
        if !self.learned && below_root(transcript, &self.roots) {
            return None;
        }
        self.clients
            .iter()
            .find(|c| below_root(transcript, &c.roots()))
            .map(|c| c.found.as_str())
    }
}

/// Why nothing of the chat at `transcript` may be opened or shown: the
/// person leaves its client out, or, for a client without hooks, the
/// settings cannot be read, so that cannot be told. The one place that
/// decides this. A pure decision.
pub fn closed(cfg: Result<&SessionsConfig, &str>, transcript: &str) -> Option<String> {
    let client = Client::of(transcript);
    match cfg {
        Ok(c) if c.left_out(client) => Some(format!(
            "[sessions] leave_out names {}, so none of its chats is opened or shown",
            client.as_str()
        )),
        Err(why) if !client.has_hooks() => Some(format!(
            "whether {} is left out cannot be told, so none of its chats is opened: {why}",
            client.label()
        )),
        _ => None,
    }
}

/// Read `[sessions]` of `<data>/_europenny/europenny.toml`; missing means
/// no roots. A file that does not parse is refused with the reason. When
/// no root is configured, the roots the tool learned from the hooks are
/// the roots (`learned` set, with their times); a configured `roots`
/// always wins.
pub fn sessions_config(data_dir: &Path) -> Result<SessionsConfig, SessionError> {
    let mut c = configured_sessions(data_dir)?;
    if c.roots.is_empty() {
        take_learned(&mut c, data_dir);
    }
    match found_clients(data_dir) {
        Ok(l) => c.take_clients(l),
        Err(why) => c.clients_problem = Some(why),
    }
    Ok(c)
}

/// Make the learned roots the roots of `c`.
fn take_learned(c: &mut SessionsConfig, data_dir: &Path) {
    let learned = match crate::setup::read_learned_roots(data_dir) {
        Ok(l) => l,
        Err(
            crate::setup::RootsProblem::Damaged(why) | crate::setup::RootsProblem::Unreadable(why),
        ) => {
            c.learned_problem = Some(why);
            Vec::new()
        }
    };
    if !learned.is_empty() {
        c.learned = true;
        c.learned_since = learned.iter().map(|l| l.learned.clone()).collect();
        c.roots = learned.into_iter().map(|l| l.root).collect();
    }
}

/// True when a transcript modified at `modified` (from [`stat_of`]) is
/// listed from a root learned at `learned`: modified in the same second or
/// later. A transcript without a time is not listed. A pure decision.
pub fn after_learned(modified: Option<&str>, learned: &str) -> bool {
    let second = |t: &str| t.get(..19).unwrap_or(t).to_string();
    modified.is_some_and(|m| second(m) >= second(learned))
}

/// The moment from which the person's typed messages in the transcript at
/// `transcript` are read: with learned roots (no configured `roots`), the
/// time the root that holds it was learned (the deepest such root; below
/// none, the latest learned time); `None` with configured roots, which are
/// read whole. A pure decision on strings.
pub fn content_boundary(cfg: &SessionsConfig, transcript: &str) -> Option<String> {
    if !cfg.learned {
        return None;
    }
    let holding = cfg
        .roots
        .iter()
        .zip(&cfg.learned_since)
        .filter(|(r, _)| below_root(transcript, std::slice::from_ref(*r)))
        .max_by_key(|(r, _)| Path::new(r.as_str()).components().count())
        .map(|(_, t)| t.clone());
    holding.or_else(|| cfg.learned_since.iter().max().cloned())
}

/// What a boundary left out of a chat: typed messages stamped before it,
/// and ones without a readable time that no message stamped after it
/// precedes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Left {
    pub before: usize,
    pub untimed: usize,
}

impl Left {
    pub fn total(self) -> usize {
        self.before + self.untimed
    }
}

/// Leave out of `t` what [`visible`] does not read under `since`: what was
/// typed before a learned root was learned is not read. Positions are not
/// counted again, so the messages kept keep theirs. The assistant's text
/// kept with a message goes by the same boundary ([`bound_text`]). What was
/// left out.
pub fn hide_before(t: &mut crate::transcript::Transcript, since: &str) -> Left {
    // A resumed read goes on from the archived messages before it.
    let known: Vec<(usize, Option<String>)> = t
        .prior
        .iter()
        .cloned()
        .chain(t.messages.iter().map(|m| (m.position, m.time.clone())))
        .collect();
    let times: Vec<Option<&str>> = known.iter().map(|(_, x)| x.as_deref()).collect();
    let seen = visible(&times, since);
    let mut left = Left::default();
    for s in &seen[t.prior.len()..] {
        match s {
            Seen::Before => left.before += 1,
            Seen::Untimed => left.untimed += 1,
            Seen::After => {}
        }
    }
    let after: BTreeSet<usize> = known
        .iter()
        .zip(&seen)
        .filter(|(_, s)| **s == Seen::After)
        .map(|((p, _), _)| *p)
        .collect();
    // What follows messages taken back answers what stands before them.
    let back: BTreeSet<usize> = t
        .messages
        .iter()
        .filter(|m| m.taken_back)
        .map(|m| m.position)
        .collect();
    t.messages.retain(|m| after.contains(&m.position));
    for m in &mut t.messages {
        let before = (1..m.position).rev().find(|p| !back.contains(p));
        let follows = before.is_some_and(|p| after.contains(&p));
        bound_text(m, t.sources.entry(m.position).or_default(), follows, since);
    }
    left
}

/// Leave out of a kept message the assistant's text from before the
/// boundary `since`, and text whose time nothing establishes. `follows`:
/// the typed message directly before it is read too, so what stands between
/// the two without a time was written since. The message then carries the
/// time of the earliest text it keeps when only that establishes it
/// (`asked_from`), for the archive. A pure decision.
fn bound_text(
    m: &mut crate::transcript::TypedMessage,
    source: &mut crate::transcript::AssistantText,
    follows: bool,
    since: &str,
) {
    let timed = |x: &Option<String>| x.as_deref().and_then(crate::transcript::utc);
    if source.asked_read {
        let mut after = follows;
        let n = source.asked.len();
        source.asked.retain(|(time, _)| {
            if timed(time).is_some() {
                after = typed_after(time.as_deref(), since);
            }
            after
        });
        if source.asked.len() < n {
            source.cut = true;
            m.asked = source.asked_text();
        }
        m.asked_from = if follows || m.asked.is_none() {
            None
        } else {
            source.asked.iter().filter_map(|(x, _)| timed(x)).min()
        };
    } else if m.asked.is_some() && !follows && !typed_after(m.asked_from.as_deref(), since) {
        // From the archive, written before the time was kept with it.
        source.cut = true;
        m.asked = None;
        m.asked_from = None;
    }
    // The reply comes after the message: only a time before says otherwise.
    if timed(&source.reply).is_some() && !typed_after(source.reply.as_deref(), since) {
        source.cut = true;
        source.reply = None;
        m.reply = None;
        m.reply_chars = 0;
    }
}

/// How a typed message stands to a chat's boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seen {
    /// Read: stamped at or after it, or without a readable time but after
    /// a message that is.
    After,
    /// Stamped before it: not read.
    Before,
    /// Without a readable time and no message stamped after the boundary
    /// before it: not read, counted apart.
    Untimed,
}

/// How each of the typed messages stamped `times`, in their order, stands
/// to the boundary `since`. A pure decision on strings, shared by every
/// path that reads a chat.
pub fn visible(times: &[Option<&str>], since: &str) -> Vec<Seen> {
    let mut after = false;
    times
        .iter()
        .map(|t| match t.and_then(crate::transcript::utc) {
            Some(_) if typed_after(*t, since) => {
                after = true;
                Seen::After
            }
            Some(_) => Seen::Before,
            None if after => Seen::After,
            None => Seen::Untimed,
        })
        .collect()
}

/// True when a message stamped `time` lies at or after `since`, compared
/// as UTC times to the second; a time that does not parse is before. A pure
/// decision on strings.
pub(crate) fn typed_after(time: Option<&str>, since: &str) -> bool {
    let utc = |s: &str| crate::transcript::utc(s);
    match (time.and_then(utc), utc(since)) {
        (Some(t), Some(s)) => after_learned(Some(&t), &s),
        _ => false,
    }
}

/// Why no boundary can be decided: the reason, and what to do.
fn undecided(why: &str) -> String {
    // A newer version's list says what to do itself.
    let fix = if why.contains(europenny_facts::NEWER_VERSION) {
        ""
    } else {
        ": the next chat's hook learns the transcript root again, or name the transcripts folder in [sessions] roots of _europenny/europenny.toml"
    };
    format!(
        "the moment europenny began reading this client's chats cannot be decided ({why}), so nothing of a chat registered since is read until it can{fix}"
    )
}

/// The boundary a chat registered now gets at `transcript` under `cfg`: all
/// of it from a configured root, from its learned time under a learned
/// root. When the learned roots cannot be read, or none is known at all,
/// none is assumed: the reason instead (fail closed). A pure decision.
pub fn boundary_for_new(cfg: &SessionsConfig, transcript: &str) -> Result<ReadFrom, String> {
    if let Some(t) = cfg.found_since(transcript) {
        return Ok(ReadFrom::Since(t.to_string()));
    }
    if let Some(why) = &cfg.clients_problem
        && Client::of(transcript) != Client::ClaudeCode
        && (cfg.learned || !below_root(transcript, &cfg.roots))
    {
        return Err(undecided(why));
    }
    if !cfg.learned && !cfg.roots.is_empty() {
        return Ok(ReadFrom::Whole);
    }
    if let Some(why) = &cfg.learned_problem {
        return Err(undecided(why));
    }
    content_boundary(cfg, transcript)
        .map(ReadFrom::Since)
        .ok_or_else(|| undecided("no transcript root is configured or learned"))
}

/// The boundary of a registered chat: the one stamped on its entry. An
/// entry registered before boundaries were stamped is read whole once a
/// note covered any of it (it was noted under the rules of that time, so
/// nothing noted is hidden); otherwise it gets what a new one gets. `cfg`
/// is the configuration as read, or why it could not be. A pure decision.
pub fn entry_read_from(
    e: &QueueEntry,
    cfg: Result<&SessionsConfig, &str>,
) -> Result<ReadFrom, String> {
    // A root the person configured takes everything below it: that is how
    // they ask for the past chats, also of a chat stamped before.
    if let Ok(c) = cfg
        && !c.learned
        && below_root(&e.transcript, &c.roots)
    {
        return Ok(ReadFrom::Whole);
    }
    if let Some(r) = &e.read_from {
        return Ok(r.clone());
    }
    if e.noted.is_some() {
        return Ok(ReadFrom::Whole);
    }
    boundary_for_new(cfg.map_err(undecided)?, &e.transcript)
}

/// The boundary that context stored with a record of the chat goes by, and
/// what a new note of it stores; `None` below a root the person configured.
/// As [`entry_read_from`], but `whole` on an entry is not taken for the
/// person's word: a chat noted before boundaries were kept has it too. Below
/// a learned root such a chat goes by that root's time, also while other
/// roots are configured. `Err` when it cannot be decided.
pub(crate) fn context_boundary(
    data_dir: &Path,
    e: &QueueEntry,
    cfg: Result<&SessionsConfig, &str>,
) -> Result<Option<String>, String> {
    let configured = |c: &SessionsConfig| !c.learned && !c.roots.is_empty();
    if let Ok(c) = cfg
        && configured(c)
        && below_root(&e.transcript, &c.roots)
    {
        return Ok(None);
    }
    if let Some(ReadFrom::Since(s)) = &e.read_from {
        return Ok(Some(s.clone()));
    }
    let c = cfg.map_err(undecided)?;
    if !configured(c) || c.found_since(&e.transcript).is_some() {
        return boundary_for_new(c, &e.transcript).map(|r| r.since().map(str::to_string));
    }
    let mut learned = SessionsConfig::default();
    take_learned(&mut learned, data_dir);
    match &learned.learned_problem {
        Some(why) => Err(undecided(why)),
        None if below_root(&e.transcript, &learned.roots) => {
            Ok(content_boundary(&learned, &e.transcript))
        }
        None => Ok(None),
    }
}

/// Stamp the entry's boundary when it has none yet and it can be decided
/// ([`entry_read_from`]); why not, when it cannot. A stamp is never
/// changed.
pub fn stamp_read_from(
    e: &mut QueueEntry,
    cfg: Result<&SessionsConfig, &str>,
) -> Result<(), String> {
    if e.read_from.is_none() {
        e.read_from = Some(entry_read_from(e, cfg)?);
    }
    Ok(())
}

/// [`hide_before`] with the entry's boundary: how many typed messages were
/// left out and from when; why nothing can be read when the boundary
/// cannot be decided.
pub(crate) fn hide_entry(
    e: &QueueEntry,
    cfg: Result<&SessionsConfig, &str>,
    t: &mut crate::transcript::Transcript,
) -> Result<(Left, Option<String>), String> {
    let since = entry_read_from(e, cfg)?.since().map(str::to_string);
    let n = since
        .as_deref()
        .map_or(Left::default(), |s| hide_before(t, s));
    Ok((n, since))
}

/// The line a digest gives when typed messages lie before the boundary.
pub(crate) fn before_boundary_line(n: usize, since: Option<&str>) -> String {
    let when = since.map_or(String::new(), |s| {
        format!(" (before {})", s.get(..16).unwrap_or(s).replace('T', " "))
    });
    format!(
        "{n} earlier typed message{} of this chat lie{} before europenny began reading this client's chats{when}: not shown, archived, quotable or searchable; to have them read, the person can ask for the last so many days (setup, past_days; not for a chat already noted) or name the transcripts folder in [sessions] roots of _europenny/europenny.toml",
        if n == 1 { "" } else { "s" },
        if n == 1 { "s" } else { "" }
    )
}

/// The line a digest gives when typed messages without a readable time come
/// before any message typed since the boundary.
pub(crate) fn untimed_line(n: usize) -> String {
    format!(
        "{n} typed message{} of this chat carr{} no readable time and come before anything typed since europenny began reading this client's chats: not shown, archived, quotable or searchable",
        if n == 1 { "" } else { "s" },
        if n == 1 { "ies" } else { "y" }
    )
}

/// `[sessions]` as the person's file states it, nothing learned.
fn configured_sessions(data_dir: &Path) -> Result<SessionsConfig, SessionError> {
    #[derive(Deserialize)]
    struct File {
        #[serde(default)]
        sessions: Option<SessionsConfig>,
    }
    let path = data_dir.join("_europenny").join("europenny.toml");
    let Some(text) = read_own_file(&path)? else {
        return Ok(SessionsConfig::default());
    };
    let f: File = toml::from_str(&text).map_err(|e| {
        let why = e.to_string();
        let older = if europenny_facts::is_newer_data(&why) {
            "; correct it, or this europenny is older than the setting: say \"update europenny\""
        } else {
            ""
        };
        SessionError::refused(format!(
            "_europenny/europenny.toml [sessions]: {}{older}",
            europenny_facts::one_line(why.trim())
        ))
    })?;
    let c = f.sessions.unwrap_or_default();
    if let Some(x) = c.leave_out.iter().find(|x| Client::named(x).is_none()) {
        return Err(SessionError::refused(format!(
            "_europenny/europenny.toml [sessions]: leave_out names `{}`, which is no client this europenny reads; clients: {}",
            europenny_facts::one_line(x),
            Client::ALL.map(Client::as_str).join(", ")
        )));
    }
    Ok(c)
}

/// `[sessions]` without the keys this version does not know; `None` when
/// the rest cannot be used either. Only for registering a chat: what reads
/// chats waits until the settings are right.
fn known_settings(data_dir: &Path) -> Option<SessionsConfig> {
    let path = data_dir.join("_europenny").join("europenny.toml");
    let mut file: toml::Table = read_own_file(&path).ok()??.parse().ok()?;
    let toml::Value::Table(mut sessions) = file.remove("sessions")? else {
        return None;
    };
    sessions.retain(|k, _| k == "roots" || k == "archive" || k == "leave_out");
    sessions.try_into().ok()
}

/// What a sweep did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SweepReport {
    /// Marks of the spool folded into the queue.
    pub folded: usize,
    /// Sessions the roots listing added.
    pub added: usize,
    /// Read, unreadable or gone sessions that changed and are new again.
    pub back_to_new: usize,
    /// Grown since their note without a typed message of the person:
    /// read again with no note needed.
    pub read_without_note: usize,
    pub gone: usize,
    pub unreadable: usize,
    /// Transcripts found in the roots.
    pub listed: usize,
    /// Files in the roots whose name is not a session id.
    pub skipped_names: usize,
    /// Transcripts in a learned root older than the time it was learned
    /// and not in the queue: left out (no backfill of past chats).
    pub before_learned: usize,
    /// Clients without hooks found by this sweep, by name.
    pub found: Vec<&'static str>,
    /// From when on the chats of each of these are read (RFC 3339, UTC).
    pub found_since: Vec<String>,
    /// Threads the person did not type (a Codex subagent or script): never
    /// read.
    pub not_the_persons: usize,
    /// Empty transcripts: nothing to read yet.
    pub empty: usize,
    /// Roots that could not be listed, with the reason.
    pub warnings: Vec<String>,
    /// Queue lines that do not parse (kept), spool files that are not marks
    /// (moved to `spool/bad/`), links or folders left in the spool.
    pub bad_queue_lines: usize,
    pub bad_spool: usize,
    pub left_in_spool: usize,
    /// Marks still being written: left for the next sweep.
    pub in_progress: usize,
    /// Transcripts whose attributes say they are not stored on this
    /// machine: not probed.
    pub not_local: usize,
    /// True for `--dry-run`: nothing was written.
    pub dry_run: bool,
    pub changed: bool,
    /// Sessions not yet read after the sweep.
    pub unread: usize,
    /// Sessions found rewritten since their note by this sweep: listed once
    /// in the digest (run log `session_rewritten`).
    pub rewritten: Vec<String>,
    /// What the tool's archive took in (after the queue, lock let go
    /// between sessions).
    pub archive: crate::archive::ArchiveSweep,
}

impl SweepReport {
    pub fn render_text(&self) -> String {
        let mut s = format!(
            "{}: {} marks folded, {} transcripts listed, {} added, {} new again, {} gone, {} unreadable; {} not yet read\n",
            if self.dry_run {
                "sweep, dry run (nothing written); it would do"
            } else {
                "sweep"
            },
            self.folded,
            self.listed,
            self.added,
            self.back_to_new,
            self.gone,
            self.unreadable,
            self.unread
        );
        if !self.rewritten.is_empty() {
            s.push_str(&format!(
                "  {} rewritten since their note: an attended session re-reads them (reread: true)\n",
                self.rewritten.len()
            ));
        }
        if self.read_without_note > 0 {
            s.push_str(&format!(
                "  {} grown since their note without a typed message of the person: read, no note needed\n",
                self.read_without_note
            ));
        }
        s.push_str(&self.archive.render_text(self.dry_run));
        if self.before_learned > 0 {
            s.push_str(&format!(
                "  {} older transcripts in the learned roots were left out; to read past chats too, `europenny setup --past-days N`, or for all of them name a root in [sessions] roots of _europenny/europenny.toml\n",
                self.before_learned
            ));
        }
        for (c, since) in self.found.iter().zip(&self.found_since) {
            let at = since.get(..16).unwrap_or(since).replacen('T', " ", 1);
            s.push_str(&format!(
                "  found {c} chats: what was typed in them since {at} UTC is read and copied, like in any other chat\n"
            ));
        }
        for (n, what) in [
            (
                self.not_the_persons,
                "threads the person did not type (a subagent or a script): not read",
            ),
            (
                self.empty,
                "transcripts are empty: looked at again when they grow",
            ),
        ] {
            if n > 0 {
                s.push_str(&format!("  {n} {what}\n"));
            }
        }
        if self.skipped_names > 0 {
            s.push_str(&format!(
                "  {} files in the roots have no session id as their name and were left out\n",
                self.skipped_names
            ));
        }
        if self.bad_queue_lines > 0 {
            s.push_str(&format!(
                "  warning: {} queue lines do not parse; they are kept as they are\n",
                self.bad_queue_lines
            ));
        }
        if self.bad_spool > 0 {
            s.push_str(&format!(
                "  warning: {} spool files were not registrations; {} to spool/bad/ (kept, not read again)\n",
                self.bad_spool,
                if self.dry_run { "they would be moved" } else { "moved" }
            ));
        }
        if self.left_in_spool > 0 {
            s.push_str(&format!(
                "  warning: {} links or folders in the spool are left alone\n",
                self.left_in_spool
            ));
        }
        if self.in_progress > 0 {
            s.push_str(&format!(
                "  {} registrations are being written; the next sweep takes them\n",
                self.in_progress
            ));
        }
        if self.not_local > 0 {
            s.push_str(&format!(
                "  {} transcripts not local, not probed\n",
                self.not_local
            ));
        }
        for w in &self.warnings {
            s.push_str(&format!("  warning: {}\n", europenny_facts::one_line(w)));
        }
        s
    }
}

/// List one root ([`list_transcripts`]); why it cannot be listed goes into
/// the report.
pub(crate) fn list_root(
    root: &str,
    cfg: &SessionsConfig,
    rep: &mut SweepReport,
) -> crate::client::Listing {
    let out = crate::client::Listing::default();
    if let Some(p) = root_problem(root) {
        rep.warnings.push(p);
        return out;
    }
    let path = Path::new(root);
    match std::fs::symlink_metadata(path) {
        Err(e) => {
            rep.warnings
                .push(format!("the root {root} cannot be listed: {e}"));
            return out;
        }
        Ok(m) if m.file_type().is_symlink() => {
            rep.warnings.push(format!(
                "the root {root} is a link; links are not followed, so it is not listed"
            ));
            return out;
        }
        Ok(m) if !m.is_dir() => {
            rep.warnings
                .push(format!("the root {root} is not a folder"));
            return out;
        }
        Ok(_) => {}
    }
    match list_transcripts(path, cfg) {
        Some(l) => l,
        None => {
            rep.warnings
                .push(format!("the root {root} cannot be listed"));
            out
        }
    }
}

/// How many transcripts of the roots a sweep would register: those the
/// queue does not have, one from before a learned root apart.
pub(crate) fn unregistered(cfg: &SessionsConfig, entries: &[QueueEntry]) -> usize {
    let known: std::collections::HashSet<&str> =
        entries.iter().map(|e| e.session_id.as_str()).collect();
    let mut rep = SweepReport::default();
    let mut n = 0;
    for (root, since) in cfg.listed_roots() {
        n += list_root(&root, cfg, &mut rep)
            .files
            .iter()
            .filter(|(id, path, st)| {
                let path = path.to_string_lossy();
                !known.contains(id.as_str())
                    && closed(Ok(cfg), &path).is_none()
                    && (st.size > 0 || Client::of(&path).has_hooks())
                    && since
                        .as_deref()
                        .is_none_or(|s| after_learned(st.modified.as_deref(), s))
            })
            .count();
    }
    n
}

/// Fold the spool into the queue, register transcripts in the configured
/// roots that the queue misses or that changed, mark the ones that are gone,
/// and take a short look at new ones. Under the write lock; one run log
/// line when anything changed. With `dry_run` no lock is taken and nothing
/// is written: the report says what the sweep would fold, register and
/// move. A transcript whose attributes say it is not stored on this
/// machine is not probed. The caller checks [`RUN_ENV`]. A grown
/// transcript is read once per sweep: the queue step's read is handed to
/// the archive step.
pub fn sweep(data_dir: &Path, now: &str, dry_run: bool) -> Result<SweepReport, SessionError> {
    sweep_with(data_dir, now, dry_run, &Outside::default(), &mut || {})
}

/// Find the clients that keep transcripts in `outside.homes` and were not found
/// before, remember them with the time and take them into `cfg`. In a dry
/// run nothing is remembered.
fn find_clients(
    data_dir: &Path,
    outside: &Outside,
    lock: Option<&JournalLock>,
    entries: &[QueueEntry],
    now: &str,
    cfg: &mut SessionsConfig,
    rep: &mut SweepReport,
) -> Result<(), SessionError> {
    if let Some(why) = &cfg.clients_problem {
        rep.warnings.push(format!(
            "chats of clients without hooks are not read: {why}"
        ));
        return Ok(());
    }
    let mut present = outside.homes.present();
    present.retain(|(c, _)| !cfg.left_out(*c));
    let known = found_clients(data_dir).map_err(SessionError::refused)?;
    let state = outside.state.as_deref();
    let agreed = crate::onboarding::agreed_since(state, data_dir).unwrap_or_default();
    let (next, new) =
        crate::client::next_clients(&known, &present, entries, agreed.as_deref(), now);
    if new == 0 {
        return Ok(());
    }
    if let Some(lock) = lock {
        crate::client::store_clients(lock, &next)?;
    }
    for c in &next[known.len()..] {
        rep.found.push(c.client.label());
        rep.found_since.push(c.found.clone());
    }
    cfg.take_clients(next);
    Ok(())
}

/// [`sweep`] that also looks for clients without hooks in `outside.homes`, with
/// `before_archive` run after the queue is written and the
/// lock let go, before the archive step (the command line stores the start
/// brief there, so a sweep cut off while archiving has refreshed it).
pub fn sweep_with(
    data_dir: &Path,
    now: &str,
    dry_run: bool,
    outside: &Outside,
    before_archive: &mut dyn FnMut(),
) -> Result<SweepReport, SessionError> {
    if dry_run {
        if !data_dir.is_dir() {
            return Err(SessionError::DataNotFound(europenny_intake::shown(
                data_dir,
            )));
        }
    } else {
        // The first sweep of a new data folder sets it up.
        crate::setup::ensure_data_dir(data_dir)?;
    }
    let mut cfg = sessions_config(data_dir)?;
    let mut rep = SweepReport {
        dry_run,
        ..SweepReport::default()
    };
    let known = read_queue(data_dir)?.entries;
    find_clients(data_dir, outside, None, &known, now, &mut cfg, &mut rep)?;
    // The folders are listed before the lock is taken: a large or slow one
    // never keeps another write waiting.
    let own_roots = cfg.roots.len();
    let mut listings = Vec::new();
    for (k, (root, since)) in cfg.listed_roots().into_iter().enumerate() {
        // One of a client's folders may not be there (nothing archived).
        if k >= own_roots && std::fs::symlink_metadata(&root).is_err() {
            continue;
        }
        let listing = list_root(&root, &cfg, &mut rep);
        listings.push((root, listing, since));
    }
    let lock = if dry_run {
        None
    } else {
        Some(JournalLock::acquire(data_dir)?)
    };
    let mut l = load(data_dir)?;
    rep.folded = l.folded;
    rep.bad_queue_lines = l.queue.bad_lines.len();
    rep.bad_spool = l.bad_spool.len();
    rep.left_in_spool = l.left;
    rep.in_progress = l.in_progress;
    let before = l.queue.entries.clone();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    // The settings as they are now that nobody else writes: a client left out
    // or a time moved back while the folders were listed counts already. A
    // client found is remembered, unless another sweep was first.
    if let Some(lock) = &lock {
        cfg = sessions_config(data_dir)?;
        find_clients(
            data_dir,
            outside,
            Some(lock),
            &l.queue.entries,
            now,
            &mut cfg,
            &mut SweepReport::default(),
        )?;
    }
    let current = cfg.listed_roots();
    for (root, listing, listed_since) in listings {
        // A folder that is no longer read is not looked at further.
        let since = match current.iter().find(|(r, _)| *r == root) {
            Some((_, since)) => since.clone(),
            None if dry_run => listed_since,
            None => continue,
        };
        // A learned root gives its chats from the time it was learned on;
        // a chat the hooks registered is always taken.
        rep.skipped_names += listing.skipped_names;
        for (id, path, mut st) in listing.files {
            let known = l.queue.entries.iter().find(|e| e.session_id == id);
            if closed(Ok(&cfg), &path.to_string_lossy()).is_some() {
                continue;
            }
            // It may have grown since it was listed.
            if known.is_some_and(|e| e.stamp.as_deref() != Some(st.stamp.as_str()))
                && let Some(s) = stat(&path)
            {
                st = s;
            }
            if st.size == 0 && !Client::of(&path.to_string_lossy()).has_hooks() {
                rep.empty += 1;
                continue;
            }
            if let Some(since) = &since
                && !after_learned(st.modified.as_deref(), since)
                && known.is_none()
            {
                rep.before_learned += 1;
                continue;
            }
            rep.listed += 1;
            seen.insert(id.clone());
            let shown = path.to_string_lossy().into_owned();
            // Moved as it is (Codex: a chat was archived there, or packed).
            if let Some(e) = l.queue.entries.iter_mut().find(|e| e.session_id == id)
                && e.transcript != shown
                && e.stamp.as_deref() == Some(st.stamp.as_str())
                && std::fs::symlink_metadata(&e.transcript).is_err()
            {
                e.transcript.clone_from(&shown);
            }
            match register(
                &mut l.queue.entries,
                &id,
                &shown,
                None,
                Some(&st),
                now,
                "sweep",
            ) {
                Registered::Added => rep.added += 1,
                Registered::BackToNew => rep.back_to_new += 1,
                Registered::Updated | Registered::None => {}
            }
        }
    }
    // Every chat's boundary is fixed on its entry once it can be decided;
    // a chat whose boundary cannot be decided is not read (fail closed).
    let mut undecided: (usize, Option<String>) = (0, None);
    for e in &mut l.queue.entries {
        if closed(Ok(&cfg), &e.transcript).is_none()
            && let Err(why) = stamp_read_from(e, Ok(&cfg))
        {
            undecided.0 += 1;
            undecided.1.get_or_insert(why);
        }
    }
    if let (n @ 1.., Some(why)) = undecided {
        rep.warnings
            .push(format!("{n} registered chat(s) are not read yet: {why}"));
    }
    look_for_unseen(&mut l.queue.entries, Ok(&cfg));
    // The ones not listed: still there, grown, or gone.
    let mut budget = PROBE_TOTAL;
    let mut pre_reads = std::collections::HashMap::new();
    for e in &mut l.queue.entries {
        if closed(Ok(&cfg), &e.transcript).is_some()
            || !matches!(
                e.state,
                State::New | State::Unreadable | State::Gone | State::Archived
            )
        {
            continue;
        }
        if let Some(p) = transcript_path_problem(&e.transcript) {
            if e.state != State::Unreadable {
                e.state = State::Unreadable;
                e.reason = Some(p);
            }
            continue;
        }
        if not_started(e) {
            continue;
        }
        if none_typed(e) {
            e.state = State::New;
            e.reason = None;
            e.probed = None;
        }
        let path = Path::new(&e.transcript);
        if !seen.contains(&e.session_id) {
            match std::fs::symlink_metadata(path) {
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    // Gone: lost before it was read only when the tool's
                    // archive does not keep its typed messages.
                    let held = crate::archive::holds_typed(data_dir, e);
                    let (state, reason) = if held {
                        (State::Archived, crate::archive::ARCHIVED_REASON)
                    } else {
                        (State::Gone, "the transcript is no longer at its path")
                    };
                    // What the archive never took in is lost: said, and
                    // never cleared.
                    if held && e.lost_bytes.is_none() {
                        e.lost_bytes = crate::archive::lost_tail(data_dir, e);
                    }
                    if e.state != state {
                        e.state = state;
                        e.reason = Some(reason.into());
                    }
                    continue;
                }
                Err(_) => continue,
                Ok(m) if m.file_type().is_symlink() || !m.is_file() => {
                    if e.state != State::Unreadable {
                        e.state = State::Unreadable;
                        e.reason = Some(
                            "the transcript path is a link or not a regular file; links are not followed"
                                .into(),
                        );
                    }
                    continue;
                }
                Ok(m) => {
                    let st = stat_at(path, &m);
                    if matches!(e.state, State::Gone | State::Archived)
                        || e.stamp.as_deref() != Some(st.stamp.as_str())
                    {
                        // Grown or shrunk: looked at again below.
                        if e.state != State::New {
                            rep.back_to_new += 1;
                        }
                        e.size = Some(st.size);
                        e.modified.clone_from(&st.modified);
                        e.stamp = Some(st.stamp.clone());
                        e.state = State::New;
                        e.reason = None;
                    }
                }
            }
        }
        // A short look at a new one, once per stamp.
        if e.state == State::New && e.probed != e.stamp && budget > 0 {
            if std::fs::symlink_metadata(path).is_ok_and(|m| europenny_intake::not_local(&m)) {
                rep.not_local += 1;
                continue;
            }
            // Noted before: what lies beyond the noted part. Without a
            // typed message there it needs no note and is read again.
            if let Some((n, h)) = noted_part(e) {
                let size = e.size.unwrap_or(0);
                if size > budget {
                    continue;
                }
                budget -= size;
                // Read once per sweep: when the archive takes this
                // transcript in, its read (the archived part hashed, the
                // rest parsed) serves this step and the archive step.
                let pre = if dry_run {
                    None
                } else {
                    crate::archive::pre_read(data_dir, &cfg, e, path, size)
                        .ok()
                        .flatten()
                };
                let own = match &pre {
                    Some(_) => None,
                    None => read_transcript_file_at(path, size, Some(&e.session_id), &[n]).ok(),
                };
                let read = pre
                    .as_ref()
                    .and_then(crate::archive::PreRead::transcript)
                    .or(own.as_ref());
                if let Some(t) = read {
                    // What was typed before a learned root was learned
                    // does not count as typed beyond the noted part.
                    let mut seen = t.clone();
                    let decided = hide_entry(e, Ok(&cfg), &mut seen).is_ok();
                    let t = &seen;
                    let b = beyond_noted(t, n, &h);
                    if decided {
                        settle_beyond(e, t, b);
                    }
                    if decided && b == Beyond::Rewritten {
                        rep.rewritten.push(e.session_id.clone());
                    }
                    if decided && b == Beyond::Nothing {
                        rep.read_without_note += 1;
                        let was_read = before
                            .iter()
                            .any(|x| x.session_id == e.session_id && x.state == State::Read);
                        if was_read {
                            rep.back_to_new = rep.back_to_new.saturating_sub(1);
                        }
                    }
                }
                if let Some(p) = pre {
                    pre_reads.insert(e.session_id.clone(), p);
                }
                e.probed.clone_from(&e.stamp);
                continue;
            }
            let look = PROBE_BYTES.min(budget);
            budget = budget.saturating_sub(e.size.unwrap_or(0).min(look));
            match probe(path, look) {
                Probe::Readable | Probe::Undecided => {}
                Probe::Unreadable(r) => {
                    e.state = State::Unreadable;
                    e.reason = Some(r);
                }
                Probe::NotThePersons(r) => {
                    e.state = State::Own;
                    e.reason = Some(r);
                    rep.not_the_persons += 1;
                }
            }
            // A chat never noted whose typed messages all lie before its
            // boundary needs no note: settled here when the archive step
            // does not see it (archiving off, its archive deleted).
            let size = e.size.unwrap_or(0);
            if e.state == State::New
                && e.noted.is_none()
                && !crate::archive::archiving(&cfg, e)
                && e.read_from.as_ref().and_then(ReadFrom::since).is_some()
                && size <= budget
            {
                budget -= size;
                if let Ok(mut t) = read_transcript_file_at(path, size, Some(&e.session_id), &[])
                    && let Ok((left, _)) = hide_entry(e, Ok(&cfg), &mut t)
                {
                    crate::archive::settle_before_boundary(e, &t, left.total());
                }
            }
            e.probed.clone_from(&e.stamp);
        }
    }
    rep.gone = l
        .queue
        .entries
        .iter()
        .filter(|e| e.state == State::Gone)
        .count();
    rep.unreadable = l
        .queue
        .entries
        .iter()
        .filter(|e| e.state == State::Unreadable)
        .count();
    rep.unread = l
        .queue
        .entries
        .iter()
        .filter(|e| {
            e.state.is_unread() && !not_started(e) && closed(Ok(&cfg), &e.transcript).is_none()
        })
        .count();
    rep.changed =
        l.packed || l.queue.entries != before || !l.consumed.is_empty() || !l.bad_spool.is_empty();
    if let (true, Some(lock)) = (rep.changed, &lock) {
        rep.warnings.extend(store_locked(lock, &l)?);
        let entry = JournalEntry::new("session_sweep", "ok")
            .path(QUEUE_FILE, "")
            .detail(format!(
                "{} marks folded, {} added, {} new again, {} read without a note, {} gone, {} unreadable, {} not yet read{}",
                rep.folded,
                rep.added,
                rep.back_to_new,
                rep.read_without_note,
                rep.gone,
                rep.unreadable,
                rep.unread,
                if rep.bad_spool > 0 {
                    format!(", {} spool files that were not registrations moved to spool/bad", rep.bad_spool)
                } else {
                    String::new()
                }
            ));
        rep.warnings.extend(lock.note(&entry));
        for id in &rep.rewritten {
            rep.warnings.extend(
                lock.note(
                    &JournalEntry::new("session_rewritten", "ok")
                        .id(id.clone())
                        .detail(format!(
                            "session {id}: {REWRITTEN}; an attended session re-reads it (session_digest, then session_note with reread: true)"
                        )),
                ),
            );
        }
    }
    // The archive, one session at a time: the lock is let go first and
    // between sessions, so a first sweep over many transcripts never holds
    // it for long.
    drop(lock);
    before_archive();
    // The queue is written: what goes wrong with the copy is said, and the
    // next sweep goes on with it.
    let copied =
        crate::archive::sweep_archive(data_dir, &cfg, now, dry_run, &mut rep, &mut pre_reads)
            .and_then(|()| {
                crate::pointers::sweep_pointers(
                    data_dir,
                    &cfg,
                    now,
                    dry_run,
                    &mut rep,
                    crate::archive::SWEEP_ARCHIVE_BYTES,
                )
            });
    if let Err(e) = copied {
        let w = format!("the copy of the chats is not complete: {e}");
        rep.archive.warnings.push(w);
    }
    if !dry_run
        && !rep.archive.off
        && let Err(e) = crate::handed::swept(data_dir, now, rep.archive.remaining)
    {
        rep.archive
            .warnings
            .push(format!("what was handed over is not kept: {e}"));
    }
    let last = match read_queue(data_dir) {
        Ok(q) if !dry_run => q.entries,
        _ => l.queue.entries,
    };
    rep.warnings.extend(unreadable_lines(&last, none_typed));
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn abs(tmp: &Path, name: &str) -> String {
        tmp.join(name).to_string_lossy().into_owned()
    }

    fn st(size: u64, stamp: &str) -> Stat {
        Stat {
            size,
            modified: Some("2026-12-10T10:00:00Z".into()),
            stamp: stamp.into(),
        }
    }

    #[test]
    fn hook_input_is_checked_as_text() {
        let tmp = tempfile::tempdir().unwrap();
        let p = abs(tmp.path(), "s1.jsonl");
        let ok = serde_json::json!({"session_id": "s1", "transcript_path": p, "cwd": "/x", "hook_event_name": "SessionEnd", "reason": "exit", "extra": [1]});
        let m = parse_hook_input(ok.to_string().as_bytes(), "T").unwrap();
        assert_eq!(m.session_id, "s1");
        assert_eq!(m.event.as_deref(), Some("SessionEnd"));
        assert!(start_line(&m, false, None).is_none(), "only at the start");
        let start = serde_json::json!({"session_id": "s1", "transcript_path": p, "hook_event_name": "SessionStart"});
        let ms = parse_hook_input(start.to_string().as_bytes(), "T").unwrap();
        assert_eq!(
            start_line(&ms, false, None).as_deref(),
            Some(
                "europenny: this chat is session s1; record what the person decides with session_note (session_guide)."
            )
        );
        assert!(
            start_line(&ms, true, None).is_none(),
            "not in a reading run"
        );
        assert_eq!(m.marked, "T");
        for bad in [
            "".to_string(),
            "not json".into(),
            "[1]".into(),
            "{}".into(),
            serde_json::json!({"session_id": "s1"}).to_string(),
            serde_json::json!({"session_id": "../x", "transcript_path": p}).to_string(),
            serde_json::json!({"session_id": "s1", "transcript_path": "rel.jsonl"}).to_string(),
            serde_json::json!({"session_id": 5, "transcript_path": p}).to_string(),
        ] {
            assert!(parse_hook_input(bad.as_bytes(), "T").is_err(), "{bad}");
        }
        assert!(parse_hook_input(&vec![b' '; MAX_HOOK_INPUT + 1], "T").is_err());
        assert!(parse_hook_input(&[0xff, 0xfe], "T").is_err());
    }

    #[test]
    fn registering_is_a_pure_decision() {
        let mut q = Vec::new();
        assert_eq!(
            register(
                &mut q,
                "a",
                "/t/a.jsonl",
                None,
                Some(&st(10, "10-1")),
                "T1",
                "hook"
            ),
            Registered::Added
        );
        assert_eq!(
            register(
                &mut q,
                "a",
                "/t/a.jsonl",
                None,
                Some(&st(10, "10-1")),
                "T2",
                "hook"
            ),
            Registered::None
        );
        assert_eq!(q[0].last_marked, "T2");
        assert_eq!(
            register(
                &mut q,
                "a",
                "/t/a.jsonl",
                None,
                Some(&st(20, "20-2")),
                "T3",
                "sweep"
            ),
            Registered::Updated
        );
        // Read, then grown: new again, the note kept.
        q[0].state = State::Read;
        q[0].noted = Some("N".into());
        assert_eq!(
            register(
                &mut q,
                "a",
                "/t/a.jsonl",
                None,
                Some(&st(30, "30-3")),
                "T4",
                "sweep"
            ),
            Registered::BackToNew
        );
        assert_eq!(q[0].state, State::New);
        assert_eq!(q[0].noted.as_deref(), Some("N"));
        // An older registration changes nothing.
        q[0].state = State::Read;
        assert_eq!(
            register(
                &mut q,
                "a",
                "/t/a.jsonl",
                None,
                Some(&st(20, "20-2")),
                "T5",
                "hook"
            ),
            Registered::None
        );
        assert_eq!(q[0].state, State::Read);
        // Without a stat: no change of state.
        assert_eq!(
            register(&mut q, "a", "/t/a.jsonl", None, None, "T6", "hook"),
            Registered::None
        );
        // The reading run's own stays its own.
        q[0].state = State::Own;
        assert_eq!(
            register(
                &mut q,
                "a",
                "/t/a.jsonl",
                None,
                Some(&st(99, "99-9")),
                "T7",
                "hook"
            ),
            Registered::None
        );
        assert_eq!(q[0].state, State::Own);
        assert!(State::New.is_unread() && State::Unreadable.is_unread());
        assert!(!State::Read.is_unread() && !State::Own.is_unread());
        assert_eq!(State::Gone.as_str(), "gone");
    }

    #[test]
    fn mark_writes_one_new_spool_file_and_the_view_folds_it() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        std::fs::create_dir_all(data.join("_europenny")).unwrap();
        std::fs::create_dir_all(tmp.path().join("root/p")).unwrap();
        std::fs::write(
            data.join("_europenny/europenny.toml"),
            format!(
                "[sessions]\nroots = [\"{}\"]\n",
                abs(tmp.path(), "root").replace('\\', "/")
            ),
        )
        .unwrap();
        let t = abs(tmp.path(), "root/p/s1.jsonl");
        std::fs::write(&t, "x").unwrap();
        let input = serde_json::json!({"session_id": "s1", "transcript_path": t}).to_string();
        let p1 = mark(&data, input.as_bytes(), "2026-12-10T10:00:00.000Z", false).unwrap();
        let p2 = mark(&data, input.as_bytes(), "2026-12-10T10:00:01.000Z", false).unwrap();
        assert_ne!(p1, p2);
        assert!(p1.starts_with(data.join("_europenny/sessions/spool")));
        // No temporary file is left behind.
        assert!(
            std::fs::read_dir(data.join("_europenny/sessions/spool"))
                .unwrap()
                .all(|e| !e
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(SPOOL_TMP_PREFIX))
        );
        assert_eq!(spool_waiting(&data), 2);
        // Outside the roots: refused, the file not even looked at.
        let outside = abs(tmp.path(), "elsewhere/s2.jsonl");
        let input2 =
            serde_json::json!({"session_id": "s2", "transcript_path": outside}).to_string();
        mark(&data, input2.as_bytes(), "2026-12-10T10:00:02.000Z", false).unwrap();
        let v = queue_view(&data).unwrap();
        let r = v.find("s2").unwrap();
        assert_eq!(r.state, State::Refused);
        assert!(r.size.is_none());
        assert!(r.reason.as_deref().unwrap().contains("not below"), "{r:?}");
        assert_eq!(v.refused().len(), 1);
        assert!(!v.unread().iter().any(|e| e.session_id == "s2"));
        // The reading run's own mark: own, never queued.
        let input3 = serde_json::json!({"session_id": "s3", "transcript_path": t}).to_string();
        mark(&data, input3.as_bytes(), "2026-12-10T10:00:03.000Z", true).unwrap();
        let v = queue_view(&data).unwrap();
        assert_eq!(v.find("s3").unwrap().state, State::Own);
        for p in std::fs::read_dir(data.join("_europenny/sessions/spool")).unwrap() {
            let p = p.unwrap().path();
            if std::fs::read_to_string(&p).unwrap().contains("\"s2\"")
                || std::fs::read_to_string(&p).unwrap().contains("\"s3\"")
            {
                std::fs::remove_file(p).unwrap();
            }
        }
        let v = queue_view(&data).unwrap();
        assert_eq!(v.pending_marks, 2);
        assert_eq!(v.entries.len(), 1);
        assert_eq!(v.entries[0].size, Some(1));
        assert_eq!(v.unread().len(), 1);
        assert!(
            v.unread_line()
                .unwrap()
                .contains("1 unread, 0 with unread parts")
        );
        assert!(v.find("s1").is_some());
        assert_eq!(v.read_count(), 0);
        assert!(v.gone().is_empty());
        // Nothing was written but the spool.
        assert!(!data.join(QUEUE_FILE).exists());
        // A data folder is made only where its parent exists.
        assert!(
            mark(
                &tmp.path().join("missing/deeper"),
                input.as_bytes(),
                "T",
                false
            )
            .is_err()
        );
        assert!(!tmp.path().join("missing").exists());
        assert!(mark(&data, b"{", "T", false).is_err());
    }

    /// Without a configured root, the hooks' transcript paths name the
    /// roots: remembered in the tool's own file with the time each was
    /// learned, listed by the sweep only from that time on, and a
    /// configured root wins over them.
    #[test]
    fn the_hooks_teach_the_transcript_roots() {
        let tmp = tempfile::tempdir().unwrap();
        // A data folder that does not exist yet.
        let data = tmp.path().join("data");
        std::fs::create_dir_all(tmp.path().join("claude/projects/p")).unwrap();
        let t = abs(tmp.path(), "claude/projects/p/s1.jsonl");
        std::fs::write(&t, "x").unwrap();
        // An older chat in the same root, which no hook reported.
        std::fs::write(abs(tmp.path(), "claude/projects/p/old.jsonl"), "o").unwrap();
        let start = serde_json::json!({"session_id": "s1", "transcript_path": t, "hook_event_name": "SessionStart"}).to_string();
        // Learned "in the future", so every file there counts as older.
        let later = "2999-01-01T00:00:00.000Z";
        let m = mark_start(&data, start.as_bytes(), later, false).unwrap();
        assert!(m.made, "the data folder was made by this call");
        assert!(m.line.is_some_and(|l| l.contains("session s1")));
        let root = abs(tmp.path(), "claude/projects");
        let learned = crate::setup::learned_roots(&data);
        assert_eq!(learned.len(), 1);
        assert_eq!(
            (learned[0].root.as_str(), learned[0].learned.as_str()),
            (root.as_str(), later)
        );
        // The learned root is not written into the person's settings file.
        let settings = std::fs::read_to_string(data.join("_europenny/europenny.toml")).unwrap();
        assert!(!settings.contains("roots"), "{settings}");
        let c = sessions_config(&data).unwrap();
        assert!(c.learned && c.roots == [root.clone()] && c.learned_since == [later]);
        let v = queue_view(&data).unwrap();
        assert_eq!(v.find("s1").unwrap().size, Some(1));
        // The sweep takes the chat the hook registered, not the older one.
        let rep = sweep(&data, "2026-12-21T08:01:00.000Z", false).unwrap();
        assert_eq!((rep.listed, rep.before_learned), (1, 1));
        assert!(
            rep.render_text()
                .contains("1 older transcripts in the learned roots were left out")
        );
        assert!(queue_view(&data).unwrap().find("old").is_none());
        // A chat under a second root adds that root.
        std::fs::create_dir_all(tmp.path().join("other/projects/q")).unwrap();
        let o = abs(tmp.path(), "other/projects/q/s3.jsonl");
        std::fs::write(&o, "z").unwrap();
        let input = serde_json::json!({"session_id": "s3", "transcript_path": o, "hook_event_name": "SessionStart"}).to_string();
        let m = mark_start(&data, input.as_bytes(), "2000-01-01T00:00:00.000Z", false).unwrap();
        assert!(!m.made);
        assert!(m.line.unwrap().contains("this chat is session s3"));
        assert_eq!(sessions_config(&data).unwrap().roots.len(), 2);
        let r = queue_view(&data).unwrap().find("s3").unwrap().clone();
        assert_eq!(r.state, State::New);
        // A path without the shape teaches nothing; the start line says
        // why and what fixes it.
        let other = tmp.path().join("fresh");
        let bad = abs(tmp.path(), "claude/projects/p/x.jsonl");
        let input = serde_json::json!({"session_id": "s4", "transcript_path": bad, "hook_event_name": "SessionStart"}).to_string();
        let m = mark_start(&other, input.as_bytes(), "2026-12-21T08:03:00.000Z", false).unwrap();
        let line = m.line.unwrap();
        assert!(
            line.starts_with("europenny: this chat (session s4) is not registered")
                && line.contains("not named after the session")
                && line.contains("to fix it, name the folder"),
            "{line}"
        );
        assert!(!line.contains('\n'));
        assert!(crate::setup::learned_roots(&other).is_empty());
        let r = queue_view(&other).unwrap().find("s4").unwrap().clone();
        assert!(r.reason.unwrap().contains("not named after the session"));
        // A configured root wins over the learned ones and is listed whole.
        std::fs::write(
            data.join("_europenny/europenny.toml"),
            format!("[sessions]\nroots = [\"{}\"]\n", root.replace('\\', "/")),
        )
        .unwrap();
        let c = sessions_config(&data).unwrap();
        assert!(!c.learned && c.roots.len() == 1 && c.learned_since.is_empty());
        let rep = sweep(&data, "2026-12-21T08:04:00.000Z", false).unwrap();
        assert_eq!((rep.listed, rep.before_learned), (2, 0));
        // Outside the configured roots: refused, the fix named.
        let input = serde_json::json!({"session_id": "s5", "transcript_path": abs(tmp.path(), "other/projects/q/s5.jsonl"), "hook_event_name": "SessionStart"}).to_string();
        let line = mark_start(&data, input.as_bytes(), "T", false)
            .unwrap()
            .line
            .unwrap();
        assert!(
            line.contains("not below a root named in [sessions] roots")
                && line.contains("to fix it, add"),
            "{line}"
        );
    }

    #[test]
    fn learned_time_and_failed_starts_are_decided_on_strings() {
        assert!(after_learned(
            Some("2026-12-21T08:00:00Z"),
            "2026-12-21T08:00:00.500Z"
        ));
        assert!(after_learned(
            Some("2026-12-21T09:00:00Z"),
            "2026-12-21T08:00:00.000Z"
        ));
        assert!(!after_learned(
            Some("2026-12-21T07:59:59Z"),
            "2026-12-21T08:00:00.000Z"
        ));
        assert!(!after_learned(None, "2026-12-21T08:00:00.000Z"));
        let p = if cfg!(windows) {
            "C:\\x\\projects\\p\\s1.jsonl"
        } else {
            "/x/projects/p/s1.jsonl"
        };
        let start = serde_json::json!({"session_id": "s1", "transcript_path": p, "hook_event_name": "SessionStart"}).to_string();
        let line = start_refusal(start.as_bytes(), "the data folder is a file", false).unwrap();
        assert!(
            line.starts_with("europenny: this chat (session s1) is not registered")
                && line.contains("the data folder is a file; to fix it, set the data folder"),
            "{line}"
        );
        assert!(start_refusal(start.as_bytes(), "x", true).is_none());
        let end = start.replace("SessionStart", "SessionEnd");
        assert!(start_refusal(end.as_bytes(), "x", false).is_none());
        let odd = serde_json::json!({"hook_event_name": "SessionStart"}).to_string();
        let line = start_refusal(odd.as_bytes(), "no session_id", false).unwrap();
        assert!(
            line.starts_with("europenny: this chat is not registered")
                && line.contains("update europenny"),
            "{line}"
        );
        assert!(start_refusal(b"not json", "x", false).is_none());
    }

    /// Item 8: a transcript path is accepted only below a configured root,
    /// decided on the strings alone.
    #[test]
    fn below_a_root_is_a_decision_on_strings() {
        let base = if cfg!(windows) { "C:" } else { "" };
        let at = |p: &str| format!("{base}{p}");
        let roots = vec![at("/model/projects")];
        assert!(below_root(&at("/model/projects/p/s.jsonl"), &roots));
        assert!(!below_root(&at("/model/projects"), &roots));
        assert!(!below_root(&at("/model/projects-x/s.jsonl"), &roots));
        assert!(!below_root(&at("/model/projects/../etc/s.jsonl"), &roots));
        assert!(!below_root(&at("/elsewhere/s.jsonl"), &roots));
        assert!(!below_root(&at("/model/projects/p/s.jsonl"), &[]));
        assert!(!below_root("/a/s.jsonl", &["relative".to_string()]));
        if cfg!(windows) {
            let w = vec!["C:/Model/Projects".to_string()];
            assert!(below_root("c:\\model\\projects\\p\\s.jsonl", &w));
            assert!(!below_root("D:\\model\\projects\\p\\s.jsonl", &w));
        }
    }

    /// Item 5: the coverage lines, including when nothing is collected.
    #[test]
    fn a_future_temp_file_is_old_and_a_grown_gone_session_is_unread() {
        use std::time::{Duration, SystemTime};
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        assert!(tmp_is_young(Some(now - Duration::from_secs(5)), now));
        assert!(!tmp_is_young(Some(now - Duration::from_secs(61)), now));
        assert!(
            !tmp_is_young(Some(now + Duration::from_secs(3600)), now),
            "future: old"
        );
        assert!(!tmp_is_young(None, now));
        let mut e: QueueEntry = serde_json::from_value(serde_json::json!({
            "session_id": "s1", "transcript": "/t/s1.jsonl", "first_seen": "2026-12-01T00:00:00Z",
            "last_marked": "2026-12-01T00:00:00Z", "state": "gone", "source": "sweep",
            "stamp": "10-1.0", "noted": "2026-12-02T00:00:00Z", "noted_stamp": "10-1.0"
        }))
        .unwrap();
        assert!(!gone_before_read(&e), "read whole, then gone");
        e.stamp = Some("20-2.0".into());
        assert!(gone_before_read(&e), "grown after the note, then gone");
        e.noted = None;
        assert!(gone_before_read(&e));
        e.state = State::New;
        assert!(!gone_before_read(&e));
    }

    #[test]
    fn coverage_lines_say_when_nothing_is_collected() {
        let none = Coverage::default();
        assert_eq!(
            none.lines(),
            [
                "sessions: no session is registered: no hook has reported and no transcript root is configured or learned, so decisions from chats are not being collected (the europenny plugin registers every chat)"
            ]
        );
        let roots = Coverage {
            roots: 1,
            ..Coverage::default()
        };
        assert!(roots.lines()[0].contains("no session is registered yet"));
        let c = Coverage {
            registered: 5,
            unread: 2,
            partly_read: 1,
            unread_since: Some("2026-12-01T00:00:00Z".into()),
            gone_unread: 1,
            refused: 1,
            rewritten: 0,
            archived: 0,
            lost_end: 0,
            waiting: 3,
            roots: 1,
            notes: Vec::new(),
        };
        let l = c.lines().join("\n");
        assert!(
            l.contains("sessions: 2 unread, 1 with unread parts (noted up to a message, typed messages since), the oldest from 2026-12-01"),
            "{l}"
        );
        assert!(l.contains("1 gone before they were read"), "{l}");
        assert!(l.contains("1 named by a hook outside"), "{l}");
        assert!(l.contains("3 registrations waiting for a sweep"), "{l}");
        let read = Coverage {
            registered: 5,
            roots: 1,
            ..Coverage::default()
        };
        assert!(read.lines().is_empty());
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(coverage(tmp.path()).unwrap(), Coverage::default());
        assert!(coverage(&tmp.path().join("missing")).is_err());
    }

    #[test]
    fn the_queue_round_trips_and_keeps_bad_lines() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        std::fs::create_dir_all(data.join("_europenny/sessions")).unwrap();
        let mut q = Vec::new();
        register(
            &mut q,
            "a",
            "/t/a.jsonl",
            Some("/w"),
            Some(&st(1, "1-1")),
            "T",
            "hook",
        );
        let qf = QueueFile {
            entries: q,
            bad_lines: vec!["{torn".into()],
        };
        std::fs::write(data.join(QUEUE_FILE), queue_text(&qf).unwrap()).unwrap();
        assert_eq!(read_queue(data).unwrap(), qf);
        assert_eq!(
            read_queue(&tmp.path().join("nowhere")).unwrap(),
            QueueFile::default()
        );
    }

    #[test]
    fn config_roots() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        assert_eq!(sessions_config(d).unwrap(), SessionsConfig::default());
        std::fs::create_dir_all(d.join("_europenny")).unwrap();
        std::fs::write(
            d.join("_europenny/europenny.toml"),
            "[index]\nroots = []\n[sessions]\nroots = [\"/x\"]\n",
        )
        .unwrap();
        assert_eq!(sessions_config(d).unwrap().roots, ["/x"]);
        std::fs::write(
            d.join("_europenny/europenny.toml"),
            "[sessions]\nbogus = 1\n",
        )
        .unwrap();
        assert!(sessions_config(d).is_err());
        let r = SweepReport {
            skipped_names: 1,
            bad_queue_lines: 1,
            bad_spool: 1,
            warnings: vec!["w".into()],
            ..SweepReport::default()
        };
        let t = r.render_text();
        assert!(
            t.contains("no session id") && t.contains("warning: w"),
            "{t}"
        );
        let s = stat_of(&std::fs::metadata(d.join("_europenny/europenny.toml")).unwrap());
        assert!(s.stamp.starts_with(&format!("{}-", s.size)));
        assert!(stat(d).is_none());
        assert!(now_text().ends_with('Z'));
    }
}
