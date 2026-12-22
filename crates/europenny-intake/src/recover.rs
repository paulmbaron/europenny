//! Repair or explain what an interrupted write left behind, so the next run
//! starts from a clean state without a person having to look.
//!
//! A write (see `write.rs`) first creates its staging folder
//! `<inbox>/.europenny-staging-<id>/` and writes a manifest into it
//! ([`MANIFEST`]): the id, each inbox source with its path and SHA-256, the
//! name it is staged under, its target and temporary file, and the sheet
//! with its temporary file and SHA-256. Only then does it move or create
//! anything. Recovery reads the manifest and touches only the paths it
//! lists, matched exactly; nothing is inferred from names.
//!
//! - **Sheet written** (it exists and is not an empty reservation): each
//!   staged file whose hash equals the manifest's and whose filed copy
//!   has that hash too is deleted ("already filed, safe to clear").
//! - **No sheet**: each staged file goes back to exactly the inbox path the
//!   manifest records, its folders at any depth made again when they are
//!   gone; where that path is taken or cannot be used, into the inbox under a
//!   free name. Never over a file. A listed target or temporary
//!   file is removed only when it is empty or when the source with the
//!   listed hash is back in the inbox, so it is never the only copy ("not
//!   filed, will be moved back").
//! - A source outside the data folder was copied, not staged: it is only
//!   read, to compare its hash, before a copy of it is removed.
//! - Anything else (a file in the staging folder the manifest does not
//!   list, a target with other content) is left
//!   untouched and reported ("needs a look"); so is a staging folder
//!   without a readable manifest, apart from one that is empty or holds only
//!   the manifest's own temporary file (the write stopped before it moved
//!   anything), which is removed.
//! - Hidden `.europenny-tmp` files and empty files in a sheets folder that no
//!   manifest names, and staging folders spelled differently or lying in an
//!   inbox subfolder, are reported and never touched.
//!
//! Recovery runs at the start of every write and as `europenny intake recover`
//! / the MCP tool `intake_recover`. With nothing to recover it changes nothing.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use europenny_facts::{FactBase, sha256_file};
use serde::{Deserialize, Serialize};

use crate::config::IntakeConfig;
use crate::error::IntakeError;
use crate::inbox::STAGING_PREFIX;
use crate::lock::WriteLock;
use crate::outside::{Place, is_absolute_text, locate};
use crate::safety::{
    InboxPath, check_id, check_vault, is_link, plain_segments, put_back, same_place, shown,
};

/// Suffix of the temporary file a write copies through.
pub(crate) const TMP_SUFFIX: &str = ".europenny-tmp";
/// The manifest's name inside a staging folder.
pub(crate) const MANIFEST: &str = "europenny-manifest.json";
/// The manifest format version.
const MANIFEST_VERSION: u32 = 1;
/// A manifest is read only up to this size; a larger one is "needs a look"
/// (20 originals make a few KB).
pub(crate) const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;

/// What a write is about to create, written into its staging folder before
/// it moves or creates anything. Paths are relative to the data folder with
/// forward slashes; `staged` is a file name inside the staging folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    pub europenny_manifest: u32,
    pub id: String,
    pub sheet: String,
    pub sheet_tmp: String,
    pub sheet_sha256: String,
    pub originals: Vec<ManifestOriginal>,
}

/// One original in a [`Manifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ManifestOriginal {
    pub source: String,
    /// The name inside the staging folder; empty with `outside`.
    pub staged: String,
    pub sha256: String,
    pub size: u64,
    pub target: String,
    pub tmp: String,
    /// The source is a file outside the data folder (`source` is its
    /// absolute path): it was copied, never staged. Recovery only reads it,
    /// to know that the copy is not the only one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub outside: bool,
}

impl Manifest {
    pub(crate) fn new(id: &str, sheet: &str, sheet_sha256: &str) -> Manifest {
        Manifest {
            europenny_manifest: MANIFEST_VERSION,
            id: id.to_string(),
            sheet: sheet.to_string(),
            sheet_tmp: tmp_of(sheet),
            sheet_sha256: sheet_sha256.to_string(),
            originals: Vec::new(),
        }
    }

    pub(crate) fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

/// The temporary file europenny writes `target` through: `.<name>.europenny-tmp`
/// in the same folder.
pub(crate) fn tmp_of(target: &str) -> String {
    match target.rsplit_once('/') {
        Some((dir, name)) => format!("{dir}/.{name}{TMP_SUFFIX}"),
        None => format!(".{target}{TMP_SUFFIX}"),
    }
}

/// What a leftover is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum LeftoverState {
    /// A staging folder whose files are all filed with the sheet.
    AlreadyFiled,
    /// A staging folder of a write without a sheet: its files go back to the inbox.
    NotFiled,
    /// Left untouched; `detail` says exactly what is there.
    NeedsLook,
    /// The staging folder of a write that is running now (the lock is
    /// held): not a leftover; only listings show it.
    WriteRunning,
    /// The staging folder of an interrupted pull: each file finished (in
    /// the inbox) or rolled back (in the drop folder).
    Pull,
}

impl LeftoverState {
    /// The state in words, as the inbox listing names it.
    pub fn as_str(self) -> &'static str {
        match self {
            LeftoverState::AlreadyFiled => "already filed, safe to clear",
            LeftoverState::NotFiled => "not filed, will be moved back",
            LeftoverState::NeedsLook => "needs a look",
            LeftoverState::WriteRunning => "a write is running",
            LeftoverState::Pull => "an interrupted pull, settled file by file",
        }
    }
}

/// One leftover of an interrupted write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Leftover {
    /// Path relative to the data folder, forward slashes.
    pub path: String,
    pub state: LeftoverState,
    /// What is there.
    pub detail: String,
    /// What recovery did, or would do.
    pub action: String,
    /// True when the action was carried out.
    pub done: bool,
}

/// What a recovery found and did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RecoveryReport {
    pub leftovers: Vec<Leftover>,
    /// Every file recovery removes (or would remove), absolute.
    #[serde(skip)]
    pub(crate) cleared: Vec<PathBuf>,
    /// A run log line that was not written; the recovery stands.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl RecoveryReport {
    /// True when there was nothing to recover.
    pub fn is_clean(&self) -> bool {
        self.leftovers.is_empty()
    }

    /// The leftovers that were left untouched and need a person.
    pub fn needs_look(&self) -> Vec<&Leftover> {
        self.leftovers
            .iter()
            .filter(|l| {
                l.state != LeftoverState::WriteRunning
                    && (l.state == LeftoverState::NeedsLook || !l.done)
            })
            .collect()
    }

    /// 0 when everything was repaired or nothing was there, 1 when something
    /// needs a look.
    pub fn exit_code(&self) -> i32 {
        i32::from(!self.needs_look().is_empty())
    }

    /// One line per leftover: path, state, what was done.
    pub fn render_text(&self) -> String {
        use std::fmt::Write as _;
        if self.is_clean() {
            return "nothing to recover: no leftovers of an interrupted write\n".to_string();
        }
        let mut s = String::new();
        for l in &self.leftovers {
            let _ = writeln!(
                s,
                "{}",
                europenny_facts::one_line(&format!(
                    "{}: {} ({}) - {}",
                    l.path,
                    l.state.as_str(),
                    l.detail,
                    l.action
                ))
            );
        }
        for w in &self.warnings {
            let _ = writeln!(s, "{}", europenny_facts::one_line(&format!("warning: {w}")));
        }
        s
    }

    /// Short lines for other answers (a write, the inbox listing).
    pub(crate) fn summary_lines(&self) -> Vec<String> {
        self.leftovers
            .iter()
            .map(|l| {
                europenny_facts::one_line(&format!(
                    "{}: {}; {}",
                    l.path,
                    l.state.as_str(),
                    l.action
                ))
            })
            .chain(
                self.warnings
                    .iter()
                    .map(|w| europenny_facts::one_line(&format!("warning: {w}"))),
            )
            .collect()
    }
}

/// Recover the data folder: repair what an interrupted write left behind
/// and report what needs a look. Takes the write lock, so it never touches
/// a write in progress.
pub fn recover(cfg: &IntakeConfig) -> Result<RecoveryReport, IntakeError> {
    cfg.require_data()?;
    let lock = WriteLock::acquire(&cfg.data_dir, None).map_err(IntakeError::from_lock)?;
    let base = cfg.load_base()?;
    lock.verify("recover")
        .map_err(|e| IntakeError::Refused(vec![e]))?;
    let mut report = run(cfg, &base, true)?;
    let w = journal_report(&lock, cfg, &report);
    report.warnings.extend(w);
    Ok(report)
}

/// One journal line for a recovery that found something (the caller holds
/// the lock): the leftovers' paths, what was done. A warning when the line
/// was not written.
pub(crate) fn journal_report(
    lock: &WriteLock,
    cfg: &IntakeConfig,
    report: &RecoveryReport,
) -> Option<String> {
    if report.is_clean() {
        return None;
    }
    let mut e = crate::journal::JournalEntry::new(
        "recover",
        if report.needs_look().is_empty() {
            "ok"
        } else {
            "needs_look"
        },
    );
    for l in &report.leftovers {
        e = e.path(l.path.clone(), String::new());
    }
    let actions: Vec<String> = report
        .leftovers
        .iter()
        .map(|l| format!("{}: {}", l.state.as_str(), l.action))
        .collect();
    e.hashes.clear();
    crate::journal::note(lock, &cfg.data_dir, &e.detail(actions.join("; ")))
}

/// The sheets folders of all vaults: real folders directly in the data
/// folder, not hidden, not the inbox.
fn sheets_dirs(cfg: &IntakeConfig) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(&cfg.data_dir) else {
        return out;
    };
    let mut entries: Vec<_> = rd.filter_map(Result::ok).collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with(['.', '_']) || name.eq_ignore_ascii_case(&cfg.inbox_dir) {
            continue;
        }
        let p = e.path();
        if is_link(&p) || !p.is_dir() {
            continue;
        }
        let s = p.join(cfg.facts.sheets_dir());
        if s.is_dir() && !is_link(&s) {
            out.push(s);
        }
    }
    out
}

/// Names of the entries directly in `dir`, sorted.
pub(crate) fn names_in(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

pub(crate) fn rel(cfg: &IntakeConfig, p: &Path) -> String {
    shown(p.strip_prefix(&cfg.data_dir).unwrap_or(p))
}

pub(crate) fn short(h: &str) -> &str {
    h.get(..12).unwrap_or(h)
}

/// A regular file (not a link), with its size.
pub(crate) fn file_len(p: &Path) -> Option<u64> {
    let m = std::fs::symlink_metadata(p).ok()?;
    (m.is_file() && !is_link(p)).then_some(m.len())
}

pub(crate) fn hash_of(p: &Path) -> Option<String> {
    file_len(p)?;
    sha256_file(p).ok()
}

pub(crate) fn is_sha(h: &str) -> bool {
    h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A manifest path as an absolute path, when it is a plain relative path
/// of exactly the expected shape.
fn resolve(cfg: &IntakeConfig, relp: &str) -> Option<(PathBuf, Vec<String>)> {
    let segs = plain_segments(relp).ok()?;
    if relp.contains('\\') {
        return None;
    }
    let abs = segs.iter().fold(cfg.data_dir.clone(), |p, s| p.join(s));
    Some((abs, segs))
}

/// The manifest's paths, checked to be exactly what a write of its id
/// creates; any other shape makes the manifest unusable.
struct Resolved {
    sheet: PathBuf,
    sheet_tmp: PathBuf,
    originals: Vec<ResolvedOriginal>,
}

struct ResolvedOriginal {
    /// `None` for a source outside the data folder.
    inbox: Option<InboxSource>,
    target: PathBuf,
    tmp: PathBuf,
}

struct InboxSource {
    source: InboxPath,
    staged: PathBuf,
}

fn validate(
    cfg: &IntakeConfig,
    m: &Manifest,
    folder_id: &str,
    staging: &Path,
) -> Result<Resolved, String> {
    if m.europenny_manifest != MANIFEST_VERSION {
        return Err(format!(
            "manifest version {} is not known",
            m.europenny_manifest
        ));
    }
    if m.id != folder_id {
        return Err(format!(
            "the manifest is for `{}`, the folder for `{folder_id}`",
            m.id
        ));
    }
    check_id(&m.id)?;
    let sheets = cfg.facts.sheets_dir();
    let in_sheets = |relp: &str, name: &str| -> Result<(PathBuf, String), String> {
        let (abs, segs) =
            resolve(cfg, relp).ok_or_else(|| format!("`{relp}` is not a plain path"))?;
        match segs.as_slice() {
            [v, s, n] if s == sheets && n == name => {
                check_vault(v, &cfg.inbox_dir)?;
                Ok((abs, v.clone()))
            }
            _ => Err(format!("`{relp}` is not {name} in a sheets folder")),
        }
    };
    let (sheet, vault) = in_sheets(&m.sheet, &format!("{}.md", m.id))?;
    if m.sheet_tmp != tmp_of(&m.sheet) {
        return Err(format!(
            "`{}` is not the sheet's temporary file",
            m.sheet_tmp
        ));
    }
    let (sheet_tmp, _) = in_sheets(&m.sheet_tmp, &format!(".{}.md{TMP_SUFFIX}", m.id))?;
    if !is_sha(&m.sheet_sha256) {
        return Err("the sheet's SHA-256 is malformed".into());
    }
    let mut originals = Vec::new();
    for (k, o) in m.originals.iter().enumerate() {
        let name = o.target.rsplit('/').next().unwrap_or_default();
        let rest = name.strip_prefix(m.id.as_str()).unwrap_or("/");
        let numbered = rest
            .strip_prefix('-')
            .map(|r| {
                let d = r.bytes().take_while(u8::is_ascii_digit).count();
                d > 0 && r[d..].starts_with('.')
            })
            .unwrap_or(false);
        if !(rest.starts_with('.') || numbered) || name.ends_with(".md") {
            return Err(format!(
                "`{}` is not an original's name for `{}`",
                o.target, m.id
            ));
        }
        let (target, v) = in_sheets(&o.target, name)?;
        if v != vault {
            return Err(format!("`{}` is in another vault than the sheet", o.target));
        }
        if o.tmp != tmp_of(&o.target) {
            return Err(format!(
                "`{}` is not the temporary file of `{}`",
                o.tmp, o.target
            ));
        }
        let (tmp, _) = in_sheets(&o.tmp, &format!(".{name}{TMP_SUFFIX}"))?;
        if !is_sha(&o.sha256) {
            return Err(format!("the SHA-256 of `{}` is malformed", o.source));
        }
        if o.outside {
            if !is_absolute_text(&o.source) || !o.staged.is_empty() {
                return Err(format!("`{}` is not a file outside the inbox", o.source));
            }
            originals.push(ResolvedOriginal {
                inbox: None,
                target,
                tmp,
            });
            continue;
        }
        // The rule the plan went by, at any depth.
        let source = InboxPath::recorded(&o.source, &cfg.inbox_dir)?;
        if o.staged != format!("{}-{}", k + 1, source.name()) {
            return Err(format!(
                "`{}` is not the staged name of `{}`",
                o.staged, o.source
            ));
        }
        originals.push(ResolvedOriginal {
            inbox: Some(InboxSource {
                source,
                staged: staging.join(&o.staged),
            }),
            target,
            tmp,
        });
    }
    Ok(Resolved {
        sheet,
        sheet_tmp,
        originals,
    })
}

/// A manifest's path in the inbox, spelled for the inbox `cfg` its staging
/// folder lies in: the manifest may name that folder in another case, or by
/// an earlier name the folder no longer has. Any other text stays as it is.
pub(crate) fn respelled(cfg: &IntakeConfig, known: &[IntakeConfig], text: &str) -> String {
    let Some((name, rest)) = text.split_once('/') else {
        return text.to_string();
    };
    if name == cfg.inbox_dir || check_vault(name, "").is_err() {
        return text.to_string();
    }
    let named = cfg.data_dir.join(name);
    let same = match std::fs::symlink_metadata(&named) {
        Ok(_) => !is_link(&named) && same_place(&named, &cfg.inbox_path()),
        Err(e) => {
            e.kind() == std::io::ErrorKind::NotFound && known.iter().any(|k| k.inbox_dir == name)
        }
    };
    if same {
        format!("{}/{rest}", cfg.inbox_dir)
    } else {
        text.to_string()
    }
}

/// Assess (`act` false) or recover (`act` true) every leftover. The caller
/// holds the write lock when acting.
pub(crate) fn run(
    cfg: &IntakeConfig,
    base: &FactBase,
    act: bool,
) -> Result<RecoveryReport, IntakeError> {
    run_with(cfg, base, act, false)
}

/// What a listing (`inbox`) shows: while another process holds the write
/// lock, the staging folders belong to that running write and are named
/// so, not called leftovers; temporary files are its own too.
pub(crate) fn run_for_listing(
    cfg: &IntakeConfig,
    base: &FactBase,
) -> Result<RecoveryReport, IntakeError> {
    let running = crate::lock::write_running(&cfg.data_dir);
    run_with(cfg, base, false, running)
}

fn run_with(
    cfg: &IntakeConfig,
    base: &FactBase,
    act: bool,
    running: bool,
) -> Result<RecoveryReport, IntakeError> {
    cfg.require_data()?;
    let mut report = RecoveryReport::default();
    // The inbox, and those of earlier names: a write cut off there is found
    // whatever the inbox is called now. One folder is looked at once.
    let known = cfg.everywhere();
    let mut inboxes: Vec<&IntakeConfig> = Vec::new();
    for c in &known {
        let p = c.inbox_path();
        if p.is_dir() && !is_link(&p) && !inboxes.iter().any(|o| same_place(&o.inbox_path(), &p)) {
            inboxes.push(c);
        }
    }
    if running {
        for name in inboxes.iter().flat_map(|c| {
            let p = c.inbox_path();
            names_in(&p).into_iter().map(move |n| p.join(n))
        }) {
            let last = name.file_name().map(|n| n.to_string_lossy().into_owned());
            if last.is_some_and(|n| crate::pull::is_staging_name(&n)) {
                report.leftovers.push(Leftover {
                    path: rel(cfg, &name),
                    state: LeftoverState::WriteRunning,
                    detail: "the staging folder of a write that is running now".into(),
                    action: "left alone: the running write or pull settles it itself; list the inbox again when it has ended"
                        .into(),
                    done: false,
                });
            }
        }
        return Ok(report);
    }
    // Every path some manifest names, so loose files are not reported twice.
    let mut named: HashSet<PathBuf> = HashSet::new();
    // Originals of loaded sheets, never removed by a rollback of another id.
    let sheet_files: HashSet<String> = base
        .sheets()
        .iter()
        .flat_map(|s| s.originals.iter().map(|o| o.file.to_lowercase()))
        .collect();
    for cfg in inboxes {
        let inbox = cfg.inbox_path();
        for name in names_in(&inbox) {
            let path = inbox.join(&name);
            let lower = name.to_ascii_lowercase();
            if let Some(id) = name.strip_prefix(STAGING_PREFIX) {
                staging(
                    cfg,
                    &known,
                    &path,
                    id,
                    act,
                    &sheet_files,
                    &mut report,
                    &mut named,
                );
            } else if name.starts_with(crate::pull::PULL_PREFIX) {
                crate::pull::recover_pull(cfg, &known, &path, act, &mut report);
            } else if lower.starts_with(STAGING_PREFIX) {
                odd_staging(
                    cfg,
                    &path,
                    "spelled differently from europenny's staging folders",
                    &mut report,
                );
            } else if path.is_dir() && !is_link(&path) {
                for sub in names_in(&path) {
                    if sub.to_ascii_lowercase().starts_with(STAGING_PREFIX) {
                        odd_staging(
                            cfg,
                            &path.join(&sub),
                            "in an inbox subfolder, where europenny never stages",
                            &mut report,
                        );
                    }
                }
            }
        }
    }
    loose(cfg, &named, &sheet_files, &mut report);
    Ok(report)
}

/// The entries of a folder for a report: name, size and short hash; at
/// most 20 named.
pub(crate) fn listing(path: &Path) -> String {
    let names = names_in(path);
    if names.is_empty() {
        return "empty".to_string();
    }
    let mut parts: Vec<String> = names
        .iter()
        .take(20)
        .map(|n| {
            let p = path.join(n);
            match file_len(&p) {
                Some(len) => format!(
                    "{n} ({len} bytes, sha256 {})",
                    hash_of(&p).as_deref().map(short).unwrap_or("unreadable")
                ),
                None => format!("{n} (not a plain file)"),
            }
        })
        .collect();
    if names.len() > 20 {
        parts.push(format!("... {} more", names.len() - 20));
    }
    parts.join(", ")
}

fn odd_staging(cfg: &IntakeConfig, path: &Path, why: &str, report: &mut RecoveryReport) {
    let what = if path.is_dir() && !is_link(path) {
        format!("{why}; contents: {}", listing(path))
    } else {
        format!("{why}; not a folder")
    };
    report.leftovers.push(Leftover {
        path: rel(cfg, path),
        state: LeftoverState::NeedsLook,
        detail: what,
        action: "left untouched: move its files back into the inbox, then delete it".into(),
        done: false,
    });
}

/// Remove `p` (when acting) and record it; an error goes into `kept`.
fn remove(
    cfg: &IntakeConfig,
    p: &Path,
    act: bool,
    report: &mut RecoveryReport,
    removed: &mut Vec<String>,
    kept: &mut Vec<String>,
) {
    report.cleared.push(p.to_path_buf());
    if act && let Err(e) = std::fs::remove_file(p) {
        kept.push(format!("{} (could not remove: {e})", rel(cfg, p)));
        return;
    }
    removed.push(rel(cfg, p));
}

/// What a newer version left in a JSON file that states its version under
/// `key`: a higher version than `known`, or what the parser's `error` says
/// ([`europenny_facts::is_newer_data`]). `None` when it is not a newer version's file. A pure
/// decision.
pub(crate) fn newer_json(text: &str, key: &str, known: u32, error: Option<&str>) -> Option<String> {
    let version = serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|v| v.get(key)?.as_u64())
        .filter(|v| *v > u64::from(known));
    match version {
        Some(v) => Some(format!("version {v}, this program knows {known}")),
        None => error
            .filter(|e| europenny_facts::is_newer_data(e))
            .map(str::to_string),
    }
}

/// The leftover of a write or pull that a newer version did not finish, when
/// the manifest `text` of the staging folder `path` is one of its: only
/// that version knows how to settle it, so nothing in it is touched.
pub(crate) fn newer_leftover(
    path: &str,
    text: &str,
    version_key: &str,
    error: Option<&String>,
) -> Option<Leftover> {
    let detail = newer_json(
        text,
        version_key,
        MANIFEST_VERSION,
        error.map(String::as_str),
    )?;
    Some(Leftover {
        path: path.to_string(),
        state: LeftoverState::NeedsLook,
        detail: europenny_facts::newer_version("the manifest", &detail),
        action: "left untouched, and to be left as it is: the newer europenny finishes it".into(),
        done: false,
    })
}

#[allow(clippy::too_many_arguments)]
fn staging(
    cfg: &IntakeConfig,
    known: &[IntakeConfig],
    path: &Path,
    id: &str,
    act: bool,
    sheet_files: &HashSet<String>,
    report: &mut RecoveryReport,
    named: &mut HashSet<PathBuf>,
) {
    let shown_p = rel(cfg, path);
    let needs_look = |detail: String, report: &mut RecoveryReport| {
        report.leftovers.push(Leftover {
            path: shown_p.clone(),
            state: LeftoverState::NeedsLook,
            detail,
            action: format!(
                "left untouched; a write of `{id}` is refused until a person has moved each file back into the inbox or deleted it, and removed the folder"
            ),
            done: false,
        });
    };
    if is_link(path) || !path.is_dir() {
        needs_look(
            "named like a staging folder but not a folder".into(),
            report,
        );
        return;
    }
    let entries = names_in(path);
    let manifest_tmp = format!(".{MANIFEST}{TMP_SUFFIX}");
    let manifest_path = path.join(MANIFEST);
    let manifest_len = file_len(&manifest_path);
    if manifest_len.is_some_and(|n| n > MAX_MANIFEST_BYTES) {
        needs_look(
            format!(
                "the manifest is larger than {} KB, more than any write makes; contents: {}",
                MAX_MANIFEST_BYTES / 1024,
                listing(path)
            ),
            report,
        );
        return;
    }
    let text = match manifest_len {
        Some(n) if n > 0 => std::fs::read_to_string(&manifest_path).ok(),
        _ => None,
    };
    let Some(text) = text else {
        // The write stopped before it moved anything: the folder is empty
        // or holds only the manifest's temporary file and its empty
        // reservation (files are moved only after the manifest is in place).
        let only_ours = entries
            .iter()
            .all(|n| *n == manifest_tmp || (n == MANIFEST && file_len(&manifest_path) == Some(0)))
            && entries.iter().all(|n| file_len(&path.join(n)).is_some());
        if only_ours {
            let mut done = true;
            if act {
                for n in &entries {
                    done &= std::fs::remove_file(path.join(n)).is_ok();
                }
                done &= std::fs::remove_dir(path).is_ok();
            }
            report.leftovers.push(Leftover {
                path: shown_p.clone(),
                state: LeftoverState::NotFiled,
                detail: "the write stopped before it moved anything".into(),
                action: match (act, done) {
                    (false, _) => "intake_recover removes the folder".into(),
                    (true, true) => "removed the folder".into(),
                    (true, false) => "NOT removed: the folder could not be deleted".into(),
                },
                done: act && done,
            });
        } else {
            needs_look(
                format!(
                    "no readable manifest ({MANIFEST}); contents: {}",
                    listing(path)
                ),
                report,
            );
        }
        return;
    };
    let parsed = serde_json::from_str::<Manifest>(&text).map_err(|e| e.to_string());
    if let Some(l) = newer_leftover(&shown_p, &text, "europenny_manifest", parsed.as_ref().err()) {
        report.leftovers.push(l);
        return;
    }
    let mut manifest = match parsed {
        Ok(m) => m,
        Err(e) => {
            needs_look(
                format!(
                    "the manifest cannot be read ({e}); contents: {}",
                    listing(path)
                ),
                report,
            );
            return;
        }
    };
    for o in manifest.originals.iter_mut().filter(|o| !o.outside) {
        o.source = respelled(cfg, known, &o.source);
    }
    // Its sheets folder may be called as before, too.
    let checked = known.iter().map(|k| {
        let c = cfg.clone().with_facts(k.facts.clone());
        validate(&c, &manifest, id, path)
    });
    let checked = checked.reduce(|a, b| if a.is_ok() { a } else { b.or(a) });
    let r = match checked.unwrap_or_else(|| validate(cfg, &manifest, id, path)) {
        Ok(r) => r,
        Err(e) => {
            needs_look(
                format!(
                    "the manifest is not usable: {e}; contents: {}",
                    listing(path)
                ),
                report,
            );
            return;
        }
    };
    named.insert(r.sheet.clone());
    named.insert(r.sheet_tmp.clone());
    for o in &r.originals {
        named.insert(o.target.clone());
        named.insert(o.tmp.clone());
    }
    // Files in the folder the manifest does not list stay where they are.
    let listed: HashSet<&str> = manifest
        .originals
        .iter()
        .map(|o| o.staged.as_str())
        .chain([MANIFEST, manifest_tmp.as_str()])
        .collect();
    let mut kept: Vec<String> = entries
        .iter()
        .filter(|n| !listed.contains(n.as_str()))
        .map(|n| format!("{n}: not listed in the manifest, not touched"))
        .collect();
    let mut removed: Vec<String> = Vec::new();
    let mut moved: Vec<String> = Vec::new();
    let empty_sha = europenny_facts::sha256_hex(b"");
    let sheet_len = file_len(&r.sheet);
    let filed = sheet_len.is_some_and(|l| l > 0 || manifest.sheet_sha256 == empty_sha);
    if filed {
        for (o, p) in manifest.originals.iter().zip(&r.originals) {
            // A source outside was never staged and is never touched.
            let Some(InboxSource { staged, .. }) = &p.inbox else {
                continue;
            };
            if file_len(staged).is_none() {
                continue;
            }
            let staged_hash = hash_of(staged);
            let target_hash = hash_of(&p.target);
            if staged_hash.as_deref() == Some(o.sha256.as_str())
                && target_hash.as_deref() == Some(o.sha256.as_str())
            {
                remove(cfg, staged, act, report, &mut removed, &mut kept);
            } else {
                kept.push(format!(
                    "{} (sha256 {}): its filed copy {} is {}; not touched",
                    o.staged,
                    staged_hash.as_deref().map(short).unwrap_or("unreadable"),
                    o.target,
                    if target_hash.is_some() {
                        "different"
                    } else {
                        "missing"
                    }
                ));
            }
            // A temporary file left next to a filed copy.
            if file_len(&p.tmp).is_some() {
                let h = hash_of(&p.tmp);
                if file_len(&p.tmp) == Some(0) || h.as_deref() == Some(o.sha256.as_str()) {
                    remove(cfg, &p.tmp, act, report, &mut removed, &mut kept);
                } else {
                    kept.push(format!("{}: other content, not touched", o.tmp));
                }
            }
        }
        sheet_tmp(cfg, &manifest, &r, act, report, &mut removed, &mut kept);
    } else {
        let inbox = cfg.inbox_path();
        for (o, p) in manifest.originals.iter().zip(&r.originals) {
            // The source with the listed hash is in its place after this step.
            let mut source_safe = match &p.inbox {
                Some(i) if i.source.linked(&inbox) => None,
                Some(i) => hash_of(&i.source.abs(&inbox)),
                // Opened only where a write would open it today.
                None => match locate(cfg, &o.source) {
                    Ok(Place::Outside(s)) => hash_of(&s),
                    _ => None,
                },
            }
            .as_deref()
                == Some(o.sha256.as_str());
            if let Some(InboxSource { source, staged }) = &p.inbox
                && file_len(staged).is_some()
            {
                let same = hash_of(staged).as_deref() == Some(o.sha256.as_str());
                if source_safe && same {
                    // The same file is in its place again.
                    remove(cfg, staged, act, report, &mut removed, &mut kept);
                } else {
                    let back = if act {
                        put_back(&inbox, source, staged)
                    } else {
                        Ok(source.clone())
                    };
                    match back {
                        Ok(now) => {
                            moved.push(if now == *source {
                                o.source.clone()
                            } else {
                                format!(
                                    "{} ({} is taken or cannot be used)",
                                    now.rel(&cfg.inbox_dir),
                                    o.source
                                )
                            });
                            source_safe |= same;
                        }
                        Err(e) => kept.push(format!("{}: could not move it back ({e})", o.staged)),
                    }
                }
            }
            for (t, what) in [(&p.target, &o.target), (&p.tmp, &o.tmp)] {
                let Some(len) = file_len(t) else {
                    if std::fs::symlink_metadata(t).is_ok() {
                        kept.push(format!("{what}: not a plain file, not touched"));
                    }
                    continue;
                };
                if sheet_files.contains(&what.to_lowercase()) {
                    kept.push(format!("{what}: an original of a filed sheet; not touched"));
                    continue;
                }
                let reservation = len == 0 && o.sha256 != empty_sha;
                // A copy or a partial copy, never the only one.
                let copy = source_safe
                    && (t == &p.tmp || hash_of(t).as_deref() == Some(o.sha256.as_str()));
                if reservation || copy {
                    remove(cfg, t, act, report, &mut removed, &mut kept);
                } else {
                    kept.push(format!(
                        "{what} ({len} bytes): not a copy of a source that is safe in {}; not touched",
                        if o.outside { "its place" } else { "the inbox" }
                    ));
                }
            }
        }
        // The sheet's empty reservation and its temporary file.
        if sheet_len == Some(0) {
            remove(cfg, &r.sheet, act, report, &mut removed, &mut kept);
        }
        sheet_tmp(cfg, &manifest, &r, act, report, &mut removed, &mut kept);
    }
    // The manifest and the folder go last, only when nothing is left.
    let mut done = act && kept.is_empty();
    if act && kept.is_empty() {
        for n in [MANIFEST, manifest_tmp.as_str()] {
            let p = path.join(n);
            if file_len(&p).is_some() && std::fs::remove_file(&p).is_err() {
                done = false;
            }
        }
        if done && std::fs::remove_dir(path).is_err() {
            done = false;
            kept.push("the folder could not be removed".into());
        }
    }
    let verb = |did: &str, will: &str| {
        if act {
            did.to_string()
        } else {
            will.to_string()
        }
    };
    let mut action: Vec<String> = Vec::new();
    if !moved.is_empty() {
        action.push(format!(
            "{} {}",
            verb("moved back to", "intake_recover moves back to"),
            moved.join(", ")
        ));
    }
    if !removed.is_empty() {
        action.push(format!(
            "{} {}",
            verb("removed", "removes"),
            removed.join(", ")
        ));
    }
    if kept.is_empty() {
        action.push(verb("removed the staging folder", "and the staging folder"));
    }
    let detail = format!(
        "{} of `{id}`; {} original(s) in the manifest",
        if filed { "sheet written" } else { "no sheet" },
        manifest.originals.len()
    );
    report.leftovers.push(Leftover {
        path: shown_p.clone(),
        state: match (kept.is_empty(), filed) {
            (false, _) => LeftoverState::NeedsLook,
            (true, true) => LeftoverState::AlreadyFiled,
            (true, false) => LeftoverState::NotFiled,
        },
        detail: if kept.is_empty() {
            detail
        } else {
            format!("{detail}; left untouched: {}", kept.join("; "))
        },
        action: if kept.is_empty() {
            action.join("; ")
        } else {
            let did = if action.is_empty() {
                String::new()
            } else {
                format!("{}; ", action.join("; "))
            };
            format!(
                "{did}the rest needs a person; a write of `{id}` is refused until the folder is gone - move or delete what is listed, then run intake_recover again"
            )
        },
        done: done && kept.is_empty(),
    });
}

/// The sheet's temporary file: removed when empty or equal to the sheet
/// text the manifest names.
fn sheet_tmp(
    cfg: &IntakeConfig,
    m: &Manifest,
    r: &Resolved,
    act: bool,
    report: &mut RecoveryReport,
    removed: &mut Vec<String>,
    kept: &mut Vec<String>,
) {
    let Some(len) = file_len(&r.sheet_tmp) else {
        return;
    };
    if len == 0 || hash_of(&r.sheet_tmp).as_deref() == Some(m.sheet_sha256.as_str()) {
        remove(cfg, &r.sheet_tmp, act, report, removed, kept);
    } else {
        kept.push(format!("{}: other content, not touched", m.sheet_tmp));
    }
}

/// Hidden temporary files and empty files in the sheets folders that no
/// manifest names: reported, never touched.
fn loose(
    cfg: &IntakeConfig,
    named: &HashSet<PathBuf>,
    sheet_files: &HashSet<String>,
    report: &mut RecoveryReport,
) {
    // They may belong to a write only a newer version can read.
    let newer = report
        .leftovers
        .iter()
        .any(|l| l.detail.contains(europenny_facts::NEWER_VERSION));
    for d in sheets_dirs(cfg) {
        for n in names_in(&d) {
            let p = d.join(&n);
            if named.contains(&p) {
                continue;
            }
            let Some(len) = file_len(&p) else {
                continue;
            };
            let tmp = n.starts_with('.') && n.ends_with(TMP_SUFFIX);
            if !tmp && len != 0 {
                continue;
            }
            // An empty original that a loaded sheet lists is filed, not left over.
            if !tmp && sheet_files.contains(&rel(cfg, &p).to_lowercase()) {
                continue;
            }
            report.leftovers.push(Leftover {
                path: rel(cfg, &p),
                state: LeftoverState::NeedsLook,
                detail: if tmp {
                    format!(
                        "a temporary file no write's manifest names, {len} bytes, sha256 {}",
                        hash_of(&p).as_deref().map(short).unwrap_or("unreadable")
                    )
                } else {
                    "an empty file no write's manifest names".into()
                },
                action: if newer {
                    "not touched: it may belong to the unfinished write of the newer europenny; leave it until that one is settled"
                } else {
                    "not touched: europenny removes only what a manifest says it created; open it, keep what is a document, delete the rest"
                }
                .into(),
                done: false,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{data_copy, draft, tree_digest};
    use crate::write::{WriteRequest, faults, write_sheet};
    use std::panic::{AssertUnwindSafe, catch_unwind};

    const ID: &str = "2026-11-28-beispiel-fitness-beitrag";
    const P1: &str = "eingang/2026-11-28-fitness-brief.jpg";
    const P2: &str = "eingang/2026-11-28-fitness-brief-2.jpg";

    fn today() -> chrono::NaiveDate {
        europenny_facts::parse_iso_date("2026-12-04").unwrap()
    }

    fn rec(root: &Path) -> RecoveryReport {
        recover(&IntakeConfig::new(root)).unwrap()
    }

    fn write(root: &Path, text: &str, originals: &[&str]) -> Result<(), String> {
        let o: Vec<String> = originals.iter().map(|s| s.to_string()).collect();
        write_sheet(
            &IntakeConfig::new(root),
            &WriteRequest {
                draft: text,
                vault: None,
                originals: &o,
                create_vault: false,
            },
            today(),
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
    }

    /// A write that dies at `point`: nothing is undone, as with a kill.
    fn crashed_write(root: &Path, text: &str, originals: &[&str], point: &str) {
        faults::set(Some(&format!("crash:{point}")));
        let r = catch_unwind(AssertUnwindSafe(|| write(root, text, originals)));
        faults::set(None);
        assert!(r.is_err(), "{point}: the write did not stop there");
    }

    fn gym() -> String {
        draft("gym-price-letter.md")
    }

    #[test]
    fn nothing_to_recover_changes_nothing() {
        let tmp = data_copy();
        let before = tree_digest(tmp.path());
        let r = rec(tmp.path());
        assert!(r.is_clean(), "{r:?}");
        assert_eq!(r.exit_code(), 0);
        assert_eq!(
            r.render_text(),
            "nothing to recover: no leftovers of an interrupted write\n"
        );
        assert_eq!(tree_digest(tmp.path()), before);
    }

    /// Every crash point: after recovery the folder is byte-identical either
    /// to before the write or to a completed write, and clean.
    #[test]
    fn every_crash_point_recovers_to_before_or_after() {
        let before = tree_digest(data_copy().path());
        let done = data_copy();
        write(done.path(), &gym(), &[P1, P2]).unwrap();
        let after = tree_digest(done.path());
        for (point, filed) in [
            ("locked", false),
            ("staging", false),
            ("reserved:manifest", false),
            ("manifest", false),
            ("staged", false),
            ("reserved:0", false),
            ("copied:0", false),
            ("reserved:1", false),
            ("copied:1", false),
            ("reserved:sheet", false),
            ("written", true),
            ("committed:0", true),
            ("committed:1", true),
        ] {
            let tmp = data_copy();
            let root = tmp.path();
            crashed_write(root, &gym(), &[P1, P2], point);
            let r = rec(root);
            assert_eq!(r.exit_code(), 0, "{point}: {r:?}");
            let now = tree_digest(root);
            if filed {
                assert_eq!(now, after, "{point}: {r:?}");
            } else {
                assert_eq!(now, before, "{point}: {r:?}");
            }
            assert!(rec(root).is_clean(), "{point}");
            // The write goes through afterwards.
            if !filed {
                write(root, &gym(), &[P1, P2]).unwrap();
                assert_eq!(tree_digest(root), after, "{point}");
            }
        }
    }

    /// Every folder depth at every point where a write can be cut off: after
    /// recovery the bytes are where they were, or filed, and nowhere else.
    #[test]
    fn every_depth_recovers_at_every_crash_point() {
        let bytes = [&b"ONLY COPY 1"[..], b"ONLY COPY 2"];
        let points = [
            ("locked", false),
            ("staging", false),
            ("reserved:manifest", false),
            ("manifest", false),
            ("staged", false),
            ("reserved:0", false),
            ("copied:0", false),
            ("reserved:1", false),
            ("copied:1", false),
            ("reserved:sheet", false),
            ("written", true),
            ("committed:0", true),
            ("committed:1", true),
        ];
        let after_move = |p: &str| {
            let at = |x: &str| points.iter().position(|(n, _)| *n == x);
            at(p) >= at("staged")
        };
        for depth in [1, 2, 3, 5] {
            let folder = ["eingang", "a", "eingang", "c", "d"][..depth].join("/");
            let places = [format!("{folder}/doc.jpg"), format!("{folder}/doc2.jpg")];
            let filed_at = [1, 2].map(|n| format!("vertraege/akten/{ID}-{n}.jpg"));
            for (point, filed) in points {
                for folder_gone in [false, true] {
                    // Only a write that has moved the files leaves a folder
                    // that can be missed.
                    if folder_gone && (depth == 1 || filed || !after_move(point)) {
                        continue;
                    }
                    let tmp = data_copy();
                    let root = tmp.path();
                    std::fs::create_dir_all(root.join(&folder)).unwrap();
                    for (p, b) in places.iter().zip(bytes) {
                        std::fs::write(root.join(p), b).unwrap();
                    }
                    let before = tree_digest(root);
                    crashed_write(root, &gym(), &[&places[0], &places[1]], point);
                    if folder_gone {
                        std::fs::remove_dir_all(root.join("eingang/a")).unwrap();
                    }
                    let r = rec(root);
                    let at = format!("{folder} {point} {folder_gone}: {r:?}");
                    assert_eq!(r.exit_code(), 0, "{at}");
                    let now = tree_digest(root);
                    for (k, b) in bytes.iter().enumerate() {
                        let h = europenny_facts::sha256_hex(b);
                        let copies: Vec<&str> = now
                            .iter()
                            .filter(|(_, x)| *x == &h)
                            .map(|(p, _)| p.as_str())
                            .collect();
                        let want = if filed { &filed_at[k] } else { &places[k] };
                        assert_eq!(copies, [want.as_str()], "{at}");
                    }
                    assert!(filed || now == before, "{at}");
                    assert!(rec(root).is_clean(), "{at}");
                }
            }
        }
    }

    /// Staging folders in the inbox of earlier names are found, named and
    /// recovered, whatever the inbox is called now.
    #[test]
    fn a_write_cut_off_under_the_old_names_is_recovered() {
        let tmp = data_copy();
        let root = tmp.path();
        std::fs::write(root.join("eingang/doc.jpg"), "ONLY COPY").unwrap();
        crashed_write(root, &gym(), &["eingang/doc.jpg"], "copied:0");
        std::fs::create_dir(root.join("inbox")).unwrap();
        std::fs::write(
            root.join("_europenny/europenny.toml"),
            "[folders]\ninbox = \"inbox\"\nsheets = \"sheets\"\n",
        )
        .unwrap();
        let cfg = IntakeConfig::new(root)
            .with_inbox_dir("inbox")
            .with_facts(europenny_facts::Config::default().with_sheets_dir("sheets"));
        let base = cfg.load_base().unwrap();
        let shown = crate::list_inbox(&cfg, &base).unwrap().notes.join("\n");
        assert!(shown.contains("eingang/.europenny-staging-"), "{shown}");
        let r = recover(&cfg).unwrap();
        assert_eq!(r.exit_code(), 0, "{r:?}");
        assert_eq!(
            std::fs::read(root.join("eingang/doc.jpg")).unwrap(),
            b"ONLY COPY"
        );
        assert!(!root.join(format!("vertraege/akten/{ID}.jpg")).exists());
        assert!(recover(&cfg).unwrap().is_clean());
    }

    /// The settings for the names `root` has now, after `inbox` was put into
    /// the table; `None` keeps the table.
    fn renamed(root: &Path, inbox: Option<&str>) -> IntakeConfig {
        if let Some(n) = inbox {
            let t = format!("[folders]\ninbox = \"{n}\"\n");
            std::fs::write(root.join("_europenny/europenny.toml"), t).unwrap();
        }
        let f = crate::Folders::of(root, None, None).unwrap();
        IntakeConfig::new(root)
            .with_inbox_dir(&f.inbox)
            .with_facts(europenny_facts::Config::default().with_sheets_dir(&f.sheets))
    }

    /// File `given` with the settings `cfg`.
    fn file(cfg: &IntakeConfig, given: &str) -> Result<crate::WriteOutcome, String> {
        let req = crate::WriteRequest {
            draft: &gym(),
            vault: None,
            originals: &[given.to_string()],
            create_vault: true,
        };
        let day = chrono::NaiveDate::from_ymd_opt(2026, 11, 28).unwrap();
        crate::write_sheet(cfg, &req, day).map_err(|e| e.to_string())
    }

    /// A write that stops with its original staged in the inbox of now.
    fn cut_off(cfg: &IntakeConfig) {
        let doc = cfg.inbox_path().join("doc.jpg");
        std::fs::create_dir_all(cfg.inbox_path()).unwrap();
        std::fs::write(&doc, "ONLY COPY").unwrap();
        faults::set(Some("crash:copied:0"));
        let r = catch_unwind(AssertUnwindSafe(|| {
            file(cfg, &format!("{}/doc.jpg", cfg.inbox_dir))
        }));
        faults::set(None);
        assert!(r.is_err() && !doc.exists());
    }

    /// Another inbox in the table, once and twice, with a start or only a
    /// write in between: a write cut off in an earlier inbox is still
    /// listed and recovered there, and nothing else is taken from it.
    #[test]
    fn a_write_cut_off_in_an_earlier_inbox_is_recovered() {
        for (later, start) in [
            (&["post"][..], true),
            (&["post", "mail"][..], true),
            (&["post", "mail"][..], false),
            (&["post", "inbox", "mail"][..], true),
        ] {
            for cut_at in 0..later.len() {
                let tmp = tempfile::tempdir().unwrap();
                let root = tmp.path();
                assert!(crate::Folders::set_up_new(root).unwrap());
                let mut cfg = renamed(root, None);
                for (i, name) in later.iter().enumerate() {
                    if i == cut_at {
                        cut_off(&cfg);
                    }
                    cfg = renamed(root, Some(name));
                    if start {
                        assert!(!crate::Folders::set_up_new(root).unwrap());
                    }
                }
                let at = ["inbox"].iter().chain(later).nth(cut_at).unwrap();
                let base = cfg.load_base().unwrap();
                let shown = crate::list_inbox(&cfg, &base).unwrap().notes.join("\n");
                assert!(
                    shown.contains(&format!("{at}/.europenny-staging-")),
                    "{later:?} {cut_at}: {shown}"
                );
                let r = recover(&cfg).unwrap();
                assert_eq!((r.exit_code(), r.leftovers.len()), (0, 1), "{r:?}");
                let doc = root.join(at).join("doc.jpg");
                assert_eq!(std::fs::read(&doc).unwrap(), b"ONLY COPY");
                // Recovery is all: the earlier inbox is no inbox.
                for given in [format!("{at}/doc.jpg"), shown_path(&doc)] {
                    let e = file(&cfg, &given).unwrap_err();
                    eprintln!("{given}: {e}");
                    assert!(e.contains("inbox"), "{given}: {e}");
                }
                assert_eq!(std::fs::read(&doc).unwrap(), b"ONLY COPY");
            }
        }
    }

    fn shown_path(p: &Path) -> String {
        crate::safety::shown(&std::fs::canonicalize(p).unwrap())
    }

    /// The inbox renamed on disk and in the table, in its case only or
    /// altogether: the manifest's old name is the folder it lies in.
    #[test]
    fn a_renamed_inbox_is_recovered() {
        for name in ["Eingang", "post"] {
            let tmp = data_copy();
            let root = tmp.path();
            std::fs::write(root.join("eingang/doc.jpg"), "ONLY COPY").unwrap();
            crashed_write(root, &gym(), &["eingang/doc.jpg"], "copied:0");
            std::fs::rename(root.join("eingang"), root.join(name)).unwrap();
            let cfg = renamed(root, Some(name));
            let r = recover(&cfg).unwrap();
            assert_eq!((r.exit_code(), r.leftovers.len()), (0, 1), "{name}: {r:?}");
            assert_eq!(
                std::fs::read(root.join(name).join("doc.jpg")).unwrap(),
                b"ONLY COPY"
            );
            assert!(
                r.render_text().contains(&format!("{name}/doc.jpg")),
                "{r:?}"
            );
        }
        // The case in the table only, where that is the same folder.
        let tmp = data_copy();
        let root = tmp.path();
        if !root.join("EINGANG").is_dir() {
            return;
        }
        std::fs::write(root.join("eingang/doc.jpg"), "ONLY COPY").unwrap();
        crashed_write(root, &gym(), &["eingang/doc.jpg"], "copied:0");
        let r = recover(&renamed(root, Some("Eingang"))).unwrap();
        assert_eq!((r.exit_code(), r.leftovers.len()), (0, 1), "{r:?}");
        assert_eq!(
            std::fs::read(root.join("eingang/doc.jpg")).unwrap(),
            b"ONLY COPY"
        );
    }

    /// The manifest's inbox is another folder than the one it lies in: a
    /// person looks, nothing is moved.
    #[test]
    fn a_manifest_of_another_inbox_needs_a_look() {
        let tmp = data_copy();
        let root = tmp.path();
        std::fs::write(root.join("eingang/doc.jpg"), "ONLY COPY").unwrap();
        crashed_write(root, &gym(), &["eingang/doc.jpg"], "copied:0");
        let st = format!("{STAGING_PREFIX}{ID}");
        std::fs::create_dir(root.join("post")).unwrap();
        std::fs::rename(root.join("eingang").join(&st), root.join("post").join(&st)).unwrap();
        let r = recover(&renamed(root, Some("post"))).unwrap();
        assert_eq!(r.leftovers[0].state, LeftoverState::NeedsLook, "{r:?}");
        assert!(root.join("post").join(&st).join("1-doc.jpg").is_file());
    }

    /// Nothing is taken from a folder `_europenny` in the inbox, and it is
    /// named as not read; what an earlier version took from there goes back.
    #[test]
    fn an_own_folder_in_the_inbox_is_left_alone() {
        for name in ["_europenny", "_Europenny"] {
            let tmp = data_copy();
            let root = tmp.path();
            let place = format!("eingang/{name}/doc.jpg");
            std::fs::create_dir(root.join("eingang").join(name)).unwrap();
            std::fs::write(root.join(&place), "ONLY COPY").unwrap();
            let e = write(root, &gym(), &[&place]).unwrap_err();
            assert!(e.contains("own folder"), "{e}");
            let cfg = IntakeConfig::new(root);
            let l = crate::list_inbox(&cfg, &cfg.load_base().unwrap()).unwrap();
            assert!(!l.files.iter().any(|f| f.path.contains(name)));
            assert!(
                l.notes
                    .iter()
                    .any(|n| n.contains(name) && n.contains("not read")),
                "{:?}",
                l.notes
            );
            // A manifest as an earlier version wrote it.
            std::fs::write(root.join("eingang/doc.jpg"), "ONLY COPY").unwrap();
            std::fs::remove_file(root.join(&place)).unwrap();
            crashed_write(root, &gym(), &["eingang/doc.jpg"], "staged");
            let st = root.join("eingang").join(format!("{STAGING_PREFIX}{ID}"));
            let m = std::fs::read_to_string(st.join(MANIFEST)).unwrap();
            std::fs::write(st.join(MANIFEST), m.replace("eingang/doc.jpg", &place)).unwrap();
            let r = rec(root);
            assert_eq!(r.exit_code(), 0, "{r:?}");
            assert_eq!(std::fs::read(root.join(&place)).unwrap(), b"ONLY COPY");
        }
    }

    /// A staged file whose place is taken, or whose folder is a file or a
    /// link now, goes into the inbox under a free name; nothing is
    /// overwritten and nothing stays in the staging folder.
    #[test]
    fn a_taken_place_gives_a_free_name() {
        let place = "eingang/a/b/doc.jpg";
        for case in ["taken", "same", "file", "link"] {
            let tmp = data_copy();
            let root = tmp.path();
            let elsewhere = tempfile::tempdir().unwrap();
            let folder = root.join("eingang/a/b");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(root.join(place), "ONLY COPY").unwrap();
            std::fs::write(root.join("eingang/doc-recovered.jpg"), "OTHER").unwrap();
            crashed_write(root, &gym(), &[place], "copied:0");
            match case {
                "taken" => std::fs::write(root.join(place), "NEW").unwrap(),
                "same" => std::fs::write(root.join(place), "ONLY COPY").unwrap(),
                "file" => {
                    std::fs::remove_dir(&folder).unwrap();
                    std::fs::write(&folder, "NOW A FILE").unwrap();
                }
                _ => {
                    std::fs::remove_dir(&folder).unwrap();
                    assert!(crate::testutil::dir_link(&folder, elsewhere.path()));
                }
            }
            let r = rec(root);
            assert_eq!(r.exit_code(), 0, "{case}: {r:?}");
            let free = root.join("eingang/doc-recovered2.jpg");
            if case == "same" {
                assert!(!free.exists());
                assert_eq!(std::fs::read(root.join(place)).unwrap(), b"ONLY COPY");
            } else {
                assert_eq!(std::fs::read(&free).unwrap(), b"ONLY COPY", "{case}");
                assert!(
                    r.leftovers[0].action.contains("eingang/doc-recovered2.jpg"),
                    "{r:?}"
                );
            }
            match case {
                "taken" => assert_eq!(std::fs::read(root.join(place)).unwrap(), b"NEW"),
                "file" => assert_eq!(std::fs::read(&folder).unwrap(), b"NOW A FILE"),
                _ => {}
            }
            assert_eq!(std::fs::read_dir(elsewhere.path()).unwrap().count(), 0);
            assert_eq!(
                std::fs::read(root.join("eingang/doc-recovered.jpg")).unwrap(),
                b"OTHER"
            );
            let copy = root.join(format!("vertraege/akten/{ID}.jpg"));
            assert!(!copy.exists(), "{case}");
            assert!(rec(root).is_clean(), "{case}");
        }
    }

    /// A write that fails and undoes itself keeps to the same rule: a file
    /// put into the original's place meanwhile is not overwritten.
    #[test]
    fn an_undo_never_overwrites() {
        let tmp = data_copy();
        let root = tmp.path().to_path_buf();
        std::fs::create_dir(root.join("eingang/a")).unwrap();
        std::fs::write(root.join("eingang/a/doc.jpg"), "ONLY COPY").unwrap();
        let place = root.join("eingang/a/doc.jpg");
        let (p, target) = (
            place.clone(),
            root.join(format!("vertraege/akten/{ID}.jpg")),
        );
        faults::hook("staged", move || {
            std::fs::write(&p, "NEW").unwrap();
            std::fs::write(&target, "IN THE WAY").unwrap();
        });
        let e = write(&root, &gym(), &["eingang/a/doc.jpg"]).unwrap_err();
        faults::clear_hook();
        assert_eq!(std::fs::read(&place).unwrap(), b"NEW", "{e}");
        assert_eq!(
            std::fs::read(root.join("eingang/doc-recovered.jpg")).unwrap(),
            b"ONLY COPY"
        );
        assert!(e.contains("eingang/doc-recovered.jpg"), "{e}");
        assert!(rec(&root).is_clean());
    }

    #[test]
    fn a_write_recovers_first() {
        let tmp = data_copy();
        let root = tmp.path();
        crashed_write(root, &gym(), &[P1, P2], "copied:0");
        let st = root.join("eingang").join(format!("{STAGING_PREFIX}{ID}"));
        assert!(st.join(MANIFEST).exists());
        // The inbox listing names it, without changing anything.
        let cfg = IntakeConfig::new(root);
        let before = tree_digest(root);
        let a = run(&cfg, &cfg.load_base().unwrap(), false).unwrap();
        assert_eq!(tree_digest(root), before);
        assert_eq!(a.leftovers.len(), 1, "{a:?}");
        assert_eq!(a.leftovers[0].state, LeftoverState::NotFiled);
        assert!(
            a.leftovers[0]
                .action
                .contains("intake_recover moves back to"),
            "{a:?}"
        );
        write(root, &gym(), &[P1, P2]).unwrap();
        assert!(!st.exists());
    }

    /// The reviewer's case: a staging folder of id `A` and filed sheets
    /// `A-1` (an original equal to one of A's sources) and `A-2` (an empty
    /// original), whose files are named like A's targets.
    #[test]
    fn id_a_never_touches_the_originals_of_sheet_a_2() {
        let tmp = data_copy();
        let root = tmp.path();
        let akten = root.join("vertraege/akten");
        let page1 = std::fs::read(root.join(P1)).unwrap();
        // A-1 files a copy of page 1; A-2 files an empty original.
        std::fs::write(root.join("eingang/kopie.jpg"), &page1).unwrap();
        std::fs::write(root.join("eingang/leer.jpg"), "").unwrap();
        let a1 = gym().replace(ID, &format!("{ID}-1"));
        let a2 = gym().replace(ID, &format!("{ID}-2"));
        write(root, &a1, &["eingang/kopie.jpg"]).unwrap();
        write(root, &a2, &["eingang/leer.jpg"]).unwrap();
        assert!(akten.join(format!("{ID}-1.jpg")).exists());
        assert_eq!(
            std::fs::metadata(akten.join(format!("{ID}-2.jpg")))
                .unwrap()
                .len(),
            0
        );
        // A's write was stopped after staging; its manifest names A-1.jpg and A-2.jpg.
        let st = root.join("eingang").join(format!("{STAGING_PREFIX}{ID}"));
        std::fs::create_dir(&st).unwrap();
        let mut m = Manifest::new(ID, &format!("vertraege/akten/{ID}.md"), &"0".repeat(64));
        for (k, p) in [P1, P2].iter().enumerate() {
            let name = p.rsplit('/').next().unwrap();
            let bytes = std::fs::read(root.join(p)).unwrap();
            std::fs::rename(root.join(p), st.join(format!("{}-{name}", k + 1))).unwrap();
            let target = format!("vertraege/akten/{ID}-{}.jpg", k + 1);
            m.originals.push(ManifestOriginal {
                source: p.to_string(),
                staged: format!("{}-{name}", k + 1),
                sha256: europenny_facts::sha256_hex(&bytes),
                size: bytes.len() as u64,
                tmp: tmp_of(&target),

                outside: false,
                target,
            });
        }
        std::fs::write(st.join(MANIFEST), m.to_json()).unwrap();
        let r = rec(root);
        // Both sources are back; both filed originals of A-1 and A-2 are untouched.
        assert_eq!(std::fs::read(root.join(P1)).unwrap(), page1);
        assert!(root.join(P2).exists());
        assert_eq!(
            std::fs::read(akten.join(format!("{ID}-1.jpg"))).unwrap(),
            page1
        );
        assert!(akten.join(format!("{ID}-2.jpg")).exists());
        let l = &r.leftovers[0];
        assert_eq!(l.state, LeftoverState::NeedsLook, "{r:?}");
        assert!(
            l.detail
                .contains("an original of a filed sheet; not touched"),
            "{l:?}"
        );
        assert!(rec(root).leftovers.len() == 1);
        // The check still sees both sheets with their originals.
        let base = IntakeConfig::new(root).load_base().unwrap();
        assert_eq!(
            base.sheets()
                .iter()
                .filter(|s| s.id.starts_with(ID))
                .count(),
            2
        );
    }

    #[test]
    fn a_persons_file_in_staging_is_never_moved_or_renamed() {
        let tmp = data_copy();
        let root = tmp.path();
        crashed_write(root, &gym(), &[P1, P2], "staged");
        let st = root.join("eingang").join(format!("{STAGING_PREFIX}{ID}"));
        std::fs::write(st.join("2024-invoice.pdf"), "the person's own").unwrap();
        let r = rec(root);
        // The listed files went back; the person's file stays exactly where it is.
        assert!(root.join(P1).exists() && root.join(P2).exists());
        assert_eq!(
            std::fs::read(st.join("2024-invoice.pdf")).unwrap(),
            b"the person's own"
        );
        assert!(!root.join("eingang/invoice.pdf").exists());
        assert!(!root.join("eingang/2024-invoice.pdf").exists());
        assert_eq!(r.leftovers[0].state, LeftoverState::NeedsLook);
        assert!(
            r.leftovers[0]
                .detail
                .contains("2024-invoice.pdf: not listed in the manifest, not touched"),
            "{r:?}"
        );
        // A write of that id is refused until a person has looked.
        let e = write(root, &gym(), &[P1, P2]).unwrap_err();
        assert!(e.contains("needs a look"), "{e}");
        // After the person moved it out, recovery finishes and the write goes through.
        std::fs::rename(
            st.join("2024-invoice.pdf"),
            root.join("eingang/2024-invoice.pdf"),
        )
        .unwrap();
        let r = rec(root);
        assert_eq!(r.leftovers[0].state, LeftoverState::NotFiled, "{r:?}");
        assert!(!st.exists());
        write(root, &gym(), &[P1, P2]).unwrap();
    }

    #[test]
    fn a_higher_version_is_newer_whatever_else_the_file_holds() {
        let of = |text, error| newer_json(text, "v", 1, error);
        let version = Some("version 2, this program knows 1".to_string());
        assert_eq!(of("{\"v\": 2}", Some("missing field `x`")), version);
        assert_eq!(of("{\"v\": 2}", None), version);
        assert_eq!(of("{\"v\": 1}", Some("missing field `x`")), None);
        assert_eq!(of("{\"v\": 1}", None), None);
        assert_eq!(of("{\"v\": 0}", None), None);
        assert_eq!(of("{\"v\": \"2\"}", None), None);
        assert_eq!(of("not json", Some("expected value")), None);
        assert!(of("{}", Some("unknown field `x`")).is_some());
    }

    /// A write or pull a newer version left unfinished: said in the shared
    /// words, untouched, and its loose files are not offered for deletion.
    #[test]
    fn a_manifest_of_a_newer_version_is_left_alone() {
        let own = Manifest::new(ID, &format!("vertraege/akten/{ID}.md"), &"0".repeat(64)).to_json();
        let pull = "{\"version\": 1, \"kind\": \"pull\", \"entries\": []}";
        let newer = |text: &str| text.replacen('{', "{\"later\": 1,", 1);
        for (folder, manifest, detail) in [
            (
                format!("{STAGING_PREFIX}{ID}"),
                newer(&own),
                "unknown field `later`",
            ),
            (
                format!("{STAGING_PREFIX}{ID}"),
                "{\"europenny_manifest\": 2, \"name\": \"x\"}".to_string(),
                "version 2",
            ),
            (
                format!("{}x", crate::pull::PULL_PREFIX),
                newer(pull),
                "unknown field `later`",
            ),
            (
                format!("{}x", crate::pull::PULL_PREFIX),
                pull.replace("1", "2"),
                "version 2",
            ),
        ] {
            let tmp = data_copy();
            let root = tmp.path();
            let st = root.join("eingang").join(folder);
            std::fs::create_dir(&st).unwrap();
            std::fs::write(st.join(MANIFEST), &manifest).unwrap();
            std::fs::write(st.join("1"), "a staged file").unwrap();
            std::fs::write(root.join("vertraege/akten/reserved.jpg"), "").unwrap();
            let before = tree_digest(root);
            let r = rec(root);
            assert_eq!(tree_digest(root), before);
            assert_eq!(r.leftovers.len(), 2, "{r:?}");
            let l = &r.leftovers[0];
            assert_eq!(l.state, LeftoverState::NeedsLook);
            assert!(l.detail.contains(europenny_facts::NEWER_VERSION), "{l:?}");
            assert!(l.detail.contains(detail), "{l:?}");
            for l in &r.leftovers {
                assert!(!l.action.contains("delete the"), "{l:?}");
            }
        }
    }

    #[test]
    fn without_a_manifest_nothing_is_touched() {
        let tmp = data_copy();
        let root = tmp.path();
        let st = root.join("eingang").join(format!("{STAGING_PREFIX}{ID}"));
        std::fs::create_dir(&st).unwrap();
        std::fs::write(st.join("1-2026-11-28-fitness-brief.jpg"), "a staged file").unwrap();
        let before = tree_digest(root);
        let r = rec(root);
        assert_eq!(tree_digest(root), before);
        assert_eq!(r.leftovers[0].state, LeftoverState::NeedsLook);
        assert!(
            r.leftovers[0].detail.contains("no readable manifest"),
            "{r:?}"
        );
        assert!(
            r.leftovers[0]
                .detail
                .contains("1-2026-11-28-fitness-brief.jpg (13 bytes"),
            "{r:?}"
        );
        assert_eq!(r.exit_code(), 1);
        // A broken manifest: the same.
        std::fs::write(st.join(MANIFEST), "{not json").unwrap();
        let before = tree_digest(root);
        let r = rec(root);
        assert_eq!(tree_digest(root), before);
        assert!(
            r.leftovers[0]
                .detail
                .contains("the manifest cannot be read"),
            "{r:?}"
        );
        // A manifest pointing outside: not usable.
        let mut m = Manifest::new(ID, &format!("vertraege/akten/{ID}.md"), &"0".repeat(64));
        m.originals.push(ManifestOriginal {
            source: "../outside.jpg".into(),
            staged: "1-outside.jpg".into(),
            sha256: "0".repeat(64),
            size: 1,
            target: format!("vertraege/akten/{ID}.jpg"),
            tmp: tmp_of(&format!("vertraege/akten/{ID}.jpg")),

            outside: false,
        });
        std::fs::write(st.join(MANIFEST), m.to_json()).unwrap();
        let before = tree_digest(root);
        let r = rec(root);
        assert_eq!(tree_digest(root), before);
        assert!(
            r.leftovers[0].detail.contains("the manifest is not usable"),
            "{r:?}"
        );
        // An empty staging folder: the write stopped before it moved anything.
        std::fs::remove_dir_all(&st).unwrap();
        std::fs::create_dir(&st).unwrap();
        let r = rec(root);
        assert_eq!(r.leftovers[0].state, LeftoverState::NotFiled, "{r:?}");
        assert!(!st.exists());
    }

    #[test]
    fn loose_and_odd_things_are_reported_never_touched() {
        let tmp = data_copy();
        let root = tmp.path();
        let akten = root.join("vertraege/akten");
        // A person's empty file, a temporary file no manifest names, a
        // staging folder spelled differently and one in a subfolder.
        std::fs::write(akten.join("notiz.txt"), "").unwrap();
        std::fs::write(
            akten.join(format!(".{ID}.jpg{TMP_SUFFIX}")),
            "maybe the only copy",
        )
        .unwrap();
        std::fs::write(akten.join(format!("{ID}-1.jpg")), "").unwrap();
        let odd = root
            .join("eingang")
            .join(format!(".Europenny-Staging-{ID}"));
        std::fs::create_dir(&odd).unwrap();
        std::fs::write(odd.join("1-x.jpg"), "x").unwrap();
        let sub = root
            .join("eingang/scan")
            .join(format!("{STAGING_PREFIX}{ID}"));
        std::fs::create_dir_all(&sub).unwrap();
        let before = tree_digest(root);
        let r = rec(root);
        assert_eq!(tree_digest(root), before);
        assert_eq!(r.leftovers.len(), 5, "{r:?}");
        assert!(
            r.leftovers
                .iter()
                .all(|l| l.state == LeftoverState::NeedsLook && !l.done)
        );
        let find = |p: &str| {
            r.leftovers
                .iter()
                .find(|l| l.path == p)
                .unwrap_or_else(|| panic!("{p}: {r:?}"))
        };
        assert!(
            find("vertraege/akten/notiz.txt")
                .detail
                .contains("an empty file no write's manifest names")
        );
        assert!(
            find(&format!("vertraege/akten/.{ID}.jpg{TMP_SUFFIX}"))
                .detail
                .contains("a temporary file no write's manifest names")
        );
        assert!(
            find(&format!("eingang/.Europenny-Staging-{ID}"))
                .detail
                .contains("spelled differently")
        );
        assert!(
            find(&format!("eingang/scan/{STAGING_PREFIX}{ID}"))
                .detail
                .contains("in an inbox subfolder")
        );
        assert_eq!(r.exit_code(), 1);
        // The inbox names them too.
        let cfg = IntakeConfig::new(root);
        let l = crate::inbox::list_inbox(&cfg, &cfg.load_base().unwrap()).unwrap();
        assert!(
            l.notes
                .iter()
                .any(|n| n.contains(".Europenny-Staging-") && n.contains("needs a look")),
            "{:?}",
            l.notes
        );
    }

    #[test]
    fn a_source_in_a_subfolder_returns_there() {
        let tmp = data_copy();
        let root = tmp.path();
        std::fs::create_dir(root.join("eingang/scan")).unwrap();
        std::fs::rename(root.join(P1), root.join("eingang/scan/seite.jpg")).unwrap();
        let page = std::fs::read(root.join("eingang/scan/seite.jpg")).unwrap();
        let before = tree_digest(root);
        crashed_write(root, &gym(), &["eingang/scan/seite.jpg"], "copied:0");
        // The person removed the now empty subfolder meanwhile.
        std::fs::remove_dir(root.join("eingang/scan")).unwrap();
        let r = rec(root);
        assert_eq!(r.leftovers[0].state, LeftoverState::NotFiled, "{r:?}");
        assert_eq!(
            std::fs::read(root.join("eingang/scan/seite.jpg")).unwrap(),
            page
        );
        assert_eq!(tree_digest(root), before);
    }

    /// N3: a junction put where the source's inbox subfolder was never
    /// receives the file; it stays in staging and needs a look.
    #[cfg(windows)]
    #[test]
    fn a_move_back_never_goes_through_a_junction() {
        let tmp = data_copy();
        let root = tmp.path();
        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.join("eingang/scan")).unwrap();
        std::fs::rename(root.join(P1), root.join("eingang/scan/seite.jpg")).unwrap();
        crashed_write(root, &gym(), &["eingang/scan/seite.jpg"], "copied:0");
        std::fs::remove_dir(root.join("eingang/scan")).unwrap();
        crate::testutil::junction(&root.join("eingang/scan"), outside.path());
        let r = rec(root);
        assert_eq!(r.leftovers[0].state, LeftoverState::NotFiled, "{r:?}");
        assert!(root.join("eingang/seite-recovered.jpg").exists());
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
        let st = root.join("eingang").join(format!("{STAGING_PREFIX}{ID}"));
        assert!(!st.exists());
    }

    /// N6, N7, N8.
    #[test]
    fn filed_empty_originals_running_writes_and_huge_manifests() {
        let tmp = data_copy();
        let root = tmp.path();
        // An empty original that a sheet lists is no leftover.
        std::fs::write(root.join("eingang/leer.jpg"), "").unwrap();
        write(root, &gym(), &["eingang/leer.jpg"]).unwrap();
        assert!(root.join(format!("vertraege/akten/{ID}.jpg")).exists());
        assert!(rec(root).is_clean(), "{:?}", rec(root));
        // A running write: its staging folder is named so in the inbox listing.
        let st = root.join("eingang").join(format!("{STAGING_PREFIX}x-run"));
        std::fs::create_dir(&st).unwrap();
        let cfg = IntakeConfig::new(root);
        let base = cfg.load_base().unwrap();
        {
            let _held = WriteLock::acquire(root, Some("x-run")).unwrap();
            let r = run_for_listing(&cfg, &base).unwrap();
            assert_eq!(r.leftovers.len(), 1);
            assert_eq!(r.leftovers[0].state, LeftoverState::WriteRunning);
            assert_eq!(r.exit_code(), 0);
            let l = crate::inbox::list_inbox(&cfg, &base).unwrap();
            assert!(
                l.notes.iter().any(|n| n.contains("a write is running")),
                "{:?}",
                l.notes
            );
            assert!(
                !l.notes.iter().any(|n| n.contains("did not finish")),
                "{:?}",
                l.notes
            );
        }
        // Without the lock it is a leftover again (an empty one: removed).
        let r = run_for_listing(&cfg, &base).unwrap();
        assert_eq!(r.leftovers[0].state, LeftoverState::NotFiled);
        // A manifest over 1 MB is not read.
        std::fs::write(st.join(MANIFEST), vec![b' '; 1024 * 1024 + 1]).unwrap();
        let before = tree_digest(root);
        let r = rec(root);
        assert_eq!(tree_digest(root), before);
        assert_eq!(r.leftovers[0].state, LeftoverState::NeedsLook);
        assert!(
            r.leftovers[0].detail.contains("larger than 1024 KB"),
            "{r:?}"
        );
    }

    #[test]
    fn tmp_names() {
        assert_eq!(tmp_of("v/akten/x.jpg"), "v/akten/.x.jpg.europenny-tmp");
        assert_eq!(tmp_of("x.jpg"), ".x.jpg.europenny-tmp");
        assert_eq!(
            LeftoverState::NotFiled.as_str(),
            "not filed, will be moved back"
        );
    }
}
