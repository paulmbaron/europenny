//! Index entries: one markdown file per file or folder of the data folder
//! that is not a fact sheet, at `_europenny/index/<path>.md` (a file) or
//! `_europenny/index/<folder>/_folder.md` (a folder). See docs/INDEX.md and
//! "Index entry" in docs/SCHEMA.md.
//!
//! The entry parser reuses the sheet parser's YAML reader, fact and deadline
//! parsing, one-line rules and unknown-field warnings. Loading is lenient as
//! for sheets: an entry stays in the model whenever its YAML parses; every
//! problem becomes a finding, and an entry file that does not load is still
//! listed (so coverage and pruning see it). Index findings never change the
//! exit code of `facts check`: they belong to the index commands.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;

use crate::base::{DeadlineRisk, FactBase, FactsError};
use crate::model::{Config, Deadline, Fact};
use crate::parse::{
    Ctx, date_of, describe, get, is_relative_inside, is_sha256, list_items, one_line_field,
    opt_string, parse_deadline, parse_fact, req_text, split_frontmatter, text_of, valid_key,
};
use crate::report::{Finding, FindingKind, Severity};
use crate::vocab::KeyReading;
use crate::yaml::{Node, Resolved, parse_yaml};

/// The index folder, relative to the data folder.
pub const INDEX_DIR: &str = "_europenny/index";
/// The entries of files outside the data folder, one file each, relative to
/// the data folder. Apart from the index, so that a version that knows only
/// paths inside the data folder does not meet them.
pub const OUTSIDE_DIR: &str = "_europenny/outside";
/// The file name of a folder entry inside its folder's index folder.
pub const FOLDER_ENTRY_NAME: &str = "_folder.md";
/// Most facts one draft gives. A stored entry may hold more: a later draft
/// adds to it, and none of its facts has to go to make room.
pub const MAX_ENTRY_FACTS: usize = 60;
/// Most deadlines one draft gives.
pub const MAX_ENTRY_DEADLINES: usize = 30;
/// Largest draft, in bytes.
pub const MAX_ENTRY_BYTES: usize = 16 * 1024;
/// Longest summary, in characters.
pub const MAX_SUMMARY_CHARS: usize = 500;
/// The standard values of `kind`; any other value is allowed.
pub const STANDARD_KINDS: [&str; 12] = [
    "ledger",
    "note",
    "draft",
    "letter",
    "contract",
    "invoice",
    "statement",
    "research",
    "export",
    "photo",
    "data",
    "other",
];
/// The fields europenny writes itself; a draft that carries one is refused.
pub const STAMP_FIELDS: [&str; 4] = ["sha256", "size", "modified", "indexed"];

const ENTRY_FIELDS: &[&str] = &[
    "path",
    "kind",
    "title",
    "summary",
    "subjects",
    "doc_date",
    "skip",
    "generated_by",
    "facts",
    "deadlines",
    "source_sha256",
    "read",
    "sha256",
    "size",
    "modified",
    "indexed",
];
/// Also of the entry of a file outside the data folder.
const AREA: &str = "area";
const ENTRY_FACT_FIELDS: &[&str] = &[
    "key", "value", "unit", "level", "note", "scope", "subject", "where",
];
const ENTRY_DEADLINE_FIELDS: &[&str] = &["date", "what", "action", "done", "subject"];

/// A fact stated in an indexed file.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EntryFact {
    #[serde(flatten)]
    pub fact: Fact,
    /// The subject it belongs to: as written, else the entry's only subject.
    /// `None` only with an error finding (the entry names several subjects).
    pub subject: Option<String>,
    /// Where in the file it stands (a heading, a page, a line).
    #[serde(rename = "where")]
    pub location: Option<String>,
}

/// A deadline stated in an indexed file.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EntryDeadline {
    #[serde(flatten)]
    pub deadline: Deadline,
    /// As written, else the entry's only subject.
    pub subject: Option<String>,
}

/// One index entry. Loads leniently: a bad field is a finding and left empty.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Entry {
    /// The described file, relative to the data folder with forward slashes;
    /// a folder ends with `/`. Of a file outside the data folder its absolute
    /// path ([`is_outside`]).
    pub path: String,
    /// Of a file outside the data folder: the area (top folder) it belongs to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub area: Option<String>,
    /// Trimmed and lowercased.
    pub kind: String,
    pub title: String,
    pub summary: String,
    pub subjects: Vec<String>,
    pub doc_date: Option<NaiveDate>,
    /// Why the file is not worth reading again; such an entry has no facts.
    pub skip: Option<String>,
    pub generated_by: Option<String>,
    pub facts: Vec<EntryFact>,
    pub deadlines: Vec<EntryDeadline>,
    /// The stamp of the file (a folder: of its listing) the session took
    /// with `index_stat` before it read the file. Check and write refuse a
    /// draft without it, or whose stamp no longer matches the file.
    pub source_sha256: Option<String>,
    /// How much of the file was read, as written; `None` for an entry
    /// written before the field existed (see [`Entry::coverage`]).
    pub read: Option<crate::coverage::ReadRecord>,
    /// Written by europenny: the file's SHA-256 (a folder: of its listing).
    pub sha256: Option<String>,
    /// Written by europenny: the file's size in bytes (a folder: the sum
    /// of the covered files' sizes).
    pub size: Option<u64>,
    /// Written by europenny: the file's modification time, UTC, to the
    /// second (a folder: the newest of the covered files).
    pub modified: Option<DateTime<Utc>>,
    /// Written by europenny: when the entry was written, UTC, to the second.
    pub indexed: Option<DateTime<Utc>>,
    #[serde(skip)]
    pub body: String,
    /// Where the entry file is, relative to the data folder; empty for a draft.
    pub entry_path: String,
    /// The most severe finding of this entry while loading, if any.
    pub issue: Option<Severity>,
    /// The sheet that holds this file as its original; derived when reading
    /// ([`IndexBase::with_filed`]), never written.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filed_as: Option<String>,
    /// The revision of the entry as loaded ([`crate::entry_revision`]): a
    /// draft that updates it gives it back. Never written; `None` for a draft.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_revision: Option<String>,
}

impl Entry {
    /// True for a folder entry (`path` ends with `/`).
    pub fn is_folder(&self) -> bool {
        self.path.ends_with('/')
    }

    /// The top-level folder of the path; of a file outside the data folder
    /// the area it belongs to, empty when none is given.
    pub fn root(&self) -> &str {
        if self.is_outside() {
            return self.area.as_deref().unwrap_or_default();
        }
        self.path.split('/').next().unwrap_or_default()
    }

    /// True for the entry of a file outside the data folder.
    pub fn is_outside(&self) -> bool {
        is_outside(&self.path)
    }

    /// True when what the entry holds is not shown: its file left the data
    /// folder. A file outside is often cleared away once it was read; what it
    /// said is shown on, marked as gone.
    pub fn withheld(&self, mark: crate::EntryMark) -> bool {
        mark == crate::EntryMark::Gone && !self.is_outside()
    }

    /// Every subject the entry names: `subjects`, and those of its facts
    /// and deadlines.
    pub fn all_subjects(&self) -> BTreeSet<&str> {
        let mut out: BTreeSet<&str> = self.subjects.iter().map(String::as_str).collect();
        out.extend(self.facts.iter().filter_map(|f| f.subject.as_deref()));
        out.extend(self.deadlines.iter().filter_map(|d| d.subject.as_deref()));
        out
    }

    /// True when the entry names `subject` anywhere.
    pub fn names_subject(&self, subject: &str) -> bool {
        self.all_subjects().contains(subject)
    }

    /// True when the entry holds as many facts or deadlines as one draft
    /// may give: it must say whether the file holds more (`read.more`).
    pub fn at_limit(&self) -> bool {
        self.facts.len() >= MAX_ENTRY_FACTS || self.deadlines.len() >= MAX_ENTRY_DEADLINES
    }

    /// How much of the file the entry rests on: its `read` field; for a
    /// folder entry without one, a pointer for the files it covers; else no
    /// record. An entry at a limit that does not say `more: false` may hold
    /// less than its file.
    pub fn coverage(&self) -> crate::coverage::Coverage {
        use crate::coverage::Coverage;
        let mut c = match &self.read {
            Some(r) => Coverage::from_record(r),
            None if self.is_folder() => Coverage::folder_default(),
            None => Coverage::not_recorded(),
        };
        if self.at_limit() && c.more != Some(false) {
            c.may_hold_more = true;
        }
        c
    }
}

/// The one file in an own folder of europenny that is indexed: the open
/// items of this data folder.
pub const OPEN_ITEMS: &str = "_europenny/OPEN-ITEMS.md";

/// True for a path in an own folder of a europenny (`_europenny`, in any
/// case, at any depth: a data folder may hold another one), where chats are
/// archived and stores lie. Nothing in one is indexed or shown, except
/// [`OPEN_ITEMS`] at the top. A pure decision on the text.
pub fn in_own_folder(path: &str) -> bool {
    path != OPEN_ITEMS
        && path
            .split('/')
            .any(|s| s.eq_ignore_ascii_case("_europenny"))
}

/// True for the path of a file outside the data folder: an absolute one, of
/// either system. A pure decision on the text.
pub fn is_outside(path: &str) -> bool {
    let b = path.as_bytes();
    path.starts_with('/') || (b.len() > 1 && b[0].is_ascii_alphabetic() && b[1] == b':')
}

/// The entry file of `path` (relative to the data folder, forward slashes, a
/// folder ending with `/`), relative to the data folder. `None` for a path
/// that is not a plain relative path, and for a file named `_folder`, whose
/// entry would be the folder entry of its folder. A file outside the data
/// folder has its entry in [`OUTSIDE_DIR`], named by the hash of its path (on
/// a drive in any case the same).
pub fn entry_location(path: &str) -> Option<String> {
    if is_outside(path) {
        let (key, rest) = match path.split_once(":/") {
            Some((_, rest)) => (path.to_lowercase(), rest),
            None => (path.to_string(), path.strip_prefix('/')?),
        };
        let plain = is_relative_inside(rest) && !path.chars().any(char::is_control);
        let hash = crate::hash::sha256_hex(key.as_bytes());
        return plain.then(|| format!("{OUTSIDE_DIR}/{}.md", &hash[..24]));
    }
    let folder = path.ends_with('/');
    let p = path.strip_suffix('/').unwrap_or(path);
    if !is_relative_inside(p) || p != p.trim() {
        return None;
    }
    if folder {
        return Some(format!("{INDEX_DIR}/{p}/{FOLDER_ENTRY_NAME}"));
    }
    let name = p.rsplit('/').next().unwrap_or(p);
    if name.eq_ignore_ascii_case("_folder") {
        return None;
    }
    Some(format!("{INDEX_DIR}/{p}.md"))
}

/// The path an entry file at `location` describes: the inverse of
/// [`entry_location`]. `None` when `location` is not an entry location.
pub fn entry_target(location: &str) -> Option<String> {
    let rest = location.strip_prefix(INDEX_DIR)?.strip_prefix('/')?;
    // A folder entry is `<folder>/_folder.md`; a file named like `a_folder`
    // has the entry `a_folder.md` and is read as a file below.
    if let Some(dir) = rest
        .strip_suffix(FOLDER_ENTRY_NAME)
        .and_then(|d| d.strip_suffix('/'))
    {
        return is_relative_inside(dir).then(|| format!("{dir}/"));
    }
    let p = rest.strip_suffix(".md")?;
    let target = p.to_string();
    (entry_location(&target).as_deref() == Some(location)).then_some(target)
}

/// The result of parsing one entry. `entry` is `None` only when the YAML is
/// unreadable or, for a draft, no `path` is given.
#[derive(Debug)]
pub struct ParsedEntry {
    pub entry: Option<Entry>,
    pub issues: Vec<Finding>,
    /// Reasons why deadlines of this entry may be missing or wrong.
    pub deadline_risks: Vec<String>,
}

/// Which stamp fields (`sha256`, `size`, `indexed`) the header of `text`
/// names, in that order. A draft that names one is refused.
pub fn stamp_fields_given(text: &str) -> Vec<&'static str> {
    let Some((front, _)) = split_frontmatter(text) else {
        return Vec::new();
    };
    let Ok(doc) = parse_yaml(front) else {
        return Vec::new();
    };
    let Node::Map(map) = doc.root else {
        return Vec::new();
    };
    STAMP_FIELDS
        .into_iter()
        .filter(|f| map.iter().any(|(k, _)| k == f))
        .collect()
}

/// Parse the text of one entry. `location` is where the entry file lies
/// (relative to the data folder); `None` for a draft, whose place follows
/// from its `path`. For a placed entry the location decides the path: a
/// `path` field that names another file is an error.
pub fn parse_entry(text: &str, location: Option<&str>, cfg: &Config) -> ParsedEntry {
    let target = location.and_then(entry_target);
    let mut cx = Ctx {
        sheet: target.clone().unwrap_or_else(|| "draft".to_string()),
        path: location.unwrap_or("(draft)"),
        subject: None,
        issues: Vec::new(),
        risks: Vec::new(),
    };
    let entry = parse_inner(text, location, target, cfg, &mut cx);
    let mut risks = cx.risks;
    if entry.is_none() && risks.is_empty() {
        risks.push("entry did not load".to_string());
    }
    ParsedEntry {
        entry,
        issues: cx.issues,
        deadline_risks: risks,
    }
}

/// What a draft of this size gives too much of. An entry that exists takes
/// the rest from a further draft.
pub(crate) fn over_limits(bytes: usize, facts: usize, deadlines: usize) -> Vec<String> {
    let mut out = Vec::new();
    if bytes > MAX_ENTRY_BYTES {
        out.push(format!(
            "the draft is {bytes} bytes; at most {MAX_ENTRY_BYTES} (16 KB): keep the facts a later question would ask for and say in the summary that the rest is in the file"
        ));
    }
    if facts > MAX_ENTRY_FACTS {
        out.push(format!(
            "{facts} facts; at most {MAX_ENTRY_FACTS} in one draft: an entry is a pointer, not a copy - give the amounts, dates, identifiers, parties, decisions and current state a later question would ask for; what does not fit adds a second draft of the same path"
        ));
    }
    if deadlines > MAX_ENTRY_DEADLINES {
        out.push(format!(
            "{deadlines} deadlines; at most {MAX_ENTRY_DEADLINES} in one draft: give the open and coming ones; what does not fit adds a second draft of the same path"
        ));
    }
    out
}

fn parse_inner(
    text: &str,
    location: Option<&str>,
    target: Option<String>,
    cfg: &Config,
    cx: &mut Ctx<'_>,
) -> Option<Entry> {
    let Some((front, body)) = split_frontmatter(text) else {
        cx.err(None, "no YAML frontmatter between `---` lines");
        return None;
    };
    let doc = match parse_yaml(front) {
        Ok(d) => d,
        Err(e) => {
            cx.err(None, format!("frontmatter is not valid YAML: {e}"));
            return None;
        }
    };
    if doc.trailing {
        cx.err(
            None,
            "content after the end of the first YAML document in the frontmatter (`...` or a second `---`) is ignored",
        );
        cx.risk("content after the first YAML document is ignored");
    }
    let Node::Map(map) = doc.root else {
        cx.err(None, "frontmatter is not a map");
        return None;
    };

    // The path first: without it the entry describes nothing.
    let written = get(&map, "path").and_then(text_of);
    let path = match (&written, &target) {
        (Some(w), Some(t)) => {
            if w != t && w.to_lowercase() == t.to_lowercase() {
                // A folder renamed only in case: the entry still describes
                // the same file; writing it again updates the field.
                cx.warn(
                    None,
                    format!(
                        "path `{w}` is spelled `{t}` at the entry's location; the location counts; write the entry again to update it"
                    ),
                );
            } else if w != t {
                cx.err(
                    None,
                    format!(
                        "path `{w}` does not match the entry's location {}, which describes `{t}`; the location counts",
                        location.unwrap_or_default()
                    ),
                );
            }
            t.clone()
        }
        (None, Some(t)) => {
            cx.err(None, "missing required field `path`; the location is used");
            t.clone()
        }
        (Some(w), None) => {
            if let Some(p) = path_problem(w) {
                cx.err(None, p);
            }
            let own = entry_location(w);
            if location.is_some_and(|l| own.as_deref() != Some(l)) {
                cx.err(
                    None,
                    format!("path `{w}` does not belong to this entry file; write the entry again and remove this file by hand"),
                );
            }
            w.clone()
        }
        (None, None) => {
            cx.err(
                None,
                "missing required field `path` (the file relative to the data folder, a folder ending with /)",
            );
            return None;
        }
    };
    cx.sheet = path.clone();

    cx.duplicates(&map, "the header");
    let outside = is_outside(&path);
    let mut fields = ENTRY_FIELDS.to_vec();
    fields.extend(outside.then_some(AREA));
    cx.unknown_fields(&map, &fields, "the header", true);
    cx.comment_warnings(front);
    let area = opt_string(&map, AREA).filter(|_| outside);

    let skip = opt_string(&map, "skip");
    let kind = req_text(cx, &map, "kind").trim().to_lowercase();
    let title = req_text(cx, &map, "title");
    let summary = req_text(cx, &map, "summary");
    let plain =
        |a: &String| !a.is_empty() && !a.starts_with(['.', '_']) && !a.contains(['/', '\\', ':']);
    // What is not worth keeping belongs nowhere.
    if outside && skip.is_none() && !area.as_ref().is_some_and(plain) {
        cx.err(
            None,
            "a file outside the data folder needs `area`: the top folder of the data folder it belongs to, such as `auto`",
        );
    }
    if summary.chars().any(|c| c.is_control() && c != '\n') {
        cx.err(
            None,
            "field `summary` contains a tab or control character; it may wrap, but write plain text",
        );
    }
    let summary_chars = summary.chars().count();
    if summary_chars > MAX_SUMMARY_CHARS {
        cx.err(
            None,
            format!(
                "summary has {summary_chars} characters; at most {MAX_SUMMARY_CHARS}: what the file holds and when to open it"
            ),
        );
    }

    let subjects = parse_subjects(cx, &map);
    if let [only] = subjects.as_slice() {
        cx.subject = Some(only.clone());
    }

    let doc_date = match get(&map, "doc_date") {
        None => None,
        Some(n) if matches!(n.resolve(), Some(Resolved::Null)) => None,
        Some(n) => {
            let d = date_of(n);
            if d.is_none() {
                cx.err(None, "field `doc_date` is not an ISO date (YYYY-MM-DD)");
            }
            d
        }
    };
    let read = crate::coverage::parse_read(cx, &map);
    let generated_by = opt_string(&map, "generated_by");

    let fact_items = list_items(cx, &map, "facts", false).unwrap_or_default();
    let deadline_items = list_items(cx, &map, "deadlines", true).unwrap_or_default();
    // The limits are the draft's; a stored entry grows by updates.
    if location.is_none() {
        for e in over_limits(text.len(), fact_items.len(), deadline_items.len()) {
            cx.err(None, e);
        }
    }
    if skip.is_some() && (!fact_items.is_empty() || !deadline_items.is_empty()) {
        cx.err(
            None,
            "an entry with `skip` has no facts and no deadlines; drop them or drop `skip`",
        );
    }
    let facts = parse_entry_facts(cx, &fact_items, &subjects, cfg);
    let deadlines = parse_entry_deadlines(cx, &deadline_items, &subjects);

    let source_sha256 = match opt_string(&map, "source_sha256") {
        Some(h) if is_sha256(h.trim()) => Some(h.trim().to_ascii_lowercase()),
        Some(_) => {
            cx.err(
                None,
                "field `source_sha256` must be the 64 hex digits index_stat gave for the file",
            );
            None
        }
        None => None,
    };
    let sha256 = match opt_string(&map, "sha256") {
        Some(h) if is_sha256(&h) => Some(h.to_ascii_lowercase()),
        Some(_) => {
            cx.err(None, "field `sha256` must be 64 hex digits");
            None
        }
        None => None,
    };
    let size = match get(&map, "size").and_then(Node::resolve) {
        None | Some(Resolved::Null) => None,
        Some(Resolved::Num(d)) => match u64::try_from(d) {
            Ok(n) if d.fract().is_zero() => Some(n),
            _ => {
                cx.err(None, "field `size` must be a whole number of bytes");
                None
            }
        },
        Some(_) => {
            cx.err(None, "field `size` must be a whole number of bytes");
            None
        }
    };
    let modified = match opt_string(&map, "modified") {
        None => None,
        Some(t) => match DateTime::parse_from_rfc3339(t.trim()) {
            Ok(d) => Some(d.with_timezone(&Utc)),
            Err(_) => {
                cx.err(
                    None,
                    "field `modified` must be a UTC time such as 2026-12-18T09:30:00Z",
                );
                None
            }
        },
    };
    let indexed = match opt_string(&map, "indexed") {
        None => None,
        Some(t) => match DateTime::parse_from_rfc3339(t.trim()) {
            Ok(d) => Some(d.with_timezone(&Utc)),
            Err(_) => {
                cx.err(
                    None,
                    "field `indexed` must be a UTC time such as 2026-12-18T09:30:00Z",
                );
                None
            }
        },
    };

    for (what, value) in [
        ("field `path`", path.as_str()),
        ("field `kind`", kind.as_str()),
        ("field `title`", title.as_str()),
        ("field `skip`", skip.as_deref().unwrap_or_default()),
        (
            "field `generated_by`",
            generated_by.as_deref().unwrap_or_default(),
        ),
    ] {
        one_line_field(cx, None, what, value);
    }

    Some(Entry {
        filed_as: None,
        entry_revision: location.map(|_| crate::entry_revision(text)),
        path,
        area,
        kind,
        title,
        summary,
        subjects,
        doc_date,
        skip,
        generated_by,
        facts,
        deadlines,
        source_sha256,
        read,
        sha256,
        size,
        modified,
        indexed,
        body: body.trim().to_string(),
        entry_path: location.unwrap_or_default().to_string(),
        issue: None,
    })
}

/// Why `path` is not a usable entry path, if it is not.
fn path_problem(path: &str) -> Option<String> {
    if path.contains('\\') {
        return Some(format!(
            "path `{path}` must use forward slashes, relative to the data folder"
        ));
    }
    if entry_location(path).is_none() {
        return Some(format!(
            "path `{path}` must be relative to the data folder, or the absolute path of a file outside it: no `.` or `..`, no empty segment, and not a file named _folder"
        ));
    }
    None
}

fn parse_subjects(cx: &mut Ctx<'_>, map: &[(String, Node)]) -> Vec<String> {
    let raw: Vec<String> = match get(map, "subjects") {
        None => Vec::new(),
        Some(Node::Seq(items)) => items.iter().filter_map(text_of).collect(),
        Some(n) if matches!(n.resolve(), Some(Resolved::Null)) => Vec::new(),
        Some(n) => match text_of(n) {
            Some(s) => vec![s],
            None => {
                cx.err(
                    None,
                    format!(
                        "field `subjects` must be a list of subject keys, found {}",
                        describe(n)
                    ),
                );
                Vec::new()
            }
        },
    };
    let mut out: Vec<String> = Vec::new();
    for s in raw {
        let s = s.trim().to_string();
        if !valid_key(&s) {
            cx.err(
                None,
                format!(
                    "subject `{}` must use lowercase letters, digits, `_`, `-` and `.` only",
                    s.escape_debug()
                ),
            );
            continue;
        }
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

/// The subject of a fact or deadline: as written, else the entry's only one.
fn item_subject(
    cx: &mut Ctx<'_>,
    item: &Node,
    subjects: &[String],
    key: Option<&str>,
    what: &str,
    required: bool,
) -> Option<String> {
    let written = match item {
        Node::Map(m) => get(m, "subject").and_then(text_of),
        _ => None,
    };
    match written {
        Some(s) => {
            let s = s.trim().to_string();
            if valid_key(&s) {
                Some(s)
            } else {
                cx.err(
                    key,
                    format!(
                        "{what}: subject `{}` must use lowercase letters, digits, `_`, `-` and `.` only",
                        s.escape_debug()
                    ),
                );
                None
            }
        }
        None => match subjects {
            [only] => Some(only.clone()),
            _ if required => {
                cx.err(
                    key,
                    format!(
                        "{what} needs a `subject`: the entry names {} subjects",
                        subjects.len()
                    ),
                );
                None
            }
            _ => None,
        },
    }
}

fn parse_entry_facts(
    cx: &mut Ctx<'_>,
    items: &[Node],
    subjects: &[String],
    cfg: &Config,
) -> Vec<EntryFact> {
    let mut seen: BTreeSet<(Option<String>, String)> = BTreeSet::new();
    let mut out = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let Some(fact) = parse_fact(item, i, cx, cfg, ENTRY_FACT_FIELDS) else {
            continue;
        };
        let key = fact.key.clone();
        let subject = item_subject(cx, item, subjects, Some(&key), "the fact", true);
        let location = match item {
            Node::Map(m) => opt_string(m, "where"),
            _ => None,
        };
        if let Some(w) = &location {
            one_line_field(cx, Some(&key), "`where`", w);
        }
        if !seen.insert((subject.clone(), key.clone())) {
            cx.err(
                Some(&key),
                "duplicate key for the same subject within the entry; the later entry is ignored",
            );
            continue;
        }
        out.push(EntryFact {
            fact,
            subject,
            location,
        });
    }
    out
}

fn parse_entry_deadlines(
    cx: &mut Ctx<'_>,
    items: &[Node],
    subjects: &[String],
) -> Vec<EntryDeadline> {
    let mut out = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let Some(deadline) = parse_deadline(item, i, cx, ENTRY_DEADLINE_FIELDS) else {
            continue;
        };
        let subject = item_subject(cx, item, subjects, None, &format!("deadlines[{i}]"), false);
        out.push(EntryDeadline { deadline, subject });
    }
    out
}

fn note(
    severity: Severity,
    kind: FindingKind,
    e: &Entry,
    key: Option<&str>,
    subject: Option<&str>,
    message: String,
) -> Finding {
    Finding {
        severity,
        kind,
        sheet: e.path.clone(),
        path: Some(e.entry_path.clone()).filter(|p| !p.is_empty()),
        subject: subject.map(str::to_string),
        key: key.map(str::to_string),
        a: None,
        b: None,
        message,
    }
}

/// The vocabulary notes on an entry, with each fact read under the subject
/// type its subject's sheets give: a fact written as an alias (warning), a
/// value that does not fit its key's kind (warning), the keys outside the
/// vocabulary (one information line), and a `kind` outside the standard list
/// (information). Never an error.
pub fn entry_vocab_findings(entry: &Entry, base: &FactBase) -> Vec<Finding> {
    let vocab = base.vocabulary();
    let mut out = Vec::new();
    if !entry.kind.is_empty() && !STANDARD_KINDS.contains(&entry.kind.as_str()) {
        out.push(note(
            Severity::Info,
            FindingKind::TypeName,
            entry,
            None,
            None,
            format!(
                "kind `{}` is not in the standard list ({}); allowed",
                entry.kind,
                STANDARD_KINDS.join(", ")
            ),
        ));
    }
    let mut types: BTreeMap<&str, Option<String>> = BTreeMap::new();
    let mut unknown: Vec<String> = Vec::new();
    for f in &entry.facts {
        let stype = match f.subject.as_deref() {
            Some(s) => types
                .entry(s)
                .or_insert_with(|| base.subject_type(s))
                .clone(),
            None => None,
        };
        let key = f.fact.key.as_str();
        let subject = f.subject.as_deref();
        let canonical = match vocab.read_key(key, stype.as_deref()) {
            KeyReading::Alias { canonical } => {
                out.push(note(
                    Severity::Warning,
                    FindingKind::Alias,
                    entry,
                    Some(&canonical),
                    subject,
                    format!("`{key}` is read as `{canonical}`; write `{canonical}`"),
                ));
                canonical
            }
            KeyReading::Ambiguous { candidates } => {
                unknown.push(format!(
                    "{key} (could be {}; the subject has no subject type yet)",
                    candidates.join(" or ")
                ));
                key.to_string()
            }
            KeyReading::Unknown => {
                let near = vocab.suggest_keys(key, stype.as_deref(), 3);
                if near.is_empty() {
                    unknown.push(key.to_string());
                } else {
                    unknown.push(format!("{key} (nearest: {})", near.join(", ")));
                }
                key.to_string()
            }
            _ => key.to_string(),
        };
        if let Some(def) = vocab.key(&canonical)
            && let Some(why) = crate::vocab_check::kind_problem(
                &canonical,
                def.kind,
                &f.fact.value,
                f.fact.unit.as_deref(),
            )
        {
            out.push(note(
                Severity::Warning,
                FindingKind::KindMismatch,
                entry,
                Some(&canonical),
                subject,
                why,
            ));
        }
    }
    if !unknown.is_empty() {
        unknown.dedup();
        out.push(note(
            Severity::Info,
            FindingKind::UnknownKey,
            entry,
            None,
            None,
            format!(
                "keys outside the vocabulary: {}; fine when nothing fits, but reuse a key the subject already has",
                unknown.join(", ")
            ),
        ));
    }
    out
}

/// One entry file found below the index folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EntryFile {
    /// Where the entry file is, relative to the data folder.
    pub location: String,
    /// The path it describes, from its location.
    pub path: String,
    /// False when it did not load (its findings say why).
    pub loaded: bool,
}

/// Every entry below `_europenny/index/`, with what went wrong while
/// loading. Nothing is dropped silently: an entry file that does not load
/// is still listed in [`IndexBase::files`] and has a finding.
#[derive(Debug, Clone, Default)]
pub struct IndexBase {
    pub(crate) entries: Vec<Entry>,
    by_path: BTreeMap<String, usize>,
    files: Vec<EntryFile>,
    issues: Vec<Finding>,
    deadline_risks: Vec<DeadlineRisk>,
    leftovers: Vec<String>,
}

/// Most folders a path of the data folder may lie in to be indexed: the
/// scope walk, the check and the loader all count with [`folder_depth`], so
/// nothing can be written that the loader then ignores.
pub const MAX_FOLDER_DEPTH: usize = 32;

/// How many folders `path` (relative to the data folder, a folder ending
/// with `/`) lies in, the folder itself included for a folder path:
/// `a/b/x.pdf` and `a/b/` are both 2. Its entry lies in as many folders
/// below the index. A pure decision on the text.
pub fn folder_depth(path: &str) -> usize {
    let segs = path.trim_end_matches('/').split('/').count();
    if path.ends_with('/') {
        segs
    } else {
        segs.saturating_sub(1)
    }
}

/// Folders below the index nested deeper than this are not read (a finding
/// says so): the same limit as for the data folder.
const MAX_INDEX_DEPTH: usize = MAX_FOLDER_DEPTH;

fn finding_at(location: &str, path: &str, severity: Severity, message: String) -> Finding {
    Finding::structure(severity, path, location, None, None, message)
}

/// What is said of an entry for a path in an own folder of a europenny.
const TO_REMOVE: &str = "describes a file in the own folder of a europenny (_europenny), which is never indexed; the entry is not shown in any answer - remove this entry file by hand";

/// The entry files below the index that describe a path in an own folder of
/// a europenny ([`in_own_folder`]), relative to the data folder: they are
/// never shown and the person removes them. Only names are read.
pub fn entries_to_remove(data_dir: &Path) -> Vec<String> {
    let root = INDEX_DIR
        .split('/')
        .fold(data_dir.to_path_buf(), |p, s| p.join(s));
    let (mut files, mut notes, mut leftovers) = (Vec::new(), Vec::new(), Vec::new());
    if index_root_problem(data_dir).is_none() {
        walk_index(&root, INDEX_DIR, 0, &mut files, &mut notes, &mut leftovers);
    }
    files
        .into_iter()
        .map(|(location, _)| location)
        .filter(|l| entry_target(l).is_some_and(|t| in_own_folder(&t)))
        .collect()
}

impl IndexBase {
    /// Read every entry below `<data>/_europenny/index/`. A missing index
    /// is empty. Hidden names (starting with `.`, such as a temporary file
    /// of an interrupted write) are skipped, links are not followed, and a
    /// file that is not an entry (not `.md`, or not at an entry location)
    /// is a warning.
    ///
    /// With them, when `cfg` asks for it ([`Config::with_outside`]), the
    /// entries of files outside the data folder.
    pub fn load(data_dir: &Path, cfg: &Config) -> Result<Self, FactsError> {
        Self::load_from(data_dir, cfg, &[INDEX_DIR, OUTSIDE_DIR])
    }

    /// Only the entries of files outside the data folder, when `cfg` asks
    /// for them.
    pub fn load_outside(data_dir: &Path, cfg: &Config) -> Result<Self, FactsError> {
        Self::load_from(data_dir, cfg, &[OUTSIDE_DIR])
    }

    fn load_from(data_dir: &Path, cfg: &Config, dirs: &[&str]) -> Result<Self, FactsError> {
        if !data_dir.is_dir() {
            return Err(FactsError::NotFound(data_dir.to_path_buf()));
        }
        let mut base = IndexBase::default();
        if let Some(why) = index_root_problem(data_dir) {
            base.issues
                .push(finding_at(INDEX_DIR, "", Severity::Error, why));
            return Ok(base);
        }
        let mut files: Vec<(String, PathBuf)> = Vec::new();
        let mut notes: Vec<Finding> = Vec::new();
        for dir in dirs.iter().filter(|d| **d != OUTSIDE_DIR || cfg.outside()) {
            let root = dir
                .split('/')
                .fold(data_dir.to_path_buf(), |p, s| p.join(s));
            walk_index(&root, dir, 0, &mut files, &mut notes, &mut base.leftovers);
        }
        base.issues.extend(notes);
        for (location, abs) in files {
            // Only its text says which file outside an entry describes.
            let outside = location.starts_with(OUTSIDE_DIR);
            let Some(target) = (if outside {
                Some(location.clone())
            } else {
                entry_target(&location)
            }) else {
                base.issues.push(finding_at(
                    &location,
                    "",
                    Severity::Warning,
                    "not at an entry location (<path>.md for a file, <folder>/_folder.md for a folder); ignored".into(),
                ));
                continue;
            };
            if !outside && in_own_folder(&target) {
                base.issues.push(finding_at(
                    &location,
                    &target,
                    Severity::Warning,
                    TO_REMOVE.into(),
                ));
                base.files.push(EntryFile {
                    location,
                    path: target,
                    loaded: false,
                });
                continue;
            }
            let text = match std::fs::read(&abs) {
                Ok(bytes) => match String::from_utf8(bytes) {
                    Ok(t) => t,
                    Err(e) => {
                        base.issues.push(finding_at(
                            &location,
                            &target,
                            Severity::Error,
                            "file is not valid UTF-8; invalid bytes were replaced".into(),
                        ));
                        String::from_utf8_lossy(e.as_bytes()).into_owned()
                    }
                },
                Err(e) => {
                    base.issues.push(finding_at(
                        &location,
                        &target,
                        Severity::Error,
                        format!("cannot read file: {e}"),
                    ));
                    base.files.push(EntryFile {
                        location,
                        path: target,
                        loaded: false,
                    });
                    continue;
                }
            };
            let parsed = parse_entry(&text, Some(&location), cfg);
            let target = parsed.entry.as_ref().map_or(target, |e| e.path.clone());
            base.insert(parsed, &location, &target);
        }
        Ok(base)
    }

    /// Build from entries already parsed (tests and callers with their own source).
    pub fn from_entries(entries: Vec<Entry>) -> Self {
        let mut base = IndexBase::default();
        for e in entries {
            let location = entry_location(&e.path).unwrap_or_default();
            let path = e.path.clone();
            base.insert(
                ParsedEntry {
                    entry: Some(e),
                    issues: Vec::new(),
                    deadline_risks: Vec::new(),
                },
                &location,
                &path,
            );
        }
        base
    }

    fn insert(&mut self, mut parsed: ParsedEntry, location: &str, target: &str) {
        let worst = parsed
            .issues
            .iter()
            .map(|f| f.severity)
            .max_by_key(|s| rank(*s));
        if let Some(e) = parsed.entry.as_mut() {
            e.issue = worst;
        }
        self.issues.extend(parsed.issues);
        let subject = parsed
            .entry
            .as_ref()
            .and_then(|e| e.subjects.first().cloned());
        if !parsed.deadline_risks.is_empty() {
            self.deadline_risks.push(DeadlineRisk {
                sheet: target.to_string(),
                path: location.to_string(),
                subject,
                reasons: parsed.deadline_risks,
            });
        }
        let loaded = parsed.entry.is_some();
        self.files.push(EntryFile {
            location: location.to_string(),
            path: target.to_string(),
            loaded,
        });
        if let Some(e) = parsed.entry {
            if self.by_path.contains_key(&e.path) {
                self.issues.push(finding_at(
                    location,
                    &e.path,
                    Severity::Error,
                    format!("a second entry for `{}`; it is ignored", e.path),
                ));
                return;
            }
            self.by_path.insert(e.path.clone(), self.entries.len());
            self.entries.push(e);
        }
    }

    /// The index as answers read it: what an entry whose file (by SHA-256)
    /// is an original of a sheet repeats of that sheet is left out. Only of
    /// a sheet that records it was read in full (its deadlines: read for
    /// deadlines), only for the sheet's own subject, and never what the
    /// sheet lacks: a fact it does not give or gives otherwise, a deadline
    /// it does not state in the same words. The entry stays, with its subjects and
    /// `filed_as`. No file is changed.
    pub fn with_filed(self: Arc<Self>, fb: &crate::FactBase) -> Arc<Self> {
        let mut sheets: BTreeMap<&str, Vec<&crate::Sheet>> = BTreeMap::new();
        for s in fb.sheets() {
            if s.coverage().extent == Some(crate::Extent::Full) {
                for o in &s.originals {
                    sheets.entry(o.sha256.as_str()).or_default().push(s);
                }
            }
        }
        let filed: Vec<(usize, &Vec<&crate::Sheet>)> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| !e.is_folder())
            .filter_map(|(i, e)| Some((i, sheets.get(e.sha256.as_deref()?)?)))
            .collect();
        if filed.is_empty() {
            return self;
        }
        let mut base = Self::clone(&self);
        for (i, held) in filed {
            for sheet in held {
                base.leave_to(i, sheet, fb);
            }
        }
        Arc::new(base)
    }

    /// Leave out of entry `i` what `sheet`, which holds its file, gives.
    fn leave_to(&mut self, i: usize, sheet: &crate::Sheet, fb: &crate::FactBase) {
        let e = &mut self.entries[i];
        let own = Some(sheet.subject.as_str());
        let vocab = fb.vocabulary();
        let key = |k: &str| fb.canonical_key(&sheet.subject, k);
        let before = (e.facts.len(), e.deadlines.len());
        let subjects: Vec<String> = e.all_subjects().into_iter().map(str::to_string).collect();
        e.facts.retain(|x| {
            let k = key(&x.fact.key);
            let gives = |f: &&crate::Fact| {
                key(&f.key) == k
                    && crate::compare(
                        vocab.key(&k),
                        &f.value,
                        f.unit.as_deref(),
                        &x.fact.value,
                        x.fact.unit.as_deref(),
                    )
                    .same_value()
            };
            x.subject.as_deref() != own || !sheet.facts.iter().any(|f| gives(&f))
        });
        if sheet.coverage().deadlines == Some(crate::DeadlineCheck::Checked) {
            // One paper read twice: per document or not decides nothing.
            fn matter<'a>(
                d: &'a Deadline,
                own: Option<&'a str>,
                place: &'a str,
            ) -> crate::Matter<'a> {
                crate::Matter {
                    date: d.date,
                    subject: own,
                    what: &d.what,
                    action: d.action.as_deref(),
                    place,
                    per_document: false,
                }
            }
            e.deadlines.retain(|x| {
                let mine = matter(&x.deadline, own, "entry");
                let given = |d| crate::due::same(&matter(d, own, "sheet"), &mine);
                x.subject.as_deref() != own || !sheet.deadlines.iter().any(given)
            });
        }
        if (e.facts.len(), e.deadlines.len()) != before {
            e.subjects = subjects;
            e.filed_as = Some(sheet.id.clone());
            let read_for = sheet.coverage().deadlines == Some(crate::DeadlineCheck::Checked);
            if read_for && e.deadlines.is_empty() {
                self.deadline_risks.retain(|r| r.sheet != e.path);
            }
        }
    }

    /// The loaded entries, in the order of their entry files.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Every entry file found, loaded or not.
    pub fn files(&self) -> &[EntryFile] {
        &self.files
    }

    /// Problems found while loading. They never change `facts check`.
    pub fn issues(&self) -> &[Finding] {
        &self.issues
    }

    /// Temporary files an interrupted write left in the index (hidden
    /// `.<name>.europenny-tmp`), relative to the data folder.
    pub fn leftovers(&self) -> &[String] {
        &self.leftovers
    }

    /// Entries whose deadlines may be missing or wrong.
    pub fn deadline_risks(&self) -> &[DeadlineRisk] {
        &self.deadline_risks
    }

    /// The entry of `path` (a folder with its trailing `/`).
    pub fn get(&self, path: &str) -> Option<&Entry> {
        self.by_path.get(path).map(|i| &self.entries[*i])
    }

    /// The entries that name `subject` (in `subjects`, a fact or a
    /// deadline), newest first: by `doc_date`, then `indexed`, then path.
    pub fn for_subject(&self, subject: &str) -> Vec<&Entry> {
        let mut out: Vec<&Entry> = self
            .entries
            .iter()
            .filter(|e| e.names_subject(subject))
            .collect();
        out.sort_by(|a, b| (b.doc_date, b.indexed, &a.path).cmp(&(a.doc_date, a.indexed, &b.path)));
        out
    }

    /// The entries below the top-level folder `root`, by path.
    pub fn in_root(&self, root: &str) -> Vec<&Entry> {
        let mut out: Vec<&Entry> = self.entries.iter().filter(|e| e.root() == root).collect();
        out.sort_by(|a, b| a.path.cmp(&b.path));
        out
    }

    /// Every subject any entry names.
    pub fn subjects(&self) -> BTreeSet<&str> {
        self.entries.iter().flat_map(Entry::all_subjects).collect()
    }

    /// The deepest folder entry whose folder holds `path` (a file or folder
    /// path), other than the entry of `path` itself.
    pub fn folder_entry_above(&self, path: &str) -> Option<&Entry> {
        let trimmed = path.strip_suffix('/').unwrap_or(path);
        let mut cut = trimmed;
        while let Some((parent, _)) = cut.rsplit_once('/') {
            if let Some(e) = self.get(&format!("{parent}/")) {
                return Some(e);
            }
            cut = parent;
        }
        None
    }
}

fn walk_index(
    dir: &Path,
    rel: &str,
    depth: usize,
    out: &mut Vec<(String, PathBuf)>,
    notes: &mut Vec<Finding>,
    leftovers: &mut Vec<String>,
) {
    let read = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            notes.push(finding_at(
                rel,
                "",
                Severity::Error,
                format!("cannot read the folder: {e}; its entries are missing"),
            ));
            return;
        }
    };
    let mut items: Vec<(String, PathBuf)> = read
        .filter_map(Result::ok)
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .collect();
    items.sort();
    for (name, path) in items {
        let here = format!("{rel}/{name}");
        if name.starts_with('.') {
            if name.ends_with(TMP_SUFFIX)
                && std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file())
            {
                leftovers.push(here);
            }
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            notes.push(finding_at(
                &here,
                "",
                Severity::Error,
                "cannot read it; skipped".into(),
            ));
            continue;
        };
        if meta.file_type().is_symlink() {
            notes.push(finding_at(
                &here,
                "",
                Severity::Warning,
                "a link inside the index; it is not followed".into(),
            ));
        } else if meta.is_dir() {
            // `here` holds entries of paths that lie in depth + 1 folders.
            if depth + 1 > MAX_INDEX_DEPTH {
                notes.push(finding_at(
                    &here,
                    "",
                    Severity::Warning,
                    format!("nested deeper than {MAX_INDEX_DEPTH} folders; not read"),
                ));
            } else {
                walk_index(&path, &here, depth + 1, out, notes, leftovers);
            }
        } else if meta.is_file() {
            if name.ends_with(".md") {
                out.push((here, path));
            } else {
                notes.push(finding_at(
                    &here,
                    "",
                    Severity::Warning,
                    "not an entry file (only .md files are entries); ignored".into(),
                ));
            }
        }
    }
}

/// The suffix of the temporary file of an interrupted entry write.
pub const TMP_SUFFIX: &str = ".europenny-tmp";

fn rank(s: Severity) -> u8 {
    match s {
        Severity::Info => 0,
        Severity::Warning => 1,
        _ => 2,
    }
}

/// True when `canon_index` is `canon_data/_europenny/index` (names compared
/// without regard to case): the index folder, with links resolved, lies
/// where it should inside the data folder. A pure decision on two paths.
pub fn index_dir_in_place(canon_data: &Path, canon_index: &Path) -> bool {
    in_place(canon_data, canon_index, INDEX_DIR)
}

fn in_place(canon_data: &Path, canon_index: &Path, dir: &str) -> bool {
    let Ok(rest) = canon_index.strip_prefix(canon_data) else {
        return false;
    };
    let names: Vec<String> = rest
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
        .collect();
    names == dir.split('/').collect::<Vec<_>>()
}

/// Why the index folder of `data_dir` may not be read or written, if it may
/// not: `_europenny` or `_europenny/index` is a link (or junction) or not
/// a folder, or the index resolves to a place outside
/// `<data>/_europenny/index`. A missing index is no problem.
///
/// So for the folder of the entries of files outside ([`OUTSIDE_DIR`]).
pub fn index_root_problem(data_dir: &Path) -> Option<String> {
    root_problem(data_dir, INDEX_DIR).or_else(|| root_problem(data_dir, OUTSIDE_DIR))
}

fn root_problem(data_dir: &Path, dir: &str) -> Option<String> {
    let mut cur = data_dir.to_path_buf();
    for seg in dir.split('/') {
        cur.push(seg);
        match std::fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() => {
                return Some(format!(
                    "{} is a link or junction; the index is not read or written through it",
                    cur.display()
                ));
            }
            Ok(m) if !m.is_dir() => {
                return Some(format!("{} is not a folder", cur.display()));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Err(e) => return Some(format!("{}: {e}", cur.display())),
        }
    }
    let canon = (std::fs::canonicalize(data_dir), std::fs::canonicalize(&cur));
    match canon {
        (Ok(d), Ok(i)) if in_place(&d, &i, dir) => None,
        (Ok(_), Ok(i)) => Some(format!(
            "the index folder resolves to {}, outside {}/; it is not read or written",
            i.display(),
            dir
        )),
        (Err(e), _) | (_, Err(e)) => Some(format!("{}: {e}", cur.display())),
    }
}

/// A fingerprint of the index folder's state: every name below it with its
/// size and modification time. Equal fingerprints mean nothing changed, so
/// a loaded [`IndexBase`] can be reused. Reads metadata only.
pub fn index_fingerprint(data_dir: &Path) -> String {
    fn walk(dir: &Path, rel: &str, depth: usize, out: &mut String) {
        let Ok(read) = std::fs::read_dir(dir) else {
            return;
        };
        let mut items: Vec<(String, PathBuf)> = read
            .filter_map(Result::ok)
            .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
            .collect();
        items.sort();
        for (name, path) in items {
            let Ok(m) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            let time = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            out.push_str(&format!("{rel}/{name}\t{}\t{time}\n", m.len()));
            if m.is_dir() && !m.file_type().is_symlink() && depth < MAX_INDEX_DEPTH {
                walk(&path, &format!("{rel}/{name}"), depth + 1, out);
            }
        }
    }
    let mut s = format!("{:?}\n", index_root_problem(data_dir));
    for dir in [INDEX_DIR, OUTSIDE_DIR] {
        let root = dir
            .split('/')
            .fold(data_dir.to_path_buf(), |p, s| p.join(s));
        walk(&root, dir, 0, &mut s);
    }
    crate::hash::sha256_hex(s.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Value;

    const GOOD: &str = "---\npath: auto/CAR-LEDGER.md\nkind: ledger\ntitle: Car ledger\nsummary: Lease payments and mileage of the Muster Kombi.\nsubjects: [lease-4711]\ndoc_date: 2026-11-30\ngenerated_by: test\nfacts:\n  - {key: monthly_rate, value: 512.40, unit: EUR, level: user, where: \"## Rates\"}\n  - {key: odometer, value: 23400, unit: km, level: user}\ndeadlines:\n  - {date: 2026-12-18, what: \"Mileage declaration\"}\n---\nNotes kept by the person.\n";

    fn parse(text: &str, location: Option<&str>) -> ParsedEntry {
        parse_entry(text, location, &Config::default())
    }

    #[test]
    fn own_folders_of_any_europenny_are_told_apart() {
        for yes in [
            "_europenny/journal.jsonl",
            "_europenny/open-items.md",
            "Documents/_europenny/sessions/raw/old.jsonl",
            "a/b/_EUROPENNY/",
            "a/_europenny/OPEN-ITEMS.md",
        ] {
            assert!(in_own_folder(yes), "{yes}");
        }
        for no in [OPEN_ITEMS, "a/_europenny.md", "a/my_europenny/x", "a/b"] {
            assert!(!in_own_folder(no), "{no}");
        }
        let tmp = tempfile::tempdir().unwrap();
        assert!(entries_to_remove(tmp.path()).is_empty());
    }

    #[test]
    fn locations_and_targets_are_inverse() {
        assert_eq!(
            entry_location("auto/CAR-LEDGER.md").as_deref(),
            Some("_europenny/index/auto/CAR-LEDGER.md.md")
        );
        assert_eq!(
            entry_location("research/dump/").as_deref(),
            Some("_europenny/index/research/dump/_folder.md")
        );
        assert_eq!(
            entry_location("_europenny/OPEN-ITEMS.md").as_deref(),
            Some("_europenny/index/_europenny/OPEN-ITEMS.md.md")
        );
        for p in ["auto/CAR-LEDGER.md", "research/dump/", "a/b", "a/b.md.md"] {
            let loc = entry_location(p).unwrap();
            assert_eq!(entry_target(&loc).as_deref(), Some(p), "{p}");
        }
        for bad in [
            "",
            "/",
            "a/../b",
            "./a",
            "a//b",
            "a\\b",
            "a/_folder",
            "a/_FOLDER",
            " a",
            "a:b",
        ] {
            assert_eq!(entry_location(bad), None, "{bad:?}");
        }
        for bad in [
            "_europenny/index/_folder.md",
            "_europenny/index/a.txt",
            "_europenny/other/a.md",
            "_europenny/indexa/b.md",
            "_europenny/index/a/_folder",
        ] {
            assert_eq!(entry_target(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_file_outside_has_its_entry_in_a_folder_of_its_own() {
        let loc = |p: &str| entry_location(p);
        let c = loc("C:/Users/x/Downloads/Police 2026.pdf").unwrap();
        assert!(
            c.starts_with("_europenny/outside/") && c.ends_with(".md"),
            "{c}"
        );
        assert_eq!(c.len(), "_europenny/outside/.md".len() + 24);
        // On a drive the case does not tell two files apart; elsewhere it does.
        assert_eq!(loc("c:/users/X/downloads/police 2026.PDF"), Some(c.clone()));
        assert_ne!(loc("/home/x/a.pdf"), loc("/home/x/A.pdf"));
        assert!(is_outside("C:/a.pdf") && is_outside("/a.pdf"));
        assert!(!is_outside("auto/a.pdf") && !is_outside("a b:c/x.pdf"));
        for bad in [
            "C:/",
            "/",
            "C:x.pdf",
            "C:/a/../b.pdf",
            "C:/a//b.pdf",
            "C:/a/",
            "/a/./b",
            "//host/a.pdf",
            "C:/a:b.pdf",
            "C:\\a.pdf",
            "/a\nb.pdf",
        ] {
            assert_eq!(loc(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn entries_of_files_outside_are_read_only_when_asked_for() {
        let path = "C:/Users/x/Downloads/Police.pdf";
        let text = GOOD.replace(
            "path: auto/CAR-LEDGER.md\n",
            &format!("path: {path}\narea: auto\n"),
        );
        let p = parse(&text, None);
        assert!(p.issues.is_empty(), "{:?}", p.issues);
        let e = p.entry.unwrap();
        assert_eq!((e.root(), e.is_outside()), ("auto", true));
        assert!(!e.withheld(crate::EntryMark::Gone));
        let tmp = tempfile::tempdir().unwrap();
        let loc = entry_location(path).unwrap();
        for (l, t) in [
            (loc.as_str(), text.as_str()),
            ("_europenny/index/auto/CAR-LEDGER.md.md", GOOD),
        ] {
            let abs = tmp.path().join(l);
            std::fs::create_dir_all(abs.parent().unwrap()).unwrap();
            std::fs::write(abs, t).unwrap();
        }
        let paths = |b: IndexBase| {
            b.entries()
                .iter()
                .map(|e| e.path.clone())
                .collect::<Vec<_>>()
        };
        let on = Config::default().with_outside(true);
        assert!(on.outside() && !Config::default().outside());
        let all = IndexBase::load(tmp.path(), &on).unwrap();
        assert!(all.issues().is_empty(), "{:?}", all.issues());
        assert!(all.get(path).is_some());
        assert_eq!(paths(all), ["auto/CAR-LEDGER.md", path]);
        assert_eq!(
            paths(IndexBase::load_outside(tmp.path(), &on).unwrap()),
            [path]
        );
        let off = Config::default();
        assert_eq!(
            paths(IndexBase::load(tmp.path(), &off).unwrap()),
            ["auto/CAR-LEDGER.md"]
        );
        assert!(paths(IndexBase::load_outside(tmp.path(), &off).unwrap()).is_empty());
        // Under a name that is not its own, an entry says so.
        let before = index_fingerprint(tmp.path());
        let moved = tmp.path().join("_europenny/outside/0123.md");
        std::fs::rename(tmp.path().join(&loc), moved).unwrap();
        assert_ne!(index_fingerprint(tmp.path()), before);
        let b = IndexBase::load(tmp.path(), &on).unwrap();
        assert!(
            b.issues()[0].message.contains("does not belong"),
            "{:?}",
            b.issues()
        );
    }

    #[test]
    fn a_file_outside_names_its_area_or_why_it_is_not_worth_keeping() {
        let errors = |text: &str| {
            parse(text, None)
                .issues
                .into_iter()
                .map(|f| f.message)
                .collect::<Vec<_>>()
        };
        let kept = "---\npath: C:/x/a.pdf\nkind: note\ntitle: T\nsummary: S\n---\n";
        let no = kept.replace("kind:", "skip: an advertisement\nkind:");
        assert!(errors(&no).is_empty(), "{:?}", errors(&no));
        assert!(
            errors(kept)[0].contains("needs `area`"),
            "{:?}",
            errors(kept)
        );
        for bad in ["a/b", ".x", "_europenny"] {
            let t = kept.replace("kind:", &format!("area: {bad}\nkind:"));
            assert!(errors(&t)[0].contains("needs `area`"), "{bad}");
        }
        assert!(errors(&kept.replace("kind:", "area: auto\nkind:")).is_empty());
        // Of a file inside the path says it.
        let inside = "---\npath: auto/a.pdf\narea: auto\nkind: note\ntitle: T\nsummary: S\n---\n";
        assert!(errors(inside)[0].contains("area"), "{:?}", errors(inside));
        assert!(!errors("---\npath: auto/a.pdf\nskip: x\n---\n").is_empty());
    }

    #[test]
    fn parses_a_good_entry() {
        let p = parse(GOOD, Some("_europenny/index/auto/CAR-LEDGER.md.md"));
        assert!(p.issues.is_empty(), "{:?}", p.issues);
        let e = p.entry.unwrap();
        assert_eq!(e.path, "auto/CAR-LEDGER.md");
        assert!(!e.is_folder());
        assert_eq!(e.root(), "auto");
        assert_eq!(e.kind, "ledger");
        assert_eq!(e.facts.len(), 2);
        assert_eq!(e.facts[0].subject.as_deref(), Some("lease-4711"));
        assert_eq!(e.facts[0].location.as_deref(), Some("## Rates"));
        assert_eq!(
            e.facts[0].fact.value,
            Value::Number("512.40".parse().unwrap())
        );
        assert_eq!(e.deadlines[0].subject.as_deref(), Some("lease-4711"));
        assert!(e.names_subject("lease-4711"));
        assert_eq!(e.body, "Notes kept by the person.");
        assert_eq!(e.sha256, None);
        let json = serde_json::to_value(&e).unwrap();
        assert_eq!(json["facts"][0]["key"], "monthly_rate");
        assert_eq!(json["facts"][0]["value"], "512.40");
        assert_eq!(json["facts"][0]["where"], "## Rates");
        assert_eq!(json["deadlines"][0]["what"], "Mileage declaration");
    }

    #[test]
    fn stamps_are_read_and_checked() {
        let text = GOOD.replace(
            "generated_by: test\n",
            &format!(
                "sha256: {}\nsize: 1234\nindexed: 2026-12-18T09:30:00Z\n",
                "AB".repeat(32)
            ),
        );
        let e = parse(&text, None).entry.unwrap();
        assert_eq!(e.sha256, Some("ab".repeat(32)));
        assert_eq!(e.size, Some(1234));
        assert_eq!(e.indexed.unwrap().to_rfc3339(), "2026-12-18T09:30:00+00:00");
        assert_eq!(stamp_fields_given(&text), ["sha256", "size", "indexed"]);
        assert!(stamp_fields_given(GOOD).is_empty());
        let bad = GOOD.replace(
            "generated_by: test\n",
            "sha256: xyz\nsize: -1\nindexed: yesterday\n",
        );
        let p = parse(&bad, None);
        let msgs: Vec<&str> = p.issues.iter().map(|f| f.message.as_str()).collect();
        assert_eq!(p.issues.len(), 3, "{msgs:?}");
        assert!(p.issues.iter().all(|f| f.severity == Severity::Error));
    }

    #[test]
    fn errors_and_limits() {
        // Location decides; a different path is an error.
        let p = parse(GOOD, Some("_europenny/index/auto/OTHER.md.md"));
        let e = p.entry.unwrap();
        assert_eq!(e.path, "auto/OTHER.md");
        assert!(p.issues[0].message.contains("does not match"));
        // A draft without a path cannot be placed.
        let p = parse(&GOOD.replace("path: auto/CAR-LEDGER.md\n", ""), None);
        assert!(p.entry.is_none());
        assert!(!p.deadline_risks.is_empty());
        // Missing required fields, a bad path, a long summary.
        let t = "---\npath: ../x.md\nsummary: x\n---\n";
        let msgs: Vec<String> = parse(t, None)
            .issues
            .into_iter()
            .map(|f| f.message)
            .collect();
        assert!(
            msgs.iter().any(|m| m.contains("must be relative")),
            "{msgs:?}"
        );
        assert!(msgs.iter().any(|m| m.contains("`kind`")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("`title`")), "{msgs:?}");
        let long = GOOD.replace(
            "summary: Lease payments and mileage of the Muster Kombi.",
            &format!("summary: {}", "x".repeat(501)),
        );
        assert!(
            parse(&long, None).issues[0]
                .message
                .contains("501 characters")
        );
        // Too many facts and deadlines.
        let mut many = String::from(
            "---\npath: a/b.md\nkind: note\ntitle: t\nsummary: s\nsubjects: [s1]\nfacts:\n",
        );
        for i in 0..61 {
            many.push_str(&format!("  - {{key: k{i}, value: {i}, level: user}}\n"));
        }
        many.push_str("deadlines:\n");
        for i in 1..=31 {
            many.push_str(&format!(
                "  - {{date: 2026-01-{:02}, what: d{i}}}\n",
                i.min(28)
            ));
        }
        many.push_str("---\n");
        let msgs: Vec<String> = parse(&many, None)
            .issues
            .into_iter()
            .map(|f| f.message)
            .collect();
        assert!(
            msgs.iter().any(|m| m.contains("61 facts; at most 60")),
            "{msgs:?}"
        );
        assert!(
            msgs.iter().any(|m| m.contains("31 deadlines; at most 30")),
            "{msgs:?}"
        );
        // Over 16 KB.
        let big = format!("{GOOD}{}", "x".repeat(MAX_ENTRY_BYTES));
        assert!(parse(&big, None).issues[0].message.contains("16 KB"));
        // skip with facts.
        let skip = GOOD.replace("generated_by: test\n", "skip: duplicate of the PDF\n");
        let msgs: Vec<String> = parse(&skip, None)
            .issues
            .into_iter()
            .map(|f| f.message)
            .collect();
        assert!(msgs.iter().any(|m| m.contains("`skip`")), "{msgs:?}");
    }

    #[test]
    fn subjects_of_facts_and_duplicates() {
        let t = "---\npath: notes/x.md\nkind: note\ntitle: t\nsummary: s\nsubjects: [a, b]\nfacts:\n  - {key: k, value: 1, level: user}\n  - {key: k, value: 1, level: user, subject: a}\n  - {key: k, value: 2, level: user, subject: b}\n  - {key: k, value: 3, level: user, subject: b}\n  - {key: j, value: 1, level: user, subject: Bad Subject}\ndeadlines:\n  - {date: 2026-01-01, what: w}\n  - {date: 2026-01-02, what: w, subject: c}\n---\n";
        let p = parse(t, None);
        let e = p.entry.unwrap();
        let msgs: Vec<&str> = p.issues.iter().map(|f| f.message.as_str()).collect();
        assert!(
            msgs.iter().any(|m| m.contains("needs a `subject`")),
            "{msgs:?}"
        );
        assert!(msgs.iter().any(|m| m.contains("duplicate key")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("Bad Subject")), "{msgs:?}");
        assert_eq!(e.facts.len(), 4);
        assert_eq!(e.facts[0].subject, None);
        assert_eq!(e.deadlines[0].subject, None);
        assert_eq!(e.deadlines[1].subject.as_deref(), Some("c"));
        let all: Vec<&str> = e.all_subjects().into_iter().collect();
        assert_eq!(all, ["a", "b", "c"]);
    }

    #[test]
    fn vocabulary_notes() {
        let base = FactBase::from_sheets(Vec::new(), Vec::new());
        let t = "---\npath: auto/x.md\nkind: scribble\ntitle: t\nsummary: s\nsubjects: [lease-1]\nfacts:\n  - {key: monthly_rate, value: 512.40, level: user}\n  - {key: frobnication, value: 1, level: user}\n---\n";
        let e = parse(t, None).entry.unwrap();
        let notes = entry_vocab_findings(&e, &base);
        let kinds: Vec<FindingKind> = notes.iter().map(|f| f.kind).collect();
        assert!(kinds.contains(&FindingKind::TypeName), "{notes:?}");
        assert!(kinds.contains(&FindingKind::KindMismatch), "{notes:?}");
        assert!(kinds.contains(&FindingKind::UnknownKey), "{notes:?}");
        assert!(notes.iter().all(|f| f.severity != Severity::Error));
    }

    #[test]
    fn loads_an_index_folder_and_answers_by_subject_path_and_root() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let idx = root.join("_europenny").join("index");
        std::fs::create_dir_all(idx.join("auto")).unwrap();
        std::fs::create_dir_all(idx.join("research").join("dump")).unwrap();
        std::fs::write(idx.join("auto").join("CAR-LEDGER.md.md"), GOOD).unwrap();
        std::fs::write(
            idx.join("research").join("dump").join("_folder.md"),
            "---\npath: research/dump/\nkind: research\ntitle: Dump\nsummary: Pages.\nsubjects: lease-4711\n---\n",
        )
        .unwrap();
        std::fs::write(idx.join("auto").join("broken.md.md"), "---\npath: [\n---\n").unwrap();
        std::fs::write(idx.join("auto").join("notes.txt"), "x").unwrap();
        std::fs::write(idx.join("auto").join(".x.md.europenny-tmp"), "x").unwrap();
        let base = IndexBase::load(root, &Config::default()).unwrap();
        assert_eq!(base.entries().len(), 2);
        assert_eq!(base.files().len(), 3);
        assert!(
            base.files()
                .iter()
                .any(|f| f.path == "auto/broken.md" && !f.loaded)
        );
        assert!(base.get("auto/CAR-LEDGER.md").is_some());
        assert!(base.get("research/dump/").unwrap().is_folder());
        assert_eq!(base.for_subject("lease-4711").len(), 2);
        assert_eq!(base.for_subject("lease-4711")[0].path, "auto/CAR-LEDGER.md");
        assert_eq!(base.in_root("research").len(), 1);
        assert_eq!(
            base.subjects().into_iter().collect::<Vec<_>>(),
            ["lease-4711"]
        );
        assert_eq!(
            base.folder_entry_above("research/dump/a/b.pdf")
                .unwrap()
                .path,
            "research/dump/"
        );
        assert!(base.folder_entry_above("research/dump/").is_none());
        assert!(base.folder_entry_above("auto/x.md").is_none());
        // The broken entry and the stray text file are findings; the hidden
        // temporary file is skipped.
        assert_eq!(base.issues().len(), 2, "{:?}", base.issues());
        assert_eq!(base.leftovers().len(), 1);
        assert!(
            base.deadline_risks()
                .iter()
                .any(|r| r.sheet == "auto/broken.md")
        );
        // An empty data folder has an empty index; a missing one is an error.
        let empty = tempfile::tempdir().unwrap();
        assert!(
            IndexBase::load(empty.path(), &Config::default())
                .unwrap()
                .entries()
                .is_empty()
        );
        assert!(IndexBase::load(&empty.path().join("missing"), &Config::default()).is_err());
        // Built from entries.
        let e = base.get("auto/CAR-LEDGER.md").unwrap().clone();
        let b2 = IndexBase::from_entries(vec![e.clone(), e]);
        assert_eq!(b2.entries().len(), 1);
        assert_eq!(b2.issues().len(), 1);
    }

    /// A folder link `link` to `target` inside a test's temporary folder: a
    /// junction on Windows, a symlink elsewhere. False where none can be made.
    fn dir_link(link: &Path, target: &Path) -> bool {
        #[cfg(windows)]
        {
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link.to_string_lossy().replace('/', "\\"))
                .arg(target.to_string_lossy().replace('/', "\\"))
                .output()
                .is_ok_and(|o| o.status.success())
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = (link, target);
            false
        }
    }

    #[test]
    fn names_ending_in_folder_are_files() {
        for p in [
            "auto/a_folder",
            "a_folder",
            "x/my_folder.md",
            "x/_folder.md",
        ] {
            let loc = entry_location(p).unwrap();
            assert_eq!(entry_target(&loc).as_deref(), Some(p), "{p}");
        }
        assert_eq!(
            entry_target("_europenny/index/auto/a_folder.md").as_deref(),
            Some("auto/a_folder")
        );
        assert_eq!(entry_target("_europenny/index/_folder.md"), None);
    }

    #[test]
    fn case_only_path_difference_is_a_warning_and_summary_has_no_tabs() {
        let p = parse(GOOD, Some("_europenny/index/Auto/CAR-LEDGER.md.md"));
        assert_eq!(p.entry.unwrap().path, "Auto/CAR-LEDGER.md");
        assert_eq!(p.issues.len(), 1, "{:?}", p.issues);
        assert_eq!(p.issues[0].severity, Severity::Warning);
        let tab = GOOD.replace("of the Muster Kombi.", "of the\\tMuster Kombi.");
        let tab = tab.replace("summary: Lease", "summary: \"Lease");
        let tab = tab.replace("Kombi.\n", "Kombi.\"\n");
        let p = parse(&tab, None);
        assert!(
            p.issues.iter().any(|f| f.message.contains("`summary`")),
            "{:?}",
            p.issues
        );
        let wrapped = GOOD.replace(
            "summary: Lease payments and mileage of the Muster Kombi.",
            "summary: |\n  Lease payments\n  and mileage.",
        );
        assert!(parse(&wrapped, None).issues.is_empty());
        let stamped = GOOD.replace("generated_by: test\n", "modified: 2026-12-01T10:00:00Z\n");
        let e = parse(&stamped, None).entry.unwrap();
        assert_eq!(
            e.modified.unwrap().to_rfc3339(),
            "2026-12-01T10:00:00+00:00"
        );
        assert_eq!(stamp_fields_given(&stamped), ["modified"]);
        let bad = GOOD.replace("generated_by: test\n", "modified: soon\n");
        assert_eq!(parse(&bad, None).issues.len(), 1);
    }

    #[test]
    fn index_place_is_a_pure_decision() {
        let d = Path::new("/data");
        assert!(index_dir_in_place(d, Path::new("/data/_europenny/index")));
        assert!(index_dir_in_place(d, Path::new("/data/_Europenny/Index")));
        for bad in [
            "/data/_europenny",
            "/data/_europenny/index/x",
            "/data/other/index",
            "/elsewhere/_europenny/index",
            "/data2/_europenny/index",
        ] {
            assert!(!index_dir_in_place(d, Path::new(bad)), "{bad}");
        }
    }

    /// The index, or `_europenny`, as a link: nothing is read through it.
    #[test]
    fn a_linked_index_is_not_read() {
        let tmp = tempfile::tempdir().unwrap();
        let elsewhere = tmp.path().join("elsewhere");
        std::fs::create_dir_all(elsewhere.join("index").join("notes")).unwrap();
        std::fs::write(elsewhere.join("index").join("notes").join("x.md.md"), GOOD).unwrap();
        for linked in ["_europenny", "index"] {
            let data = tmp.path().join(format!("data-{linked}"));
            let (link, target) = if linked == "_europenny" {
                std::fs::create_dir_all(&data).unwrap();
                (data.join("_europenny"), elsewhere.clone())
            } else {
                std::fs::create_dir_all(data.join("_europenny")).unwrap();
                (
                    data.join("_europenny").join("index"),
                    elsewhere.join("index"),
                )
            };
            if !dir_link(&link, &target) {
                continue;
            }
            assert!(index_root_problem(&data).unwrap().contains("link"));
            let base = IndexBase::load(&data, &Config::default()).unwrap();
            assert!(base.entries().is_empty() && base.files().is_empty());
            assert_eq!(base.issues().len(), 1);
            assert_eq!(base.issues()[0].severity, Severity::Error);
        }
        // A plain index has no problem; a missing one neither.
        let plain = tmp.path().join("plain");
        std::fs::create_dir_all(plain.join("_europenny").join("index")).unwrap();
        assert_eq!(index_root_problem(&plain), None);
        assert_eq!(index_root_problem(tmp.path()), None);
        // A file where the index belongs.
        let file = tmp.path().join("file");
        std::fs::create_dir_all(file.join("_europenny")).unwrap();
        std::fs::write(file.join("_europenny").join("index"), "x").unwrap();
        assert!(index_root_problem(&file).unwrap().contains("not a folder"));
    }

    #[test]
    fn issue_flags_leftovers_and_fingerprint() {
        let tmp = tempfile::tempdir().unwrap();
        let idx = tmp.path().join("_europenny").join("index").join("auto");
        std::fs::create_dir_all(&idx).unwrap();
        let fp0 = index_fingerprint(tmp.path());
        std::fs::write(idx.join("CAR-LEDGER.md.md"), GOOD).unwrap();
        std::fs::write(
            idx.join("x.md.md"),
            GOOD.replace("path: auto/CAR-LEDGER.md", "path: auto/x.md")
                .replace("kind: ledger\n", ""),
        )
        .unwrap();
        std::fs::write(idx.join(".x.md.md.europenny-tmp"), "partial").unwrap();
        let fp1 = index_fingerprint(tmp.path());
        assert_ne!(fp0, fp1);
        assert_eq!(fp1, index_fingerprint(tmp.path()));
        let base = IndexBase::load(tmp.path(), &Config::default()).unwrap();
        assert_eq!(base.get("auto/CAR-LEDGER.md").unwrap().issue, None);
        assert_eq!(base.get("auto/x.md").unwrap().issue, Some(Severity::Error));
        assert_eq!(
            base.leftovers(),
            ["_europenny/index/auto/.x.md.md.europenny-tmp"]
        );
        std::fs::remove_file(idx.join("x.md.md")).unwrap();
        assert_ne!(index_fingerprint(tmp.path()), fp1);
    }
}
