//! The index tools: index_guide, index_todo, index_stat, index_check and
//! index_write.
//!
//! The work is done by `europenny_intake`; this module parses the
//! arguments, applies the unattended profile's limit on index writes and
//! renders text or JSON. See docs/INDEX.md.

use std::cell::OnceCell;
use std::fmt::Write as _;
use std::sync::Arc;

use chrono::NaiveDate;
use europenny_facts::{
    Entry, EntryMark, IndexBase, IndexDue, Severity, Unchecked, index_root_problem,
};
use europenny_intake::{
    DEFAULT_TODO_LIMIT, EntryChecker, EntryState, HadSince, INDEX_GUIDE, IndexTodo, IntakeError,
    TodoOptions, check_entry_seen, coverage_fingerprint, index_stat, index_todo, write_entry_seen,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::context::{Ctx, Facts, INDEX_RUN_LIMIT, ToolProfile};
use crate::intake::MAX_DRAFT_CHARS;
use crate::text::{one_line, short, timing};
use crate::tools::{Format, ToolDef, format_of, schema, to_json};

/// Most files `index_todo` lists.
const MAX_TODO_LIMIT: usize = 200;

/// The index as one call reads it: the entries, the checker that compares
/// them with their files, and what could not be read. Every reading tool
/// shows `notes` whenever there are any, so an index that did not load
/// never looks like an empty one.
pub(crate) struct IndexView {
    /// The entries; empty when the index could not be read.
    pub index: Arc<IndexBase>,
    /// `None` when the index settings cannot be read: then no entry is
    /// compared with its file, and each is `unchecked`.
    pub checker: Option<EntryChecker>,
    /// `index: not read: <reason>`, `index: N entries could not be read`,
    /// `index: files not compared with their entries: <reason>`; and that
    /// the person's statements could not be read.
    pub notes: Vec<String>,
    /// True when the index itself could not be read.
    pub not_read: bool,
    /// The sheets this view was compared with.
    pub facts: Result<Arc<Facts>, String>,
    coverage: OnceCell<Result<Arc<IndexTodo>, String>>,
}

impl IndexView {
    /// How `e` compares with its file. Reads only.
    pub(crate) fn mark(&self, e: &Entry) -> EntryMark {
        entry_mark(self.checker.as_ref(), &self.index, e)
    }

    /// [`coverage_report`], asked once per call.
    pub(crate) fn coverage(&self, ctx: &Ctx<'_>) -> Result<&IndexTodo, &str> {
        let c = self.coverage.get_or_init(|| coverage_report(ctx));
        c.as_deref().map_err(String::as_str)
    }
}

/// The note on decision records that could not be read, on a line of its own.
pub(crate) const STATEMENTS_NOT_READ: &str = "statements: _europenny/decisions.md could not be read, so a deadline the person said is settled shows as open";

/// Read the index for one call; never fails, says what it could not read.
pub(crate) fn index_view(ctx: &Ctx<'_>) -> IndexView {
    let mut notes = Vec::new();
    let mut not_read = false;
    let facts = ctx.facts();
    let index = match ctx.index() {
        Ok(i) => i,
        Err(e) => {
            not_read = true;
            notes.push(format!(
                "index: not read: {}",
                short(e.trim_start_matches("cannot read the index: "), 200)
            ));
            Arc::new(IndexBase::default())
        }
    };
    if let Some(why) = index_root_problem(&ctx.settings.data_dir) {
        not_read = true;
        notes.push(format!("index: not read: {}", short(&why, 200)));
    } else {
        let failed = index
            .issues()
            .iter()
            .filter(|f| f.severity == Severity::Error)
            .count();
        if failed > 0 {
            notes.push(format!(
                "index: {failed} index problems (entries that could not be read or are invalid); see index_todo"
            ));
        }
    }
    let checker = if not_read {
        None
    } else {
        let cfg = ctx.settings.intake();
        let made = match &facts {
            Ok(fb) => EntryChecker::with_base(&cfg, fb),
            Err(_) => EntryChecker::new(&cfg),
        };
        match made {
            Ok(c) => Some(c),
            Err(e) => {
                notes.push(format!(
                    "index: files not compared with their entries: {}",
                    short(&e.to_string(), 200)
                ));
                None
            }
        }
    };
    // An entry whose file has been filed gives way to its sheet, and what is
    // settled is closed here too.
    let index = match &facts {
        Ok(fb) => index.with_filed(fb).with_closed(fb.closed()),
        Err(_) => index,
    };
    if europenny_sessions::settled_deadlines(&ctx.settings.data_dir).is_err() {
        notes.push(STATEMENTS_NOT_READ.to_string());
    }
    IndexView {
        index,
        checker,
        notes,
        not_read,
        facts,
        coverage: OnceCell::new(),
    }
}

/// How `entry` compares with its file, for a card or a list. Reads only.
/// Without a checker (the index settings cannot be read) nothing is
/// compared: `unchecked`, never `stale`.
pub(crate) fn entry_mark(
    checker: Option<&EntryChecker>,
    index: &IndexBase,
    e: &Entry,
) -> EntryMark {
    let Some(c) = checker else {
        return EntryMark::Unchecked(Unchecked::NoSettings);
    };
    match c.state(index, e) {
        EntryState::Unchanged => EntryMark::Current,
        EntryState::Changed => EntryMark::Stale,
        EntryState::Gone => EntryMark::Gone,
        EntryState::OutOfScope => EntryMark::OutOfScope,
        EntryState::Unchecked(why) => EntryMark::Unchecked(why),
        _ => EntryMark::Unchecked(Unchecked::Unreadable),
    }
}

/// The coverage of the data folder without writing or reading any file:
/// `index todo` in report-only mode (no stamp refreshed, no lock, no run
/// log line, no file hashed), kept for the server run while
/// `coverage_fingerprint` (names, sizes and times only) stays the same.
pub(crate) fn coverage_report(ctx: &Ctx<'_>) -> Result<Arc<IndexTodo>, String> {
    let cfg = ctx.settings.intake();
    let key = coverage_fingerprint(&cfg).map_err(|e| e.to_string())?;
    ctx.run.coverage(&key, || {
        index_todo(
            &cfg,
            &TodoOptions {
                limit: 1,
                report_only: true,
                ..TodoOptions::default()
            },
        )
        .map_err(|e| e.to_string())
    })
}

/// What the tool cannot vouch for, the one list every answer uses
/// (`search`, `deadlines`, the subject card, `overview`, the digest): what
/// of the index could not be read, a coverage walk that failed, files not
/// indexed yet, entries stale or whose file is gone, and files the walk
/// could not observe. Any of them keeps an empty answer from being `not
/// found` ([`crate::answer::empty_answer`]). Empty when everything was
/// looked at. With `area` (a root, as named in the data folder), the
/// counts of that area only.
pub(crate) fn not_looked_at(ctx: &Ctx<'_>, view: &IndexView, area: Option<&str>) -> Vec<String> {
    let mut parts: Vec<String> = view
        .notes
        .iter()
        .filter(|n| *n != STATEMENTS_NOT_READ)
        .map(|n| short(n, 160))
        .collect();
    if view.not_read {
        return parts;
    }
    let in_area = |p: &str| area.is_none_or(|a| p.split('/').next() == Some(a));
    match view.coverage(ctx) {
        Ok(todo) => {
            let mut t = todo.total;
            if let Some(a) = area {
                t = todo
                    .per_root
                    .iter()
                    .find(|r| r.root == a)
                    .map(|r| r.counts)
                    .unwrap_or_default();
            }
            if t.unindexed > 0 {
                parts.push(format!("{} files not indexed yet", t.unindexed));
            }
            if t.stale > 0 {
                parts.push(format!("{} files changed since they were indexed", t.stale));
            }
            let gone = todo.orphans.iter().filter(|o| in_area(&o.path)).count();
            if gone > 0 {
                parts.push(format!("{gone} index entries whose file is gone"));
            }
            let unseen: usize = todo
                .not_covered
                .iter()
                .map(|g| match area {
                    None => g.count,
                    Some(_) => g.paths.iter().filter(|p| in_area(p)).count(),
                })
                .sum();
            if unseen > 0 {
                parts.push(format!(
                    "{unseen} files or folders not observable (links, unreadable, hidden or outside the roots)"
                ));
            }
        }
        Err(e) => parts.push(format!("index coverage unknown: {}", short(e, 120))),
    }
    parts
}

/// An entry deadline with how its entry compares with its file.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct MarkedDue {
    #[serde(flatten)]
    pub due: IndexDue,
    pub mark: EntryMark,
}

/// The index side of `deadlines` and `overview`: open entry deadlines
/// overdue or due within the window, each marked; those of entries whose
/// file is gone from the data folder are counted, not listed.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub(crate) struct IndexDues {
    pub items: Vec<MarkedDue>,
    /// Deadlines left out because their entry's file is gone.
    pub gone_not_shown: usize,
    /// Entries whose deadlines may be incomplete (a misspelled field).
    pub entries_with_deadline_risk: Vec<String>,
    /// What could not be read (`index: not read: ...`); shown with the list.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

impl IndexDues {
    pub(crate) fn overdue(&self) -> usize {
        self.items.iter().filter(|d| d.due.overdue).count()
    }
}

/// Entry deadlines for `deadlines` and `overview`. Reads only; an
/// unreadable index is an `error`, not a failure of the caller.
pub(crate) fn index_dues(view: &IndexView, as_of: NaiveDate, within_days: i64) -> IndexDues {
    let idx = &view.index;
    let mut out = IndexDues {
        notes: view.notes.clone(),
        entries_with_deadline_risk: idx
            .deadline_risks()
            .iter()
            .map(|r| r.path.clone())
            .collect(),
        ..IndexDues::default()
    };
    // One mark per entry, however many deadlines it has.
    let mut marks = std::collections::HashMap::new();
    for due in idx.due_deadlines(as_of, within_days) {
        let (mark, withheld) = *marks.entry(due.file.clone()).or_insert_with(|| {
            idx.get(&due.file).map_or((EntryMark::Gone, true), |e| {
                let m = view.mark(e);
                (m, e.withheld(m))
            })
        });
        if withheld {
            out.gone_not_shown += 1;
        } else {
            out.items.push(MarkedDue { due, mark });
        }
    }
    out
}

/// One line of an entry deadline: `<date> <timing> [<subject>] <what>`, the
/// action when `full`, and `(indexed: <file>, stale; also in <place>)`.
pub(crate) fn due_line(d: &MarkedDue, also_in: &[String], full: bool) -> String {
    let e = &d.due;
    let mut s = format!(
        "{} {} [{}] {}",
        e.date,
        timing(e.days_until),
        e.subject.as_deref().unwrap_or("no subject"),
        one_line(&e.what)
    );
    if full && let Some(a) = &e.action {
        let _ = write!(s, " - {}", one_line(a));
    }
    let mark = if d.mark == EntryMark::Current {
        String::new()
    } else {
        format!(", {}", d.mark.as_str())
    };
    let also = crate::tools::also_text(if full { also_in } else { &[] });
    let _ = write!(s, " (indexed: {}{mark}{also})", e.file);
    one_line(&s)
}

/// The index tools' definitions.
pub(crate) fn definitions() -> Vec<ToolDef> {
    let draft = json!({"type": "string", "maxLength": MAX_DRAFT_CHARS, "description": "The drafted entry: markdown with YAML frontmatter (see index_guide); for a path that has an entry only what changed, with the entry_revision files shows."});
    let session = json!({"type": "string", "maxLength": 100, "description": "The session id of this chat (in Codex \"current\"), for a file it read before a stamp was taken: a draft without source_sha256 is stamped now when the file was last changed before the person handed it over here, or before the chat began."});
    vec![
        ToolDef {
            name: "index_guide",
            description: "How to describe a document the person handed over that is no formal paper, where it lies, and any other file of the data folder (a ledger, a note, a draft, a research folder): what goes in, the procedure, the entry fields and an example. Read it once before the first index entry in a session.",
            input_schema: schema(json!({}), &[]),
            read_only: true,
        },
        ToolDef {
            name: "index_todo",
            description: "What europenny does not have yet: the files of the data folder left to index, and the documents the person handed over in chats that are not described yet. Per root how many files are indexed, covered by a folder entry, skipped, stale (changed since their entry was written) or unindexed; then the next files to do, stale first (files with the path shows the old entry to compare with), by folder with size and the current stamp (source_sha256 for a draft; for files over 256 KB or not on this machine take index_stat); what the walk could not see, and entries whose file is gone (kept); last the files outside the data folder that changed or whose entry has a problem, and the documents handed over, each with its chat. Changes only index stamps: an entry whose file was touched but holds the same content is refreshed. With report_only (always so on a read-only server) it writes nothing and reads no file: a file whose size or time differs counts as stale, and no stamps are given.",
            input_schema: schema(
                json!({
                    "root": {"type": "string", "maxLength": 256, "description": "Only this top-level folder."},
                    "limit": {"type": "integer", "minimum": 1, "maximum": MAX_TODO_LIMIT, "description": "Most files listed; default 40."},
                    "verify": {"type": "boolean", "description": "Read and hash every indexed file instead of trusting size and modification time; in a cloud folder this downloads online-only files."},
                    "report_only": {"type": "boolean", "description": "Write nothing."},
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDef {
            name: "index_stat",
            description: "The stamp of a file or folder of the data folder, or of a document the person handed over from elsewhere, now: source_sha256 (of the content; of a folder, of the names, sizes and times of the files below it), size and modification time. Take it before reading the file and give it as source_sha256 in the entry draft: index_check and index_write refuse a draft whose stamp no longer matches. It shows only that the file did not change since, not that it was read.",
            input_schema: schema(
                json!({"path": {"type": "string", "maxLength": 1024, "description": "The path relative to the data folder, as the entry's path (a folder ends with /); for a file outside it the absolute path, as the entry has it."}}),
                &["path"],
            ),
            read_only: true,
        },
        ToolDef {
            name: "index_check",
            description: "Check an index entry draft with the same text index_write will get; writes no entry. Gives the verdict index_write will reach: field errors and limits, whether the path is in scope and exists, whether the draft's source_sha256 is the file's stamp now and its entry_revision that of the entry it updates, and vocabulary notes on the facts. When the path has an entry: how much of it is kept, and each value replaced (old -> new), dropped or new; read these lines before writing.",
            input_schema: schema(json!({"draft": draft, "session": session}), &["draft"]),
            read_only: true,
        },
        ToolDef {
            name: "index_write",
            description: "Write a checked index entry. Changes files: writes _europenny/index/<path>.md (a folder: <folder>/_folder.md), for an absolute path a file in _europenny/outside/, with sha256, size, modified and indexed added. When the path has an entry, updates it: what the draft does not name stays word for word, a fact with the same key is replaced, and only drop: [{key, why}] removes one; refused when the entry is not the one the draft names by entry_revision (another session wrote to it). An entry of a file outside the data folder that is gone gives way to the new entry of the same content. A draft of only path and skip: <why> says that a file is not worth keeping; with entry_revision it replaces the entry of a described path, or removes that of a file outside that is gone (only with the person). An entry that goes is kept in _europenny/replaced/, and the answer names it. A document outside the data folder that is an original of a sheet is refused: filed already. The described file is only read, never copied, moved or changed. Refused on any error.",
            input_schema: schema(json!({"draft": draft, "session": session}), &["draft"]),
            read_only: false,
        },
    ]
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GuideArgs {
    format: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TodoArgs {
    root: Option<String>,
    limit: Option<usize>,
    verify: Option<bool>,
    report_only: Option<bool>,
    format: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StatArgs {
    path: String,
    format: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DraftArgs {
    draft: String,
    session: Option<String>,
    format: Option<String>,
}

pub(crate) fn index_guide(_ctx: &Ctx<'_>, a: GuideArgs) -> Result<String, String> {
    match format_of(a.format.as_deref())? {
        Format::Json => to_json(&json!({"guide": INDEX_GUIDE})),
        Format::Text => Ok(INDEX_GUIDE.to_string()),
    }
}

pub(crate) fn index_todo_tool(ctx: &Ctx<'_>, a: TodoArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    let limit = a
        .limit
        .unwrap_or(DEFAULT_TODO_LIMIT)
        .clamp(1, MAX_TODO_LIMIT);
    let mut todo = index_todo(
        &ctx.settings.intake(),
        &TodoOptions {
            root: a.root.as_deref().map(str::trim).filter(|r| !r.is_empty()),
            limit,
            verify: a.verify.unwrap_or(false),
            // A read-only server never writes: always report only (the
            // profile refuses `report_only: false` before this runs).
            report_only: a.report_only.unwrap_or(false)
                || ctx.settings.profile == ToolProfile::ReadOnly,
        },
    )
    .map_err(|e| e.to_string())?;
    let handed = crate::handed::beside(&mut todo, ctx.settings);
    match format {
        Format::Json => {
            let mut v = json!(todo);
            if !handed.is_empty() {
                v["handed_over"] = json!(handed);
            }
            to_json(&v)
        }
        Format::Text => Ok(todo.render_text() + &crate::handed::waiting_text(&handed, limit)),
    }
}

pub(crate) fn index_stat_tool(ctx: &Ctx<'_>, a: StatArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    let stamp = index_stat(&ctx.settings.intake(), &a.path).map_err(|e| match e {
        IntakeError::Refused(r) => format!(
            "no stamp: {}",
            r.iter()
                .map(|x| europenny_facts::one_line(x))
                .collect::<Vec<_>>()
                .join("; ")
        ),
        other => other.to_string(),
    })?;
    match format {
        Format::Json => to_json(&stamp),
        Format::Text => Ok(stamp.render_text()),
    }
}

/// Run `f` with since when the chat `session` can have read a file, for a
/// draft without a stamp; without a session with nothing.
fn seen_by<T>(
    ctx: &Ctx<'_>,
    session: Option<&str>,
    f: impl FnOnce(Option<HadSince<'_>>) -> T,
) -> T {
    let session = session.map(str::trim).filter(|s| !s.is_empty());
    let now = chrono::DateTime::parse_from_rfc3339(&ctx.now).map(|t| t.to_utc());
    match (session, now) {
        (Some(id), Ok(now)) => {
            let had = europenny_sessions::had_since(&ctx.settings.data_dir, id, now);
            f(Some(&had))
        }
        _ => f(None),
    }
}

pub(crate) fn index_check(ctx: &Ctx<'_>, a: DraftArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    let cfg = ctx.settings.intake();
    let check = seen_by(ctx, a.session.as_deref(), |seen| {
        check_entry_seen(&cfg, &a.draft, seen)
    })
    .map_err(|e| e.to_string())?;
    if let (Some(path), Some(_)) = (&check.path, &check.filed) {
        crate::handed::described(&ctx.settings.data_dir, path, true);
    }
    match format {
        Format::Json => to_json(&json!({
            "can_write": check.can_write(),
            "exit_code": check.exit_code(),
            "check": check,
        })),
        Format::Text => Ok(check.render_text()),
    }
}

pub(crate) fn index_write(ctx: &Ctx<'_>, a: DraftArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    let cfg = ctx.settings.intake();
    // The unattended run limit: reserved before the write, given back when
    // it does not happen, so concurrent calls never pass it.
    let limited = ctx.settings.profile == ToolProfile::Unattended;
    if limited && !ctx.run.reserve_index(INDEX_RUN_LIMIT) {
        return Err(format!(
            "run limit reached: this server run has written {} index entries, the most the unattended profile allows per run; nothing was changed; the rest waits for the next run",
            ctx.run.index_written()
        ));
    }
    let written = seen_by(ctx, a.session.as_deref(), |seen| {
        write_entry_seen(&cfg, &a.draft, seen)
    });
    match written {
        Ok(out) => {
            crate::handed::described(&ctx.settings.data_dir, &out.path, false);
            match format {
                Format::Json => to_json(&out),
                Format::Text => Ok(out.render_text()),
            }
        }
        Err(e) => {
            if limited {
                ctx.run.release_index();
            }
            if let IntakeError::Filed { path, .. } = &e {
                crate::handed::described(&ctx.settings.data_dir, path, true);
            }
            Err(match e {
                IntakeError::Refused(r) => format!(
                    "refused, nothing was written:\n{}",
                    r.iter()
                        .map(|x| format!("  - {}", europenny_facts::one_line(x)))
                        .collect::<Vec<_>>()
                        .join("\n")
                ),
                other => other.to_string(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Map, Value};

    use crate::context::testutil::{env, fixtures};
    use crate::context::{INDEX_RUN_LIMIT, ToolProfile};
    use crate::tools::{Offer, call_tool, listed_tool_definitions, offer};

    /// The coverage is computed once per server run while no name, size or
    /// time changes; a change computes it again.
    #[test]
    fn the_coverage_is_kept_for_the_run_until_a_file_changes() {
        let e = env();
        let ctx = e.ctx();
        let a = super::coverage_report(&ctx).unwrap();
        let b = super::coverage_report(&ctx).unwrap();
        assert!(std::sync::Arc::ptr_eq(&a, &b));
        std::fs::write(e.settings.data_dir.join("wohnen/NEU.md"), "new\n").unwrap();
        let c = super::coverage_report(&ctx).unwrap();
        assert!(!std::sync::Arc::ptr_eq(&a, &c));
        assert_eq!(c.total.files, a.total.files + 1);
    }

    #[test]
    fn without_a_checker_an_entry_is_unchecked_never_stale() {
        let text =
            std::fs::read_to_string(fixtures().join("intake/drafts/index-car-ledger.md")).unwrap();
        let entry = europenny_facts::parse_entry(&text, None, &europenny_facts::Config::default())
            .entry
            .unwrap();
        let idx = europenny_facts::IndexBase::default();
        assert_eq!(
            super::entry_mark(None, &idx, &entry),
            europenny_facts::EntryMark::Unchecked(europenny_facts::Unchecked::NoSettings)
        );
    }

    fn args(v: Value) -> Map<String, Value> {
        match v {
            Value::Object(m) => m,
            _ => Map::new(),
        }
    }

    fn draft(name: &str) -> String {
        std::fs::read_to_string(fixtures().join("intake").join("drafts").join(name)).unwrap()
    }

    #[test]
    fn profiles_offer_the_index_tools() {
        let names = [
            "index_guide",
            "index_todo",
            "index_stat",
            "index_check",
            "index_write",
        ];
        for n in names {
            assert_eq!(offer(ToolProfile::Full, n), Some(Offer::Yes), "{n}");
            assert_eq!(offer(ToolProfile::Unattended, n), Some(Offer::Yes), "{n}");
        }
        // Read-only: index_todo only in its report-only form, the others not.
        let writing = ["index_guide", "index_check", "index_write"];
        for n in writing {
            assert_eq!(offer(ToolProfile::ReadOnly, n), Some(Offer::No), "{n}");
        }
        assert_eq!(
            offer(ToolProfile::ReadOnly, "index_todo"),
            Some(Offer::Reading)
        );
        let ro = listed_tool_definitions(ToolProfile::ReadOnly);
        let ro_names: Vec<&str> = ro.iter().map(|d| d.name).collect();
        assert!(
            writing.iter().all(|n| !ro_names.contains(n)),
            "{ro_names:?}"
        );
        let todo = ro.iter().find(|d| d.name == "index_todo").unwrap();
        assert!(todo.input_schema["properties"].get("report_only").is_none());
        assert!(todo.input_schema["properties"].get("verify").is_none());
        assert!(todo.input_schema["properties"].get("root").is_some());
        let mut e = env();
        e.settings.profile = ToolProfile::ReadOnly;
        let out = call_tool(&e.ctx(), "index_guide", None);
        assert!(
            out.is_error && out.text.contains("not available"),
            "{}",
            out.text
        );
        // A read-only server never refreshes stamps and never reads a file:
        // index_todo reports only, and a touched file counts as changed by
        // size or time.
        e.settings.profile = ToolProfile::Full;
        let a = args(serde_json::json!({"draft": draft("index-car-ledger.md")}));
        assert!(!call_tool(&e.ctx(), "index_write", Some(&a)).is_error);
        let entry = e
            .settings
            .data_dir
            .join("_europenny/index/auto/CAR-LEDGER.md.md");
        let before = std::fs::read(&entry).unwrap();
        let ledger = e.settings.data_dir.join("auto/CAR-LEDGER.md");
        std::fs::File::options()
            .write(true)
            .open(&ledger)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600))
            .unwrap();
        e.settings.profile = ToolProfile::ReadOnly;
        let journal = e.settings.data_dir.join("_europenny/journal.jsonl");
        let journal_before = std::fs::read(&journal).ok();
        let out = call_tool(&e.ctx(), "index_todo", None);
        assert!(!out.is_error, "{}", out.text);
        assert!(
            out.text.contains(
                "1 entries changed since indexing by size or time; not read (report only)"
            ),
            "{}",
            out.text
        );
        assert_eq!(std::fs::read(&entry).unwrap(), before);
        assert_eq!(std::fs::read(&journal).ok(), journal_before);
        // Reading every file is refused too.
        let a = args(serde_json::json!({"verify": true}));
        let out = call_tool(&e.ctx(), "index_todo", Some(&a));
        assert!(
            out.is_error
                && out
                    .text
                    .starts_with("verify is not available: this server runs read-only"),
            "{}",
            out.text
        );
        // Asking it to write is refused before anything runs.
        let a = args(serde_json::json!({"report_only": false}));
        let out = call_tool(&e.ctx(), "index_todo", Some(&a));
        assert!(
            out.is_error
                && out
                    .text
                    .starts_with("report_only: false is not available: this server runs read-only"),
            "{}",
            out.text
        );
        let a = args(serde_json::json!({"report_only": true}));
        assert!(!call_tool(&e.ctx(), "index_todo", Some(&a)).is_error);
        assert_eq!(std::fs::read(&entry).unwrap(), before);
        // The full profile refreshes the stamps, as before.
        e.settings.profile = ToolProfile::Full;
        let out = call_tool(&e.ctx(), "index_todo", None);
        assert!(out.text.contains("time stamps refreshed"), "{}", out.text);
        assert_ne!(std::fs::read(&entry).unwrap(), before);
    }

    #[test]
    fn guide_todo_check_and_write_through_the_tools() {
        let e = env();
        let ctx = e.ctx();
        let g = call_tool(&ctx, "index_guide", None);
        assert!(!g.is_error);
        assert!(g.text.chars().count() < 4_000);
        let g = call_tool(
            &ctx,
            "index_guide",
            Some(&args(serde_json::json!({"format": "json"}))),
        );
        let v: Value = serde_json::from_str(&g.text).unwrap();
        assert!(v["guide"].as_str().unwrap().contains("index_write"));

        let t = call_tool(&ctx, "index_todo", None);
        assert!(!t.is_error, "{}", t.text);
        assert!(
            t.text.starts_with("index: 0 of 5 files described"),
            "{}",
            t.text
        );

        let a = args(serde_json::json!({"draft": draft("index-car-ledger.md")}));
        let c = call_tool(&ctx, "index_check", Some(&a));
        assert!(
            !c.is_error && c.text.contains("can be written"),
            "{}",
            c.text
        );
        let w = call_tool(&ctx, "index_write", Some(&a));
        assert!(
            !w.is_error && w.text.starts_with("wrote the entry"),
            "{}",
            w.text
        );
        assert!(
            e.settings
                .data_dir
                .join("_europenny/index/auto/CAR-LEDGER.md.md")
                .is_file()
        );
        let mut json = a.clone();
        json.insert("format".into(), "json".into());
        let w = call_tool(&ctx, "index_write", Some(&json));
        let v: Value = serde_json::from_str(&w.text).unwrap();
        assert_eq!(v["replaced"], true);
        assert_eq!(v["path"], "auto/CAR-LEDGER.md");

        let bad = args(
            serde_json::json!({"draft": draft("index-car-ledger.md").replace("auto/CAR-LEDGER.md", "eingang/x.jpg")}),
        );
        let c = call_tool(&ctx, "index_check", Some(&bad));
        assert!(!c.is_error && c.text.contains("NOT writable"), "{}", c.text);
        let w = call_tool(&ctx, "index_write", Some(&bad));
        assert!(
            w.is_error && w.text.contains("nothing was written"),
            "{}",
            w.text
        );
        let u = call_tool(
            &ctx,
            "index_todo",
            Some(&args(serde_json::json!({"bogus": 1}))),
        );
        assert!(u.is_error);
    }

    /// Many calls at once never pass the limit together.
    #[test]
    fn reserve_index_holds_under_parallel_threads() {
        let run = crate::context::ServerRun::new();
        let granted = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for _ in 0..100 {
                        if run.reserve_index(INDEX_RUN_LIMIT) {
                            granted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        }
                    }
                });
            }
        });
        assert_eq!(granted.into_inner(), INDEX_RUN_LIMIT);
        assert_eq!(run.index_written(), INDEX_RUN_LIMIT);
        run.release_index();
        assert_eq!(run.index_written(), INDEX_RUN_LIMIT - 1);
        assert_eq!(run.written(), 0);
    }

    /// The loaded index is reused until the index folder changes.
    #[test]
    fn the_index_is_cached_until_its_folder_changes() {
        let e = env();
        let ctx = e.ctx();
        let a = ctx.index().unwrap();
        let b = ctx.index().unwrap();
        assert!(std::sync::Arc::ptr_eq(&a, &b));
        assert!(a.get("auto/CAR-LEDGER.md").is_none());
        let w = call_tool(
            &ctx,
            "index_write",
            Some(&args(
                serde_json::json!({"draft": draft("index-car-ledger.md")}),
            )),
        );
        assert!(!w.is_error, "{}", w.text);
        let c = ctx.index().unwrap();
        assert!(!std::sync::Arc::ptr_eq(&a, &c));
        assert!(c.get("auto/CAR-LEDGER.md").is_some());
        assert!(std::sync::Arc::ptr_eq(&c, &ctx.index().unwrap()));
    }

    /// `files` with the path gives the old entry to compare with; an update
    /// may drop a fact with a reason in every writing profile, a whole
    /// replacement only with the person.
    #[test]
    fn an_unattended_run_updates_an_entry_and_never_replaces_it() {
        let mut e = env();
        let first = args(serde_json::json!({"draft": draft("index-car-ledger.md")}));
        assert!(!call_tool(&e.ctx(), "index_write", Some(&first)).is_error);
        e.settings.profile = ToolProfile::Unattended;
        let path = args(serde_json::json!({"path": "auto/CAR-LEDGER.md"}));
        let old = call_tool(&e.ctx(), "files", Some(&path));
        for shown in [
            "odometer = 23400 km",
            "monthly_rate = 512.40 EUR",
            "2027-03-01 Service due - Book the workshop",
        ] {
            assert!(old.text.contains(shown), "{shown}: {}", old.text);
        }
        let head = draft("index-car-ledger.md");
        let head: String = head
            .lines()
            .filter(|l| l.starts_with("path:") || l.starts_with("source") || l.starts_with("read"))
            .map(|l| format!("{l}\n"))
            .collect();
        let revision = |e: &crate::context::testutil::Env| {
            let old = call_tool(&e.ctx(), "files", Some(&path)).text;
            let l = old.lines().find(|l| l.starts_with("entry_revision: "));
            l.unwrap().split(' ').nth(1).unwrap().to_string()
        };
        let with = |e: &crate::context::testutil::Env, rest: &str| {
            let r = revision(e);
            args(
                serde_json::json!({"draft": format!("---\n{head}entry_revision: {r}\n{rest}---\n")}),
            )
        };
        let whole = with(
            &e,
            "new_document: another car\nkind: note\ntitle: t\nsummary: s\n",
        );
        for tool in ["index_check", "index_write"] {
            let out = call_tool(&e.ctx(), tool, Some(&whole));
            assert!(
                out.text.contains("the person's own session"),
                "{}",
                out.text
            );
        }
        assert_eq!(e.run.index_written(), 0);
        let drop = with(&e, "drop: [{key: odometer, why: no longer kept}]\n");
        let out = call_tool(&e.ctx(), "index_write", Some(&drop));
        assert!(
            !out.is_error
                && out.text.contains("kept 1 fact, 1 deadline\n")
                && out.text.contains("- no longer kept"),
            "{}",
            out.text
        );
        e.settings.profile = ToolProfile::Full;
        let whole = with(
            &e,
            "new_document: another car\nkind: note\ntitle: t\nsummary: s\n",
        );
        let out = call_tool(&e.ctx(), "index_write", Some(&whole));
        assert!(!out.is_error, "{}", out.text);
    }

    #[test]
    fn the_unattended_run_stops_after_its_limit() {
        let mut e = env();
        e.settings.profile = ToolProfile::Unattended;
        let a = args(serde_json::json!({"draft": draft("index-car-ledger.md")}));
        // A refused write does not count.
        let bad = args(serde_json::json!({"draft": "no frontmatter"}));
        assert!(call_tool(&e.ctx(), "index_write", Some(&bad)).is_error);
        assert_eq!(e.run.index_written(), 0);
        // Use up all but one of the limit, then write one, then be refused.
        for _ in 0..INDEX_RUN_LIMIT - 1 {
            assert!(e.run.reserve_index(INDEX_RUN_LIMIT));
        }
        let ok = call_tool(&e.ctx(), "index_write", Some(&a));
        assert!(!ok.is_error, "{}", ok.text);
        assert_eq!(e.run.index_written(), INDEX_RUN_LIMIT);
        let stop = call_tool(&e.ctx(), "index_write", Some(&a));
        assert!(
            stop.is_error && stop.text.contains("run limit reached"),
            "{}",
            stop.text
        );
        // The full profile has no such limit, and sheet writes count apart.
        assert_eq!(e.run.written(), 0);
        e.settings.profile = ToolProfile::Full;
        assert!(!call_tool(&e.ctx(), "index_write", Some(&a)).is_error);
    }
}
