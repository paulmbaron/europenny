//! Pull new files from a drop folder (a scanner's or a download folder)
//! into the inbox.
//!
//! A drop folder must be set up with `europenny intake drop-init`, which
//! writes a marker into it and adds it to `<data>/_europenny/europenny.toml`
//! ([`crate::drop`]). Every pull checks the folder against the drop folder
//! rules and its marker against the configuration again; no marker, no pull.
//!
//! Only regular files directly in the drop folder are taken; subfolders
//! are never entered. Links and junctions, hidden and system files, names
//! of downloads and temporary files in progress, empty files and files that
//! changed in the last 20 seconds or between two looks a second apart are
//! skipped. Unsupported kinds stay where they are. A file whose SHA-256 is
//! already in the inbox or among the originals of a sheet is not copied: it
//! is moved to `<drop>/_europenny-duplicates/` (or left, on request).
//!
//! Every other file is opened so that no other program can write to it
//! while europenny holds it, copied into a staging folder in the inbox while
//! it is hashed, its hash checked, linked into `<inbox>/<yyyy-mm-dd>-<name>`
//! (never over an existing file) and checked again; only then is the
//! source removed, and only when its name still names the file that was
//! copied, with the same size and time. A file that changes during the pull
//! stays and is taken by the next one. A manifest written before the first
//! copy names every file, so [`crate::recover`] can finish or roll back a
//! pull that was interrupted.
//!
//! A pull that would move more files than the limit (50 unless configured)
//! moves nothing and says so; a dry run lists what a pull would do and
//! changes nothing.

use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::config::IntakeConfig;
use crate::drop::{
    DEFAULT_MAX_FILES, DEFAULT_MAX_PLACEHOLDERS, DROP_MARKER, DropEntry, handle_identity, identity,
    identity_of_file, load_drop_config, validate_drop,
};
use crate::error::{IntakeError, io_err};
use crate::inbox::{FileKind, STAGING_PREFIX};
use crate::journal::JournalEntry;
use crate::lock::WriteLock;
use crate::recover::{
    Leftover, LeftoverState, MANIFEST, MAX_MANIFEST_BYTES, RecoveryReport, TMP_SUFFIX, file_len,
    hash_of, is_sha, listing, names_in, rel, short,
};
use crate::safety::{InboxPath, is_link, shown};
use crate::write::{checkpoint, fault};

/// Where duplicates go, inside the drop folder.
pub const DUPLICATES_DIR: &str = "_europenny-duplicates";
/// The staging folder of a pull, in the inbox.
pub(crate) const PULL_PREFIX: &str = ".europenny-pull-";
/// A file modified more recently than this is left for the next run.
pub const SETTLE: Duration = Duration::from_secs(20);
const MANIFEST_VERSION: u32 = 1;
/// Names listed at most by [`DropInit`](crate::drop::DropInit) and a held
/// back pull.
const PREVIEW_NAMES: usize = 10;

fn one(s: &str) -> String {
    europenny_facts::one_line(s.trim())
}

/// How a pull runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullOptions {
    /// The drop folder, as configured or given; it must be set up.
    pub from: PathBuf,
    /// Move duplicates to `<drop>/_europenny-duplicates/` (default) or leave them.
    pub move_duplicates: bool,
    /// Cloud placeholders downloaded at most in this run.
    pub max_placeholders: usize,
    /// More files to move than this, and nothing moves ([`DEFAULT_MAX_FILES`]).
    pub max_files: usize,
    /// List what a pull would do; change nothing.
    pub dry_run: bool,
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
            max_files: DEFAULT_MAX_FILES,
            dry_run: false,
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
    /// A file with the hidden or system attribute.
    Hidden,
    Empty,
    /// Modified in the last 20 s, size or time changed between two looks,
    /// it changed during the copy or another program has it open.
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
            SkipReason::Hidden => "hidden or system file",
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

/// A file moved (or, in a dry run, to be moved) into the inbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PulledFile {
    /// The source in the drop folder as configured, forward slashes.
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
    /// Where it was moved; `None` when it was left in place (or in a dry run).
    pub moved_to: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PullSkip {
    pub path: String,
    pub reason: SkipReason,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// What a pull did, or in a dry run would do.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PullReport {
    /// The drop folder as configured.
    pub from: String,
    /// Its label in the configuration.
    pub label: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub dry_run: bool,
    pub moved: Vec<PulledFile>,
    /// What would be moved: in a dry run, or when the pull was held back.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub would_move: Vec<PulledFile>,
    pub duplicates: Vec<PulledDuplicate>,
    /// Duplicates stay in place instead of going to `_europenny-duplicates`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub keeps_duplicates: bool,
    pub skipped: Vec<PullSkip>,
    /// Cloud files left for the next run.
    pub placeholders_left: usize,
    /// Cloud files downloaded (read) in this run.
    pub placeholders_taken: usize,
    /// Set when more files would move than the limit: nothing was moved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held_back: Option<String>,
    /// Problems that did not undo a move (a source that was kept, a run log
    /// line that was not written).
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

    /// 1 when something failed, was held back or needs a look, else 0.
    pub fn exit_code(&self) -> i32 {
        i32::from(
            !self.warnings.is_empty()
                || (self.held_back.is_some() && !self.dry_run)
                || self.skipped.iter().any(|s| s.reason == SkipReason::Failed)
                || !self.recovered.needs_look().is_empty(),
        )
    }

    fn counts_line(&self) -> String {
        let dups = self.duplicates.len();
        let mut s = if self.dry_run {
            format!(
                "dry run, nothing changed: `{}` ({}): {} would be moved, {dups} duplicate{} would be {}, {} skipped",
                self.label,
                self.from,
                self.would_move.len(),
                if dups == 1 { "" } else { "s" },
                if self.keeps_duplicates {
                    "left in place"
                } else {
                    "set aside"
                },
                self.skipped.len()
            )
        } else {
            format!(
                "pulled from `{}` ({}): {} moved, {dups} duplicate{}, {} skipped",
                self.label,
                self.from,
                self.moved.len(),
                if dups == 1 { "" } else { "s" },
                self.skipped.len()
            )
        };
        let counts = self.skip_counts();
        if !counts.is_empty() {
            let parts: Vec<String> = counts
                .iter()
                .map(|(r, n)| format!("{n} {}", r.as_str()))
                .collect();
            s.push_str(&format!(" ({})", parts.join(", ")));
        }
        s
    }

    /// Counts, then one line per file moved. A dry run lists every file:
    /// what would be moved, set aside and skipped.
    pub fn render_text(&self) -> String {
        self.render(None)
    }

    /// Counts and the first `n` names of each list (drop-init's preview).
    pub fn render_preview(&self, n: usize) -> String {
        self.render(Some(n))
    }

    fn render(&self, cap: Option<usize>) -> String {
        use std::fmt::Write as _;
        let mut s = self.counts_line();
        s.push('\n');
        let list = |s: &mut String, lines: Vec<String>| {
            let total = lines.len();
            let n = cap.unwrap_or(total);
            for l in lines.into_iter().take(n) {
                let _ = writeln!(s, "{}", one(&l));
            }
            if total > n {
                let _ = writeln!(s, "  ... and {} more", total - n);
            }
        };
        if let Some(h) = &self.held_back {
            let _ = writeln!(s, "{}", one(&format!("held back: {h}")));
        }
        list(
            &mut s,
            self.moved
                .iter()
                .map(|m| format!("  moved {} -> {}", m.from, m.to))
                .collect(),
        );
        let wm = if cap.is_none() && self.held_back.is_some() && !self.dry_run {
            Some(PREVIEW_NAMES)
        } else {
            cap
        };
        let lines: Vec<String> = self
            .would_move
            .iter()
            .map(|m| format!("  would move {} -> {}", m.from, m.to))
            .collect();
        let total = lines.len();
        for l in lines.iter().take(wm.unwrap_or(total)) {
            let _ = writeln!(s, "{}", one(l));
        }
        if total > wm.unwrap_or(total) {
            let _ = writeln!(s, "  ... and {} more", total - wm.unwrap_or(total));
        }
        list(
            &mut s,
            self.duplicates
                .iter()
                .map(|d| {
                    let what = match (&d.moved_to, self.dry_run, self.keeps_duplicates) {
                        (Some(t), _, _) => format!("moved to {t}"),
                        (None, true, false) => format!("would be set aside in {DUPLICATES_DIR}"),
                        (None, true, true) => "would be left in place".to_string(),
                        (None, false, _) => "left in place".to_string(),
                    };
                    format!("  duplicate {} of {}: {what}", d.from, d.duplicate_of)
                })
                .collect(),
        );
        list(
            &mut s,
            self.skipped
                .iter()
                .filter(|k| self.dry_run || k.reason == SkipReason::Failed)
                .map(|k| {
                    format!(
                        "  {} {}: {}{}",
                        if self.dry_run { "skipped" } else { "failed" },
                        k.path,
                        k.reason.as_str(),
                        k.detail
                            .as_deref()
                            .map(|d| format!(" ({d})"))
                            .unwrap_or_default()
                    )
                })
                .collect(),
        );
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

/// Names of downloads and temporary files in progress, and hidden names.
fn temporary_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    name.starts_with("~$")
        || name.starts_with('.')
        || [".tmp", ".part", ".crdownload", ".partial"]
            .iter()
            .any(|e| lower.ends_with(e))
}

/// The name rules of a pull: `None` when a file of that name may be taken.
fn name_skip(name: &str) -> Option<SkipReason> {
    if temporary_name(name) || name == DROP_MARKER {
        Some(SkipReason::Temporary)
    } else if FileKind::of(name) == FileKind::Other {
        Some(SkipReason::Unsupported)
    } else {
        None
    }
}

/// The hidden or system attribute (Windows).
fn hidden_or_system(meta: &std::fs::Metadata) -> bool {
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
        .is_some_and(|d| europenny_facts::parse_iso_date(d).is_some())
}

/// The date of a file's name prefix: the day it was modified, or today when
/// that time is implausible (before 2000, or more than a day ahead).
pub(crate) fn prefix_date(mtime: Option<SystemTime>, now: SystemTime) -> chrono::NaiveDate {
    let local = |t: SystemTime| chrono::DateTime::<chrono::Local>::from(t).date_naive();
    let floor = chrono::NaiveDate::from_ymd_opt(2000, 1, 1).unwrap_or_default();
    match mtime {
        Some(t) if now + Duration::from_secs(86_400) >= t && local(t) >= floor => local(t),
        _ => local(now),
    }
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

/// A file in the drop folder that passed the name and kind rules.
struct Candidate {
    /// Canonical: the checked drop folder joined with the name.
    path: PathBuf,
    name: String,
    placeholder: bool,
    len: u64,
    mtime: Option<SystemTime>,
}

/// The drop folder as the person configured it, for output.
struct DropDir<'a> {
    entry: &'a DropEntry,
    /// Canonical, checked.
    canon: PathBuf,
    /// Its identity when it was validated at the start of the run.
    id: Option<(u64, u128)>,
}

impl DropDir<'_> {
    /// Why nothing more may be deleted from it: its path no longer names
    /// the folder validated at the start (renamed, replaced, remounted).
    fn changed(&self) -> Option<String> {
        (self.id.is_none() || identity(&self.canon) != self.id).then(|| {
            format!(
                "the drop folder `{}` is no longer the folder that was checked at the start (its identity changed), so the pull stopped without deleting anything more",
                self.entry.label
            )
        })
    }

    fn show(&self, name: &str) -> String {
        shown(&self.entry.path.join(name))
    }

    /// `<label>:<name>`, for the run log.
    fn logged(&self, name: &str) -> String {
        format!("{}:{name}", self.entry.label)
    }
}

/// Regular files directly in the drop folder, with the skips. Subfolders are
/// never entered; links among the entries are reported.
fn scan(
    drop: &DropDir<'_>,
    opts: &PullOptions,
    max_bytes: u64,
    report: &mut PullReport,
) -> Vec<Candidate> {
    let mut files: Vec<(PathBuf, String)> = Vec::new();
    for n in names_in(&drop.canon) {
        let p = drop.canon.join(&n);
        let Ok(m) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if m.file_type().is_symlink() || is_link(&p) {
            report
                .skipped
                .push(skip(drop.show(&n), SkipReason::Link, None));
        } else if m.is_file() && n != DROP_MARKER {
            files.push((p, n));
        }
    }
    let now = SystemTime::now();
    let mut out = Vec::new();
    let mut placeholders = 0usize;
    for (p, name) in files {
        let Ok(m) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        let placeholder = is_placeholder(&m, &name);
        let reason = if let Some(r) = name_skip(&name) {
            Some(r)
        } else if hidden_or_system(&m) {
            Some(SkipReason::Hidden)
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
            report.skipped.push(skip(drop.show(&name), r, None));
            continue;
        }
        if placeholder {
            if placeholders >= opts.max_placeholders {
                report.placeholders_left += 1;
                report
                    .skipped
                    .push(skip(drop.show(&name), SkipReason::PlaceholderLater, None));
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
    checkpoint("pull-recheck");
    out.retain(|c| {
        let same = std::fs::symlink_metadata(&c.path).is_ok_and(|m| {
            m.is_file() && (c.placeholder || (m.len() == c.len && modified(&m) == c.mtime))
        });
        if !same {
            report
                .skipped
                .push(skip(drop.show(&c.name), SkipReason::Changing, None));
        }
        same
    });
    out
}

fn skip(path: String, reason: SkipReason, detail: Option<String>) -> PullSkip {
    PullSkip {
        path,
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
        if is_link(&p) || crate::safety::is_own_folder_name(&n) {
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

/// Refuse unless the inbox is europenny's own.
fn settled_inbox(cfg: &IntakeConfig) -> Result<(), IntakeError> {
    cfg.inbox_problem()
        .map_or(Ok(()), |why| Err(IntakeError::Refused(vec![why])))
}

/// Create the inbox when missing; it must be a real folder.
fn ensure_inbox(cfg: &IntakeConfig) -> Result<PathBuf, IntakeError> {
    settled_inbox(cfg)?;
    let inbox = cfg.inbox_path();
    if is_link(&inbox) {
        return Err(IntakeError::Refused(vec![format!(
            "the inbox {} is a link; europenny writes only into real folders",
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

/// A file of a drop folder held open so that no other program can write to
/// it, with the identities it had when opened.
struct Guard {
    file: std::fs::File,
    /// The handle's identity (64-bit file index on Windows).
    held: (u64, u64),
    /// The name's full identity (128-bit file id where there is one), taken
    /// right after opening.
    full: Option<(u64, u128)>,
}

impl Guard {
    /// True when `p` still names the file this guard holds: by the handle's
    /// identity and, where it was read, by the full 128-bit identity.
    fn named_by(&self, p: &Path) -> bool {
        handle_identity(p) == Some(self.held) && (self.full.is_none() || identity(p) == self.full)
    }
}

/// Open a file of a drop folder for reading so that no other program can
/// write to it while it is open. On Windows others may still read it (and
/// delete or rename it, which [`Guard::named_by`] notices); a link is
/// opened as itself, never followed. Elsewhere it is a plain read.
fn open_guarded(p: &Path) -> std::io::Result<Guard> {
    let mut o = OpenOptions::new();
    o.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ | FILE_SHARE_DELETE; FILE_FLAG_OPEN_REPARSE_POINT.
        o.share_mode(0x1 | 0x4).custom_flags(0x0020_0000);
    }
    let file = o.open(p)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    let held = identity_of_file(&file)
        .ok_or_else(|| std::io::Error::other("its identity cannot be read"))?;
    let full = identity(p);
    let g = Guard { file, held, full };
    if !g.named_by(p) {
        return Err(std::io::Error::other(
            "its name named another file meanwhile",
        ));
    }
    Ok(g)
}

/// Another program has the file open for writing (a sharing violation).
fn in_use(e: &std::io::Error) -> bool {
    matches!(e.raw_os_error(), Some(32 | 33))
}

/// Copy from the guarded `from` to the new file `to`, hashing; hash and size.
fn copy_hashed(mut from: &std::fs::File, to: &Path) -> std::io::Result<(String, u64)> {
    fault("pull-copy")?;
    let mut dst = OpenOptions::new().write(true).create_new(true).open(to)?;
    let r = europenny_facts::sha256_copy(&mut from, &mut dst)?;
    dst.sync_all()?;
    Ok(r)
}

/// Delete the source that `guard` holds, after checking that its name
/// still names that very file (volume and file index) with the size and
/// modified time that were copied. On Windows nobody could write to it
/// while the guard was open; elsewhere its content is hashed again. Any
/// difference keeps the source.
fn remove_guarded(
    guard: Guard,
    p: &Path,
    size: u64,
    mtime: Option<SystemTime>,
    sha: &str,
) -> Result<(), String> {
    fault("pull-remove-source").map_err(|e| e.to_string())?;
    if !guard.named_by(p) {
        return Err("its name now names another file".into());
    }
    let gm = guard.file.metadata().map_err(|e| e.to_string())?;
    let pm = std::fs::symlink_metadata(p).map_err(|e| e.to_string())?;
    if !pm.is_file()
        || gm.len() != size
        || pm.len() != size
        || modified(&gm) != mtime
        || modified(&pm) != mtime
    {
        return Err("it changed after it was copied".into());
    }
    #[cfg(not(windows))]
    if europenny_facts::sha256_file(p).ok().as_deref() != Some(sha) {
        return Err("it changed after it was copied".into());
    }
    let _ = sha;
    std::fs::remove_file(p).map_err(|e| e.to_string())?;
    drop(guard);
    Ok(())
}

/// Hash the source through a guard and delete it when it has `sha`.
fn remove_source_verified(p: &Path, sha: &str) -> Result<(), String> {
    let g = open_guarded(p).map_err(|e| {
        if in_use(&e) {
            "another program has it open".to_string()
        } else {
            e.to_string()
        }
    })?;
    let (h, len) = europenny_facts::sha256_copy(&mut &g.file, &mut std::io::sink())
        .map_err(|e| e.to_string())?;
    if !h.eq_ignore_ascii_case(sha) {
        return Err("its content differs from the copy".into());
    }
    let mtime = g.file.metadata().ok().as_ref().and_then(modified);
    remove_guarded(g, p, len, mtime, sha)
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

/// Why a duplicate stayed where it was.
#[derive(Debug, Clone, PartialEq, Eq)]
enum DupLeft {
    /// It is not (or no longer provably) the file that was planned: changed
    /// since, open in another program, or its name names another file. The
    /// next pull looks at it again, as a new document if it is one.
    Changed(String),
    /// Moving it failed; it is unchanged where it was.
    Failed(String),
}

/// Move a duplicate into `<drop>/_europenny-duplicates/`, never over a file,
/// under the same guard as a normal move: the file is opened so nobody can
/// write to it, hashed through that handle, and moved only when it still
/// has `sha`, the hash it was planned with, and its name still names the
/// opened file. The new name inside that folder.
fn move_duplicate(drop: &Path, c: &Candidate, sha: &str) -> Result<String, DupLeft> {
    let p = &c.path;
    let changed = |why: &str| DupLeft::Changed(format!("{why}; left for the next pull"));
    let guard = open_guarded(p).map_err(|e| {
        if in_use(&e) {
            changed("another program has it open")
        } else {
            DupLeft::Failed(format!("cannot open: {e}"))
        }
    })?;
    let (h, _) = europenny_facts::sha256_copy(&mut &guard.file, &mut std::io::sink())
        .map_err(|e| DupLeft::Failed(format!("cannot read: {e}")))?;
    if !h.eq_ignore_ascii_case(sha) {
        return Err(changed(
            "it changed after the pull planned it, so it is no longer the duplicate it was",
        ));
    }
    if !guard.named_by(p) {
        return Err(changed("its name now names another file"));
    }
    checkpoint("pull-dup-checked");
    let dir = drop.join(DUPLICATES_DIR);
    if is_link(&dir) {
        return Err(DupLeft::Failed(format!("{DUPLICATES_DIR} is a link")));
    }
    if !dir.exists() {
        std::fs::create_dir(&dir).map_err(|e| DupLeft::Failed(format!("{DUPLICATES_DIR}: {e}")))?;
    }
    let (stem, ext) = match c.name.rfind('.') {
        Some(i) if i > 0 => (c.name[..i].to_string(), c.name[i..].to_string()),
        _ => (c.name.clone(), String::new()),
    };
    let failed = |e: std::io::Error| DupLeft::Failed(format!("{}: {e}", c.name));
    for n in 1..1000 {
        let new = if n == 1 {
            c.name.clone()
        } else {
            format!("{stem}-{n}{ext}")
        };
        let cand = dir.join(&new);
        if std::fs::symlink_metadata(&cand).is_ok() {
            continue;
        }
        match std::fs::hard_link(p, &cand) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => {
                // No hard links here: reserve the name, then replace only
                // that reserved empty file.
                match OpenOptions::new().write(true).create_new(true).open(&cand) {
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(failed(e)),
                }
                if !guard.named_by(p) {
                    let _ = std::fs::remove_file(&cand);
                    return Err(changed("its name now names another file"));
                }
                return match std::fs::rename(p, &cand) {
                    Ok(()) => Ok(new),
                    Err(e) => {
                        let _ = std::fs::remove_file(&cand);
                        Err(failed(e))
                    }
                };
            }
        }
        // Linked: the new name must name the file that was checked, and
        // (off Windows, where writers are not kept out) still hold it.
        let same = guard.named_by(&cand);
        #[cfg(not(windows))]
        let same = same && europenny_facts::sha256_file(&cand).ok().as_deref() == Some(sha);
        if !same || !guard.named_by(p) {
            let _ = std::fs::remove_file(&cand);
            return Err(changed("it changed while it was set aside"));
        }
        std::fs::remove_file(p).map_err(|e| {
            let _ = std::fs::remove_file(&cand);
            failed(e)
        })?;
        std::mem::drop(guard);
        return Ok(new);
    }
    Err(DupLeft::Failed(format!("no free name in {DUPLICATES_DIR}")))
}

/// A file the plan found to duplicate known content.
struct PlannedDup {
    c: Candidate,
    /// What it duplicates.
    of: String,
    /// Its hash when planned; it is moved aside only while it still has it.
    sha: String,
}

/// What a pull will do: the files to move with their manifest entries, and
/// the duplicates with what they duplicate.
struct Plan {
    moves: Vec<(Candidate, PullEntry)>,
    dups: Vec<PlannedDup>,
}

impl Plan {
    /// Files that would leave their place.
    fn count(&self, move_duplicates: bool) -> usize {
        self.moves.len() + if move_duplicates { self.dups.len() } else { 0 }
    }
}

/// Hashes of drop folder files by path, with the size and modified time
/// they were taken at.
type HashCache = HashMap<PathBuf, (u64, Option<SystemTime>, String)>;

fn plan_pull(
    cfg: &IntakeConfig,
    drop: &DropDir<'_>,
    opts: &PullOptions,
    base: &europenny_facts::FactBase,
    report: &mut PullReport,
    hashes: &mut HashCache,
) -> Plan {
    let inbox = cfg.inbox_path();
    let candidates = scan(drop, opts, cfg.max_original_bytes, report);
    // Known content: the inbox and every sheet's originals.
    let mut known: HashMap<String, String> = inbox_hashes(cfg);
    for s in base.sheets() {
        for o in &s.originals {
            known
                .entry(o.sha256.to_lowercase())
                .or_insert_with(|| format!("{} (original of {})", o.file, s.id));
        }
    }
    let now = SystemTime::now();
    let mut taken: HashSet<String> = HashSet::new();
    let mut plan = Plan {
        moves: Vec::new(),
        dups: Vec::new(),
    };
    let mut planned_hashes: HashMap<String, String> = HashMap::new();
    for c in candidates {
        // A hash from the plan before the lock is reused while size and
        // modified time are the same; the move and the duplicate guard
        // check every hash again through the guarded handle.
        let cached = hashes
            .get(&c.path)
            .filter(|(len, mtime, _)| *len == c.len && *mtime == c.mtime && c.mtime.is_some())
            .map(|(_, _, h)| h.clone());
        let sha = match cached.map_or_else(|| europenny_facts::sha256_file(&c.path), Ok) {
            Ok(h) => {
                hashes.insert(c.path.clone(), (c.len, c.mtime, h.clone()));
                h
            }
            Err(e) => {
                report.skipped.push(skip(
                    drop.show(&c.name),
                    if in_use(&e) {
                        SkipReason::Changing
                    } else {
                        SkipReason::Failed
                    },
                    Some(format!("cannot read: {e}")),
                ));
                continue;
            }
        };
        if let Some(of) = known.get(&sha).or_else(|| planned_hashes.get(&sha)) {
            plan.dups.push(PlannedDup {
                c,
                of: of.clone(),
                sha,
            });
            continue;
        }
        let Some(name) = target_name(&inbox, &c.name, prefix_date(c.mtime, now), &taken) else {
            report.skipped.push(skip(
                drop.show(&c.name),
                SkipReason::Failed,
                Some("no free name in the inbox".into()),
            ));
            continue;
        };
        taken.insert(name.to_lowercase());
        let target = format!("{}/{name}", cfg.inbox_dir);
        planned_hashes.insert(sha.clone(), target.clone());
        // The manifest names the source as found (absolute, canonical).
        let source = c.path.to_string_lossy().into_owned();
        let size = c.len;
        plan.moves.push((
            c,
            PullEntry {
                source,
                target,
                sha256: sha,
                size,
            },
        ));
    }
    plan
}

/// Fill the lists of a dry run or a held back pull from the plan.
fn fill_would(report: &mut PullReport, drop: &DropDir<'_>, plan: &Plan) {
    report.would_move = plan
        .moves
        .iter()
        .map(|(c, e)| PulledFile {
            from: drop.show(&c.name),
            to: e.target.clone(),
            sha256: e.sha256.clone(),
            size: e.size,
        })
        .collect();
    report.duplicates = plan
        .dups
        .iter()
        .map(|d| PulledDuplicate {
            from: drop.show(&d.c.name),
            duplicate_of: d.of.clone(),
            moved_to: None,
        })
        .collect();
}

/// The refusal when the plan moves more files than the limit.
fn over_limit(plan: &Plan, opts: &PullOptions, label: &str) -> Option<String> {
    let n = plan.count(opts.move_duplicates);
    (n > opts.max_files).then(|| {
        format!(
            "{n} files would be moved from `{label}`, more than the limit of {} per run, so {} moved; check the list with `europenny intake pull --dry-run`, then run `europenny intake pull --max-files {n}` or raise [intake] max_files in {}",
            opts.max_files,
            if opts.dry_run {
                "a pull would leave everything where it is: nothing would be"
            } else {
                "nothing was"
            },
            crate::drop::CONFIG_FILE
        )
    })
}

/// What a pull from a folder not set up yet would take (`drop-init`).
pub(crate) fn preview(
    cfg: &IntakeConfig,
    entry: &DropEntry,
    canon: &Path,
    max_placeholders: usize,
) -> Result<PullReport, IntakeError> {
    let drop = DropDir {
        entry,
        canon: canon.to_path_buf(),
        id: identity(canon),
    };
    let mut opts = PullOptions::new(&entry.path);
    opts.dry_run = true;
    opts.max_placeholders = max_placeholders;
    opts.recheck = Duration::ZERO;
    let mut report = PullReport {
        from: shown(&entry.path),
        label: entry.label.clone(),
        dry_run: true,
        ..PullReport::default()
    };
    let base = cfg.load_base()?;
    let plan = plan_pull(cfg, &drop, &opts, &base, &mut report, &mut HashCache::new());
    fill_would(&mut report, &drop, &plan);
    report.held_back = over_limit(&plan, &opts, &entry.label);
    Ok(report)
}

/// Pull new files from one drop folder into the inbox (or, with
/// `dry_run`, list what a pull would do and change nothing).
pub fn pull(cfg: &IntakeConfig, opts: &PullOptions) -> Result<PullReport, IntakeError> {
    let root = cfg.require_data()?;
    let conf = load_drop_config(root)?;
    let entry = conf.find(&opts.from)?;
    let canon = validate_drop(cfg, entry)?;
    settled_inbox(cfg)?;
    // The folder as validated now: every delete later checks it is still it.
    let id = identity(&canon);
    let mut report = PullReport {
        from: shown(&entry.path),
        label: entry.label.clone(),
        dry_run: opts.dry_run,
        keeps_duplicates: !opts.move_duplicates,
        ..PullReport::default()
    };
    report.warnings.extend(cfg.system_dirs.unset_warning());
    let first = DropDir { entry, canon, id };
    // Planned first without the lock: a dry run, and a pull over the file
    // limit, end here without creating the inbox or the lock files. The
    // second look for files still being written comes with the real plan.
    let mut hashes = HashCache::new();
    {
        let base = cfg.load_base()?;
        let mut probe = report.clone();
        let mut o = opts.clone();
        if !opts.dry_run {
            o.recheck = Duration::ZERO;
        }
        let plan = plan_pull(cfg, &first, &o, &base, &mut probe, &mut hashes);
        let held = over_limit(&plan, opts, &entry.label);
        if opts.dry_run || held.is_some() {
            fill_would(&mut probe, &first, &plan);
            probe.held_back = held;
            return Ok(probe);
        }
    }
    let lock = WriteLock::acquire(root, Some("pull")).map_err(IntakeError::from_lock)?;
    let base = cfg.load_base()?;
    lock.verify("recover")
        .map_err(|e| IntakeError::Refused(vec![e]))?;
    report.recovered = crate::recover::run(cfg, &base, true)?;
    report.warnings.extend(crate::recover::journal_report(
        &lock,
        cfg,
        &report.recovered,
    ));
    // Checked again under the lock: the marker may have gone meanwhile, and
    // the folder must still be the one validated at the start.
    let drop = DropDir {
        entry,
        canon: validate_drop(cfg, entry)?,
        id,
    };
    if id.is_none() || identity(&drop.canon) != id {
        return Err(IntakeError::Refused(vec![format!(
            "the drop folder `{}` is not the folder that was checked at the start of the pull (its identity changed); nothing was moved",
            entry.label
        )]));
    }
    let base = cfg.load_base()?;
    let plan = plan_pull(cfg, &drop, opts, &base, &mut report, &mut hashes);
    if let Some(h) = over_limit(&plan, opts, &entry.label) {
        fill_would(&mut report, &drop, &plan);
        report.held_back = Some(h);
        return Ok(report);
    }
    let inbox = ensure_inbox(cfg)?;

    let mut journal = JournalEntry::new("pull", "ok");
    // Set when the drop folder stops being the one validated at the start:
    // from then on nothing more is deleted or moved out of it.
    let mut stopped: Option<String> = None;
    if !plan.moves.is_empty() {
        let staging = inbox.join(format!(
            "{PULL_PREFIX}{}-{}",
            chrono::Utc::now().format("%Y%m%dT%H%M%S%6f"),
            std::process::id()
        ));
        std::fs::create_dir(&staging).map_err(io_err(&staging))?;
        let manifest = PullManifest {
            version: MANIFEST_VERSION,
            kind: "pull".into(),
            entries: plan.moves.iter().map(|(_, e)| e.clone()).collect(),
        };
        let text = serde_json::to_string_pretty(&manifest).map_err(|e| {
            IntakeError::Refused(vec![format!("the pull manifest could not be made: {e}")])
        })?;
        write_new(&staging.join(MANIFEST), text.as_bytes())
            .map_err(io_err(&staging.join(MANIFEST)))?;
        checkpoint("pull-planned");
        for (i, (c, e)) in plan.moves.iter().enumerate() {
            if stopped.is_none() {
                stopped = drop.changed();
            }
            if stopped.is_some() {
                report.skipped.push(skip(
                    drop.show(&c.name),
                    SkipReason::Failed,
                    Some("not moved: the pull stopped".into()),
                ));
                continue;
            }
            match move_one(cfg, &lock, &staging, i + 1, c, e, &drop) {
                Ok(warning) => {
                    journal = journal.path(
                        format!("{} -> {}", drop.logged(&c.name), e.target),
                        &e.sha256,
                    );
                    report.moved.push(PulledFile {
                        from: drop.show(&c.name),
                        to: e.target.clone(),
                        sha256: e.sha256.clone(),
                        size: e.size,
                    });
                    if let Some(w) = warning {
                        report.warnings.push(w);
                    }
                }
                Err((reason, detail)) => {
                    report
                        .skipped
                        .push(skip(drop.show(&c.name), reason, Some(detail)));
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
                "{} keeps {} after the pull; europenny intake recover settles it",
                rel(cfg, &staging),
                leftover.join(", ")
            ));
        }
    }
    // Duplicates last: what they duplicate is now in place.
    checkpoint("pull-dups");
    if stopped.is_none() && !plan.dups.is_empty() && opts.move_duplicates {
        stopped = drop.changed();
    }
    for PlannedDup { c, of, sha } in &plan.dups {
        let moved_to = if opts.move_duplicates && stopped.is_none() {
            match move_duplicate(&drop.canon, c, sha) {
                Ok(t) => Some(format!("{DUPLICATES_DIR}/{t}")),
                Err(DupLeft::Changed(why)) => {
                    // Not the duplicate it was planned as: not listed as one.
                    report
                        .skipped
                        .push(skip(drop.show(&c.name), SkipReason::Changing, Some(why)));
                    continue;
                }
                Err(DupLeft::Failed(e)) => {
                    report.warnings.push(format!(
                        "the duplicate {} was not moved: {e}",
                        drop.show(&c.name)
                    ));
                    None
                }
            }
        } else {
            None
        };
        if let Some(t) = &moved_to {
            journal = journal.path(
                format!("{} -> {}", drop.logged(&c.name), drop.logged(t)),
                "",
            );
        }
        report.duplicates.push(PulledDuplicate {
            from: drop.show(&c.name),
            duplicate_of: of.clone(),
            moved_to: moved_to.map(|t| drop.show(&t)),
        });
    }
    report.warnings.extend(stopped);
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
            "from `{}`: {} moved, {} duplicates, skipped: {}",
            report.label,
            report.moved.len(),
            report.duplicates.len(),
            if counts.is_empty() {
                "none".to_string()
            } else {
                counts.join(", ")
            }
        ));
        report
            .warnings
            .extend(crate::journal::note(&lock, root, &journal));
    }
    Ok(report)
}

/// Open the source so that nobody can write to it, copy, check, link,
/// check, remove the source (only when it is unchanged), unstage. An error
/// leaves the source in place and removes what this file left in staging.
fn move_one(
    cfg: &IntakeConfig,
    lock: &WriteLock,
    staging: &Path,
    n: usize,
    c: &Candidate,
    e: &PullEntry,
    drop: &DropDir<'_>,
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
    let guard = open_guarded(&c.path).map_err(|err| {
        if in_use(&err) {
            failed(
                SkipReason::Changing,
                "another program has it open; left for the next run".into(),
            )
        } else {
            failed(SkipReason::Failed, format!("cannot open: {err}"))
        }
    })?;
    let (sha, _) = copy_hashed(&guard.file, &part)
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
            e.target, c.name
        )));
    }
    checkpoint("pull-before-remove");
    let removed = match drop.changed() {
        Some(why) => Err(why),
        None => remove_guarded(guard, &c.path, c.len, c.mtime, &e.sha256),
    };
    let warning = match removed {
        Ok(()) => None,
        Err(why) => Some(format!(
            "{} is in the inbox as {}, but the source was kept: {why}; the next pull takes it again if it changed, or sets it aside as a duplicate",
            c.name, e.target
        )),
    };
    checkpoint("pull-source-removed");
    if staged.exists() {
        let _ = std::fs::remove_file(&staged);
    }
    checkpoint("pull-unstaged");
    Ok(warning)
}

/// A pull of the configured drop folders.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PullRun<'a> {
    /// One drop folder (it must be set up), or all of them.
    pub from: Option<&'a Path>,
    pub move_duplicates: bool,
    pub dry_run: bool,
    /// The most files moved in this run; `None`: `[intake] max_files` (50
    /// unless configured). Only the command line sets it.
    pub max_files: Option<usize>,
}

/// Pull from every set up drop folder (or the one named), under the
/// configured placeholder limit and one file limit for the whole run.
pub fn pull_configured(
    cfg: &IntakeConfig,
    run: &PullRun<'_>,
) -> Result<Vec<PullReport>, IntakeError> {
    cfg.require_data()?;
    let conf = load_drop_config(&cfg.data_dir)?;
    let entries: Vec<DropEntry> = match run.from {
        Some(f) => vec![conf.find(f)?.clone()],
        None if conf.drops.is_empty() => {
            return Err(IntakeError::Refused(vec![
                "no drop folder is set up; set one up with `europenny intake drop-init <folder> --data <dir>`".into(),
            ]));
        }
        None => conf.drops.clone(),
    };
    let mut placeholders = conf.max_placeholders;
    let mut files = run.max_files.unwrap_or(conf.max_files);
    let mut out = Vec::new();
    for e in entries {
        let mut o = PullOptions::new(&e.path);
        o.move_duplicates = run.move_duplicates;
        o.dry_run = run.dry_run;
        o.max_placeholders = placeholders;
        o.max_files = files;
        let r = pull(cfg, &o)?;
        placeholders = placeholders.saturating_sub(r.placeholders_taken);
        let used = if r.dry_run {
            r.would_move.len()
                + if r.keeps_duplicates {
                    0
                } else {
                    r.duplicates.len()
                }
        } else {
            r.moved.len() + r.duplicates.iter().filter(|d| d.moved_to.is_some()).count()
        };
        files = files.saturating_sub(used);
        out.push(r);
    }
    Ok(out)
}

// ------------------------------------------------------------- recovery

/// The drop folders whose marker matches the configuration, canonical; a
/// source is deleted by recovery only directly inside one of them.
/// Each with its identity as validated now; a delete later checks that the
/// folder still has it.
fn checked_drops(cfg: &IntakeConfig) -> Vec<(PathBuf, (u64, u128))> {
    load_drop_config(&cfg.data_dir)
        .map(|c| {
            c.drops
                .iter()
                .filter_map(|d| validate_drop(cfg, d).ok())
                .filter_map(|p| identity(&p).map(|id| (p, id)))
                .collect()
        })
        .unwrap_or_default()
}

/// Why recovery may not delete from the drop folder holding `real` now:
/// that folder or the source's parent no longer has the identity it was
/// validated with.
fn drop_changed(real: &Path, drops: &[(PathBuf, (u64, u128))]) -> Option<String> {
    let pid = real.parent().and_then(identity);
    let still = drops
        .iter()
        .any(|(d, id)| Some(*id) == pid && identity(d) == Some(*id));
    (!still).then(|| {
        "its drop folder is no longer the folder recovery checked (its identity changed); nothing was deleted".to_string()
    })
}

/// Why a manifest's name for a file is not the name a pull writes: the
/// file's real name on disk (from its canonical path) differs from it, as
/// for a case variant, a trailing dot or space, or a short 8.3 alias. A
/// pull names the source by the real name it read from the folder, so any
/// other spelling is refused. A decision on the two names only.
pub(crate) fn spelling_refusal(given: &Path, real: &Path) -> Option<String> {
    let (g, r) = (given.file_name(), real.file_name());
    (g != r).then(|| {
        format!(
            "named by another spelling (`{}`; its real name is `{}`), which a pull never writes",
            one(&g.map(|n| n.to_string_lossy()).unwrap_or_default()),
            one(&r.map(|n| n.to_string_lossy()).unwrap_or_default())
        )
    })
}

/// True when `dir` lists an entry named exactly `name`, byte for byte.
fn listed_as_is(dir: &Path, name: &std::ffi::OsStr) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut it| it.any(|e| e.is_ok_and(|e| e.file_name() == name)))
}

/// The rules a pull applies to a file of a drop folder, on its real name
/// and metadata: why a pull would not take it.
fn take_refusal(name: &str, meta: &std::fs::Metadata) -> Option<String> {
    if let Some(r) = name_skip(name) {
        return Some(format!("a pull would not take it ({})", r.as_str()));
    }
    if !meta.is_file() {
        return Some("not a regular file".into());
    }
    hidden_or_system(meta)
        .then(|| format!("a pull would not take it ({})", SkipReason::Hidden.as_str()))
}

/// The real path of a manifest's `source`, when recovery may delete it, or
/// why not. The source is first resolved to its real on-disk name (the
/// canonical path), and every rule is applied to that: it must be named
/// by its real name, be a regular file directly in a drop folder whose
/// marker matches the configuration (by file identity, so no spelling can
/// pass for another folder), and one that a pull would take: no hidden,
/// temporary or unsupported file, no link, not the marker, nothing in a
/// subfolder.
fn checked_source(source: &Path, drops: &[(PathBuf, (u64, u128))]) -> Result<PathBuf, String> {
    let plain = source.is_absolute()
        && !source.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        });
    let (Some(_), Some(parent), true) = (source.file_name(), source.parent(), plain) else {
        return Err("not a plain absolute path".into());
    };
    // Never opened: a network or device path (the manifest names the
    // canonical local path, `\\?\C:\...` on Windows).
    if crate::drop::is_remote_text(&source.to_string_lossy()) {
        return Err("a network or device path".into());
    }
    if is_link(parent) || is_link(source) {
        return Err("a link".into());
    }
    let real = std::fs::canonicalize(source).map_err(|e| e.to_string())?;
    if let Some(why) = spelling_refusal(source, &real) {
        return Err(why);
    }
    let (Some(name), Some(real_parent)) = (real.file_name(), real.parent()) else {
        return Err("not a plain absolute path".into());
    };
    // Where the canonical path keeps the spelling it was given (a volume
    // that ignores case, off Windows), the folder's listing tells.
    if !listed_as_is(real_parent, name) {
        return Err(format!(
            "named by another spelling (`{}`), which a pull never writes",
            one(&name.to_string_lossy())
        ));
    }
    if is_link(&real) || is_link(real_parent) {
        return Err("a link".into());
    }
    let pid = identity(real_parent);
    if pid.is_none() || !drops.iter().any(|(_, id)| Some(*id) == pid) {
        return Err("not directly in a drop folder whose marker matches the configuration".into());
    }
    let meta = std::fs::symlink_metadata(&real).map_err(|e| e.to_string())?;
    match take_refusal(&name.to_string_lossy(), &meta) {
        Some(why) => Err(why),
        None => Ok(real),
    }
}

/// Settle a pull's staging folder: each file is finished (its verified
/// inbox copy stays, the source goes) or rolled back (the source stays,
/// staged copies go). A copy is removed only while another copy with the
/// manifest's hash exists.
pub(crate) fn recover_pull(
    cfg: &IntakeConfig,
    known: &[IntakeConfig],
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
    let text = std::fs::read_to_string(&manifest_path).unwrap_or_default();
    let parsed = serde_json::from_str::<PullManifest>(&text).map_err(|e| e.to_string());
    if let Some(l) =
        crate::recover::newer_leftover(&shown_p, &text, "version", parsed.as_ref().err())
    {
        report.leftovers.push(l);
        return;
    }
    let manifest = parsed
        .ok()
        .filter(|m: &PullManifest| m.version == MANIFEST_VERSION && m.kind == "pull");
    let Some(mut manifest) = manifest else {
        needs_look(
            format!(
                "the pull manifest is not readable; contents: {}",
                listing(path)
            ),
            report,
        );
        return;
    };
    for e in &mut manifest.entries {
        e.target = crate::recover::respelled(cfg, known, &e.target);
    }
    let inbox = cfg.inbox_path();
    let drops = checked_drops(cfg);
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
                    "the pull manifest names an entry europenny would not write ({}); contents: {}",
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
        // A source is only looked at where recovery may delete it, and
        // only by its real name.
        let (real, refusal) = match checked_source(&source, &drops) {
            Ok(real) => (Some(real), None),
            Err(why) => (None, Some(why)),
        };
        let src_ok = real
            .as_deref()
            .is_some_and(|r| hash_of(r).map(|h| h.to_lowercase()) == want);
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
        let name = source
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if tgt_ok {
            // Finished: the inbox copy is verified.
            if let Some(why) = &refusal {
                notes.push(format!(
                    "{} stays ({why}); a pull there treats it as a duplicate",
                    one(&name)
                ));
            } else if src_ok
                && act
                && let Some(real) = &real
                && let Err(why) = {
                    checkpoint("recover-before-remove");
                    match drop_changed(real, &drops) {
                        Some(why) => Err(why),
                        None => remove_source_verified(real, &e.sha256),
                    }
                }
            {
                notes.push(format!("{} stays ({why})", one(&name)));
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
            } else {
                InboxPath::recorded(&e.target, &cfg.inbox_dir)
                    .and_then(|at| {
                        crate::safety::put_back(&inbox, &at, &staged).map(|now| (at, now))
                    })
                    .map(|(at, now)| {
                        if now != at {
                            notes.push(format!(
                                "{} is taken, so the file is {}",
                                e.target,
                                now.rel(&cfg.inbox_dir)
                            ));
                        }
                    })
            };
            match placed {
                Ok(()) => {
                    rm(&part, &mut kept);
                    finished += 1;
                }
                Err(err) => kept.push(format!("{} ({err})", rel(cfg, &staged))),
            }
        } else {
            // No verified copy anywhere europenny may look: keep whatever is there.
            kept.push(format!(
                "{}: no copy with sha256 {} found in the inbox or staging{}",
                one(&name),
                short(&e.sha256),
                refusal
                    .map(|w| format!("; the source is not looked at ({w})"))
                    .unwrap_or_else(|| ", nor in the drop folder".into())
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

/// True for a staging folder of europenny in the inbox: a write's or a pull's.
pub(crate) fn is_staging_name(name: &str) -> bool {
    name.starts_with(STAGING_PREFIX) || name.starts_with(PULL_PREFIX)
}

#[cfg(test)]
#[path = "pull_tests.rs"]
pub(crate) mod tests;
