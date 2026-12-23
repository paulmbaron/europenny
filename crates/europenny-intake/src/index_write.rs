//! Check and write one index entry draft, give the stamp of a file before
//! it is read, and list orphan entries. See docs/INDEX.md, "Writing".
//!
//! The described file is only ever opened for reading (to hash it). The
//! entry is written under the data folder's write lock, through a new
//! hidden temporary file in the same folder and a rename, with a run log
//! line. Nothing outside `_europenny/` is created, changed or removed, and
//! no code path deletes an entry: `prune` only reports.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use chrono::{SubsecRound, Utc};
use europenny_facts::edit::append_header_lines;
use europenny_facts::edit::{header_has, set_header_value};
use europenny_facts::{
    ChangeKind, ENTRY_REVISION, Entry, EntryChange, EntryFile, EntryUpdate, FOLDER_ENTRY_NAME,
    FactBase, Finding, INDEX_DIR, IndexBase, KeyReading, NEW_DOCUMENT, Severity, entries_to_remove,
    entry_location, entry_revision, entry_target, entry_vocab_findings, index_root_problem,
    one_line, parse_entry, revision_given, sha256_file, sha256_hex, stamp_fields_given,
    update_entry,
};
use serde::Serialize;

use crate::config::IntakeConfig;
use crate::draft::{MAX_SECTION, Problem, section};
use crate::error::{IntakeError, io_err};
use crate::index_scope::{
    IndexScope, Presence, Restamp, abs_of, covered_by, filed_originals, find_orphans,
    find_unobservable, hidden_or_system, observe, stamp_of, stamp_time, time_text, walk_folder,
};
use crate::journal::JournalEntry;
use crate::lock::WriteLock;
use crate::safety::{canonical_inside, is_link, shown};

/// The procedure, the fields and one example, for `index guide` and the
/// MCP tool `index_guide`. A test keeps it under 3,000 characters.
pub const INDEX_GUIDE: &str = "europenny index: you read a file of the data folder and draft its entry; europenny checks and writes it, never the file.

Procedure
1. index_todo: the next files (stale first), with stamps for small ones.
2. Take the file's stamp (index_stat or index_todo), then read it. Draft one entry with the stamp as source_sha256 and the facts and deadlines a later question would ask for.
3. index_check it; fix every error.
4. index_write it: refused if the file or its entry changed since (read it again).
5. When you change a file of the data folder, refresh its entry before the session ends.

A path with an entry (stale): files with the path shows it and its entry_revision. Compare, then draft only path, source_sha256, entry_revision, read and what changed:
- new and changed facts, deadlines: the same key, or the same date and words, replaces the old one
- drop: [{key: old_rate, why: contract ended}, {date: 2027-03-01, what: Service due, why: done}] for what no longer holds
- new_document: <why>, only with the person: another document is there now, the old entry goes
All else stays word for word. index_check lists kept, replaced, dropped, new.

Fields
path: relative to the data folder, forward slashes; a folder ends with / and covers its files without an entry of their own, a pointer unless read says otherwise
source_sha256: the stamp taken before reading
read: {extent: full, partial or pointer (not read for content), parts: what you read, e.g. \"pages 1-3 of 9\", deadlines: checked or not_checked}
kind: ledger, note, draft, letter, contract, invoice, statement, research, export, photo, data or other
title: short
summary: at most 500 characters: what the file holds, when to open it
subjects: subject keys; reuse existing ones
doc_date: the date the content speaks for (optional)
skip: a reason instead of facts, for a duplicate or generated output
facts: {key, value, unit, level, note, subject, where}; subject optional when the entry names one; where: heading, page or line
deadlines: {date, what, action, subject}
Never write sha256, size, modified or indexed.

Levels
document: the file is the issuer's document. user: the person's own statement. estimate: calculated, inferred or without a named source; note names the inputs.

Limits per draft: 60 facts, 30 deadlines, 16 KB; at a limit say more: true or more: false in read; a second draft adds more. Sheets, their originals, the inbox and hidden files are not indexed.

Example
---
path: auto/CAR-LEDGER.md
source_sha256: ba24ce862d0c11249442798f2c043feab3c899a0d3e6e8e64f4de5bcb82941e2
read: {extent: full, deadlines: checked}
kind: ledger
title: Car ledger
summary: Lease rate and mileage since 2026. Open it for payments.
subjects: [lease-4711]
doc_date: 2026-11-30
facts:
  - {key: monthly_rate, value: 512.40, unit: EUR, level: user, where: \"Rates\"}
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
    /// An entry for this path exists; the draft updates it.
    pub replaces: bool,
    /// What the draft changes in the existing entry, and how much stays.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update: Option<EntryUpdate>,
    /// The revision of the existing entry: what the draft of an update gives
    /// as `entry_revision`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_revision: Option<String>,
    /// Errors and warnings of the entry's fields, as the loader gives them.
    pub structure: Vec<Finding>,
    /// `stamp_given`, `out_of_scope`, `missing`, `link`, `spelling`,
    /// `not_a_file`, `not_a_folder`, `fact_layer`, `location_taken`,
    /// `described_by_sheet`, `entries_to_remove`, `entry_unnamed`,
    /// `entry_changed`.
    pub problems: Vec<Problem>,
    /// Vocabulary notes on the facts: aliases and kind mismatches
    /// (warnings), unknown keys and kinds (information).
    pub vocabulary: Vec<Finding>,
    /// The entry as it would be written: the draft, or the existing entry
    /// with the draft's changes in it.
    #[serde(skip)]
    pub entry: Option<Entry>,
    #[serde(skip)]
    text: String,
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
        self.problems
            .iter()
            .filter(|p| p.severity == Severity::Info)
            .map(|p| p.message.clone())
            .chain(
                self.vocabulary
                    .iter()
                    .filter(|f| f.severity == Severity::Info)
                    .map(finding_text),
            )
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
                " (updates the existing entry)"
            } else {
                ""
            }
        );
        if let Some(u) = &self.update {
            for line in u.lines() {
                let _ = writeln!(s, "{line}");
            }
        }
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
        let last = i + 1 == segs.len();
        // An entry file spelled in another case may be renamed to this one
        // by the write: it must be the entry of this path too.
        if last && std::fs::symlink_metadata(cur.join(seg)).is_err() {
            let names = match names_in(&cur) {
                Ok(n) => n,
                Err(e) => {
                    return (
                        vec![problem(Severity::Error, "location_unreadable", e)],
                        false,
                    );
                }
            };
            let lower = seg.to_lowercase();
            for other in names.iter().filter(|n| n.to_lowercase() == lower) {
                let shown_as = format!("{}/{other}", segs[..i].join("/"));
                if let Err(p) = may_replace_file(&cur.join(other), path, &cfg.facts, &shown_as) {
                    return (vec![p], false);
                }
            }
        }
        cur.push(seg);
        let Ok(meta) = std::fs::symlink_metadata(&cur) else {
            return (Vec::new(), false);
        };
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
    // Only a file that loads as an entry and names this path (in any case:
    // a folder renamed in case) is replaced; a note, a file without a
    // `path` or with one of another file is the person's and stays.
    match may_replace_file(&cur, path, &cfg.facts, location) {
        Ok(()) => (Vec::new(), true),
        Err(p) => (vec![p], true),
    }
}

/// The text of the entry of `path` that is there now, also where its folder
/// or file is still spelled in another case (see [`case_step`]). `None`
/// when there is none, or none that may be replaced: [`location_problems`]
/// says why.
fn stored_entry(cfg: &IntakeConfig, root: &Path, path: &str) -> Option<String> {
    let location = entry_location(path)?;
    if index_root_problem(root).is_some() {
        return None;
    }
    let data: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    let fixed = INDEX_DIR.split('/').count();
    let mut file = root.to_path_buf();
    for (i, seg) in location.split('/').enumerate() {
        let step = match data.get(i.wrapping_sub(fixed)) {
            Some(d) => {
                let above = data[..i - fixed]
                    .iter()
                    .fold(root.to_path_buf(), |p, s| p.join(s));
                let suffix = if seg == *d { "" } else { ".md" };
                case_step(&names_in(&file).ok()?, &names_in(&above).ok()?, seg, suffix)
            }
            None => CaseStep::Exact,
        };
        match step {
            CaseStep::Exact => file.push(seg),
            CaseStep::Rename(old) => file.push(old),
            CaseStep::New | CaseStep::Beside => return None,
        }
        if is_link(&file) {
            return None;
        }
    }
    let text = std::fs::read_to_string(file).ok()?;
    may_replace(&text, path, &cfg.facts, &location).ok()?;
    Some(text)
}

/// `key` as the vocabulary reads it for `subject`.
fn canonical_key(base: &FactBase, key: &str, subject: Option<&str>) -> String {
    let stype = subject.and_then(|s| base.subject_type(s));
    match base.vocabulary().read_key(key, stype.as_deref()) {
        KeyReading::Alias { canonical } => canonical,
        _ => key.to_string(),
    }
}

/// Check an entry draft against the data folder: fields and limits, that
/// the path is in scope and exists, that the entry location is free of
/// clashes, and the vocabulary notes. A draft for a path that has an entry
/// is checked as that entry with the draft's changes in it. Writes nothing.
pub fn check_entry(cfg: &IntakeConfig, text: &str) -> Result<EntryCheck, IntakeError> {
    let root = cfg.require_data()?;
    let base = cfg.load_base()?;
    let mut parsed = parse_entry(text, None, &cfg.facts);
    let path = parsed.entry.as_ref().map(|e| e.path.clone());
    let mut whole = text.to_string();
    let mut update = None;
    let mut problems = Vec::new();
    let mut revision = None;
    let new_document = header_has(text, NEW_DOCUMENT).unwrap_or(false);
    let given = revision_given(text);
    if let Some(p) = &path
        && let Some(old) = stored_entry(cfg, root, p)
    {
        match update_entry(&old, text, &|k, s| canonical_key(&base, k, s)) {
            Ok(u) => {
                whole = u.text.clone();
                parsed = parse_entry(&whole, entry_location(p).as_deref(), &cfg.facts);
                update = Some(u);
            }
            Err(e) => {
                parsed.issues.clear();
                problems.extend(
                    e.into_iter()
                        .map(|m| problem(Severity::Error, "not_applied", m)),
                );
            }
        }
        let now = entry_revision(&old);
        // A draft that changes nothing cannot undo anything: sent twice.
        let same = || {
            let said = |t: &str| parse_entry(t, None, &cfg.facts).entry.map(said_of);
            said(&old).is_some_and(|e| update.is_some() && Some(e) == said(&whole))
        };
        if given.as_deref() != Some(now.as_str()) && !same() {
            problems.push(revision_problem(given.as_deref(), &now));
        }
        revision = Some(now);
        if new_document && !cfg.person_present {
            problems.push(problem(
                Severity::Error,
                "person_only",
                format!(
                    "`{NEW_DOCUMENT}` replaces the whole entry, which needs the person's own session; leave the entry as it is and report the file"
                ),
            ));
        }
    } else if new_document || given.is_some() || header_has(text, "drop").unwrap_or(false) {
        problems.push(problem(
            Severity::Error,
            "no_entry",
            format!("no entry exists for this path: draft it whole, without `drop`, `{NEW_DOCUMENT}` and `{ENTRY_REVISION}`"),
        ));
    }
    if let Some(u) = &update {
        problems.extend(
            u.same_day
                .iter()
                .map(|m| problem(Severity::Info, "same_day", m.clone())),
        );
    }
    let mut check = EntryCheck {
        path,
        location: None,
        folder: parsed.entry.as_ref().is_some_and(Entry::is_folder),
        replaces: false,
        update,
        entry_revision: revision,
        structure: parsed.issues,
        problems,
        vocabulary: Vec::new(),
        entry: parsed.entry,
        text: whole,
    };
    // Written by a version that let them in; kept, never shown.
    let old = entries_to_remove(root);
    if !old.is_empty() {
        check.problems.push(problem(
            Severity::Info,
            "entries_to_remove",
            format!(
                "{} existing entr{} in the index describe{} files in the own folder of a europenny and {} not shown in any answer; ask the person to remove: {}{}",
                old.len(),
                if old.len() == 1 { "y" } else { "ies" },
                if old.len() == 1 { "s" } else { "" },
                if old.len() == 1 { "is" } else { "are" },
                old.iter()
                    .take(MAX_SECTION)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", "),
                match old.len().saturating_sub(MAX_SECTION) {
                    0 => String::new(),
                    n => format!(" and {n} more (index_todo)"),
                }
            ),
        ));
    }
    let given = stamp_fields_given(text);
    if !given.is_empty() {
        check.problems.push(problem(
            Severity::Error,
            "stamp_given",
            format!(
                "the draft carries {}; europenny writes these itself: leave them out",
                given
                    .iter()
                    .map(|f| format!("`{f}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ));
    }
    let Some(entry) = check.entry.clone() else {
        return Ok(check);
    };
    // How much of the file was read: required of every new entry; at a
    // limit, whether the file holds more.
    if entry.read.is_none() && !header_has(text, "read").unwrap_or(false) {
        check.problems.push(crate::read_check::read_missing("file"));
    }
    if entry.at_limit() && entry.read.as_ref().is_some_and(|r| r.more.is_none()) {
        check.problems.push(crate::read_check::more_missing(
            entry.facts.len(),
            entry.deadlines.len(),
        ));
    }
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
    // A PDF's pages are counted; a claim of `full` on fewer is refused.
    if target_ok
        && !entry.is_folder()
        && crate::pdf::is_pdf_name(&entry.path)
        && let Some(read) = &entry.read
    {
        let file = abs_of(root, &entry.path);
        let total = crate::read_check::page_total(&[file.as_path()]);
        check
            .problems
            .extend(crate::read_check::read_problems(read, None, &total));
    }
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
            // An entry that is there is only ever updated.
            if replaces && problems.is_empty() && check.can_write() && check.update.is_none() {
                check.problems.push(unread_entry(&location));
            }
            check.problems.extend(problems);
            check.replaces = replaces;
        }
        check.location = Some(location);
    }
    if target_ok {
        let originals: BTreeSet<String> = base
            .sheets()
            .iter()
            .flat_map(|s| s.originals.iter().map(|o| o.file.clone()))
            .collect();
        let bad_field = check
            .structure
            .iter()
            .any(|f| f.message.contains("`source_sha256`"));
        if !bad_field {
            check.problems.extend(source_problem(
                root,
                &scope,
                &originals,
                &entry.path,
                entry.source_sha256.as_deref(),
            ));
        }
    }
    // Of an update only what the draft names: the rest was checked when it
    // was written.
    let mut named = entry;
    if let Some(u) = &check.update {
        named
            .facts
            .retain(|f| u.named.contains(&(f.subject.clone(), f.fact.key.clone())));
    }
    check.vocabulary = entry_vocab_findings(&named, &base);
    Ok(check)
}

/// What an entry says, without the stamps and what is told of its file.
fn said_of(e: Entry) -> Entry {
    Entry {
        sha256: None,
        size: None,
        modified: None,
        indexed: None,
        ..e
    }
}

/// Why a draft that gives `given` may not update the entry whose revision
/// is `now`. A pure decision.
fn revision_problem(given: Option<&str>, now: &str) -> Problem {
    match given {
        None => problem(
            Severity::Error,
            "entry_unnamed",
            format!(
                "this path has an entry, and the draft does not say which state of it it was made from: compare the draft with the entry as it is now (files with the path; CLI: europenny index files --path <path>), then add `{ENTRY_REVISION}: {now}`"
            ),
        ),
        Some(given) => problem(
            Severity::Error,
            "entry_changed",
            format!(
                "the entry changed since the draft was made (`{ENTRY_REVISION}` {}, now {now}), by another session or by this draft sent before: read the entry again (files with the path; CLI: europenny index files --path <path>), keep what is newer there, and draft what is still to change with `{ENTRY_REVISION}: {now}`",
                one_line(given)
            ),
        ),
    }
}

fn unread_entry(location: &str) -> Problem {
    problem(
        Severity::Error,
        "location_unreadable",
        format!(
            "the entry at {location} could not be read to keep what it holds; nothing is written over it"
        ),
    )
}

/// The procedure a draft without `source_sha256` is refused with.
const STAMP_FIRST: &str = "before reading the file, take its stamp with index_stat (CLI: europenny index stat <path>; index_todo lists it per file), read the file, and give that stamp as `source_sha256`; the write is refused when the file changed since the stamp (the stamp does not show that the file was read)";

/// Why the draft's `source_sha256` does not stand for `path` as it is now:
/// missing, or another stamp than the file (a folder: its listing) has.
fn source_problem(
    root: &Path,
    scope: &IndexScope,
    originals: &BTreeSet<String>,
    path: &str,
    given: Option<&str>,
) -> Option<Problem> {
    let Some(given) = given else {
        return Some(problem(
            Severity::Error,
            "source_unstamped",
            format!("the draft has no `source_sha256`: {STAMP_FIRST}"),
        ));
    };
    match stamp_of(root, scope, originals, path) {
        Ok((now, ..)) if now == given => None,
        Ok((now, ..)) => Some(problem(
            Severity::Error,
            "source_changed",
            format!(
                "`{}` changed since its stamp was taken (source_sha256 {given}, now {now}); the draft may describe another version: read the file again and draft again with the new stamp",
                one_line(path)
            ),
        )),
        Err(e) => Some(problem(
            Severity::Error,
            "missing",
            format!(
                "`{}` cannot be read to compare its stamp: {e}",
                one_line(path)
            ),
        )),
    }
}

/// The current stamp of a file or folder, for `index stat` and the MCP
/// tool `index_stat`: what a draft gives back as `source_sha256`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourceStamp {
    pub path: String,
    pub folder: bool,
    /// The SHA-256 of the file's content, or of the listing of every
    /// in-scope file below a folder.
    pub source_sha256: String,
    /// Bytes (a folder: the sum over the files below it).
    pub size: u64,
    /// Modification time, UTC (a folder: the newest below it).
    pub modified: Option<String>,
    /// For a folder: how many files the stamp is taken over.
    pub files: Option<usize>,
}

impl SourceStamp {
    pub fn render_text(&self) -> String {
        let what = match self.files {
            Some(n) => format!("folder, {n} file{} below it", if n == 1 { "" } else { "s" }),
            None => "file".to_string(),
        };
        format!(
            "source_sha256: {}\npath: {} ({what}, {} bytes, modified {})\nGive this stamp as source_sha256 in the draft of this path; read the file after taking it.\n",
            self.source_sha256,
            one_line(&self.path),
            self.size,
            self.modified.as_deref().unwrap_or("unknown")
        )
    }
}

/// The current stamp of `path` (a file, or a folder ending with `/`),
/// taken before the session reads it. Refused for a path that may not have
/// an entry or does not exist as spelled. Only reads.
pub fn index_stat(cfg: &IntakeConfig, path: &str) -> Result<SourceStamp, IntakeError> {
    let root = cfg.require_data()?;
    let path = path.trim();
    let scope = IndexScope::load(cfg)?;
    if let Some(why) = scope.refusal(path) {
        return Err(IntakeError::Refused(vec![why]));
    }
    let folder = path.ends_with('/');
    let problems = target_problems(root, path, folder);
    if !problems.is_empty() {
        return Err(IntakeError::Refused(
            problems.into_iter().map(|p| p.message).collect(),
        ));
    }
    let originals = filed_originals(cfg)?;
    if !folder && originals.contains(path) {
        return Err(IntakeError::Refused(vec![format!(
            "`{}` is a filed original of a sheet; it belongs to the fact layer",
            one_line(path)
        )]));
    }
    let abs = abs_of(root, path);
    let (sha, size, modified, files) =
        stamp_of(root, &scope, &originals, path).map_err(io_err(&abs))?;
    Ok(SourceStamp {
        path: path.to_string(),
        folder,
        source_sha256: sha,
        size,
        modified: modified.map(time_text),
        files,
    })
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
    /// The entry's revision now, for a further draft of this path.
    pub entry_revision: String,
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
            if self.replaced { "updated" } else { "wrote" },
            one_line(&self.path),
            self.location
        );
        let _ = writeln!(
            s,
            "entry_revision: {} (for a further draft of this path)",
            self.entry_revision
        );
        if let Some(u) = &self.check.update {
            for line in u.lines() {
                let _ = writeln!(s, "{line}");
            }
        }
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
    facts: &europenny_facts::Config,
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
            match case_step(&names_in(&cur)?, &names_in(&data_parent)?, seg, "") {
                CaseStep::Rename(old) => {
                    let from = cur.join(&old);
                    if std::fs::symlink_metadata(&from)
                        .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
                    {
                        let data_folder = format!("{}/", data_segs[..=i - fixed].join("/"));
                        may_rename_folder(&from, &data_folder, facts)?;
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
/// on the way, resolving to `<data>/_europenny/index`).
fn canonical_index(root: &Path) -> Result<PathBuf, String> {
    if let Some(why) = index_root_problem(root) {
        return Err(why);
    }
    let dir = INDEX_DIR
        .split('/')
        .fold(root.to_path_buf(), |p, s| p.join(s));
    std::fs::canonicalize(&dir).map_err(|e| format!("{}: {e}", shown(&dir)))
}

/// The names in `dir`: an empty list when it does not exist, the error
/// when it cannot be read (a write never decides on a listing it could not
/// see).
fn names_in(dir: &Path) -> Result<Vec<String>, String> {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{} cannot be listed: {e}", shown(dir))),
    };
    let mut names = Vec::new();
    for e in rd {
        let e = e.map_err(|e| format!("{} cannot be listed: {e}", shown(dir)))?;
        names.push(e.file_name().to_string_lossy().into_owned());
    }
    Ok(names)
}

/// Whether the text of a file below the index may be replaced or renamed
/// by the entry of `path`: only when it loads as an entry whose `path` is
/// `path` in any case (a folder renamed in case). Anything else, a note, a
/// file without frontmatter or `path`, the entry of another path, is
/// refused with the reason. A pure decision on strings.
pub(crate) fn may_replace(
    text: &str,
    path: &str,
    facts: &europenny_facts::Config,
    shown_as: &str,
) -> Result<(), Problem> {
    match parse_entry(text, None, facts).entry.map(|e| e.path) {
        Some(p) if p.to_lowercase() == path.to_lowercase() => Ok(()),
        Some(p) => Err(problem(
            Severity::Error,
            "location_taken",
            format!(
                "the entry location {shown_as} holds the entry of `{}`; remove or rename it first",
                one_line(&p)
            ),
        )),
        None => Err(problem(
            Severity::Error,
            "location_not_entry",
            format!(
                "the file at the entry location {shown_as} is not an index entry (no frontmatter with a `path`); it is not overwritten or renamed - move it away by hand, then write again"
            ),
        )),
    }
}

/// [`may_replace`] for a file on disk: unreadable or not UTF-8 is refused.
fn may_replace_file(
    file: &Path,
    path: &str,
    facts: &europenny_facts::Config,
    shown_as: &str,
) -> Result<(), Problem> {
    match std::fs::read(file).map(String::from_utf8) {
        Ok(Ok(t)) => may_replace(&t, path, facts, shown_as),
        Ok(Err(_)) => Err(problem(
            Severity::Error,
            "location_unreadable",
            format!(
                "the entry already at {shown_as} is not valid UTF-8; look at it and remove it by hand before writing a new one"
            ),
        )),
        Err(e) => Err(problem(
            Severity::Error,
            "location_unreadable",
            format!("the entry already at {shown_as} cannot be read: {e}"),
        )),
    }
}

/// Whether a folder below the index spelled in another case may be renamed
/// to the spelling of `data_folder` (ending with `/`): every file directly
/// in it must load as an entry of a path below that folder, in any case.
fn may_rename_folder(
    dir: &Path,
    data_folder: &str,
    facts: &europenny_facts::Config,
) -> Result<(), String> {
    let lower = data_folder.to_lowercase();
    for name in names_in(dir)? {
        let p = dir.join(&name);
        let Ok(m) = std::fs::symlink_metadata(&p) else {
            return Err(format!("{} cannot be read", shown(&p)));
        };
        if m.is_dir() && !m.file_type().is_symlink() {
            continue;
        }
        let ok = m.is_file()
            && std::fs::read_to_string(&p).is_ok_and(|t| {
                parse_entry(&t, None, facts)
                    .entry
                    .is_some_and(|e| e.path.to_lowercase().starts_with(&lower))
            });
        if !ok {
            return Err(format!(
                "location_not_entry: {} holds {name}, which is not an index entry of a file below {data_folder}; the folder is not renamed - move that file away by hand, then write again",
                shown(dir)
            ));
        }
    }
    Ok(())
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

/// Write `text` to `target` through a new hidden temporary file in the same
/// folder, created exclusively, and a rename (see
/// [`crate::safety::replace_with_new_file`]). On failure only the temporary
/// file this call created is removed.
fn replace_via_tmp(target: &Path, text: &str) -> Result<(), IntakeError> {
    crate::safety::replace_with_new_file(target, text.as_bytes(), || {
        crate::write::fault("index-rename")
    })
    .map_err(io_err(target))
}

/// Check the draft, hash the file (or the folder's listing), and write the
/// entry with `sha256`, `size`, `modified` and `indexed` added, under the
/// write lock, through a temporary file and a rename. An existing entry of
/// the same path is updated ([`update_entry`]); what was replaced or dropped
/// goes into the run log. A refused draft changes nothing: everything
/// that can be checked without the lock is checked before the lock is
/// taken, so a refused draft does not even make the lock file; under the
/// lock the check runs again: the file's stamp must still be the draft's
/// `source_sha256`, and an existing entry's revision its `entry_revision`,
/// so what another session wrote meanwhile is not undone.
pub fn write_entry(cfg: &IntakeConfig, text: &str) -> Result<EntryWritten, IntakeError> {
    let root = cfg.require_data()?;
    let blocking = check_entry(cfg, text)?.blocking();
    if !blocking.is_empty() {
        return Err(IntakeError::Refused(blocking));
    }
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
    // The stamp under the lock: it is what the entry records, and it must
    // be the one the session took before reading.
    let scope = IndexScope::load(cfg)?;
    let originals = filed_originals(cfg)?;
    let (sha256, size, modified, below) =
        stamp_of(root, &scope, &originals, &entry.path).map_err(io_err(&abs))?;
    if entry.source_sha256.as_deref() != Some(sha256.as_str()) {
        let p = source_problem(
            root,
            &scope,
            &originals,
            &entry.path,
            entry.source_sha256.as_deref(),
        );
        return Err(IntakeError::Refused(vec![p.map_or_else(
            || {
                format!(
                    "`{}` changed while it was being written; read it again",
                    entry.path
                )
            },
            |p| p.message,
        )]));
    }
    let covered_files = match below {
        Some(_) => {
            let index = IndexBase::load(root, &cfg.facts)?;
            let files = walk_folder(root, &scope, &originals, &entry.path);
            Some(covered_by(&files, &index, &entry.path).len())
        }
        None => None,
    };
    let mut lines = vec![format!("sha256: {sha256}"), format!("size: {size}")];
    if let Some(m) = modified {
        lines.push(format!("modified: {}", time_text(m)));
    }
    lines.push(format!("indexed: {indexed}"));
    let stamped = append_header_lines(&check.text, &lines)?;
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
    let (folder, mut renamed) = ensure_index_folder(root, &location, &entry.path, &cfg.facts)
        .map_err(|e| IntakeError::Refused(vec![e]))?;
    let name = location.rsplit('/').next().unwrap_or(FOLDER_ENTRY_NAME);
    let target = folder.join(name);
    // An entry file spelled in another case is the same entry when its file
    // is gone from the data folder: give it this spelling first, so the
    // replacement carries it. When the data folder holds both spellings,
    // the other entry stays and this one is written beside it.
    if !entry.is_folder() {
        let data_parent = abs.parent().map(Path::to_path_buf).unwrap_or_default();
        let refused = |e: String| IntakeError::Refused(vec![e]);
        let index_names = names_in(&folder).map_err(refused)?;
        let data_names = names_in(&data_parent).map_err(refused)?;
        match case_step(&index_names, &data_names, name, ".md") {
            CaseStep::Rename(old) => {
                let from = folder.join(&old);
                if std::fs::symlink_metadata(&from).is_ok_and(|m| m.is_file()) {
                    // Only the entry of this path is renamed and replaced.
                    may_replace_file(&from, &entry.path, &cfg.facts, &old)
                        .map_err(|p| IntakeError::Refused(vec![p.message]))?;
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
    if replaced && check.update.is_none() {
        return Err(IntakeError::Refused(vec![unread_entry(&location).message]));
    }
    replace_via_tmp(&target, &stamped)?;
    let mut detail = format!(
        "{} entry of {} (sha256 {sha256}, {size} bytes)",
        if replaced { "updated" } else { "new" },
        entry.path
    );
    if let Some(u) = &check.update {
        let gone = u.changes.iter().filter(|c| c.kind != ChangeKind::New);
        for line in std::iter::once(u.kept()).chain(gone.map(EntryChange::line)) {
            detail.push_str(&format!("; {line}"));
        }
    }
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
        entry_revision: entry_revision(&stamped),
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
            let errors = |p: &europenny_facts::ParsedEntry| {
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

/// What `prune` found: it only reports. No code path of the index deletes
/// an entry: an orphan stays on disk and is shown as "file gone", and a
/// leftover temporary file is listed for the person to delete by hand.
#[derive(Debug, Clone, Serialize)]
pub struct PruneReport {
    /// Entries whose file or folder is confirmed gone: every folder above
    /// it is a plain folder and the name is not found. A file below the
    /// index that does not load as an entry is never one.
    pub orphans: Vec<EntryFile>,
    /// Entries whose file cannot be observed: behind a link or junction,
    /// or below an unreadable folder or a file. Not gone.
    pub unobservable: Vec<EntryFile>,
    /// Temporary files of interrupted entry writes.
    pub leftovers: Vec<String>,
    /// Folders that are gone, each the topmost missing folder above some
    /// orphans, with how many: `<folder>/ (N entries)`.
    pub missing_folders: Vec<String>,
}

impl PruneReport {
    /// Always 0: a report.
    pub fn exit_code(&self) -> i32 {
        0
    }

    pub fn render_text(&self) -> String {
        let mut s = String::new();
        if self.orphans.is_empty() && self.leftovers.is_empty() && self.unobservable.is_empty() {
            let _ = writeln!(s, "no orphan entries");
            return s;
        }
        let n = self.orphans.len();
        let _ = writeln!(
            s,
            "{n} orphan entr{} (the file is gone; kept, shown as gone), {} leftover temporary file{}; nothing is deleted - remove an entry file by hand once its file will not come back:",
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
        section(
            &mut s,
            "folders that are gone (moved, renamed, not synced? put them back instead)",
            &self.missing_folders,
            "folders",
        );
        let unobs: Vec<String> = self
            .unobservable
            .iter()
            .map(|u| {
                format!(
                    "{} (behind a link or an unreadable folder; not gone)",
                    u.path
                )
            })
            .collect();
        section(&mut s, "cannot be observed", &unobs, "entries");
        s
    }
}

/// List the entries whose file or folder is confirmed gone, those that
/// cannot be observed, and leftover temporary files in the index. Reads
/// only; a linked index is refused.
pub fn prune_index(cfg: &IntakeConfig) -> Result<PruneReport, IntakeError> {
    let root = cfg.require_data()?;
    if let Some(why) = index_root_problem(root) {
        return Err(IntakeError::Refused(vec![why]));
    }
    let index = IndexBase::load(root, &cfg.facts)?;
    let orphans = find_orphans(root, &index);
    let mut missing: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for o in &orphans {
        if let Presence::Gone { missing: Some(f) } = observe(root, &o.path) {
            *missing.entry(f).or_default() += 1;
        }
    }
    Ok(PruneReport {
        unobservable: find_unobservable(root, &index),
        orphans,
        leftovers: index.leftovers().to_vec(),
        missing_folders: missing
            .into_iter()
            .map(|(f, n)| format!("{f} ({n} entries)"))
            .collect(),
    })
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
            "read: {extent:",
            "not_checked",
            "more: true",
            "index_check",
            "index_write",
            "index_todo",
            "entry_revision",
        ] {
            assert!(INDEX_GUIDE.contains(f), "{f}");
        }
        assert!(!INDEX_GUIDE.contains(['\u{2013}', '\u{2014}']));
        // The example is a valid entry draft.
        let example = &INDEX_GUIDE[INDEX_GUIDE.find("---").unwrap()..];
        let p = parse_entry(example, None, &europenny_facts::Config::default());
        assert!(p.issues.is_empty(), "{:?}", p.issues);
    }

    /// Only the entry of the same path, in any case, may be replaced or
    /// renamed: a pure decision on the text.
    #[test]
    fn only_the_entry_of_the_path_may_be_replaced() {
        let f = europenny_facts::Config::default();
        let entry = |p: &str| format!("---\npath: {p}\nkind: note\ntitle: t\nsummary: s\n---\n");
        assert!(may_replace(&entry("a/notes.md"), "a/notes.md", &f, "x").is_ok());
        assert!(may_replace(&entry("A/Notes.md"), "a/notes.md", &f, "x").is_ok());
        let other = may_replace(&entry("a/other.md"), "a/notes.md", &f, "x").unwrap_err();
        assert_eq!(other.code, "location_taken");
        for text in ["my notes", "---\nkind: note\n---\n", ""] {
            let e = may_replace(text, "a/notes.md", &f, "x").unwrap_err();
            assert_eq!(e.code, "location_not_entry", "{text}");
        }
        // A listing that cannot be read is an error, a missing folder empty.
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(
            names_in(&tmp.path().join("none")).unwrap(),
            Vec::<String>::new()
        );
        let file = tmp.path().join("f");
        std::fs::write(&file, "x").unwrap();
        assert!(names_in(&file).is_err());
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
}
