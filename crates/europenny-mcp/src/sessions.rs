//! The session tools: session_queue, session_digest, session_note,
//! decisions and decision_confirm. The work is done by `europenny_sessions`;
//! this module parses the arguments and renders text or JSON.

use std::fmt::Write as _;

use europenny_sessions::{
    By, DigestRequest, LogDraft, NewProject, NoteDraft, ProjectSet, ResolutionDraft, SetAction,
    confirm, coverage, decision_summary, list_decisions, list_projects, note_session, project_card,
    queue_view, session_digest, session_guide, sessions_config, set_project,
};
use serde::Deserialize;
use serde_json::json;

use crate::context::{Ctx, ToolProfile};
use crate::text::one_line;
use crate::tools::{Format, ToolDef, format_of, schema, to_json};

/// Most sessions `session_queue` lists by default.
const DEFAULT_QUEUE_LIMIT: usize = 30;
/// Most sessions `session_queue` lists at all.
const MAX_QUEUE_LIMIT: usize = 200;

pub(crate) fn definitions() -> Vec<ToolDef> {
    let area = json!({"type": "string", "maxLength": 80, "description": "An area: a role (a top-level folder: a vault or an index root), projects/<slug> for a project, or general for what belongs to neither."});
    vec![
        ToolDef {
            name: "session_queue",
            description: "Chat sessions registered and not yet read, newest first, with date, size and state (new, unreadable with the reason, gone). Each may hold decisions the record does not have yet. Reads only.",
            input_schema: schema(
                json!({"limit": {"type": "integer", "minimum": 1, "maximum": MAX_QUEUE_LIMIT, "description": "Most sessions listed; default 30."}}),
                &[],
            ),
            read_only: true,
        },
        ToolDef {
            name: "session_digest",
            description: "The compact text of one queued session's transcript, from the end backwards in pages: the person's typed messages in full with their position, the assistant's last text of each turn shortened, the files written; no tool output, no thinking. Pasted and injected text shows as a note and is never the person's words. Gives the stamp session_note needs. A running session not yet registered is found in the transcript roots by its id and registered (not in the read-only profile).",
            input_schema: schema(
                json!({
                    "session": {"type": "string", "maxLength": 100, "description": "The session id, as session_queue lists it."},
                    "page": {"type": "integer", "minimum": 1, "description": "Page 1 is the newest; default 1."},
                    "position": {"type": "integer", "minimum": 1, "description": "One typed message in full instead of a page."},
                    "offset": {"type": "integer", "minimum": 0, "description": "With position: characters to skip, as the digest says."},
                }),
                &["session"],
            ),
            read_only: true,
        },
        ToolDef {
            name: "session_note",
            description: "Store what one read session holds: resolutions (decisions, facts, answers the person stated, each with the position of the typed message and a quote of whole sentences of it; a short message is quoted whole), log lines per area (done, open, files), or nothing: true. Only the person's own typed words count: the assistant's text, pasted or tagged blocks and notifications are refused, and any error refuses the whole note, showing the sentence to send instead. The text is your summary of the quote; the quote is what counts. A later statement supersedes an earlier one on the same area and topic. A note covers the messages after those noted before, up to its stamp; earlier records stay as they are. new_projects sets up projects in the same call. A note never removes a record. A fact against a document-level sheet value, a short answer with nothing asked before it, a message without time, a very long message and everything from an older-format transcript become proposals. Changes files: _europenny/decisions.md, _europenny/projects.md and _europenny/sessions/ (note, area logs, queue).",
            input_schema: schema(
                json!({
                    "session": {"type": "string", "maxLength": 100, "description": "The session read."},
                    "stamp": {"type": "string", "maxLength": 80, "description": "The stamp line of the digest you read; a transcript changed since is refused."},
                    "nothing": {"type": "boolean", "description": "The messages this note covers hold nothing durable."},
                    "reread": {"type": "boolean", "description": "Cover the whole transcript again from the first message (full profile only); a record of the session it no longer states is marked, never removed."},
                    "new_projects": {"type": "array", "maxItems": 20, "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["slug", "title", "goal"],
                        "properties": {
                            "slug": {"type": "string", "maxLength": 60, "description": "kebab-case, for example car-purchase."},
                            "title": {"type": "string", "maxLength": 120},
                            "goal": {"type": "string", "maxLength": 300, "description": "One line: what it is for."},
                            "where": {"type": "array", "maxItems": 10, "items": {"type": "string", "maxLength": 400}},
                            "distinct_from": {"type": "array", "maxItems": 10, "items": {"type": "string", "maxLength": 60}, "description": "Existing projects it resembles and is different from."}
                        }
                    }, "description": "Projects the person took on, set up by this note so it can note into projects/<slug> at once."},
                    "resolutions": {"type": "array", "maxItems": 20, "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["area", "kind", "topic", "text", "quote", "position"],
                        "properties": {
                            "area": area,
                            "kind": {"type": "string", "enum": ["decision", "fact", "answer"]},
                            "topic": {"type": "string", "maxLength": 60, "description": "A short kebab-case key, stable per matter, for example pension-top-up."},
                            "text": {"type": "string", "maxLength": 300, "description": "One sentence in the third person: what was decided."},
                            "quote": {"type": "string", "maxLength": 500, "description": "The person's exact words, from the message at position."},
                            "position": {"type": "integer", "minimum": 1, "description": "The typed message's position in the digest."},
                            "subject": {"type": "string", "maxLength": 120, "description": "For a fact: the subject key of the sheets."},
                            "key": {"type": "string", "maxLength": 120, "description": "For a fact: the fact key."},
                            "value": {"type": ["string", "integer", "boolean"], "description": "For a fact: the value; a decimal as text, for example \"635.10\"."},
                            "unit": {"type": "string", "maxLength": 20, "description": "For a fact: the unit, for example EUR."}
                        }
                    }},
                    "log": {"type": "array", "maxItems": 20, "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["area", "done"],
                        "properties": {
                            "area": area,
                            "done": {"type": "string", "maxLength": 300, "description": "What was done, one line."},
                            "open": {"type": "string", "maxLength": 300, "description": "What is open, one line."},
                            "files": {"type": "array", "maxItems": 20, "items": {"type": "string", "maxLength": 256}, "description": "Files that changed."}
                        }
                    }},
                    "reader_session": {"type": "string", "maxLength": 100, "description": "Your own session id: it is never queued for reading."},
                }),
                &["session", "stamp"],
            ),
            read_only: false,
        },
        ToolDef {
            name: "decisions",
            description: "What the person decided, stated or answered in past sessions, per area: the current records with the person's quote, date and session (the summary is the reading session's, the quote is what counts), then proposals waiting for the person; with all: true also superseded and rejected ones. Call it with the area of the conversation before advising there; a current decision is not reopened. Without an area: one line per area with counts and the newest date. Says how many sessions are not yet read, or that none are collected. Reads only.",
            input_schema: schema(
                json!({
                    "area": area,
                    "all": {"type": "boolean", "description": "Also superseded and rejected records."},
                    "all_areas": {"type": "boolean", "description": "Without an area: the records of every area instead of one line per area."},
                }),
                &[],
            ),
            read_only: true,
        },
        ToolDef {
            name: "session_guide",
            description: "How to note a chat session: the procedure, the note's fields with a worked example, the quote rules, what becomes a proposal, and the areas of this data folder. Read it before the first session_note. Reads only.",
            input_schema: schema(json!({}), &[]),
            read_only: true,
        },
        ToolDef {
            name: "projects",
            description: "The person's active projects (something worked on for a while: a purchase, a move, a build), one line each; with all: true also parked and done ones. A project is an area for notes and decisions: projects/<slug>. Reads only.",
            input_schema: schema(
                json!({"all": {"type": "boolean", "description": "Also parked and done projects."}}),
                &[],
            ),
            read_only: true,
        },
        ToolDef {
            name: "project",
            description: "The card of one project: title, goal, state, dates, where its files live, its current decisions with quotes, proposals waiting, the newest session log blocks with what is open. Call it before advising on the project. Reads only.",
            input_schema: schema(
                json!({"slug": {"type": "string", "maxLength": 80, "description": "The project's slug, as projects lists it."}}),
                &["slug"],
            ),
            read_only: true,
        },
        ToolDef {
            name: "project_set",
            description: "action create sets up a project (refused when the slug exists), change changes its title, goal, state (active, parked, done) or where (paths of its files, compared as strings, never read), dismiss drops a held-back candidate (full profile). When the person takes on something new, set it up without asking and tell them in one line. One resembling an existing project is refused unless distinct_from names it (full profile only). Unattended: fills empty fields only, never parks, finishes or reopens, and past 5 projects the person has not seen it records a candidate instead. Nothing is deleted. Changes _europenny/projects.md.",
            input_schema: schema(
                json!({
                    "action": {"type": "string", "enum": ["create", "change", "dismiss"], "description": "create a new one (or set up a candidate), change one that exists, dismiss a candidate."},
                    "slug": {"type": "string", "maxLength": 60, "description": "kebab-case, for example car-purchase."},
                    "title": {"type": "string", "maxLength": 120},
                    "goal": {"type": "string", "maxLength": 300, "description": "One line: what the project is for."},
                    "state": {"type": "string", "enum": ["active", "parked", "done"]},
                    "where": {"type": "array", "maxItems": 10, "items": {"type": "string", "maxLength": 400}, "description": "Folders in the data folder (relative) or absolute paths elsewhere; replaces the list."},
                    "reason": {"type": "string", "maxLength": 300, "description": "With parked or done: why."},
                    "distinct_from": {"type": "array", "maxItems": 10, "items": {"type": "string", "maxLength": 60}, "description": "Existing projects a new one resembles and is different from."},
                    "session": {"type": "string", "maxLength": 100, "description": "Your own session id, kept with a new project."},
                    "quote": {"type": "string", "maxLength": 500, "description": "The person's words that prompted a new project, shown in the digest."},
                }),
                &["action", "slug"],
            ),
            read_only: false,
        },
        ToolDef {
            name: "decision_confirm",
            description: "The person's yes or no to a record that decisions lists: yes confirms it (a proposal then counts), no rejects it (kept, never added again by a later note). Call it only on the person's explicit word, never on your own judgement. Changes _europenny/decisions.md.",
            input_schema: schema(
                json!({
                    "id": {"type": "string", "maxLength": 20, "description": "The record's id (d-...) or a unique start of at least 4 characters."},
                    "answer": {"type": "string", "enum": ["yes", "no"], "description": "What the person said."},
                }),
                &["id", "answer"],
            ),
            read_only: false,
        },
    ]
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct QueueArgs {
    limit: Option<usize>,
    format: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DigestArgs {
    session: String,
    page: Option<usize>,
    position: Option<usize>,
    offset: Option<usize>,
    format: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NoteArgs {
    session: String,
    stamp: String,
    #[serde(default)]
    nothing: bool,
    #[serde(default)]
    resolutions: Vec<ResolutionDraft>,
    #[serde(default)]
    log: Vec<LogDraft>,
    reader_session: Option<String>,
    #[serde(default)]
    reread: bool,
    #[serde(default)]
    new_projects: Vec<NewProject>,
    format: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DecisionsArgs {
    area: Option<String>,
    all: Option<bool>,
    all_areas: Option<bool>,
    format: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConfirmArgs {
    id: String,
    answer: String,
    format: Option<String>,
}

fn size(n: Option<u64>) -> String {
    match n {
        None => "size unknown".into(),
        Some(b) if b < 1024 * 1024 => format!("{} KB", b.div_ceil(1024)),
        Some(b) => format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)),
    }
}

pub(crate) fn session_queue(ctx: &Ctx<'_>, a: QueueArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    let data = &ctx.settings.data_dir;
    let v = queue_view(data).map_err(|e| e.to_string())?;
    let roots = sessions_config(data).map_or(0, |c| c.roots.len());
    let cov = v.coverage(roots);
    let limit = a.limit.unwrap_or(DEFAULT_QUEUE_LIMIT).min(MAX_QUEUE_LIMIT);
    let unread = v.unread();
    let gone = v.gone();
    let refused = v.refused();
    if format == Format::Json {
        return to_json(&json!({
            "unread": unread.iter().take(limit).collect::<Vec<_>>(),
            "unread_total": unread.len(),
            "partly_read": cov.partly_read,
            "rewritten": cov.rewritten,
            "gone": gone.iter().take(limit).collect::<Vec<_>>(),
            "gone_before_read": cov.gone_unread,
            "refused": refused.iter().take(limit).collect::<Vec<_>>(),
            "read": v.read_count(),
            "registered": v.entries.len(),
            "marks_not_swept": v.pending_marks,
            "marks_being_written": v.in_progress,
            "bad_queue_lines": v.bad_lines,
            "bad_spool_files": v.bad_spool,
            "kept_in_spool_bad": v.bad_kept,
            "coverage": cov,
        }));
    }
    let mut s = format!(
        "{} sessions unread, {} with unread parts ({} registered, {} read, {} gone, {} of them before they were read)\n",
        cov.unread,
        cov.partly_read,
        v.entries.len(),
        v.read_count(),
        gone.len(),
        cov.gone_unread
    );
    for e in unread.iter().take(limit) {
        let when = when(e);
        let _ = write!(
            s,
            "  {when}  {}  {}  {}",
            e.session_id,
            size(e.size),
            e.state.as_str()
        );
        if europenny_sessions::partly_read(e) {
            let _ = write!(
                s,
                ", unread part: noted up to message {}, new from there",
                e.read_position.unwrap_or(0)
            );
        }
        if let Some(r) = &e.reason {
            let _ = write!(s, ": {}", one_line(r));
        }
        s.push('\n');
    }
    if unread.len() > limit {
        let _ = writeln!(s, "  ... {} more; raise limit", unread.len() - limit);
    }
    for e in gone.iter().take(5) {
        let _ = writeln!(
            s,
            "  gone{}: {} {}",
            if europenny_sessions::gone_before_read(e) {
                " before it was read"
            } else {
                ""
            },
            when(e),
            e.session_id
        );
    }
    for e in refused.iter().take(5) {
        let _ = writeln!(
            s,
            "  refused, never read: {} {}: {}",
            when(e),
            e.session_id,
            one_line(e.reason.as_deref().unwrap_or(""))
        );
    }
    if v.bad_lines + v.bad_spool > 0 {
        let _ = writeln!(
            s,
            "warning: {} queue lines and {} spool files could not be read (spool files move to spool/bad at the next sweep)",
            v.bad_lines, v.bad_spool
        );
    }
    if v.bad_kept > 0 {
        let _ = writeln!(
            s,
            "note: {} files kept in _europenny/sessions/spool/bad",
            v.bad_kept
        );
    }
    if v.in_progress > 0 {
        let _ = writeln!(s, "note: {} registrations are being written", v.in_progress);
    }
    for l in cov.lines() {
        if Some(&l) != cov.unread_line().as_ref() {
            let _ = writeln!(s, "{l}");
        }
    }
    if !unread.is_empty() {
        s.push_str("read one with session_digest, newest first; then session_note\n");
    }
    Ok(s)
}

fn when(e: &europenny_sessions::QueueEntry) -> String {
    let t = europenny_sessions::newest(e);
    format!(
        "{} {}",
        t.get(..10).unwrap_or(t),
        t.get(11..16).unwrap_or("")
    )
}

pub(crate) fn session_digest_tool(ctx: &Ctx<'_>, a: DigestArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    let d = session_digest(
        &ctx.settings.data_dir,
        a.session.trim(),
        DigestRequest {
            page: a.page,
            position: a.position,
            offset: a.offset,
            register: ctx.settings.profile != ToolProfile::ReadOnly,
        },
    )
    .map_err(|e| e.to_string())?;
    match format {
        Format::Json => to_json(&d),
        Format::Text => Ok(d.render_text()),
    }
}

pub(crate) fn session_note(ctx: &Ctx<'_>, a: NoteArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    let draft = NoteDraft {
        session: a.session.trim().to_string(),
        stamp: a.stamp,
        nothing: a.nothing,
        resolutions: a.resolutions,
        log: a.log,
        reader_session: a.reader_session.map(|r| r.trim().to_string()),
        reread: a.reread,
        new_projects: a.new_projects,
    };
    let by = match ctx.settings.profile {
        ToolProfile::Unattended => By::Unattended,
        _ => By::Full,
    };
    let out =
        note_session(&ctx.settings.intake(), &draft, &ctx.now, by).map_err(|e| e.to_string())?;
    match format {
        Format::Json => to_json(&out),
        Format::Text => Ok(out.render_text()),
    }
}

pub(crate) fn decisions(ctx: &Ctx<'_>, a: DecisionsArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    let area = a.area.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if area.is_none() && !a.all_areas.unwrap_or(false) {
        let sum = decision_summary(&ctx.settings.data_dir).map_err(|e| e.to_string())?;
        return match format {
            Format::Json => to_json(&sum),
            Format::Text => Ok(sum.render_text()),
        };
    }
    let l = list_decisions(&ctx.settings.data_dir, area, a.all.unwrap_or(false))
        .map_err(|e| e.to_string())?;
    match format {
        Format::Json => to_json(&l),
        Format::Text => Ok(l.render_text()),
    }
}

pub(crate) fn decision_confirm(ctx: &Ctx<'_>, a: ConfirmArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    let yes = match a.answer.trim() {
        "yes" => true,
        "no" => false,
        other => {
            return Err(format!(
                "answer must be yes or no, got {:?}",
                one_line(other)
            ));
        }
    };
    let out = confirm(&ctx.settings.data_dir, &a.id, yes, &ctx.now).map_err(|e| e.to_string())?;
    match format {
        Format::Json => to_json(&out),
        Format::Text => Ok(out.render_text()),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SessionGuideArgs {
    format: Option<String>,
}

pub(crate) fn session_guide_tool(ctx: &Ctx<'_>, a: SessionGuideArgs) -> Result<String, String> {
    let g = session_guide(&ctx.settings.intake()).map_err(|e| e.to_string())?;
    match format_of(a.format.as_deref())? {
        Format::Json => to_json(&json!({"guide": g})),
        Format::Text => Ok(g),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProjectsArgs {
    all: Option<bool>,
    format: Option<String>,
}

pub(crate) fn projects_tool(ctx: &Ctx<'_>, a: ProjectsArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    let l =
        list_projects(&ctx.settings.data_dir, a.all.unwrap_or(false)).map_err(|e| e.to_string())?;
    match format {
        Format::Json => to_json(&l),
        Format::Text => Ok(l.render_text()),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProjectArgs {
    slug: String,
    format: Option<String>,
}

pub(crate) fn project_tool(ctx: &Ctx<'_>, a: ProjectArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    let c = project_card(&ctx.settings.data_dir, &a.slug).map_err(|e| e.to_string())?;
    match format {
        Format::Json => to_json(&c),
        Format::Text => Ok(c.render_text()),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProjectSetArgs {
    action: String,
    slug: String,
    title: Option<String>,
    goal: Option<String>,
    state: Option<String>,
    #[serde(rename = "where")]
    where_: Option<Vec<String>>,
    reason: Option<String>,
    #[serde(default)]
    distinct_from: Vec<String>,
    session: Option<String>,
    quote: Option<String>,
    format: Option<String>,
}

pub(crate) fn project_set_tool(ctx: &Ctx<'_>, a: ProjectSetArgs) -> Result<String, String> {
    let format = format_of(a.format.as_deref())?;
    let action = SetAction::parse(&a.action).ok_or_else(|| {
        format!(
            "action must be create, change or dismiss, got {:?}",
            one_line(&a.action)
        )
    })?;
    let set = ProjectSet {
        action,
        slug: a.slug,
        title: a.title,
        goal: a.goal,
        state: a.state,
        where_: a.where_,
        reason: a.reason,
        distinct_from: a.distinct_from,
        session: a.session,
        quote: a.quote,
    };
    let by = match ctx.settings.profile {
        ToolProfile::Unattended => By::Unattended,
        _ => By::Full,
    };
    let out = set_project(&ctx.settings.data_dir, &set, &ctx.now, by).map_err(|e| e.to_string())?;
    match format {
        Format::Json => to_json(&out),
        Format::Text => Ok(out.render_text()),
    }
}

/// The overview's line about projects: the active ones by name, cut with
/// "N more" past `max` characters; `None` when there are none; one line
/// when the registry does not parse.
pub(crate) fn projects_line(ctx: &Ctx<'_>, max: usize) -> Option<String> {
    let Ok(l) = list_projects(&ctx.settings.data_dir, false) else {
        return europenny_sessions::projects_overview_line(&ctx.settings.data_dir);
    };
    let names: Vec<&str> = l.projects.iter().map(|p| p.slug.as_str()).collect();
    (!names.is_empty()).then(|| fit_names(&names, max))
}

/// "projects: N active: a, b" within `max` characters: names dropped from
/// the end, then "N more; see projects". A pure decision.
pub(crate) fn fit_names(names: &[&str], max: usize) -> String {
    let head = format!("projects: {} active: ", names.len());
    for keep in (1..=names.len()).rev() {
        let mut s = format!("{head}{}", names[..keep].join(", "));
        if keep < names.len() {
            s.push_str(&format!(", ... {} more; see projects", names.len() - keep));
        }
        if s.chars().count() <= max {
            return s;
        }
    }
    format!("projects: {} active; see projects", names.len())
}

/// The overview's lines about chat sessions: not collected, not yet read,
/// gone before read, refused, waiting for a sweep. Cheap: the queue file,
/// the number of spool entries and the settings; no spool file is read.
pub(crate) fn overview_lines(ctx: &Ctx<'_>) -> Vec<String> {
    match coverage(&ctx.settings.data_dir) {
        Ok(c) => c.lines(),
        Err(e) => vec![format!("sessions: the queue cannot be read: {e}")],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::{BankCache, ServerRun, Settings, ToolProfile};
    use crate::tools::call_tool;
    use serde_json::{Map, Value};

    fn typed(text: &str, ts: &str) -> String {
        json!({"type": "user", "timestamp": ts, "isSidechain": false,
            "origin": {"kind": "human", "promptSource": "typed"},
            "message": {"role": "user", "content": text}})
        .to_string()
    }

    fn call(s: &Settings, name: &str, args: Value) -> crate::tools::ToolOutput {
        let cache = BankCache::new();
        let run = ServerRun::new();
        let ctx = Ctx {
            settings: s,
            today: chrono::NaiveDate::from_ymd_opt(2026, 12, 18).unwrap(),
            now: "2026-12-18T10:00:00Z".into(),
            cache: &cache,
            run: &run,
        };
        let map = match args {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        call_tool(&ctx, name, Some(&map))
    }

    #[test]
    fn the_session_tools_read_note_and_list() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        std::fs::create_dir_all(data.join("wohnen/akten")).unwrap();
        let mut s = Settings::new(&data);
        s.db_path = tmp.path().join("missing.db");
        // Nothing configured: the overview says that nothing is collected.
        let ov = call(&s, "overview", json!({}));
        assert!(
            ov.text
                .contains("decisions from chats are not being collected"),
            "{}",
            ov.text
        );
        std::fs::create_dir_all(data.join("_europenny")).unwrap();
        std::fs::create_dir_all(tmp.path().join("root/p")).unwrap();
        std::fs::write(
            data.join("_europenny/europenny.toml"),
            format!(
                "[sessions]\nroots = [\"{}\"]\n",
                tmp.path().join("root").to_string_lossy().replace('\\', "/")
            ),
        )
        .unwrap();
        let t = tmp.path().join("root/p/s1.jsonl");
        std::fs::write(
            &t,
            typed("Wir bleiben noch ein Jahr hier.", "2026-12-10T09:00:00Z"),
        )
        .unwrap();
        let input = json!({"session_id": "s1", "transcript_path": t}).to_string();
        europenny_sessions::mark(&data, input.as_bytes(), "2026-12-10T12:00:00.000Z", false)
            .unwrap();
        let ov = call(&s, "overview", json!({}));
        assert!(
            ov.text
                .contains("sessions: 1 registrations waiting for a sweep"),
            "{}",
            ov.text
        );
        let q = call(&s, "session_queue", json!({}));
        assert!(
            !q.is_error && q.text.contains("1 sessions unread, 0 with unread parts"),
            "{}",
            q.text
        );
        assert!(
            q.text.contains("s1") && q.text.contains("new"),
            "{}",
            q.text
        );
        let d = call(
            &s,
            "session_digest",
            json!({"session": "s1", "format": "json"}),
        );
        assert!(!d.is_error, "{}", d.text);
        let v: Value = serde_json::from_str(&d.text).unwrap();
        let stamp = v["stamp"].as_str().unwrap().to_string();
        let n = call(
            &s,
            "session_note",
            json!({"session": "s1", "stamp": stamp,
            "resolutions": [{"area": "wohnen", "kind": "decision", "topic": "stay-or-move", "text": "The person stays.", "quote": "Wir bleiben noch ein Jahr hier.", "position": 1}]}),
        );
        assert!(!n.is_error, "{}", n.text);
        assert!(n.text.contains("1 recorded"), "{}", n.text);
        let l = call(&s, "decisions", json!({"area": "wohnen"}));
        assert!(
            l.text.contains("Wir bleiben noch ein Jahr hier."),
            "{}",
            l.text
        );
        assert!(
            l.text.contains("every registered session is read"),
            "{}",
            l.text
        );
        // The spool file is still there until a sweep; the queue says read.
        europenny_sessions::sweep(&data, "2026-12-18T10:00:00.000Z", false).unwrap();
        let ov = call(&s, "overview", json!({}));
        assert!(!ov.text.contains("sessions:"), "{}", ov.text);
        // The session goes on: partly read, from the next message on.
        let mut f = std::fs::OpenOptions::new().append(true).open(&t).unwrap();
        std::io::Write::write_all(
            &mut f,
            format!(
                "\n{}\n",
                typed("Und der Keller bleibt auch.", "2026-12-10T10:00:00Z")
            )
            .as_bytes(),
        )
        .unwrap();
        drop(f);
        europenny_sessions::sweep(&data, "2026-12-18T11:00:00.000Z", false).unwrap();
        let q = call(&s, "session_queue", json!({}));
        assert!(
            q.text.contains("0 sessions unread, 1 with unread parts")
                && q.text.contains("unread part: noted up to message 1"),
            "{}",
            q.text
        );
        let qj: Value =
            serde_json::from_str(&call(&s, "session_queue", json!({"format": "json"})).text)
                .unwrap();
        assert_eq!(qj["partly_read"], 1);
        let ov = call(&s, "overview", json!({}));
        assert!(
            ov.text.contains("0 unread, 1 with unread parts"),
            "{}",
            ov.text
        );
        // Without an area: one line per area, and the coverage.
        let l = call(&s, "decisions", json!({}));
        assert!(
            l.text
                .contains("  wohnen: 1 current, 0 proposed, newest 2026-12-10")
                && !l.text.contains("Wir bleiben"),
            "{}",
            l.text
        );
        assert!(
            l.text.contains("0 unread, 1 with unread parts"),
            "{}",
            l.text
        );
        let l = call(&s, "decisions", json!({"all_areas": true}));
        assert!(
            l.text.contains("Wir bleiben noch ein Jahr hier."),
            "{}",
            l.text
        );
        let c = call(
            &s,
            "decision_confirm",
            json!({"id": "d-00", "answer": "maybe"}),
        );
        assert!(c.is_error && c.text.contains("yes or no"), "{}", c.text);
        let c = call(
            &s,
            "decision_confirm",
            json!({"id": "d-0000", "answer": "yes"}),
        );
        assert!(c.is_error, "{}", c.text);
        // The profiles: no note in read-only, no confirm in unattended.
        s.profile = ToolProfile::ReadOnly;
        let e = call(
            &s,
            "session_note",
            json!({"session": "s1", "stamp": "x", "nothing": true}),
        );
        assert!(e.is_error && e.text.contains("not available"), "{}", e.text);
        assert!(!call(&s, "decisions", json!({})).is_error);
        s.profile = ToolProfile::Unattended;
        let e = call(
            &s,
            "decision_confirm",
            json!({"id": "d-0000", "answer": "yes"}),
        );
        assert!(e.is_error && e.text.contains("not available"), "{}", e.text);
        assert_eq!(size(Some(10)), "1 KB");
        assert_eq!(size(Some(3 * 1024 * 1024)), "3.0 MB");
        assert_eq!(size(None), "size unknown");
    }
}

#[cfg(test)]
mod project_tests {
    use super::*;
    use crate::context::{BankCache, ServerRun, Settings, ToolProfile};
    use crate::tools::{call_tool, listed_tool_definitions};
    use serde_json::{Map, Value};

    fn call(s: &Settings, name: &str, args: Value) -> crate::tools::ToolOutput {
        let cache = BankCache::new();
        let run = ServerRun::new();
        let ctx = Ctx {
            settings: s,
            today: chrono::NaiveDate::from_ymd_opt(2026, 12, 19).unwrap(),
            now: "2026-12-19T10:00:00Z".into(),
            cache: &cache,
            run: &run,
        };
        let map = match args {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        call_tool(&ctx, name, Some(&map))
    }

    #[test]
    fn projects_guide_and_profiles() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        std::fs::create_dir_all(data.join("auto/akten")).unwrap();
        let mut s = Settings::new(&data);
        s.db_path = tmp.path().join("missing.db");
        // No project: no overview line.
        let ov = call(&s, "overview", json!({}));
        assert!(!ov.text.contains("projects:"), "{}", ov.text);
        let g = call(&s, "session_guide", json!({}));
        assert!(
            !g.is_error && g.text.contains("Areas here: general, auto"),
            "{}",
            g.text
        );
        // Read-only never creates or changes a project.
        s.profile = ToolProfile::ReadOnly;
        let e = call(
            &s,
            "project_set",
            json!({"action": "create", "slug": "car-purchase", "title": "Next car", "goal": "Choose it."}),
        );
        assert!(e.is_error && e.text.contains("not available"), "{}", e.text);
        assert!(!call(&s, "session_guide", json!({})).is_error);
        assert!(!call(&s, "projects", json!({})).is_error);
        let names: Vec<&str> = listed_tool_definitions(ToolProfile::ReadOnly)
            .iter()
            .map(|d| d.name)
            .collect();
        assert!(names.contains(&"project") && !names.contains(&"project_set"));
        // Unattended sets one up and says what to tell the person; it does
        // not finish one.
        s.profile = ToolProfile::Unattended;
        let c = call(
            &s,
            "project_set",
            json!({"action": "create", "slug": "boat-trip", "title": "Boat trip", "goal": "Plan the boat trip.", "session": "s-u"}),
        );
        assert!(
            !c.is_error
                && c.text
                    .contains("Tell the person in one line: set up project Boat trip (boat-trip)."),
            "{}",
            c.text
        );
        let e = call(
            &s,
            "project_set",
            json!({"action": "change", "slug": "boat-trip", "state": "done"}),
        );
        assert!(
            e.is_error && e.text.contains("the person's call"),
            "{}",
            e.text
        );
        let p = call(&s, "projects", json!({}));
        assert!(
            p.text
                .contains("[new: not yet in a digest the person read]"),
            "{}",
            p.text
        );
        s.profile = ToolProfile::Full;
        let c = call(
            &s,
            "project_set",
            json!({"action": "create", "slug": "car-purchase", "title": "Next car", "goal": "Choose the next car.", "where": ["auto/next"]}),
        );
        assert!(
            !c.is_error && c.text.contains("created project car-purchase"),
            "{}",
            c.text
        );
        assert!(
            call(
                &s,
                "project_set",
                json!({"action": "create", "slug": "../x", "title": "x", "goal": "y"})
            )
            .is_error
        );
        let l = call(&s, "projects", json!({}));
        assert!(
            l.text.contains("car-purchase [active] Next car"),
            "{}",
            l.text
        );
        let card = call(&s, "project", json!({"slug": "car-purchase"}));
        assert!(
            card.text.contains("goal: Choose the next car.")
                && card.text.contains("where: auto/next"),
            "{}",
            card.text
        );
        let e = call(&s, "project", json!({"slug": "boat"}));
        assert!(
            e.is_error && e.text.contains("projects: boat-trip, car-purchase"),
            "{}",
            e.text
        );
        let ov = call(&s, "overview", json!({}));
        assert!(
            ov.text
                .contains("projects: 2 active: boat-trip, car-purchase"),
            "{}",
            ov.text
        );
        let ovj: Value =
            serde_json::from_str(&call(&s, "overview", json!({"format": "json"})).text).unwrap();
        assert_eq!(
            ovj["projects"],
            "projects: 2 active: boat-trip, car-purchase"
        );
        // action is required; create on an existing slug and change on a
        // missing one are refused; a change answers with old and new.
        let e = call(
            &s,
            "project_set",
            json!({"slug": "car-purchase", "goal": "x"}),
        );
        assert!(e.is_error && e.text.contains("action"), "{}", e.text);
        let e = call(
            &s,
            "project_set",
            json!({"action": "create", "slug": "car-purchase", "title": "Next car", "goal": "x"}),
        );
        assert!(
            e.is_error && e.text.contains("exists already"),
            "{}",
            e.text
        );
        let e = call(
            &s,
            "project_set",
            json!({"action": "change", "slug": "boat", "goal": "x"}),
        );
        assert!(
            e.is_error && e.text.contains("no project boat"),
            "{}",
            e.text
        );
        let c = call(
            &s,
            "project_set",
            json!({"action": "change", "slug": "car-purchase", "goal": "Buy it by March."}),
        );
        assert!(
            !c.is_error
                && c.text
                    .contains("goal \"Choose the next car.\" -> \"Buy it by March.\""),
            "{}",
            c.text
        );
        // A candidate the person dismisses; nothing is deleted.
        s.profile = ToolProfile::Unattended;
        let c = call(
            &s,
            "project_set",
            json!({"action": "create", "slug": "car-buying", "title": "Next car", "goal": "x"}),
        );
        assert!(!c.is_error && c.text.contains("candidate"), "{}", c.text);
        let e = call(
            &s,
            "project_set",
            json!({"action": "dismiss", "slug": "car-buying"}),
        );
        assert!(e.is_error, "{}", e.text);
        s.profile = ToolProfile::Full;
        let l = call(&s, "projects", json!({}));
        assert!(l.text.contains("car-buying"), "{}", l.text);
        let d = call(
            &s,
            "project_set",
            json!({"action": "dismiss", "slug": "car-buying", "reason": "the same as car-purchase"}),
        );
        assert!(!d.is_error && d.text.contains("dismissed"), "{}", d.text);
        assert!(
            std::fs::read_to_string(data.join("_europenny/project-candidates.md"))
                .unwrap()
                .contains("- state: \"dismissed\"")
        );
        call(
            &s,
            "project_set",
            json!({"action": "change", "slug": "car-purchase", "state": "done"}),
        );
        call(
            &s,
            "project_set",
            json!({"action": "change", "slug": "boat-trip", "state": "done", "reason": "not a project"}),
        );
        let ov = call(&s, "overview", json!({}));
        assert!(!ov.text.contains("projects:"), "{}", ov.text);
        assert!(
            call(&s, "projects", json!({"all": true}))
                .text
                .contains("ended 2026-12-19: not a project")
        );
        assert!(
            call(&s, "projects", json!({"all": true}))
                .text
                .contains("[done]")
        );
        // The names line is cut with "N more".
        assert_eq!(fit_names(&["a", "b"], 100), "projects: 2 active: a, b");
        let cut = fit_names(&["alpha-project", "beta-project", "gamma-project"], 60);
        assert!(
            cut.ends_with("alpha-project, ... 2 more; see projects") && cut.chars().count() <= 60,
            "{cut}"
        );
        // A registry that does not parse is one overview line.
        std::fs::write(data.join("_europenny/projects.md"), "## Not A Slug\n").unwrap();
        let ov = call(&s, "overview", json!({}));
        assert!(
            ov.text
                .contains("projects: _europenny/projects.md does not parse"),
            "{}",
            ov.text
        );
        // Tool counts per profile.
        assert_eq!(listed_tool_definitions(ToolProfile::Full).len(), 40);
        assert_eq!(listed_tool_definitions(ToolProfile::ReadOnly).len(), 25);
        assert_eq!(listed_tool_definitions(ToolProfile::Unattended).len(), 35);
    }
}
