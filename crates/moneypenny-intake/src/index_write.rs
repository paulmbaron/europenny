//! Check and write one index entry draft, and prune orphan entries. See
//! docs/INDEX.md, "Writing".
//!
//! The described file is only ever opened for reading (to hash it). The
//! entry is written under the data folder's write lock, through a hidden
//! temporary file in the same folder and a rename, with a run log line.
//! Nothing outside `_moneypenny/` is created, changed or removed; `prune`
//! deletes only entry files below `_moneypenny/index/`, and only with
//! `apply`.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use chrono::{SubsecRound, Utc};
use moneypenny_facts::edit::append_header_lines;
use moneypenny_facts::edit::{header_has, set_header_value};
use moneypenny_facts::{
    Entry, EntryFile, FOLDER_ENTRY_NAME, Finding, INDEX_DIR, IndexBase, MAX_ENTRY_BYTES,
    STAMP_BYTES, Severity, TMP_SUFFIX, entry_location, entry_target, entry_vocab_findings,
    index_root_problem, one_line, parse_entry, sha256_copy, sha256_file, sha256_hex,
    stamp_fields_given,
};
use serde::Serialize;

use crate::config::IntakeConfig;
use crate::draft::{MAX_SECTION, Problem, section};
use crate::error::{IntakeError, io_err};
use crate::index_scope::{
    IndexScope, Restamp, abs_of, covered_by, filed_originals, find_orphans, hidden_or_system,
    listing_hash, stamp_time, time_text, walk_scope,
};
use crate::journal::JournalEntry;
use crate::lock::WriteLock;
use crate::safety::{canonical_inside, is_link, shown};

/// The procedure, the fields and one example, for `index guide` and the
/// MCP tool `index_guide`. A test keeps it under 3,000 characters.
pub const INDEX_GUIDE: &str = "moneypenny index: you read a file of the data folder and draft its entry; moneypenny checks and writes it. The file stays where it is and is never changed.

Procedure
1. index_todo: the counts and the next files, stale first, then unindexed.
2. Read the file. Draft one entry: what it holds, when to open it, and the facts and deadlines a later question would ask for.
3. index_check the draft; fix every error, check again.
4. index_write the same draft. moneypenny adds sha256, size, modified and indexed and replaces an older entry of the same path.
5. When you change a file of the data folder, or learn a durable fact and write it into the file where it belongs, refresh that file's entry before the session ends.

Fields
path: the file relative to the data folder, forward slashes. A folder ends with / and covers the files below it that have no entry of their own (a research dump, a set of exports)
kind: ledger, note, draft, letter, contract, invoice, statement, research, export, photo, data or other
title: short human title
summary: one paragraph, at most 500 characters: what the file holds and when to open it
subjects: subject keys the file concerns; reuse the keys of existing sheets and entries
doc_date: the date the content speaks for (optional)
skip: a reason instead of facts, for a duplicate, generated output or a superseded draft
facts: {key, value, unit, level, note, subject, where}; subject may be left out when the entry names exactly one subject; where: a heading, page or line
deadlines: {date, what, action, subject}
Never write sha256, size, modified or indexed.

Levels
document: the file is itself the issuer's document. user: the person's own statement. estimate: calculated, inferred, or written down by an assistant without a named source; note names the inputs.

Limits: 60 facts, 30 deadlines, 16 KB. A long ledger gets the amounts, dates, identifiers, parties, decisions and current state, and a summary that says the rest is in the file. Fact sheets and their originals, the inbox and hidden files are not indexed.

Example
---
path: auto/CAR-LEDGER.md
kind: ledger
title: Car ledger
summary: Lease rate, mileage and workshop visits of the Muster Kombi since 2026. Open it for the payment history.
subjects: [lease-4711]
doc_date: 2026-11-30
facts:
  - {key: monthly_rate, value: 635.10, unit: EUR, level: user, where: \"Rates\"}
  - {key: odometer, value: 23400, unit: km, level: user, where: \"last line\"}
deadlines:
  - {date: 2027-03-01, what: \"Service due\", action: \"Book the workshop\"}
---
";

fn problem(severity: Severity, code: &'static str, message: String) -> Problem {
    Problem {
        severity,
        code,
        message,
    }
}

/// The result of checking an entry draft. Errors refuse the write.
#[derive(Debug, Clone, Serialize)]
pub struct EntryCheck {
    /// The described path, when the draft gives a readable one.
    pub path: Option<String>,
    /// Where the entry would be written, relative to the data folder.
    pub location: Option<String>,
    pub folder: bool,
    /// An entry for this path exists and would be replaced.
    pub replaces: bool,
    /// Errors and warnings of the entry's fields, as the loader gives them.
    pub structure: Vec<Finding>,
    /// `stamp_given`, `out_of_scope`, `missing`, `link`, `spelling`,
    /// `not_a_file`, `not_a_folder`, `fact_layer`, `location_taken`,
    /// `described_by_sheet`.
    pub problems: Vec<Problem>,
    /// Vocabulary notes on the facts: aliases and kind mismatches
    /// (warnings), unknown keys and kinds (information).
    pub vocabulary: Vec<Finding>,
    #[serde(skip)]
    pub entry: Option<Entry>,
}

fn finding_text(f: &Finding) -> String {
    match &f.key {
        Some(k) => format!("{k}: {}", f.message),
        None => f.message.clone(),
    }
}

impl EntryCheck {
    /// Why a write would be refused; empty when it would not.
    pub fn blocking(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .structure
            .iter()
            .filter(|f| f.severity == Severity::Error)
            .map(finding_text)
            .collect();
        out.extend(
            self.problems
                .iter()
                .filter(|p| p.severity == Severity::Error)
                .map(|p| p.message.clone()),
        );
        out
    }

    pub fn can_write(&self) -> bool {
        self.blocking().is_empty()
    }

    /// Warnings to put to the person.
    pub fn warnings(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .structure
            .iter()
            .filter(|f| f.severity == Severity::Warning)
            .map(finding_text)
            .collect();
        out.extend(
            self.problems
                .iter()
                .filter(|p| p.severity == Severity::Warning)
                .map(|p| p.message.clone()),
        );
        out.extend(
            self.vocabulary
                .iter()
                .filter(|f| f.severity == Severity::Warning)
                .map(finding_text),
        );
        out
    }

    /// Information only.
    pub fn notes(&self) -> Vec<String> {
        self.vocabulary
            .iter()
            .filter(|f| f.severity == Severity::Info)
            .map(finding_text)
            .collect()
    }

    /// 2 refused, 1 warnings, 0 clean.
    pub fn exit_code(&self) -> i32 {
        if !self.can_write() {
            2
        } else if !self.warnings().is_empty() {
            1
        } else {
            0
        }
    }

    pub fn render_text(&self) -> String {
        let mut s = String::new();
        let what = if self.folder { "folder entry" } else { "entry" };
        let _ = writeln!(
            s,
            "{what} for {}{}",
            one_line(self.path.as_deref().unwrap_or("(no path)")),
            if self.replaces {
                " (replaces the existing entry)"
            } else {
                ""
            }
        );
        let blocking = self.blocking();
        let warnings = self.warnings();
        if blocking.is_empty() {
            let _ = writeln!(
                s,
                "result: can be written; {} warning{}",
                warnings.len(),
                if warnings.len() == 1 { "" } else { "s" }
            );
        } else {
            let _ = writeln!(
                s,
                "result: NOT writable until fixed ({} error{})",
                blocking.len(),
                if blocking.len() == 1 { "" } else { "s" }
            );
            section(&mut s, "errors", &blocking, "errors");
        }
        section(&mut s, "warnings", &warnings, "warnings");
        section(&mut s, "notes (information only)", &self.notes(), "notes");
        s
    }
}

/// Problems of the described file or folder on disk: each segment must
/// exist with exactly this spelling and must not be a link, the last must
/// be a file (a folder for a folder entry), and the canonical path must lie
/// inside the data folder. Only metadata is read.
fn target_problems(root: &Path, path: &str, folder: bool) -> Vec<Problem> {
    let segs: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    let mut cur = root.to_path_buf();
    for (i, seg) in segs.iter().enumerate() {
        let spelled = std::fs::read_dir(&cur).ok().and_then(|rd| {
            rd.filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .find(|n| n.to_lowercase() == seg.to_lowercase())
        });
        match spelled {
            None => {
                return vec![problem(
                    Severity::Error,
                    "missing",
                    format!(
                        "`{path}` does not exist in the data folder; give the path of an existing file"
                    ),
                )];
            }
            Some(n) if n != *seg => {
                return vec![problem(
                    Severity::Error,
                    "spelling",
                    format!(
                        "`{seg}` is spelled `{n}` on disk; write the path as the folder shows it"
                    ),
                )];
            }
            Some(_) => {}
        }
        cur.push(seg);
        if is_link(&cur) {
            return vec![problem(
                Severity::Error,
                "link",
                format!(
                    "`{}` is a link; links are not indexed or followed",
                    segs[..=i].join("/")
                ),
            )];
        }
    }
    let Ok(meta) = std::fs::symlink_metadata(&cur) else {
        return vec![problem(
            Severity::Error,
            "missing",
            format!("`{path}` cannot be read"),
        )];
    };
    if folder && !meta.is_dir() {
        return vec![problem(
            Severity::Error,
            "not_a_folder",
            format!("`{path}` ends with / but is not a folder; leave out the / for a file"),
        )];
    }
    if hidden_or_system(&meta) {
        return vec![problem(
            Severity::Error,
            "out_of_scope",
            format!("`{path}` has the hidden or system attribute; such files are not indexed"),
        )];
    }
    if !folder && !meta.is_file() {
        let hint = if meta.is_dir() {
            "; a folder entry ends with /"
        } else {
            ""
        };
        return vec![problem(
            Severity::Error,
            "not_a_file",
            format!("`{path}` is not a regular file{hint}"),
        )];
    }
    let inside = std::fs::canonicalize(root)
        .map_err(|e| e.to_string())
        .and_then(|r| canonical_inside(&r, &cur));
    if let Err(e) = inside {
        return vec![problem(Severity::Error, "link", one_line(&e))];
    }
    Vec::new()
}

/// Problems of the entry's location: no folder on the way may be a file or
/// a link, the location itself may not be a folder, and an entry already
/// there must describe the same path (another spelling of it would be
/// overwritten). Returns the problems and whether an entry would be replaced.
fn location_problems(
    cfg: &IntakeConfig,
    root: &Path,
    location: &str,
    path: &str,
) -> (Vec<Problem>, bool) {
    let segs: Vec<&str> = location.split('/').collect();
    let mut cur = root.to_path_buf();
    for (i, seg) in segs.iter().enumerate() {
        cur.push(seg);
        let Ok(meta) = std::fs::symlink_metadata(&cur) else {
            return (Vec::new(), false);
        };
        let last = i + 1 == segs.len();
        let taken = |why: &str| {
            problem(
                Severity::Error,
                "location_taken",
                format!(
                    "the entry location {location} is taken: {} {why}; an entry of a file and one of a folder may not share a name",
                    segs[..=i].join("/")
                ),
            )
        };
        if meta.file_type().is_symlink() {
            return (vec![taken("is a link")], false);
        }
        if !last && !meta.is_dir() {
            return (vec![taken("is a file")], false);
        }
        if last && meta.is_dir() {
            return (vec![taken("is a folder")], false);
        }
    }
    // An entry is there: it must be one of the same path. One whose path
    // differs only in case (a folder renamed in case) is the same file's.
    let text = match std::fs::read(&cur).map(String::from_utf8) {
        Ok(Ok(t)) => t,
        Ok(Err(_)) => {
            return (
                vec![problem(
                    Severity::Error,
                    "location_unreadable",
                    format!(
                        "the entry already at {location} is not valid UTF-8; look at it and remove it by hand before writing a new one"
                    ),
                )],
                true,
            );
        }
        Err(e) => {
            return (
                vec![problem(
                    Severity::Error,
                    "location_unreadable",
                    format!("the entry already at {location} cannot be read: {e}"),
                )],
                true,
            );
        }
    };
    let other = parse_entry(&text, None, &cfg.facts)
        .entry
        .map(|e| e.path)
        .filter(|p| p.to_lowercase() != path.to_lowercase());
    match other {
        Some(p) => (
            vec![problem(
                Severity::Error,
                "location_taken",
                format!(
                    "the entry location {location} holds the entry of `{}`; remove or rename it first",
                    one_line(&p)
                ),
            )],
            true,
        ),
        None => (Vec::new(), true),
    }
}

/// Check an entry draft against the data folder: fields and limits, that
/// the path is in scope and exists, that the entry location is free of
/// clashes, and the vocabulary notes. Writes nothing.
pub fn check_entry(cfg: &IntakeConfig, text: &str) -> Result<EntryCheck, IntakeError> {
    let root = cfg.require_data()?;
    let parsed = parse_entry(text, None, &cfg.facts);
    let mut check = EntryCheck {
        path: parsed.entry.as_ref().map(|e| e.path.clone()),
        location: None,
        folder: parsed.entry.as_ref().is_some_and(Entry::is_folder),
        replaces: false,
        structure: parsed.issues,
        problems: Vec::new(),
        vocabulary: Vec::new(),
        entry: parsed.entry,
    };
    let given = stamp_fields_given(text);
    if !given.is_empty() {
        check.problems.push(problem(
            Severity::Error,
            "stamp_given",
            format!(
                "the draft carries {}; moneypenny writes these itself: leave them out",
                given
                    .iter()
                    .map(|f| format!("`{f}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ));
    }
    // The loader refuses an entry over the limit; the draft also leaves room
    // for the stamp lines, so a draft the check passes cannot fail at write.
    if text.len() <= MAX_ENTRY_BYTES && text.len() + STAMP_BYTES > MAX_ENTRY_BYTES {
        check.problems.push(problem(
            Severity::Error,
            "too_large",
            format!(
                "the draft is {} bytes; with the stamp lines moneypenny adds it would pass {MAX_ENTRY_BYTES} (16 KB): keep it under {} bytes",
                text.len(),
                MAX_ENTRY_BYTES - STAMP_BYTES
            ),
        ));
    }
    let Some(entry) = check.entry.clone() else {
        return Ok(check);
    };
    let scope = IndexScope::load(cfg)?;
    if let Some(why) = scope.refusal(&entry.path) {
        let code = if why.contains("fact layer") {
            "fact_layer"
        } else {
            "out_of_scope"
        };
        check.problems.push(problem(Severity::Error, code, why));
        return Ok(check);
    }
    let target = target_problems(root, &entry.path, entry.is_folder());
    let target_ok = target.is_empty();
    check.problems.extend(target);
    let base = cfg.load_base()?;
    for sheet in base.sheets() {
        if sheet.originals.iter().any(|o| o.file == entry.path) {
            check.problems.push(problem(
                Severity::Error,
                "fact_layer",
                format!(
                    "`{}` is a filed original of the sheet {}; it belongs to the fact layer",
                    entry.path, sheet.id
                ),
            ));
        } else if sheet.source.iter().any(|s| s == &entry.path) {
            check.problems.push(problem(
                Severity::Warning,
                "described_by_sheet",
                format!(
                    "the sheet {} already has `{}` as its source; index only what the sheet does not hold",
                    sheet.id, entry.path
                ),
            ));
        }
    }
    if let Some(location) = entry_location(&entry.path) {
        if target_ok {
            let (problems, replaces) = location_problems(cfg, root, &location, &entry.path);
            check.problems.extend(problems);
            check.replaces = replaces;
        }
        check.location = Some(location);
    }
    check.vocabulary = entry_vocab_findings(&entry, &base);
    Ok(check)
}

/// What a write did.
#[derive(Debug, Clone, Serialize)]
pub struct EntryWritten {
    pub path: String,
    /// The entry file, relative to the data folder.
    pub location: String,
    /// The SHA-256 written: of the file, or of a folder's listing.
    pub sha256: String,
    pub size: u64,
    /// The file's modification time stamped (a folder: the newest covered).
    pub modified: Option<String>,
    pub indexed: String,
    pub replaced: bool,
    /// Index folders or the entry file renamed to the path's spelling.
    pub renamed: Vec<String>,
    /// For a folder entry: how many files it covers.
    pub covered_files: Option<usize>,
    pub check: EntryCheck,
    /// Problems after the write (a run log line not written).
    pub warnings: Vec<String>,
}

impl EntryWritten {
    /// 1 when there are warnings to put to the person, else 0.
    pub fn exit_code(&self) -> i32 {
        i32::from(!self.check.warnings().is_empty() || !self.warnings.is_empty())
    }

    pub fn render_text(&self) -> String {
        let mut s = String::new();
        let covered = match self.covered_files {
            Some(n) => format!(", covering {n} file{}", if n == 1 { "" } else { "s" }),
            None => String::new(),
        };
        let _ = writeln!(
            s,
            "{} the entry for {}{covered}: {}",
            if self.replaced { "replaced" } else { "wrote" },
            one_line(&self.path),
            self.location
        );
        section(&mut s, "warnings", &self.check.warnings(), "warnings");
        section(
            &mut s,
            "notes (information only)",
            &self.check.notes(),
            "notes",
        );
        section(
            &mut s,
            "renamed in the index to the path's spelling",
            &self.renamed,
            "names",
        );
        section(&mut s, "after the write", &self.warnings, "lines");
        s
    }
}

/// Make the entry's folder below the index: every folder from the data
/// folder down is created one by one, never through a link or a file, and
/// the canonical folder must lie inside the canonical index folder.
///
/// Below the index, a folder whose name differs from the entry's path only
/// in case is renamed to the new spelling when the data folder no longer
/// holds the old spelling (the person renamed `Auto` to `auto`), so the
/// entries below it keep describing their files; when both spellings exist
/// in the data folder (a case-sensitive file system), the new folder is
/// made beside the old one. See [`case_step`]. The renames are returned.
/// Runs under the write lock.
fn ensure_index_folder(
    root: &Path,
    location: &str,
    path: &str,
) -> Result<(PathBuf, Vec<String>), String> {
    if let Some(why) = index_root_problem(root) {
        return Err(why);
    }
    let segs: Vec<&str> = location.split('/').collect();
    let data_segs: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    let fixed = INDEX_DIR.split('/').count();
    let mut renamed: Vec<String> = Vec::new();
    let mut cur = root.to_path_buf();
    for (i, seg) in segs[..segs.len().saturating_sub(1)].iter().enumerate() {
        let mut beside = false;
        if i >= fixed {
            let data_parent = data_segs[..i - fixed]
                .iter()
                .fold(root.to_path_buf(), |p, s| p.join(s));
            match case_step(&names_in(&cur), &names_in(&data_parent), seg, "") {
                CaseStep::Rename(old) => {
                    let from = cur.join(&old);
                    if std::fs::symlink_metadata(&from)
                        .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
                    {
                        std::fs::rename(&from, cur.join(seg))
                            .map_err(|e| format!("renaming {} to {seg}: {e}", shown(&from)))?;
                        renamed.push(format!("{}/{old} -> {seg}", segs[..i].join("/")));
                    }
                }
                CaseStep::Beside => beside = true,
                CaseStep::Exact | CaseStep::New => {}
            }
        }
        cur.push(seg);
        match std::fs::symlink_metadata(&cur) {
            // The other spelling answered: this file system cannot keep the
            // two apart, and writing here would mix them.
            Ok(_) if beside => {
                return Err(format!(
                    "{} exists in another case and both spellings are in use in the data folder; the entry is not written",
                    shown(&cur)
                ));
            }
            Ok(m) if m.is_dir() && !m.file_type().is_symlink() => {}
            Ok(_) => {
                return Err(format!(
                    "{} is a link or a file; the entry is not written there",
                    shown(&cur)
                ));
            }
            Err(_) => std::fs::create_dir(&cur).map_err(|e| format!("{}: {e}", shown(&cur)))?,
        }
    }
    let canon_index = canonical_index(root)?;
    canonical_inside(&canon_index, &cur)?;
    Ok((cur, renamed))
}

/// The canonical index folder, after checking that it is in place (no link
/// on the way, resolving to `<data>/_moneypenny/index`).
fn canonical_index(root: &Path) -> Result<PathBuf, String> {
    if let Some(why) = index_root_problem(root) {
        return Err(why);
    }
    let dir = INDEX_DIR
        .split('/')
        .fold(root.to_path_buf(), |p, s| p.join(s));
    std::fs::canonicalize(&dir).map_err(|e| format!("{}: {e}", shown(&dir)))
}

/// The names in `dir`; empty when it cannot be read.
fn names_in(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// What to do with a name below the index that `wanted` should have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CaseStep {
    /// `wanted` is there as spelled.
    Exact,
    /// Not there in any case: create it.
    New,
    /// There in another case only, and the data folder no longer holds that
    /// spelling: rename it to `wanted`.
    Rename(String),
    /// There in another case, and the data folder still holds that spelling
    /// too: leave it, it serves those files; `wanted` is made beside it.
    Beside,
}

/// The case decision for one name below the index, on two listings: the
/// names in the index folder (`index_names`) and in the matching folder of
/// the data folder (`data_names`). `suffix` is what the index adds to a
/// data name (`.md` for an entry file, nothing for a folder). A pure
/// decision on strings.
pub(crate) fn case_step(
    index_names: &[String],
    data_names: &[String],
    wanted: &str,
    suffix: &str,
) -> CaseStep {
    if index_names.iter().any(|n| n == wanted) {
        return CaseStep::Exact;
    }
    let lower = wanted.to_lowercase();
    match index_names.iter().find(|n| n.to_lowercase() == lower) {
        None => CaseStep::New,
        Some(old) => {
            let described = old.strip_suffix(suffix).unwrap_or(old);
            if data_names.iter().any(|d| d == described) {
                CaseStep::Beside
            } else {
                CaseStep::Rename(old.clone())
            }
        }
    }
}

/// Write `text` to `target` through a hidden temporary file in the same
/// folder and a rename. On failure the temporary file is removed.
fn replace_via_tmp(target: &Path, text: &str) -> Result<(), IntakeError> {
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = target.with_file_name(format!(".{name}.moneypenny-tmp"));
    // A temporary file of an interrupted earlier write of this entry is ours.
    if std::fs::symlink_metadata(&tmp).is_ok_and(|m| m.is_file()) {
        std::fs::remove_file(&tmp).map_err(io_err(&tmp))?;
    }
    let write = || -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        drop(f);
        crate::write::fault("index-rename")?;
        std::fs::rename(&tmp, target)
    };
    write().map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        io_err(target)(e)
    })
}

/// Check the draft, hash the file (or the folder's listing), and write the
/// entry with `sha256`, `size`, `modified` and `indexed` added, under the
/// write lock, through a temporary file and a rename. An existing entry of
/// the same path is replaced. A refused draft changes nothing.
pub fn write_entry(cfg: &IntakeConfig, text: &str) -> Result<EntryWritten, IntakeError> {
    let root = cfg.require_data()?;
    let lock = WriteLock::acquire(root, None).map_err(IntakeError::from_lock)?;
    let check = check_entry(cfg, text)?;
    let blocking = check.blocking();
    if !blocking.is_empty() {
        return Err(IntakeError::Refused(blocking));
    }
    let (Some(entry), Some(location)) = (check.entry.clone(), check.location.clone()) else {
        return Err(IntakeError::Refused(vec![
            "the draft has no usable path".into(),
        ]));
    };
    // The loader must read this location as this path, or the entry would
    // be written and then ignored.
    if entry_target(&location).as_deref() != Some(entry.path.as_str()) {
        return Err(IntakeError::Refused(vec![format!(
            "the entry location {location} would not read back as `{}`; nothing was written",
            one_line(&entry.path)
        )]));
    }
    let indexed = time_text(Utc::now().trunc_subsecs(0));
    let abs = abs_of(root, &entry.path);
    let (sha256, size, modified, covered_files) = if entry.is_folder() {
        let scope = IndexScope::load(cfg)?;
        let index = IndexBase::load(root, &cfg.facts)?;
        let walk = walk_scope(root, &scope, &filed_originals(cfg)?);
        let covered = covered_by(&walk.files, &index, &entry.path);
        let (h, s, m) = listing_hash(&covered);
        (h, s, m, Some(covered.len()))
    } else {
        // The time and size before the content: a change while hashing
        // leaves stamps that no longer match, and the next check hashes.
        let meta = std::fs::metadata(&abs).map_err(io_err(&abs))?;
        let modified = meta.modified().ok().map(stamp_time);
        // Opened for reading only.
        let mut f = std::fs::File::open(&abs).map_err(io_err(&abs))?;
        let (h, s) = sha256_copy(&mut f, &mut std::io::sink()).map_err(io_err(&abs))?;
        (h, s, modified, None)
    };
    let mut lines = vec![format!("sha256: {sha256}"), format!("size: {size}")];
    if let Some(m) = modified {
        lines.push(format!("modified: {}", time_text(m)));
    }
    lines.push(format!("indexed: {indexed}"));
    let stamped = append_header_lines(text, &lines)?;
    if stamped.len() > MAX_ENTRY_BYTES {
        return Err(IntakeError::Refused(vec![format!(
            "with the stamps added the entry is {} bytes; at most {MAX_ENTRY_BYTES}: shorten it",
            stamped.len()
        )]));
    }
    let verify = parse_entry(&stamped, Some(&location), &cfg.facts);
    let errors: Vec<String> = verify
        .issues
        .iter()
        .filter(|f| f.severity == Severity::Error)
        .map(finding_text)
        .collect();
    if verify.entry.is_none() || !errors.is_empty() {
        let mut reasons =
            vec!["the stamped entry did not read back cleanly; nothing was written".to_string()];
        reasons.extend(errors);
        return Err(IntakeError::Refused(reasons));
    }
    lock.verify("index-write")
        .map_err(|e| IntakeError::Refused(vec![e]))?;
    let (folder, mut renamed) = ensure_index_folder(root, &location, &entry.path)
        .map_err(|e| IntakeError::Refused(vec![e]))?;
    let name = location.rsplit('/').next().unwrap_or(FOLDER_ENTRY_NAME);
    let target = folder.join(name);
    // An entry file spelled in another case is the same entry when its file
    // is gone from the data folder: give it this spelling first, so the
    // replacement carries it. When the data folder holds both spellings,
    // the other entry stays and this one is written beside it.
    if !entry.is_folder() {
        let data_parent = abs.parent().map(Path::to_path_buf).unwrap_or_default();
        match case_step(&names_in(&folder), &names_in(&data_parent), name, ".md") {
            CaseStep::Rename(old) => {
                let from = folder.join(&old);
                if std::fs::symlink_metadata(&from).is_ok_and(|m| m.is_file()) {
                    std::fs::rename(&from, &target).map_err(io_err(&from))?;
                    renamed.push(format!("{old} -> {name}"));
                }
            }
            CaseStep::Beside if std::fs::symlink_metadata(&target).is_ok() => {
                return Err(IntakeError::Refused(vec![format!(
                    "{location} exists in another case and both files are in the data folder; this file system cannot keep their entries apart; nothing was written"
                )]));
            }
            _ => {}
        }
    }
    let replaced = std::fs::symlink_metadata(&target).is_ok();
    replace_via_tmp(&target, &stamped)?;
    let mut detail = format!(
        "{} entry of {} (sha256 {sha256}, {size} bytes)",
        if replaced { "replaced" } else { "new" },
        entry.path
    );
    if !renamed.is_empty() {
        detail.push_str(&format!("; renamed in the index: {}", renamed.join(", ")));
    }
    let mut warnings = Vec::new();
    warnings.extend(crate::journal::note(
        &lock,
        root,
        &JournalEntry::new("index_write", "ok")
            .id(entry.path.clone())
            .path(location.clone(), sha256_hex(stamped.as_bytes()))
            .detail(detail),
    ));
    Ok(EntryWritten {
        path: entry.path,
        location,
        sha256,
        size,
        modified: modified.map(time_text),
        indexed,
        replaced,
        renamed,
        covered_files,
        check,
        warnings,
    })
}

/// Refresh the `size` and `modified` stamps of entries whose file was
/// touched but whose content is the one indexed, under `lock`. Each entry
/// is rewritten through a temporary file only when it reads back cleanly at
/// its location. Returns the paths refreshed and the problems.
pub(crate) fn restamp_entries(
    lock: &WriteLock,
    root: &Path,
    cfg: &IntakeConfig,
    items: &[Restamp],
) -> (Vec<String>, Vec<String>) {
    let mut done: Vec<String> = Vec::new();
    let mut problems: Vec<String> = Vec::new();
    let now = time_text(Utc::now().trunc_subsecs(0));
    for r in items {
        let abs = abs_of(root, &r.location);
        let outcome = (|| -> Result<String, String> {
            // Checked again under the lock: the index in place, the entry a
            // regular file inside it, the file still of the stamped size and
            // time and still of the hash the entry holds.
            lock.verify("index-restamp")?;
            let canon_index = canonical_index(root)?;
            if !std::fs::symlink_metadata(&abs).is_ok_and(|m| m.is_file()) {
                return Err("not a regular entry file".into());
            }
            canonical_inside(&canon_index, &abs)?;
            let file = abs_of(root, &r.path);
            let meta = std::fs::symlink_metadata(&file).map_err(|e| e.to_string())?;
            if !meta.is_file()
                || meta.len() != r.size
                || meta.modified().ok().map(stamp_time) != r.modified
                || sha256_file(&file).map_err(|e| e.to_string())? != r.sha256
            {
                return Err("the file changed meanwhile".into());
            }
            let text = std::fs::read_to_string(&abs).map_err(|e| e.to_string())?;
            let mut out = text.clone();
            let mut add: Vec<String> = Vec::new();
            let mut set = |name: &str, value: String, out: &mut String| -> Result<(), String> {
                if header_has(out, name).map_err(|e| e.to_string())? {
                    *out = set_header_value(out, name, &value).map_err(|e| e.to_string())?;
                } else {
                    add.push(format!("{name}: {value}"));
                }
                Ok(())
            };
            set("size", r.size.to_string(), &mut out)?;
            if let Some(m) = r.modified {
                set("modified", time_text(m), &mut out)?;
            }
            set("indexed", now.clone(), &mut out)?;
            if !add.is_empty() {
                out = append_header_lines(&out, &add).map_err(|e| e.to_string())?;
            }
            let before = parse_entry(&text, Some(&r.location), &cfg.facts);
            let after = parse_entry(&out, Some(&r.location), &cfg.facts);
            let errors = |p: &moneypenny_facts::ParsedEntry| {
                p.issues
                    .iter()
                    .filter(|f| f.severity == Severity::Error)
                    .count()
            };
            let path = after.entry.as_ref().map(|e| e.path.clone());
            let same = after
                .entry
                .as_ref()
                .is_some_and(|e| e.sha256.as_deref() == Some(r.sha256.as_str()));
            if path.is_none() || !same || errors(&after) > errors(&before) {
                return Err("the refreshed entry did not read back cleanly".into());
            }
            replace_via_tmp(&abs, &out).map_err(|e| e.to_string())?;
            Ok(path.unwrap_or_default())
        })();
        match outcome {
            Ok(p) => done.push(p),
            Err(e) => problems.push(format!("{}: stamps not refreshed: {e}", r.location)),
        }
    }
    if !done.is_empty() {
        let mut line = JournalEntry::new("index_restamp", "ok").detail(format!(
            "{} entries: file touched, content unchanged; size and modified refreshed",
            done.len()
        ));
        for p in &done {
            line = line.id(p.clone());
        }
        problems.extend(crate::journal::note(lock, root, &line));
    }
    (done, problems)
}

/// Why `location` (relative to the data folder) may not be deleted by
/// `prune`; `None` when it may: an entry file below `_moneypenny/index/`, or
/// the hidden temporary file of an interrupted entry write there, and
/// nothing else. A pure decision on the text.
pub fn prune_target_refusal(location: &str) -> Option<String> {
    let plain = !location.contains(['\\', ':'])
        && location.starts_with(&format!("{INDEX_DIR}/"))
        && location
            .split('/')
            .all(|s| !s.is_empty() && s != "." && s != "..");
    let name = location.rsplit('/').next().unwrap_or_default();
    let leftover =
        name.starts_with('.') && name.ends_with(TMP_SUFFIX) && name.len() > 1 + TMP_SUFFIX.len();
    if !plain || (entry_target(location).is_none() && !leftover) {
        return Some(format!(
            "`{}` is not an entry file below {INDEX_DIR}/; prune deletes nothing else",
            one_line(location)
        ));
    }
    None
}

/// Most orphans prune removes without `--expect`, as a count and as a share
/// of all entries: more than this many and more than this share is refused.
const PRUNE_SAFE_COUNT: usize = 20;
const PRUNE_SAFE_PERCENT: usize = 10;
/// Entries below one missing folder from which prune needs `--expect`.
const PRUNE_FOLDER_ENTRIES: usize = 5;

/// Why removing `orphans` (of `entries` entry files in all) looks like a
/// moved or missing folder rather than deleted files: a missing folder (the
/// topmost missing folder above an orphan, with the number of orphans below
/// it, in `missing_folders`) that holds 5 or more entries, or more than 20
/// orphans that are more than 10 percent of all entries. Empty when prune
/// may go ahead. A pure decision.
pub fn prune_guard(
    orphans: usize,
    entries: usize,
    missing_folders: &[(String, usize)],
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (folder, n) in missing_folders {
        if *n >= PRUNE_FOLDER_ENTRIES {
            out.push(format!(
                "the folder `{}` is gone with {n} entries below it; if it was moved, renamed or is not synced, put it back instead",
                one_line(folder)
            ));
        }
    }
    if orphans > PRUNE_SAFE_COUNT && orphans * 100 > entries * PRUNE_SAFE_PERCENT {
        out.push(format!(
            "{orphans} of {entries} entries are orphans, more than {PRUNE_SAFE_COUNT} and more than {PRUNE_SAFE_PERCENT} percent"
        ));
    }
    out
}

/// The topmost folder above (or of, for a folder entry) `path` that is gone
/// from the data folder, ending with `/`; `None` when only the file is gone.
fn topmost_missing_folder(root: &Path, path: &str) -> Option<String> {
    let segs: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    let folders = if path.ends_with('/') {
        segs.len()
    } else {
        segs.len().saturating_sub(1)
    };
    (1..=folders)
        .map(|n| segs[..n].join("/"))
        .find(|f| {
            matches!(
                std::fs::symlink_metadata(abs_of(root, f)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound
            )
        })
        .map(|f| format!("{f}/"))
}

/// What `prune` is asked to do.
#[derive(Debug, Clone, Copy, Default)]
pub struct PruneOptions {
    /// Delete; without it prune only lists.
    pub apply: bool,
    /// The number of orphans the person expects, from a dry run: required
    /// when the guard objects, and when given it must match.
    pub expect: Option<usize>,
}

/// What `prune` found and did.
#[derive(Debug, Clone, Serialize)]
pub struct PruneReport {
    /// False for a dry run: nothing was deleted.
    pub applied: bool,
    pub orphans: Vec<EntryFile>,
    /// Temporary files of interrupted entry writes.
    pub leftovers: Vec<String>,
    /// Folders that are gone, each the topmost missing folder above some
    /// orphans, with how many: `<folder>/ (N entries)`.
    pub missing_folders: Vec<String>,
    /// Why a removal of all orphans needs `--expect` (see [`prune_guard`]).
    pub guard: Vec<String>,
    /// Files deleted (entries and leftovers), relative to the data folder.
    pub removed: Vec<String>,
    /// Files left in place, with the reason.
    pub kept: Vec<String>,
    pub warnings: Vec<String>,
}

impl PruneReport {
    /// 1 when an orphan could not be removed, else 0.
    pub fn exit_code(&self) -> i32 {
        i32::from(!self.kept.is_empty())
    }

    pub fn render_text(&self) -> String {
        let mut s = String::new();
        if self.orphans.is_empty() && self.leftovers.is_empty() {
            let _ = writeln!(s, "no orphan entries");
            return s;
        }
        if self.applied {
            let _ = writeln!(
                s,
                "removed {} file{} from the index (entries whose file is gone, leftover temporary files):",
                self.removed.len(),
                if self.removed.len() == 1 { "" } else { "s" }
            );
            for r in self.removed.iter().take(MAX_SECTION * 4) {
                let _ = writeln!(s, "  {}", one_line(r));
            }
        } else {
            let n = self.orphans.len();
            let how = if self.guard.is_empty() {
                "--apply".to_string()
            } else {
                format!("--apply --expect {n}")
            };
            let _ = writeln!(
                s,
                "dry run: {n} orphan entr{} would be removed (the file is gone), and {} leftover temporary file{}; run again with {how} to remove them:",
                if n == 1 { "y" } else { "ies" },
                self.leftovers.len(),
                if self.leftovers.len() == 1 { "" } else { "s" },
            );
            for o in self.orphans.iter().take(MAX_SECTION * 4) {
                let _ = writeln!(s, "  {} ({})", one_line(&o.location), one_line(&o.path));
            }
            for l in self.leftovers.iter().take(MAX_SECTION) {
                let _ = writeln!(s, "  {}", one_line(l));
            }
        }
        section(
            &mut s,
            "folders that are gone",
            &self.missing_folders,
            "folders",
        );
        section(&mut s, "look first", &self.guard, "lines");
        section(&mut s, "kept", &self.kept, "entries");
        section(&mut s, "warnings", &self.warnings, "lines");
        s
    }
}

/// Remove the entries whose file or folder is gone, and leftover temporary
/// files in the index. Without `apply` this lists them and changes nothing.
/// With `apply` it refuses when [`prune_guard`] objects and `expect` does
/// not name the number of orphans found (or `expect` is given and differs);
/// otherwise it deletes, under the write lock, each one that passes
/// [`prune_target_refusal`], is a regular file (not a link) inside the
/// canonical index folder and, for an entry, whose file is still gone; then
/// the folders below the index it emptied. A linked index is refused.
pub fn prune_index(cfg: &IntakeConfig, opts: &PruneOptions) -> Result<PruneReport, IntakeError> {
    let root = cfg.require_data()?;
    if let Some(why) = index_root_problem(root) {
        return Err(IntakeError::Refused(vec![why]));
    }
    let lock = if opts.apply {
        Some(WriteLock::acquire(root, None).map_err(IntakeError::from_lock)?)
    } else {
        None
    };
    let index = IndexBase::load(root, &cfg.facts)?;
    let orphans = find_orphans(root, &index);
    let mut missing: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for o in &orphans {
        if let Some(f) = topmost_missing_folder(root, &o.path) {
            *missing.entry(f).or_default() += 1;
        }
    }
    let missing_folders: Vec<(String, usize)> = missing.into_iter().collect();
    let guard = prune_guard(orphans.len(), index.files().len(), &missing_folders);
    let mut report = PruneReport {
        applied: opts.apply,
        orphans: orphans.clone(),
        leftovers: index.leftovers().to_vec(),
        guard,
        missing_folders: missing_folders
            .iter()
            .map(|(f, n)| format!("{f} ({n} entries)"))
            .collect(),
        removed: Vec::new(),
        kept: Vec::new(),
        warnings: Vec::new(),
    };
    let Some(lock) = lock else {
        report.applied = false;
        return Ok(report);
    };
    let n = orphans.len();
    if let Some(e) = opts.expect
        && e != n
    {
        return Err(IntakeError::Refused(vec![format!(
            "prune found {n} orphan entries, not the {e} expected; nothing was deleted: run it without --apply and look again"
        )]));
    }
    if !report.guard.is_empty() && opts.expect != Some(n) {
        let mut why = report.guard.clone();
        why.push(format!(
            "nothing was deleted; when these {n} entries really are to go, run prune --apply --expect {n}"
        ));
        return Err(IntakeError::Refused(why));
    }
    if orphans.is_empty() && report.leftovers.is_empty() {
        return Ok(report);
    }
    lock.verify("index-prune")
        .map_err(|e| IntakeError::Refused(vec![e]))?;
    // Under the lock: the index still in place, and every deletion inside it.
    let canon_index = canonical_index(root).map_err(|e| IntakeError::Refused(vec![e]))?;
    let targets = orphans
        .iter()
        .map(|o| (o.location.clone(), Some(o.path.clone())))
        .chain(report.leftovers.iter().map(|l| (l.clone(), None)));
    for (location, described) in targets.collect::<Vec<_>>() {
        if let Some(why) = prune_target_refusal(&location) {
            report.kept.push(why);
            continue;
        }
        let abs = location
            .split('/')
            .fold(root.to_path_buf(), |p, s| p.join(s));
        let regular = std::fs::symlink_metadata(&abs).is_ok_and(|m| m.is_file());
        let inside = canonical_inside(&canon_index, &abs).is_ok();
        // Looked at again under the lock: a file that came back keeps its entry.
        let gone = described.as_deref().is_none_or(|p| {
            matches!(
                std::fs::symlink_metadata(abs_of(root, p)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound
            )
        });
        if !regular || !inside || !gone {
            report.kept.push(format!(
                "{location}: not a regular file inside the index, or its file is back; left in place"
            ));
            continue;
        }
        match std::fs::remove_file(&abs) {
            Ok(()) => {
                report.removed.push(location.clone());
                remove_empty_parents(&abs, &canon_index);
            }
            Err(e) => report.kept.push(format!("{location}: {e}")),
        }
    }
    if !report.removed.is_empty() {
        let mut line = JournalEntry::new("index_prune", "ok").detail(format!(
            "{} files removed from the index",
            report.removed.len()
        ));
        for r in &report.removed {
            line = line.path(r.clone(), String::new());
        }
        report
            .warnings
            .extend(crate::journal::note(&lock, root, &line));
    }
    Ok(report)
}

/// Remove the folders above `file` that are now empty, up to (not
/// including) the index folder. A folder with anything in it stays.
fn remove_empty_parents(file: &Path, canon_index: &Path) {
    let mut cur = file.parent();
    while let Some(dir) = cur {
        let Ok(c) = std::fs::canonicalize(dir) else {
            return;
        };
        if c == canon_index || !c.starts_with(canon_index) || is_link(dir) {
            return;
        }
        if std::fs::remove_dir(dir).is_err() {
            return;
        }
        cur = dir.parent();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_guide_stays_short_and_names_every_field() {
        let n = INDEX_GUIDE.chars().count();
        assert!(n < 3_000, "the guide has {n} characters");
        for f in [
            "path:",
            "kind:",
            "title:",
            "summary:",
            "subjects:",
            "doc_date:",
            "skip:",
            "facts:",
            "deadlines:",
            "index_check",
            "index_write",
            "index_todo",
        ] {
            assert!(INDEX_GUIDE.contains(f), "{f}");
        }
        assert!(!INDEX_GUIDE.contains(['\u{2013}', '\u{2014}']));
        // The example is a valid entry draft.
        let example = &INDEX_GUIDE[INDEX_GUIDE.find("---").unwrap()..];
        let p = parse_entry(example, None, &moneypenny_facts::Config::default());
        assert!(p.issues.is_empty(), "{:?}", p.issues);
    }

    /// The mass deletion guard: a pure decision on counts and names.
    #[test]
    fn prune_guard_objects_to_missing_roots_and_large_shares() {
        assert!(prune_guard(0, 0, &[]).is_empty());
        assert!(prune_guard(20, 20, &[]).is_empty());
        assert!(prune_guard(21, 1000, &[]).is_empty());
        let g = prune_guard(21, 100, &[]);
        assert_eq!(g.len(), 1);
        assert!(g[0].contains("21 of 100"), "{g:?}");
        // A missing folder with 5 or more entries, at any depth.
        let g = prune_guard(15, 300, &[("finanzen/steuer/2025/".to_string(), 15)]);
        assert_eq!(g.len(), 1);
        assert!(
            g[0].contains("`finanzen/steuer/2025/` is gone with 15"),
            "{g:?}"
        );
        assert!(prune_guard(4, 300, &[("a/b/".to_string(), 4)]).is_empty());
        assert_eq!(prune_guard(5, 300, &[("a/b/".to_string(), 5)]).len(), 1);
        assert!(!g[0].contains('\u{2014}'));
    }

    /// The case decision on two listings, as a case-sensitive file system
    /// would show them.
    #[test]
    fn case_step_decides_on_both_listings() {
        let v = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // Folders.
        assert_eq!(
            case_step(&v(&["auto"]), &v(&["auto"]), "auto", ""),
            CaseStep::Exact
        );
        assert_eq!(case_step(&v(&[]), &v(&["auto"]), "auto", ""), CaseStep::New);
        assert_eq!(
            case_step(&v(&["Auto"]), &v(&["auto"]), "auto", ""),
            CaseStep::Rename("Auto".into())
        );
        assert_eq!(
            case_step(&v(&["Auto"]), &v(&["Auto", "auto"]), "auto", ""),
            CaseStep::Beside
        );
        assert_eq!(
            case_step(&v(&["Auto", "auto"]), &v(&["Auto", "auto"]), "auto", ""),
            CaseStep::Exact
        );
        // Entry files: the data name is the entry name without `.md`.
        assert_eq!(
            case_step(&v(&["X.md.md"]), &v(&["x.md"]), "x.md.md", ".md"),
            CaseStep::Rename("X.md.md".into())
        );
        assert_eq!(
            case_step(&v(&["X.md.md"]), &v(&["X.md", "x.md"]), "x.md.md", ".md"),
            CaseStep::Beside
        );
        assert_eq!(
            case_step(&v(&["X.md.md"]), &v(&[]), "x.md.md", ".md"),
            CaseStep::Rename("X.md.md".into())
        );
    }

    /// Pure decisions on strings: nothing on disk is touched.
    #[test]
    fn prune_only_targets_entry_files_below_the_index() {
        for ok in [
            "_moneypenny/index/auto/x.md.md",
            "_moneypenny/index/research/dump/_folder.md",
            "_moneypenny/index/auto/.x.md.md.moneypenny-tmp",
            "_moneypenny/index/a/b",
        ] {
            let r = prune_target_refusal(ok);
            if ok.ends_with(".md") || ok.ends_with(".moneypenny-tmp") {
                assert_eq!(r, None, "{ok}");
            } else {
                assert!(r.is_some(), "{ok}");
            }
        }
        for bad in [
            "",
            "auto/x.md",
            "_moneypenny/journal.jsonl",
            "_moneypenny/index",
            "_moneypenny/index/",
            "_moneypenny/index/_folder.md",
            "_moneypenny/index/../../auto/x.md",
            "_moneypenny/index/./x.md.md",
            "_moneypenny/index//x.md.md",
            "_moneypenny\\index\\x.md.md",
            "C:/_moneypenny/index/x.md.md",
            "/_moneypenny/index/x.md.md",
            "//server/share/_moneypenny/index/x.md.md",
            "_moneypenny/indexx/x.md.md",
            "_moneypenny/index/.moneypenny-tmp",
            "_moneypenny/index/auto/x.moneypenny-tmp",
            "_moneypenny/journal.jsonl.moneypenny-tmp",
            "auto/.x.md.moneypenny-tmp",
        ] {
            assert!(prune_target_refusal(bad).is_some(), "{bad:?}");
        }
    }
}
