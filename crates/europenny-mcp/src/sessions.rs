//! The session tools: session_queue, session_digest, session_note,
//! decisions and decision_confirm. The work is done by `europenny_sessions`;
//! this module parses the arguments and renders text or JSON.

use std::fmt::Write as _;

use europenny_sessions::{
    By, DigestRequest, LogDraft, NoteDraft, ResolutionDraft, confirm, coverage, list_decisions,
    note_session, queue_view, session_digest, sessions_config,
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
    let area = json!({"type": "string", "maxLength": 64, "description": "An area: a top-level folder of the data folder (a vault or an index root)."});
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
            description: "The compact text of one queued session's transcript, from the end backwards in pages: the person's typed messages in full with their position, the assistant's last text of each turn shortened, the files written; no tool output, no thinking. Pasted and injected text shows as a note and is never the person's words. Gives the stamp session_note needs. Reads only.",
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
            description: "Store what one read session holds: resolutions (decisions, facts, answers the person stated, each with the position of the typed message and a quote of whole sentences of it; a short message is quoted whole), log lines per area (done, open, files), or nothing: true. Only the person's own typed words count: the assistant's text, pasted or tagged blocks and notifications are refused, and any error refuses the whole note, showing the sentence to send instead. The text is your summary; the quote is what counts. A later statement supersedes an earlier one on the same area and topic. A note never removes a record; one it no longer states is marked. A fact against a document-level sheet value, a short answer with nothing asked before it, a message without time, a very long message and everything from an older-format transcript become proposals. Changes files: _europenny/decisions.md and _europenny/sessions/ (note, area logs, queue).",
            input_schema: schema(
                json!({
                    "session": {"type": "string", "maxLength": 100, "description": "The session read."},
                    "stamp": {"type": "string", "maxLength": 80, "description": "The stamp line of the digest you read; a transcript changed since is refused."},
                    "nothing": {"type": "boolean", "description": "The session held nothing durable."},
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
            description: "What the person decided, stated or answered in past sessions, per area: the current records with the person's quote, date and session (the summary is the reading session's, the quote is what counts), then proposals waiting for the person; with all: true also superseded and rejected ones. Call it with the area of the conversation before advising there; a current decision is not reopened. Says how many sessions are not yet read, or that none are collected. Reads only.",
            input_schema: schema(
                json!({
                    "area": area,
                    "all": {"type": "boolean", "description": "Also superseded and rejected records."},
                }),
                &[],
            ),
            read_only: true,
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
    format: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DecisionsArgs {
    area: Option<String>,
    all: Option<bool>,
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
        "{} sessions not yet read ({} registered, {} read, {} gone, {} of them before they were read)\n",
        unread.len(),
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
        if !l.contains("not yet read") {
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
            !q.is_error && q.text.contains("1 sessions not yet read"),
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
