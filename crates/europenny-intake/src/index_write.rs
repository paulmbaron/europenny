//! Check and write one index entry draft, give the stamp of a file before
//! it is read, and list orphan entries. See docs/INDEX.md, "Writing".
//!
//! The described file is only ever opened for reading (to hash it). The
//! entry is written under the data folder's write lock, through a new
//! hidden temporary file in the same folder and a rename, with a run log
//! line. Nothing outside `_europenny/` is created, changed or removed, and
//! no code path deletes an entry of the data folder: `prune` only reports.
//! The entry of a file outside it, once that file is gone, gives way to a new
//! entry with its content, or goes when the person says so. An entry that
//! goes or is replaced whole is kept in `_europenny/replaced/`.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use chrono::{DateTime, SubsecRound, Utc};
use europenny_facts::edit::{append_header_lines, header_has, set_header_value, yaml_quote};
use europenny_facts::{
    ChangeKind, ENTRY_REVISION, Entry, EntryChange, EntryFile, EntryUpdate, FOLDER_ENTRY_NAME,
    FactBase, Finding, INDEX_DIR, IndexBase, KeyReading, NEW_DOCUMENT, OUTSIDE_DIR, ParsedEntry,
    Severity, entries_to_remove, entry_location, entry_revision, entry_target,
    entry_vocab_findings, index_root_problem, is_outside, one_line, parse_entry, revision_given,
    sha256_file, sha256_hex, stamp_fields_given, update_entry,
};
use serde::Serialize;

use crate::config::IntakeConfig;
use crate::correct::{keep, kept_as};
use crate::draft::{MAX_SECTION, Problem, section};
use crate::error::{IntakeError, io_err};
use crate::index_scope::{
    EntryState, IndexScope, Presence, Restamp, abs_of, covered_by, filed_originals, find_orphans,
    find_unobservable, hidden_or_system, observe, path_meta, stamp_of, stamp_time, time_text,
    walk_folder,
};
use crate::journal::JournalEntry;
use crate::lock::WriteLock;
use crate::outside::entry_file;
use crate::safety::{canonical_inside, is_link, shown};

/// The procedure, the fields and one example, for `index guide` and the
/// MCP tool `index_guide`. A test keeps it under 4,000 characters.
pub const INDEX_GUIDE: &str = "europenny index: you read a file and draft its entry; europenny checks and writes it, never the file.

What goes in, without asking, also when nothing was decided; tell the person in one line
- every document they hand over, in the turn you read it. A formal paper: intake_guide. A bank export: statement_guide. Any other: an entry
- a knowledge file you made or changed, once you are done with it
Not: screenshots, source code, files of a repository, a file given only as material for the job at hand (to convert, say), what you read of your own choice.
A health paper: what it is, its date and where it lies; nothing clinical.

Procedure
1. index_todo: what is left (stale first), with stamps for small files.
2. Take the file's stamp (index_stat or index_todo), then read it. Draft one entry with the stamp as source_sha256 and the facts and deadlines a later question would ask for.
   Read already, without a stamp: leave source_sha256 out and give index_check and index_write your session id as session. Refused where it may have changed since: then stamp and read again.
3. index_check it; fix every error.
4. index_write it: refused if the file or its entry changed since.

A file outside the data folder stays where it is: path: \"C:/Users/ann/Downloads/plan.pdf\" (absolute, forward slashes, in quotes), and area: the top folder of the data folder it belongs to.
Not worth keeping: a draft of only path and skip: <why> (and entry_revision when it has an entry, which goes aside). Input for a job needs no draft.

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
subjects: subject keys; reuse existing ones. Every fact needs one: name it here, else the draft is refused
doc_date: only a date the file itself states, never today's; else leave it out
skip: a reason instead of facts, for a duplicate or generated output
facts: {key, value, unit, level, note, subject, where}; subject only when subjects names several; where: heading, page or line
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
#[derive(Debug, Clone, Default, Serialize)]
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
    /// Entries that are kept aside whole: the one replaced by a draft that is
    /// no change of it, and those of files outside the data folder that are
    /// gone.
    #[serde(skip)]
    aside: Vec<Aside>,
    /// The sheet the document is an original of: it needs no entry.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filed: Option<String>,
    /// The file is gone, and its entry goes with it.
    #[serde(skip)]
    removes: bool,
}

/// An entry as it is before a write that ends it.
#[derive(Debug, Clone)]
struct Aside {
    /// Its file, relative to the data folder.
    location: String,
    text: String,
    /// Where it is kept, relative to the data folder.
    kept: String,
}

impl Aside {
    fn of(location: String, text: String) -> Aside {
        Aside {
            location,
            kept: kept_as("entry", &sha256_hex(text.as_bytes())),
            text,
        }
    }
}

fn finding_text(f: &Finding) -> String {
    match &f.key {
        Some(k) => format!("{k}: {}", f.message),
        None => f.message.clone(),
    }
}

impl EntryCheck {
    /// The check of a draft of `text`, so far.
    fn of(path: Option<String>, p: ParsedEntry, problems: Vec<Problem>, text: &str) -> Self {
        EntryCheck {
            path,
            location: None,
            folder: p.entry.as_ref().is_some_and(Entry::is_folder),
            replaces: false,
            update: None,
            structure: p.issues,
            problems,
            vocabulary: Vec::new(),
            entry: p.entry,
            text: text.to_string(),
            aside: Vec::new(),
            filed: None,
            removes: false,
        }
    }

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
    check_entry_seen(cfg, text, None)
}

/// [`check_entry`] for the chat `seen` speaks for: a draft without
/// `source_sha256` is stamped here when the file proves unchanged since that
/// chat could first read it ([`HadSince`]).
pub fn check_entry_seen(
    cfg: &IntakeConfig,
    text: &str,
    seen: Option<HadSince<'_>>,
) -> Result<EntryCheck, IntakeError> {
    check_draft(cfg, &completed(cfg, text, seen)?)
}

/// Since when a chat can have read the file at an absolute path: since the
/// person handed it over there, else since the chat began; or why that is
/// not told.
pub type HadSince<'a> = &'a dyn Fn(&Path) -> Result<DateTime<Utc>, String>;

/// A draft as the check reads it.
struct Draft {
    text: String,
    /// It gives only the path and why the file is not worth keeping: it
    /// replaces an entry that is there and does not change it.
    short: bool,
    /// What is said of a stamp taken here.
    notes: Vec<Problem>,
}

/// The draft with what the tool adds itself: the fields of a short one, of
/// which nothing is claimed about the content, and a stamp for the file
/// `seen` speaks for.
fn completed(
    cfg: &IntakeConfig,
    text: &str,
    seen: Option<HadSince<'_>>,
) -> Result<Draft, IntakeError> {
    let root = cfg.require_data()?;
    let lacks = |f: &str| matches!(header_has(text, f), Ok(false));
    let mut d = Draft {
        text: text.to_string(),
        short: false,
        notes: Vec::new(),
    };
    let Some(e) = parse_entry(text, None, &cfg.facts).entry else {
        return Ok(d);
    };
    if e.skip.is_some() && ["kind", "title", "summary"].iter().all(|f| lacks(f)) {
        d.short = true;
        let name = e.path.trim_end_matches('/').rsplit('/').next();
        let mut lines = vec![
            "kind: other".to_string(),
            format!("title: {}", yaml_quote(name.unwrap_or_default())),
            "summary: Not worth keeping.".to_string(),
        ];
        if lacks("read") {
            lines.push("read: {extent: pointer, deadlines: not_checked}".to_string());
        }
        // Where the file may not be read the check says why.
        if lacks("source_sha256")
            && let Ok(s) = index_stat(cfg, &e.path)
        {
            lines.push(format!("source_sha256: {}", s.source_sha256));
        }
        d.text = append_header_lines(text, &lines)?;
        return Ok(d);
    }
    let Some(seen) = seen.filter(|_| !e.is_folder() && lacks("source_sha256")) else {
        return Ok(d);
    };
    let readable = match e.is_outside() {
        true => entry_file(cfg, &e.path).is_ok(),
        false => {
            IndexScope::load(cfg)?.refusal(&e.path).is_none()
                && target_problems(root, &e.path, false).is_empty()
        }
    };
    if !readable {
        return Ok(d);
    }
    let (code, why) = match unchanged_stamp(&abs_of(root, &e.path), seen) {
        Ok((sha256, how)) => {
            d.text = append_header_lines(text, &[format!("source_sha256: {sha256}")])?;
            ("stamp_taken", how)
        }
        Err(why) => (
            "stamp_not_taken",
            format!("no stamp could be taken afterwards: {why}"),
        ),
    };
    d.notes.push(problem(Severity::Info, code, why));
    Ok(d)
}

/// When a file was last changed, as far as the file system tells: the newest
/// of the time its content was written and, on Unix, the time its record was
/// changed, on Windows the time this file was made. On Windows an older copy
/// put over the file shows only times from before: that is not seen.
fn last_change(meta: &std::fs::Metadata) -> Option<DateTime<Utc>> {
    let written = DateTime::<Utc>::from(meta.modified().ok()?);
    #[cfg(unix)]
    let other = {
        use std::os::unix::fs::MetadataExt;
        DateTime::from_timestamp(meta.ctime(), u32::try_from(meta.ctime_nsec()).ok()?)?
    };
    #[cfg(not(unix))]
    let other = DateTime::<Utc>::from(meta.created().ok()?);
    Some(written.max(other))
}

/// The stamp of `file` when it was last changed before the chat could first
/// read it: then what the chat read is what lies there now. With how it is
/// proven, or why it is not.
fn unchanged_stamp(file: &Path, seen: HadSince<'_>) -> Result<(String, String), String> {
    let since = seen(file)?;
    let changed = || {
        let meta = std::fs::symlink_metadata(file).map_err(|e| e.to_string())?;
        last_change(&meta).ok_or("when the file was last changed is not told".to_string())
    };
    let when = changed()?;
    let times = (time_text(when), time_text(since));
    if when >= since {
        return Err(format!(
            "the file was changed {}, and this chat can have read it since {}",
            times.0, times.1
        ));
    }
    let sha256 = sha256_file(file).map_err(|e| e.to_string())?;
    if changed()? != when {
        return Err("the file changed just now".into());
    }
    let how = format!(
        "stamp taken now: the file was last changed {}, before this chat can have read it ({})",
        times.0, times.1
    );
    Ok((sha256, how))
}

/// What of `index` has the content `sha256` at another place than `at`: the
/// entries of files outside the data folder that are gone, which give way,
/// and the paths where the file is described.
fn same_content(
    root: &Path,
    index: &IndexBase,
    at: &str,
    sha256: &str,
) -> (Vec<Entry>, Vec<String>) {
    let same = index
        .entries()
        .iter()
        .filter(|e| !e.is_folder() && e.sha256.as_deref() == Some(sha256) && e.entry_path != at);
    let (moved, there): (Vec<&Entry>, Vec<&Entry>) = same
        .partition(|e| e.is_outside() && matches!(path_meta(root, &e.path), Err(EntryState::Gone)));
    (
        moved.into_iter().cloned().collect(),
        there.into_iter().map(|e| e.path.clone()).collect(),
    )
}

/// The sheets with an original of the content `sha256`.
fn filed_as<'a>(base: &'a FactBase, sha256: &str) -> impl Iterator<Item = &'a str> {
    base.sheets()
        .iter()
        .filter(move |s| s.originals.iter().any(|o| o.sha256 == sha256))
        .map(|s| s.id.as_str())
}

/// Check a completed draft.
fn check_draft(cfg: &IntakeConfig, draft: &Draft) -> Result<EntryCheck, IntakeError> {
    let root = cfg.require_data()?;
    let text = draft.text.as_str();
    let mut problems = draft.notes.clone();
    let mut parsed = parse_entry(text, None, &cfg.facts);
    let path = parsed.entry.as_ref().map(|e| e.path.clone());
    // First whether the file outside may be described at all, and by whom:
    // else nothing is said of the entry it has.
    if let Some(p) = path.as_deref().filter(|p| is_outside(p))
        && let Err(why) = entry_file(cfg, p).and_then(|at| match at == p {
            true => Ok(()),
            false => Err(format!("the path is spelled `{at}` on disk; write it so")),
        })
    {
        let mut check = EntryCheck::of(path.clone(), parsed, problems, text);
        // The person can have the entry of a file that is gone removed.
        let gone = cfg.person_present
            && draft.short
            && matches!(path_meta(root, p), Err(EntryState::Gone));
        let old = gone.then_some(p);
        match old.and_then(|p| Some((entry_location(p)?, stored_entry(cfg, root, p)?))) {
            Some((location, old)) => {
                let given = revision_given(text);
                if given.as_deref() == Some(entry_revision(&old).as_str()) {
                    let old = Aside::of(location, old);
                    check.structure.clear();
                    check.problems = vec![set_aside(format!(
                        "the file is gone: its entry goes and is kept as {}",
                        old.kept
                    ))];
                    check.location = Some(old.location.clone());
                    check.removes = true;
                    check.aside.push(old);
                } else {
                    check.problems.push(revision_problem(given.is_some()));
                }
            }
            None => {
                let p = problem(Severity::Error, "outside", why);
                check.problems.push(p);
            }
        }
        return Ok(check);
    }
    let base = cfg.load_base()?;
    // Then whether it is filed: a paper handed over from its old place.
    let skipped = parsed.entry.as_ref().is_some_and(|e| e.skip.is_some());
    if let Some(p) = path.as_deref().filter(|p| is_outside(p) && !skipped)
        && let Ok(sha) = sha256_file(&abs_of(root, p))
        && let Some(sheet) = filed_as(&base, &sha).next()
    {
        let why = IntakeError::Filed {
            path: p.to_string(),
            sheet: sheet.to_string(),
        };
        let why = vec![problem(Severity::Error, "filed", why.to_string())];
        let mut check = EntryCheck::of(path.clone(), parsed, why, text);
        check.structure.clear();
        check.filed = Some(sheet.to_string());
        return Ok(check);
    }
    let mut whole = text.to_string();
    let mut update = None;
    let mut aside = Vec::new();
    let new_document = header_has(text, NEW_DOCUMENT).unwrap_or(false);
    let given = revision_given(text);
    if let Some(p) = &path
        && let Some(old) = stored_entry(cfg, root, p)
    {
        let was_skip = parse_entry(&old, None, &cfg.facts).entry;
        let was_skip = was_skip.is_some_and(|e| e.skip.is_some());
        // Of a file outside, other content takes the place of what was not
        // worth keeping.
        let anew = was_skip && is_outside(p);
        let replaces = draft.short || anew;
        // A draft that is no change of the entry, as if there were none.
        let nothing = format!("---\npath: {}\n---\n", yaml_quote(p));
        let from = if replaces { &nothing } else { &old };
        let mut loses = new_document;
        match update_entry(from, text, &|k, s| canonical_key(&base, k, s)) {
            Ok(u) if replaces => {
                whole = u.text;
                parsed = parse_entry(&whole, None, &cfg.facts);
                loses = !was_skip;
                let old = Aside::of(entry_location(p).unwrap_or_default(), old.clone());
                problems.push(set_aside(format!(
                    "the entry there is replaced whole and kept as {}",
                    old.kept
                )));
                aside.push(old);
            }
            Ok(u) => {
                whole = u.text.clone();
                parsed = parse_entry(&whole, entry_location(p).as_deref(), &cfg.facts);
                // That of the merged text, which no entry has.
                if let Some(e) = &mut parsed.entry {
                    e.entry_revision = None;
                }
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
        if !anew && given.as_deref() != Some(now.as_str()) && !same() {
            problems.push(revision_problem(given.is_some()));
        }
        if loses && !cfg.person_present {
            problems.push(problem(
                Severity::Error,
                "person_only",
                "this draft replaces the whole entry, which needs the person's own session; leave the entry as it is and report the file".into(),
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
    let anew = !aside.is_empty();
    let mut check = EntryCheck {
        update,
        aside,
        ..EntryCheck::of(path, parsed, problems, &whole)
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
    if entry.is_outside() {
        if let Some(a) = &entry.area
            && !scope.roots.contains(a)
        {
            check.problems.push(problem(
                Severity::Warning,
                "area",
                format!(
                    "the data folder has no area `{}`; it has {}",
                    one_line(a),
                    scope.roots.join(", ")
                ),
            ));
        }
    } else if let Some(why) = scope.refusal(&entry.path) {
        let code = if why.contains("fact layer") {
            "fact_layer"
        } else {
            "out_of_scope"
        };
        check.problems.push(problem(Severity::Error, code, why));
        return Ok(check);
    }
    let target = match entry.is_outside() {
        true => Vec::new(),
        false => target_problems(root, &entry.path, entry.is_folder()),
    };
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
            if replaces
                && problems.is_empty()
                && check.can_write()
                && check.update.is_none()
                && !anew
            {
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
    // The same content under another path: an entry whose file is gone gives
    // way, any other is only named.
    if let (Some(sha), Some(at), false) = (&entry.source_sha256, &check.location, entry.is_folder())
    {
        let index = match entry.is_outside() {
            true => IndexBase::load(root, &cfg.facts)?,
            false => IndexBase::load_outside(root, &cfg.facts)?,
        };
        let (moved, mut there) = same_content(root, &index, at, sha);
        there.extend(filed_as(&base, sha).map(|id| format!("the sheet {id}")));
        if !there.is_empty() {
            check.problems.push(problem(
                Severity::Info,
                "same_content",
                format!(
                    "the same content is described already: {}",
                    there.join(", ")
                ),
            ));
        }
        for old in moved {
            // One that cannot be read stays.
            let Ok(text) = std::fs::read_to_string(abs_of(root, &old.entry_path)) else {
                continue;
            };
            let kept = Aside::of(old.entry_path, text);
            check.problems.push(set_aside(format!(
                "the file was at {} before and is gone from there: that entry gives way to this one and is kept as {}",
                old.path, kept.kept
            )));
            check.aside.push(kept);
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

/// What is said of an entry that is kept aside.
fn set_aside(message: String) -> Problem {
    problem(Severity::Info, "set_aside", message)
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

/// Why a draft that names no revision of the entry, or (`given`) another than
/// the present one, may not update it. The present one is not told: it comes
/// with the entry, so that a session cannot pass without having it read. A
/// pure decision.
fn revision_problem(given: bool) -> Problem {
    let read = format!(
        "read the entry with files and the path (CLI: europenny index files --path <path>), compare, draft what is still to change and take the `{ENTRY_REVISION}` from there"
    );
    let (code, why) = if given {
        (
            "entry_changed",
            format!(
                "the entry is not the one `{ENTRY_REVISION}` names: it changed since, by another session or by this draft sent before"
            ),
        )
    } else {
        (
            "entry_unnamed",
            "this path has an entry, and the draft does not name the state of it that it was made from".to_string(),
        )
    };
    problem(Severity::Error, code, format!("{why}: {read}"))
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
/// an entry or does not exist as spelled. An absolute path is that of a file
/// outside the data folder; the answer gives it as the disk spells it. Only
/// reads.
pub fn index_stat(cfg: &IntakeConfig, path: &str) -> Result<SourceStamp, IntakeError> {
    let root = cfg.require_data()?;
    let mut path = path.trim();
    let scope = IndexScope::load(cfg)?;
    let outside;
    let folder = path.ends_with('/');
    if crate::outside::is_absolute_text(path) {
        outside = entry_file(cfg, path).map_err(|e| IntakeError::Refused(vec![e]))?;
        path = &outside;
    } else {
        if let Some(why) = scope.refusal(path) {
            return Err(IntakeError::Refused(vec![why]));
        }
        let problems = target_problems(root, path, folder);
        if !problems.is_empty() {
            return Err(IntakeError::Refused(
                problems.into_iter().map(|p| p.message).collect(),
            ));
        }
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
#[derive(Debug, Clone, Default, Serialize)]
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
    /// The file is gone and its entry was removed; there is no stamp then.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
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
        if self.removed {
            let path = one_line(&self.path);
            let _ = writeln!(s, "removed the entry for {path}: {}", self.location);
            section(&mut s, "notes", &self.check.notes(), "notes");
            section(&mut s, "after the write", &self.warnings, "lines");
            return s;
        }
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
    let dir = if is_outside(path) {
        OUTSIDE_DIR
    } else {
        INDEX_DIR
    };
    canonical_inside(&canonical_index(root, dir)?, &cur)?;
    Ok((cur, renamed))
}

/// The canonical folder of entries `dir`, after checking that it is in place
/// (no link on the way, resolving to where it should lie).
fn canonical_index(root: &Path, dir: &str) -> Result<PathBuf, String> {
    if let Some(why) = index_root_problem(root) {
        return Err(why);
    }
    let dir = dir.split('/').fold(root.to_path_buf(), |p, s| p.join(s));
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
    write_entry_seen(cfg, text, None)
}

/// [`write_entry`] for the chat `seen` speaks for, as [`check_entry_seen`].
pub fn write_entry_seen(
    cfg: &IntakeConfig,
    text: &str,
    seen: Option<HadSince<'_>>,
) -> Result<EntryWritten, IntakeError> {
    let root = cfg.require_data()?;
    // Stamped once: a stamp taken here is compared again under the lock.
    let draft = completed(cfg, text, seen)?;
    let check = check_draft(cfg, &draft)?;
    if let (Some(path), Some(sheet)) = (&check.path, &check.filed) {
        let (path, sheet) = (path.clone(), sheet.clone());
        return Err(IntakeError::Filed { path, sheet });
    }
    let blocking = check.blocking();
    if !blocking.is_empty() {
        return Err(IntakeError::Refused(blocking));
    }
    let lock = WriteLock::acquire(root, None).map_err(IntakeError::from_lock)?;
    let check = check_draft(cfg, &draft)?;
    let blocking = check.blocking();
    if !blocking.is_empty() {
        return Err(IntakeError::Refused(blocking));
    }
    let (Some(entry), Some(location)) = (check.entry.clone(), check.location.clone()) else {
        return Err(IntakeError::Refused(vec![
            "the draft has no usable path".into(),
        ]));
    };
    if check.removes {
        lock.verify("index-write")
            .map_err(|e| IntakeError::Refused(vec![e]))?;
        let mut warnings = end_entries(root, &check.aside, None)?;
        let detail = check.problems.iter().map(|p| p.message.as_str());
        let line = JournalEntry::new("index_write", "ok")
            .id(entry.path.clone())
            .detail(detail.collect::<Vec<_>>().join("; "));
        warnings.extend(crate::journal::note(&lock, root, &line));
        return Ok(EntryWritten {
            path: entry.path,
            location,
            removed: true,
            check,
            warnings,
            ..EntryWritten::default()
        });
    }
    // The loader must read this location as this path, or the entry would
    // be written and then ignored.
    if !entry.is_outside() && entry_target(&location).as_deref() != Some(entry.path.as_str()) {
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
    if !entry.is_folder() && !entry.is_outside() {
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
    let anew = check.aside.iter().any(|a| a.location == location);
    if replaced && check.update.is_none() && !anew {
        return Err(IntakeError::Refused(vec![unread_entry(&location).message]));
    }
    let mut warnings = end_entries(root, &check.aside, Some((&location, &target, &stamped)))?;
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
    for p in check.problems.iter().filter(|p| p.code == "set_aside") {
        detail.push_str(&format!("; {}", p.message));
    }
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
        removed: false,
        renamed,
        covered_files,
        check,
        warnings,
    })
}

/// Keep `aside` whole, write `new` (its location, its file and its text) when
/// there is one, then remove what does not lie there. Under the lock, and in
/// folders just checked. The entries still there, if any.
fn end_entries(
    root: &Path,
    aside: &[Aside],
    new: Option<(&str, &Path, &str)>,
) -> Result<Vec<String>, IntakeError> {
    for a in aside {
        keep(root, &a.kept, a.text.as_bytes()).map_err(|e| IntakeError::Refused(vec![e]))?;
    }
    if let Some((_, target, text)) = new {
        replace_via_tmp(target, text)?;
    }
    let gone = |a: &&Aside| {
        a.location.starts_with(OUTSIDE_DIR) && new.is_none_or(|(at, ..)| at != a.location)
    };
    let failed = aside.iter().filter(gone).filter_map(|a| {
        let e = std::fs::remove_file(abs_of(root, &a.location)).err()?;
        Some(format!("the entry at {} is still there: {e}", a.location))
    });
    Ok(failed.collect())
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
            let canon_index = canonical_index(root, INDEX_DIR)?;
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
    // Of the data folder only: a file outside it often goes once it was read.
    let index = IndexBase::load(root, &cfg.facts.clone().with_outside(false))?;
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
        assert!(n < 4_000, "the guide has {n} characters");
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
            "area:",
            "as session",
            "without asking",
            "nothing clinical",
            "intake_guide",
            "statement_guide",
            "Every fact needs one",
            "Input for a job needs no draft",
            "only a date the file itself states",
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
