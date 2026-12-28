//! The index's scope and coverage: which files of the data folder an index
//! entry may describe, and the state of each one (`indexed`, `stale`,
//! `covered`, `skipped`, `unindexed`), plus the entries whose file is gone
//! (`orphan`). See docs/INDEX.md, "Which files are in scope" and "Coverage
//! and staleness".
//!
//! Which paths are in scope is a pure decision on strings
//! ([`IndexScope::refusal`]); the walk and the stale checks only read. Links
//! are never followed. What the walk cannot see (links, unreadable folders,
//! folders nested too deep, files outside every root) is counted, never
//! dropped silently.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, SubsecRound, Utc};
use europenny_facts::{
    Entry, EntryFile, Finding, INDEX_DIR, IndexBase, MAX_FOLDER_DEPTH, entry_location,
    folder_depth, in_own_folder, is_outside, one_line, sha256_file, sha256_hex,
};
use europenny_facts::{FactBase, Unchecked};
use serde::{Deserialize, Serialize};

use crate::config::IntakeConfig;
use crate::drop::CONFIG_FILE;
use crate::error::{IntakeError, io_err};
use crate::inbox::human_size;
use crate::outside::{drive_of, drive_there};
use crate::safety::check_folder_setting;

pub use europenny_facts::OPEN_ITEMS;

/// Files `index todo` lists by default.
pub const DEFAULT_TODO_LIMIT: usize = 40;
/// Paths `index todo` names per gap in the text.
const GAP_PATHS: usize = 5;

/// The index roots and excludes of a data folder: `[index]` of
/// `_europenny/europenny.toml`, or the defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IndexScope {
    /// Top-level folders whose files are indexed.
    pub roots: Vec<String>,
    /// True when the roots come from `[index] roots`, false for the default
    /// (every top-level folder not starting with `.` or `_`, not the inbox).
    pub configured: bool,
    /// Glob patterns relative to the data folder (`*`, `?`, `**`).
    pub exclude: Vec<String>,
    #[serde(skip)]
    sheets_dir: String,
    #[serde(skip)]
    inbox_dir: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct IndexTable {
    #[serde(default)]
    roots: Option<Vec<String>>,
    #[serde(default)]
    exclude: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ConfigFile {
    #[serde(default)]
    index: Option<IndexTable>,
}

/// Why a root name from the configuration is not usable, if it is not.
fn root_problem(root: &str, inbox_dir: &str) -> Option<String> {
    if let Err(e) = check_folder_setting("an index root", root) {
        return Some(format!("{e}; a root is one top-level folder name"));
    }
    if root.starts_with(['.', '_']) {
        return Some(format!(
            "the index root `{root}` starts with `.` or `_`; such folders are not indexed"
        ));
    }
    if root.eq_ignore_ascii_case(inbox_dir) {
        return Some(format!(
            "the index root `{root}` is the inbox; inbox documents are filed with the intake"
        ));
    }
    None
}

/// Why a configured root does not match a folder on disk: the names of the
/// data folder's top level (`names`) decide; a name that differs only in
/// case is named. A pure decision on strings.
fn root_spelling_problem(root: &str, names: &[String]) -> Option<String> {
    if names.iter().any(|n| n == root) {
        return None;
    }
    let lower = root.to_lowercase();
    Some(match names.iter().find(|n| n.to_lowercase() == lower) {
        Some(n) => format!(
            "the index root `{root}` is spelled `{n}` on disk; write `{n}` in [index] roots"
        ),
        None => format!(
            "the index root `{root}` is not a folder of the data folder; fix or remove it in [index] roots"
        ),
    })
}

/// Why an exclude pattern is not usable, if it is not.
fn pattern_problem(p: &str) -> Option<String> {
    let bad = p.trim().is_empty()
        || p.contains(['\\', ':'])
        || p.starts_with('/')
        || p.split('/').any(|s| s.is_empty() || s == "." || s == "..");
    bad.then(|| {
        format!(
            "the exclude pattern `{}` must be relative to the data folder with forward slashes, for example career/archive/**",
            one_line(p)
        )
    })
}

/// File names that are never indexed: system files, Office lock files and
/// downloads or temporary files in progress. Case-insensitive.
pub fn clutter_name(name: &str) -> bool {
    let l = name.to_lowercase();
    matches!(l.as_str(), "desktop.ini" | "thumbs.db" | ".ds_store")
        || name.starts_with("~$")
        || l.ends_with(".tmp")
        || l.ends_with(".crdownload")
}

/// Files up to this size get their stamp in `index todo`; a larger one,
/// and one not stored on this machine, only through `index_stat`.
pub const TODO_STAMP_MAX_BYTES: u64 = 256 * 1024;

/// True when the file system says the file is not stored here (Windows
/// offline, recall-on-open or recall-on-data-access attributes: a cloud
/// placeholder that reading would download). False where that cannot be
/// told; the size limit decides there.
pub fn not_local(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & (0x1000 | 0x4_0000 | 0x40_0000) != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

/// The stamp `index todo` lists for `path`: a folder's listing stamp
/// (no file is read), a file's content stamp only when it is at most
/// [`TODO_STAMP_MAX_BYTES`] and stored here; otherwise none.
fn todo_stamp(
    root: &Path,
    scope: &IndexScope,
    originals: &BTreeSet<String>,
    path: &str,
    size: u64,
) -> Option<String> {
    if !path.ends_with('/') {
        if size > TODO_STAMP_MAX_BYTES {
            return None;
        }
        let meta = std::fs::symlink_metadata(abs_of(root, path)).ok()?;
        if not_local(&meta) || meta.len() > TODO_STAMP_MAX_BYTES {
            return None;
        }
    }
    stamp_of(root, scope, originals, path).ok().map(|s| s.0)
}

/// The hidden or system attribute (Windows); never set elsewhere.
pub(crate) fn hidden_or_system(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & (0x2 | 0x4) != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

fn top_names(data_dir: &Path) -> Result<Vec<String>, IntakeError> {
    let mut out: Vec<String> = std::fs::read_dir(data_dir)
        .map_err(io_err(data_dir))?
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    out.sort();
    Ok(out)
}

impl IndexScope {
    /// A scope with these roots and excludes (configured), for the sheets
    /// folder name and inbox name given. No check, no file system.
    pub fn new(
        roots: Vec<String>,
        exclude: Vec<String>,
        sheets_dir: &str,
        inbox_dir: &str,
    ) -> Self {
        IndexScope {
            roots,
            configured: true,
            exclude,
            sheets_dir: sheets_dir.to_string(),
            inbox_dir: inbox_dir.to_string(),
        }
    }

    /// The scope of the data folder: `[index]` of `europenny.toml` with the
    /// defaults for what it leaves out. A file that does not parse, names a
    /// bad root or pattern, or a root that is not a folder of the data
    /// folder spelled that way, is refused with the reason.
    pub fn load(cfg: &IntakeConfig) -> Result<Self, IntakeError> {
        let root = cfg.require_data()?;
        let path = root.join("_europenny").join("europenny.toml");
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => Some(t),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(io_err(&path)(e)),
        };
        let table = match text {
            None => None,
            Some(t) => {
                let file: ConfigFile = toml::from_str(&t).map_err(|e| {
                    IntakeError::Refused(vec![format!(
                        "{CONFIG_FILE}: {}",
                        one_line(e.to_string().trim())
                    )])
                })?;
                file.index
            }
        };
        let (roots, exclude) = match table {
            None => (None, Vec::new()),
            Some(t) => (t.roots, t.exclude),
        };
        let mut problems: Vec<String> = Vec::new();
        for r in roots.iter().flatten() {
            problems.extend(root_problem(r, &cfg.inbox_dir));
        }
        for p in &exclude {
            problems.extend(pattern_problem(p));
        }
        if problems.is_empty()
            && let Some(rs) = &roots
        {
            let names = top_names(root)?;
            for r in rs {
                if let Some(p) = root_spelling_problem(r, &names) {
                    problems.push(p);
                } else if std::fs::symlink_metadata(root.join(r))
                    .is_ok_and(|m| m.file_type().is_symlink() || !m.is_dir())
                {
                    problems.push(format!(
                        "the index root `{r}` is a link or not a folder; links are not followed"
                    ));
                }
            }
        }
        if !problems.is_empty() {
            return Err(IntakeError::Refused(
                problems
                    .into_iter()
                    .map(|p| format!("{CONFIG_FILE} [index]: {p}"))
                    .collect(),
            ));
        }
        let configured = roots.is_some();
        let roots = match roots {
            Some(r) => r,
            None => default_roots(root, &cfg.inbox_dir)?,
        };
        Ok(IndexScope {
            roots,
            configured,
            exclude,
            sheets_dir: cfg.facts.sheets_dir().to_string(),
            inbox_dir: cfg.inbox_dir.clone(),
        })
    }

    /// The root `rel` lies in (`_europenny` for the open items file).
    pub fn root_of<'a>(&'a self, rel: &str) -> Option<&'a str> {
        if rel == OPEN_ITEMS {
            return Some("_europenny");
        }
        let first = rel.split('/').next()?;
        self.roots.iter().find(|r| *r == first).map(String::as_str)
    }

    /// True for a path in a vault's sheets folder: a sheet or a filed
    /// original, which belong to the fact layer.
    pub fn is_fact_layer(&self, rel: &str) -> bool {
        let segs: Vec<&str> = rel.split('/').collect();
        segs.len() >= 2 && segs[1].eq_ignore_ascii_case(&self.sheets_dir)
    }

    /// The exclude pattern that matches `rel` or a folder above it.
    pub fn excluded_by(&self, rel: &str) -> Option<&str> {
        let trimmed = rel.strip_suffix('/').unwrap_or(rel);
        let segs: Vec<&str> = trimmed.split('/').collect();
        self.exclude
            .iter()
            .find(|p| {
                let pat: Vec<&str> = p.split('/').collect();
                (1..=segs.len()).any(|n| segs_match(&pat, &segs[..n]))
            })
            .map(String::as_str)
    }

    /// Why `rel` (relative to the data folder, forward slashes, a folder
    /// ending with `/`) may not have an index entry; `None` when it may.
    /// A pure decision on the text: nothing is read from disk.
    pub fn refusal(&self, rel: &str) -> Option<String> {
        if rel.contains('\\') {
            return Some(format!(
                "`{}` must use forward slashes, relative to the data folder",
                one_line(rel)
            ));
        }
        if is_outside(rel) || entry_location(rel).is_none() {
            return Some(format!(
                "`{}` is not a path inside the data folder: no drive, no leading /, no `.` or `..`, no empty segment, and not a file named _folder",
                one_line(rel)
            ));
        }
        if rel == OPEN_ITEMS {
            return None;
        }
        let trimmed = rel.strip_suffix('/').unwrap_or(rel);
        let segs: Vec<&str> = trimmed.split('/').collect();
        if segs.iter().any(|s| s.starts_with('.')) {
            return Some(format!(
                "`{rel}` is hidden (a name starts with `.`); hidden files are not indexed"
            ));
        }
        if in_own_folder(trimmed) {
            if trimmed == INDEX_DIR || trimmed.starts_with(&format!("{INDEX_DIR}/")) {
                return Some(format!("`{rel}` is part of the index itself"));
            }
            return Some(format!(
                "`{rel}` is in europenny's own folder (this or another europenny's); of it only {OPEN_ITEMS} is indexed"
            ));
        }
        if segs[0].eq_ignore_ascii_case(&self.inbox_dir) {
            return Some(format!(
                "`{rel}` is in the inbox; a document there is filed with the intake (intake_guide), not indexed"
            ));
        }
        if self.is_fact_layer(trimmed) {
            return Some(format!(
                "`{rel}` is in the sheets folder `{}`: a sheet or a filed original belongs to the fact layer and is not indexed",
                self.sheets_dir
            ));
        }
        if segs.iter().any(|s| s.ends_with(".europenny-tmp")) {
            return Some(format!("`{rel}` is a temporary file of europenny"));
        }
        if !rel.ends_with('/') && segs.last().is_some_and(|n| clutter_name(n)) {
            return Some(format!(
                "`{rel}` is a system, lock or temporary file; such files are excluded by default"
            ));
        }
        if self.root_of(trimmed).is_none() {
            return Some(format!(
                "`{rel}` is outside the index roots ({}); add its top folder to [index] roots in {CONFIG_FILE}",
                if self.roots.is_empty() {
                    "none".to_string()
                } else {
                    self.roots.join(", ")
                }
            ));
        }
        if let Some(p) = self.excluded_by(trimmed) {
            return Some(format!(
                "`{rel}` is excluded by the pattern `{p}` of [index] exclude"
            ));
        }
        if folder_depth(rel) > MAX_FOLDER_DEPTH {
            return Some(format!(
                "`{}` lies in more than {MAX_FOLDER_DEPTH} folders; files nested that deep are not indexed",
                one_line(rel)
            ));
        }
        None
    }
}

/// True when a top-level folder named `name` can be an area: not empty,
/// not hidden (`.`), not the tool's own folder or another `_` folder, not
/// the inbox (`inbox_dir`, any case). A pure decision on the name; every
/// list of areas shown to the person goes through it.
pub fn is_area_name(name: &str, inbox_dir: &str) -> bool {
    !name.is_empty() && !name.starts_with(['.', '_']) && !name.eq_ignore_ascii_case(inbox_dir)
}

/// Every top-level folder of the data folder that is not hidden (`.` or
/// `_`), not the inbox and not a link.
pub(crate) fn default_roots(data_dir: &Path, inbox_dir: &str) -> Result<Vec<String>, IntakeError> {
    let mut out: Vec<String> = Vec::new();
    for name in top_names(data_dir)? {
        let is_dir = std::fs::symlink_metadata(data_dir.join(&name))
            .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink() && !hidden_or_system(&m));
        if is_dir && is_area_name(&name, inbox_dir) {
            out.push(name);
        }
    }
    Ok(out)
}

/// One segment against a pattern segment with `*` and `?`, case-insensitive.
fn seg_match(pat: &str, seg: &str) -> bool {
    fn go(p: &[char], s: &[char]) -> bool {
        match p.split_first() {
            None => s.is_empty(),
            Some(('*', rest)) => (0..=s.len()).any(|i| go(rest, &s[i..])),
            Some(('?', rest)) => !s.is_empty() && go(rest, &s[1..]),
            Some((c, rest)) => s.first() == Some(c) && go(rest, &s[1..]),
        }
    }
    let p: Vec<char> = pat.to_lowercase().chars().collect();
    let s: Vec<char> = seg.to_lowercase().chars().collect();
    go(&p, &s)
}

/// Path segments against pattern segments; `**` matches any number of segments.
fn segs_match(pat: &[&str], segs: &[&str]) -> bool {
    match pat.split_first() {
        None => segs.is_empty(),
        Some((&"**", rest)) => (0..=segs.len()).any(|i| segs_match(rest, &segs[i..])),
        Some((p, rest)) => segs
            .split_first()
            .is_some_and(|(s, more)| seg_match(p, s) && segs_match(rest, more)),
    }
}

/// A modification time as the entries stamp it: UTC, to the second.
pub(crate) fn stamp_time(t: SystemTime) -> DateTime<Utc> {
    DateTime::<Utc>::from(t).trunc_subsecs(0)
}

/// The text form of a stamped time.
pub(crate) fn time_text(t: DateTime<Utc>) -> String {
    t.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// An in-scope file as the walk found it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScopeFile {
    pub path: String,
    pub size: u64,
    /// Modification time, UTC, to the second.
    pub modified: Option<DateTime<Utc>>,
}

impl ScopeFile {
    fn of(path: String, meta: &std::fs::Metadata) -> Self {
        ScopeFile {
            path,
            size: meta.len(),
            modified: meta.modified().ok().map(stamp_time),
        }
    }
}

/// Why the walk could not see a part of the data folder.
/// A gap reason in a few words, for the coverage headline.
fn gap_short(reason: &str) -> &'static str {
    match reason {
        "link" => "links not followed",
        "unreadable" => "unreadable",
        "too_deep" => "too deep",
        "hidden_attribute" => "hidden",
        "top_level_file" => "at the top level",
        "outside_roots" => "folders outside the roots",
        "own_folder" => "own folders of another europenny",
        "unreached_entry" => "indexed but not reached",
        _ => "other",
    }
}

const GAP_REASONS: [(&str, &str); 8] = [
    ("link", "links and junctions (never followed)"),
    ("unreadable", "files or folders that could not be read"),
    ("too_deep", "folders nested deeper than 32 levels"),
    (
        "hidden_attribute",
        "files and folders with the hidden or system attribute",
    ),
    (
        "top_level_file",
        "files at the top of the data folder (in no root)",
    ),
    (
        "own_folder",
        "own folders of another europenny (_europenny, never read)",
    ),
    ("outside_roots", "top-level folders outside the index roots"),
    (
        "unreached_entry",
        "entries whose file was not reached by the walk (behind a link, too deep, unreadable, hidden); not counted as gone",
    ),
];

/// What the walk found: the in-scope files, sorted by path; what it could
/// not see, by reason; and the filed originals it left to their sheets.
#[derive(Debug, Default)]
pub(crate) struct Walk {
    pub files: Vec<ScopeFile>,
    pub gaps: BTreeMap<&'static str, Vec<String>>,
    pub filed_originals: usize,
}

impl Walk {
    fn gap(&mut self, reason: &'static str, path: String) {
        self.gaps.entry(reason).or_default().push(path);
    }
}

/// Every file a sheet lists under `originals`, relative to the data folder.
pub(crate) fn filed_originals(cfg: &IntakeConfig) -> Result<BTreeSet<String>, IntakeError> {
    Ok(originals_of(&cfg.load_base()?))
}

fn originals_of(base: &FactBase) -> BTreeSet<String> {
    base.sheets()
        .iter()
        .flat_map(|s| s.originals.iter().map(|o| o.file.clone()))
        .collect()
}

/// Walk every root and the open items file. Links, hidden names, sheets
/// folders, excluded folders, clutter and filed originals are not taken;
/// what the walk cannot see is a gap. Only metadata is read.
pub(crate) fn walk_scope(
    data_dir: &Path,
    scope: &IndexScope,
    originals: &BTreeSet<String>,
) -> Walk {
    let mut w = Walk::default();
    // The top level: what is in no root is named, not dropped.
    if let Ok(read) = std::fs::read_dir(data_dir) {
        for e in read.filter_map(Result::ok) {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.')
                || name.eq_ignore_ascii_case("_europenny")
                || name.eq_ignore_ascii_case(&scope.inbox_dir)
            {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(e.path()) else {
                w.gap("unreadable", name);
                continue;
            };
            if meta.file_type().is_symlink() {
                w.gap("link", name);
            } else if hidden_or_system(&meta) {
                w.gap("hidden_attribute", name);
            } else if meta.is_file() {
                if !clutter_name(&name) {
                    w.gap("top_level_file", name);
                }
            } else if meta.is_dir() && !scope.roots.contains(&name) {
                w.gap("outside_roots", format!("{name}/"));
            }
        }
    }
    for root in &scope.roots {
        let dir = data_dir.join(root);
        if std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
        {
            walk_dir(&dir, root, 0, scope, originals, &mut w);
        }
    }
    let open = OPEN_ITEMS
        .split('/')
        .fold(data_dir.to_path_buf(), |p, s| p.join(s));
    if let Ok(m) = std::fs::symlink_metadata(&open)
        && m.is_file()
    {
        w.files.push(ScopeFile::of(OPEN_ITEMS.to_string(), &m));
    }
    w.files.sort_by(|a, b| a.path.cmp(&b.path));
    for v in w.gaps.values_mut() {
        v.sort();
    }
    w
}

/// Walk the real folder `dir` (`rel` below the data folder; `depth` 0 for a
/// root).
fn walk_dir(
    dir: &Path,
    rel: &str,
    depth: usize,
    scope: &IndexScope,
    originals: &BTreeSet<String>,
    w: &mut Walk,
) {
    let read = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => {
            w.gap("unreadable", format!("{rel}/"));
            return;
        }
    };
    for e in read {
        let Ok(e) = e else {
            w.gap("unreadable", format!("{rel}/"));
            continue;
        };
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let here = format!("{rel}/{name}");
        let Ok(meta) = std::fs::symlink_metadata(e.path()) else {
            w.gap("unreadable", here);
            continue;
        };
        if meta.file_type().is_symlink() {
            w.gap("link", here);
        } else if meta.is_dir() {
            if (depth == 0 && name.eq_ignore_ascii_case(&scope.sheets_dir))
                || scope.excluded_by(&here).is_some()
            {
                continue;
            }
            if in_own_folder(&here) {
                w.gap("own_folder", format!("{here}/"));
            } else if hidden_or_system(&meta) {
                w.gap("hidden_attribute", format!("{here}/"));
            } else if folder_depth(&format!("{here}/")) > MAX_FOLDER_DEPTH {
                // The same count as the check and the loader use.
                w.gap("too_deep", format!("{here}/"));
            } else {
                walk_dir(&e.path(), &here, depth + 1, scope, originals, w);
            }
        } else if meta.is_file() {
            if scope.refusal(&here).is_some() {
                continue;
            }
            if hidden_or_system(&meta) {
                w.gap("hidden_attribute", here);
            } else if originals.contains(&here) {
                w.filed_originals += 1;
            } else {
                w.files.push(ScopeFile::of(here, &meta));
            }
        }
    }
}

/// The state of one in-scope file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum IndexState {
    /// An entry exists and the file changed since (or the folder entry
    /// covering it is stale).
    Stale,
    /// No entry covers the file.
    Unindexed,
    /// Its own entry is present and the file unchanged.
    Indexed,
    /// A folder entry covers it.
    Covered,
    /// Its entry, or the folder entry covering it, says `skip`.
    Skipped,
}

impl IndexState {
    pub fn as_str(self) -> &'static str {
        match self {
            IndexState::Stale => "stale",
            IndexState::Unindexed => "unindexed",
            IndexState::Indexed => "indexed",
            IndexState::Covered => "covered",
            IndexState::Skipped => "skipped",
        }
    }
}

/// One in-scope file with its state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileStatus {
    pub path: String,
    pub size: u64,
    pub state: IndexState,
    /// The entry that gives the state (the file's own, or a folder entry).
    pub entry: Option<String>,
}

/// File counts per state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub files: usize,
    pub indexed: usize,
    pub stale: usize,
    pub covered: usize,
    pub skipped: usize,
    pub unindexed: usize,
}

impl Counts {
    fn add(&mut self, s: IndexState) {
        self.files += 1;
        match s {
            IndexState::Indexed => self.indexed += 1,
            IndexState::Stale => self.stale += 1,
            IndexState::Covered => self.covered += 1,
            IndexState::Skipped => self.skipped += 1,
            IndexState::Unindexed => self.unindexed += 1,
        }
    }

    /// Files with an entry of their own or a folder entry, stale ones included.
    pub fn with_entry(&self) -> usize {
        self.files - self.unindexed
    }
}

/// A part of the data folder the walk could not see, with how many and the
/// first paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Gap {
    /// `link`, `unreadable`, `too_deep`, `hidden_attribute`,
    /// `top_level_file`, `own_folder`, `outside_roots` or `unreached_entry`.
    pub reason: String,
    pub count: usize,
    pub paths: Vec<String>,
}

/// An entry whose file is unchanged but whose stamps are not (the file was
/// touched, copied or restored): its stamps are refreshed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Restamp {
    pub location: String,
    /// The described file and the content hash both the entry and the file
    /// had when it was checked; the restamp hashes again under the lock.
    pub path: String,
    pub sha256: String,
    pub size: u64,
    pub modified: Option<DateTime<Utc>>,
}

/// The state of every in-scope file and the entries that serve nothing.
#[derive(Debug, Clone, Serialize)]
pub struct Coverage {
    pub files: Vec<FileStatus>,
    /// Entries (file or folder) whose content changed since they were written.
    pub stale_entries: Vec<String>,
    /// Entry files whose file or folder is gone.
    pub orphans: Vec<EntryFile>,
    /// Entries of files that exist but are no longer in scope (a changed
    /// root or exclude); they are kept and listed.
    pub out_of_scope: Vec<String>,
    /// What the walk could not see.
    pub gaps: Vec<Gap>,
    /// Files a sheet lists as originals outside a sheets folder; covered by
    /// their sheets, not by the index.
    pub filed_originals: usize,
    /// Entries whose file is unchanged though its time or size stamp is
    /// not: content checked by hash; `index todo` refreshes their stamps.
    pub unchanged_by_hash: Vec<String>,
    /// Entries whose file's size or time differs from the stamps and that
    /// were not read (report only): counted stale, as changed since
    /// indexing by size or time.
    pub changed_by_stamp: Vec<String>,
    /// Whether every file entry was checked by content hash (`--verify`).
    pub verified: bool,
    #[serde(skip)]
    pub(crate) restamp: Vec<Restamp>,
}

impl Coverage {
    /// The counts over all files, or those of one root.
    pub fn counts(&self, scope: &IndexScope, root: Option<&str>) -> Counts {
        let mut c = Counts::default();
        for f in &self.files {
            if root.is_none_or(|r| scope.root_of(&f.path) == Some(r)) {
                c.add(f.state);
            }
        }
        c
    }
}

/// Seconds between a file's modification and the entry's `indexed` within
/// which size and time are not trusted and the file is hashed.
const NEAR_SECS: i64 = 2;

/// How a file entry's file compares with its stamps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileCheck {
    /// Size and time as stamped (and, with verify, the same content).
    Same,
    /// Size or time differ, the content hash is the one stamped.
    SameContent,
    Changed,
    /// Size or time differ from the stamps; the file was not read
    /// ([`Hashing::Never`]).
    ByStamp,
    /// The file could not be read to hash it.
    Unreadable,
}

/// When a file entry's file is read and hashed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hashing {
    /// When size or time differ from the stamps (or lie within
    /// [`NEAR_SECS`] of the write).
    Changed,
    /// Always (`--verify`).
    Always,
    /// Never: a size or time that differs is reported as such, unread
    /// (report-only runs, which must not download cloud files again and
    /// again).
    Never,
}

/// The file entry `e` against its file `f`: size and modification time
/// equal to the stamps means unchanged; otherwise, or with `verify`, the
/// file is hashed (one file) and compared with `sha256`.
fn file_check(e: &Entry, f: &ScopeFile, abs: &Path, hashing: Hashing) -> FileCheck {
    // A modification this close to the write may have happened during it,
    // in the same second as the stamp: such a file is always hashed.
    let near = match (e.modified, e.indexed) {
        (Some(m), Some(i)) => (m - i).num_seconds().abs() <= NEAR_SECS,
        _ => true,
    };
    let stamps = e.size == Some(f.size) && e.modified.is_some() && e.modified == f.modified;
    let quick = !near && stamps;
    if e.sha256.is_none() {
        // Nothing to compare with: counts as stale.
        return FileCheck::Changed;
    }
    match hashing {
        // Unread, equal stamps are trusted even within the near window.
        Hashing::Never if stamps => return FileCheck::Same,
        Hashing::Never => return FileCheck::ByStamp,
        Hashing::Changed if quick => return FileCheck::Same,
        _ => {}
    }
    let Some(want) = &e.sha256 else {
        return FileCheck::Changed;
    };
    match sha256_file(abs) {
        Ok(got) if *want == got && quick => FileCheck::Same,
        Ok(got) if *want == got => FileCheck::SameContent,
        Ok(_) => FileCheck::Changed,
        Err(_) => FileCheck::Unreadable,
    }
}

/// The text a folder entry's hash is taken over: one
/// `path<TAB>size<TAB>modified` line per covered file, sorted by path.
pub(crate) fn listing_text(files: &[&ScopeFile]) -> String {
    let mut sorted: Vec<&&ScopeFile> = files.iter().collect();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    let mut s = String::new();
    for f in sorted {
        let t = f.modified.map_or_else(|| "-".to_string(), time_text);
        let _ = writeln!(s, "{}\t{}\t{t}", f.path, f.size);
    }
    s
}

/// The SHA-256 of a folder's listing, the sum of the sizes and the newest
/// modification time.
pub(crate) fn listing_hash(files: &[&ScopeFile]) -> (String, u64, Option<DateTime<Utc>>) {
    (
        sha256_hex(listing_text(files).as_bytes()),
        files.iter().map(|f| f.size).sum(),
        files.iter().filter_map(|f| f.modified).max(),
    )
}

/// The files a folder entry for `folder` (ending with `/`) covers: those
/// below it without an entry of their own and not below a deeper folder entry.
pub(crate) fn covered_by<'a>(
    files: &'a [ScopeFile],
    index: &IndexBase,
    folder: &str,
) -> Vec<&'a ScopeFile> {
    files
        .iter()
        .filter(|f| f.path.starts_with(folder))
        .filter(|f| index.get(&f.path).is_none())
        .filter(|f| {
            index
                .folder_entry_above(&f.path)
                .is_none_or(|fe| fe.path.len() <= folder.len())
        })
        .collect()
}

/// The files a folder entry's stamp is taken over: every in-scope file
/// below `folder` (ending with `/`), whatever entries they or the folders
/// between have, so writing an entry below never makes the folder stale.
pub(crate) fn files_below<'a>(files: &'a [ScopeFile], folder: &str) -> Vec<&'a ScopeFile> {
    files
        .iter()
        .filter(|f| f.path.starts_with(folder))
        .collect()
}

/// A folder entry against the files below it now.
fn folder_changed(e: &Entry, below: &[&ScopeFile]) -> bool {
    let (hash, size, _) = listing_hash(below);
    match (&e.sha256, e.size) {
        (Some(h), Some(s)) => *h != hash || s != size,
        _ => true,
    }
}

/// The in-scope files below the folder `folder` (ending with `/`), walked
/// as the scope walk would reach them, sorted by path.
pub(crate) fn walk_folder(
    root: &Path,
    scope: &IndexScope,
    originals: &BTreeSet<String>,
    folder: &str,
) -> Vec<ScopeFile> {
    let rel = folder.trim_end_matches('/');
    let depth = rel.split('/').count() - 1;
    let mut w = Walk::default();
    walk_dir(&abs_of(root, folder), rel, depth, scope, originals, &mut w);
    w.files.sort_by(|a, b| a.path.cmp(&b.path));
    w.files
}

/// Where the file of an entry lies: `rel` in the data folder, or the
/// absolute path of a file outside it.
pub(crate) fn abs_of(data_dir: &Path, rel: &str) -> PathBuf {
    if is_outside(rel) {
        return PathBuf::from(rel);
    }
    rel.trim_end_matches('/')
        .split('/')
        .fold(data_dir.to_path_buf(), |p, s| p.join(s))
}

/// What can be said about a path of the data folder without following a
/// link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Presence {
    /// The path exists (whatever it is).
    Present,
    /// Confirmed absent: every folder above the first missing name is a
    /// plain folder, and that name was not found in it. `missing` is that
    /// name's path when it is a folder above the path (ending with `/`).
    Gone { missing: Option<String> },
    /// Cannot be observed: a folder on the way is a link or junction, not a
    /// folder, or could not be read.
    Unobservable,
}

/// Walk `rel` from the data folder one name at a time, never through a
/// link: present, confirmed gone, or not observable.
pub(crate) fn observe(data_dir: &Path, rel: &str) -> Presence {
    let segs: Vec<&str> = rel.trim_end_matches('/').split('/').collect();
    let mut cur = data_dir.to_path_buf();
    for (i, seg) in segs.iter().enumerate() {
        cur.push(seg);
        let last = i + 1 == segs.len();
        match std::fs::symlink_metadata(&cur) {
            Ok(_) if last => return Presence::Present,
            Ok(m) if m.is_dir() && !m.file_type().is_symlink() => {}
            Ok(_) => return Presence::Unobservable,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Presence::Gone {
                    missing: (!last).then(|| format!("{}/", segs[..=i].join("/"))),
                };
            }
            Err(_) => return Presence::Unobservable,
        }
    }
    Presence::Present
}

/// Entries that loaded and whose file or folder is confirmed gone (see
/// [`observe`]): a file that does not load as an entry is never an orphan,
/// and a path behind a link or an unreadable folder is not gone but cannot
/// be observed.
pub(crate) fn find_orphans(data_dir: &Path, index: &IndexBase) -> Vec<EntryFile> {
    index
        .files()
        .iter()
        .filter(|f| f.loaded && matches!(observe(data_dir, &f.path), Presence::Gone { .. }))
        .cloned()
        .collect()
}

/// Entries that loaded and whose file cannot be observed (behind a link or
/// junction, or below an unreadable folder or a file).
pub(crate) fn find_unobservable(data_dir: &Path, index: &IndexBase) -> Vec<EntryFile> {
    index
        .files()
        .iter()
        .filter(|f| f.loaded && observe(data_dir, &f.path) == Presence::Unobservable)
        .cloned()
        .collect()
}

/// The state of every in-scope file of the data folder. File entries are
/// checked by size and modification time and, where those differ, by
/// content hash; `verify` hashes every one.
pub fn coverage(
    cfg: &IntakeConfig,
    scope: &IndexScope,
    index: &IndexBase,
    verify: bool,
) -> Result<Coverage, IntakeError> {
    let hashing = if verify {
        Hashing::Always
    } else {
        Hashing::Changed
    };
    coverage_with(cfg, scope, index, hashing)
}

/// [`coverage`] with the hashing rule given.
pub(crate) fn coverage_with(
    cfg: &IntakeConfig,
    scope: &IndexScope,
    index: &IndexBase,
    hashing: Hashing,
) -> Result<Coverage, IntakeError> {
    let verify = hashing == Hashing::Always;
    let root = cfg.require_data()?;
    let walk = walk_scope(root, scope, &filed_originals(cfg)?);
    let files = &walk.files;
    // A folder entry's stamp covers every file below it.
    let mut folder_stale: HashMap<&str, bool> = HashMap::new();
    for e in index.entries().iter().filter(|e| e.is_folder()) {
        folder_stale.insert(
            e.path.as_str(),
            folder_changed(e, &files_below(files, &e.path)),
        );
    }
    let mut stale_entries: Vec<String> = Vec::new();
    let mut unchanged_by_hash: Vec<String> = Vec::new();
    let mut changed_by_stamp: Vec<String> = Vec::new();
    let mut restamp: Vec<Restamp> = Vec::new();
    let mut out: Vec<FileStatus> = Vec::with_capacity(files.len());
    for f in files {
        let (state, entry) = if let Some(e) = index.get(&f.path) {
            let check = file_check(e, f, &abs_of(root, &f.path), hashing);
            if check == FileCheck::ByStamp {
                changed_by_stamp.push(e.path.clone());
            }
            if check == FileCheck::SameContent {
                unchanged_by_hash.push(e.path.clone());
                restamp.push(Restamp {
                    location: e.entry_path.clone(),
                    path: e.path.clone(),
                    sha256: e.sha256.clone().unwrap_or_default(),
                    size: f.size,
                    modified: f.modified,
                });
            }
            // Not read, or not readable: not known to be unchanged.
            let state = if matches!(
                check,
                FileCheck::Changed | FileCheck::ByStamp | FileCheck::Unreadable
            ) {
                stale_entries.push(e.path.clone());
                IndexState::Stale
            } else if e.skip.is_some() {
                IndexState::Skipped
            } else {
                IndexState::Indexed
            };
            (state, Some(e.path.clone()))
        } else if let Some(fe) = index.folder_entry_above(&f.path) {
            let state = if folder_stale.get(fe.path.as_str()).copied().unwrap_or(true) {
                IndexState::Stale
            } else if fe.skip.is_some() {
                IndexState::Skipped
            } else {
                IndexState::Covered
            };
            (state, Some(fe.path.clone()))
        } else {
            (IndexState::Unindexed, None)
        };
        out.push(FileStatus {
            path: f.path.clone(),
            size: f.size,
            state,
            entry,
        });
    }
    let orphans = find_orphans(root, index);
    let is_orphan = |p: &str| orphans.iter().any(|o| o.path == p);
    // A folder entry whose folder is gone is an orphan, not stale.
    let mut folders: Vec<String> = folder_stale
        .iter()
        .filter(|(p, s)| **s && !is_orphan(p))
        .map(|(p, _)| (*p).to_string())
        .collect();
    folders.sort();
    stale_entries.extend(folders);
    let out_of_scope: Vec<String> = index
        .entries()
        .iter()
        .filter(|e| scope.refusal(&e.path).is_some() && !is_orphan(&e.path))
        .map(|e| e.path.clone())
        .collect();
    // An entry in scope by its path that is not confirmed gone but was not
    // walked (behind a link, too deep, unreadable, hidden): named, not
    // dropped, never an orphan.
    let walked: BTreeSet<&str> = files.iter().map(|f| f.path.as_str()).collect();
    let mut gap_map = walk.gaps.clone();
    for e in index.entries() {
        if !e.is_folder()
            && !walked.contains(e.path.as_str())
            && scope.refusal(&e.path).is_none()
            && !is_orphan(&e.path)
        {
            gap_map
                .entry("unreached_entry")
                .or_default()
                .push(e.path.clone());
        }
    }
    let gaps = GAP_REASONS
        .iter()
        .filter_map(|(reason, _)| {
            gap_map.get(reason).map(|paths| Gap {
                reason: (*reason).to_string(),
                count: paths.len(),
                paths: paths.clone(),
            })
        })
        .collect();
    Ok(Coverage {
        files: out,
        stale_entries,
        orphans,
        out_of_scope,
        gaps,
        filed_originals: walk.filed_originals,
        unchanged_by_hash,
        changed_by_stamp,
        verified: verify,
        restamp,
    })
}

/// How an entry's file or folder compares with the entry, for one entry
/// (a card, a deadline): no walk of the whole data folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum EntryState {
    /// The file (or the files a folder entry covers) is as the entry says.
    Unchanged,
    /// It changed since the entry was written.
    Changed,
    /// The file or folder is gone.
    Gone,
    /// The file exists but is no longer in the index scope.
    OutOfScope,
    /// It could not be compared: behind a link, unreadable, or of the
    /// other kind (a folder where a file was indexed).
    Unchecked(Unchecked),
}

impl EntryState {
    pub fn as_str(self) -> &'static str {
        match self {
            EntryState::Unchanged => "unchanged",
            EntryState::Changed => "changed",
            EntryState::Gone => "gone",
            EntryState::OutOfScope => "out_of_scope",
            EntryState::Unchecked(_) => "unchecked",
        }
    }
}

/// Checks single entries against their files. Make one per call (it reads
/// the scope and the sheets' originals once) and ask it for the handful of
/// entries a card or a list shows. Only reads.
#[derive(Debug, Clone)]
pub struct EntryChecker {
    root: PathBuf,
    scope: IndexScope,
    originals: BTreeSet<String>,
}

impl EntryChecker {
    pub fn new(cfg: &IntakeConfig) -> Result<Self, IntakeError> {
        Ok(EntryChecker {
            root: cfg.require_data()?.to_path_buf(),
            scope: IndexScope::load(cfg)?,
            originals: filed_originals(cfg)?,
        })
    }

    /// [`Self::new`] with the sheets already loaded, so they are not read
    /// again.
    pub fn with_base(cfg: &IntakeConfig, base: &FactBase) -> Result<Self, IntakeError> {
        Ok(EntryChecker {
            root: cfg.require_data()?.to_path_buf(),
            scope: IndexScope::load(cfg)?,
            originals: originals_of(base),
        })
    }

    /// The state of `entry`'s file: size and time as stamped, else its
    /// content hash; for a folder entry, the listing of the files it covers.
    ///
    /// Every folder on the path and the file itself are looked at without
    /// following links: a link anywhere on the path makes the entry
    /// `unchecked (behind a link)`, as the walk does not enter links either.
    /// A path that cannot be read is `unchecked`, never `changed`.
    /// `_index` is kept for callers: the folder stamp covers every file below
    /// the folder and no longer depends on other entries.
    pub fn state(&self, _index: &IndexBase, entry: &Entry) -> EntryState {
        let abs = abs_of(&self.root, &entry.path);
        let meta = match path_meta(&self.root, &entry.path) {
            Ok(m) => m,
            Err(state) => return state,
        };
        if !entry.is_outside() && self.scope.refusal(&entry.path).is_some() {
            return EntryState::OutOfScope;
        }
        if entry.is_folder() {
            if !meta.is_dir() {
                return EntryState::Unchecked(Unchecked::NotAFolder);
            }
            let below = walk_folder(&self.root, &self.scope, &self.originals, &entry.path);
            return if folder_changed(entry, &below.iter().collect::<Vec<_>>()) {
                EntryState::Changed
            } else {
                EntryState::Unchanged
            };
        }
        if !meta.is_file() {
            return EntryState::Unchecked(Unchecked::NotAFile);
        }
        let f = ScopeFile::of(entry.path.clone(), &meta);
        match file_check(entry, &f, &abs, Hashing::Changed) {
            FileCheck::Changed => EntryState::Changed,
            FileCheck::Unreadable => EntryState::Unchecked(Unchecked::Unreadable),
            _ => EntryState::Unchanged,
        }
    }
}

/// The metadata of `rel` below `root`, looked at one name at a time without
/// following links. `Err` carries the state that ends the check: `gone`
/// when a name is not found (every name before it a plain folder),
/// `unchecked` for a link or junction on the way (or the file itself), for
/// a name on the way that is not a folder, and for anything that cannot be
/// read. Of a file outside the data folder (`rel` absolute) the same from
/// its drive on; when that is not there, nothing is said of the file.
pub fn path_meta(root: &Path, rel: &str) -> Result<std::fs::Metadata, EntryState> {
    let (mut p, rel) = if is_outside(rel) {
        let (drive, rest) = drive_of(rel);
        if !drive_there(drive) {
            return Err(EntryState::Unchecked(Unchecked::NoDrive));
        }
        (PathBuf::from(drive), rest)
    } else {
        (root.to_path_buf(), rel)
    };
    let mut last: Option<std::fs::Metadata> = None;
    for name in rel.trim_end_matches('/').split('/') {
        if last.as_ref().is_some_and(|m| !m.is_dir()) {
            return Err(EntryState::Unchecked(Unchecked::PathNotFolder));
        }
        p.push(name);
        let m = match std::fs::symlink_metadata(&p) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(EntryState::Gone),
            Err(_) => return Err(EntryState::Unchecked(Unchecked::Unreadable)),
        };
        if m.file_type().is_symlink() {
            return Err(EntryState::Unchecked(Unchecked::BehindLink));
        }
        last = Some(m);
    }
    last.ok_or(EntryState::Unchecked(Unchecked::Unreadable))
}

/// What `index todo` is asked for.
#[derive(Debug, Clone, Copy, Default)]
pub struct TodoOptions<'a> {
    /// Only this root.
    pub root: Option<&'a str>,
    /// Most files listed; 0 means [`DEFAULT_TODO_LIMIT`].
    pub limit: usize,
    /// Hash every indexed file instead of trusting size and time.
    pub verify: bool,
    /// Report only: refresh no stamps, take no lock, write no run log line.
    /// Entries whose file was only touched are named in `not_restamped`.
    pub report_only: bool,
}

/// One file `index todo` names (or a stale folder entry, path ending with
/// `/`, when no file below it shows it stale).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TodoFile {
    pub path: String,
    pub size: u64,
    /// The extension in lowercase, empty when there is none.
    pub ext: String,
    pub state: IndexState,
    /// The file's current stamp (a folder: of its listing), as `index_stat`
    /// gives it: a draft gives it back as `source_sha256`. `None` when the
    /// file could not be read.
    pub source_sha256: Option<String>,
}

/// A stamp: SHA-256, size, modification time, and for a folder the number
/// of files it is taken over.
pub(crate) type Stamp = (String, u64, Option<DateTime<Utc>>, Option<usize>);

/// The stamp of a file or folder of the data folder now: SHA-256 (of the
/// content; of the listing of every in-scope file below a folder), size,
/// modification time (a folder: the newest) and, for a folder, how many
/// files it covers. For a file the time and size are taken before the
/// content, so a change while hashing leaves stamps that no longer match.
/// The file is opened for reading only.
pub(crate) fn stamp_of(
    root: &Path,
    scope: &IndexScope,
    originals: &BTreeSet<String>,
    path: &str,
) -> std::io::Result<Stamp> {
    if path.ends_with('/') {
        let below = walk_folder(root, scope, originals, path);
        let refs: Vec<&ScopeFile> = below.iter().collect();
        let (h, s, m) = listing_hash(&refs);
        return Ok((h, s, m, Some(below.len())));
    }
    let abs = abs_of(root, path);
    let meta = std::fs::symlink_metadata(&abs)?;
    if !meta.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    let modified = meta.modified().ok().map(stamp_time);
    let mut f = std::fs::File::open(&abs)?;
    let (h, s) = europenny_facts::sha256_copy(&mut f, &mut std::io::sink())?;
    Ok((h, s, modified, None))
}

/// Files of one folder with one state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TodoGroup {
    pub folder: String,
    pub state: IndexState,
    pub files: Vec<TodoFile>,
}

/// The counts of one root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RootCounts {
    pub root: String,
    #[serde(flatten)]
    pub counts: Counts,
}

/// What is left to index: counts per state and root, the next files (stale
/// first, then unindexed, grouped by folder), orphans, what the walk could
/// not see, and entry problems.
#[derive(Debug, Clone, Serialize)]
pub struct IndexTodo {
    pub scope: IndexScope,
    pub root: Option<String>,
    pub total: Counts,
    /// The files no entry of their own describes: those under a folder
    /// entry and those without any. Not in JSON: `total` counts them.
    #[serde(skip)]
    pub by_name_only: Vec<String>,
    pub per_root: Vec<RootCounts>,
    pub next: Vec<TodoGroup>,
    /// Stale or unindexed files beyond the limit.
    pub more: usize,
    /// Stale folder entries that no file below them shows as stale; they
    /// count in the headline's stale number and are listed in `next`.
    pub stale_entries_without_files: Vec<String>,
    pub stale_entries: Vec<String>,
    pub orphans: Vec<EntryFile>,
    /// File entries with no reading record (`read`), written before reading
    /// was recorded: every answer counts them as not read until they are
    /// refreshed with index_write (stat, read, write). Nothing rewrites
    /// them on its own.
    pub not_recorded: Vec<String>,
    pub out_of_scope: Vec<String>,
    /// What the walk could not see; never part of the counts.
    pub not_covered: Vec<Gap>,
    /// Filed originals outside a sheets folder, covered by their sheets.
    pub filed_originals: usize,
    /// Temporary files of interrupted entry writes (listed, never deleted).
    pub leftovers: Vec<String>,
    /// Entries whose stamps were refreshed: the file was touched but its
    /// content is the one indexed.
    pub restamped: Vec<String>,
    /// With `report_only` and `verify`: entries whose file was only touched
    /// (content unchanged) and whose stamps were left as they are.
    pub not_restamped: Vec<String>,
    /// With `report_only`: entries whose file's size or time differs from
    /// the stamps, not read; counted stale.
    pub changed_by_stamp: Vec<String>,
    /// Files outside the data folder that changed since their entry was
    /// written; not looked for with `report_only`.
    pub outside_changed: Vec<String>,
    /// True when the run wrote nothing (`report_only`).
    pub report_only: bool,
    /// Entries that did not load or have errors and warnings.
    pub problems: Vec<Finding>,
    pub verified: bool,
    /// Problems after the run (stamps not refreshed, a run log line not written).
    pub warnings: Vec<String>,
}

fn ext_of(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => ext.to_lowercase(),
        _ => String::new(),
    }
}

/// What is left to index in the data folder. Entries whose file was only
/// touched (same content) get their stamps refreshed, under the write lock
/// when it is free at once; otherwise that waits for the next run. With
/// `report_only` nothing is written and no lock is taken.
pub fn index_todo(cfg: &IntakeConfig, opts: &TodoOptions<'_>) -> Result<IndexTodo, IntakeError> {
    let root_dir = cfg.require_data()?;
    let scope = IndexScope::load(cfg)?;
    if let Some(r) = opts.root
        && !scope.roots.iter().any(|x| x == r)
        && r != "_europenny"
    {
        return Err(IntakeError::Refused(vec![format!(
            "`{}` is not an index root; roots: {}",
            one_line(r),
            scope.roots.join(", ")
        )]));
    }
    // Coverage is of the data folder; of the files outside it only those
    // that changed are named.
    let index = IndexBase::load(root_dir, &cfg.facts.clone().with_outside(false))?;
    let outside = IndexBase::load_outside(root_dir, &cfg.facts)?;
    // Report only reads no file unless asked to verify.
    let hashing = match (opts.verify, opts.report_only) {
        (true, _) => Hashing::Always,
        (false, true) => Hashing::Never,
        (false, false) => Hashing::Changed,
    };
    let cov = coverage_with(cfg, &scope, &index, hashing)?;
    let mut warnings: Vec<String> = Vec::new();
    let mut restamped: Vec<String> = Vec::new();
    let mut not_restamped: Vec<String> = Vec::new();
    if opts.report_only {
        not_restamped = cov.restamp.iter().map(|r| r.path.clone()).collect();
    } else if !cov.restamp.is_empty() {
        match crate::lock::WriteLock::acquire_within(root_dir, None, Duration::ZERO) {
            Ok(lock) => {
                let (done, w) =
                    crate::index_write::restamp_entries(&lock, root_dir, cfg, &cov.restamp);
                restamped = done;
                warnings.extend(w);
            }
            Err(_) => warnings.push(format!(
                "{} entries with unchanged content keep their old time stamps: the data folder is busy; the next run refreshes them",
                cov.restamp.len()
            )),
        }
    }
    let mut outside_changed: Vec<String> = Vec::new();
    if !opts.report_only && !outside.entries().is_empty() {
        let checker = EntryChecker::new(cfg)?;
        let of_root = |e: &&Entry| opts.root.is_none_or(|r| e.root() == r);
        for e in outside.entries().iter().filter(of_root) {
            if checker.state(&outside, e) == EntryState::Changed {
                outside_changed.push(e.path.clone());
            }
        }
    }
    let limit = if opts.limit == 0 {
        DEFAULT_TODO_LIMIT
    } else {
        opts.limit
    };
    let in_root = |p: &str| opts.root.is_none_or(|r| p.split('/').next() == Some(r));
    // A stale folder entry that no file below it shows as stale (every file
    // has its own entry, or none is left) still needs a refresh: it is
    // listed and counted on its own.
    let stale_entries_without_files: Vec<String> = cov
        .stale_entries
        .iter()
        .filter(|p| p.ends_with('/') && in_root(p))
        .filter(|p| {
            !cov.files
                .iter()
                .any(|f| f.state == IndexState::Stale && f.entry.as_deref() == Some(p.as_str()))
        })
        .cloned()
        .collect();
    let mut todo: Vec<(IndexState, String, u64)> = cov
        .files
        .iter()
        .filter(|f| matches!(f.state, IndexState::Stale | IndexState::Unindexed))
        .filter(|f| opts.root.is_none_or(|r| scope.root_of(&f.path) == Some(r)))
        .map(|f| (f.state, f.path.clone(), f.size))
        .chain(
            stale_entries_without_files
                .iter()
                .map(|p| (IndexState::Stale, p.clone(), 0)),
        )
        .collect();
    let folder_of = |p: &str| {
        p.trim_end_matches('/')
            .rsplit_once('/')
            .map(|(d, _)| d.to_string())
            .unwrap_or_default()
    };
    todo.sort_by(|a, b| (a.0, folder_of(&a.1), &a.1).cmp(&(b.0, folder_of(&b.1), &b.1)));
    let more = todo.len().saturating_sub(limit);
    let originals = filed_originals(cfg)?;
    let mut next: Vec<TodoGroup> = Vec::new();
    for (state, path, size) in todo.into_iter().take(limit) {
        let folder = format!("{}/", folder_of(&path));
        // Report-only reads no file and so gives no stamp.
        let source_sha256 = if opts.report_only {
            None
        } else {
            todo_stamp(root_dir, &scope, &originals, &path, size)
        };
        let file = TodoFile {
            ext: if path.ends_with('/') {
                String::new()
            } else {
                ext_of(&path)
            },
            path,
            size,
            state,
            source_sha256,
        };
        match next.last_mut() {
            Some(g) if g.folder == folder && g.state == state => g.files.push(file),
            _ => next.push(TodoGroup {
                folder,
                state,
                files: vec![file],
            }),
        }
    }
    let gone: BTreeSet<&str> = cov.orphans.iter().map(|o| o.path.as_str()).collect();
    let not_recorded: Vec<String> = index
        .entries()
        .iter()
        .filter(|e| !e.is_folder() && e.skip.is_none() && e.read.is_none())
        .filter(|e| in_root(&e.path) && !gone.contains(e.path.as_str()))
        .map(|e| e.path.clone())
        .collect();
    let mut roots: Vec<String> = scope.roots.clone();
    if cov.files.iter().any(|f| f.path == OPEN_ITEMS) {
        roots.push("_europenny".to_string());
    }
    let per_root = roots
        .into_iter()
        .filter(|r| opts.root.is_none_or(|x| x == r))
        .map(|r| RootCounts {
            counts: cov.counts(&scope, Some(&r)),
            root: r,
        })
        .collect();
    let own_name = |f: &&FileStatus| {
        let below = f.state == IndexState::Stale && f.entry.as_deref() != Some(f.path.as_str());
        below || matches!(f.state, IndexState::Covered | IndexState::Unindexed)
    };
    Ok(IndexTodo {
        total: cov.counts(&scope, opts.root),
        by_name_only: cov
            .files
            .iter()
            .filter(own_name)
            .filter(|f| in_root(&f.path))
            .map(|f| f.path.clone())
            .collect(),
        per_root,
        next,
        more,
        stale_entries_without_files,
        stale_entries: cov
            .stale_entries
            .into_iter()
            .filter(|p| in_root(p))
            .collect(),
        orphans: cov
            .orphans
            .into_iter()
            .filter(|o| in_root(&o.path))
            .collect(),
        not_recorded,
        out_of_scope: cov.out_of_scope,
        not_covered: cov.gaps,
        filed_originals: cov.filed_originals,
        leftovers: index.leftovers().to_vec(),
        restamped,
        not_restamped,
        changed_by_stamp: cov
            .changed_by_stamp
            .into_iter()
            .filter(|p| in_root(p))
            .collect(),
        report_only: opts.report_only,
        problems: [index.issues(), outside.issues()].concat(),
        outside_changed,
        verified: cov.verified,
        warnings,
        root: opts.root.map(str::to_string),
        scope,
    })
}

/// A cheap fingerprint of what a report-only `index todo` looks at: the
/// index (its own fingerprint), the index settings, the open items file,
/// every name at the top, and every name the walk of the roots can reach,
/// with its size and modification time; of a folder in no root only the
/// sheets folder, whose sheets name the filed originals. What the walk
/// never enters (names starting with `.`, excluded folders) is not listed:
/// a `.git` can hold more files than all roots. No file is read and no link
/// is followed. Equal fingerprints mean the report-only coverage has not
/// changed.
pub fn coverage_fingerprint(cfg: &IntakeConfig) -> Result<String, IntakeError> {
    fn stamp(p: &Path, rel: &str, out: &mut String) -> Option<std::fs::Metadata> {
        let m = std::fs::symlink_metadata(p).ok()?;
        let time = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        let _ = writeln!(
            out,
            "{rel}\t{}\t{time}\t{}",
            m.len(),
            m.file_type().is_symlink()
        );
        Some(m)
    }
    fn walk(scope: &IndexScope, dir: &Path, rel: &str, depth: usize, out: &mut String) {
        let Ok(read) = std::fs::read_dir(dir) else {
            let _ = writeln!(out, "{rel}\tunreadable");
            return;
        };
        let mut items: Vec<(String, PathBuf)> = read
            .filter_map(Result::ok)
            .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
            .collect();
        items.sort();
        for (name, path) in items {
            if name.starts_with('.') || (depth == 0 && name == "_europenny") {
                continue;
            }
            let r = format!("{rel}/{name}");
            let Some(m) = stamp(&path, &r, out) else {
                continue;
            };
            if !m.is_dir() || m.file_type().is_symlink() || depth > MAX_FOLDER_DEPTH {
                continue;
            }
            let here = &r[1..];
            if depth == 0 && !scope.roots.iter().any(|x| x.eq_ignore_ascii_case(&name)) {
                let sheets = path.join(&scope.sheets_dir);
                if sheets.is_dir() && !crate::safety::is_link(&sheets) {
                    walk(scope, &sheets, &format!("{r}/{}", scope.sheets_dir), 2, out);
                }
            } else if !in_own_folder(here) && scope.excluded_by(here).is_none() {
                walk(scope, &path, &r, depth + 1, out);
            }
        }
    }
    let root = cfg.require_data()?;
    let mut out = europenny_facts::index_fingerprint(root);
    out.push('\n');
    for rel in [CONFIG_FILE, OPEN_ITEMS] {
        stamp(&abs_of(root, rel), rel, &mut out);
    }
    walk(&IndexScope::load(cfg)?, root, "", 0, &mut out);
    Ok(sha256_hex(out.as_bytes()))
}

/// Most entries of a list in the text of `index todo`.
const LISTED: usize = 10;

impl IndexTodo {
    /// The coverage line, as `overview` shows it: how many of the
    /// observed files have an entry of their own and how many only a folder
    /// entry, stale (and how many of them only by size or time, unread),
    /// "stale" counts the stale files and the stale folder entries that no
    /// file shows as stale;
    /// orphans, then what could not be observed, by reason, and entries
    /// that did not load.
    pub fn headline(&self) -> String {
        let by_stamp = match self.changed_by_stamp.len() {
            0 => String::new(),
            n => format!(" ({n} changed by size or time, not read)"),
        };
        // What only a folder entry stands for is known by its name.
        let below = self.by_name_only.len().saturating_sub(self.total.unindexed);
        let below = match below {
            0 => String::new(),
            n => format!(", {n} by folder only"),
        };
        let mut s = format!(
            "index: {} of {} files described{below}, {} stale{by_stamp}, {} orphans",
            self.total.files.saturating_sub(self.by_name_only.len()),
            self.total.files,
            self.total.stale + self.stale_entries_without_files.len(),
            self.orphans.len()
        );
        let unseen: usize = self.not_covered.iter().map(|g| g.count).sum();
        if unseen > 0 {
            let parts: Vec<String> = self
                .not_covered
                .iter()
                .map(|g| format!("{} {}", g.count, gap_short(&g.reason)))
                .collect();
            let _ = write!(s, ", and {unseen} not observable ({})", parts.join(", "));
        }
        let failed = self
            .problems
            .iter()
            .filter(|f| f.severity == europenny_facts::Severity::Error)
            .count();
        if failed > 0 {
            let _ = write!(s, "; {failed} index problems (see index_todo)");
        }
        s
    }

    pub fn render_text(&self) -> String {
        let mut s = String::new();
        let _ = writeln!(s, "{}", self.headline());
        let how = if self.scope.configured {
            "[index] roots"
        } else {
            "default: every top folder"
        };
        let roots: Vec<String> = self
            .per_root
            .iter()
            .map(|r| {
                let stale = if r.counts.stale > 0 {
                    format!(", {} stale", r.counts.stale)
                } else {
                    String::new()
                };
                format!(
                    "{} {}/{}{stale}",
                    r.root,
                    r.counts.with_entry(),
                    r.counts.files
                )
            })
            .collect();
        let _ = writeln!(s, "roots ({how}): {}", one_line(&roots.join(", ")));
        let t = &self.total;
        let _ = writeln!(
            s,
            "states: indexed {}, covered {}, skipped {}, stale {}, unindexed {}{}",
            t.indexed,
            t.covered,
            t.skipped,
            t.stale,
            t.unindexed,
            if self.verified {
                " (every indexed file read and hashed)"
            } else if self.report_only {
                " (by size and time only; no file read)"
            } else {
                " (by size and time, hashed where they differ; --verify reads every indexed file, which downloads online-only cloud files)"
            }
        );
        if self.filed_originals > 0 {
            let _ = writeln!(
                s,
                "{} filed originals, covered by their sheets",
                self.filed_originals
            );
        }
        if !self.restamped.is_empty() {
            let _ = writeln!(
                s,
                "{} entries had their time stamps refreshed: the file was touched, its content is unchanged",
                self.restamped.len()
            );
        }
        if !self.not_restamped.is_empty() {
            let _ = writeln!(
                s,
                "{} entries were touched but their content is unchanged; their time stamps were left as they are (report only)",
                self.not_restamped.len()
            );
        }
        if !self.changed_by_stamp.is_empty() {
            let _ = writeln!(
                s,
                "{} entries changed since indexing by size or time; not read (report only), so a merely touched file counts here too; index todo without report only reads them",
                self.changed_by_stamp.len()
            );
        }
        if self.next.is_empty() {
            let _ = writeln!(s, "nothing left to index");
        } else {
            let shown: usize = self.next.iter().map(|g| g.files.len()).sum();
            let _ = writeln!(
                s,
                "next ({shown} of {}, stale first, then unindexed):",
                shown + self.more
            );
            if self.report_only {
                let _ = writeln!(
                    s,
                    "  (report only: no stamps; a stamp comes from index_stat, which only the full or unattended profile offers)"
                );
            } else {
                let _ = writeln!(
                    s,
                    "  (stamps only for files up to {} KB stored on this machine; for the others take index_stat before reading)",
                    TODO_STAMP_MAX_BYTES / 1024
                );
            }
            for g in &self.next {
                let _ = writeln!(s, "  {} ({})", one_line(&g.folder), g.state.as_str());
                for f in &g.files {
                    let stamp = match (&f.source_sha256, self.report_only) {
                        (_, true) => String::new(),
                        (Some(h), false) => format!(" | stamp {h}"),
                        (None, false) => " | stamp none, take index_stat".to_string(),
                    };
                    if f.path.ends_with('/') {
                        let _ = writeln!(
                            s,
                            "    {} (folder entry, no file below shows it){stamp}",
                            one_line(&f.path)
                        );
                        continue;
                    }
                    let name = f.path.rsplit('/').next().unwrap_or(&f.path);
                    let ext = if f.ext.is_empty() { "-" } else { &f.ext };
                    let _ = writeln!(
                        s,
                        "    {} | {} | {ext}{stamp}",
                        one_line(name),
                        human_size(f.size)
                    );
                }
            }
            if self.more > 0 {
                let _ = writeln!(
                    s,
                    "  ... {} more; narrow with root or raise limit",
                    self.more
                );
            }
        }
        if !self.not_covered.is_empty() {
            let n: usize = self.not_covered.iter().map(|g| g.count).sum();
            let _ = writeln!(s, "not covered ({n}, not in the counts above):");
            for g in &self.not_covered {
                let what = GAP_REASONS
                    .iter()
                    .find(|(r, _)| *r == g.reason)
                    .map_or(g.reason.as_str(), |(_, w)| w);
                let first: Vec<String> = g
                    .paths
                    .iter()
                    .take(GAP_PATHS)
                    .map(|p| one_line(p))
                    .collect();
                let more = if g.count > GAP_PATHS { ", ..." } else { "" };
                let _ = writeln!(s, "  {what}: {}: {}{more}", g.count, first.join(", "));
            }
        }
        let list = |s: &mut String, head: &str, items: Vec<String>| {
            if items.is_empty() {
                return;
            }
            let _ = writeln!(s, "{head} ({}):", items.len());
            for i in items.iter().take(LISTED) {
                let _ = writeln!(s, "  {}", one_line(i));
            }
            if items.len() > LISTED {
                let _ = writeln!(s, "  ... {} more; --json for all", items.len() - LISTED);
            }
        };
        list(
            &mut s,
            "outside the data folder, changed since they were described",
            self.outside_changed.clone(),
        );
        if !self.not_recorded.is_empty() {
            let _ = writeln!(
                s,
                "no reading record: {} entries; refresh with index_write (stat, read, write)",
                self.not_recorded.len()
            );
            for p in self.not_recorded.iter().take(LISTED) {
                let _ = writeln!(s, "  {}", one_line(p));
            }
            if self.not_recorded.len() > LISTED {
                let _ = writeln!(
                    s,
                    "  ... {} more; --json for all",
                    self.not_recorded.len() - LISTED
                );
            }
        }
        list(
            &mut s,
            "orphans, entries whose file is gone (kept and shown as gone; remove an entry file by hand once its file will not come back)",
            self.orphans.iter().map(|o| o.path.clone()).collect(),
        );
        list(
            &mut s,
            "entries of files no longer in scope (kept)",
            self.out_of_scope.clone(),
        );
        list(
            &mut s,
            "leftover temporary files of interrupted writes (safe to delete by hand)",
            self.leftovers.clone(),
        );
        list(
            &mut s,
            "entry problems",
            self.problems.iter().map(Finding::render).collect(),
        );
        list(&mut s, "warnings", self.warnings.clone());
        s
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_tool_folder_hidden_folders_and_the_inbox_are_no_areas() {
        use super::is_area_name;
        for name in [
            "_europenny",
            "_archive",
            ".git",
            ".hidden",
            "",
            "eingang",
            "Eingang",
        ] {
            assert!(!is_area_name(name, "eingang"), "{name}");
        }
        for name in ["wohnen", "auto", "europenny", "eingang-alt"] {
            assert!(is_area_name(name, "eingang"), "{name}");
        }
    }

    use super::*;

    fn scope() -> IndexScope {
        IndexScope::new(
            vec!["auto".into(), "finanzen".into()],
            vec!["finanzen/archiv/**".into(), "**/*.bak".into()],
            "akten",
            "eingang",
        )
    }

    /// Pure decisions on strings: nothing on disk is touched.
    #[test]
    fn scope_refuses_by_text() {
        let s = scope();
        for ok in [
            "auto/CAR-LEDGER.md",
            "auto/sub/deep/x.pdf",
            "finanzen/2026/",
            "auto/",
            "auto/my_folder",
            OPEN_ITEMS,
        ] {
            assert_eq!(s.refusal(ok), None, "{ok}");
        }
        for (bad, why) in [
            ("C:/Users/x/a.md", "not a path inside"),
            ("C:\\Users\\x\\a.md", "forward slashes"),
            ("\\\\server\\share\\a.md", "forward slashes"),
            ("//server/share/a.md", "not a path inside"),
            ("/etc/passwd", "not a path inside"),
            ("../outside.md", "not a path inside"),
            ("auto/../../x", "not a path inside"),
            ("auto/./x", "not a path inside"),
            ("auto//x", "not a path inside"),
            ("auto/x:stream", "not a path inside"),
            ("~/x", "outside the index roots"),
            ("auto/_folder", "not a path inside"),
            ("auto/.git/config", "hidden"),
            ("auto/.x.md.europenny-tmp", "hidden"),
            ("auto/x.md.europenny-tmp", "temporary"),
            ("auto/akten/2026-01-01-x.md", "fact layer"),
            ("auto/Akten/2026-01-01-x.jpg", "fact layer"),
            ("auto/akten/", "fact layer"),
            ("eingang/brief.jpg", "inbox"),
            ("_europenny/index/auto/x.md.md", "index itself"),
            ("_europenny/index/", "index itself"),
            ("_europenny/europenny.db", "own folder"),
            ("_europenny/journal.jsonl", "own folder"),
            ("wohnen/miete.md", "outside the index roots"),
            ("finanzen/archiv/2020/x.pdf", "excluded"),
            ("finanzen/ARCHIV/", "excluded"),
            ("auto/notes/x.bak", "excluded"),
            ("auto/desktop.ini", "excluded by default"),
            ("auto/sub/Thumbs.db", "excluded by default"),
            ("auto/~$Vertrag.docx", "excluded by default"),
            ("auto/x.TMP", "excluded by default"),
            ("auto/setup.exe.crdownload", "excluded by default"),
        ] {
            let r = s.refusal(bad).unwrap_or_else(|| panic!("{bad} accepted"));
            assert!(r.contains(why), "{bad}: {r}");
        }
        assert_eq!(s.root_of("auto/x"), Some("auto"));
        assert_eq!(s.root_of(OPEN_ITEMS), Some("_europenny"));
        assert_eq!(s.root_of("wohnen/x"), None);
        assert!(s.is_fact_layer("auto/akten/x.md"));
        assert!(!s.is_fact_layer("akten/x.md"));
        assert!(clutter_name(".DS_Store") && !clutter_name("notes.md"));
    }

    #[test]
    fn globs() {
        assert!(segs_match(&["a", "**"], &["a"]));
        assert!(segs_match(&["a", "**"], &["a", "b", "c"]));
        assert!(segs_match(&["**", "*.pdf"], &["x", "y.PDF"]));
        assert!(segs_match(&["a", "b?"], &["a", "bc"]));
        assert!(!segs_match(&["a", "b?"], &["a", "b"]));
        assert!(!segs_match(&["a", "*"], &["a", "b", "c"]));
        let s = IndexScope::new(
            vec!["c".into()],
            vec!["c/archive".into()],
            "akten",
            "eingang",
        );
        assert_eq!(s.excluded_by("c/archive/x/y.pdf"), Some("c/archive"));
        assert_eq!(s.excluded_by("c/archived.pdf"), None);
        assert!(root_problem("auto", "eingang").is_none());
        for bad in ["", "a/b", "_x", ".x", "eingang", "C:", ".."] {
            assert!(root_problem(bad, "eingang").is_some(), "{bad}");
        }
        assert!(pattern_problem("career/archive/**").is_none());
        for bad in ["", "/x", "a\\b", "../x", "a//b", "C:/x"] {
            assert!(pattern_problem(bad).is_some(), "{bad}");
        }
        assert_eq!(ext_of("a/b.PDF"), "pdf");
        assert_eq!(ext_of("a/.b"), "");
        assert_eq!(ext_of("a/b"), "");
        assert_eq!(IndexState::Covered.as_str(), "covered");
        assert_eq!(EntryState::OutOfScope.as_str(), "out_of_scope");
    }

    /// A configured root against the names on disk: a pure decision.
    #[test]
    fn configured_roots_must_match_the_disk_spelling() {
        let names = vec!["auto".to_string(), "Finanzen".to_string()];
        assert_eq!(root_spelling_problem("auto", &names), None);
        let p = root_spelling_problem("Auto", &names).unwrap();
        assert!(p.contains("spelled `auto` on disk"), "{p}");
        let p = root_spelling_problem("finanzen", &names).unwrap();
        assert!(p.contains("`Finanzen`"), "{p}");
        let p = root_spelling_problem("reisen", &names).unwrap();
        assert!(p.contains("not a folder"), "{p}");
    }

    #[test]
    fn listing_hash_is_order_free_and_holds_the_time() {
        let t = |s: &str| Some(DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc));
        let f = |p: &str, size: u64, m: &str| ScopeFile {
            path: p.to_string(),
            size,
            modified: t(m),
        };
        let a1 = f("x/a", 1, "2026-01-01T00:00:00Z");
        let b2 = f("x/b", 2, "2026-02-01T00:00:00Z");
        assert_eq!(listing_hash(&[&b2, &a1]), listing_hash(&[&a1, &b2]));
        let (_, size, newest) = listing_hash(&[&a1, &b2]);
        assert_eq!(size, 3);
        assert_eq!(newest, t("2026-02-01T00:00:00Z"));
        assert_eq!(
            listing_text(&[&b2, &a1]),
            "x/a\t1\t2026-01-01T00:00:00Z\nx/b\t2\t2026-02-01T00:00:00Z\n"
        );
        // Another time alone changes the hash.
        let b2later = f("x/b", 2, "2026-02-01T00:00:01Z");
        assert_ne!(
            listing_hash(&[&a1, &b2]).0,
            listing_hash(&[&a1, &b2later]).0
        );
    }
}
