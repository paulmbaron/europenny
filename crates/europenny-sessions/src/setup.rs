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
const MAX_LEARNED_BYTES: u64 = 16 * 1024;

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
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RootsFile {
    roots: Vec<LearnedRoot>,
}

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
    let path = data_dir.join(LEARNED_ROOT_FILE);
    let m = match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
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
        return Err(RootsProblem::Damaged(format!(
            "{LEARNED_ROOT_FILE} is larger than {MAX_LEARNED_BYTES} bytes"
        )));
    }
    let bytes = std::fs::read(&path).map_err(|e| {
        RootsProblem::Unreadable(format!("{LEARNED_ROOT_FILE} cannot be read ({e})"))
    })?;
    parse_learned_roots(&bytes).map_err(RootsProblem::Damaged)
}

/// The learned roots in `bytes`, or why they are not a list of at most
/// [`MAX_LEARNED_ROOTS`] roots, each an absolute local folder named
/// `projects` with the time it was learned. A pure decision on the bytes.
pub fn parse_learned_roots(bytes: &[u8]) -> Result<Vec<LearnedRoot>, String> {
    let f: RootsFile = serde_json::from_slice(bytes)
        .map_err(|_| format!("{LEARNED_ROOT_FILE} is not a list of transcript roots"))?;
    if f.roots.len() > MAX_LEARNED_ROOTS {
        return Err(format!(
            "{LEARNED_ROOT_FILE} names more than {MAX_LEARNED_ROOTS} roots"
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
    Ok(f.roots)
}

/// The learned roots, or none when the file cannot be used: what the
/// readers (sweep, coverage) take. Only a hook repairs the file.
pub fn learned_roots(data_dir: &Path) -> Vec<LearnedRoot> {
    read_learned_roots(data_dir).unwrap_or_default()
}

/// The roots after a hook ([`next_learned_roots`]); `full` when the root
/// found was new and the list had no room for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextRoots {
    pub roots: Vec<LearnedRoot>,
    pub full: bool,
}

/// The roots after a hook: the ones whose folder is gone dropped
/// (`exists` says), then `found` added, learned `now`, when it is new and
/// there is room. A pure decision.
pub fn next_learned_roots(
    current: &[LearnedRoot],
    found: Option<&str>,
    session: &str,
    now: &str,
    exists: impl Fn(&str) -> bool,
) -> NextRoots {
    let mut roots: Vec<LearnedRoot> = current
        .iter()
        .filter(|l| exists(&l.root))
        .cloned()
        .collect();
    let mut full = false;
    if let Some(f) = found {
        let known = roots.iter().any(|l| same_root(&l.root, f));
        if !known && roots.len() >= MAX_LEARNED_ROOTS {
            full = true;
        } else if !known {
            roots.push(LearnedRoot {
                root: f.to_string(),
                learned: now.to_string(),
                session: session.to_string(),
            });
        }
    }
    NextRoots { roots, full }
}

/// The same folder, compared part by part (case-insensitively on Windows).
fn same_root(a: &str, b: &str) -> bool {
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

/// Write the learned roots: a new file renamed over the old name, so the
/// old file is never written through (nor a link in its place).
fn write_learned_roots(data_dir: &Path, roots: &[LearnedRoot]) -> Result<(), SessionError> {
    let dir =
        europenny_intake::tool_subdir(data_dir, &[SESSIONS_DIR]).map_err(SessionError::refused)?;
    let target = dir.join(LEARNED_ROOT_NAME);
    let bytes = serde_json::to_vec_pretty(&RootsFile {
        roots: roots.to_vec(),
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

/// Learn from a hook when no root is configured: read the learned roots
/// (a damaged file set aside), drop the ones whose folder is gone, add the
/// transcript's root when it is new and there is room, and write the list
/// when it changed. Two hooks at the same moment may each write; the
/// later list stands and a root it lacks is learned again at its next
/// chat. Nothing outside the data folder is written.
pub fn learn_from_hook(data_dir: &Path, transcript: &str, session: &str, now: &str) -> HookRoots {
    const CONFIGURE: &str = "name the folder that holds this chat's project folder in [sessions] roots of _europenny/europenny.toml in the data folder";
    let start_over = format!(
        "remove {LEARNED_ROOT_FILE} from the data folder; the next chat learns the roots again"
    );
    let mut note = None;
    let current = match read_learned_roots(data_dir) {
        Ok(l) => l,
        Err(RootsProblem::Unreadable(why)) => {
            return HookRoots {
                roots: Err(refusal(&why, &start_over)),
                note,
            };
        }
        Err(RootsProblem::Damaged(why)) => match set_aside(data_dir, now) {
            Ok(name) => {
                note = Some(format!(
                    "{why}; it was set aside as {name} and the transcript roots are learned again from this chat on"
                ));
                Vec::new()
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
    let mut next = next_learned_roots(&current, found.as_deref().ok(), session, now, |r| !gone(r));
    if next.roots != current
        && let Err(e) = write_learned_roots(data_dir, &next.roots)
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
/// missing (see [`create_problem`]) and its `_europenny/` folder. Nothing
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
    europenny_intake::tool_subdir(data_dir, &[]).map_err(SessionError::refused)?;
    Ok(made)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let n = next_learned_roots(&[], Some(&a), "s1", t1, |_| true);
        assert_eq!(
            n.roots,
            [LearnedRoot {
                root: a.clone(),
                learned: t1.into(),
                session: "s1".into()
            }]
        );
        let n2 = next_learned_roots(&n.roots, Some(&a), "s2", t2, |_| true);
        assert_eq!(n2.roots, n.roots);
        let n3 = next_learned_roots(&n.roots, Some(&b), "s2", t2, |_| true);
        assert_eq!(n3.roots.len(), 2);
        assert_eq!(n3.roots[1].learned, t2);
        // A root whose folder is gone is dropped.
        let n4 = next_learned_roots(&n3.roots, None, "s3", t2, |r| r != a);
        assert_eq!(n4.roots.len(), 1);
        assert_eq!(n4.roots[0].root, b);
        // Up to eight; the ninth is refused, a known one still matches.
        let eight: Vec<LearnedRoot> = (0..MAX_LEARNED_ROOTS)
            .map(|i| root(&at(&format!("/r{i}/projects")), t1))
            .collect();
        let full = next_learned_roots(&eight, Some(&b), "s9", t2, |_| true);
        assert!(full.full);
        assert_eq!(full.roots, eight);
        let known = next_learned_roots(&eight, Some(&at("/r3/projects")), "s9", t2, |_| true);
        assert!(!known.full);
        // The file: a list, each entry a root named projects.
        let text = serde_json::to_vec(&RootsFile {
            roots: eight.clone(),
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
        let text = serde_json::to_vec(&RootsFile { roots: nine }).unwrap();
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
        std::fs::create_dir(&data).unwrap();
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
        let h = learn_from_hook(&data, &tr(&first, "s1"), "s1", t1);
        assert_eq!(h.roots.unwrap(), [first.to_string_lossy().into_owned()]);
        let h = learn_from_hook(&data, &tr(&second, "s2"), "s2", t1);
        assert_eq!(h.roots.unwrap().len(), 2);
        assert_eq!(learned_roots(&data).len(), 2);
        // A root whose folder went is dropped at the next hook.
        std::fs::remove_dir_all(tmp.path().join("one")).unwrap();
        let h = learn_from_hook(&data, &tr(&second, "s3"), "s3", t1);
        assert_eq!(h.roots.unwrap(), [second.to_string_lossy().into_owned()]);
        assert_eq!(learned_roots(&data).len(), 1);
        // A transcript of another shape is refused, with the fix.
        let odd = tmp.path().join("odd").join("s4.jsonl");
        let h = learn_from_hook(&data, &odd.to_string_lossy(), "s4", t1);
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
        let h = learn_from_hook(&data, &tr(&second, "s5"), "s5", t1);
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
        let h = learn_from_hook(&data, &tr(&second, "s6"), "s6", t1);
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
