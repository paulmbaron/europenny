//! File a checked sheet: move its originals out of the inbox, or copy them
//! from where they lie, and write the sheet, all or nothing.
//!
//! An original named by an absolute path outside the inbox (see
//! `outside.rs`) is only read: it skips the staging steps 3 and 6 and is
//! copied to its target by step 4, bound to the hash the plan recorded. It
//! is never moved, changed or deleted.
//!
//! # Order of steps
//! 0. Take the OS-held write lock of the data folder (one write at a time;
//!    see `lock.rs`) and recover what an earlier interrupted write left
//!    behind (see `recover.rs`).
//! 1. Plan, reading only: resolve every original inside the inbox, check its
//!    size, hash it in chunks, choose the target names, prepare the sheet
//!    text (`reviewed: false`, `originals`, `source`), check it on the real
//!    base, and check the vault and sheets folders. Any problem refuses the
//!    write; nothing has been touched. The plan includes the manifest.
//! 2. Create the staging folder `<inbox>/.europenny-staging-<id>/` with
//!    create-new and write the manifest into it (temporary file, then
//!    rename): every source, staged name, target and temporary file the
//!    write will create. Recovery acts only on what it lists. Then create
//!    the vault folder (only when asked) and the sheets folder.
//! 3. Move the inbox files into the staging folder by rename. A locked
//!    file fails here, while everything can still be undone.
//! 4. Copy each original from the staging folder to its target, in chunks:
//!    a hidden temporary file is written while the bytes are hashed, flushed
//!    and read back. Both hashes must equal the one the plan recorded, so a
//!    file changed after it was read is never filed (the write is undone).
//!    The target name is then reserved with create-new (it never overwrites
//!    a file) and the temporary file is renamed onto that reservation.
//! 5. Write the sheet the same way.
//! 6. Delete the staged files, each only after hashing it once more, then
//!    the manifest and the staging folder. A failure here leaves the filed
//!    originals and the sheet in place and is reported as a warning;
//!    recovery clears the staging folder later.
//!
//! For the tests that kill a real write, `EUROPENNY_TEST_PAUSE_AT=<point>`
//! makes the write stop at a named point and wait (see `checkpoint`).
//!
//! A write that corrects an unreviewed sheet has no originals and replaces
//! one file (see `correct.rs`): of the steps only 0 and 1 apply to it.
//!
//! When a step from 2 to 5 fails, the steps done so far are undone in
//! reverse order: written files and created folders are removed, inbox
//! files are renamed back. What could not be undone is reported.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

use chrono::NaiveDate;
use europenny_facts::edit::{append_header_lines, header_has, set_header_value, yaml_quote};
use europenny_facts::{FactBase, Location, Reviewed, parse_sheet, sha256_copy, sha256_file};
use serde::Serialize;

use crate::config::IntakeConfig;
use crate::config::{Folders, NEW_INBOX, NOT_THE_INBOX, OWN_INBOX};
use crate::correct::{self, Correction};
use crate::draft::{DraftCheck, MAX_SECTION, check_text, draft_id_vault, section};
use crate::error::IntakeError;
use crate::inbox::{STAGING_PREFIX, filed_hashes, human_size};
use crate::index_scope::default_roots;
use crate::journal::JournalEntry;
use crate::lock::WriteLock;
use crate::outside::{Place, is_absolute_text, locate};
use crate::recover::{
    LeftoverState, MANIFEST, Manifest, ManifestOriginal, RecoveryReport, TMP_SUFFIX, tmp_of,
};
use crate::safety::{
    InboxPath, canonical_inside, check_folder_setting, check_id, check_vault, is_link, put_back,
    shown, spelling_on_disk,
};

/// The most originals one sheet files, for the CLI and the MCP tools alike.
pub const MAX_ORIGINALS: usize = 20;

/// What the session asks to file.
#[derive(Debug, Clone, Copy)]
pub struct WriteRequest<'a> {
    /// The drafted sheet: markdown with YAML frontmatter.
    pub draft: &'a str,
    /// The vault; default the draft's `vault`.
    pub vault: Option<&'a str>,
    /// The document's originals in page order: inbox files as the inbox
    /// listing names them (`eingang/brief.jpg`) or relative to the inbox, or
    /// files anywhere else by absolute path (copied, never moved).
    pub originals: &'a [String],
    /// Allow creating a vault folder that does not exist yet; the first
    /// vault of a data folder needs no permission.
    pub create_vault: bool,
}

/// One original as planned and, after a write, as filed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannedOriginal {
    /// Inbox path relative to the data folder; the absolute path with
    /// `outside`.
    pub from: String,
    /// True when the file lies outside the data folder: it is copied and
    /// stays where it is.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub outside: bool,
    /// Target relative to the data folder.
    pub to: String,
    pub sha256: String,
    pub size: u64,
    /// Its path in the inbox; `None` with `outside`.
    #[serde(skip)]
    at: Option<InboxPath>,
    #[serde(skip)]
    from_abs: PathBuf,
    #[serde(skip)]
    to_abs: PathBuf,
}

/// Everything a write would do, worked out without changing anything.
#[derive(Debug, Clone, Serialize)]
pub struct WritePlan {
    pub check: DraftCheck,
    /// Changes europenny makes to the draft text: `reviewed`, `source`, `originals`.
    pub corrections: Vec<String>,
    pub originals: Vec<PlannedOriginal>,
    /// Why the write would be refused; empty when it would go ahead.
    pub refusals: Vec<String>,
    /// The sheet text that would be written.
    #[serde(skip)]
    pub text: String,
    /// The vault the sheet goes to (the request's, else the draft's).
    #[serde(skip)]
    vault: Option<String>,
    /// The vault the write creates because the data folder has none yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_vault: Option<String>,
    /// Set when the write replaces an unreviewed sheet of the same id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub corrects: Option<Correction>,
    #[serde(skip)]
    vault_dir: Option<PathBuf>,
    #[serde(skip)]
    sheets_dir: Option<PathBuf>,
    #[serde(skip)]
    sheet_abs: Option<PathBuf>,
    #[serde(skip)]
    staging: Option<PathBuf>,
    #[serde(skip)]
    manifest: Option<Manifest>,
}

/// The receipt's version prefix.
const RECEIPT_PREFIX: &str = "r2";

/// The receipt `sheet_check` gives for a draft, the vault it is filed into
/// and its originals in order (their inbox paths and SHA-256):
/// `r2-<draft>-<vault>-<original>...-<sum>`, 8 hex digits of the SHA-256 of
/// each and 12 of one over all of them. A write that names it files only
/// what was checked, into the vault it was checked for. A pure function.
///
/// A write that corrects a sheet passes that sheet as the one entry of
/// `originals`, so that an edit made after the check is noticed.
pub fn receipt(draft: &str, vault: &str, originals: &[(&str, &str)]) -> String {
    let draft_sha = europenny_facts::sha256_hex(draft.as_bytes());
    let vault_sha = europenny_facts::sha256_hex(vault.as_bytes());
    let mut all = format!("draft\n{draft_sha}\nvault\n{vault_sha}\n");
    let mut parts = vec![
        RECEIPT_PREFIX.to_string(),
        short(&draft_sha, 8),
        short(&vault_sha, 8),
    ];
    for (from, sha) in originals {
        all.push_str(&format!("{from}\n{sha}\n"));
        parts.push(short(sha, 8));
    }
    parts.push(short(&europenny_facts::sha256_hex(all.as_bytes()), 12));
    parts.join("-")
}

fn short(hex: &str, n: usize) -> String {
    hex.get(..n).unwrap_or(hex).to_string()
}

/// Why `given` is not the receipt of `draft`, `vault` and `originals` as
/// they are now, naming the file that changed or the vault; `None` when it
/// is. A pure function.
pub fn receipt_problem(
    given: &str,
    draft: &str,
    vault: &str,
    originals: &[(&str, &str)],
) -> Option<String> {
    let given = given.trim();
    let now = receipt(draft, vault, originals);
    if given == now {
        return None;
    }
    let again =
        "read it again, check the draft with sheet_check and write with the receipt it gives";
    let g: Vec<&str> = given.split('-').collect();
    let n: Vec<&str> = now.split('-').collect();
    if g.first() != Some(&RECEIPT_PREFIX) || g.len() < 4 {
        return Some(format!(
            "`{}` is not a receipt of sheet_check; check the draft with sheet_check and write with the receipt it gives",
            europenny_facts::one_line(given)
        ));
    }
    if g.len() != n.len() {
        return Some(format!(
            "the receipt is for {} file(s), this write is about {}; check the draft with sheet_check and write with the receipt it gives",
            g.len() - 4,
            originals.len()
        ));
    }
    if g.get(1) != n.get(1) {
        return Some(format!(
            "the draft changed since sheet_check gave this receipt; {again}"
        ));
    }
    if g.get(2) != n.get(2) {
        return Some(format!(
            "the receipt was given for another vault than {}; check the draft with sheet_check for the vault it is filed into and write with the receipt it gives",
            europenny_facts::one_line(vault)
        ));
    }
    for (i, (from, _)) in originals.iter().enumerate() {
        if g.get(i + 3) != n.get(i + 3) {
            return Some(format!(
                "{from} changed since sheet_check gave this receipt (or the originals are named in another order); {again}"
            ));
        }
    }
    Some(format!(
        "the draft or an original changed since sheet_check gave this receipt; {again}"
    ))
}

impl WritePlan {
    pub fn can_write(&self) -> bool {
        self.refusals.is_empty()
    }

    /// The receipt of this plan's draft (`draft`, as sent) and originals:
    /// see [`receipt`].
    pub fn receipt(&self, draft: &str) -> String {
        receipt(
            draft,
            self.vault.as_deref().unwrap_or_default(),
            &self.receipt_originals(),
        )
    }

    fn receipt_originals(&self) -> Vec<(&str, &str)> {
        let replaced = self.corrects.iter().map(|c| c.replaces());
        self.originals
            .iter()
            .map(|o| (o.from.as_str(), o.sha256.as_str()))
            .chain(replaced)
            .collect()
    }

    /// 2 when the write would be refused, else the check's code (1 when
    /// something must be put to the person, 0 when clean).
    pub fn exit_code(&self) -> i32 {
        if self.can_write() {
            self.check.exit_code()
        } else {
            2
        }
    }

    /// The check's text with every refusal of the write, what europenny will
    /// set and where the originals go: the verdict `sheet_write` will reach.
    pub fn render_text(&self) -> String {
        use std::fmt::Write as _;
        let mut s = self.check.render_with(&self.refusals);
        if self.can_write() {
            if let Some(v) = &self.first_vault {
                let _ = writeln!(s, "folder: {v}/ will be created, the first one here");
            }
            if let Some(c) = &self.corrects {
                let _ = writeln!(
                    s,
                    "corrects the unreviewed sheet of this id; the earlier version is kept as {}",
                    c.kept
                );
                section(&mut s, "changes", &c.changes, "changes");
            }
            section(
                &mut s,
                "on writing, europenny sets",
                &self.corrections,
                "settings",
            );
            for o in &self.originals {
                let stays = if o.outside {
                    " (a copy; the original stays where it is)"
                } else {
                    ""
                };
                let line = format!("original: {} -> {}{stays}", o.from, o.to);
                let _ = writeln!(s, "{}", europenny_facts::one_line(&line));
            }
        }
        s
    }
}

/// A filed sheet.
#[derive(Debug, Clone, Serialize)]
pub struct WriteOutcome {
    pub id: String,
    pub subject: String,
    /// The sheet, relative to the data folder.
    pub sheet: String,
    pub originals: Vec<PlannedOriginal>,
    pub corrections: Vec<String>,
    /// The vault this write created, the first of the data folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_vault: Option<String>,
    /// Set when this write replaced an unreviewed sheet of the same id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub corrects: Option<Correction>,
    /// Conflicts and other effects that must be put to the person.
    pub check: DraftCheck,
    /// Problems after the write that did not undo it (a staged inbox copy
    /// that could not be deleted).
    pub warnings: Vec<String>,
    /// What the recovery before this write repaired or left for a person.
    #[serde(skip_serializing_if = "RecoveryReport::is_clean")]
    pub recovered: RecoveryReport,
}

impl WriteOutcome {
    /// 1 when something must be put to the person, 0 when not.
    pub fn exit_code(&self) -> i32 {
        i32::from(self.check.exit_code() > 0 || !self.warnings.is_empty())
    }

    pub fn render_text(&self) -> String {
        use std::fmt::Write as _;
        let one = europenny_facts::one_line;
        let mut s = one(&format!(
            "{}: {} (subject {}, reviewed: false)",
            if self.corrects.is_some() {
                "corrected"
            } else {
                "written"
            },
            self.sheet,
            self.subject
        ));
        s.push('\n');
        if let Some(c) = &self.corrects {
            let _ = writeln!(s, "the earlier version is kept as {}", c.kept);
            section(&mut s, "changed", &c.changes, "changes");
        }
        for o in &self.originals {
            let line = format!(
                "original {}: {} -> {} (sha256 {}){}",
                if o.outside { "copied" } else { "filed" },
                o.from,
                o.to,
                o.sha256.get(..12).unwrap_or(&o.sha256),
                if o.outside {
                    "; the original stayed where it is, unchanged"
                } else {
                    ""
                }
            );
            let _ = writeln!(s, "{}", one(&line));
        }
        if let Some(v) = &self.first_vault {
            let _ = writeln!(
                s,
                "folder created: {v}/, the first one here - say so to the person in one line"
            );
        }
        for c in &self.corrections {
            let _ = writeln!(s, "set: {}", one(c));
        }
        for w in &self.warnings {
            let _ = writeln!(s, "warning: {}", one(w));
        }
        for r in self.recovered.summary_lines() {
            let _ = writeln!(s, "recovered first: {r}");
        }
        let check = self.check.render_text();
        // Skip the check's first two lines (id and verdict): the write is done.
        for line in check.lines().skip(2) {
            let _ = writeln!(s, "{line}");
        }
        if !self.check.conflicts.is_empty() {
            let _ = writeln!(
                s,
                "put each conflict to the person; the card shows them as DISPUTED until settled"
            );
        }
        let _ = writeln!(
            s,
            "next: report to the person; mark reviewed only after their explicit ok"
        );
        s
    }
}

/// Why a write did not happen.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum WriteError {
    /// Refused before anything was changed (apart from the recovery of an
    /// earlier interrupted write, listed in `recovered`).
    #[error("refused, nothing was changed: {}", crate::error::joined(.reasons))]
    Refused {
        reasons: Vec<String>,
        plan: Option<Box<WritePlan>>,
        recovered: RecoveryReport,
    },
    /// A step failed; the earlier steps were undone (see `undo_problems`).
    #[error("failed at {step}: {error}; {}", undo_text(.undo_problems))]
    Failed {
        step: String,
        error: String,
        undo_problems: Vec<String>,
    },
    #[error(transparent)]
    Intake(#[from] IntakeError),
}

impl WriteError {
    /// The refusal as a list with what to do next; other errors as their message.
    pub fn render_text(&self) -> String {
        match self {
            WriteError::Refused {
                reasons, recovered, ..
            } => {
                let mut s = String::from("refused, nothing was changed:\n");
                for r in reasons.iter().take(MAX_SECTION) {
                    s.push_str("  - ");
                    s.push_str(&europenny_facts::one_line(r));
                    s.push('\n');
                }
                if reasons.len() > MAX_SECTION {
                    s.push_str(&format!(
                        "  ... {} more reasons; sheet_check with format json lists all\n",
                        reasons.len() - MAX_SECTION
                    ));
                }
                s.push_str(refusal_hint(reasons));
                s.push('\n');
                for r in recovered.summary_lines() {
                    s.push_str("before this, europenny recovered an interrupted write: ");
                    s.push_str(&r);
                    s.push('\n');
                }
                s
            }
            other => format!("{other}\n"),
        }
    }
}

/// A refusal about the file system rather than the draft: a link, a file
/// where a folder belongs, an unreadable file, the lock, a leftover.
pub(crate) fn is_path_problem(reason: &str) -> bool {
    [
        NOT_THE_INBOX,
        "is a link",
        "a link or a file",
        "is not a folder",
        "does not resolve",
        "no inbox folder",
        "cannot read `",
        "left from an earlier write",
        "write lock",
        "check that the data folder is writable",
    ]
    .iter()
    .any(|p| reason.contains(p))
}

/// What to do about a refusal: wait for a running write, check a path, or
/// fix the draft.
pub(crate) fn refusal_hint(reasons: &[String]) -> &'static str {
    if reasons.iter().any(|r| r.starts_with(crate::lock::BUSY)) {
        return "another europenny write is running: wait until it has finished, then call again; the draft itself may be fine";
    }
    let paths = reasons.iter().filter(|r| is_path_problem(r)).count();
    if paths > 0 && paths == reasons.len() {
        "check the named path in the data folder (a link, a file where a folder belongs, a leftover, or missing permissions); the draft itself may be fine"
    } else if paths > 0 {
        "fix the draft or the arguments, and check the named paths; the check shows the draft's problems"
    } else {
        "fix the draft or the arguments; the check shows the draft's problems"
    }
}

fn undo_text(p: &[String]) -> String {
    if p.is_empty() {
        "everything was undone: the inbox and the vault are as before".to_string()
    } else {
        format!("NOT everything could be undone: {}", p.join("; "))
    }
}

// ------------------------------------------------------------------ faults

/// Failure injection for tests: a named step fails as if the disk had.
#[cfg(test)]
pub(crate) mod faults {
    use std::cell::RefCell;

    thread_local! {
        static AT: RefCell<Option<String>> = const { RefCell::new(None) };
    }

    pub fn set(point: Option<&str>) {
        AT.with(|a| *a.borrow_mut() = point.map(str::to_string));
    }

    pub fn hit(point: &str) -> bool {
        AT.with(|a| a.borrow().as_deref() == Some(point))
    }

    type Hook = (String, Box<dyn FnMut()>);

    thread_local! {
        static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
    }

    /// Run `f` when the checkpoint `point` is reached (another program
    /// acting in the middle of an operation).
    pub fn hook(point: &str, f: impl FnMut() + 'static) {
        HOOK.with(|h| *h.borrow_mut() = Some((point.to_string(), Box::new(f))));
    }

    pub fn clear_hook() {
        HOOK.with(|h| *h.borrow_mut() = None);
    }

    pub(crate) fn run_hook(point: &str) {
        HOOK.with(|h| {
            if let Some((p, f)) = h.borrow_mut().as_mut()
                && p == point
            {
                f();
            }
        });
    }
}

pub(crate) fn fault(point: &str) -> std::io::Result<()> {
    #[cfg(test)]
    if faults::hit(point) {
        return Err(std::io::Error::other(format!(
            "injected failure at {point}"
        )));
    }
    let _ = point;
    Ok(())
}

// ------------------------------------------------------------------ plan

/// The suffix of an original's target name: its extension in lowercase when
/// that is letters and digits only, at most ten; `.bin` when it has none or
/// an odd one (never a name ending in a dot). An extension the sheet loader
/// reads (`.md`) gets `.txt` added, so a filed original is never read as a sheet.
fn target_ext(name: &str) -> String {
    let ext = Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .filter(|e| !e.is_empty() && e.len() <= 10 && e.chars().all(|c| c.is_ascii_alphanumeric()));
    match ext.as_deref() {
        Some("md") => ".md.txt".to_string(),
        Some(e) => format!(".{e}"),
        None => ".bin".to_string(),
    }
}

/// Resolve one original the session named: a regular file in the inbox, or,
/// named by its absolute path, one anywhere else where the rules of
/// `outside.rs` and the settings allow it. The canonical path, and the path
/// in the inbox, `None` for a file outside it.
fn resolve_original(
    cfg: &IntakeConfig,
    root_canon: &Path,
    given: &str,
) -> Result<(PathBuf, Option<InboxPath>), String> {
    if !is_absolute_text(given) {
        let at = InboxPath::given(given, &cfg.inbox_dir)?;
        return resolve_in_inbox(cfg, root_canon, given, &at).map(|(p, at)| (p, Some(at)));
    }
    if !cfg.person_present {
        return Err(format!(
            "`{given}` is not named inside the inbox {}/, and this runs without the person (a read-only or unattended server, or a reading run), where only inbox files are filed; leave it for a chat with the person",
            cfg.inbox_dir
        ));
    }
    match locate(cfg, given)? {
        Place::Inbox(at) => {
            let (p, at) = resolve_in_inbox(cfg, root_canon, given, &at)?;
            // The file taken is the file named; checked by every plan, so
            // before hashing and again under the write lock.
            if !std::fs::canonicalize(given.trim()).is_ok_and(|c| crate::safety::same_place(&c, &p))
            {
                return Err(format!(
                    "`{given}` is not the file {} that would be filed; nothing is moved",
                    at.rel(&cfg.inbox_dir)
                ));
            }
            Ok((p, Some(at)))
        }
        Place::Outside(p) => Ok((p, None)),
    }
}

/// True for the person's own folder of an inbox name, which europenny left
/// alone and which is no vault to offer.
fn own_inbox(name: &str) -> bool {
    let name = name.to_lowercase();
    name == NEW_INBOX || name == Folders::default().inbox || name.starts_with(OWN_INBOX)
}

/// The id of the sheet the file `abs` belongs to: one that lists it under
/// `originals`, or one beside it in a sheets folder that names it by its own
/// name (`<id>.pdf`, `<id>-2.pdf`), readable or not.
fn sheet_of(cfg: &IntakeConfig, base: &FactBase, root: &Path, abs: &Path) -> Option<String> {
    let rel = shown(abs.strip_prefix(root).ok()?);
    let lower = rel.to_lowercase();
    if let Some(s) = base
        .sheets()
        .iter()
        .find(|s| s.originals.iter().any(|o| o.file.to_lowercase() == lower))
    {
        return Some(s.id.clone());
    }
    let segs: Vec<&str> = rel.split('/').collect();
    if segs.len() < 3 || !segs[1].eq_ignore_ascii_case(cfg.facts.sheets_dir()) {
        return None;
    }
    let stem = abs.file_stem()?.to_str()?;
    let page = stem
        .rsplit_once('-')
        .filter(|(_, n)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
        .map(|(s, _)| s);
    [Some(stem), page]
        .into_iter()
        .flatten()
        .find(|s| std::fs::symlink_metadata(abs.with_file_name(format!("{s}.md"))).is_ok())
        .map(str::to_string)
}

/// The regular file `at` in the inbox (named `given`): no part of the path
/// a link. Its canonical path, and its path in the inbox, spelled as on disk.
fn resolve_in_inbox(
    cfg: &IntakeConfig,
    root_canon: &Path,
    given: &str,
    at: &InboxPath,
) -> Result<(PathBuf, InboxPath), String> {
    let inbox = cfg.inbox_path();
    if is_link(&inbox) {
        return Err(format!(
            "the inbox {}/ is a link; it must be a folder",
            cfg.inbox_dir
        ));
    }
    let inbox_canon = &canonical_inside(root_canon, &inbox).map_err(|_| {
        format!(
            "there is no inbox folder {}/ in the data folder, so `{given}` is not in it; ask the person where the file is",
            cfg.inbox_dir
        )
    })?;
    if at.linked(&inbox) {
        return Err(format!(
            "`{given}` is a link or lies behind one; put the file itself into the inbox"
        ));
    }
    let abs = at.abs(&inbox);
    let meta = std::fs::symlink_metadata(&abs).map_err(|_| {
        format!(
            "`{given}` is not in the inbox {}/; call inbox for the names, or ask the person where the file is",
            cfg.inbox_dir
        )
    })?;
    if !meta.is_file() {
        return Err(format!("`{given}` is not a file"));
    }
    let canon = canonical_inside(inbox_canon, &abs)
        .map_err(|_| format!("`{given}` lies outside the inbox; only inbox files can be filed"))?;
    let at = InboxPath::canonical(inbox_canon, &canon).unwrap_or_else(|| Ok(at.clone()))?;
    Ok((canon, at))
}

/// Prepare the sheet text: `reviewed: false`, `source` when empty, the
/// `originals` list. Returns the text and what was changed.
fn prepare_text(
    cfg: &IntakeConfig,
    draft: &str,
    originals: &[PlannedOriginal],
) -> Result<(String, Vec<String>), String> {
    let mut text = draft.to_string();
    let mut corrections = Vec::new();
    // Without known targets (a bad id or vault) there is nothing to record;
    // the refusal names the real reason.
    let originals: &[PlannedOriginal] = if originals.iter().any(|o| o.to.is_empty()) {
        &[]
    } else {
        originals
    };
    let probe = parse_sheet(
        draft,
        &Location {
            vault: "",
            file_stem: "",
            rel_path: "",
        },
        &cfg.facts,
    );
    let Some(sheet) = probe.sheet else {
        // The check reports why; nothing to prepare.
        return Ok((text, corrections));
    };
    match header_has(&text, "reviewed") {
        Ok(true) => {
            let new = set_header_value(&text, "reviewed", "false").map_err(|e| e.to_string())?;
            if new != text {
                let was = match sheet.reviewed {
                    Reviewed::On(d) => d.to_string(),
                    _ => "not false".to_string(),
                };
                corrections.push(format!(
                    "reviewed: false (the draft said {was}; only the person's ok marks a sheet reviewed)"
                ));
                text = new;
            }
        }
        Ok(false) => {
            text = append_header_lines(&text, &["reviewed: false".to_string()])
                .map_err(|e| e.to_string())?;
            corrections.push("reviewed: false (the draft had no `reviewed`)".to_string());
        }
        Err(e) => return Err(e.to_string()),
    }
    if let Some(first) = originals.first()
        && sheet.source.is_empty()
    {
        let value = yaml_quote(&first.to);
        text = if header_has(&text, "source").map_err(|e| e.to_string())? {
            set_header_value(&text, "source", &value).map_err(|e| e.to_string())?
        } else {
            append_header_lines(&text, &[format!("source: {value}")]).map_err(|e| e.to_string())?
        };
        corrections.push(format!("source: {} (the draft left it empty)", first.to));
    }
    if !originals.is_empty() && !header_has(&text, "originals").map_err(|e| e.to_string())? {
        let mut lines = vec!["originals:".to_string()];
        for o in originals {
            lines.push(format!(
                "  - {{file: {}, sha256: {}}}",
                yaml_quote(&o.to),
                o.sha256
            ));
        }
        text = append_header_lines(&text, &lines).map_err(|e| e.to_string())?;
        corrections.push(format!(
            "originals: {} with their SHA-256",
            originals
                .iter()
                .map(|o| o.to.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    Ok((text, corrections))
}

/// Work out a write without changing anything: every refusal is collected,
/// so the session sees all problems at once.
pub fn plan_write(
    cfg: &IntakeConfig,
    base: &FactBase,
    req: &WriteRequest<'_>,
    today: NaiveDate,
) -> Result<WritePlan, IntakeError> {
    let root = cfg.require_data()?;
    let root_canon = std::fs::canonicalize(root).map_err(crate::error::io_err(root))?;
    let mut refusals: Vec<String> = Vec::new();
    for (what, name) in [
        ("the sheets folder setting", cfg.facts.sheets_dir()),
        ("the inbox setting", cfg.inbox_dir.as_str()),
    ] {
        if let Err(e) = check_folder_setting(what, name) {
            refusals.push(e);
        }
    }
    let (id, vault) = draft_id_vault(cfg, req.draft, req.vault);
    // A correction is checked against the base without the sheet it replaces.
    let old = correct::corrected(cfg, base, req, id.as_deref(), vault.as_deref()).cloned();
    let without = old.as_ref().map(|s| base.without_sheet(&s.path));
    let base = without.as_ref().unwrap_or(base);
    // What a write would recover first: its removals do not block the plan.
    let pending = crate::recover::run(cfg, base, false).unwrap_or_default();
    let id_ok = id.as_deref().is_some_and(|i| check_id(i).is_ok());
    let vault_ok = vault
        .as_deref()
        .is_some_and(|v| check_vault(v, &cfg.inbox_dir).is_ok());
    let sheets_ok = refusals.is_empty();
    // The staging folder lies in the inbox, whatever the originals are.
    refusals.extend(cfg.inbox_problem());

    // The inbox and the originals in it.
    let inbox = cfg.inbox_path();
    let mut planned: Vec<PlannedOriginal> = Vec::new();
    // Targets that exist already; left out when the check says the id is taken.
    let mut taken: Vec<String> = Vec::new();
    if req.originals.len() > MAX_ORIGINALS {
        refusals.push(format!(
            "{} originals given; one sheet files at most {MAX_ORIGINALS} - split the document or merge pages into one PDF",
            req.originals.len()
        ));
    } else if !req.originals.is_empty() {
        let filed = filed_hashes(base);
        let n = req.originals.len();
        for (k, given) in req.originals.iter().enumerate() {
            let (abs, at) = match resolve_original(cfg, &root_canon, given) {
                Ok(x) => x,
                Err(e) => {
                    if !refusals.contains(&e) {
                        refusals.push(e);
                    }
                    continue;
                }
            };
            let outside = at.is_none();
            let rel = at
                .as_ref()
                .map_or_else(|| shown(&abs), |a| a.rel(&cfg.inbox_dir));
            if planned.iter().any(|p| p.from_abs == abs) {
                refusals.push(format!("`{given}` is listed twice"));
                continue;
            }
            let size = match std::fs::metadata(&abs) {
                Ok(m) => m.len(),
                Err(e) => {
                    refusals.push(format!("cannot read `{given}`: {e}"));
                    continue;
                }
            };
            if size > cfg.max_original_bytes {
                refusals.push(format!(
                    "`{given}` is {}, above the limit of {} per original; raise the limit (--max-original-mb) if it really is one document",
                    human_size(size),
                    human_size(cfg.max_original_bytes)
                ));
                continue;
            }
            // Hashed in chunks; the file is not held in memory.
            let sha256 = match sha256_file(&abs) {
                Ok(h) => h,
                Err(e) => {
                    refusals.push(format!("cannot read `{given}`: {e}"));
                    continue;
                }
            };
            if outside && let Some(sheet) = sheet_of(cfg, base, &root_canon, &abs) {
                refusals.push(format!(
                    "`{given}` belongs to the sheet {sheet}, so it is filed already; look it up with search"
                ));
                continue;
            }
            // The inbox listing says so for a file in it; nothing else would
            // say it for one outside.
            if outside && let Some(ids) = filed.get(&sha256) {
                refusals.push(format!(
                    "`{given}` is filed already: it is the same file as an original of {}; to correct that sheet while it is unreviewed, write it again with its id and no originals; once it is reviewed, write a new sheet that supersedes it, with no originals and the filed copy as source",
                    ids.join(", ")
                ));
                continue;
            }
            let (to, to_abs) = match (&id, &vault, id_ok && vault_ok && sheets_ok) {
                (Some(i), Some(v), true) => {
                    let name = if n == 1 {
                        format!("{i}{}", target_ext(&rel))
                    } else {
                        format!("{i}-{}{}", k + 1, target_ext(&rel))
                    };
                    let to = format!("{v}/{}/{name}", cfg.facts.sheets_dir());
                    let to_abs = root.join(v).join(cfg.facts.sheets_dir()).join(&name);
                    (to, to_abs)
                }
                _ => (String::new(), PathBuf::new()),
            };
            if !to.is_empty()
                && std::fs::symlink_metadata(&to_abs).is_ok()
                && !pending.cleared.contains(&to_abs)
            {
                taken.push(format!(
                    "{to} already exists; nothing is overwritten - choose another id"
                ));
            }
            planned.push(PlannedOriginal {
                from: rel,
                outside,
                to,
                sha256,
                size,
                at,
                from_abs: abs,
                to_abs,
            });
        }
    }

    // The sheet text and its check on the real base.
    if header_has(req.draft, "originals").unwrap_or(false) {
        refusals.push(
            "remove the `originals` field: europenny fills it when it files the originals".into(),
        );
    }
    let prepared = match &old {
        None => prepare_text(cfg, req.draft, &planned),
        Some(old) => correct::carry_over(req.draft, old).and_then(|(draft, mut said)| {
            let (text, more) = prepare_text(cfg, &draft, &planned)?;
            said.extend(more);
            Ok((text, said))
        }),
    };
    let (text, corrections) = match prepared {
        Ok(x) => x,
        Err(e) => {
            refusals.push(format!("cannot prepare the sheet: {e}"));
            (req.draft.to_string(), Vec::new())
        }
    };
    let mut check = check_text(cfg, base, &text, vault.as_deref(), today, true);
    if old.is_some() {
        // The file of this id is the one being replaced.
        check.problems.retain(|p| p.code != "id_exists");
    }
    // A claim of `full` is held against the pages of the originals, where
    // the tool can count them (PDFs, photos one page each).
    let mut paper: Vec<PathBuf> = planned.iter().map(|p| p.from_abs.clone()).collect();
    if let Some(s) = &old {
        paper.extend(s.originals.iter().map(|o| root.join(&o.file)));
        paper.retain(|p| p.is_file());
    }
    if let Some(read) = check.sheet.as_ref().and_then(|s| s.read.clone())
        && !paper.is_empty()
    {
        let files: Vec<&Path> = paper.iter().map(PathBuf::as_path).collect();
        let total = crate::read_check::page_total(&files);
        let pages_seen = check.sheet.as_ref().and_then(|s| s.pages_seen.clone());
        check.problems.extend(crate::read_check::read_problems(
            &read,
            pages_seen.as_deref(),
            &total,
        ));
    }
    for b in check.blocking() {
        let no_source = b.starts_with("missing required field `source`");
        if no_source && (!req.originals.is_empty() || !id_ok) {
            // europenny sets `source` from the originals; when it could not,
            // another refusal names why. With an unusable id that reason
            // comes first: the id is fixed before anything else.
            continue;
        }
        let b = if planned.is_empty() && no_source {
            format!(
                "{b}: name the document's files as originals (europenny then sets source), or write source: mail:<id> for a mail"
            )
        } else {
            b
        };
        if !refusals.contains(&b) {
            refusals.push(b);
        }
    }

    // The folders written into: plain folders directly in the data folder.
    let mut plan = WritePlan {
        check,
        corrections,
        originals: planned,
        refusals: Vec::new(),
        text,
        vault: vault.clone(),
        first_vault: None,
        corrects: None,
        vault_dir: None,
        sheets_dir: None,
        sheet_abs: None,
        staging: None,
        manifest: None,
    };
    if let (Some(i), Some(v), true) = (&id, &vault, id_ok && vault_ok && sheets_ok) {
        let vault_dir = root.join(v);
        let sheets_dir = vault_dir.join(cfg.facts.sheets_dir());
        if let Some(real) = spelling_on_disk(root, v) {
            refusals.push(format!(
                "the vault is spelled `{real}` on disk, not `{v}`; write vault: {real}"
            ));
        }
        match std::fs::symlink_metadata(&vault_dir) {
            Err(_) if req.create_vault => {}
            Err(_) => match default_roots(root, &cfg.inbox_dir) {
                Ok(known) if known.iter().all(|n| own_inbox(n)) => {
                    // The first one needs no permission, so no warning.
                    plan.check.problems.retain(|p| p.code != "new_vault");
                    plan.first_vault = Some(v.clone());
                }
                Ok(mut known) => {
                    known.retain(|n| !own_inbox(n));
                    let more = known.len().saturating_sub(MAX_SECTION);
                    let more = if more > 0 {
                        format!(" and {more} more")
                    } else {
                        String::new()
                    };
                    refusals.push(format!(
                        "the vault `{v}` does not exist; the data folder has {}{more}: use the one that fits, or ask the person and write with new_vault to create another",
                        known
                            .iter()
                            .take(MAX_SECTION)
                            .map(String::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
                Err(e) => refusals.push(format!("the vault `{v}` does not exist: {e}")),
            },
            Ok(m) if m.file_type().is_symlink() => {
                refusals.push(format!(
                    "the vault `{v}` is a link; europenny writes only into real folders"
                ));
            }
            Ok(m) if !m.is_dir() => refusals.push(format!("`{v}` is not a folder")),
            Ok(_) => match canonical_inside(&root_canon, &vault_dir) {
                Ok(c) if c.parent() == Some(root_canon.as_path()) => {}
                _ => refusals.push(format!(
                    "the vault `{v}` does not resolve to a folder of the data folder"
                )),
            },
        }
        match std::fs::symlink_metadata(&sheets_dir) {
            Err(_) => {}
            Ok(m) if m.file_type().is_symlink() || !m.is_dir() => refusals.push(format!(
                "{} is a link or a file; europenny writes only into real folders",
                shown(Path::new(&format!("{v}/{}", cfg.facts.sheets_dir())))
            )),
            Ok(_) => {
                let ok = match (
                    std::fs::canonicalize(&sheets_dir),
                    std::fs::canonicalize(&vault_dir),
                ) {
                    (Ok(s), Ok(vd)) => {
                        s.parent() == Some(vd.as_path()) && s.starts_with(&root_canon)
                    }
                    _ => false,
                };
                if !ok {
                    refusals.push(format!(
                        "{v}/{} does not resolve to a folder inside the vault",
                        cfg.facts.sheets_dir()
                    ));
                }
            }
        }
        let sheet_abs = sheets_dir.join(format!("{i}.md"));
        if let Some(old) = &old {
            let changes = plan.check.sheet.as_ref();
            let changes = changes.map_or(Ok(Vec::new()), |new| correct::changes(old, new));
            match changes.and_then(|c| correct::plan(&root_canon, old, &sheet_abs, c)) {
                Ok(c) => plan.corrects = Some(c),
                Err(e) => refusals.push(e),
            }
        } else if std::fs::symlink_metadata(&sheet_abs).is_ok()
            && !pending.cleared.contains(&sheet_abs)
        {
            taken.push(format!(
                "{v}/{}/{i}.md already exists; nothing is overwritten - choose another id",
                cfg.facts.sheets_dir()
            ));
        }
        // The staging folder holds the manifest, so the inbox must be a real folder.
        match std::fs::symlink_metadata(&inbox) {
            Ok(m) if m.file_type().is_symlink() || is_link(&inbox) || !m.is_dir() => {
                refusals.push(format!(
                    "the inbox {}/ is a link or a file; it must be a folder",
                    cfg.inbox_dir
                ));
            }
            _ => {}
        }
        let staging = inbox.join(format!("{STAGING_PREFIX}{i}"));
        if std::fs::symlink_metadata(&staging).is_ok() {
            // A write recovers this first; only what recovery leaves for a
            // person stops it.
            let shown_st = format!("{}/{STAGING_PREFIX}{i}", cfg.inbox_dir);
            let left = pending
                .leftovers
                .iter()
                .any(|l| l.path == shown_st && l.state == LeftoverState::NeedsLook);
            if left {
                refusals.push(format!(
                    "{shown_st} is left from an earlier write that did not finish and needs a look; run intake_recover and follow what it says"
                ));
            }
        }
        let sheet_rel = format!("{v}/{}/{i}.md", cfg.facts.sheets_dir());
        let mut manifest = Manifest::new(
            i,
            &sheet_rel,
            &europenny_facts::sha256_hex(plan.text.as_bytes()),
        );
        for (k, o) in plan.originals.iter().enumerate() {
            let file = o.from.rsplit('/').next().unwrap_or_default();
            manifest.originals.push(ManifestOriginal {
                source: o.from.clone(),
                staged: if o.outside {
                    String::new()
                } else {
                    format!("{}-{file}", k + 1)
                },
                outside: o.outside,
                sha256: o.sha256.clone(),
                size: o.size,
                target: o.to.clone(),
                tmp: tmp_of(&o.to),
            });
        }
        plan.manifest = Some(manifest);
        plan.staging = Some(staging);
        plan.vault_dir = Some(vault_dir);
        plan.sheets_dir = Some(sheets_dir);
        plan.sheet_abs = Some(sheet_abs);
    }
    // A taken id is said once: the check's reason covers its files.
    let id_taken = plan.check.problems.iter().any(|p| p.code == "id_exists");
    if !id_taken {
        for t in taken {
            if !refusals.contains(&t) {
                refusals.push(t);
            }
        }
    }
    plan.refusals = refusals;
    Ok(plan)
}

// ------------------------------------------------------------------ execute

enum Undo {
    RemoveFile(PathBuf),
    RemoveDir(PathBuf),
    /// The manifest and the staging folder: they stay while a file is in it,
    /// so recovery knows where the file belongs.
    Staging(PathBuf),
    Unstage {
        staged: PathBuf,
        back: InboxPath,
    },
}

fn run_undo(cfg: &IntakeConfig, journal: Vec<Undo>) -> Vec<String> {
    let mut problems = Vec::new();
    let mut stuck = false;
    for u in journal.into_iter().rev() {
        let (p, r) = match u {
            Undo::Staging(_) if stuck => continue,
            Undo::Staging(p) if p.is_dir() => (p.clone(), std::fs::remove_dir(&p)),
            Undo::RemoveDir(p) => (p.clone(), std::fs::remove_dir(&p)),
            Undo::RemoveFile(p) | Undo::Staging(p) => (p.clone(), std::fs::remove_file(&p)),
            Undo::Unstage { staged, back } => {
                let place = back.rel(&cfg.inbox_dir);
                match put_back(&cfg.inbox_path(), &back, &staged) {
                    Ok(now) if now == back => {}
                    Ok(now) => problems.push(format!(
                        "{place} is now {}, as its place is taken or cannot be used",
                        now.rel(&cfg.inbox_dir)
                    )),
                    Err(e) => {
                        stuck = true;
                        problems.push(format!(
                            "could not move {} back to {place}: {e}; it stays in the staging folder until intake_recover puts it back",
                            shown(&staged)
                        ));
                    }
                }
                continue;
            }
        };
        if let Err(e) = r {
            problems.push(format!("could not remove {}: {e}", shown(&p)));
        }
    }
    problems
}

/// A point where a write can be stopped from outside, for the tests that
/// kill a real write: with `EUROPENNY_TEST_PAUSE_AT=<point>` in the
/// environment the write reports on stderr and waits there for five
/// minutes. In unit tests, `crash:<point>` makes it panic there without
/// undoing anything, as a killed process would.
pub(crate) fn checkpoint(point: &str) {
    #[cfg(test)]
    {
        faults::run_hook(point);
        if faults::hit(&format!("crash:{point}")) {
            panic!("injected crash at {point}");
        }
    }
    if std::env::var("EUROPENNY_TEST_PAUSE_AT").is_ok_and(|p| p == point) {
        eprintln!("europenny: paused at {point} (EUROPENNY_TEST_PAUSE_AT)");
        std::thread::sleep(std::time::Duration::from_secs(300));
    }
}

/// What `place_file` copies: bytes in memory (the sheet) or a file, which is
/// read in chunks.
enum Source<'a> {
    Bytes(&'a [u8]),
    File(&'a Path),
}

/// Copy `source` to `target` without ever overwriting: a hidden temporary
/// file is written in chunks while the bytes are hashed, flushed and read
/// back; both hashes must equal `sha256`. Then the target name is reserved
/// with create-new and the temporary file renamed onto it. On failure
/// nothing of it is left. `changed` is the message for a source whose hash
/// is not `sha256`.
fn place_file(
    source: Source<'_>,
    sha256: &str,
    target: &Path,
    label: &str,
    changed: &str,
) -> Result<(), String> {
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = target.with_file_name(format!(".{name}{TMP_SUFFIX}"));
    let shown_t = shown(target);
    // Only a temporary file this call created is ever removed: when the
    // exclusive creation fails, the name belongs to someone else.
    let mut created = false;
    let mut write_tmp = || -> std::io::Result<String> {
        fault(&format!("copy:{label}"))?;
        let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        created = true;
        let (h, _) = match source {
            Source::Bytes(b) => sha256_copy(&mut &b[..], &mut f)?,
            Source::File(p) => sha256_copy(&mut File::open(p)?, &mut f)?,
        };
        f.sync_all()?;
        Ok(h)
    };
    let copied = match write_tmp() {
        Ok(h) => h,
        Err(e) => {
            if created {
                let _ = std::fs::remove_file(&tmp);
            }
            return Err(format!("cannot write {shown_t}: {e}"));
        }
    };
    if copied != sha256 || fault(&format!("change:{label}")).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return Err(changed.to_string());
    }
    let back = sha256_file(&tmp);
    let corrupted = fault(&format!("verify:{label}")).is_err();
    match back {
        Ok(h) if h == sha256 && !corrupted => {}
        Ok(_) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!(
                "the copy for {shown_t} does not have the SHA-256 of the source; nothing was filed"
            ));
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("cannot read back {shown_t}: {e}"));
        }
    }
    let reserve = fault(&format!("reserve:{label}"))
        .and_then(|()| OpenOptions::new().write(true).create_new(true).open(target));
    if let Err(e) = reserve {
        let _ = std::fs::remove_file(&tmp);
        return Err(if e.kind() == std::io::ErrorKind::AlreadyExists {
            format!(
                "{shown_t} already exists; another write of this id is in progress or completed - nothing is overwritten"
            )
        } else {
            format!("cannot create {shown_t}: {e}")
        });
    }
    checkpoint(&format!("reserved:{label}"));
    if let Err(e) = std::fs::rename(&tmp, target) {
        let _ = std::fs::remove_file(target);
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("cannot move the copy to {shown_t}: {e}"));
    }
    Ok(())
}

fn execute(
    plan: WritePlan,
    cfg: &IntakeConfig,
    recovered: RecoveryReport,
    lock: Option<&WriteLock>,
) -> Result<WriteOutcome, WriteError> {
    let (Some(vault_dir), Some(sheets_dir), Some(sheet_abs), Some(staging), Some(manifest)) = (
        &plan.vault_dir,
        &plan.sheets_dir,
        &plan.sheet_abs,
        &plan.staging,
        &plan.manifest,
    ) else {
        return Err(WriteError::Refused {
            reasons: vec!["the target folder could not be worked out".into()],
            plan: Some(Box::new(plan)),
            recovered,
        });
    };
    if let Some(c) = &plan.corrects {
        correct::replace(cfg, c, sheet_abs, &plan.text, lock).map_err(|error| {
            WriteError::Failed {
                step: "correcting the sheet".into(),
                error,
                undo_problems: Vec::new(),
            }
        })?;
        return Ok(WriteOutcome {
            id: plan.check.id.clone().unwrap_or_default(),
            subject: plan.check.subject.clone().unwrap_or_default(),
            sheet: plan.check.path.clone().unwrap_or_default(),
            originals: Vec::new(),
            corrections: plan.corrections,
            first_vault: None,
            corrects: plan.corrects,
            check: plan.check,
            warnings: Vec::new(),
            recovered,
        });
    }
    let mut journal: Vec<Undo> = Vec::new();
    let fail = |journal: Vec<Undo>, step: &str, error: String| WriteError::Failed {
        step: step.to_string(),
        error,
        undo_problems: run_undo(cfg, journal),
    };
    // The staging folder and its manifest come before anything else is
    // created or moved: recovery acts only on what the manifest lists.
    let inbox = cfg.inbox_path();
    if !inbox.exists() {
        if let Err(e) = fault("inbox").and_then(|()| std::fs::create_dir(&inbox)) {
            return Err(fail(
                journal,
                "preparing the inbox",
                format!("{}: {e}", shown(&inbox)),
            ));
        }
        journal.push(Undo::RemoveDir(inbox.clone()));
    }
    if let Err(e) = fault("staging").and_then(|()| std::fs::create_dir(staging)) {
        let msg = if e.kind() == std::io::ErrorKind::AlreadyExists {
            format!(
                "{} exists: another write of this id is in progress or completed",
                shown(staging.strip_prefix(&cfg.data_dir).unwrap_or(staging))
            )
        } else {
            format!("{}: {e}", shown(staging))
        };
        return Err(fail(journal, "preparing the inbox", msg));
    }
    journal.push(Undo::Staging(staging.clone()));
    checkpoint("staging");
    let manifest_abs = staging.join(MANIFEST);
    let json = manifest.to_json();
    if let Err(e) = place_file(
        Source::Bytes(json.as_bytes()),
        &europenny_facts::sha256_hex(json.as_bytes()),
        &manifest_abs,
        "manifest",
        "the manifest changed while it was written",
    ) {
        return Err(fail(journal, "writing the manifest", e));
    }
    journal.push(Undo::Staging(manifest_abs.clone()));
    checkpoint("manifest");
    // Folders.
    for dir in [vault_dir, sheets_dir] {
        if dir.exists() {
            continue;
        }
        if let Err(e) = fault("dir").and_then(|()| std::fs::create_dir(dir)) {
            return Err(fail(
                journal,
                "creating folders",
                format!("{}: {e}", shown(dir)),
            ));
        }
        journal.push(Undo::RemoveDir(dir.clone()));
    }
    // Move the inbox files aside: from here on nobody can change what is
    // filed, and a locked file fails while everything can be undone.
    // An original from outside is only read, by the copy below.
    let mut staged: Vec<Option<PathBuf>> = Vec::new();
    for (k, (o, m)) in plan.originals.iter().zip(&manifest.originals).enumerate() {
        let Some(at) = &o.at else {
            staged.push(None);
            continue;
        };
        let target = staging.join(&m.staged);
        if let Err(e) =
            fault(&format!("stage:{k}")).and_then(|()| std::fs::rename(&o.from_abs, &target))
        {
            return Err(fail(
                journal,
                "moving the original out of the inbox",
                format!("{}: {e} (is it open in another program?)", o.from),
            ));
        }
        journal.push(Undo::Unstage {
            staged: target.clone(),
            back: at.clone(),
        });
        staged.push(Some(target));
    }
    checkpoint("staged");
    // Originals from the staging folder or from outside, then the sheet.
    for (k, (o, from)) in plan.originals.iter().zip(&staged).enumerate() {
        let changed = format!(
            "{} changed after it was read (its SHA-256 is no longer {}); nothing was filed - check the file and write again",
            o.from,
            o.sha256.get(..12).unwrap_or(&o.sha256)
        );
        if let Err(e) = place_file(
            Source::File(from.as_deref().unwrap_or(&o.from_abs)),
            &o.sha256,
            &o.to_abs,
            &k.to_string(),
            &changed,
        ) {
            return Err(fail(journal, "copying an original", e));
        }
        journal.push(Undo::RemoveFile(o.to_abs.clone()));
        checkpoint(&format!("copied:{k}"));
    }
    if let Err(e) = place_file(
        Source::Bytes(plan.text.as_bytes()),
        &manifest.sheet_sha256,
        sheet_abs,
        "sheet",
        "the sheet text changed while it was written",
    ) {
        return Err(fail(journal, "writing the sheet", e));
    }
    journal.push(Undo::RemoveFile(sheet_abs.clone()));
    checkpoint("written");
    // The lock must still be ours: else another writer may run beside this
    // one, and the write is undone instead of committed.
    if let Some(Err(e)) = lock.map(|l| l.verify("commit")) {
        return Err(fail(journal, "checking the write lock", e));
    }
    // Done: nothing below undoes the write. A staged file is deleted only
    // when it still has the hash of its filed copy.
    let mut warnings = Vec::new();
    for (k, (o, p)) in plan.originals.iter().zip(&staged).enumerate() {
        let Some(p) = p else {
            continue;
        };
        let shown_p = shown(p.strip_prefix(&cfg.data_dir).unwrap_or(p));
        let now = fault("rehash").and_then(|()| sha256_file(p));
        match now {
            Ok(h) if h == o.sha256 => {
                if let Err(e) = fault("commit").and_then(|()| std::fs::remove_file(p)) {
                    warnings.push(format!(
                        "the filed original's inbox copy {shown_p} could not be deleted ({e}); intake_recover clears it later"
                    ));
                }
            }
            Ok(_) => warnings.push(format!(
                "{shown_p} changed after it was filed as {}; it is kept, intake_recover reports it",
                o.to
            )),
            Err(e) => warnings.push(format!(
                "{shown_p} could not be read again ({e}); it is kept, intake_recover reports it"
            )),
        }
        checkpoint(&format!("committed:{k}"));
    }
    if warnings.is_empty() {
        let removed =
            std::fs::remove_file(&manifest_abs).and_then(|()| std::fs::remove_dir(staging));
        if let Err(e) = removed {
            warnings.push(format!(
                "could not remove {}: {e}; intake_recover clears it later",
                shown(staging.strip_prefix(&cfg.data_dir).unwrap_or(staging))
            ));
        }
    }
    let sheet = plan.check.path.clone().unwrap_or_default();
    Ok(WriteOutcome {
        id: plan.check.id.clone().unwrap_or_default(),
        subject: plan.check.subject.clone().unwrap_or_default(),
        sheet,
        originals: plan.originals,
        corrections: plan.corrections,
        first_vault: plan.first_vault,
        corrects: None,
        check: plan.check,
        warnings,
        recovered,
    })
}

/// File a sheet and its originals, all or nothing (see the module docs).
/// Takes the data folder's write lock and first recovers what an earlier
/// interrupted write left behind. Unchecked: no receipt is compared; the
/// CLI's `--unchecked` and tests. Sessions write with
/// [`write_sheet_checked`].
pub fn write_sheet(
    cfg: &IntakeConfig,
    req: &WriteRequest<'_>,
    today: NaiveDate,
) -> Result<WriteOutcome, WriteError> {
    write_sheet_checked(cfg, req, today, None)
}

/// [`write_sheet`] that, with a receipt from `sheet_check`, refuses under the
/// write lock, right before filing, when the draft or any original is no
/// longer what was checked, naming which.
pub fn write_sheet_checked(
    cfg: &IntakeConfig,
    req: &WriteRequest<'_>,
    today: NaiveDate,
    checked: Option<&str>,
) -> Result<WriteOutcome, WriteError> {
    let root = cfg.require_data()?;
    let stale = |plan: &WritePlan| {
        checked.and_then(|r| {
            receipt_problem(
                r,
                req.draft,
                plan.vault.as_deref().unwrap_or_default(),
                &plan.receipt_originals(),
            )
        })
    };
    let (id, _) = draft_id_vault(cfg, req.draft, req.vault);
    let refused = |e: String| WriteError::Refused {
        reasons: vec![e],
        plan: None,
        recovered: RecoveryReport::default(),
    };
    // Checked before the lock: a draft that is refused leaves no lock file,
    // no holder file and no recovery run behind. Only when there is nothing
    // to recover, as a recovery could change the verdict; under the lock
    // the plan is made again.
    {
        let base = cfg.load_base()?;
        if crate::recover::run(cfg, &base, false)?.is_clean() {
            let plan = plan_write(cfg, &base, req, today)?;
            if !plan.can_write() {
                return Err(WriteError::Refused {
                    reasons: plan.refusals.clone(),
                    plan: Some(Box::new(plan)),
                    recovered: RecoveryReport::default(),
                });
            }
            if let Some(why) = stale(&plan) {
                return Err(refused(why));
            }
        }
    }
    let lock = WriteLock::acquire(root, id.as_deref()).map_err(refused)?;
    checkpoint("locked");
    let base = cfg.load_base()?;
    lock.verify("recover").map_err(refused)?;
    let mut recovered = crate::recover::run(cfg, &base, true)?;
    let w = crate::recover::journal_report(&lock, cfg, &recovered);
    recovered.warnings.extend(w);
    let base = cfg.load_base()?;
    let plan = plan_write(cfg, &base, req, today)?;
    if !plan.can_write() {
        return Err(WriteError::Refused {
            reasons: plan.refusals.clone(),
            plan: Some(Box::new(plan)),
            recovered,
        });
    }
    // The last look before filing, under the lock: the files are hashed
    // again by this plan, and the copy verifies against these hashes.
    if let Some(why) = stale(&plan) {
        return Err(WriteError::Refused {
            reasons: vec![why],
            plan: None,
            recovered,
        });
    }
    let plan_id = plan.check.id.clone().unwrap_or_default();
    let result = execute(plan, cfg, recovered, Some(&lock));
    let entry = match &result {
        Ok(out) => {
            let sheet_abs = out
                .sheet
                .split('/')
                .fold(root.to_path_buf(), |p, s| p.join(s));
            let sha = europenny_facts::sha256_file(&sheet_abs).unwrap_or_default();
            let mut e = JournalEntry::new(
                "sheet_write",
                if out.exit_code() > 0 {
                    "ok_with_warnings"
                } else {
                    "ok"
                },
            )
            .id(out.id.clone())
            .path(out.sheet.clone(), sha);
            for o in &out.originals {
                e = e.path(format!("{} -> {}", o.from, o.to), o.sha256.clone());
            }
            let corrected = out.corrects.as_ref().map(Correction::said);
            let corrected = corrected.unwrap_or_default();
            e.detail(format!(
                "subject {}{corrected}; {} conflicts, {} warnings",
                out.subject,
                out.check.conflicts.len(),
                out.warnings.len()
                    + out
                        .check
                        .structure
                        .iter()
                        .filter(|f| f.severity == europenny_facts::Severity::Warning)
                        .count()
            ))
        }
        Err(e) => JournalEntry::new("sheet_write", "failed")
            .id(plan_id)
            .detail(e.to_string().chars().take(400).collect::<String>()),
    };
    let warning = crate::journal::note(&lock, root, &entry);
    result.map(|mut out| {
        out.warnings.extend(warning);
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{data_copy, draft, tree_digest};
    use europenny_facts::sha256_hex;

    fn d(s: &str) -> NaiveDate {
        europenny_facts::parse_iso_date(s).unwrap()
    }

    const TODAY: &str = "2026-12-04";
    const P1: &str = "eingang/2026-11-28-fitness-brief.jpg";
    const P2: &str = "eingang/2026-11-28-fitness-brief-2.jpg";

    fn originals(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn req<'a>(draft: &'a str, o: &'a [String]) -> WriteRequest<'a> {
        WriteRequest {
            draft,
            vault: None,
            originals: o,
            create_vault: false,
        }
    }

    /// Run a write that must not happen and prove the folder is untouched.
    fn refused_untouched(root: &Path, r: &WriteRequest<'_>) -> WriteError {
        let before = tree_digest(root);
        let cfg = IntakeConfig::new(root);
        let e = write_sheet(&cfg, r, d(TODAY)).expect_err("must not write");
        assert_eq!(tree_digest(root), before, "the data folder changed: {e}");
        e
    }

    /// Review: a refused draft took the lock first. It is checked before:
    /// no lock file, no holder file, no run log line.
    #[test]
    fn a_refused_draft_leaves_no_lock_behind() {
        let tmp = data_copy();
        let root = tmp.path();
        let o = originals(&[P1]);
        let _ = std::fs::remove_file(root.join(crate::lock::LOCK_FILE));
        let _ = std::fs::remove_file(root.join(crate::lock::HOLDER_FILE));
        let log = std::fs::read(root.join(crate::journal::JOURNAL_FILE)).ok();
        refused_untouched(root, &req(&draft("broken.md"), &o));
        assert!(!root.join(crate::lock::LOCK_FILE).exists());
        assert!(!root.join(crate::lock::HOLDER_FILE).exists());
        assert_eq!(
            std::fs::read(root.join(crate::journal::JOURNAL_FILE)).ok(),
            log
        );
    }

    #[test]
    fn writes_sheet_and_originals_and_empties_the_inbox() {
        let tmp = data_copy();
        let cfg = IntakeConfig::new(tmp.path());
        let text = draft("gym-price-letter.md");
        let o = originals(&[P1, P2]);
        let page1 = std::fs::read(tmp.path().join(P1)).unwrap();
        let out = write_sheet(&cfg, &req(&text, &o), d(TODAY)).unwrap();
        assert_eq!(
            out.sheet,
            "vertraege/akten/2026-11-28-beispiel-fitness-beitrag.md"
        );
        assert_eq!(
            out.originals[0].to,
            "vertraege/akten/2026-11-28-beispiel-fitness-beitrag-1.jpg"
        );
        assert_eq!(
            out.originals[1].to,
            "vertraege/akten/2026-11-28-beispiel-fitness-beitrag-2.jpg"
        );
        assert!(!tmp.path().join(P1).exists() && !tmp.path().join(P2).exists());
        assert_eq!(
            std::fs::read(tmp.path().join(&out.originals[0].to)).unwrap(),
            page1
        );
        assert!(
            !tmp.path()
                .join("eingang")
                .join(format!(
                    "{STAGING_PREFIX}2026-11-28-beispiel-fitness-beitrag"
                ))
                .exists()
        );
        let written = std::fs::read_to_string(tmp.path().join(&out.sheet)).unwrap();
        // The draft is kept as written, with the fields europenny sets.
        let head_end = text.find("deadlines:").unwrap();
        assert!(written.starts_with(&text[..head_end]), "{written}");
        assert!(
            written.contains(
                "source: \"vertraege/akten/2026-11-28-beispiel-fitness-beitrag-1.jpg\"\n"
            )
        );
        assert!(written.contains(&format!("  - {{file: \"vertraege/akten/2026-11-28-beispiel-fitness-beitrag-1.jpg\", sha256: {}}}\n", sha256_hex(&page1))));
        assert!(written.ends_with("---\nSynthetic draft. The gym letter states 49.90 a month; the membership sheet says 44.90.\n"));
        // The conflict is surfaced, not blocking.
        assert_eq!(out.check.conflicts.len(), 1);
        assert_eq!(out.exit_code(), 1);
        assert!(
            out.render_text()
                .contains("put each conflict to the person")
        );
        // The real loader reads it back cleanly, with the originals.
        let base = cfg.load_base().unwrap();
        let s = base.sheets().iter().find(|s| s.id == out.id).unwrap();
        assert_eq!(s.originals.len(), 2);
        assert!(!s.reviewed.is_reviewed());
        let mut report = base.check();
        report.add_findings(base.check_originals(true));
        assert!(
            !report
                .findings
                .iter()
                .any(|f| f.sheet == out.id && f.kind == europenny_facts::FindingKind::Structure),
            "{}",
            report.render_text()
        );
        assert!(
            !report
                .findings
                .iter()
                .any(|f| f.kind == europenny_facts::FindingKind::Original)
        );
        // The inbox now lists neither page.
        let l = crate::inbox::list_inbox(&cfg, &base).unwrap();
        assert!(l.files.iter().all(|f| !f.path.contains("fitness-brief")));
    }

    #[test]
    fn single_original_mail_without_original_and_review_claim() {
        let tmp = data_copy();
        let cfg = IntakeConfig::new(tmp.path());
        let text = draft("gym-price-letter.md").replace("reviewed: false", "reviewed: 2026-12-02");
        let o = originals(&["2026-11-28-fitness-brief.jpg"]);
        let out = write_sheet(&cfg, &req(&text, &o), d(TODAY)).unwrap();
        assert_eq!(
            out.originals[0].to,
            "vertraege/akten/2026-11-28-beispiel-fitness-beitrag.jpg"
        );
        assert!(
            out.corrections
                .iter()
                .any(|c| c.contains("the draft said 2026-12-02"))
        );
        let written = std::fs::read_to_string(tmp.path().join(&out.sheet)).unwrap();
        assert!(written.contains("\nreviewed: false\n"));
        // A mail: no original, a source given.
        let mail = draft("gym-price-letter.md")
            .replace(
                "2026-11-28-beispiel-fitness-beitrag",
                "2026-11-30-beispiel-fitness-mail",
            )
            .replace("pages_seen: both pages", "source: \"mail:synthetic-2\"");
        let out = write_sheet(&cfg, &req(&mail, &[]), d(TODAY)).unwrap();
        assert!(out.originals.is_empty());
        assert!(tmp.path().join(&out.sheet).exists());
    }

    #[test]
    fn refusals_leave_the_folder_byte_identical() {
        let tmp = data_copy();
        let root = tmp.path();
        let good = draft("gym-price-letter.md");
        let o1 = originals(&[P1]);
        // Structure error.
        let e = refused_untouched(root, &req(&draft("broken.md"), &o1));
        assert!(e.to_string().contains("unknown level"), "{e}");
        assert!(
            e.render_text()
                .starts_with("refused, nothing was changed:\n  - ")
        );
        let failed = WriteError::Failed {
            step: "x".into(),
            error: "y".into(),
            undo_problems: vec![],
        };
        assert!(failed.render_text().contains("everything was undone"));
        // Bad ids.
        for bad in ["../../evil", "con", "_hidden", "a/b", "C:\\x"] {
            let t = good.replace(
                "id: 2026-11-28-beispiel-fitness-beitrag",
                &format!("id: \"{}\"", bad.replace('\\', "\\\\")),
            );
            let e = refused_untouched(root, &req(&t, &o1));
            assert!(matches!(e, WriteError::Refused { .. }), "{bad}: {e}");
        }
        // Vault escapes, as argument and in the draft.
        for bad in [
            "..",
            "../outside",
            "..\\outside",
            "/abs",
            "C:\\Windows",
            "C:",
            "\\\\server\\share",
            "\\\\?\\C:\\x",
            "_europenny",
            ".git",
            "eingang",
            "nul",
            "vertraege/akten",
        ] {
            let r = WriteRequest {
                vault: Some(bad),
                ..req(&good, &o1)
            };
            let e = refused_untouched(root, &r);
            assert!(matches!(e, WriteError::Refused { .. }), "{bad}: {e}");
            let t = good.replace(
                "vault: vertraege",
                &format!("vault: \"{}\"", bad.replace('\\', "\\\\")),
            );
            let e = refused_untouched(root, &req(&t, &o1));
            assert!(matches!(e, WriteError::Refused { .. }), "draft {bad}: {e}");
        }
        // A vault that does not exist, without the flag.
        let t = good.replace("vault: vertraege", "vault: neu");
        let e = refused_untouched(root, &req(&t, &o1));
        assert!(e.to_string().contains("new_vault"), "{e}");
        // Originals outside the inbox, in several spellings.
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("x.jpg"), "x").unwrap();
        for bad in [
            "../vertraege/akten/2025-09-20-beispiel-fitness-mitgliedschaft.md",
            "eingang/../vertraege/akten/2025-09-20-beispiel-fitness-mitgliedschaft.md",
            "vertraege/akten/2025-09-20-beispiel-fitness-mitgliedschaft.md",
            &outside.path().join("x.jpg").to_string_lossy(),
            "C:\\Windows\\win.ini",
            "\\\\server\\share\\x.jpg",
            "eingang/missing.jpg",
            "eingang",
            "eingang/2026-11-28-fitness-brief.jpg:stream",
        ] {
            let o = originals(&[bad]);
            let e = refused_untouched(root, &req(&good, &o));
            assert!(matches!(e, WriteError::Refused { .. }), "{bad}: {e}");
        }
        // The same original twice.
        let o = originals(&[P1, "2026-11-28-fitness-brief.jpg"]);
        let e = refused_untouched(root, &req(&good, &o));
        assert!(e.to_string().contains("listed twice"), "{e}");
        // Target exists: an existing id, an existing original target.
        let t = good.replace(
            "id: 2026-11-28-beispiel-fitness-beitrag",
            "id: 2025-09-20-beispiel-fitness-mitgliedschaft",
        );
        let e = refused_untouched(root, &req(&t, &o1));
        assert!(e.to_string().contains("already used"), "{e}");
        std::fs::write(
            root.join("vertraege/akten/2026-11-28-beispiel-fitness-beitrag.jpg"),
            "someone else's",
        )
        .unwrap();
        let e = refused_untouched(root, &req(&good, &o1));
        assert!(e.to_string().contains("already exists"), "{e}");
        std::fs::remove_file(root.join("vertraege/akten/2026-11-28-beispiel-fitness-beitrag.jpg"))
            .unwrap();
        // The draft names originals itself.
        let t = good.replace("facts:", "originals: []\nfacts:");
        let e = refused_untouched(root, &req(&t, &o1));
        assert!(
            e.to_string().contains("remove the `originals` field"),
            "{e}"
        );
        // A leftover staging folder that recovery cannot settle (its file's
        // name is taken in the inbox again): refused, nothing touched.
        let st = root.join("eingang").join(format!(
            "{STAGING_PREFIX}2026-11-28-beispiel-fitness-beitrag"
        ));
        std::fs::create_dir(&st).unwrap();
        std::fs::write(st.join("1-2026-11-28-fitness-brief.jpg"), "older copy").unwrap();
        let e = refused_untouched(root, &req(&good, &o1));
        assert!(
            e.to_string().contains("did not finish and needs a look"),
            "{e}"
        );
        assert!(e.to_string().contains("intake_recover"), "{e}");
        let WriteError::Refused { recovered, .. } = &e else {
            panic!("{e}");
        };
        assert_eq!(recovered.leftovers[0].state, LeftoverState::NeedsLook);
        assert!(
            e.render_text()
                .contains("before this, europenny recovered an interrupted write"),
            "{}",
            e.render_text()
        );
    }

    #[test]
    fn invalid_id_gives_only_the_real_reason() {
        let tmp = data_copy();
        let root = tmp.path();
        let good = draft("gym-price-letter.md");
        let o = originals(&[P1, P2]);
        for bad in ["../../evil", "Bad Id", "con"] {
            let t = good.replace(
                "id: 2026-11-28-beispiel-fitness-beitrag",
                &format!("id: \"{bad}\""),
            );
            let WriteError::Refused { reasons, .. } = refused_untouched(root, &req(&t, &o)) else {
                panic!("{bad}");
            };
            assert_eq!(reasons.len(), 1, "{bad}: {reasons:?}");
            assert!(reasons[0].contains("the id"), "{bad}: {reasons:?}");
            // Without originals the missing source is not listed as well.
            let WriteError::Refused { reasons, .. } = refused_untouched(root, &req(&t, &[])) else {
                panic!("{bad}");
            };
            assert_eq!(reasons.len(), 1, "{bad} without originals: {reasons:?}");
        }
    }

    #[test]
    fn a_taken_id_is_said_once() {
        let tmp = data_copy();
        let root = tmp.path();
        let cfg = IntakeConfig::new(root);
        let good = draft("gym-price-letter.md");
        write_sheet(&cfg, &req(&good, &originals(&[P1])), d(TODAY)).unwrap();
        std::fs::copy(
            root.join("vertraege/akten/2026-11-28-beispiel-fitness-beitrag.jpg"),
            root.join("eingang/neu.jpg"),
        )
        .unwrap();
        let WriteError::Refused { reasons, .. } =
            refused_untouched(root, &req(&good, &originals(&["eingang/neu.jpg"])))
        else {
            panic!("must refuse");
        };
        assert_eq!(reasons.len(), 1, "{reasons:?}");
        assert!(reasons[0].contains("is already used by"), "{reasons:?}");
    }

    #[test]
    fn vault_spelling_and_windows_names() {
        let tmp = data_copy();
        let root = tmp.path();
        let good = draft("gym-price-letter.md");
        let o = originals(&[P1]);
        // `vertraege` exists; `Vertraege` differs only in case.
        let t = good.replace("vault: vertraege", "vault: Vertraege");
        let e = refused_untouched(root, &req(&t, &o));
        assert!(
            e.to_string()
                .contains("the vault is spelled `vertraege` on disk, not `Vertraege`"),
            "{e}"
        );
        for bad in [
            "$Recycle.Bin",
            "System Volume Information",
            "desktop.ini",
            "Thumbs.db",
        ] {
            let r = WriteRequest {
                vault: Some(bad),
                create_vault: true,
                ..req(&good, &o)
            };
            let e = refused_untouched(root, &r);
            assert!(e.to_string().contains("Windows uses"), "{bad}: {e}");
        }
    }

    /// The receipt binds the draft and each original in order; a change
    /// names what changed. A pure decision on strings.
    #[test]
    fn a_receipt_names_what_changed() {
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let r = receipt(
            "draft",
            "vertraege",
            &[("eingang/x.jpg", &a), ("eingang/y.jpg", &b)],
        );
        assert!(r.starts_with("r2-") && r.split('-').count() == 6, "{r}");
        assert!(r.chars().count() < 60, "short: {r}");
        let now = |d: &str, y: &str| {
            receipt_problem(
                &r,
                d,
                "vertraege",
                &[("eingang/x.jpg", a.as_str()), ("eingang/y.jpg", y)],
            )
        };
        assert_eq!(now("draft", &b), None);
        assert!(now("draft 2", &b).unwrap().contains("the draft changed"));
        let c = "c".repeat(64);
        let why = now("draft", &c).unwrap();
        assert!(why.contains("eingang/y.jpg changed"), "{why}");
        assert!(why.contains("read it again"), "{why}");
        assert!(
            receipt_problem(&r, "draft", "vertraege", &[("eingang/x.jpg", &a)])
                .unwrap()
                .contains("for 2 file(s), this write is about 1")
        );
        assert!(
            receipt_problem("hello", "draft", "vertraege", &[])
                .unwrap()
                .contains("not a receipt")
        );
        // Checked for one vault, written into another: refused, naming it.
        let other = receipt_problem(
            &r,
            "draft",
            "wohnen",
            &[("eingang/x.jpg", &a), ("eingang/y.jpg", &b)],
        )
        .unwrap();
        assert!(other.contains("another vault than wohnen"), "{other}");
    }

    /// Fault B: the receipt of sheet_check is compared under the write lock
    /// right before filing; an original that changed after the check (here
    /// while the write waits for the lock) refuses the write, untouched.
    #[test]
    fn a_write_with_a_stale_receipt_is_refused_and_names_the_file() {
        let tmp = data_copy();
        let root = tmp.path().to_path_buf();
        let cfg = IntakeConfig::new(&root);
        let good = draft("gym-price-letter.md");
        let o = originals(&[P1, P2]);
        let base = cfg.load_base().unwrap();
        let plan = plan_write(&cfg, &base, &req(&good, &o), d(TODAY)).unwrap();
        let r = plan.receipt(&good);
        // The draft edited after the check.
        let edited = format!("{good}\nEdited after the check.\n");
        let before = tree_digest(&root);
        let e = write_sheet_checked(&cfg, &req(&edited, &o), d(TODAY), Some(&r)).unwrap_err();
        assert!(e.to_string().contains("the draft changed"), "{e}");
        assert_eq!(tree_digest(&root), before);
        // Page 2 replaced after the lock was taken.
        let p2 = root.join(P2);
        faults::hook("locked", move || {
            std::fs::write(&p2, b"another page").unwrap()
        });
        let e = write_sheet_checked(&cfg, &req(&good, &o), d(TODAY), Some(&r)).unwrap_err();
        faults::clear_hook();
        assert!(e.to_string().contains(&format!("{P2} changed")), "{e}");
        assert!(root.join(P1).exists() && root.join(P2).exists());
        assert!(
            !root
                .join("vertraege/akten/2026-11-28-beispiel-fitness-beitrag.md")
                .exists()
        );
        // Checked again: the new receipt files it.
        let base = cfg.load_base().unwrap();
        let r2 = plan_write(&cfg, &base, &req(&good, &o), d(TODAY))
            .unwrap()
            .receipt(&good);
        assert_ne!(r, r2);
        // Into another vault than checked: refused, nothing made (the draft
        // names its vault and the receipt binds it too).
        let into = WriteRequest {
            draft: &good,
            vault: Some("archiv"),
            originals: &o,
            create_vault: true,
        };
        assert!(write_sheet_checked(&cfg, &into, d(TODAY), Some(&r2)).is_err());
        assert!(!root.join("archiv").exists());
        write_sheet_checked(&cfg, &req(&good, &o), d(TODAY), Some(&r2)).unwrap();
    }

    #[test]
    fn size_and_count_limits() {
        let tmp = data_copy();
        let root = tmp.path();
        let good = draft("gym-price-letter.md");
        // Over the size limit: refused with the size and the limit.
        std::fs::write(root.join("eingang/big.pdf"), vec![7u8; 2 * 1024 * 1024 + 1]).unwrap();
        let o = originals(&["eingang/big.pdf"]);
        let before = tree_digest(root);
        let cfg = IntakeConfig::new(root).with_max_original_mb(2);
        let e = write_sheet(&cfg, &req(&good, &o), d(TODAY)).unwrap_err();
        assert_eq!(tree_digest(root), before);
        assert!(
            e.to_string()
                .contains("above the limit of 2.0 MB per original"),
            "{e}"
        );
        assert!(e.to_string().contains("--max-original-mb"), "{e}");
        // Raised: it is filed.
        let cfg = IntakeConfig::new(root).with_max_original_mb(3);
        let out = write_sheet(&cfg, &req(&good, &o), d(TODAY)).unwrap();
        assert_eq!(
            std::fs::metadata(root.join(&out.originals[0].to))
                .unwrap()
                .len(),
            2 * 1024 * 1024 + 1
        );
        // More than 20 originals.
        let many: Vec<String> = (0..=MAX_ORIGINALS)
            .map(|i| format!("eingang/p{i}.jpg"))
            .collect();
        let t = good.replace(
            "2026-11-28-beispiel-fitness-beitrag",
            "2026-11-29-beispiel-fitness-x",
        );
        let e = refused_untouched(root, &req(&t, &many));
        assert!(
            e.to_string()
                .contains("21 originals given; one sheet files at most 20"),
            "{e}"
        );
    }

    #[test]
    fn originals_with_a_sheet_extension_are_not_read_as_sheets() {
        let tmp = data_copy();
        let root = tmp.path();
        let cfg = IntakeConfig::new(root);
        let issues_before = cfg.load_base().unwrap().load_issues().len();
        std::fs::write(
            root.join("eingang/notiz.MD"),
            "---\nid: x\n---\nnot a sheet\n",
        )
        .unwrap();
        std::fs::write(root.join("eingang/scan"), "no extension").unwrap();
        let good = draft("gym-price-letter.md");
        let o = originals(&["eingang/notiz.MD", "eingang/scan"]);
        let base = cfg.load_base().unwrap();
        let plan = plan_write(&cfg, &base, &req(&good, &o), d(TODAY)).unwrap();
        assert_eq!(
            plan.originals[0].to,
            "vertraege/akten/2026-11-28-beispiel-fitness-beitrag-1.md.txt"
        );
        assert_eq!(
            plan.originals[1].to,
            "vertraege/akten/2026-11-28-beispiel-fitness-beitrag-2.bin"
        );
        let out = write_sheet(&cfg, &req(&good, &o), d(TODAY)).unwrap();
        assert_eq!(out.originals[0].to, plan.originals[0].to);
        // The loader still sees exactly the sheets, and checks clean for them.
        let base = cfg.load_base().unwrap();
        assert_eq!(
            base.load_issues().len(),
            issues_before,
            "{:?}",
            base.load_issues()
        );
        assert!(base.sheets().iter().any(|s| s.id == out.id));
    }

    #[test]
    fn a_file_changed_after_it_was_read_is_not_filed() {
        let tmp = data_copy();
        let root = tmp.path();
        let cfg = IntakeConfig::new(root);
        let good = draft("gym-price-letter.md");
        let o = originals(&[P1, P2]);
        let base = cfg.load_base().unwrap();
        let plan = plan_write(&cfg, &base, &req(&good, &o), d(TODAY)).unwrap();
        assert!(plan.can_write());
        // Someone changes page 2 between the plan and the write.
        std::fs::write(root.join(P2), "changed meanwhile").unwrap();
        let before = tree_digest(root);
        let e = execute(plan, &cfg, RecoveryReport::default(), None).unwrap_err();
        assert!(e.to_string().contains("changed after it was read"), "{e}");
        assert!(e.to_string().contains("everything was undone"), "{e}");
        assert_eq!(tree_digest(root), before);
        assert_eq!(std::fs::read(root.join(P2)).unwrap(), b"changed meanwhile");
        // Changed after it was filed (fault): the staged copy is kept and reported.
        faults::set(Some("rehash"));
        let out = write_sheet(&cfg, &req(&good, &o), d(TODAY));
        faults::set(None);
        let out = out.unwrap();
        assert!(
            out.warnings
                .iter()
                .any(|w| w.contains("could not be read again")),
            "{:?}",
            out.warnings
        );
        assert!(root.join(&out.sheet).exists());
        // The next write (or recovery) reports the staging folder; the files are filed.
        let r = crate::recover::recover(&cfg).unwrap();
        assert_eq!(r.leftovers.len(), 1, "{r:?}");
        assert_eq!(r.leftovers[0].state, LeftoverState::AlreadyFiled);
    }

    #[test]
    fn a_lost_lock_undoes_the_write_and_refusals_hint_what_fits() {
        let tmp = data_copy();
        let root = tmp.path();
        let cfg = IntakeConfig::new(root);
        let good = draft("gym-price-letter.md");
        let o = originals(&[P1, P2]);
        let before = tree_digest(root);
        // The lock file replaced under a running write: it is undone, not committed.
        faults::set(Some("lockgone:commit"));
        let e = write_sheet(&cfg, &req(&good, &o), d(TODAY)).unwrap_err();
        faults::set(None);
        let t = e.to_string();
        assert!(t.contains("failed at checking the write lock"), "{t}");
        assert!(t.contains("everything was undone"), "{t}");
        assert_eq!(tree_digest(root), before);
        // ... or before recovery acts: refused, nothing touched.
        faults::set(Some("lockgone:recover"));
        let e = write_sheet(&cfg, &req(&good, &o), d(TODAY)).unwrap_err();
        faults::set(None);
        assert!(
            e.render_text().contains("check the named path"),
            "{}",
            e.render_text()
        );
        assert_eq!(tree_digest(root), before);
        // A running write: wait, not "fix the draft".
        let lock = WriteLock::acquire(root, None).unwrap();
        let e = write_sheet(&cfg, &req(&good, &o), d(TODAY)).unwrap_err();
        drop(lock);
        let t = e.render_text();
        assert!(t.contains("wait until it has finished"), "{t}");
        assert!(!t.contains("fix the draft"), "{t}");
        // Path problems only, mixed, and draft problems only.
        let path = "the vault `v` is a link; europenny writes only into real folders".to_string();
        let draft_r = "missing required field `title`".to_string();
        assert!(refusal_hint(std::slice::from_ref(&path)).starts_with("check the named path"));
        assert!(
            refusal_hint(&[path.clone(), draft_r.clone()]).contains("and check the named paths")
        );
        assert!(refusal_hint(&[draft_r]).starts_with("fix the draft or the arguments;"));
        for p in [
            "the inbox eingang/ is a link or a file; it must be a folder",
            "eingang/.europenny-staging-x is left from an earlier write that did not finish and needs a look; run intake_recover and follow what it says",
            "cannot lock the write lock .europenny-write.lock in the data folder: x; check that the data folder is writable",
            "`v` is not a folder",
        ] {
            assert!(is_path_problem(p), "{p}");
        }
    }

    #[test]
    fn a_second_write_of_the_same_id_is_told_so() {
        let tmp = data_copy();
        let root = tmp.path();
        let cfg = IntakeConfig::new(root);
        let good = draft("gym-price-letter.md");
        let o = originals(&[P1]);
        // A write of this id holds the lock.
        let lock = WriteLock::acquire(root, Some("2026-11-28-beispiel-fitness-beitrag")).unwrap();
        let e = write_sheet(&cfg, &req(&good, &o), d(TODAY)).unwrap_err();
        assert!(
            e.to_string()
                .contains("another write of this id (`2026-11-28-beispiel-fitness-beitrag`) is in progress or completed"),
            "{e}"
        );
        drop(lock);
        // Without the lock, a staging folder appearing between plan and write.
        let base = cfg.load_base().unwrap();
        let plan = plan_write(&cfg, &base, &req(&good, &o), d(TODAY)).unwrap();
        std::fs::create_dir(root.join(format!(
            "eingang/{STAGING_PREFIX}2026-11-28-beispiel-fitness-beitrag"
        )))
        .unwrap();
        let e = execute(plan, &cfg, RecoveryReport::default(), None).unwrap_err();
        assert!(
            e.to_string()
                .contains("another write of this id is in progress or completed"),
            "{e}"
        );
    }

    #[test]
    fn links_are_refused() {
        let tmp = data_copy();
        let root = tmp.path();
        let good = draft("gym-price-letter.md");
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.jpg"), "outside").unwrap();
        // A file link in the inbox; on Windows creating it may need a privilege.
        let link = root.join("eingang/link.jpg");
        let made = {
            #[cfg(windows)]
            {
                std::os::windows::fs::symlink_file(outside.path().join("secret.jpg"), &link).is_ok()
            }
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(outside.path().join("secret.jpg"), &link).is_ok()
            }
        };
        if made {
            let o = originals(&["eingang/link.jpg"]);
            let e = refused_untouched(root, &req(&good, &o));
            assert!(e.to_string().contains("is a link"), "{e}");
            std::fs::remove_file(&link).unwrap();
        }
        // A vault that is a directory link (a junction on Windows needs no privilege, but
        // std cannot create one; a directory symlink may fail without the privilege).
        let vlink = root.join("linked");
        let made = {
            #[cfg(windows)]
            {
                std::os::windows::fs::symlink_dir(outside.path(), &vlink).is_ok()
            }
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(outside.path(), &vlink).is_ok()
            }
        };
        if made {
            let t = good.replace("vault: vertraege", "vault: linked");
            let o = originals(&[P1]);
            let e = refused_untouched(root, &req(&t, &o));
            assert!(e.to_string().contains("link"), "{e}");
        }
    }

    #[test]
    fn freeform_types_and_keys_pass_and_show_unchanged() {
        let tmp = data_copy();
        let cfg = IntakeConfig::new(tmp.path());
        let text = "---\nid: 2026-11-28-nordlicht-renteninformation\ntitle: Pension statement\nvault: vertraege\ntype: Renteninformation\nsubject: pension-nordlicht\nsubject_type: private pension\ncounterparty: Altersvorsorgekasse Nordlicht AG\ndoc_date: 2026-11-28\nstatus: open\nread: {extent: full, deadlines: checked}\nreviewed: false\nfacts:\n  - {key: expected_pension_at_67, value: 812.40, unit: EUR, level: document}\n  - {key: contribution_years, value: 23, level: document}\n  - {key: statement_reference_day, value: 2026-07-01, level: document}\n---\nSynthetic pension statement.\n";
        let o = originals(&[P1]);
        let base = cfg.load_base().unwrap();
        let plan = plan_write(&cfg, &base, &req(text, &o), d(TODAY)).unwrap();
        let shown = plan.render_text();
        assert!(plan.can_write(), "{shown}");
        assert_eq!(plan.exit_code(), 0, "{shown}");
        assert!(plan.check.warnings().is_empty(), "{shown}");
        assert!(plan.check.read_as.is_empty());
        let notes = plan.check.notes();
        assert_eq!(notes.len(), 3, "{notes:?}");
        assert!(
            notes.iter().any(
                |n| n.starts_with("subject type `private pension` is not in the standard list")
            )
        );
        assert!(
            notes
                .iter()
                .any(|n| n.starts_with("type `renteninformation` is not in the standard list"))
        );
        assert!(
            notes
                .iter()
                .any(|n| n.starts_with("keys outside the vocabulary: expected_pension_at_67"))
        );
        assert!(shown.contains("notes (information only):"), "{shown}");
        let out = write_sheet(&cfg, &req(text, &o), d(TODAY)).unwrap();
        assert_eq!(out.exit_code(), 0, "{}", out.render_text());
        let fb = cfg.load_base().unwrap();
        let card = fb.card("pension-nordlicht").unwrap();
        assert_eq!(card.subject_type.as_deref(), Some("private pension"));
        let facts: Vec<(&str, String)> = card
            .facts
            .iter()
            .map(|f| (f.key.as_str(), f.value.to_string()))
            .collect();
        assert_eq!(
            facts,
            [
                ("contribution_years", "23".to_string()),
                ("expected_pension_at_67", "812.40".to_string()),
                ("statement_reference_day", "2026-07-01".to_string())
            ]
        );
        assert!(card.facts.iter().all(|f| f.written_as.is_none()));
        assert_eq!(
            card.sheets[0].doc_type.as_deref(),
            Some("renteninformation")
        );
        // The whole check: only information for this subject.
        assert!(
            fb.check()
                .findings
                .iter()
                .filter(|f| f.subject.as_deref() == Some("pension-nordlicht"))
                .all(|f| f.severity == europenny_facts::Severity::Info)
        );
    }

    #[test]
    fn aliases_are_reported_and_kept_as_written() {
        let tmp = data_copy();
        let cfg = IntakeConfig::new(tmp.path());
        let text = draft("gym-price-letter.md")
            .replace("key: monthly_fee", "key: monatsbeitrag")
            .replace(
                "subject: gym-beispiel-fitness\n",
                "subject: gym-beispiel-fitness\nsubject_type: Mitgliedschaft\n",
            );
        let o = originals(&[P1, P2]);
        let base = cfg.load_base().unwrap();
        let plan = plan_write(&cfg, &base, &req(&text, &o), d(TODAY)).unwrap();
        let read: Vec<(&str, &str)> = plan
            .check
            .read_as
            .iter()
            .map(|r| (r.written.as_str(), r.canonical.as_str()))
            .collect();
        assert_eq!(
            read,
            [
                ("monatsbeitrag", "monthly_fee"),
                ("fee_change_from", "price_change_date")
            ]
        );
        // `beitrag` words mean monthly_fee for a membership: the old 44.90 conflicts.
        assert_eq!(plan.check.conflicts.len(), 1, "{}", plan.render_text());
        assert_eq!(plan.check.conflicts[0].key.as_deref(), Some("monthly_fee"));
        let shown = plan.render_text();
        assert!(shown.contains("keys read under their standard name (the sheet keeps them as written): monatsbeitrag as monthly_fee, fee_change_from as price_change_date\n"), "{shown}");
        assert!(
            shown.contains("  - `monatsbeitrag` is read as `monthly_fee`; write `monthly_fee`\n"),
            "{shown}"
        );
        assert!(
            shown.contains("subject type `mitgliedschaft` is read as `membership`"),
            "{shown}"
        );
        let out = write_sheet(&cfg, &req(&text, &o), d(TODAY)).unwrap();
        assert!(
            out.render_text()
                .contains("keys read under their standard name")
        );
        let written = std::fs::read_to_string(tmp.path().join(&out.sheet)).unwrap();
        assert!(
            written.contains("{key: monatsbeitrag, value: 49.90"),
            "{written}"
        );
        assert!(!written.contains("key: monthly_fee"));
    }

    /// Junctions need no privilege on Windows, so these always run there:
    /// a vault, a sheets folder and an inbox subfolder that are junctions to
    /// a folder outside the data folder are all refused.
    #[cfg(windows)]
    #[test]
    fn junctions_are_refused() {
        fn junction(link: &Path, target: &Path) {
            let out = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        let tmp = data_copy();
        let root = tmp.path();
        let good = draft("gym-price-letter.md");
        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir(outside.path().join("akten")).unwrap();
        std::fs::write(outside.path().join("secret.jpg"), "outside").unwrap();
        let o = originals(&[P1]);
        // The vault is a junction.
        junction(&root.join("linked"), outside.path());
        let t = good.replace("vault: vertraege", "vault: linked");
        let e = refused_untouched(root, &req(&t, &o));
        assert!(e.to_string().contains("is a link"), "{e}");
        // The vault's sheets folder is a junction.
        std::fs::create_dir(root.join("neu")).unwrap();
        junction(
            &root.join("neu").join("akten"),
            &outside.path().join("akten"),
        );
        let t = good.replace("vault: vertraege", "vault: neu");
        let e = refused_untouched(root, &req(&t, &o));
        assert!(e.to_string().contains("link or a file"), "{e}");
        // An inbox subfolder is a junction: nothing is taken through it.
        junction(&root.join("eingang").join("sub"), outside.path());
        let o = originals(&["eingang/sub/secret.jpg"]);
        let e = refused_untouched(root, &req(&good, &o));
        assert!(e.to_string().contains("lies behind one"), "{e}");
        assert!(outside.path().join("secret.jpg").exists());
        assert_eq!(
            std::fs::read_dir(outside.path().join("akten"))
                .unwrap()
                .count(),
            0
        );
        // The inbox listing does not follow it either.
        let cfg = IntakeConfig::new(root);
        let l = crate::inbox::list_inbox(&cfg, &cfg.load_base().unwrap()).unwrap();
        assert!(
            l.files.iter().all(|f| !f.path.contains("secret")),
            "{:?}",
            l.files
        );
    }

    #[test]
    fn failures_are_undone_completely() {
        let good = draft("gym-price-letter.md");
        for point in [
            "dir",
            "copy:0",
            "copy:1",
            "verify:0",
            "verify:1",
            "reserve:1",
            "copy:sheet",
            "verify:sheet",
            "reserve:sheet",
            "staging",
            "stage:0",
            "stage:1",
        ] {
            let tmp = data_copy();
            let root = tmp.path();
            // A new vault so that folder creation is part of the write.
            let t = good.replace("vault: vertraege", "vault: neu");
            let o = originals(&[P1, P2]);
            let r = WriteRequest {
                create_vault: true,
                ..req(&t, &o)
            };
            let before = tree_digest(root);
            faults::set(Some(point));
            let res = write_sheet(&IntakeConfig::new(root), &r, d(TODAY));
            faults::set(None);
            let Err(WriteError::Failed {
                undo_problems,
                error,
                ..
            }) = res
            else {
                panic!("{point}: expected a failure");
            };
            assert!(undo_problems.is_empty(), "{point}: {undo_problems:?}");
            assert_eq!(tree_digest(root), before, "{point}: {error}");
        }
    }

    #[test]
    fn a_failure_after_the_write_is_a_warning_not_an_undo() {
        let tmp = data_copy();
        let root = tmp.path();
        let o = originals(&[P1]);
        faults::set(Some("commit"));
        let out = write_sheet(
            &IntakeConfig::new(root),
            &req(&draft("gym-price-letter.md"), &o),
            d(TODAY),
        );
        faults::set(None);
        let out = out.unwrap();
        assert_eq!(out.warnings.len(), 1, "{:?}", out.warnings);
        assert!(out.warnings[0].contains("intake_recover clears it later"));
        assert!(root.join(&out.sheet).exists());
        // The leftover is named by the inbox listing.
        let cfg = IntakeConfig::new(root);
        let l = crate::inbox::list_inbox(&cfg, &cfg.load_base().unwrap()).unwrap();
        assert!(
            l.notes.iter().any(|n| n.contains("did not finish")),
            "{:?}",
            l.notes
        );
    }

    #[test]
    fn plan_and_text_preparation() {
        let tmp = data_copy();
        let cfg = IntakeConfig::new(tmp.path());
        let base = cfg.load_base().unwrap();
        let text = draft("gym-price-letter.md");
        let o = originals(&[P1]);
        let plan = plan_write(&cfg, &base, &req(&text, &o), d(TODAY)).unwrap();
        assert!(plan.can_write(), "{:?}", plan.refusals);
        let t = plan.render_text();
        assert!(t.contains("on writing, europenny sets:"), "{t}");
        assert!(t.contains("original: eingang/2026-11-28-fitness-brief.jpg -> vertraege/akten/2026-11-28-beispiel-fitness-beitrag.jpg"), "{t}");
        // Without originals the missing source is an error.
        let plan = plan_write(&cfg, &base, &req(&text, &[]), d(TODAY)).unwrap();
        assert!(
            plan.refusals.iter().any(|r| r.contains("`source`")),
            "{:?}",
            plan.refusals
        );
        // CRLF and BOM drafts keep their line endings.
        let crlf = format!("\u{feff}{}", text.replace('\n', "\r\n"));
        let plan = plan_write(&cfg, &base, &req(&crlf, &o), d(TODAY)).unwrap();
        assert!(plan.can_write(), "{:?}", plan.refusals);
        assert!(plan.text.starts_with('\u{feff}'));
        assert!(
            !plan.text.replace("\r\n", "").contains('\n'),
            "mixed line endings"
        );
        // A missing `reviewed` is added.
        let t = text.replace("reviewed: false\n", "");
        let plan = plan_write(&cfg, &base, &req(&t, &o), d(TODAY)).unwrap();
        assert!(
            plan.corrections
                .iter()
                .any(|c| c.contains("had no `reviewed`"))
        );
        assert!(plan.can_write(), "{:?}", plan.refusals);
        assert_eq!(target_ext("a.JPG"), ".jpg");
        assert_eq!(target_ext("a"), ".bin");
        assert_eq!(target_ext("a."), ".bin");
        assert_eq!(target_ext("brief.Md"), ".md.txt");
        assert_eq!(target_ext("a.j p g"), ".bin");
    }

    /// Acceptance (C1, principle 5): a five-page PDF claimed read in full
    /// with `pages 1-3` is refused and nothing changes; the same pages as
    /// `partial` are written; a draft without `read` is refused with the
    /// field spelled out.
    #[test]
    fn a_full_claim_on_three_of_five_pages_is_refused() {
        let tmp = data_copy();
        let root = tmp.path();
        let pdf = "eingang/2026-11-28-fuenf-seiten.pdf";
        std::fs::write(root.join(pdf), crate::pdf::synthetic_pdf(5, true)).unwrap();
        let o = originals(&[pdf]);
        let full =
            draft("gym-price-letter.md").replace("pages_seen: both pages", "pages_seen: pages 1-3");
        let e = refused_untouched(root, &req(&full, &o));
        let text = e.render_text();
        assert!(text.contains("names 3 of the source's 5 pages"), "{text}");
        assert!(text.contains("extent: partial"), "{text}");

        let without = full.replace("read: {extent: full, deadlines: checked}\n", "");
        let text = refused_untouched(root, &req(&without, &o)).render_text();
        assert!(
            text.contains("read: {extent: full | partial | pointer"),
            "{text}"
        );
        assert!(text.contains("deadlines: checked | not_checked"), "{text}");
        assert!(text.contains("a sheet is full or partial"), "{text}");
        // A sheet cannot be a pointer: it records what was read.
        let pointer = full.replace(
            "read: {extent: full, deadlines: checked}",
            "read: {extent: pointer, deadlines: not_checked}",
        );
        let text = refused_untouched(root, &req(&pointer, &o)).render_text();
        assert!(text.contains("index_write instead"), "{text}");

        let partial = full.replace(
            "read: {extent: full, deadlines: checked}",
            "read: {extent: partial, parts: \"pages 1-3 of 5\", deadlines: not_checked}",
        );
        let cfg = IntakeConfig::new(root);
        let out = write_sheet(&cfg, &req(&partial, &o), d(TODAY)).unwrap();
        let written = std::fs::read_to_string(root.join(&out.sheet)).unwrap();
        assert!(written.contains("extent: partial"), "{written}");
        let base = cfg.load_base().unwrap();
        let sheet = base
            .sheets()
            .iter()
            .find(|s| s.id == "2026-11-28-beispiel-fitness-beitrag")
            .unwrap();
        assert_eq!(
            sheet.coverage().extent,
            Some(europenny_facts::Extent::Partial)
        );
    }

    /// A page count the tool cannot determine is a note, never a guess
    /// and never a refusal.
    #[test]
    fn an_uncounted_pdf_is_noted_not_refused() {
        let tmp = data_copy();
        let root = tmp.path();
        let pdf = "eingang/2026-11-28-kaputt.pdf";
        std::fs::write(root.join(pdf), b"%PDF-1.7 no objects at all").unwrap();
        let o = originals(&[pdf]);
        let text = draft("gym-price-letter.md");
        let cfg = IntakeConfig::new(root);
        let base = cfg.load_base().unwrap();
        let plan = plan_write(&cfg, &base, &req(&text, &o), d(TODAY)).unwrap();
        let shown = plan.render_text();
        assert!(shown.contains("page count not determined"), "{shown}");
        assert!(plan.can_write(), "{shown}");
    }
}

/// The first vault needs no permission; a further one does.
#[cfg(test)]
mod vault_tests {
    use super::*;
    use crate::testutil::draft;

    fn offered(cfg: &IntakeConfig) -> String {
        let t = draft("gym-price-letter.md")
            .replace("title:", "source: \"mail:m1\"\ntitle:")
            .replace("vault: vertraege", "vault: home");
        let req = WriteRequest {
            draft: &t,
            vault: None,
            originals: &[],
            create_vault: false,
        };
        let day = europenny_facts::parse_iso_date("2026-12-04").unwrap();
        plan_write(cfg, &cfg.load_base().unwrap(), &req, day)
            .unwrap()
            .refusals
            .join("\n")
    }

    /// Folders the person already has are named, not joined by another.
    #[test]
    fn the_first_vault_is_asked_for_beside_other_folders() {
        let tmp = tempfile::tempdir().unwrap();
        for d in ["Wohnen", "Auto/2024", "eingang", "_europenny/index", ".git"] {
            std::fs::create_dir_all(tmp.path().join(d)).unwrap();
        }
        let cfg = IntakeConfig::new(tmp.path());
        let day = europenny_facts::parse_iso_date("2026-12-04").unwrap();
        let of = |vault: &str| {
            let t = draft("gym-price-letter.md")
                .replace("title:", "source: \"mail:m1\"\ntitle:")
                .replace("vault: vertraege", &format!("vault: {vault}"));
            let req = WriteRequest {
                draft: &t,
                vault: None,
                originals: &[],
                create_vault: false,
            };
            plan_write(&cfg, &cfg.load_base().unwrap(), &req, day).unwrap()
        };
        let plan = of("home");
        assert!(!plan.can_write());
        let e = plan.refusals.join("\n");
        assert!(e.contains("Auto, Wohnen") && !e.contains("eingang"), "{e}");
        assert!(of("Wohnen").can_write());
        // The person's own inbox is no vault to offer.
        std::fs::create_dir(tmp.path().join("Inbox")).unwrap();
        std::fs::write(
            tmp.path().join("_europenny/europenny.toml"),
            "[folders]\ninbox = \"europenny-inbox\"\n",
        )
        .unwrap();
        let cfg = cfg.clone().with_inbox_dir("europenny-inbox");
        let e = offered(&cfg);
        assert!(
            e.contains("Wohnen") && !e.to_lowercase().contains("inbox,"),
            "{e}"
        );
    }

    #[test]
    fn the_first_vault_is_created_and_a_second_is_asked_for() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("_europenny/index")).unwrap();
        std::fs::create_dir(tmp.path().join("eingang")).unwrap();
        let cfg = IntakeConfig::new(tmp.path());
        let day = europenny_facts::parse_iso_date("2026-12-04").unwrap();
        let first = draft("gym-price-letter.md")
            .replace("title:", "source: \"mail:m1\"\ntitle:")
            .replace("vault: vertraege", "vault: contracts");
        let req = |d| WriteRequest {
            draft: d,
            vault: None,
            originals: &[],
            create_vault: false,
        };
        let plan = plan_write(&cfg, &cfg.load_base().unwrap(), &req(&first), day).unwrap();
        assert!(plan.can_write(), "{:?}", plan.refusals);
        assert!(
            plan.render_text()
                .contains("folder: contracts/ will be created, the first one here")
        );
        assert!(!plan.render_text().contains("new_vault"));
        let said = write_sheet(&cfg, &req(&first), day).unwrap().render_text();
        assert!(
            said.contains("folder created: contracts/, the first one here"),
            "{said}"
        );
        // A near-duplicate is refused, with what is there.
        let second = first
            .replace("vault: contracts", "vault: contract")
            .replace(
                "2026-11-28-beispiel-fitness-beitrag",
                "2026-11-28-beispiel-other",
            );
        let e = write_sheet(&cfg, &req(&second), day)
            .unwrap_err()
            .render_text();
        assert!(
            e.contains("`contract` does not exist") && e.contains("contracts"),
            "{e}"
        );
        let agreed = WriteRequest {
            create_vault: true,
            ..req(&second)
        };
        let out = write_sheet(&cfg, &agreed, day).unwrap();
        assert!(out.first_vault.is_none());
    }
}

/// Originals filed from where they lie, outside the data folder.
#[cfg(test)]
mod outside_tests {
    use super::*;
    use crate::drop::SystemDirs;
    use crate::testutil::{data_copy, draft, tree_digest, tree_digest_all};

    const SHEET: &str = "vertraege/akten/2026-11-28-beispiel-fitness-beitrag.md";
    const COPY: &str = "vertraege/akten/2026-11-28-beispiel-fitness-beitrag.pdf";

    fn today() -> NaiveDate {
        europenny_facts::parse_iso_date("2026-12-04").unwrap()
    }

    /// A folder like Downloads (no dot in its name, no link on its path).
    fn downloads() -> tempfile::TempDir {
        let base = if cfg!(windows) {
            std::env::temp_dir()
        } else {
            std::fs::canonicalize(std::env::temp_dir()).unwrap()
        };
        tempfile::Builder::new()
            .prefix("europenny-test-downloads-")
            .tempdir_in(base)
            .unwrap()
    }

    fn cfg(root: &Path) -> IntakeConfig {
        IntakeConfig::new(root)
            .with_system_dirs(SystemDirs::none())
            .with_person_present(true)
    }

    fn paper(dir: &Path) -> String {
        let p = dir.join("Rechnung 1.pdf");
        std::fs::write(&p, b"%PDF-1.4 synthetic letter").unwrap();
        p.to_string_lossy().into_owned()
    }

    fn text() -> String {
        draft("gym-price-letter.md")
    }

    fn req<'a>(draft: &'a str, o: &'a [String]) -> WriteRequest<'a> {
        WriteRequest {
            draft,
            vault: None,
            originals: o,
            create_vault: false,
        }
    }

    fn refused(cfg: &IntakeConfig, o: &[String]) -> String {
        let before = tree_digest(&cfg.data_dir);
        let e = write_sheet(cfg, &req(&text(), o), today()).expect_err("must not write");
        assert_eq!(tree_digest(&cfg.data_dir), before);
        assert!(matches!(e, WriteError::Refused { .. }), "{e}");
        e.render_text()
    }

    #[test]
    fn a_file_outside_is_copied_and_stays() {
        let data = data_copy();
        // No inbox folder at all: none is needed.
        std::fs::remove_dir_all(data.path().join("eingang")).unwrap();
        let dl = downloads();
        let o = vec![paper(dl.path())];
        let before = tree_digest_all(dl.path());
        let c = cfg(data.path());
        let t = text();
        let plan = plan_write(&c, &c.load_base().unwrap(), &req(&t, &o), today()).unwrap();
        assert!(plan.can_write(), "{:?}", plan.refusals);
        assert!(
            plan.render_text()
                .contains("the original stays where it is")
        );
        let r = plan.receipt(&t);
        let out = write_sheet_checked(&c, &req(&t, &o), today(), Some(&r)).unwrap();
        assert!(out.originals[0].outside);
        let said = out.render_text();
        assert!(
            said.contains(&format!("-> {COPY}")) && said.contains("stayed where it is, unchanged"),
            "{said}"
        );
        assert_eq!(tree_digest_all(dl.path()), before);
        assert_eq!(
            std::fs::read(data.path().join(COPY)).unwrap(),
            std::fs::read(&o[0]).unwrap()
        );
        let sheet = std::fs::read_to_string(data.path().join(SHEET)).unwrap();
        assert!(sheet.contains(COPY), "{sheet}");
        // The same paper again, under another name: said, not filed twice.
        let again = dl.path().join("copy.pdf");
        std::fs::copy(&o[0], &again).unwrap();
        let e = refused(&c, &[again.to_string_lossy().into_owned()]);
        assert!(
            e.contains("filed already") && e.contains("2026-11-28-beispiel-fitness-beitrag"),
            "{e}"
        );
    }

    /// A photo sent from the phone lies where the client stored it, below a
    /// hidden folder: filed from there, and only read. The home and the
    /// client's folder are temporary folders of the test, below `target`: the
    /// system's temporary folder lies below the hidden AppData on Windows.
    #[test]
    fn a_paper_the_client_stored_is_filed() {
        let session = "0a1b2c3d-4e5f-6789-abcd-ef0123456789";
        for client in [".claude", "client"] {
            let data = data_copy();
            let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
            std::fs::create_dir_all(&target).unwrap();
            let tmp = tempfile::tempdir_in(target).unwrap();
            // Spelled as on disk, as the environment names a home.
            let home = std::fs::canonicalize(tmp.path()).unwrap();
            let home = std::path::PathBuf::from(crate::safety::shown(&home));
            let folder = home.join(client);
            let dir = folder.join("uploads").join(session);
            std::fs::create_dir_all(&dir).unwrap();
            let named = (client != ".claude").then(|| folder.clone());
            let c = cfg(data.path()).with_system_dirs(SystemDirs {
                trees: named.iter().cloned().collect(),
                profile: Some(home.clone()),
                client: named,
                hidden_folders: true,
                ..SystemDirs::none()
            });
            let o = vec![paper(&dir)];
            let before = tree_digest_all(&home);
            let t = text();
            let r = plan_write(&c, &c.load_base().unwrap(), &req(&t, &o), today())
                .unwrap()
                .receipt(&t);
            write_sheet_checked(&c, &req(&t, &o), today(), Some(&r)).unwrap();
            assert_eq!(
                std::fs::read(data.path().join(COPY)).unwrap(),
                b"%PDF-1.4 synthetic letter"
            );
            assert_eq!(tree_digest_all(&home), before);
        }
    }

    #[test]
    fn the_receipt_binds_the_file_outside() {
        let data = data_copy();
        let dl = downloads();
        let o = vec![paper(dl.path())];
        let c = cfg(data.path());
        let t = text();
        let r = plan_write(&c, &c.load_base().unwrap(), &req(&t, &o), today())
            .unwrap()
            .receipt(&t);
        std::fs::write(&o[0], b"%PDF-1.4 another letter").unwrap();
        let before = tree_digest(data.path());
        let e = write_sheet_checked(&c, &req(&t, &o), today(), Some(&r)).unwrap_err();
        assert!(e.render_text().contains("changed since sheet_check"), "{e}");
        assert_eq!(tree_digest(data.path()), before);
        // Changed between the lock and the copy: undone, the file untouched.
        let r = plan_write(&c, &c.load_base().unwrap(), &req(&t, &o), today())
            .unwrap()
            .receipt(&t);
        let p = o[0].clone();
        faults::hook("staged", move || {
            std::fs::write(&p, b"%PDF-1.4 swapped").unwrap();
        });
        let e = write_sheet_checked(&c, &req(&t, &o), today(), Some(&r)).unwrap_err();
        faults::clear_hook();
        assert!(e.to_string().contains("changed after it was read"), "{e}");
        assert_eq!(tree_digest(data.path()), before);
        assert_eq!(std::fs::read(&o[0]).unwrap(), b"%PDF-1.4 swapped");
    }

    #[test]
    fn what_is_refused_from_outside() {
        let data = data_copy();
        let dl = downloads();
        let file = paper(dl.path());
        let c = cfg(data.path());
        // Without the person: by the name of the rule.
        let e = refused(
            &c.clone().with_person_present(false),
            std::slice::from_ref(&file),
        );
        assert!(e.contains("without the person"), "{e}");
        let mk = |rel: &str| {
            let p = dl.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "x").unwrap();
            p.to_string_lossy().into_owned()
        };
        let sheet = "vertraege/akten/2025-09-20-beispiel-fitness-mitgliedschaft.pdf";
        std::fs::write(data.path().join(sheet), "x").unwrap();
        for (given, why) in [
            (mk(".claude/notes.txt"), "hidden folder"),
            (mk(".secret.txt"), "hidden"),
            (mk("keys.kdbx"), "not an image"),
            (
                dl.path().join("gone.pdf").to_string_lossy().into_owned(),
                "not there",
            ),
            (dl.path().to_string_lossy().into_owned(), "not an image"),
            (
                data.path().join(sheet).to_string_lossy().into_owned(),
                "belongs to the sheet",
            ),
            ("//server/share/x.pdf".to_string(), "network"),
            (mk("notes.md"), "not an image"),
            (mk("other/_europenny/x.pdf"), "another europenny"),
            (mk("other/home/x.pdf"), "another europenny"),
        ] {
            let e = refused(&c, std::slice::from_ref(&given));
            assert!(e.contains(why), "{given}: {e}");
        }
        // A folder named like a paper, and a link on the way.
        std::fs::create_dir(dl.path().join("folder.pdf")).unwrap();
        let e = refused(
            &c,
            &[dl.path().join("folder.pdf").to_string_lossy().into_owned()],
        );
        assert!(e.contains("is not a file"), "{e}");
        let real = dl.path().join("real");
        std::fs::create_dir(&real).unwrap();
        paper(&real);
        assert!(crate::testutil::dir_link(&dl.path().join("linked"), &real));
        let e = refused(
            &c,
            &[dl.path()
                .join("linked/Rechnung 1.pdf")
                .to_string_lossy()
                .into_owned()],
        );
        assert!(e.contains("passes through a link"), "{e}");
        let big = c.clone().with_max_original_mb(0);
        assert!(refused(&big, &[file]).contains("above the limit"));
    }

    /// A paper that lies in the data folder, not in the inbox, is copied
    /// like any other.
    #[test]
    fn a_paper_in_the_data_folder_is_copied_and_stays() {
        let data = data_copy();
        let c = cfg(data.path());
        let put = |rel: &str| {
            let p = data.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, b"%PDF-1.4 synthetic letter").unwrap();
            p.to_string_lossy().into_owned()
        };
        for (rel, why) in [
            ("_europenny/scan.pdf", "belongs to europenny"),
            ("vertraege/.keys/scan.pdf", "hidden"),
            ("vertraege/notes.txt", "not an image"),
            // A second stream of a file, not a paper.
            #[cfg(windows)]
            ("vertraege/notes.txt:scan.pdf", "not a plain path"),
        ] {
            let e = refused(&c, &[put(rel)]);
            assert!(e.contains(why), "{rel}: {e}");
        }
        assert!(crate::testutil::dir_link(
            &data.path().join("linked"),
            &data.path().join("vertraege")
        ));
        // In a sheets folder: what belongs to a sheet is refused, also when
        // it was changed since or the sheet does not list it.
        let sheet = "vertraege/akten/2020-01-01-x-one";
        let listed = format!(
            "---\nid: 2020-01-01-x-one\nsubject: x\noriginals:\n  - {{file: vertraege/akten/Listed.pdf, sha256: {}}}\n---\n",
            "0".repeat(64)
        );
        std::fs::write(data.path().join(format!("{sheet}.md")), listed).unwrap();
        for rel in [
            "vertraege/akten/Listed.pdf".to_string(),
            format!("{sheet}.pdf"),
            format!("{sheet}-2.pdf"),
        ] {
            let e = refused(&c, &[put(&rel)]);
            assert!(e.contains("belongs to the sheet"), "{rel}: {e}");
            std::fs::remove_file(data.path().join(rel)).unwrap();
        }
        let own = put("vertraege/akten/Vertrag.pdf");
        let plan = plan_write(
            &c,
            &c.load_base().unwrap(),
            &req(&text(), std::slice::from_ref(&own)),
            today(),
        )
        .unwrap();
        assert!(plan.can_write(), "{:?}", plan.refusals);
        std::fs::remove_file(&own).unwrap();
        let given = put("vertraege/2026/Letter.pdf");
        let e = refused(&c, &[put("linked/2026/Letter.pdf")]);
        assert!(e.contains("through a link"), "{e}");
        let out = write_sheet(&c, &req(&text(), std::slice::from_ref(&given)), today()).unwrap();
        assert!(out.originals[0].outside);
        assert!(Path::new(&given).is_file() && data.path().join(COPY).is_file());
    }

    /// The full path of an inbox file is that inbox file: moved as ever.
    #[test]
    fn a_full_path_into_the_inbox_is_the_inbox_file() {
        let data = data_copy();
        let p = data.path().join("eingang/brief.pdf");
        std::fs::write(&p, b"%PDF-1.4 inbox letter").unwrap();
        let out = write_sheet(
            &cfg(data.path()),
            &req(&text(), &[p.to_string_lossy().into_owned()]),
            today(),
        )
        .unwrap();
        assert_eq!(out.originals[0].from, "eingang/brief.pdf");
        assert!(!out.originals[0].outside && !p.exists());
    }

    /// A folder in the inbox that is called like the inbox: every spelling
    /// of the inner file binds the inner bytes, whether or not a file of the
    /// same name lies one level up, and that one is never touched.
    #[test]
    fn a_folder_named_like_the_inbox_is_not_the_inbox() {
        for inbox in ["inbox", "eingang", "Post 2026"] {
            for outer in [true, false] {
                let data = data_copy();
                let root = data.path();
                if inbox != "eingang" {
                    std::fs::remove_dir_all(root.join("eingang")).unwrap();
                }
                std::fs::create_dir_all(root.join("_europenny")).unwrap();
                std::fs::write(
                    root.join("_europenny/europenny.toml"),
                    format!("[folders]\ninbox = \"{inbox}\"\nsheets = \"akten\"\n"),
                )
                .unwrap();
                let (up, inner) = (
                    root.join(inbox).join("doc.jpg"),
                    root.join(inbox).join(inbox).join("doc.jpg"),
                );
                std::fs::create_dir_all(inner.parent().unwrap()).unwrap();
                std::fs::write(&inner, "CHOSEN").unwrap();
                if outer {
                    std::fs::write(&up, "UNRELATED").unwrap();
                }
                let c = cfg(root).with_inbox_dir(inbox);
                let t = text();
                let named = format!("{inbox}/{inbox}/doc.jpg");
                let mut receipts = Vec::new();
                for given in [
                    inner.to_string_lossy().into_owned(),
                    crate::safety::shown(&inner),
                    named.clone(),
                    named.replace('/', "\\"),
                ] {
                    let o = vec![given.clone()];
                    let plan =
                        plan_write(&c, &c.load_base().unwrap(), &req(&t, &o), today()).unwrap();
                    assert!(plan.can_write(), "{given}: {:?}", plan.refusals);
                    assert_eq!(plan.originals[0].from, named, "{given}");
                    assert_eq!(
                        plan.originals[0].sha256,
                        europenny_facts::sha256_hex(b"CHOSEN"),
                        "{given}"
                    );
                    receipts.push((o, plan.receipt(&t)));
                }
                // Checked by one spelling, written by the other.
                let out = write_sheet_checked(
                    &c,
                    &req(&t, &receipts[0].0),
                    today(),
                    Some(&receipts[2].1),
                )
                .unwrap();
                assert_eq!(out.originals[0].from, named);
                assert!(!inner.exists());
                let filed = root.join(&out.originals[0].to);
                assert_eq!(std::fs::read(filed).unwrap(), b"CHOSEN");
                if outer {
                    assert_eq!(std::fs::read(&up).unwrap(), b"UNRELATED");
                }
                // One level up is still named by its own name.
                if !outer {
                    let o = vec![format!("{inbox}/doc.jpg")];
                    let plan =
                        plan_write(&c, &c.load_base().unwrap(), &req(&t, &o), today()).unwrap();
                    assert!(plan.originals.is_empty() && !plan.can_write());
                }
            }
        }
    }

    /// An absolute path that reaches the inbox through a link is refused, as
    /// a link in the inbox is.
    #[test]
    fn a_full_path_through_a_link_into_the_inbox_is_refused() {
        let data = data_copy();
        let dl = downloads();
        let real = data.path().join("eingang/scan");
        std::fs::create_dir(&real).unwrap();
        std::fs::write(real.join("doc.jpg"), "x").unwrap();
        assert!(crate::testutil::dir_link(&dl.path().join("l"), &real));
        assert!(crate::testutil::dir_link(
            &data.path().join("eingang/l"),
            &real
        ));
        let c = cfg(data.path());
        for given in [
            dl.path().join("l/doc.jpg").to_string_lossy().into_owned(),
            data.path()
                .join("eingang/l/doc.jpg")
                .to_string_lossy()
                .into_owned(),
            "eingang/l/doc.jpg".to_string(),
        ] {
            let e = refused(&c, std::slice::from_ref(&given));
            assert!(e.contains("link"), "{given}: {e}");
        }
        assert!(real.join("doc.jpg").is_file());
    }

    /// A write killed at any point: recovery leaves the file outside alone
    /// and removes a copy only while the original is still there.
    #[test]
    fn an_interrupted_copy_is_recovered() {
        for point in ["manifest", "staged", "reserved:0", "copied:0", "written"] {
            let data = data_copy();
            let dl = downloads();
            let o = vec![paper(dl.path())];
            let outside = tree_digest_all(dl.path());
            let before = tree_digest(data.path());
            let c = cfg(data.path());
            let crash = |c: &IntakeConfig| {
                faults::set(Some(&format!("crash:{point}")));
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _ = write_sheet(c, &req(&text(), &o), today());
                }));
                faults::set(None);
                assert!(r.is_err(), "{point}");
            };
            crash(&c);
            let rep = crate::recover::recover(&c).unwrap();
            assert!(
                rep.needs_look().is_empty(),
                "{point}: {}",
                rep.render_text()
            );
            assert_eq!(tree_digest_all(dl.path()), outside, "{point}");
            if point == "written" {
                assert!(data.path().join(SHEET).exists() && data.path().join(COPY).exists());
            } else {
                assert_eq!(tree_digest(data.path()), before, "{point}");
            }
        }
        // The original went away meanwhile: the copy is the only one, kept.
        let data = data_copy();
        let dl = downloads();
        let o = vec![paper(dl.path())];
        let c = cfg(data.path());
        faults::set(Some("crash:copied:0"));
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = write_sheet(&c, &req(&text(), &o), today());
        }));
        faults::set(None);
        std::fs::remove_file(&o[0]).unwrap();
        let rep = crate::recover::recover(&c).unwrap();
        assert_eq!(rep.needs_look().len(), 1, "{}", rep.render_text());
        assert!(data.path().join(COPY).exists());
    }
}
