//! The `files` tool: what the index holds, read only.
//!
//! Without a filter it gives the roots with their entry counts. With
//! `folder` (a root or any folder below), `subject`, `kind` or `query` it
//! lists the matching entries, one line each: `path | kind | title | date |
//! state`, sorted by path, `limit` at a time from `offset`, with an honest
//! `... N more; next offset K` line. With `path` it gives one whole entry.
//!
//! The state of a listed entry compares it with its file: `current`,
//! `stale` (the file changed since the entry was written), `gone` (the file
//! is not there), `out of scope` or `unchecked (<reason>)` (it could not be
//! compared: behind a link, unreadable, the index settings cannot be read).
//! Every entry shown is checked against its file; nothing is written. When
//! the index could not be read, every answer starts with `index: not read:
//! <reason>` and lists nothing, so an unreadable index never looks empty.
//! See docs/INDEX.md, "Reading".

use std::collections::BTreeMap;
use std::fmt::Write as _;

use europenny_facts::{Entry, EntryMark};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::context::Ctx;
use crate::index::{IndexView, index_view};
use crate::text::{fold, one_line, short};
use crate::tools::{Format, ToolDef, format_of, schema, to_json};

/// Entries listed by default.
pub(crate) const DEFAULT_FILES_LIMIT: usize = 30;
/// Most entries listed in one call.
pub(crate) const MAX_FILES_LIMIT: usize = 200;
/// Longest title in a list line.
const TITLE_CHARS: usize = 60;
/// Longest body shown with `path`.
const BODY_CHARS: usize = 2000;

pub(crate) fn definition() -> ToolDef {
    ToolDef {
        name: "files",
        description: "What the index holds about the person's files (ledgers, notes, drafts, research folders): without arguments the roots with their entry counts; with folder, subject, kind or query the matching entries, one line each (path, kind, title, date, state: current, stale, gone, unchecked); with path one whole entry with its facts and deadlines. Entries are written by a session, not checked: open the file for the full text.",
        input_schema: schema(
            json!({
                "folder": {"type": "string", "maxLength": 256, "description": "Only entries in this folder: a top-level folder (with the files elsewhere that belong to it) or any folder below it."},
                "subject": {"type": "string", "maxLength": 256, "description": "Only entries that name this subject."},
                "kind": {"type": "string", "maxLength": 64, "description": "Only entries of this kind (ledger, note, draft, letter, research, ...)."},
                "query": {"type": "string", "maxLength": 256, "description": "Only entries whose path, title, summary, subjects or facts hold every word."},
                "path": {"type": "string", "maxLength": 1024, "description": "One entry in full, by the path of its file (a folder ends with /; a file outside the data folder has its whole path)."},
                "limit": {"type": "integer", "minimum": 1, "maximum": MAX_FILES_LIMIT, "description": "Most entries listed; default 30."},
                "offset": {"type": "integer", "minimum": 0, "description": "Entries to skip, for the next page."},
            }),
            &[],
        ),
        read_only: true,
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FilesArgs {
    folder: Option<String>,
    subject: Option<String>,
    kind: Option<String>,
    query: Option<String>,
    path: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
    format: Option<String>,
}

/// One listed entry.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct FileLine {
    pub path: String,
    pub kind: String,
    pub title: String,
    pub doc_date: Option<String>,
    pub state: EntryMark,
    pub subjects: Vec<String>,
}

/// The filters of one call, normalised: trimmed, lowercased, folded.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Filter {
    folder: Option<String>,
    subject: Option<String>,
    kind: Option<String>,
    words: Vec<String>,
}

impl Filter {
    fn new(a: &FilesArgs) -> Filter {
        let norm = |s: &Option<String>| {
            s.as_deref()
                .map(|x| x.trim().to_lowercase())
                .filter(|x| !x.is_empty())
        };
        Filter {
            folder: norm(&a.folder).map(|f| f.replace('\\', "/").trim_matches('/').to_string()),
            subject: norm(&a.subject),
            kind: norm(&a.kind),
            words: a
                .query
                .as_deref()
                .map(crate::search::query_words)
                .unwrap_or_default(),
        }
    }

    fn is_empty(&self) -> bool {
        self.folder.is_none()
            && self.subject.is_none()
            && self.kind.is_none()
            && self.words.is_empty()
    }

    /// Whether `e` passes every filter given. A pure decision on the entry.
    pub(crate) fn admits(&self, e: &Entry) -> bool {
        let path = e.path.to_lowercase();
        let below = |f: &str| {
            let path = path.trim_start_matches('/');
            path.trim_end_matches('/') == f || path.starts_with(&format!("{f}/"))
        };
        let in_folder = self.folder.as_deref().is_none_or(|f| {
            f.is_empty() || below(f) || e.is_outside() && e.root().to_lowercase() == f
        });
        let subject = self
            .subject
            .as_deref()
            .is_none_or(|s| e.all_subjects().into_iter().any(|x| x.to_lowercase() == s));
        let kind = self.kind.as_deref().is_none_or(|k| e.kind == k);
        in_folder && subject && kind && self.matches_words(e)
    }

    fn matches_words(&self, e: &Entry) -> bool {
        if self.words.is_empty() {
            return true;
        }
        let mut hay = format!("{} {} {} {}", e.path, e.title, e.kind, e.summary);
        for s in e.all_subjects() {
            let _ = write!(hay, " {s}");
        }
        for f in &e.facts {
            let _ = write!(
                hay,
                " {} {} {}",
                f.fact.key,
                f.fact.value,
                f.fact.unit.as_deref().unwrap_or_default()
            );
        }
        for d in &e.deadlines {
            let _ = write!(hay, " {} {}", d.deadline.date, d.deadline.what);
        }
        let hay = fold(&hay);
        self.words.iter().all(|w| hay.contains(w.as_str()))
    }
}

pub(crate) fn files(ctx: &Ctx<'_>, a: FilesArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    let limit = a.limit.unwrap_or(DEFAULT_FILES_LIMIT);
    if !(1..=MAX_FILES_LIMIT).contains(&limit) {
        return Err(format!("limit must be 1 to {MAX_FILES_LIMIT}, got {limit}"));
    }
    let offset = a.offset.unwrap_or(0);
    let view = index_view(ctx);
    let out = listing(&view, &a, format, limit, offset)?;
    Ok(with_notes(&view, out, format))
}

/// The index notes ahead of a text answer; in JSON an `index_notes` field.
fn with_notes(view: &IndexView, out: String, format: Format) -> String {
    if view.notes.is_empty() {
        return out;
    }
    if format == Format::Json {
        return match serde_json::from_str::<serde_json::Value>(&out) {
            Ok(serde_json::Value::Object(mut m)) => {
                m.insert("index_notes".into(), json!(view.notes));
                to_json(&m).unwrap_or(out)
            }
            _ => out,
        };
    }
    format!("{}\n{out}", view.notes.join("\n"))
}

fn listing(
    view: &IndexView,
    a: &FilesArgs,
    format: Format,
    limit: usize,
    offset: usize,
) -> Result<String, String> {
    let idx = &view.index;
    let mark = |e: &Entry| view.mark(e);
    if let Some(p) = a.path.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
        return one_entry(idx, p, &mark, format);
    }
    let filter = Filter::new(a);
    if filter.is_empty() {
        return roots(idx, &mark, format);
    }
    let mut matched: Vec<&Entry> = idx.entries().iter().filter(|e| filter.admits(e)).collect();
    matched.sort_by(|x, y| x.path.cmp(&y.path));
    let total = matched.len();
    let shown: Vec<FileLine> = matched
        .iter()
        .skip(offset)
        .take(limit)
        .map(|e| FileLine {
            path: e.path.clone(),
            kind: e.kind.clone(),
            title: e.title.clone(),
            doc_date: e.doc_date.map(|d| d.to_string()),
            state: mark(e),
            subjects: e.all_subjects().into_iter().map(str::to_string).collect(),
        })
        .collect();
    let next = offset + shown.len();
    let more = total.saturating_sub(next);
    if format == Format::Json {
        return to_json(&json!({
            "total": total,
            "offset": offset,
            "entries": shown,
            "more": more,
            "next_offset": (more > 0).then_some(next),
        }));
    }
    let mut s = String::new();
    if total == 0 {
        let _ = writeln!(
            s,
            "no index entry matches; call files without arguments for the roots, or index_todo for what is not indexed yet"
        );
        return Ok(s);
    }
    let range = if shown.is_empty() {
        format!("none from offset {offset}")
    } else {
        format!("{} to {}", offset + 1, next)
    };
    let _ = writeln!(
        s,
        "{total} index entries match, showing {range} (path | kind | title | date | state):"
    );
    for l in &shown {
        let _ = writeln!(s, "{}", render_line(l));
    }
    if more > 0 {
        let _ = writeln!(s, "... {more} more; next offset {next}");
    }
    Ok(s)
}

/// `path | kind | title | date | state`.
pub(crate) fn render_line(l: &FileLine) -> String {
    one_line(&format!(
        "{} | {} | {} | {} | {}",
        l.path,
        l.kind,
        short(&l.title, TITLE_CHARS),
        l.doc_date.as_deref().unwrap_or("no date"),
        match l.state {
            EntryMark::Current => "current",
            m => m.as_str(),
        }
    ))
}

/// Per root: entries, and how many are stale, gone or unchecked.
#[derive(Debug, Default, Clone, PartialEq, Serialize)]
struct RootCount {
    entries: usize,
    stale: usize,
    gone: usize,
    unchecked: usize,
}

fn roots(
    idx: &europenny_facts::IndexBase,
    mark: &dyn Fn(&Entry) -> EntryMark,
    format: Format,
) -> Result<String, String> {
    let mut by_root: BTreeMap<String, RootCount> = BTreeMap::new();
    for e in idx.entries() {
        let c = by_root.entry(e.root().to_string()).or_default();
        c.entries += 1;
        match mark(e) {
            EntryMark::Gone => c.gone += 1,
            EntryMark::Stale => c.stale += 1,
            EntryMark::Unchecked(_) => c.unchecked += 1,
            _ => {}
        }
    }
    let total = idx.entries().len();
    if format == Format::Json {
        return to_json(&json!({"total": total, "roots": by_root, "issues": idx.issues().len()}));
    }
    let mut s = format!(
        "{total} index entries in {} roots; give folder, subject, kind or query to list them, path for one",
        by_root.len()
    );
    s.push('\n');
    for (root, c) in &by_root {
        let mut extra = Vec::new();
        if c.stale > 0 {
            extra.push(format!("{} stale", c.stale));
        }
        if c.gone > 0 {
            extra.push(format!("{} gone", c.gone));
        }
        if c.unchecked > 0 {
            extra.push(format!("{} unchecked", c.unchecked));
        }
        let extra = if extra.is_empty() {
            String::new()
        } else {
            format!(" ({})", extra.join(", "))
        };
        // A file outside the data folder that is not worth keeping has none.
        let root = if root.is_empty() { "(no area)" } else { root };
        let _ = writeln!(s, "  {root}: {}{extra}", c.entries);
    }
    if !idx.issues().is_empty() {
        let _ = writeln!(
            s,
            "{} problems while loading the index; see index_todo",
            idx.issues().len()
        );
    }
    Ok(s)
}

fn one_entry(
    idx: &europenny_facts::IndexBase,
    path: &str,
    mark: &dyn Fn(&Entry) -> EntryMark,
    format: Format,
) -> Result<String, String> {
    let path = path.replace('\\', "/");
    let e = idx
        .get(&path)
        .or_else(|| {
            idx.entries()
                .iter()
                .find(|e| e.path.to_lowercase() == path.to_lowercase())
        })
        .ok_or_else(|| {
            format!(
                "no index entry for {path:?}; call files with query or folder to find it, or index_todo for files not indexed yet"
            )
        })?;
    let m = mark(e);
    if format == Format::Json {
        return to_json(
            &json!({"entry": e, "state": m, "coverage": e.coverage().describe(), "body": e.body}),
        );
    }
    let mut s = String::new();
    let state = match m {
        EntryMark::Current => "current".to_string(),
        EntryMark::Stale => "stale: the file changed since the entry was written".to_string(),
        EntryMark::Gone if e.is_outside() => {
            "gone: the file was deleted or moved; the entry holds what was read".to_string()
        }
        EntryMark::Gone => "gone: the file is not there".to_string(),
        other => other.as_str().to_string(),
    };
    let _ = writeln!(s, "{} ({}): {}", e.path, e.kind, one_line(&e.title));
    let _ = writeln!(
        s,
        "state: {state}; indexed {}; read by a session, not checked",
        e.indexed
            .map(|t| t.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "never".to_string())
    );
    if let Some(r) = &e.entry_revision {
        let _ = writeln!(
            s,
            "entry_revision: {r} (a draft that updates the entry gives it)"
        );
    }
    // How much of the file the entry rests on (principle 5).
    let _ = writeln!(s, "read: {}", one_line(&e.coverage().describe()));
    if let Some(d) = e.doc_date {
        let _ = writeln!(s, "date: {d}");
    }
    if let Some(sheet) = &e.filed_as {
        let _ = writeln!(
            s,
            "filed as sheet {sheet}: what the sheet gives is read from there, the entry shows what is left"
        );
    }
    let subjects: Vec<&str> = e.all_subjects().into_iter().collect();
    if !subjects.is_empty() {
        let _ = writeln!(s, "subjects: {}", subjects.join(", "));
    }
    if let Some(why) = &e.skip {
        let _ = writeln!(s, "skip: {}", one_line(why));
    }
    let _ = writeln!(s, "summary: {}", one_line(&e.summary));
    if !e.facts.is_empty() {
        let _ = writeln!(s, "facts:");
        for f in &e.facts {
            let unit = f
                .fact
                .unit
                .as_deref()
                .map(|u| format!(" {u}"))
                .unwrap_or_default();
            let level = crate::card::level_note_tag(f.fact.level, f.fact.note.as_deref());
            let at = f
                .location
                .as_deref()
                .map(|w| format!(" (where: {})", short(w, 60)))
                .unwrap_or_default();
            let subject = match (&f.subject, subjects.len()) {
                (Some(x), n) if n > 1 => format!(" [{x}]"),
                _ => String::new(),
            };
            let _ = writeln!(
                s,
                "  {}",
                one_line(&format!(
                    "{} = {}{unit}{level}{at}{subject}",
                    f.fact.key, f.fact.value
                ))
            );
        }
    }
    if !e.deadlines.is_empty() {
        let _ = writeln!(s, "deadlines:");
        for d in &e.deadlines {
            let action = d
                .deadline
                .action
                .as_deref()
                .map(|a| format!(" - {a}"))
                .unwrap_or_default();
            let done = if d.deadline.done { " [done]" } else { "" };
            let subject = match (&d.subject, subjects.len()) {
                (Some(x), n) if n > 1 => format!(" [{x}]"),
                _ => String::new(),
            };
            let _ = writeln!(
                s,
                "  {}",
                one_line(&format!(
                    "{} {}{action}{done}{subject}",
                    d.deadline.date, d.deadline.what
                ))
            );
        }
    }
    if !e.body.trim().is_empty() {
        let _ = writeln!(s, "notes: {}", short(&one_line(&e.body), BODY_CHARS));
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: serde_json::Value) -> FilesArgs {
        serde_json::from_value(v).unwrap()
    }

    fn entry(path: &str, kind: &str, subjects: &[&str], title: &str) -> Entry {
        let text = format!(
            "---\npath: {path}\nkind: {kind}\ntitle: {title}\nsummary: Synthetic summary.\nsubjects: [{}]\n---\n",
            subjects.join(", ")
        );
        let parsed = europenny_facts::parse_entry(&text, None, &europenny_facts::Config::default());
        parsed
            .entry
            .unwrap_or_else(|| panic!("{:?}", parsed.issues))
    }

    #[test]
    fn filters_decide_on_the_entry_alone() {
        let e = entry(
            "auto/recherche/",
            "research",
            &["lease-4711"],
            "Leasing offers",
        );
        let ledger = entry(
            "auto/CAR-LEDGER.md",
            "ledger",
            &["lease-4711"],
            "Car ledger",
        );
        let f = Filter::new(&args(json!({"folder": "Auto"})));
        assert!(f.admits(&e) && f.admits(&ledger));
        let f = Filter::new(&args(json!({"folder": "auto/recherche/"})));
        assert!(f.admits(&e) && !f.admits(&ledger));
        // A folder name that only starts the same is not the folder.
        let f = Filter::new(&args(json!({"folder": "aut"})));
        assert!(!f.admits(&e));
        let f = Filter::new(&args(json!({"subject": "LEASE-4711", "kind": "ledger"})));
        assert!(!f.admits(&e) && f.admits(&ledger));
        let f = Filter::new(&args(json!({"query": "car LEDGER"})));
        assert!(f.admits(&ledger) && !f.admits(&e));
        assert!(Filter::new(&args(json!({"query": "  "}))).is_empty());
    }

    #[test]
    fn a_line_names_path_kind_title_date_and_state() {
        let l = FileLine {
            path: "auto/CAR-LEDGER.md".into(),
            kind: "ledger".into(),
            title: "Car ledger".into(),
            doc_date: None,
            state: EntryMark::Stale,
            subjects: vec![],
        };
        assert_eq!(
            render_line(&l),
            "auto/CAR-LEDGER.md | ledger | Car ledger | no date | stale"
        );
    }
}
