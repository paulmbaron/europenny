//! A data folder that sets itself up: the folder made on first use, and
//! the transcript roots learned from the hooks instead of written by hand
//! (vision: "the person sets it up once and forgets it").
//!
//! The roots are remembered in a file the tool owns,
//! `_europenny/sessions/transcript-root.json`, never in the person's
//! `europenny.toml`: a short list, each root with the time it was learned,
//! at most [`MAX_LEARNED_ROOTS`]. A root is added when a hook first names a
//! transcript of the shape `<root>/<project>/<session>.jsonl` with the root
//! folder named `projects`; a root whose folder is gone is dropped at the
//! next hook. A configured `[sessions] roots` always wins and switches
//! learning off. A file that is not a list of roots is set aside (renamed
//! with a suffix in its folder, never deleted) and learning starts again.
//! Nothing outside the data folder is written here; the data folder itself
//! is made only when its parent exists and its path is absolute.

use std::io::Write as _;
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

use crate::error::{SessionError, io_err};
use crate::names::{is_network_or_device, root_problem, transcript_path_problem};
use crate::queue::{SESSIONS_DIR, below_root};

/// The tool's own record of the learned transcript roots, relative to the
/// data folder.
pub const LEARNED_ROOT_FILE: &str = "_europenny/sessions/transcript-root.json";
const LEARNED_ROOT_NAME: &str = "transcript-root.json";
/// The name the client gives the folder that holds one folder per project.
pub const TRANSCRIPT_ROOT_NAME: &str = "projects";
/// Transcript roots learned at most; more are refused, with the fix.
pub const MAX_LEARNED_ROOTS: usize = 8;
/// The largest learned-roots file read.
const MAX_LEARNED_BYTES: u64 = 64 * 1024;

/// There from the first start on a data folder, whatever its folders are
/// called, until the person was told that europenny is on
/// ([`tell_person_once`]); relative to the data folder. One whose
/// `_europenny` held something before never has it.
pub const TELL_FILE: &str = "_europenny/sessions/tell-person";

/// What the person is told once: that europenny is on, where, which folder
/// is the inbox, what is copied there (`copies`: the archive of typed
/// messages is on), and how to be shown around. A pure function.
pub fn person_line(folder: &str, inbox: &str, made: bool, copies: bool) -> String {
    let new = if made { ", created just now" } else { "" };
    let mut s = format!(
        "europenny is on. It keeps what you decide and file in {}{new}; what waits to be filed goes into its folder {inbox}.",
        europenny_facts::one_line(folder)
    );
    if copies {
        s.push_str(
            "\nWhat you type in Claude Code and Codex chats is copied there. To turn the copy off, set archive = false under [sessions] in _europenny/europenny.toml in that folder.",
        );
    }
    s.push_str(
        "\nNew here? Say \"set up Penny\" and I will show you what I can do, in about five minutes.",
    );
    s
}

/// The path of [`TELL_FILE`], its folder checked.
fn tell_path(data_dir: &Path) -> Option<std::path::PathBuf> {
    let dir = europenny_intake::tool_subdir(data_dir, &[SESSIONS_DIR]).ok()?;
    Some(dir.join(TELL_FILE.rsplit('/').next()?))
}

/// [`person_line`], once per data folder: whoever removes [`TELL_FILE`]
/// tells it, so two chats starting at once tell it once, and where it
/// cannot be removed nothing is told.
pub(crate) fn tell_person_once(data_dir: &Path, made: bool, copies: bool) -> Option<String> {
    let names = europenny_intake::Folders::of(data_dir, None, None).ok()?;
    std::fs::remove_file(tell_path(data_dir)?).ok()?;
    Some(person_line(
        &europenny_intake::shown(data_dir),
        &names.inbox,
        made,
        copies,
    ))
}

/// There once a chat was told to offer to set Penny up; relative to the
/// data folder.
pub const OFFERED_FILE: &str = "_europenny/sessions/setup-offered";

/// True once per data folder: whoever makes [`OFFERED_FILE`] offers, so two
/// chats starting at once offer it once, and where it cannot be made nobody
/// does.
pub fn offer_setup_once(data_dir: &Path) -> bool {
    let Ok(dir) = europenny_intake::tool_subdir(data_dir, &[SESSIONS_DIR]) else {
        return false;
    };
    let name = OFFERED_FILE.rsplit('/').next().unwrap_or(OFFERED_FILE);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dir.join(name))
        .is_ok()
}

/// One transcript root the tool learned from a hook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LearnedRoot {
    /// The folder two levels above a transcript a hook named.
    pub root: String,
    /// When it was learned: the sweep lists no transcript from this root
    /// that is older (no backfill of every past chat).
    pub learned: String,
    /// The session whose hook it was learned from.
    pub session: String,
}

/// The file as written.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RootsFile {
    roots: Vec<LearnedRoot>,
    /// Roots dropped (their folder was gone) or salvaged from a file set
    /// aside, with the time they were first learned: a root learned again
    /// gets that time back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    dropped: Vec<LearnedRoot>,
}

/// Earlier roots kept at most in the file's history.
const MAX_DROPPED: usize = 16;

/// Why the learned roots cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootsProblem {
    /// The file is there and readable but is not a list of roots: a hook
    /// sets it aside and learning starts again.
    Damaged(String),
    /// The file cannot be read (a link, a folder, a read error): it is
    /// left as it is and nothing is learned.
    Unreadable(String),
}

/// A refusal with the one thing that fixes it, in one line.
pub(crate) fn refusal(why: &str, fix: &str) -> String {
    europenny_facts::one_line(&format!("{why}; to fix it, {fix}"))
}

/// The transcript root a hook's transcript path implies, or why the path
/// does not have the shape `<root>/<project>/<session>.jsonl` with the root
/// folder named `projects` and the file named after the session. A pure
/// decision on the strings.
pub fn root_of_transcript(path: &str, session_id: &str) -> Result<String, String> {
    if let Some(p) = transcript_path_problem(path) {
        return Err(p);
    }
    let shape = |why: &str| {
        let shown: String = europenny_facts::one_line(path).chars().take(120).collect();
        format!(
            "the transcript path `{shown}` does not have the shape <root>/<project>/<session>.jsonl ({why}), so no transcript root is learned from it"
        )
    };
    let p = Path::new(path);
    if p.components()
        .any(|c| matches!(c, Component::CurDir | Component::ParentDir))
    {
        return Err(shape("it holds . or .."));
    }
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned());
    if stem.as_deref() != Some(session_id) {
        return Err(shape("the file is not named after the session"));
    }
    let Some(project) = p.parent() else {
        return Err(shape("no project folder"));
    };
    if !matches!(project.components().next_back(), Some(Component::Normal(_))) {
        return Err(shape("no project folder"));
    }
    let Some(root) = project.parent() else {
        return Err(shape("no root folder"));
    };
    if !is_root_name(root) {
        return Err(shape("the root folder is not named projects"));
    }
    let root = root.to_string_lossy().into_owned();
    match root_problem(&root) {
        Some(p) => Err(p),
        None => Ok(root),
    }
}

/// True when the last part of `root` is the client's root folder name.
fn is_root_name(root: &Path) -> bool {
    matches!(
        root.components().next_back(),
        Some(Component::Normal(n)) if n.to_string_lossy().eq_ignore_ascii_case(TRANSCRIPT_ROOT_NAME)
    )
}

/// The learned roots of `data_dir`: empty when none is remembered yet, or
/// why the file cannot be used. A link in its place is not read.
pub fn read_learned_roots(data_dir: &Path) -> Result<Vec<LearnedRoot>, RootsProblem> {
    read_roots_bytes(data_dir)?
        .map_or(Ok(Vec::new()), |b| parse_learned_roots(&b))
        .map_err(RootsProblem::Damaged)
}

/// The learned-roots file's bytes, `None` when there is none.
fn read_roots_bytes(data_dir: &Path) -> Result<Option<Vec<u8>>, RootsProblem> {
    let path = data_dir.join(LEARNED_ROOT_FILE);
    let m = match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(RootsProblem::Unreadable(format!(
                "{LEARNED_ROOT_FILE} cannot be read ({e})"
            )));
        }
        Ok(m) => m,
    };
    if m.file_type().is_symlink() || !m.is_file() {
        return Err(RootsProblem::Unreadable(format!(
            "{LEARNED_ROOT_FILE} is a link or a folder, not a file of the tool"
        )));
    }
    if m.len() > MAX_LEARNED_BYTES {
        // This version never writes as much.
        return Err(RootsProblem::Damaged(europenny_facts::newer_version(
            LEARNED_ROOT_FILE,
            &format!("larger than {MAX_LEARNED_BYTES} bytes"),
        )));
    }
    std::fs::read(&path)
        .map(Some)
        .map_err(|e| RootsProblem::Unreadable(format!("{LEARNED_ROOT_FILE} cannot be read ({e})")))
}

/// The learned roots in `bytes`, or why they are not a list of at most
/// [`MAX_LEARNED_ROOTS`] roots, each an absolute local folder named
/// `projects` with the time it was learned. A pure decision on the bytes.
pub fn parse_learned_roots(bytes: &[u8]) -> Result<Vec<LearnedRoot>, String> {
    parse_roots_file(bytes).map(|f| f.roots)
}

/// [`parse_learned_roots`], with the history of earlier roots (entries of
/// it that are not transcript roots are left out of it).
fn parse_roots_file(bytes: &[u8]) -> Result<RootsFile, String> {
    let mut f: RootsFile = serde_json::from_slice(bytes).map_err(|e| match e.to_string() {
        why if europenny_facts::is_newer_data(&why) => {
            europenny_facts::newer_version(LEARNED_ROOT_FILE, &why)
        }
        _ => format!("{LEARNED_ROOT_FILE} is not a list of transcript roots"),
    })?;
    if f.roots.len() > MAX_LEARNED_ROOTS {
        // This version never writes more.
        return Err(europenny_facts::newer_version(
            LEARNED_ROOT_FILE,
            &format!("more than {MAX_LEARNED_ROOTS} roots"),
        ));
    }
    for l in &f.roots {
        let named = is_root_name(Path::new(&l.root));
        if !named || root_problem(&l.root).is_some() || l.learned.trim().is_empty() {
            return Err(format!(
                "{LEARNED_ROOT_FILE} holds an entry that is not a transcript root"
            ));
        }
    }
    f.dropped.retain(is_root_entry);
    Ok(f)
}

/// True when `l` names a transcript root with the time it was learned.
fn is_root_entry(l: &LearnedRoot) -> bool {
    is_root_name(Path::new(&l.root))
        && root_problem(&l.root).is_none()
        && !l.learned.trim().is_empty()
}

/// The roots a file that is not a list of roots still names, each with the
/// time it was learned: whatever JSON objects in it hold a `root` and a
/// `learned` that are a transcript root. What a set-aside file tells. A
/// pure decision on the bytes.
pub fn salvage_roots(bytes: &[u8]) -> Vec<LearnedRoot> {
    fn walk(v: &serde_json::Value, out: &mut Vec<LearnedRoot>) {
        match v {
            serde_json::Value::Object(m) => {
                if let (Some(r), Some(l)) = (
                    m.get("root").and_then(serde_json::Value::as_str),
                    m.get("learned").and_then(serde_json::Value::as_str),
                ) {
                    let e = LearnedRoot {
                        root: r.to_string(),
                        learned: l.to_string(),
                        session: String::new(),
                    };
                    if is_root_entry(&e) {
                        out.push(e);
                    }
                }
                m.values().for_each(|x| walk(x, out));
            }
            serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(bytes) {
        walk(&v, &mut out);
    }
    out
}

/// The learned roots, or none when the file cannot be used: what the
/// readers (sweep, coverage) take. Only a hook repairs the file.
pub fn learned_roots(data_dir: &Path) -> Vec<LearnedRoot> {
    read_learned_roots(data_dir).unwrap_or_default()
}

/// The roots after a hook ([`next_learned_roots`]); `full` when the root
/// found was new and the list had no room for it; `dropped`: the history of
/// earlier roots to keep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextRoots {
    pub roots: Vec<LearnedRoot>,
    pub full: bool,
    pub dropped: Vec<LearnedRoot>,
}

/// The roots after a hook: the ones whose folder is gone dropped
/// (`exists` says) into the history, then `found` added when it is new and
/// there is room, learned at the earliest time known for it: from the
/// history (`history`: dropped or salvaged roots), from `earlier` (what the
/// queue's entries below it were stamped with), else `now`. A root learned
/// again so keeps its boundary. A pure decision.
pub fn next_learned_roots(
    current: &[LearnedRoot],
    history: &[LearnedRoot],
    found: Option<&str>,
    session: &str,
    now: &str,
    exists: impl Fn(&str) -> bool,
    earlier: impl Fn(&str) -> Option<String>,
) -> NextRoots {
    let (mut roots, gone): (Vec<LearnedRoot>, Vec<LearnedRoot>) =
        current.iter().cloned().partition(|l| exists(&l.root));
    let mut dropped: Vec<LearnedRoot> = Vec::new();
    for l in history.iter().chain(&gone) {
        match dropped.iter_mut().find(|d| same_root(&d.root, &l.root)) {
            Some(d) if earliest(&l.learned, &d.learned) => d.clone_from(l),
            Some(_) => {}
            None => dropped.push(l.clone()),
        }
    }
    let mut full = false;
    if let Some(f) = found {
        let known = roots.iter().any(|l| same_root(&l.root, f));
        if !known && roots.len() >= MAX_LEARNED_ROOTS {
            full = true;
        } else if !known {
            let mut learned = now.to_string();
            let before = dropped
                .iter()
                .filter(|d| same_root(&d.root, f))
                .map(|d| d.learned.clone())
                .chain(earlier(f));
            for t in before {
                if earliest(&t, &learned) {
                    learned = t;
                }
            }
            dropped.retain(|d| !same_root(&d.root, f));
            roots.push(LearnedRoot {
                root: f.to_string(),
                learned,
                session: session.to_string(),
            });
        }
    }
    // The oldest history goes first when there is too much.
    dropped.sort_by(|a, b| {
        crate::transcript::utc(&b.learned).cmp(&crate::transcript::utc(&a.learned))
    });
    dropped.truncate(MAX_DROPPED);
    NextRoots {
        roots,
        full,
        dropped,
    }
}

/// True when the time `a` lies before `b` (compared as UTC; one that does
/// not parse is never earlier).
fn earliest(a: &str, b: &str) -> bool {
    match (crate::transcript::utc(a), crate::transcript::utc(b)) {
        (Some(a), Some(b)) => a < b,
        (Some(_), None) => true,
        _ => false,
    }
}

/// The same folder, compared part by part (case-insensitively on Windows).
pub(crate) fn same_root(a: &str, b: &str) -> bool {
    let parts = |p: &str| -> Vec<String> {
        Path::new(p)
            .components()
            .map(|c| {
                let s = c.as_os_str().to_string_lossy().into_owned();
                if cfg!(windows) {
                    s.to_ascii_lowercase()
                } else {
                    s
                }
            })
            .collect()
    };
    parts(a) == parts(b)
}

/// Give each learned root that `later` says is read from later than `since`
/// that time instead, under the held lock. How many; why not, when the file
/// cannot be used.
pub(crate) fn move_roots_back(
    lock: &europenny_intake::JournalLock,
    later: impl Fn(&str) -> bool,
    since: &str,
) -> Result<usize, SessionError> {
    let data = lock.data_dir();
    let bytes = match read_roots_bytes(data) {
        Ok(None) => return Ok(0),
        Ok(Some(b)) => b,
        Err(RootsProblem::Damaged(why) | RootsProblem::Unreadable(why)) => {
            return Err(SessionError::refused(why));
        }
    };
    let mut f = parse_roots_file(&bytes).map_err(SessionError::refused)?;
    let mut n = 0;
    for r in f.roots.iter_mut().filter(|r| later(&r.learned)) {
        r.learned = since.to_string();
        n += 1;
    }
    if n > 0 {
        write_learned_roots(data, &f.roots, &f.dropped)?;
    }
    Ok(n)
}

/// Write the learned roots: a new file renamed over the old name, so the
/// old file is never written through (nor a link in its place).
fn write_learned_roots(
    data_dir: &Path,
    roots: &[LearnedRoot],
    dropped: &[LearnedRoot],
) -> Result<(), SessionError> {
    let dir =
        europenny_intake::tool_subdir(data_dir, &[SESSIONS_DIR]).map_err(SessionError::refused)?;
    let target = dir.join(LEARNED_ROOT_NAME);
    let bytes = serde_json::to_vec_pretty(&RootsFile {
        roots: roots.to_vec(),
        dropped: dropped.to_vec(),
    })
    .map_err(|e| SessionError::refused(e.to_string()))?;
    if std::fs::symlink_metadata(&target).is_ok_and(|m| m.is_dir()) {
        return Err(SessionError::refused(format!(
            "{LEARNED_ROOT_FILE} is a folder"
        )));
    }
    let tmp = dir.join(format!(
        ".tmp-{}-{}-{LEARNED_ROOT_NAME}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .and_then(|mut f| f.write_all(&bytes).and_then(|()| f.sync_all()))
        .and_then(|()| std::fs::rename(&tmp, &target));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(io_err(&target)(e));
    }
    Ok(())
}

/// The name a damaged learned-roots file is set aside under: its own name
/// with the time and, from the second try on, a count. A pure decision.
pub fn set_aside_name(now: &str, attempt: usize) -> String {
    let stamp: String = now.chars().filter(char::is_ascii_alphanumeric).collect();
    if attempt == 0 {
        format!("{LEARNED_ROOT_NAME}.set-aside-{stamp}")
    } else {
        format!("{LEARNED_ROOT_NAME}.set-aside-{stamp}-{attempt}")
    }
}

/// Set the learned-roots file aside in its own folder under
/// [`set_aside_name`]: renamed to a name that does not exist, never
/// deleted and never over another file. Only a regular file is moved. The
/// new name.
fn set_aside(data_dir: &Path, now: &str) -> Result<String, SessionError> {
    let dir =
        europenny_intake::tool_subdir(data_dir, &[SESSIONS_DIR]).map_err(SessionError::refused)?;
    let src = dir.join(LEARNED_ROOT_NAME);
    let m = std::fs::symlink_metadata(&src).map_err(io_err(&src))?;
    if !m.is_file() || m.file_type().is_symlink() {
        return Err(SessionError::refused(format!(
            "{LEARNED_ROOT_FILE} is a link or a folder; it is not moved"
        )));
    }
    for attempt in 0..20 {
        let name = set_aside_name(now, attempt);
        let dst = dir.join(&name);
        match std::fs::symlink_metadata(&dst) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::fs::rename(&src, &dst).map_err(io_err(&src))?;
                return Ok(name);
            }
            Err(e) => return Err(io_err(&dst)(e)),
            Ok(_) => {}
        }
    }
    Err(SessionError::refused(format!(
        "no free name to set {LEARNED_ROOT_FILE} aside"
    )))
}

/// What a hook learned ([`learn_from_hook`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookRoots {
    /// The roots in effect, one of which holds the transcript; or why the
    /// transcript is refused, with the fix.
    pub roots: Result<Vec<String>, String>,
    /// For the start line: the learned-roots file was set aside.
    pub note: Option<String>,
}

/// The roots a chat is registered by when a newer version wrote the list,
/// which is whole and left as it is: the ones it names (`known`) and the
/// chat's own. Nothing is learned; the newer version decides from when on
/// the chat is read. A pure decision.
fn beside_newer(
    why: String,
    known: &[LearnedRoot],
    transcript: &str,
    session: &str,
    fix: &str,
) -> HookRoots {
    let mut roots: Vec<String> = known.iter().map(|l| l.root.clone()).collect();
    if !below_root(transcript, &roots) {
        match root_of_transcript(transcript, session) {
            Ok(r) => roots.push(r),
            Err(e) => {
                return HookRoots {
                    roots: Err(refusal(&e, fix)),
                    note: Some(why),
                };
            }
        }
    }
    HookRoots {
        roots: Ok(roots),
        note: Some(why),
    }
}

/// Learn from a hook when no root is configured: read the learned roots
/// (a damaged file set aside), drop the ones whose folder is gone, add the
/// transcript's root when it is new and there is room, and write the list
/// when it changed. Two hooks at the same moment may each write; the
/// later list stands and a root it lacks is learned again at its next
/// chat. Nothing outside the data folder is written.
pub fn learn_from_hook(
    data_dir: &Path,
    transcript: &str,
    session: &str,
    now: &str,
    state: Option<&Path>,
) -> HookRoots {
    const CONFIGURE: &str = "name the folder that holds this chat's project folder in [sessions] roots of _europenny/europenny.toml in the data folder";
    let start_over = format!(
        "remove {LEARNED_ROOT_FILE} from the data folder; the next chat learns the roots again"
    );
    let mut note = None;
    // A damaged file: what it still tells is kept as history, and it is
    // set aside.
    let (file, salvaged) = match read_roots_bytes(data_dir) {
        Ok(None) => (Ok(RootsFile::default()), Vec::new()),
        Ok(Some(b)) => match parse_roots_file(&b) {
            Ok(f) => (Ok(f), Vec::new()),
            Err(why) if why.contains(europenny_facts::NEWER_VERSION) => {
                return beside_newer(why, &salvage_roots(&b), transcript, session, CONFIGURE);
            }
            Err(why) => (Err(RootsProblem::Damaged(why)), salvage_roots(&b)),
        },
        Err(RootsProblem::Damaged(why)) if why.contains(europenny_facts::NEWER_VERSION) => {
            return beside_newer(why, &[], transcript, session, CONFIGURE);
        }
        Err(p) => (Err(p), Vec::new()),
    };
    let (current, history) = match file {
        Ok(f) => (f.roots, f.dropped),
        Err(RootsProblem::Unreadable(why)) => {
            return HookRoots {
                roots: Err(refusal(&why, &start_over)),
                note,
            };
        }
        Err(RootsProblem::Damaged(why)) => match set_aside(data_dir, now) {
            Ok(name) => {
                note = Some(format!(
                    "{why}; it was set aside as {name} and the transcript roots are learned again from this chat on, each from the earliest time known for it"
                ));
                (Vec::new(), salvaged)
            }
            Err(e) => {
                return HookRoots {
                    roots: Err(refusal(
                        &format!("{why}, and it could not be set aside ({e})"),
                        &start_over,
                    )),
                    note,
                };
            }
        },
    };
    let found = root_of_transcript(transcript, session);
    let gone = |r: &str| matches!(std::fs::metadata(r), Err(e) if e.kind() == std::io::ErrorKind::NotFound);
    // A root learned again keeps the earliest time known for it: the
    // history, or the boundaries the queue stamped on its chats.
    let stamped = |root: &str| -> Option<String> {
        let q = crate::queue::read_queue(data_dir).ok()?;
        q.entries
            .iter()
            .filter(|e| below_root(&e.transcript, &[root.to_string()]))
            .filter_map(|e| e.read_from.as_ref()?.since().map(str::to_string))
            .min_by_key(|t| crate::transcript::utc(t))
    };
    // Nor is one read from later than the person agreed to, unless they
    // leave the client out.
    let left_out = || {
        crate::queue::sessions_config(data_dir)
            .map_or(true, |c| c.left_out(crate::client::Client::ClaudeCode))
    };
    let agreed = || {
        crate::onboarding::agreed_since(state, data_dir)
            .ok()
            .flatten()
            .filter(|_| !left_out())
    };
    let from = |root: &str| {
        let times = stamped(root).into_iter().chain(agreed());
        times.min_by_key(|t| crate::transcript::utc(t))
    };
    let mut next = next_learned_roots(
        &current,
        &history,
        found.as_deref().ok(),
        session,
        now,
        |r| !gone(r),
        from,
    );
    if (next.roots != current || next.dropped != history)
        && let Err(e) = write_learned_roots(data_dir, &next.roots, &next.dropped)
    {
        let before: Vec<String> = current.iter().map(|l| l.root.clone()).collect();
        if !below_root(transcript, &before) {
            return HookRoots {
                roots: Err(refusal(
                    &format!("the transcript root could not be remembered ({e})"),
                    "make sure the data folder can be written; the next chat tries again",
                )),
                note,
            };
        }
        next.roots = current;
    }
    let roots: Vec<String> = next.roots.iter().map(|l| l.root.clone()).collect();
    let refused = if below_root(transcript, &roots) {
        return HookRoots {
            roots: Ok(roots),
            note,
        };
    } else if next.full {
        refusal(
            &format!(
                "{MAX_LEARNED_ROOTS} transcript roots are learned already and this chat's root is not one of them"
            ),
            "name the roots to read in [sessions] roots of _europenny/europenny.toml in the data folder (that switches learning off)",
        )
    } else {
        match found {
            Err(why) => refusal(&why, CONFIGURE),
            Ok(_) => refusal(
                "the transcript is not below a learned transcript root",
                CONFIGURE,
            ),
        }
    };
    HookRoots {
        roots: Err(refused),
        note,
    }
}

/// Why a missing data folder at `path` is not made, if it is not: the path
/// must be absolute and no network or device path, and its parent must
/// exist (`parent_is_dir`): only the last folder is ever made. A pure
/// decision on the string.
pub fn create_problem(path: &str, parent_is_dir: bool) -> Option<String> {
    let shown: String = europenny_facts::one_line(path).chars().take(120).collect();
    if path.trim().is_empty() {
        return Some("the data folder is empty".into());
    }
    if is_network_or_device(path) {
        return Some(format!(
            "the data folder {shown} is a network or device path; it is not made"
        ));
    }
    if !Path::new(path).is_absolute() {
        return Some(format!(
            "the data folder {shown} does not exist and is not an absolute path; it is not made"
        ));
    }
    if Path::new(path)
        .components()
        .any(|c| matches!(c, Component::CurDir | Component::ParentDir))
    {
        return Some(format!(
            "the data folder {shown} holds . or ..; it is not made"
        ));
    }
    (!parent_is_dir).then(|| {
        format!("the data folder {shown} does not exist and neither does the folder it would be in; it is not made")
    })
}

/// Make the data folder ready for first use: the folder itself when it is
/// missing (see [`create_problem`]), its `_europenny/` folder and, for a
/// folder europenny never worked in, the folder names and the inbox
/// ([`europenny_intake::Folders::set_up_new`]). Nothing
/// outside the data folder is written. True when the data folder was made.
pub fn ensure_data_dir(data_dir: &Path) -> Result<bool, SessionError> {
    // The person's data folder may itself be reached through a link, as
    // everywhere else in the tool; what the tool makes inside is checked.
    let made = match std::fs::metadata(data_dir) {
        Ok(m) if m.is_dir() => false,
        Ok(_) => {
            return Err(SessionError::refused(format!(
                "the data folder {} is a file, not a folder",
                europenny_intake::shown(data_dir)
            )));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let shown = data_dir.to_string_lossy();
            let parent_is_dir = data_dir
                .parent()
                .is_some_and(|p| !p.as_os_str().is_empty() && p.is_dir());
            if let Some(p) = create_problem(&shown, parent_is_dir) {
                return Err(SessionError::refused(p));
            }
            match std::fs::create_dir(data_dir) {
                Ok(()) => true,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
                Err(e) => return Err(io_err(data_dir)(e)),
            }
        }
        Err(e) => return Err(io_err(data_dir)(e)),
    };
    let first = !europenny_intake::used_before(data_dir);
    // The names first: nothing is written into a folder without them.
    let new = europenny_intake::Folders::set_up_new(data_dir)
        .map_err(|e| SessionError::refused(e.to_string()))?;
    let own = europenny_intake::tool_subdir(data_dir, &[]).map_err(SessionError::refused)?;
    // Of two first starts at once only one leaves the note: the one that wrote
    // the settings or, in a folder that keeps its old names and gets none,
    // the one that makes the sessions folder.
    let due = first
        && (new
            || (!own.join("europenny.toml").exists()
                && std::fs::create_dir(own.join(SESSIONS_DIR)).is_ok()));
    if due && let Some(p) = tell_path(data_dir) {
        // Without it the person is not told; nothing else depends on it.
        let _ = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(p);
    }
    Ok(made)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Told at the first registered start on a folder set up as new, also
    /// when the sweep came first; never on a folder used before.
    #[test]
    fn who_is_told_and_who_is_not() {
        let tmp = tempfile::tempdir().unwrap();
        let chat = tmp.path().join("projects/p/s1.jsonl");
        std::fs::create_dir_all(chat.parent().unwrap()).unwrap();
        std::fs::write(&chat, "x").unwrap();
        let now = "2026-12-22T08:00:00.000Z";
        let start = |data: &Path| {
            let input = serde_json::json!({"session_id": "s1", "transcript_path": chat, "hook_event_name": "SessionStart"});
            crate::queue::mark_start(data, input.to_string().as_bytes(), now, false)
                .unwrap()
                .person
        };
        let folder_with = |n: &str, file: &str, text: &str| {
            let d = tmp.path().join(n);
            let f = d.join(file);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, text).unwrap();
            d
        };
        let folder = |n: &str, file: &str| folder_with(n, file, "");
        for (n, used) in [
            ("queue", "_europenny/sessions/queue.jsonl"),
            ("decisions", "_europenny/decisions.md"),
        ] {
            assert_eq!(start(&folder(n, used)), None, "{n}");
        }
        let fresh = tmp.path().join("fresh");
        let said = start(&fresh).unwrap();
        assert!(said.contains("its folder inbox"), "{said}");
        assert_eq!(start(&fresh), None);
        // The person's own inbox is left alone, and the name in use said.
        let own = folder("own", "inbox/todo.txt");
        let said = start(&own).unwrap();
        assert!(said.contains("its folder europenny-inbox"), "{said}");
        // Settings written before the first start are kept and no earlier use.
        let archive_off = "[sessions]\narchive = false\n";
        let set = folder_with("settings", "_europenny/europenny.toml", archive_off);
        let said = start(&set).unwrap();
        assert!(
            said.contains("its folder inbox.") && !said.contains("is copied there"),
            "{said}"
        );
        assert_eq!(start(&set), None);
        let text = std::fs::read_to_string(set.join("_europenny/europenny.toml")).unwrap();
        assert!(text.starts_with(archive_off), "{text}");
        // Whatever its folders are called: europenny was never on here.
        let sheet = "---\nid: a\nsubject: car\n---\n";
        for (n, file, text, inbox) in [
            ("akten", "Auto/Akten/Vertrag.pdf", "x", "inbox"),
            ("sheet", "auto/akten/a.md", sheet, "eingang"),
            ("eingang", "eingang/a.pdf", "x", "inbox"),
        ] {
            let d = folder_with(n, file, text);
            let said = start(&d).unwrap_or_default();
            assert!(
                said.contains(&format!("its folder {inbox}.")),
                "{n}: {said}"
            );
            assert_eq!(start(&d), None, "{n}");
        }
        // The sweep that runs beside the first start may come first.
        let swept = tmp.path().join("swept");
        crate::queue::sweep(&swept, now, false).unwrap();
        assert!(start(&swept).is_some());
    }

    #[test]
    fn the_person_is_told_once() {
        let tmp = tempfile::tempdir().unwrap();
        let used = tempfile::tempdir().unwrap();
        assert!(tell_person_once(used.path(), true, true).is_none());
        ensure_data_dir(tmp.path()).unwrap();
        let said = tell_person_once(tmp.path(), true, true).unwrap();
        assert!(
            said.contains(", created just now;") && said.contains("archive = false"),
            "{said}"
        );
        ensure_data_dir(tmp.path()).unwrap();
        assert!(tell_person_once(tmp.path(), false, true).is_none());
        let off = person_line("C:/papers", "inbox", false, false);
        assert_eq!(
            off,
            "europenny is on. It keeps what you decide and file in C:/papers; what waits to be filed goes into its folder inbox.\nNew here? Say \"set up Penny\" and I will show you what I can do, in about five minutes."
        );
        assert_eq!(said.lines().count(), 3, "{said}");
    }

    fn at(p: &str) -> String {
        if cfg!(windows) {
            format!("C:{}", p.replace('/', "\\"))
        } else {
            p.to_string()
        }
    }

    fn root(r: &str, learned: &str) -> LearnedRoot {
        LearnedRoot {
            root: r.to_string(),
            learned: learned.to_string(),
            session: "s0".into(),
        }
    }

    #[test]
    fn the_root_is_two_folders_above_the_transcript() {
        let t = at("/home/model/.claude/projects/-home-model-code/s1.jsonl");
        assert_eq!(
            root_of_transcript(&t, "s1").unwrap(),
            at("/home/model/.claude/projects")
        );
        for (path, why) in [
            (
                at("/home/model/.claude/projects/s1.jsonl"),
                "named projects",
            ),
            (at("/home/model/.claude/projects/p/s2.jsonl"), "named after"),
            (at("/home/model/.claude/other/p/s1.jsonl"), "named projects"),
            (at("/home/model/projects/p/../s1.jsonl"), ". or .."),
            (at("/s1.jsonl"), "shape"),
            ("relative/projects/p/s1.jsonl".to_string(), "not absolute"),
            ("//server/share/projects/p/s1.jsonl".to_string(), "network"),
            (at("/home/model/projects/p/s1.txt"), ".jsonl"),
        ] {
            let e = root_of_transcript(&path, "s1").unwrap_err();
            assert!(e.contains(why), "{path}: {e}");
        }
    }

    #[test]
    fn learned_roots_are_a_short_list_decided_on_strings() {
        let a = at("/a/projects");
        let b = at("/b/projects");
        let t1 = "2026-12-21T08:00:00.000Z";
        let t2 = "2026-12-21T09:00:00.000Z";
        // A new root is added with its time; a known one is not added again.
        let n = next_learned_roots(&[], &[], Some(&a), "s1", t1, |_| true, |_| None);
        assert_eq!(
            n.roots,
            [LearnedRoot {
                root: a.clone(),
                learned: t1.into(),
                session: "s1".into()
            }]
        );
        let n2 = next_learned_roots(&n.roots, &[], Some(&a), "s2", t2, |_| true, |_| None);
        assert_eq!(n2.roots, n.roots);
        let n3 = next_learned_roots(&n.roots, &[], Some(&b), "s2", t2, |_| true, |_| None);
        assert_eq!(n3.roots.len(), 2);
        assert_eq!(n3.roots[1].learned, t2);
        // A root whose folder is gone is dropped.
        let n4 = next_learned_roots(&n3.roots, &[], None, "s3", t2, |r| r != a, |_| None);
        assert_eq!(n4.roots.len(), 1);
        assert_eq!(n4.roots[0].root, b);
        // ... into the history; learned again, it gets its first time back,
        // or an earlier one the queue knows, never a later one.
        assert_eq!(
            n4.dropped,
            [root(&a, t1)].map(|mut r| {
                r.session = "s1".into();
                r
            })
        );
        let t3 = "2026-12-21T10:00:00.000Z";
        let back = next_learned_roots(
            &n4.roots,
            &n4.dropped,
            Some(&a),
            "s4",
            t3,
            |_| true,
            |_| None,
        );
        assert_eq!(back.roots[1].learned, t1);
        assert!(back.dropped.is_empty());
        let early = "2026-12-20T07:00:00.000Z";
        let q = next_learned_roots(
            &[],
            &[],
            Some(&a),
            "s5",
            t3,
            |_| true,
            |_| Some(early.into()),
        );
        assert_eq!(q.roots[0].learned, early);
        let late = next_learned_roots(&[], &[], Some(&a), "s5", t1, |_| true, |_| Some(t3.into()));
        assert_eq!(late.roots[0].learned, t1);
        // A damaged file still tells its roots.
        let half =
            format!("{{\"roots\": [{{\"root\": {a:?}, \"learned\": \"{t1}\", \"extra\": 1}}]}}");
        assert_eq!(salvage_roots(half.as_bytes())[0].learned, t1);
        assert!(salvage_roots(b"not json").is_empty());
        // Up to eight; the ninth is refused, a known one still matches.
        let eight: Vec<LearnedRoot> = (0..MAX_LEARNED_ROOTS)
            .map(|i| root(&at(&format!("/r{i}/projects")), t1))
            .collect();
        let full = next_learned_roots(&eight, &[], Some(&b), "s9", t2, |_| true, |_| None);
        assert!(full.full);
        assert_eq!(full.roots, eight);
        let known = next_learned_roots(
            &eight,
            &[],
            Some(&at("/r3/projects")),
            "s9",
            t2,
            |_| true,
            |_| None,
        );
        assert!(!known.full);
        // The file: a list, each entry a root named projects.
        let text = serde_json::to_vec(&RootsFile {
            roots: eight.clone(),
            dropped: Vec::new(),
        })
        .unwrap();
        assert_eq!(parse_learned_roots(&text).unwrap(), eight);
        for bad in [
            "{\"root\": \"x\"}".to_string(),
            "not json".to_string(),
            format!("{{\"roots\": [{{\"root\": {:?}, \"learned\": \"t\", \"session\": \"s\"}}]}}", at("/a/other")),
            "{\"roots\": [{\"root\": \"relative/projects\", \"learned\": \"t\", \"session\": \"s\"}]}".to_string(),
        ] {
            assert!(parse_learned_roots(bad.as_bytes()).is_err(), "{bad}");
        }
        let nine: Vec<LearnedRoot> = (0..=MAX_LEARNED_ROOTS)
            .map(|i| root(&at(&format!("/r{i}/projects")), t1))
            .collect();
        let text = serde_json::to_vec(&RootsFile {
            roots: nine,
            dropped: Vec::new(),
        })
        .unwrap();
        assert!(
            parse_learned_roots(&text)
                .unwrap_err()
                .contains("more than 8")
        );
        // The name a damaged file is set aside under.
        assert_eq!(
            set_aside_name(t1, 0),
            "transcript-root.json.set-aside-20261221T080000000Z"
        );
        assert!(set_aside_name(t1, 2).ends_with("000Z-2"));
    }

    #[test]
    fn a_hook_learns_drops_and_refuses_with_the_fix() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        ensure_data_dir(&data).unwrap();
        let t1 = "2026-12-21T08:00:00.000Z";
        let first = tmp.path().join("one").join("projects");
        let second = tmp.path().join("two").join("projects");
        std::fs::create_dir_all(first.join("p")).unwrap();
        std::fs::create_dir_all(second.join("p")).unwrap();
        let tr = |root: &Path, id: &str| {
            root.join("p")
                .join(format!("{id}.jsonl"))
                .to_string_lossy()
                .into_owned()
        };
        assert!(read_learned_roots(&data).unwrap().is_empty());
        // The first chat teaches its root; a chat under another root adds it.
        let h = learn_from_hook(&data, &tr(&first, "s1"), "s1", t1, None);
        assert_eq!(h.roots.unwrap(), [first.to_string_lossy().into_owned()]);
        let h = learn_from_hook(&data, &tr(&second, "s2"), "s2", t1, None);
        assert_eq!(h.roots.unwrap().len(), 2);
        assert_eq!(learned_roots(&data).len(), 2);
        // A root whose folder went is dropped at the next hook.
        std::fs::remove_dir_all(tmp.path().join("one")).unwrap();
        let h = learn_from_hook(&data, &tr(&second, "s3"), "s3", t1, None);
        assert_eq!(h.roots.unwrap(), [second.to_string_lossy().into_owned()]);
        assert_eq!(learned_roots(&data).len(), 1);
        // A transcript of another shape is refused, with the fix.
        let odd = tmp.path().join("odd").join("s4.jsonl");
        let h = learn_from_hook(&data, &odd.to_string_lossy(), "s4", t1, None);
        let why = h.roots.unwrap_err();
        assert!(
            why.contains("does not have the shape") && why.contains("to fix it, name the folder"),
            "{why}"
        );
        // A damaged file is set aside, never deleted, and learning starts again.
        std::fs::write(data.join(LEARNED_ROOT_FILE), "{broken").unwrap();
        assert!(matches!(
            read_learned_roots(&data),
            Err(RootsProblem::Damaged(_))
        ));
        assert!(learned_roots(&data).is_empty());
        let h = learn_from_hook(&data, &tr(&second, "s5"), "s5", t1, None);
        assert!(h.roots.is_ok());
        let note = h.note.unwrap();
        assert!(
            note.contains("set aside as transcript-root.json.set-aside-"),
            "{note}"
        );
        let aside = data.join("_europenny/sessions").join(set_aside_name(t1, 0));
        assert_eq!(std::fs::read_to_string(aside).unwrap(), "{broken");
        assert_eq!(learned_roots(&data).len(), 1);
        // A folder in the file's place is left alone and refused.
        std::fs::remove_file(data.join(LEARNED_ROOT_FILE)).unwrap();
        std::fs::create_dir(data.join(LEARNED_ROOT_FILE)).unwrap();
        let h = learn_from_hook(&data, &tr(&second, "s6"), "s6", t1, None);
        let why = h.roots.unwrap_err();
        assert!(
            why.contains("not a file of the tool") && why.contains("to fix it, remove"),
            "{why}"
        );
        assert!(data.join(LEARNED_ROOT_FILE).is_dir());
        // No temporary file is left behind.
        let left: Vec<String> = std::fs::read_dir(data.join("_europenny/sessions"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(".tmp-"))
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn which_missing_data_folders_are_made() {
        assert!(create_problem(&at("/model/data"), true).is_none());
        for (path, parent, why) in [
            ("", true, "empty"),
            ("data", true, "not an absolute path"),
            ("\\\\server\\share\\data", true, "network"),
            ("//server/share/data", true, "network"),
            (&*at("/model/../data"), true, ". or .."),
            (&*at("/model/data"), false, "neither does"),
        ] {
            let p = create_problem(path, parent).unwrap();
            assert!(p.contains(why), "{path}: {p}");
        }
    }

    #[test]
    fn a_data_folder_is_made_on_first_use() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        assert!(ensure_data_dir(&data).unwrap());
        assert!(data.join("_europenny").is_dir());
        // A second call changes nothing.
        assert!(!ensure_data_dir(&data).unwrap());
        // Only the last folder is made.
        let deep = tmp.path().join("a").join("b");
        assert!(ensure_data_dir(&deep).is_err());
        assert!(!tmp.path().join("a").exists());
        // A file in its place is refused.
        let file = tmp.path().join("file");
        std::fs::write(&file, "x").unwrap();
        assert!(ensure_data_dir(&file).is_err());
    }
}
