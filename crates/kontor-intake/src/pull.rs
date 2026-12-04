//! Pull new files from a drop folder (a scanner's or a download folder)
//! into the inbox.
//!
//! The drop folders are configured in `<data>/_kontor/kontor.toml`:
//!
//! ```toml
//! [intake]
//! drop_folders = ["D:/Scans"]
//! max_placeholders = 25
//! ```
//!
//! Only regular files directly in a drop folder or one folder below are
//! taken; links and junctions are skipped, so are names of downloads and
//! temporary files in progress, empty files and files that changed in the
//! last 20 seconds or between two looks a second apart. Unsupported kinds
//! stay where they are. A file whose SHA-256 is already in the inbox or
//! among the originals of a sheet is not copied: it is moved to
//! `<drop>/_kontor-duplicates/` (or left, on request).
//!
//! Every other file is copied into a staging folder in the inbox while it
//! is hashed, its hash checked, linked into `<inbox>/<yyyy-mm-dd>-<name>`
//! (never over an existing file) and checked again; only then is the source
//! removed. A manifest written before the first copy names every file, so
//! [`crate::recover`] can finish or roll back a pull that was interrupted:
//! at every moment each file is present with its hash in the drop folder,
//! the inbox or the staging folder. Nothing is deleted in a drop folder but
//! a source whose verified copy is in the inbox, and nothing is touched
//! outside the drop folder and the data folder.

use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::config::IntakeConfig;
use crate::error::{IntakeError, io_err};
use crate::inbox::{FileKind, STAGING_PREFIX};
use crate::journal::JournalEntry;
use crate::lock::WriteLock;
use crate::recover::{
    Leftover, LeftoverState, MANIFEST, MAX_MANIFEST_BYTES, RecoveryReport, TMP_SUFFIX, file_len,
    hash_of, is_sha, listing, names_in, rel, short,
};
use crate::safety::{is_link, shown};
use crate::write::{checkpoint, fault};

/// The configuration file, relative to the data folder.
pub const CONFIG_FILE: &str = "_kontor/kontor.toml";
/// Where duplicates go, inside the drop folder.
pub const DUPLICATES_DIR: &str = "_kontor-duplicates";
/// The staging folder of a pull, in the inbox.
pub(crate) const PULL_PREFIX: &str = ".kontor-pull-";
/// Cloud placeholders downloaded per run unless configured otherwise.
pub const DEFAULT_MAX_PLACEHOLDERS: usize = 25;
/// A file modified more recently than this is left for the next run.
pub const SETTLE: Duration = Duration::from_secs(20);
const MANIFEST_VERSION: u32 = 1;

/// The `[intake]` table of `kontor.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct IntakeTable {
    #[serde(default)]
    drop_folders: Vec<String>,
    #[serde(default)]
    max_placeholders: Option<usize>,
}

#[derive(Debug, Clone, Deserialize)]
struct ConfigFile {
    #[serde(default)]
    intake: Option<IntakeTable>,
}

/// The drop folder settings from `kontor.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DropConfig {
    /// Absolute paths, as configured.
    pub drop_folders: Vec<PathBuf>,
    pub max_placeholders: usize,
}

impl Default for DropConfig {
    fn default() -> Self {
        DropConfig {
            drop_folders: Vec::new(),
            max_placeholders: DEFAULT_MAX_PLACEHOLDERS,
        }
    }
}

impl DropConfig {
    /// The configured folder that is `given` (compared after resolving
    /// both), or a refusal naming the configured ones.
    pub fn configured(&self, given: &Path) -> Result<PathBuf, IntakeError> {
        let want = std::fs::canonicalize(given).ok();
        self.drop_folders
            .iter()
            .find(|d| {
                *d == given
                    || want
                        .as_ref()
                        .is_some_and(|w| std::fs::canonicalize(d).ok().as_ref() == Some(w))
            })
            .cloned()
            .ok_or_else(|| {
                IntakeError::Refused(vec![format!(
                    "{} is not a drop folder configured in {CONFIG_FILE}; configured: {}",
                    shown(given),
                    if self.drop_folders.is_empty() {
                        "none".to_string()
                    } else {
                        self.drop_folders
                            .iter()
                            .map(|d| shown(d))
                            .collect::<Vec<_>>()
                            .join(", ")
                    }
                )])
            })
    }
}

/// Read `<data>/_kontor/kontor.toml`; a missing file means no drop folder.
pub fn load_drop_config(data_dir: &Path) -> Result<DropConfig, IntakeError> {
    let path = data_dir.join("_kontor").join("kontor.toml");
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(DropConfig::default()),
        Err(e) => return Err(io_err(&path)(e)),
    };
    let bad = |m: String| IntakeError::Refused(vec![format!("{CONFIG_FILE}: {m}")]);
    let file: ConfigFile = toml::from_str(&text).map_err(|e| bad(one(&e.to_string())))?;
    let Some(t) = file.intake else {
        return Ok(DropConfig::default());
    };
    let mut out = DropConfig {
        drop_folders: Vec::new(),
        max_placeholders: t.max_placeholders.unwrap_or(DEFAULT_MAX_PLACEHOLDERS),
    };
    for d in t.drop_folders {
        let p = PathBuf::from(&d);
        if !p.is_absolute() {
            return Err(bad(format!(
                "the drop folder `{d}` is not an absolute path"
            )));
        }
        out.drop_folders.push(p);
    }
    Ok(out)
}

fn one(s: &str) -> String {
    kontor_facts::one_line(s.trim())
}

/// How a pull runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullOptions {
    /// The drop folder: absolute.
    pub from: PathBuf,
    /// Move duplicates to `<drop>/_kontor-duplicates/` (default) or leave them.
    pub move_duplicates: bool,
    /// Cloud placeholders downloaded at most in this run.
    pub max_placeholders: usize,
    /// A file modified more recently is left for the next run ([`SETTLE`]).
    pub settle: Duration,
    /// The pause between the two looks at size and time (a second).
    pub recheck: Duration,
}

impl PullOptions {
    pub fn new(from: impl Into<PathBuf>) -> Self {
        PullOptions {
            from: from.into(),
            move_duplicates: true,
            max_placeholders: DEFAULT_MAX_PLACEHOLDERS,
            settle: SETTLE,
            recheck: Duration::from_secs(1),
        }
    }
}

/// Why a file in the drop folder was not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SkipReason {
    /// `~$*`, `.*`, `*.tmp`, `*.part`, `*.crdownload`, `*.partial`.
    Temporary,
    Empty,
    /// Modified in the last 20 s, or size or time changed between two looks
    /// or during the copy.
    Changing,
    /// A link or junction.
    Link,
    /// A kind the intake does not read; it stays in the drop folder.
    Unsupported,
    /// Larger than the size limit of an original.
    TooLarge,
    /// A cloud file not downloaded yet, over this run's limit.
    PlaceholderLater,
    /// The copy failed; the file stays in the drop folder.
    Failed,
}

impl SkipReason {
    pub fn as_str(self) -> &'static str {
        match self {
            SkipReason::Temporary => "temporary or incomplete download",
            SkipReason::Empty => "empty",
            SkipReason::Changing => "still changing",
            SkipReason::Link => "a link",
            SkipReason::Unsupported => "unsupported",
            SkipReason::TooLarge => "too large",
            SkipReason::PlaceholderLater => "cloud file, next run",
            SkipReason::Failed => "failed",
        }
    }
}

/// A file moved into the inbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PulledFile {
    /// The source, absolute, forward slashes.
    pub from: String,
    /// The inbox file, relative to the data folder.
    pub to: String,
    pub sha256: String,
    pub size: u64,
}

/// A file whose content is already in the inbox or filed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PulledDuplicate {
    pub from: String,
    /// What it duplicates: an inbox file or a sheet's original.
    pub duplicate_of: String,
    /// Where it was moved; `None` when it was left in place.
    pub moved_to: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PullSkip {
    pub path: String,
    pub reason: SkipReason,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// What a pull did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PullReport {
    pub from: String,
    pub moved: Vec<PulledFile>,
    pub duplicates: Vec<PulledDuplicate>,
    pub skipped: Vec<PullSkip>,
    /// Cloud files left for the next run.
    pub placeholders_left: usize,
    /// Cloud files downloaded (read) in this run.
    pub placeholders_taken: usize,
    /// Problems that did not undo a move (a source that could not be removed).
    pub warnings: Vec<String>,
    /// What the recovery before the pull repaired or left for a person.
    #[serde(skip_serializing_if = "RecoveryReport::is_clean")]
    pub recovered: RecoveryReport,
}

impl PullReport {
    /// Skips by reason, in a fixed order.
    pub fn skip_counts(&self) -> Vec<(SkipReason, usize)> {
        let mut m: std::collections::BTreeMap<SkipReason, usize> = Default::default();
        for s in &self.skipped {
            *m.entry(s.reason).or_default() += 1;
        }
        m.into_iter().collect()
    }

    /// 1 when something failed or needs a look, else 0.
    pub fn exit_code(&self) -> i32 {
        i32::from(
            !self.warnings.is_empty()
                || self.skipped.iter().any(|s| s.reason == SkipReason::Failed)
                || !self.recovered.needs_look().is_empty(),
        )
    }

    /// Counts, then one line per file moved.
    pub fn render_text(&self) -> String {
        use std::fmt::Write as _;
        let mut s = format!(
            "pulled from {}: {} moved, {} duplicate{}, {} skipped",
            self.from,
            self.moved.len(),
            self.duplicates.len(),
            if self.duplicates.len() == 1 { "" } else { "s" },
            self.skipped.len()
        );
        let counts = self.skip_counts();
        if !counts.is_empty() {
            let parts: Vec<String> = counts
                .iter()
                .map(|(r, n)| format!("{n} {}", r.as_str()))
                .collect();
            let _ = write!(s, " ({})", parts.join(", "));
        }
        s.push('\n');
        for m in &self.moved {
            let _ = writeln!(s, "{}", one(&format!("  moved {} -> {}", m.from, m.to)));
        }
        for d in &self.duplicates {
            let _ = writeln!(
                s,
                "{}",
                one(&format!(
                    "  duplicate {} of {}: {}",
                    d.from,
                    d.duplicate_of,
                    d.moved_to
                        .as_deref()
                        .map_or_else(|| "left in place".to_string(), |t| format!("moved to {t}"))
                ))
            );
        }
        for k in self
            .skipped
            .iter()
            .filter(|k| k.reason == SkipReason::Failed)
        {
            let _ = writeln!(
                s,
                "{}",
                one(&format!(
                    "  failed {}: {}",
                    k.path,
                    k.detail.as_deref().unwrap_or("")
                ))
            );
        }
        if self.placeholders_left > 0 {
            let _ = writeln!(
                s,
                "cloud files not downloaded yet: {} left for the next run",
                self.placeholders_left
            );
        }
        for w in &self.warnings {
            let _ = writeln!(s, "{}", one(&format!("warning: {w}")));
        }
        for l in self.recovered.summary_lines() {
            let _ = writeln!(s, "recovered first: {l}");
        }
        s
    }
}

/// The manifest of a pull, written before the first copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PullManifest {
    pub version: u32,
    /// Always `pull`.
    pub kind: String,
    pub entries: Vec<PullEntry>,
}

/// One file of a pull. Staged as `<n>.part` while copied, then `<n>`
/// (n = position, from 1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PullEntry {
    /// Absolute path in the drop folder.
    pub source: String,
    /// `<inbox>/<name>`, relative to the data folder.
    pub target: String,
    pub sha256: String,
    pub size: u64,
}

/// Names of downloads and temporary files in progress.
fn temporary_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    name.starts_with("~$")
        || name.starts_with('.')
        || [".tmp", ".part", ".crdownload", ".partial"]
            .iter()
            .any(|e| lower.ends_with(e))
}

/// A cloud file whose content is not on the disk yet (OneDrive and the
/// like): offline, recall on open or recall on data access.
fn is_placeholder(meta: &std::fs::Metadata, name: &str) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & (0x1000 | 0x4_0000 | 0x40_0000) != 0 {
            return true;
        }
    }
    let _ = meta;
    // Tests cannot make a placeholder; this name stands for one.
    cfg!(test) && name.contains("cloudonly")
}

/// `name` made safe for the inbox: characters Windows refuses become `_`,
/// leading spaces and trailing dots and spaces go, the stem is cut at 100
/// characters, an extension of letters and digits is lowercased.
pub(crate) fn safe_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim_start().trim_end_matches(['.', ' ']);
    let (stem, ext) = match cleaned.rfind('.') {
        Some(i) if i > 0 => {
            let e = &cleaned[i + 1..];
            if !e.is_empty() && e.len() <= 10 && e.chars().all(|c| c.is_ascii_alphanumeric()) {
                (&cleaned[..i], format!(".{}", e.to_ascii_lowercase()))
            } else {
                (cleaned, String::new())
            }
        }
        _ => (cleaned, String::new()),
    };
    let stem: String = stem
        .trim_end_matches(['.', ' '])
        .chars()
        .take(100)
        .collect();
    let stem = stem.trim_end_matches(['.', ' ']);
    let stem = if stem.is_empty() { "datei" } else { stem };
    format!("{stem}{ext}")
}

/// True when `name` starts with an ISO date (`2026-11-28...`).
fn starts_with_date(name: &str) -> bool {
    name.get(..10)
        .is_some_and(|d| kontor_facts::parse_iso_date(d).is_some())
}

/// `<inbox>/<date>-<safe name>` with a counter (`-2`, `-3`, ...) when the
/// name is taken on disk or in this run. A name that starts with a date
/// keeps it and gets none added.
fn target_name(
    inbox: &Path,
    name: &str,
    date: chrono::NaiveDate,
    taken: &HashSet<String>,
) -> Option<String> {
    let safe = safe_name(name);
    let base = if starts_with_date(&safe) {
        safe
    } else {
        format!("{date}-{safe}")
    };
    let (stem, ext) = match base.rfind('.') {
        Some(i) if i > 10 => (base[..i].to_string(), base[i..].to_string()),
        _ => (base.clone(), String::new()),
    };
    (1..1000).find_map(|n| {
        let cand = if n == 1 {
            base.clone()
        } else {
            format!("{stem}-{n}{ext}")
        };
        let free = !taken.contains(&cand.to_lowercase())
            && std::fs::symlink_metadata(inbox.join(&cand)).is_err();
        free.then_some(cand)
    })
}

fn modified(meta: &std::fs::Metadata) -> Option<SystemTime> {
    meta.modified().ok()
}

/// What a drop folder holds after the name and kind rules.
struct Candidate {
    path: PathBuf,
    name: String,
    placeholder: bool,
    len: u64,
    mtime: Option<SystemTime>,
}

/// Regular files directly in `drop` or one folder below, with the skips.
fn scan(
    drop: &Path,
    opts: &PullOptions,
    max_bytes: u64,
    report: &mut PullReport,
) -> Vec<Candidate> {
    let mut files: Vec<PathBuf> = Vec::new();
    for n in names_in(drop) {
        let p = drop.join(&n);
        let Ok(m) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if m.file_type().is_symlink() || is_link(&p) {
            report.skipped.push(skip(&p, SkipReason::Link, None));
        } else if m.is_dir() {
            if n == DUPLICATES_DIR || n.starts_with('.') || n.starts_with("_kontor") {
                continue;
            }
            for s in names_in(&p) {
                let sp = p.join(&s);
                match std::fs::symlink_metadata(&sp) {
                    Ok(sm) if sm.file_type().is_symlink() || is_link(&sp) => {
                        report.skipped.push(skip(&sp, SkipReason::Link, None));
                    }
                    Ok(sm) if sm.is_file() => files.push(sp),
                    // Deeper folders are not read.
                    _ => {}
                }
            }
        } else if m.is_file() {
            files.push(p);
        }
    }
    let now = SystemTime::now();
    let mut out = Vec::new();
    let mut placeholders = 0usize;
    for p in files {
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let Ok(m) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        let placeholder = is_placeholder(&m, &name);
        let reason = if temporary_name(&name) {
            Some(SkipReason::Temporary)
        } else if FileKind::of(&name) == FileKind::Other {
            Some(SkipReason::Unsupported)
        } else if m.len() == 0 && !placeholder {
            Some(SkipReason::Empty)
        } else if m.len() > max_bytes {
            Some(SkipReason::TooLarge)
        } else if modified(&m)
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age < opts.settle)
        {
            Some(SkipReason::Changing)
        } else {
            None
        };
        if let Some(r) = reason {
            report.skipped.push(skip(&p, r, None));
            continue;
        }
        if placeholder {
            if placeholders >= opts.max_placeholders {
                report.placeholders_left += 1;
                report
                    .skipped
                    .push(skip(&p, SkipReason::PlaceholderLater, None));
                continue;
            }
            placeholders += 1;
            report.placeholders_taken += 1;
        }
        out.push(Candidate {
            path: p,
            name,
            placeholder,
            len: m.len(),
            mtime: modified(&m),
        });
    }
    // The second look, a moment later: anything still being written moves.
    if !out.is_empty() && !opts.recheck.is_zero() {
        std::thread::sleep(opts.recheck);
    }
    out.retain(|c| {
        let same = std::fs::symlink_metadata(&c.path).is_ok_and(|m| {
            m.is_file() && (c.placeholder || (m.len() == c.len && modified(&m) == c.mtime))
        });
        if !same {
            report
                .skipped
                .push(skip(&c.path, SkipReason::Changing, None));
        }
        same
    });
    out
}

fn skip(p: &Path, reason: SkipReason, detail: Option<String>) -> PullSkip {
    PullSkip {
        path: shown(p),
        reason,
        detail,
    }
}

/// Every file of the inbox (directly and one folder below) by hash.
fn inbox_hashes(cfg: &IntakeConfig) -> HashMap<String, String> {
    let inbox = cfg.inbox_path();
    let mut out = HashMap::new();
    let mut add = |p: &Path| {
        if let Some(h) = hash_of(p) {
            out.entry(h).or_insert_with(|| rel(cfg, p));
        }
    };
    for n in names_in(&inbox) {
        if n.starts_with('.') {
            continue;
        }
        let p = inbox.join(&n);
        if is_link(&p) {
            continue;
        }
        if p.is_dir() {
            for s in names_in(&p) {
                if !s.starts_with('.') {
                    add(&p.join(s));
                }
            }
        } else {
            add(&p);
        }
    }
    out
}

/// Check the drop folder: absolute, a real folder, apart from the data folder.
fn check_drop(cfg: &IntakeConfig, drop: &Path) -> Result<PathBuf, IntakeError> {
    let refuse = |m: String| IntakeError::Refused(vec![m]);
    if !drop.is_absolute() {
        return Err(refuse(format!(
            "the drop folder {} is not an absolute path",
            shown(drop)
        )));
    }
    if is_link(drop) {
        return Err(refuse(format!(
            "the drop folder {} is a link or junction; give the folder it points to",
            shown(drop)
        )));
    }
    if !drop.is_dir() {
        return Err(refuse(format!(
            "the drop folder {} does not exist or is not a folder",
            shown(drop)
        )));
    }
    let d = std::fs::canonicalize(drop).map_err(io_err(drop))?;
    let data = std::fs::canonicalize(&cfg.data_dir).map_err(io_err(&cfg.data_dir))?;
    if d.starts_with(&data) || data.starts_with(&d) {
        return Err(refuse(format!(
            "the drop folder {} and the data folder contain one another; a drop folder lies outside the data folder",
            shown(drop)
        )));
    }
    Ok(d)
}

/// Create the inbox when missing; it must be a real folder.
fn ensure_inbox(cfg: &IntakeConfig) -> Result<PathBuf, IntakeError> {
    let inbox = cfg.inbox_path();
    if is_link(&inbox) {
        return Err(IntakeError::Refused(vec![format!(
            "the inbox {} is a link; kontor writes only into real folders",
            cfg.inbox_dir
        )]));
    }
    if !inbox.exists() {
        std::fs::create_dir(&inbox).map_err(io_err(&inbox))?;
    }
    if !inbox.is_dir() {
        return Err(IntakeError::Refused(vec![format!(
            "the inbox {} is not a folder",
            cfg.inbox_dir
        )]));
    }
    Ok(inbox)
}

/// Write `bytes` to `path` through a temporary file, flushed.
fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}{TMP_SUFFIX}"));
    let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)
}

/// Copy `from` to the new file `to`, hashing; the hash and size.
fn copy_hashed(from: &Path, to: &Path) -> std::io::Result<(String, u64)> {
    fault("pull-copy")?;
    let mut src = std::fs::File::open(from)?;
    let mut dst = OpenOptions::new().write(true).create_new(true).open(to)?;
    let r = kontor_facts::sha256_copy(&mut src, &mut dst)?;
    dst.sync_all()?;
    Ok(r)
}

/// Put the complete staged copy at `target`, never over an existing file:
/// a hard link where the file system has them, else a reserved empty file
/// that the staged copy replaces.
fn place(staged: &Path, target: &Path) -> std::io::Result<()> {
    match std::fs::hard_link(staged, target) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(e),
        Err(_) => {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(target)?;
            std::fs::rename(staged, target)
        }
    }
}

/// Move a duplicate into `<drop>/_kontor-duplicates/`, never over a file.
fn move_duplicate(drop: &Path, p: &Path) -> Result<PathBuf, String> {
    let dir = drop.join(DUPLICATES_DIR);
    if is_link(&dir) {
        return Err(format!("{} is a link", shown(&dir)));
    }
    if !dir.exists() {
        std::fs::create_dir(&dir).map_err(|e| format!("{}: {e}", shown(&dir)))?;
    }
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (name[..i].to_string(), name[i..].to_string()),
        _ => (name.clone(), String::new()),
    };
    for n in 1..1000 {
        let cand = if n == 1 {
            dir.join(&name)
        } else {
            dir.join(format!("{stem}-{n}{ext}"))
        };
        if std::fs::symlink_metadata(&cand).is_ok() {
            continue;
        }
        return match std::fs::hard_link(p, &cand) {
            Ok(()) => std::fs::remove_file(p)
                .map(|()| cand.clone())
                .map_err(|e| format!("{}: {e}", shown(p))),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => std::fs::rename(p, &cand)
                .map(|()| cand.clone())
                .map_err(|e| format!("{}: {e}", shown(p))),
        };
    }
    Err(format!("no free name in {}", shown(&dir)))
}

/// Pull new files from one drop folder into the inbox.
pub fn pull(cfg: &IntakeConfig, opts: &PullOptions) -> Result<PullReport, IntakeError> {
    let root = cfg.require_data()?;
    let drop = check_drop(cfg, &opts.from)?;
    let lock = WriteLock::acquire(root, Some("pull")).map_err(IntakeError::from_lock)?;
    let base = cfg.load_base()?;
    lock.verify("recover")
        .map_err(|e| IntakeError::Refused(vec![e]))?;
    let mut report = PullReport {
        from: shown(&opts.from),
        recovered: crate::recover::run(cfg, &base, true)?,
        ..PullReport::default()
    };
    crate::recover::journal_report(&lock, cfg, &report.recovered);
    let inbox = ensure_inbox(cfg)?;
    let base = cfg.load_base()?;
    let candidates = scan(&drop, opts, cfg.max_original_bytes, &mut report);

    // Known content: the inbox and every sheet's originals.
    let mut known: HashMap<String, String> = inbox_hashes(cfg);
    for s in base.sheets() {
        for o in &s.originals {
            known
                .entry(o.sha256.to_lowercase())
                .or_insert_with(|| format!("{} (original of {})", o.file, s.id));
        }
    }
    let mut taken: HashSet<String> = HashSet::new();
    let mut plan: Vec<(Candidate, PullEntry)> = Vec::new();
    let mut dups: Vec<(PathBuf, String)> = Vec::new();
    let mut planned_hashes: HashMap<String, String> = HashMap::new();
    for c in candidates {
        let sha = match kontor_facts::sha256_file(&c.path) {
            Ok(h) => h,
            Err(e) => {
                report.skipped.push(skip(
                    &c.path,
                    SkipReason::Failed,
                    Some(format!("cannot read: {e}")),
                ));
                continue;
            }
        };
        if let Some(of) = known.get(&sha).or_else(|| planned_hashes.get(&sha)) {
            dups.push((c.path, of.clone()));
            continue;
        }
        let date = c
            .mtime
            .map(|t| chrono::DateTime::<chrono::Local>::from(t).date_naive())
            .unwrap_or_else(|| chrono::Local::now().date_naive());
        let Some(name) = target_name(&inbox, &c.name, date, &taken) else {
            report.skipped.push(skip(
                &c.path,
                SkipReason::Failed,
                Some("no free name in the inbox".into()),
            ));
            continue;
        };
        taken.insert(name.to_lowercase());
        let target = format!("{}/{name}", cfg.inbox_dir);
        planned_hashes.insert(sha.clone(), target.clone());
        let size = std::fs::metadata(&c.path).map(|m| m.len()).unwrap_or(c.len);
        // The manifest names the source as found (absolute).
        let source = c.path.to_string_lossy().into_owned();
        plan.push((
            c,
            PullEntry {
                source,
                target,
                sha256: sha,
                size,
            },
        ));
    }

    let mut journal = JournalEntry::new("pull", "ok");
    if !plan.is_empty() {
        let staging = inbox.join(format!(
            "{PULL_PREFIX}{}-{}",
            chrono::Utc::now().format("%Y%m%dT%H%M%S%6f"),
            std::process::id()
        ));
        std::fs::create_dir(&staging).map_err(io_err(&staging))?;
        let manifest = PullManifest {
            version: MANIFEST_VERSION,
            kind: "pull".into(),
            entries: plan.iter().map(|(_, e)| e.clone()).collect(),
        };
        let text = serde_json::to_string_pretty(&manifest).map_err(|e| {
            IntakeError::Refused(vec![format!("the pull manifest could not be made: {e}")])
        })?;
        write_new(&staging.join(MANIFEST), text.as_bytes())
            .map_err(io_err(&staging.join(MANIFEST)))?;
        checkpoint("pull-planned");
        for (i, (c, e)) in plan.iter().enumerate() {
            let n = i + 1;
            match move_one(cfg, &lock, &staging, n, &c.path, e) {
                Ok(warning) => {
                    journal =
                        journal.path(format!("{} -> {}", shown(&c.path), e.target), &e.sha256);
                    report.moved.push(PulledFile {
                        from: shown(&c.path),
                        to: e.target.clone(),
                        sha256: e.sha256.clone(),
                        size: e.size,
                    });
                    known.insert(e.sha256.clone(), e.target.clone());
                    if let Some(w) = warning {
                        report.warnings.push(w);
                    }
                }
                Err((reason, detail)) => {
                    report.skipped.push(skip(&c.path, reason, Some(detail)));
                }
            }
        }
        checkpoint("pull-done");
        // Every entry is settled: the manifest and the folder go.
        let leftover: Vec<String> = names_in(&staging)
            .into_iter()
            .filter(|n| n != MANIFEST)
            .collect();
        if leftover.is_empty() {
            let _ = std::fs::remove_file(staging.join(MANIFEST));
            let _ = std::fs::remove_dir(&staging);
        } else {
            report.warnings.push(format!(
                "{} keeps {} after the pull; kontor intake recover settles it",
                rel(cfg, &staging),
                leftover.join(", ")
            ));
        }
    }
    // Duplicates last: what they duplicate is now in place.
    for (p, of) in dups {
        let moved_to = if opts.move_duplicates {
            match move_duplicate(&opts.from, &p) {
                Ok(t) => Some(shown(&t)),
                Err(e) => {
                    report
                        .warnings
                        .push(format!("the duplicate {} was not moved: {e}", shown(&p)));
                    None
                }
            }
        } else {
            None
        };
        if let Some(t) = &moved_to {
            journal = journal.path(format!("{} -> {t}", shown(&p)), "");
        }
        report.duplicates.push(PulledDuplicate {
            from: shown(&p),
            duplicate_of: of,
            moved_to,
        });
    }
    if !report.moved.is_empty() || report.duplicates.iter().any(|d| d.moved_to.is_some()) {
        if report.exit_code() > 0 {
            journal.outcome = "partial".into();
        }
        let counts: Vec<String> = report
            .skip_counts()
            .iter()
            .map(|(r, n)| format!("{n} {}", r.as_str()))
            .collect();
        journal = journal.detail(format!(
            "from {}: {} moved, {} duplicates, skipped: {}",
            report.from,
            report.moved.len(),
            report.duplicates.len(),
            if counts.is_empty() {
                "none".to_string()
            } else {
                counts.join(", ")
            }
        ));
        crate::journal::note(&lock, root, &journal);
    }
    Ok(report)
}

/// Copy, check, link, check, remove the source, unstage. An error leaves the
/// source in place and removes what this file left in staging.
fn move_one(
    cfg: &IntakeConfig,
    lock: &WriteLock,
    staging: &Path,
    n: usize,
    source: &Path,
    e: &PullEntry,
) -> Result<Option<String>, (SkipReason, String)> {
    let part = staging.join(format!("{n}.part"));
    let staged = staging.join(n.to_string());
    let target = cfg
        .data_dir
        .join(&cfg.inbox_dir)
        .join(e.target.rsplit('/').next().unwrap_or_default());
    let failed = |reason: SkipReason, d: String| {
        let _ = std::fs::remove_file(&part);
        let _ = std::fs::remove_file(&staged);
        (reason, d)
    };
    let (sha, _) = copy_hashed(source, &part)
        .map_err(|err| failed(SkipReason::Failed, format!("copy failed: {err}")))?;
    if sha != e.sha256 {
        return Err(failed(
            SkipReason::Changing,
            "it changed while it was copied; left for the next run".into(),
        ));
    }
    checkpoint("pull-copied");
    std::fs::rename(&part, &staged)
        .map_err(|err| failed(SkipReason::Failed, format!("staging failed: {err}")))?;
    checkpoint("pull-staged");
    lock.verify("commit")
        .map_err(|err| failed(SkipReason::Failed, err))?;
    place(&staged, &target).map_err(|err| {
        failed(
            SkipReason::Failed,
            format!("{} could not be placed: {err}", e.target),
        )
    })?;
    checkpoint("pull-linked");
    // The inbox copy is read back before the source goes.
    if hash_of(&target).as_deref() != Some(e.sha256.as_str()) {
        return Ok(Some(format!(
            "{} does not read back with the hash of {}; the source was kept, check both",
            e.target,
            shown(source)
        )));
    }
    let warning = match fault("pull-remove-source").and_then(|()| std::fs::remove_file(source)) {
        Ok(()) => None,
        Err(err) => Some(format!(
            "{} is in the inbox as {}, but the source could not be removed ({err}); the next pull treats it as a duplicate",
            shown(source),
            e.target
        )),
    };
    checkpoint("pull-source-removed");
    if staged.exists() {
        let _ = std::fs::remove_file(&staged);
    }
    checkpoint("pull-unstaged");
    Ok(warning)
}

/// Pull from every configured drop folder (or the one named, which must be
/// configured), under the configured placeholder limit.
pub fn pull_configured(
    cfg: &IntakeConfig,
    from: Option<&Path>,
    move_duplicates: bool,
) -> Result<Vec<PullReport>, IntakeError> {
    cfg.require_data()?;
    let conf = load_drop_config(&cfg.data_dir)?;
    let folders = match from {
        Some(f) => vec![conf.configured(f)?],
        None if conf.drop_folders.is_empty() => {
            return Err(IntakeError::Refused(vec![format!(
                "no drop folder is configured; add [intake] drop_folders = [\"<absolute path>\"] to {CONFIG_FILE}"
            )]));
        }
        None => conf.drop_folders.clone(),
    };
    let mut left = conf.max_placeholders;
    let mut out = Vec::new();
    for f in folders {
        let mut o = PullOptions::new(f);
        o.move_duplicates = move_duplicates;
        o.max_placeholders = left;
        let r = pull(cfg, &o)?;
        left = left.saturating_sub(r.placeholders_taken);
        out.push(r);
    }
    Ok(out)
}

// ------------------------------------------------------------- recovery

/// The configured drop folders, resolved; a source is deleted by recovery
/// only inside one of them.
fn configured_drops(cfg: &IntakeConfig) -> Vec<PathBuf> {
    load_drop_config(&cfg.data_dir)
        .map(|c| {
            c.drop_folders
                .iter()
                .filter(|d| !is_link(d))
                .filter_map(|d| std::fs::canonicalize(d).ok())
                .collect()
        })
        .unwrap_or_default()
}

/// True when `source` is a plain file name directly in a configured drop
/// folder or one real folder below.
fn in_configured_drop(source: &Path, drops: &[PathBuf]) -> bool {
    let Some(parent) = source.parent() else {
        return false;
    };
    if source.components().any(|c| {
        matches!(
            c,
            std::path::Component::ParentDir | std::path::Component::CurDir
        )
    }) || is_link(parent)
        || is_link(source)
    {
        return false;
    }
    let Ok(p) = std::fs::canonicalize(parent) else {
        return false;
    };
    drops
        .iter()
        .any(|d| p == *d || (p.parent() == Some(d.as_path()) && !p.ends_with(DUPLICATES_DIR)))
}

/// Settle a pull's staging folder: each file is finished (its verified
/// inbox copy stays, the source goes) or rolled back (the source stays,
/// staged copies go). A copy is removed only while another copy with the
/// manifest's hash exists.
pub(crate) fn recover_pull(
    cfg: &IntakeConfig,
    path: &Path,
    act: bool,
    report: &mut RecoveryReport,
) {
    let shown_p = rel(cfg, path);
    let needs_look = |detail: String, report: &mut RecoveryReport| {
        report.leftovers.push(Leftover {
            path: shown_p.clone(),
            state: LeftoverState::NeedsLook,
            detail,
            action: "left untouched: move each file where it belongs (the inbox or the drop folder), then delete the folder".into(),
            done: false,
        });
    };
    if is_link(path) || !path.is_dir() {
        needs_look(
            "named like a pull's staging folder but not a folder".into(),
            report,
        );
        return;
    }
    let names = names_in(path);
    let manifest_path = path.join(MANIFEST);
    let manifest_tmp = format!(".{MANIFEST}{TMP_SUFFIX}");
    let Some(len) = file_len(&manifest_path) else {
        // No manifest yet: nothing was copied before it was written.
        if names.iter().all(|n| *n == manifest_tmp) {
            if act {
                let _ = std::fs::remove_file(path.join(&manifest_tmp));
                let _ = std::fs::remove_dir(path);
            }
            report.leftovers.push(Leftover {
                path: shown_p.clone(),
                state: LeftoverState::Pull,
                detail: "a pull stopped before it copied anything".into(),
                action: "removed the empty staging folder".into(),
                done: act,
            });
        } else {
            needs_look(
                format!(
                    "a pull's staging folder without its manifest; contents: {}",
                    listing(path)
                ),
                report,
            );
        }
        return;
    };
    if len > MAX_MANIFEST_BYTES {
        needs_look(
            format!(
                "the manifest is larger than {} KB; contents: {}",
                MAX_MANIFEST_BYTES / 1024,
                listing(path)
            ),
            report,
        );
        return;
    }
    let manifest: Option<PullManifest> = std::fs::read_to_string(&manifest_path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .filter(|m: &PullManifest| m.version == MANIFEST_VERSION && m.kind == "pull");
    let Some(manifest) = manifest else {
        needs_look(
            format!(
                "the pull manifest is not readable; contents: {}",
                listing(path)
            ),
            report,
        );
        return;
    };
    let inbox = cfg.inbox_path();
    let drops = configured_drops(cfg);
    // Validate every entry before acting on any.
    let mut planned = Vec::new();
    let mut expected: HashSet<String> = HashSet::from([MANIFEST.to_string(), manifest_tmp]);
    for (i, e) in manifest.entries.iter().enumerate() {
        let n = i + 1;
        let name = e
            .target
            .strip_prefix(&format!("{}/", cfg.inbox_dir))
            .unwrap_or_default();
        let source = PathBuf::from(&e.source);
        let ok_target = !name.is_empty()
            && !name.contains(['/', '\\', ':'])
            && name != "."
            && name != ".."
            && !name.starts_with('.');
        if !ok_target || !is_sha(&e.sha256) || !source.is_absolute() {
            needs_look(
                format!(
                    "the pull manifest names an entry kontor would not write ({}); contents: {}",
                    one(&e.target),
                    listing(path)
                ),
                report,
            );
            return;
        }
        expected.insert(n.to_string());
        expected.insert(format!("{n}.part"));
        planned.push((n, source, inbox.join(name), e));
    }
    if let Some(odd) = names.iter().find(|n| !expected.contains(*n)) {
        needs_look(
            format!(
                "the staging folder holds `{}`, which its manifest does not name; contents: {}",
                one(odd),
                listing(path)
            ),
            report,
        );
        return;
    }
    let mut finished = 0usize;
    let mut rolled_back = 0usize;
    let mut kept: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    for (n, source, target, e) in planned {
        let part = path.join(format!("{n}.part"));
        let staged = path.join(n.to_string());
        let want = Some(e.sha256.to_lowercase());
        let src_ok = hash_of(&source).map(|h| h.to_lowercase()) == want;
        let tgt_hash = hash_of(&target).map(|h| h.to_lowercase());
        let tgt_ok = tgt_hash == want;
        let stg_ok = hash_of(&staged).map(|h| h.to_lowercase()) == want;
        let rm = |p: &Path, kept: &mut Vec<String>| {
            if act
                && p.exists()
                && let Err(err) = std::fs::remove_file(p)
            {
                kept.push(format!("{} ({err})", rel(cfg, p)));
            }
        };
        if tgt_ok {
            // Finished: the inbox copy is verified.
            if src_ok {
                if in_configured_drop(&source, &drops) {
                    rm(&source, &mut kept);
                } else {
                    notes.push(format!(
                        "{} stays: not in a configured drop folder; the next pull there treats it as a duplicate",
                        shown(&source)
                    ));
                }
            }
            rm(&staged, &mut kept);
            rm(&part, &mut kept);
            finished += 1;
        } else if src_ok {
            // Rolled back: the source is intact where it was.
            rm(&staged, &mut kept);
            rm(&part, &mut kept);
            rolled_back += 1;
        } else if stg_ok {
            // The staged copy is the only verified one: it goes to the inbox.
            let placed = if !act {
                Ok(())
            } else if tgt_hash.is_some() && file_len(&target) == Some(0) {
                // The reservation of the fallback without links.
                std::fs::rename(&staged, &target).map_err(|err| err.to_string())
            } else if tgt_hash.is_some() {
                Err(format!("{} is taken by another file", e.target))
            } else {
                crate::safety::ensure_inbox_parent(&inbox, &target)
                    .and_then(|()| {
                        std::fs::hard_link(&staged, &target).map_err(|err| err.to_string())
                    })
                    .and_then(|()| std::fs::remove_file(&staged).map_err(|err| err.to_string()))
            };
            match placed {
                Ok(()) => {
                    rm(&part, &mut kept);
                    finished += 1;
                }
                Err(err) => kept.push(format!("{} ({err})", rel(cfg, &staged))),
            }
        } else {
            // No verified copy anywhere: keep whatever is there.
            kept.push(format!(
                "{}: no copy with sha256 {} found in the drop folder, the inbox or staging",
                one(&e.source),
                short(&e.sha256)
            ));
        }
    }
    if kept.is_empty() {
        if act {
            let _ = std::fs::remove_file(&manifest_path);
            let _ = std::fs::remove_dir(path);
        }
        report.leftovers.push(Leftover {
            path: shown_p,
            state: LeftoverState::Pull,
            detail: format!(
                "an interrupted pull of {} file{}{}",
                manifest.entries.len(),
                if manifest.entries.len() == 1 { "" } else { "s" },
                if notes.is_empty() {
                    String::new()
                } else {
                    format!("; {}", notes.join("; "))
                }
            ),
            action: format!(
                "{finished} finished (in the inbox), {rolled_back} rolled back (in the drop folder); staging folder removed"
            ),
            done: act,
        });
    } else {
        needs_look(
            format!(
                "an interrupted pull; {finished} finished, {rolled_back} rolled back, kept: {}",
                kept.join("; ")
            ),
            report,
        );
    }
}

/// True for a staging folder of kontor in the inbox: a write's or a pull's.
pub(crate) fn is_staging_name(name: &str) -> bool {
    name.starts_with(STAGING_PREFIX) || name.starts_with(PULL_PREFIX)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::testutil::{data_copy, tree_digest_all};
    use crate::write::faults;
    use std::collections::BTreeMap;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    /// A data copy and a drop folder configured in its `kontor.toml`.
    pub(crate) fn setup() -> (tempfile::TempDir, tempfile::TempDir, IntakeConfig) {
        let data = data_copy();
        let drop = tempfile::tempdir().unwrap();
        configure(data.path(), &[drop.path()]);
        let cfg = IntakeConfig::new(data.path());
        (data, drop, cfg)
    }

    pub(crate) fn configure(root: &Path, drops: &[&Path]) {
        let list: Vec<String> = drops.iter().map(|d| format!("\"{}\"", shown(d))).collect();
        std::fs::create_dir_all(root.join("_kontor")).unwrap();
        std::fs::write(
            root.join(CONFIG_FILE),
            format!("[intake]\ndrop_folders = [{}]\n", list.join(", ")),
        )
        .unwrap();
    }

    /// A file with content and a fixed modified time (2026-11-28 noon).
    pub(crate) fn put(p: &Path, content: &[u8]) {
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(p, content).unwrap();
        let t: SystemTime =
            chrono::TimeZone::with_ymd_and_hms(&chrono::Local, 2026, 11, 28, 12, 0, 0)
                .single()
                .unwrap()
                .into();
        std::fs::File::options()
            .write(true)
            .open(p)
            .unwrap()
            .set_modified(t)
            .unwrap();
    }

    pub(crate) fn fast(drop: &Path) -> PullOptions {
        PullOptions {
            settle: Duration::ZERO,
            recheck: Duration::from_millis(50),
            ..PullOptions::new(drop)
        }
    }

    fn sha(b: &[u8]) -> String {
        kontor_facts::sha256_hex(b)
    }

    /// How often each hash is present in the drop folder and the data folder.
    fn copies(root: &Path, drop: &Path, h: &str) -> (usize, usize, usize) {
        let data = tree_digest_all(root);
        let in_staging = data
            .iter()
            .filter(|(k, v)| k.contains(PULL_PREFIX) && v.as_str() == h)
            .count();
        let in_inbox = data
            .iter()
            .filter(|(k, v)| {
                k.starts_with("eingang/") && !k.contains(PULL_PREFIX) && v.as_str() == h
            })
            .count();
        let in_drop = tree_digest_all(drop)
            .values()
            .filter(|v| v.as_str() == h)
            .count();
        (in_drop, in_inbox, in_staging)
    }

    #[test]
    fn every_skip_rule_and_one_line_per_move() {
        let (data, drop, cfg) = setup();
        let d = drop.path();
        for n in [
            "~$brief.pdf",
            ".hidden.pdf",
            "a.pdf.tmp",
            "b.pdf.part",
            "c.pdf.crdownload",
            "d.partial",
        ] {
            put(&d.join(n), b"x");
        }
        put(&d.join("leer.pdf"), b"");
        put(&d.join("tabelle.xlsx"), b"unsupported");
        put(&d.join("scan 1.pdf"), b"%PDF scan one");
        put(&d.join("sub/seite.jpg"), b"jpeg page");
        put(&d.join("sub/tiefer/x.pdf"), b"too deep");
        put(&d.join("big.pdf"), &vec![b'x'; 2 * 1024 * 1024]);
        let cfg = cfg.with_max_original_mb(1);
        let r = pull(&cfg, &fast(d)).unwrap();
        let counts: BTreeMap<SkipReason, usize> = r.skip_counts().into_iter().collect();
        assert_eq!(counts.get(&SkipReason::Temporary), Some(&6), "{r:?}");
        assert_eq!(counts.get(&SkipReason::Empty), Some(&1));
        assert_eq!(counts.get(&SkipReason::Unsupported), Some(&1));
        assert_eq!(counts.get(&SkipReason::TooLarge), Some(&1));
        assert_eq!(r.moved.len(), 2);
        let to: Vec<&str> = r.moved.iter().map(|m| m.to.as_str()).collect();
        assert_eq!(
            to,
            [
                "eingang/2026-11-28-scan 1.pdf",
                "eingang/2026-11-28-seite.jpg"
            ]
        );
        let root = data.path();
        assert_eq!(std::fs::read(root.join(to[0])).unwrap(), b"%PDF scan one");
        assert_eq!(r.moved[0].sha256, sha(b"%PDF scan one"));
        assert!(!d.join("scan 1.pdf").exists() && !d.join("sub/seite.jpg").exists());
        // Everything skipped is still there; deeper folders are not read.
        for n in [
            "~$brief.pdf",
            "leer.pdf",
            "tabelle.xlsx",
            "sub/tiefer/x.pdf",
            "big.pdf",
            "d.partial",
        ] {
            assert!(d.join(n).exists(), "{n}");
        }
        let text = r.render_text();
        assert!(text.contains("2 moved, 0 duplicates, 9 skipped"), "{text}");
        assert!(text.contains("1 unsupported"), "{text}");
        assert!(
            text.contains("moved ") && text.contains("-> eingang/2026-11-28-seite.jpg"),
            "{text}"
        );
        assert_eq!(r.exit_code(), 0);
        // No staging folder is left; the run log has one line.
        assert!(
            !names_in(&root.join("eingang"))
                .iter()
                .any(|n| n.starts_with(PULL_PREFIX))
        );
        let j = crate::journal::read_journal(root).unwrap();
        assert_eq!(j.entries.len(), 1);
        assert_eq!(j.entries[0].op, "pull");
        assert_eq!(j.entries[0].hashes[0], sha(b"%PDF scan one"));
        assert!(j.entries[0].paths[0].ends_with("-> eingang/2026-11-28-scan 1.pdf"));
        // A file modified just now waits for the next run (20 s).
        std::fs::write(d.join("neu.pdf"), b"fresh").unwrap();
        let r = pull(&cfg, &PullOptions::new(d)).unwrap();
        assert!(r.moved.is_empty());
        assert!(
            r.skipped
                .iter()
                .any(|s| s.path.ends_with("neu.pdf") && s.reason == SkipReason::Changing)
        );
        assert!(d.join("neu.pdf").exists());
    }

    #[test]
    fn duplicates_are_moved_aside_or_left() {
        let (data, drop, cfg) = setup();
        let root = data.path();
        let d = drop.path();
        let inbox_file = std::fs::read(root.join("eingang/2026-11-30-newsletter.eml")).unwrap();
        put(&d.join("newsletter kopie.eml"), &inbox_file);
        put(&d.join("a.pdf"), b"same twice");
        put(&d.join("sub/a.pdf"), b"same twice");
        // A sheet's original.
        let o = vec!["eingang/2026-11-28-fitness-brief.jpg".to_string()];
        let page = std::fs::read(root.join(&o[0])).unwrap();
        crate::write::write_sheet(
            &cfg,
            &crate::write::WriteRequest {
                draft: &crate::testutil::draft("gym-price-letter.md"),
                vault: None,
                originals: &o,
                create_vault: false,
            },
            kontor_facts::parse_iso_date("2026-12-04").unwrap(),
        )
        .unwrap();
        put(&d.join("brief.jpg"), &page);
        let mut keep = fast(d);
        keep.move_duplicates = false;
        let r = pull(&cfg, &keep).unwrap();
        assert_eq!(r.moved.len(), 1, "{r:?}");
        assert_eq!(r.duplicates.len(), 3, "{r:?}");
        assert!(r.duplicates.iter().all(|x| x.moved_to.is_none()));
        assert!(r.duplicates.iter().any(|x| {
            x.duplicate_of
                .contains("original of 2026-11-28-beispiel-fitness-beitrag")
        }));
        assert!(
            r.duplicates
                .iter()
                .any(|x| x.duplicate_of == "eingang/2026-11-30-newsletter.eml")
        );
        assert!(
            r.duplicates
                .iter()
                .any(|x| x.duplicate_of == "eingang/2026-11-28-a.pdf")
        );
        assert!(d.join("brief.jpg").exists() && d.join("newsletter kopie.eml").exists());
        // By default they go to _kontor-duplicates, never over a file there.
        put(
            &d.join(DUPLICATES_DIR).join("brief.jpg"),
            b"an older duplicate",
        );
        let r = pull(&cfg, &fast(d)).unwrap();
        assert_eq!(r.moved.len(), 0);
        assert_eq!(r.duplicates.len(), 3);
        assert!(r.duplicates.iter().all(|x| x.moved_to.is_some()), "{r:?}");
        let dd = d.join(DUPLICATES_DIR);
        assert_eq!(
            std::fs::read(dd.join("brief.jpg")).unwrap(),
            b"an older duplicate"
        );
        assert_eq!(std::fs::read(dd.join("brief-2.jpg")).unwrap(), page);
        assert!(dd.join("newsletter kopie.eml").exists() && dd.join("a.pdf").exists());
        assert!(!d.join("brief.jpg").exists());
        // The duplicates folder itself is never pulled from.
        let r = pull(&cfg, &fast(d)).unwrap();
        assert!(
            r.moved.is_empty() && r.duplicates.is_empty() && r.skipped.is_empty(),
            "{r:?}"
        );
    }

    #[test]
    fn a_growing_file_is_left_for_the_next_run() {
        let (_data, drop, cfg) = setup();
        let d = drop.path().to_path_buf();
        put(&d.join("wachsend.pdf"), b"start");
        let p = d.join("wachsend.pdf");
        let writer = std::thread::spawn(move || {
            for _ in 0..40 {
                let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
                f.write_all(b"more").unwrap();
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        std::thread::sleep(Duration::from_millis(30));
        let mut o = fast(&d);
        o.recheck = Duration::from_millis(300);
        let r = pull(&cfg, &o).unwrap();
        writer.join().unwrap();
        assert!(r.moved.is_empty(), "{r:?}");
        assert_eq!(r.skipped[0].reason, SkipReason::Changing);
        assert!(d.join("wachsend.pdf").exists());
    }

    #[cfg(windows)]
    #[test]
    fn junctions_are_never_followed() {
        let (data, drop, cfg) = setup();
        let d = drop.path();
        let elsewhere = tempfile::tempdir().unwrap();
        put(
            &elsewhere.path().join("fremd.pdf"),
            b"not in the drop folder",
        );
        crate::testutil::junction(&d.join("verlinkt"), elsewhere.path());
        put(&d.join("echt.pdf"), b"real");
        let r = pull(&cfg, &fast(d)).unwrap();
        assert_eq!(r.moved.len(), 1);
        assert!(
            r.skipped
                .iter()
                .any(|s| s.reason == SkipReason::Link && s.path.ends_with("verlinkt"))
        );
        assert!(elsewhere.path().join("fremd.pdf").exists());
        // A drop folder that is a junction is refused, nothing moves.
        let link = data
            .path()
            .parent()
            .unwrap()
            .join(format!("kontor-drop-link-{}", std::process::id()));
        crate::testutil::junction(&link, elsewhere.path());
        let e = pull(&cfg, &fast(&link)).unwrap_err();
        std::fs::remove_dir(&link).unwrap();
        assert!(e.to_string().contains("is a link or junction"), "{e}");
        assert!(elsewhere.path().join("fremd.pdf").exists());
        // The data folder is never a drop folder.
        let e = pull(&cfg, &fast(&data.path().join("eingang"))).unwrap_err();
        assert!(e.to_string().contains("contain one another"), "{e}");
    }

    #[test]
    fn names_are_made_safe_and_counted_on_collision() {
        let (data, drop, cfg) = setup();
        let root = data.path();
        let d = drop.path();
        put(&d.join("Prüfung Ärger.PDF"), b"umlauts");
        put(&d.join("scan  mit   leer.jpg"), b"spaces");
        put(&d.join("\u{1F4C4} brief.pdf"), b"emoji");
        put(&d.join("scan.pdf"), b"one");
        put(&d.join("sub/scan.pdf"), b"two");
        put(&root.join("eingang/2026-11-28-scan.pdf"), b"already there");
        put(&d.join("2026-10-01 bescheid.pdf"), b"dated");
        let r = pull(&cfg, &fast(d)).unwrap();
        let mut to: Vec<&str> = r.moved.iter().map(|m| m.to.as_str()).collect();
        to.sort_unstable();
        assert_eq!(
            to,
            [
                "eingang/2026-10-01 bescheid.pdf",
                "eingang/2026-11-28-Prüfung Ärger.pdf",
                "eingang/2026-11-28-scan  mit   leer.jpg",
                "eingang/2026-11-28-scan-2.pdf",
                "eingang/2026-11-28-scan-3.pdf",
                "eingang/2026-11-28-\u{1F4C4} brief.pdf",
            ]
        );
        assert_eq!(
            std::fs::read(root.join("eingang/2026-11-28-scan.pdf")).unwrap(),
            b"already there"
        );
        // Reserved and odd names.
        for (given, want) in [
            ("con.pdf", "con.pdf"),
            ("a:b?c.pdf", "a_b_c.pdf"),
            ("x. .pdf", "x.pdf"),
            ("ende. ", "ende"),
            (".pdf", ".pdf"),
            ("nul", "nul"),
            ("a\u{7}b.JPG", "a_b.jpg"),
        ] {
            assert_eq!(safe_name(given), want, "{given:?}");
        }
        let date = kontor_facts::parse_iso_date("2026-11-28").unwrap();
        for n in ["con.pdf", "NUL", "aux.txt", "com1.pdf"] {
            let t = target_name(&root.join("eingang"), n, date, &HashSet::new()).unwrap();
            assert!(crate::safety::check_folder_setting("x", &t).is_ok(), "{t}");
        }
    }

    const POINTS: [&str; 7] = [
        "pull-planned",
        "pull-copied",
        "pull-staged",
        "pull-linked",
        "pull-source-removed",
        "pull-unstaged",
        "pull-done",
    ];

    #[test]
    fn an_interrupted_pull_loses_nothing_and_recover_settles_it() {
        let files: [(&str, &[u8]); 3] = [
            ("eins.pdf", b"first document"),
            ("zwei.jpg", b"second document"),
            ("sub/drei.pdf", b"third document"),
        ];
        for point in POINTS {
            let (data, drop, cfg) = setup();
            let root = data.path();
            let d = drop.path();
            for (n, c) in files {
                put(&d.join(n), c);
            }
            faults::set(Some(&format!("crash:{point}")));
            let crashed = catch_unwind(AssertUnwindSafe(|| pull(&cfg, &fast(d))));
            faults::set(None);
            assert!(crashed.is_err(), "{point}: no crash");
            for (n, c) in files {
                let (dr, inb, st) = copies(root, d, &sha(c));
                assert!(dr + inb + st >= 1, "{point}: {n} lost");
            }
            // The listing names it; recovery settles it.
            let r = crate::recover::recover(&cfg).unwrap();
            assert!(
                r.leftovers
                    .iter()
                    .all(|l| l.state == LeftoverState::Pull && l.done),
                "{point}: {r:?}"
            );
            assert!(
                !names_in(&root.join("eingang"))
                    .iter()
                    .any(|n| n.starts_with(PULL_PREFIX)),
                "{point}"
            );
            for (n, c) in files {
                let (dr, inb, st) = copies(root, d, &sha(c));
                assert_eq!(
                    (dr + inb, st),
                    (1, 0),
                    "{point}: {n} in drop {dr}, inbox {inb}"
                );
            }
            // The next pull finishes the rest; each file once, in the inbox.
            pull(&cfg, &fast(d)).unwrap();
            for (n, c) in files {
                assert_eq!(copies(root, d, &sha(c)), (0, 1, 0), "{point}: {n}");
            }
        }
    }

    #[test]
    fn failures_leave_the_source_and_a_kept_source_becomes_a_duplicate() {
        let (data, drop, cfg) = setup();
        let root = data.path();
        let d = drop.path();
        put(&d.join("eins.pdf"), b"first");
        faults::set(Some("pull-copy"));
        let r = pull(&cfg, &fast(d)).unwrap();
        faults::set(None);
        assert_eq!(r.skipped[0].reason, SkipReason::Failed);
        assert_eq!(r.exit_code(), 1);
        assert!(r.render_text().contains("failed "), "{}", r.render_text());
        assert_eq!(copies(root, d, &sha(b"first")), (1, 0, 0));
        faults::set(Some("pull-remove-source"));
        let r = pull(&cfg, &fast(d)).unwrap();
        faults::set(None);
        assert_eq!(r.moved.len(), 1);
        assert!(r.warnings[0].contains("could not be removed"), "{r:?}");
        assert_eq!(copies(root, d, &sha(b"first")), (1, 1, 0));
        let r = pull(&cfg, &fast(d)).unwrap();
        assert_eq!(r.duplicates.len(), 1);
        assert!(d.join(DUPLICATES_DIR).join("eins.pdf").exists());
    }

    #[test]
    fn recovery_never_deletes_outside_a_configured_drop_folder() {
        let (data, drop, cfg) = setup();
        let root = data.path();
        let d = drop.path();
        put(&d.join("eins.pdf"), b"first");
        faults::set(Some("crash:pull-linked"));
        let _ = catch_unwind(AssertUnwindSafe(|| pull(&cfg, &fast(d))));
        faults::set(None);
        // The configuration no longer names the folder.
        configure(root, &[]);
        let r = crate::recover::recover(&cfg).unwrap();
        assert!(
            r.leftovers[0]
                .detail
                .contains("not in a configured drop folder"),
            "{r:?}"
        );
        assert_eq!(copies(root, d, &sha(b"first")), (1, 1, 0));
        // A forged manifest with an odd target is not acted on.
        let st = root.join("eingang").join(format!("{PULL_PREFIX}x"));
        std::fs::create_dir(&st).unwrap();
        let m = PullManifest {
            version: MANIFEST_VERSION,
            kind: "pull".into(),
            entries: vec![PullEntry {
                source: shown(&d.join("eins.pdf")),
                target: "eingang/../vertraege/x.pdf".into(),
                sha256: sha(b"first"),
                size: 5,
            }],
        };
        std::fs::write(st.join(MANIFEST), serde_json::to_string(&m).unwrap()).unwrap();
        let r = crate::recover::recover(&cfg).unwrap();
        assert_eq!(r.leftovers[0].state, LeftoverState::NeedsLook, "{r:?}");
        assert!(st.join(MANIFEST).exists());
        // Too large a manifest is not read.
        std::fs::write(st.join(MANIFEST), vec![b' '; 1024 * 1024 + 1]).unwrap();
        let r = crate::recover::recover(&cfg).unwrap();
        assert!(r.leftovers[0].detail.contains("larger than"), "{r:?}");
    }

    #[test]
    fn the_configuration_and_configured_pulls() {
        let (data, drop, cfg) = setup();
        let root = data.path();
        let c = load_drop_config(root).unwrap();
        assert_eq!(c.drop_folders.len(), 1);
        assert_eq!(c.max_placeholders, DEFAULT_MAX_PLACEHOLDERS);
        assert!(c.configured(drop.path()).is_ok());
        let other = tempfile::tempdir().unwrap();
        let e = pull_configured(&cfg, Some(other.path()), true).unwrap_err();
        assert!(
            e.to_string().contains("is not a drop folder configured"),
            "{e}"
        );
        for bad in [
            "[intake]\ndrop_folders = [\"relativ/scans\"]\n",
            "[intake]\ndrop_folder = []\n",
            "[intake\n",
        ] {
            std::fs::write(root.join(CONFIG_FILE), bad).unwrap();
            assert!(load_drop_config(root).is_err(), "{bad}");
        }
        std::fs::write(root.join(CONFIG_FILE), "[other]\nx = 1\n").unwrap();
        assert_eq!(load_drop_config(root).unwrap(), DropConfig::default());
        let e = pull_configured(&cfg, None, true).unwrap_err();
        assert!(
            e.to_string().contains("no drop folder is configured"),
            "{e}"
        );
        std::fs::remove_file(root.join(CONFIG_FILE)).unwrap();
        assert_eq!(load_drop_config(root).unwrap(), DropConfig::default());
        // Cloud placeholders: at most the configured number per run.
        std::fs::write(
            root.join(CONFIG_FILE),
            format!(
                "[intake]\ndrop_folders = [\"{}\"]\nmax_placeholders = 2\n",
                shown(drop.path())
            ),
        )
        .unwrap();
        for i in 0..5 {
            put(
                &drop.path().join(format!("cloudonly-{i}.pdf")),
                format!("cloud {i}").as_bytes(),
            );
        }
        // pull_configured uses the real settle time: the files are old.
        let r = pull_configured(&cfg, None, true).unwrap();
        assert_eq!(r[0].moved.len(), 2, "{:?}", r[0]);
        assert_eq!(r[0].placeholders_left, 3);
        assert!(r[0].render_text().contains("3 left for the next run"));
    }
}
