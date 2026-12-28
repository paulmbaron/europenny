//! Storing what a session understood: `session_note`, `decision_confirm`
//! and the `decisions` listing.
//!
//! The tool's part is the check. A note is refused as a whole, with every
//! reason, unless the session is queued, the transcript is the one the
//! digest showed (its stamp), every quote is whole sentences of the
//! person's own words of the typed message at its position (a short
//! message whole), every area is an area of the data folder and every
//! topic is well formed. Then it is stored under the write lock in a fixed
//! order that a second send of the same note completes: the session's
//! note, the decision records (with one run log line per change), the logs
//! of the areas it touches, the queue. A note never removes or changes a
//! record; only the person (decision_confirm) confirms or rejects one.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;
use std::str::FromStr as _;

use europenny_facts::{FactBase, Level, Value};
use europenny_intake::{IntakeConfig, JournalEntry, JournalLock};
use serde::{Deserialize, Serialize};

use crate::client::Client;
use crate::digest::{not_registered, read_or_archive};
use crate::error::SessionError;
use crate::names::{session_id_problem, topic_problem};
use crate::notefile::{
    NoteLog, NoteResolution, SessionNote, current_blocks, parse_note_file, render_area_log,
    render_note_file,
};
use crate::project::{
    Applied, GENERAL_AREA, NewProject, PROJECT_AREA_PREFIX, Project, ProjectSet, Registry,
    all_areas, apply_set, journal_applied, log_file_name, tell_line, unknown_project,
};
use crate::proof::{
    ContextReader, Problem, ViewCache, archive_source, damaged, hide_in_changes, message_of,
    records_for_view, transcript_source,
};
use crate::queue::{
    Beyond, Coverage, QUEUE_FILE, REWRITTEN, SESSIONS_DIR, State, beyond_noted, load_locked,
    noted_part, queue_view, read_own_file, register, register_from_roots, store_locked,
};
use crate::record::{
    DECISIONS_FILE, DECISIONS_NAME, Kind, Record, RecordState, SETTLES, current_for,
    current_topics, earlier_version, live_for, parse, record_id, render, settle, version_id,
    words_digest,
};
use crate::strand::{
    DueIs, END_AND_OPEN, TakenBack, due_word, is_gone, left_out, line_time, opened_at,
    strands_without, unattended_problem,
};
use crate::transcript::{
    QuoteCheck, SHORT_QUOTE_CHARS, TranscriptFormat, TypedMessage, parse_stamp,
};

/// Named once in a refused note: where the draft format is explained.
pub const GUIDE_HINT: &str =
    "session_guide (europenny session guide) explains the note's fields and the quote rules";

/// The most resolutions or log entries of one note.
pub const MAX_ITEMS: usize = 20;
/// The longest `text`, `done` or `open`.
pub const MAX_TEXT_CHARS: usize = 300;
/// The longest quote.
pub const MAX_QUOTE_CHARS: usize = 500;
/// The longest reference in `settles`: a path, a date, the words, subject
/// and action.
const MAX_SETTLES_CHARS: usize = 1_000;
pub(crate) const NOTES_DIR: &str = "notes";
pub(crate) const LOGS_DIR: &str = "logs";

/// A fact's value as a draft gives it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Scalar {
    Text(String),
    Int(i64),
    Bool(bool),
    /// Refused: money and decimals are given as text.
    Float(f64),
}

/// One resolution of a draft.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolutionDraft {
    pub area: String,
    pub kind: String,
    pub topic: String,
    pub text: String,
    pub quote: String,
    pub position: usize,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub value: Option<Scalar>,
    #[serde(default)]
    pub unit: Option<String>,
    /// The id of a record of the same area this one replaces whatever its
    /// topic: the same decision recorded under another topic name.
    #[serde(default)]
    pub replaces: Option<String>,
    /// The open deadlines the quote settles (paid, cancelled, done), as
    /// [`europenny_facts::named_deadline`] reads them.
    #[serde(default)]
    pub settles: Vec<String>,
    /// The session is not sure that the person decided it: it waits for
    /// their word, whatever the checks say.
    #[serde(default)]
    pub propose: bool,
}

/// One log entry of a draft.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogDraft {
    pub area: String,
    pub done: String,
    #[serde(default)]
    pub open: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
    /// The strand of the project this line belongs to: a short name.
    #[serde(default)]
    pub strand: Option<String>,
    /// Whose turn it is: `me` for the person, else a name. What a later line
    /// leaves out stands; an empty value clears it. So for `due` and `to`.
    #[serde(default)]
    pub waits_for: Option<String>,
    /// A day: a target unless `due_is` says that it binds, which rests on
    /// `quote` or on `source`, a filed paper that states it as a deadline.
    #[serde(default)]
    pub due: Option<String>,
    #[serde(default)]
    pub due_is: DueIs,
    #[serde(default)]
    pub source: Option<String>,
    /// Who it is for.
    #[serde(default)]
    pub to: Option<String>,
    /// The typed message the line rests on: the person's words, or those
    /// that led to the work. It gives the line its time.
    #[serde(default)]
    pub position: Option<usize>,
    /// True: the strand is over, by the person's words in `quote`. False:
    /// its end was wrong, it stands as before.
    #[serde(default)]
    pub ended: Option<bool>,
    /// The person was asked about what unattended runs had noted as open
    /// when they typed this message: it is in this line if it holds.
    #[serde(default)]
    pub hint_settled: bool,
    #[serde(default)]
    pub quote: Option<String>,
}

/// What a session hands over for one session: the same fields over MCP
/// (JSON) and on the command line (TOML).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoteDraft {
    pub session: String,
    /// The stamp the digest printed.
    pub stamp: String,
    #[serde(default)]
    pub nothing: bool,
    #[serde(default)]
    pub resolutions: Vec<ResolutionDraft>,
    #[serde(default)]
    pub log: Vec<LogDraft>,
    /// The reading session's own id: never queued for reading.
    #[serde(default)]
    pub reader_session: Option<String>,
    /// Replace the session's whole note (full profile only): it covers the
    /// transcript again from the first message, a record of the session it
    /// no longer states is marked and the earlier blocks leave the area
    /// logs. Not for adding a missed decision: a normal note adds a record
    /// for an earlier message that has none.
    #[serde(default)]
    pub reread: bool,
    /// Projects this note opens, to note into them in the same call.
    #[serde(default)]
    pub new_projects: Vec<NewProject>,
}

/// One record that changed with a note or an answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Change {
    /// `recorded`, `superseded`, `superseded_on_arrival`, `proposed`,
    /// `completed`, `current_again`, `not_in_latest_note`, `message_gone`, `confirmed`,
    /// `rejected`.
    pub what: String,
    pub id: String,
    pub area: String,
    pub topic: String,
    /// The person's words, and the sentences around them in the message.
    pub quote: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    /// That the sentences around the quote are not shown: nothing shows them
    /// to lie after the chat's boundary.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub withheld: Option<String>,
    /// The time of the typed message, and its session.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stated: Option<String>,
    pub session: String,
    /// The reading session's summary of the record.
    pub text: String,
    /// For a supersession: the record that replaced it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaced_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The profile of the run that made the change: `full` or `unattended`.
    pub writer: String,
}

impl Change {
    /// One line: what, the record, the person's quote with the sentences
    /// around it, date and session, then the reading session's summary.
    pub fn line(&self) -> String {
        let when = self.stated.as_deref().unwrap_or("no time");
        let mut s = format!(
            "{} {} {}/{}: \"{}\" ({}, session {})",
            self.what,
            self.id,
            self.area,
            self.topic,
            europenny_facts::one_line(&self.quote),
            when.get(..10).unwrap_or(when),
            self.session
        );
        if let Some(b) = &self.before {
            let _ = write!(
                s,
                " after the sentence \"{}\"",
                europenny_facts::one_line(b)
            );
        }
        if let Some(a) = &self.after {
            let _ = write!(
                s,
                " before the sentence \"{}\"",
                europenny_facts::one_line(a)
            );
        }
        let _ = write!(
            s,
            "; summary by the reading session: {}",
            europenny_facts::one_line(&self.text)
        );
        if let Some(x) = &self.withheld {
            let _ = write!(s, " ({x})");
        }
        if let Some(b) = &self.replaced_by {
            let _ = write!(s, " (replaced by {b})");
        }
        if let Some(r) = &self.reason {
            let _ = write!(s, " - {}", europenny_facts::one_line(r));
        }
        s
    }
}

/// What a note did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NoteOutcome {
    pub session: String,
    pub nothing: bool,
    pub changes: Vec<Change>,
    /// Resolutions not added: rejected before, the same statement as a
    /// record of another session, or the same words as their record with
    /// only the note's own summary of them changed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub not_added: Vec<String>,
    /// Files written, relative to the data folder.
    pub written: Vec<String>,
    pub warnings: Vec<String>,
    /// Projects the note set up; the session tells the person.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub created_projects: Vec<Project>,
    /// Projects the note declared that were not set up, one line each:
    /// why, where what the note says about them went, and when they become
    /// a project.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub not_created: Vec<String>,
    /// Notes on the projects: siblings, nested paths, what was not taken.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub project_notes: Vec<String>,
    /// The current topics of every area the note wrote to, one line per
    /// area, and a line for each topic it opened beside current ones.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub topics: Vec<String>,
    /// How the strands the note wrote to stand now, one line each.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub strands: Vec<String>,
}

impl NoteOutcome {
    pub fn render_text(&self) -> String {
        let count = |w: &str| self.changes.iter().filter(|c| c.what == w).count();
        let mut s = format!(
            "noted session {}: {}\n",
            self.session,
            if self.nothing {
                "nothing durable".to_string()
            } else {
                format!(
                    "{} recorded, {} superseded, {} proposed, {} kept though not in this note",
                    count("recorded"),
                    count("superseded") + count("superseded_on_arrival"),
                    count("proposed"),
                    count("not_in_latest_note") + count("message_gone")
                )
            }
        );
        for c in &self.changes {
            let _ = writeln!(s, "  {}", c.line());
        }
        for n in &self.not_added {
            let _ = writeln!(s, "  not added: {}", europenny_facts::one_line(n));
        }
        if count("proposed") > 0 {
            s.push_str("  a proposal waits for the person: put it to them; decision_confirm only on their explicit word\n");
        }
        let _ = writeln!(s, "written: {}", self.written.join(", "));
        for w in &self.warnings {
            let _ = writeln!(s, "warning: {}", europenny_facts::one_line(w));
        }
        for h in &self.not_created {
            let _ = writeln!(s, "not set up: {}", europenny_facts::one_line(h));
        }
        for n in &self.project_notes {
            let _ = writeln!(s, "note: {}", europenny_facts::one_line(n));
        }
        for p in &self.created_projects {
            let _ = writeln!(s, "{}", tell_line(p));
        }
        for l in self.topics.iter().chain(&self.strands) {
            let _ = writeln!(s, "{}", europenny_facts::one_line(l));
        }
        s
    }
}

/// Whether a value text agrees with a sheet's value. Numbers compare as
/// decimals (a comma as the decimal mark is read), dates as dates, text
/// ignoring case; units must agree when both are given.
pub fn agrees(sheet: &Value, sheet_unit: Option<&str>, given: &str, unit: Option<&str>) -> bool {
    if let (Some(a), Some(b)) = (sheet_unit, unit)
        && !a.trim().eq_ignore_ascii_case(b.trim())
    {
        return false;
    }
    let g = given.trim();
    match sheet {
        Value::Number(d) => {
            let t: String = g.chars().filter(|c| !c.is_whitespace()).collect();
            let t = if t.contains(',') && !t.contains('.') {
                t.replace(',', ".")
            } else {
                t
            };
            rust_decimal::Decimal::from_str(&t).is_ok_and(|x| x == *d)
        }
        Value::Date(d) => europenny_facts::parse_iso_date(g) == Some(*d),
        Value::Bool(b) => g.eq_ignore_ascii_case(if *b { "true" } else { "false" }),
        Value::Text(t) => t.trim().to_lowercase() == g.to_lowercase(),
        other => other.to_string().trim().to_lowercase() == g.to_lowercase(),
    }
}

/// Why a stated fact is not applied: the sheet's document-level value for
/// the same subject and key differs.
fn sheet_disagrees(
    fb: &FactBase,
    subject: &str,
    key: &str,
    value: &str,
    unit: Option<&str>,
) -> Option<String> {
    let card = fb.card(subject).ok()?;
    let canon = fb.canonical_key(subject, key);
    card.facts
        .iter()
        .find(|f| f.key == canon && f.level == Level::Document)
        .filter(|f| !agrees(&f.value, f.unit.as_deref(), value, unit))
        .map(|f| {
            format!(
                "the sheet {} states {}{} for {subject}.{canon} (level document); the person said {value}{}",
                f.sheet,
                f.value,
                f.unit.as_deref().map(|u| format!(" {u}")).unwrap_or_default(),
                unit.map(|u| format!(" {u}")).unwrap_or_default()
            )
        })
}

fn scalar_text(s: &Scalar) -> Result<String, String> {
    match s {
        Scalar::Text(t) => Ok(t.trim().to_string()),
        Scalar::Int(i) => Ok(i.to_string()),
        Scalar::Bool(b) => Ok(b.to_string()),
        Scalar::Float(_) => Err(
            "give a decimal value as text, for example \"512.40\"; a floating point number is not exact".into(),
        ),
    }
}

/// Checks of a text field: present, one line once collapsed, at most `max`.
fn text_problem(what: &str, t: &str, max: usize) -> Option<String> {
    if t.trim().is_empty() {
        Some(format!("{what} is empty"))
    } else if t.chars().count() > max {
        Some(format!("{what} is longer than {max} characters"))
    } else {
        None
    }
}

/// The draft's problems that need no file: ids, counts, lengths, kinds,
/// topics. A pure decision.
pub fn draft_problems(d: &NoteDraft) -> Vec<String> {
    let mut p = Vec::new();
    p.extend(session_id_problem(&d.session));
    if let Some(r) = &d.reader_session {
        p.extend(session_id_problem(r).map(|e| format!("reader_session: {e}")));
        if *r == d.session {
            p.push("reader_session is the session being noted; a run never notes itself".into());
        }
    }
    if d.stamp.trim().is_empty() {
        p.push("stamp is missing: give the stamp line of the digest you read".into());
    }
    if d.nothing && (!d.resolutions.is_empty() || !d.log.is_empty()) {
        p.push("nothing: true goes without resolutions and log".into());
    }
    if !d.nothing && d.resolutions.is_empty() && d.log.is_empty() {
        p.push("give resolutions, log, or nothing: true".into());
    }
    if d.new_projects.len() > MAX_ITEMS {
        p.push(format!("at most {MAX_ITEMS} new projects"));
    }
    if d.resolutions.len() > MAX_ITEMS || d.log.len() > MAX_ITEMS {
        p.push(format!(
            "at most {MAX_ITEMS} resolutions and {MAX_ITEMS} log entries"
        ));
    }
    for (i, r) in d.resolutions.iter().enumerate() {
        let at = format!(
            "resolution {} ({})",
            i + 1,
            europenny_facts::one_line(&r.topic)
        );
        let kind = Kind::parse(&r.kind);
        if kind.is_none() {
            p.push(format!("{at}: kind must be decision, fact or answer"));
        }
        p.extend(topic_problem(&r.topic).map(|e| format!("{at}: {e}")));
        p.extend(text_problem("text", &r.text, MAX_TEXT_CHARS).map(|e| format!("{at}: {e}")));
        p.extend(text_problem("quote", &r.quote, MAX_QUOTE_CHARS).map(|e| format!("{at}: {e}")));
        if r.position == 0 {
            p.push(format!("{at}: position counts from 1"));
        }
        let fact_fields =
            r.subject.is_some() || r.key.is_some() || r.value.is_some() || r.unit.is_some();
        if fact_fields && kind != Some(Kind::Fact) {
            p.push(format!(
                "{at}: subject, key, value and unit belong to a fact"
            ));
        }
        if fact_fields && !r.settles.is_empty() {
            p.push(format!(
                "{at}: settles goes without subject, key, value and unit; note the fact as a resolution of its own"
            ));
        }
        if r.settles.len() > MAX_ITEMS {
            p.push(format!("{at}: settles names at most {MAX_ITEMS}"));
        }
        for x in &r.settles {
            p.extend(text_problem("settles", x, MAX_SETTLES_CHARS).map(|e| format!("{at}: {e}")));
        }
        if let Some(k) = &r.key
            && !europenny_facts::valid_key(k)
        {
            p.push(format!(
                "{at}: key `{}` must use lowercase letters, digits, `_`, `-` and `.` only",
                europenny_facts::one_line(k)
            ));
        }
        for (what, v) in [("subject", &r.subject), ("unit", &r.unit)] {
            if let Some(v) = v {
                p.extend(text_problem(what, v, 120).map(|e| format!("{at}: {e}")));
            }
        }
        if let Some(v) = &r.value {
            match scalar_text(v) {
                Ok(t) => p.extend(text_problem("value", &t, 200).map(|e| format!("{at}: {e}"))),
                Err(e) => p.push(format!("{at}: {e}")),
            }
        }
        let complete = r.subject.is_some() && r.key.is_some() && r.value.is_some();
        if r.value.is_some() && !complete {
            p.push(format!("{at}: a fact's value needs its subject and key"));
        }
    }
    for (i, l) in d.log.iter().enumerate() {
        let at = format!("log {} ({})", i + 1, europenny_facts::one_line(&l.area));
        p.extend(text_problem("done", &l.done, MAX_TEXT_CHARS).map(|e| format!("{at}: {e}")));
        if let Some(o) = &l.open {
            p.extend(text_problem("open", o, MAX_TEXT_CHARS).map(|e| format!("{at}: {e}")));
        }
        if l.files.len() > MAX_ITEMS {
            p.push(format!("{at}: at most {MAX_ITEMS} files"));
        }
        for f in &l.files {
            p.extend(text_problem("a file", f, 256).map(|e| format!("{at}: {e}")));
        }
        if let Some(q) = &l.quote {
            p.extend(text_problem("quote", q, MAX_QUOTE_CHARS).map(|e| format!("{at}: {e}")));
        }
        p.extend(
            crate::strand::line_problems(l)
                .into_iter()
                .map(|e| format!("{at}: {e}")),
        );
    }
    let mut seen = BTreeSet::new();
    for l in &d.log {
        if !seen.insert((&l.area, &l.strand, l.position)) {
            // Said apart: the two lines are most often an end and new work.
            if l.strand.is_some() {
                p.push(format!(
                    "log: the strand {} of {} has two lines on one message; give one: {}",
                    europenny_facts::one_line(l.strand.as_deref().unwrap_or_default()),
                    europenny_facts::one_line(&l.area),
                    crate::strand::END_AND_OPEN
                ));
                continue;
            }
            p.push(format!(
                "log: the area {} appears twice; give one entry per area, and one per strand of a project and message",
                europenny_facts::one_line(&l.area)
            ));
        }
    }
    p
}

fn decisions_path(data: &Path) -> std::path::PathBuf {
    data.join("_europenny").join(DECISIONS_NAME)
}

/// The decision records; a missing file is empty. A file that does not
/// parse is an error that stops every write.
pub fn read_records(data: &Path) -> Result<Vec<Record>, SessionError> {
    match read_own_file(&decisions_path(data))? {
        None => Ok(Vec::new()),
        Some(t) => parse(&t).map_err(|e| {
            SessionError::not_parsed(DECISIONS_FILE, &e, format!(
                "{DECISIONS_FILE} does not have the shape europenny writes ({e}); it is not overwritten - undo the hand edit or move the file away"
            ))
        }),
    }
}

/// The deadlines the person's current words settle, each with the words, the
/// date, the chat and the record: derived from the records on every read, so
/// a later statement on the same matter ends it like any other.
pub fn settled_deadlines(
    data: &Path,
) -> Result<Vec<(europenny_facts::DeadlineRef, String)>, SessionError> {
    let mut out = Vec::new();
    for r in read_records(data)? {
        if r.state == RecordState::Current {
            let when = r.stated.as_deref().unwrap_or("no time");
            let by = format!(
                "the person: \"{}\" ({}, chat {}, {})",
                europenny_facts::one_line(&r.quote),
                when.get(..10).unwrap_or(when),
                r.session,
                r.id
            );
            out.extend(r.settles().into_iter().map(|d| (d, by.clone())));
        }
    }
    Ok(out)
}

/// What each reference of `settles` names among the deadlines the papers
/// state as open, one per line; a reference that does not fit is a problem.
fn settles_value(
    cfg: &IntakeConfig,
    fb: Result<&FactBase, &String>,
    given: &[String],
) -> Result<String, Vec<String>> {
    let read = |e: String| vec![format!("settles cannot be checked: {e}")];
    let fb = fb.map_err(|e| read(e.clone()))?;
    let index = europenny_facts::IndexBase::load(&cfg.data_dir, &cfg.facts)
        .map_err(|e| read(e.to_string()))?;
    let stated = europenny_facts::stated_deadlines(fb, &index);
    let (mut named, mut problems) = (Vec::new(), Vec::new());
    for g in given {
        match europenny_facts::named_deadline(&stated, g) {
            Ok(d) => named.push(d.stored()),
            Err(e) => problems.push(e),
        }
    }
    let mut seen = BTreeSet::new();
    named.retain(|d| seen.insert(d.clone()));
    if problems.is_empty() {
        Ok(named.join("\n"))
    } else {
        Err(problems)
    }
}

/// One line per record superseded now whose deadlines no current record
/// settles: they are open again.
fn opened_again(all: &[Record], cs: &[Change]) -> Vec<String> {
    let still: Vec<_> = all
        .iter()
        .filter(|r| r.state == RecordState::Current)
        .flat_map(Record::settles)
        .collect();
    let gone = |c: &Change| all.iter().find(|r| r.id == c.id && c.what == "superseded");
    cs.iter()
        .filter_map(gone)
        .flat_map(|r| r.settles().into_iter().map(move |d| (d, &r.id)))
        .filter(|(d, _)| !still.iter().any(|s| s.is_one_with(d)))
        .map(|(d, id)| {
            format!("open again: {d} (settled by {id}, now superseded); if it is still settled, send the note again with it in settles")
        })
        .collect()
}

pub(crate) fn note_path(data: &Path, session: &str) -> std::path::PathBuf {
    data.join("_europenny")
        .join(SESSIONS_DIR)
        .join(NOTES_DIR)
        .join(format!("{session}.md"))
}

/// Every block of every note file that still speaks (see
/// [`current_blocks`]), and how many files could not be read. A file a
/// newer version wrote is an error: a log made without it would lose it.
pub(crate) fn read_notes(data: &Path) -> Result<(Vec<SessionNote>, usize), SessionError> {
    let dir = data.join("_europenny").join(SESSIONS_DIR).join(NOTES_DIR);
    let mut out = Vec::new();
    let mut bad = 0;
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Ok((out, 0));
    };
    for e in rd.filter_map(Result::ok) {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".md") {
            continue;
        }
        match read_own_file(&e.path())
            .ok()
            .flatten()
            .map(|t| parse_note_file(&t))
        {
            Some(Ok(blocks)) => out.extend(current_blocks(blocks)),
            Some(Err(why)) if europenny_facts::is_newer_data(&why) => {
                return Err(SessionError::refused(europenny_facts::newer_version(
                    &note_file(&name),
                    &why,
                )));
            }
            _ => bad += 1,
        }
    }
    Ok((out, bad))
}

/// The messages the strand lines of `notes` rest on that were taken back
/// since ([`crate::archive::taken_back`]).
pub(crate) fn taken_back_in(data: &Path, notes: &[SessionNote]) -> TakenBack {
    let with = |n: &&SessionNote| n.log.iter().any(|l| l.strand.is_some());
    let sessions = notes.iter().filter(with).map(|n| n.session.as_str());
    crate::archive::taken_back(data, &sessions.collect())
}

/// One log line of a session note: what a chat did in an area and what it
/// left open. The session's words, never the person's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LogLine {
    pub area: String,
    /// When it was said: the time of the chat.
    pub at: String,
    pub session: String,
    pub done: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open: Option<String>,
    /// The strand of the project it belongs to, and how that stands now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strand: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strand_state: Option<String>,
}

/// Every log line of the notes that still speak, and how many note files
/// could not be read.
pub fn log_lines(data: &Path) -> Result<(Vec<LogLine>, usize), SessionError> {
    let (notes, unreadable) = read_notes(data)?;
    let gone = taken_back_in(data, &notes);
    let all = strands_without(&notes, &gone);
    let state = |n: &SessionNote, l: &NoteLog, at: &str| {
        if l.strand.is_some() && is_gone(&gone, n, l) {
            return Some("line not counted: its message was taken back".to_string());
        }
        let project = l.area.strip_prefix(PROJECT_AREA_PREFIX)?;
        let s = all
            .iter()
            .find(|s| s.project == project && Some(&s.name) == l.strand.as_ref())?;
        let day = crate::strand::day(&s.last);
        let state = match (&s.ended_on, s.last == at) {
            (Some(on), _) => format!("ended {on}"),
            (None, true) => "open".to_string(),
            (None, false) => format!("open, newest line {day}"),
        };
        Some(match l.unattended {
            true => format!("{state}; line of an unattended run"),
            false => state,
        })
    };
    let lines = notes.iter().flat_map(|n| {
        let state = &state;
        n.log.iter().map(move |l| {
            let at = crate::strand::said_at(n, l);
            LogLine {
                area: l.area.clone(),
                at: at.to_string(),
                session: n.session.clone(),
                done: l.done.clone(),
                open: l.open.clone(),
                strand: l.strand.clone(),
                strand_state: state(n, l, at),
            }
        })
    });
    Ok((lines.collect(), unreadable))
}

/// A note file as it is named to the person.
fn note_file(name: &str) -> String {
    format!("_europenny/{SESSIONS_DIR}/{NOTES_DIR}/{name}")
}

/// The record that `new`, which waits for the person, names in `replaces`
/// and `old`, the same one before this call, did not.
fn would_replace<'a>(old: &Record, new: &'a Record) -> Option<&'a str> {
    let x = new.replaces.as_deref()?;
    (new.state == RecordState::Proposed && old.replaces.as_deref() != Some(x)).then_some(x)
}

/// What changed between the records before and after: states, flags and
/// records this call added (`new_ids`), with the reasons given.
fn changes(
    before: &BTreeMap<String, Record>,
    after: &[Record],
    new_ids: &BTreeSet<String>,
    writer: By,
) -> Vec<Change> {
    let mut out = Vec::new();
    for r in after {
        let old = before.get(&r.id);
        let new = new_ids.contains(&r.id);
        let mut whats: Vec<&str> = Vec::new();
        if new {
            whats.push(match r.state {
                RecordState::Proposed => "proposed",
                RecordState::Current => "recorded",
                RecordState::Superseded => "superseded_on_arrival",
                RecordState::Rejected => continue,
            });
        } else if let Some(o) = old {
            match (o.state, r.state) {
                (a, b) if a == b => {}
                (_, RecordState::Rejected) => whats.push("rejected"),
                (RecordState::Proposed | RecordState::Rejected, _) => whats.push("confirmed"),
                (RecordState::Current, RecordState::Superseded) => whats.push("superseded"),
                (RecordState::Superseded, RecordState::Current) => whats.push("current_again"),
                _ => {}
            }
            if o.settles() != r.settles() || would_replace(o, r).is_some() {
                whats.push("completed");
            }
            if o.confirmed.is_none() && r.confirmed.is_some() && !whats.contains(&"confirmed") {
                whats.push("confirmed");
            }
            // One line for both marks; on a superseded record the second
            // is kept without one.
            if o.message_gone.is_none()
                && r.message_gone.is_some()
                && matches!(r.state, RecordState::Current | RecordState::Proposed)
            {
                whats.push("message_gone");
            } else if !o.not_in_latest_note && r.not_in_latest_note {
                whats.push("not_in_latest_note");
            }
        }
        let list = |r: &Record| -> String {
            let all: Vec<String> = r.settles().iter().map(ToString::to_string).collect();
            all.join("; ")
        };
        for what in whats {
            // Which deadlines it closes, in full: the note may have named
            // them by the file alone.
            let closes = Some(list(r)).filter(|l| !l.is_empty()).map(|l| match what {
                "proposed" => format!("would settle {l}"),
                _ => format!("settles {l}"),
            });
            out.push(Change {
                what: what.into(),
                id: r.id.clone(),
                area: r.area.clone(),
                topic: r.topic.clone(),
                quote: r.quote.clone(),
                before: r.before.clone(),
                after: r.after.clone(),
                withheld: None,
                stated: r.stated.clone(),
                session: r.session.clone(),
                text: r.text.clone(),
                replaced_by: (r.state == RecordState::Superseded)
                    .then(|| r.superseded_by.clone())
                    .flatten(),
                reason: match what {
                    "proposed" | "recorded" | "superseded_on_arrival" if new => {
                        let reasons: Vec<String> = r
                            .proposal_reason
                            .clone()
                            .filter(|_| what == "proposed")
                            .into_iter()
                            .chain(
                                r.previous
                                    .as_ref()
                                    .and_then(|p| before.get(p))
                                    .and_then(|p| version_reason(p, r)),
                            )
                            .chain(joined_reason(before, after, r))
                            .chain(closes.filter(|_| what != "superseded_on_arrival"))
                            .collect();
                        (!reasons.is_empty()).then(|| reasons.join("; "))
                    }
                    "completed" => {
                        let was = old.map(list).filter(|w| !w.is_empty());
                        let was = was.map_or(String::new(), |w| format!(", before: {w}"));
                        let closes = format!("{}{was}", list(r));
                        // A waiting record closes and replaces nothing yet.
                        let (mut would, mut stays) = (Vec::new(), Vec::new());
                        if old.is_some_and(|o| o.settles() != r.settles()) {
                            would.push(format!("would settle {closes}"));
                            stays.push("the deadline stays open".to_string());
                        }
                        if let Some(x) = old.and_then(|o| would_replace(o, r)) {
                            would.push(format!("would replace {x}"));
                            stays.push(format!("{x} stays as it is"));
                        }
                        Some(match r.state {
                            RecordState::Proposed => format!(
                                "{}; it waits for the person's yes, and until then {}",
                                would.join("; "),
                                stays.join(" and ")
                            ),
                            _ => format!("settles {closes}"),
                        })
                    }
                    "confirmed" => {
                        let closes = closes.filter(|_| r.state == RecordState::Current);
                        let all: Vec<String> = joined_reason(before, after, r)
                            .into_iter()
                            .chain(closes)
                            .collect();
                        (!all.is_empty()).then(|| all.join("; "))
                    }
                    "superseded" => joined_reason(before, after, r),
                    "not_in_latest_note" => {
                        Some("the latest note of its session no longer states it; it stays".into())
                    }
                    "message_gone" => Some(crate::proof::MESSAGE_GONE.into()),
                    "current_again" => r
                        .message_gone
                        .as_ref()
                        .map(|_| crate::proof::MESSAGE_GONE.into()),
                    _ => None,
                },
                writer: writer.as_str().into(),
            });
        }
    }
    out
}

/// One run log line per change. A change an unattended run made carries
/// `by:unattended`, so the digest lists it under its own heading.
fn journal_changes(lock: &JournalLock, session: &str, cs: &[Change]) -> Vec<String> {
    cs.iter()
        .filter_map(|c| {
            let mut e = JournalEntry::new("decision", &c.what)
                .id(c.id.clone())
                .id(session.to_string());
            if c.writer == By::Unattended.as_str() {
                e = e.id(UNATTENDED_MARK.to_string());
            }
            lock.note(&e.detail(c.line()))
        })
        .collect()
}

/// The run log id that marks a change made by an unattended run.
pub const UNATTENDED_MARK: &str = "by:unattended";

/// The profile of the run that writes a note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum By {
    Full,
    Unattended,
}

impl By {
    pub fn as_str(self) -> &'static str {
        match self {
            By::Full => "full",
            By::Unattended => "unattended",
        }
    }
}

/// Why a quote waits for the person when a question of a few words follows
/// it. Like every reason only shown, never compared with a stored one:
/// versions up to 0.1.4 wrote others, for other questions.
pub const QUESTION_FOLLOWS: &str = "a short question after it may ask for a yes to it";

/// Why a record waits that the session sent with `propose`.
pub const NOT_SURE: &str = "the session that noted it was not sure that the person decided it";

/// How long after its last line a chat counts as live. The session's own call
/// for the digest or the note is such a line, so minutes are plenty; past
/// them a statement may wait for a yes it did not need, the safe side.
const LIVE_MINUTES: i64 = 5;

/// Whether the person is there to put a wrong reading right: an attended run
/// notes a chat that is live. Then the session, which has the whole chat
/// before it, judges alone what a question after a statement means. A chat
/// read later, at the first setup for example, and every unattended run get
/// one check more ([`QUESTION_FOLLOWS`]). One that ended within
/// [`LIVE_MINUTES`] and is noted from another chat counts as live too. A
/// pure decision.
fn person_there(by: By, last: Option<&str>, now: &str) -> bool {
    by == By::Full
        && chrono::DateTime::parse_from_rfc3339(now)
            .is_ok_and(|n| crate::live::written_within(last, n.to_utc(), LIVE_MINUTES))
}

/// The sentences directly before and after a quote, taken by the tool.
type Context = (Option<String>, Option<String>);

/// Why a resolution's quote cannot stand (`Err`), or the sentences around
/// it; the reasons it must wait for the person are added to `reasons`.
/// `there`: see [`person_there`]. A pure decision on the message.
fn quote_problem(
    m: &crate::transcript::TypedMessage,
    client: Client,
    there: bool,
    quote: &str,
    reasons: &mut Vec<String>,
) -> Result<Context, String> {
    let position = m.position;
    let context = match m.check_quote(quote) {
        QuoteCheck::NotFound => Err(format!(
            "the quote is not in the person's own words of message {position} (quotes are compared exactly, whitespace aside; the assistant's text, pasted and tagged blocks and notifications are never a source)"
        )),
        QuoteCheck::Question => Err(format!(
            "the quote ends with a question mark: a question is not a decision; quote the sentence of message {position} that answers it"
        )),
        QuoteCheck::QuoteWhole { message } => Err(format!(
            "message {position} is short ({} characters): quote it whole (questions it closes with left out), so that nothing it says is left out: \"{}\"",
            message.chars().count(),
            europenny_facts::one_line(&message)
        )),
        QuoteCheck::TooShort => Err(format!(
            "a quote under {SHORT_QUOTE_CHARS} characters is accepted only as a whole message; quote the whole sentences of message {position}"
        )),
        QuoteCheck::NotWholeSentences { enclosing }
            if enclosing.chars().count() > MAX_QUOTE_CHARS =>
        {
            Err(format!(
                "the quote is not whole sentences of message {position}, and the sentences around it have {} characters: too long for a quote (at most {MAX_QUOTE_CHARS}). Ask the person, and quote their answer",
                enclosing.chars().count()
            ))
        }
        QuoteCheck::NotWholeSentences { enclosing } => Err(format!(
            "the quote is not whole sentences of message {position}; a part of a sentence can say the opposite of the whole. The sentences around it: \"{}\" - send that",
            europenny_facts::one_line(&enclosing)
        )),
        QuoteCheck::PartOfQuestion { question, whole } => Err(format!(
            "{}, and a question is not a decision: nothing in it can be quoted. Ask the person, and quote their answer: \"{}\"",
            if whole {
                format!("message {position} is one question")
            } else {
                format!("the quote is part of a question in message {position}")
            },
            europenny_facts::one_line(&question)
        )),
        QuoteCheck::Interrupted { around } => Err(format!(
            "a pasted or tagged block stands between the person's words in message {position}, so they cannot be quoted whole. Ask the person, and quote their answer: \"{}\"",
            europenny_facts::one_line(&around)
        )),
        QuoteCheck::Whole => Ok((None, None)),
        QuoteCheck::Sentences {
            before,
            after,
            short,
        } => {
            if short && !there {
                reasons.push(QUESTION_FOLLOWS.to_string());
            }
            Ok((
                (!before.is_empty()).then_some(before),
                (!after.is_empty()).then_some(after),
            ))
        }
    }?;
    let q = crate::transcript::collapse(quote).chars().count();
    if q < SHORT_QUOTE_CHARS && m.asked.is_none() {
        reasons.push(format!(
                    "a short answer (\"{}\") with no assistant text before it: what it answers is not known",
                    europenny_facts::one_line(quote.trim())
                ));
    }
    if m.time.is_none() {
        reasons.push(format!(
            "message {position} has no time, so it cannot be ordered against other statements"
        ));
    }
    let own = m.own_chars();
    let most = client.plain_chars();
    if own > most {
        reasons.push(format!(
                    "message {position} has {own} characters of the person's words (more than {most}); a paste the client did not mark cannot be told from typing"
                ));
    }
    Ok(context)
}

/// `slug / strand`, or the slug alone.
fn of_strand(slug: &str, x: &LogDraft) -> String {
    x.strand
        .as_ref()
        .map_or(slug.to_string(), |n| format!("{slug} / {n}"))
}

/// The strand fields of a log line as words, for a line that goes where no
/// strand can be. A pure decision.
fn in_words(x: &LogDraft) -> String {
    let mut out = String::new();
    let kind = match x.due_is {
        DueIs::Unsaid | DueIs::Proposed => "",
        DueIs::Agreed => " (agreed)",
        DueIs::Set => " (set)",
    };
    let quote = x.quote.as_ref().map(|q| format!("\"{}\"", q.trim()));
    for (what, v, after) in [
        (due_word(x.due_is), &x.due, kind),
        ("for", &x.to, ""),
        ("waits for", &x.waits_for, ""),
        ("by the paper", &x.source, ""),
        (
            if x.ended == Some(true) {
                "ended by the person:"
            } else {
                "the person:"
            },
            &quote,
            "",
        ),
    ] {
        if let Some(v) = v.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            out.push_str(&format!("; {what} {v}{after}"));
        }
    }
    out
}

/// The topic a resolution about a project that was not set up gets in the
/// area the note named for it: the slug, then its own topic, cut to the topic length at a word.
/// A pure decision.
pub fn matter_topic(slug: &str, topic: &str) -> String {
    let mut t = format!("{slug}-{topic}");
    while t.len() > crate::names::MAX_TOPIC_CHARS {
        match t.rfind('-') {
            Some(i) if i > 0 => t.truncate(i),
            _ => {
                t.truncate(crate::names::MAX_TOPIC_CHARS);
                break;
            }
        }
    }
    t
}

/// Whether `quote` holds as the person's own words at `position`: the
/// rules of a decision's quote, and none of the reasons that would make a
/// decision a proposal. A pure decision on the message.
pub(crate) fn statement_holds(
    m: Option<&crate::transcript::TypedMessage>,
    client: Client,
    there: bool,
    position: usize,
    quote: &str,
) -> Result<(), String> {
    let Some(m) = m else {
        return Err(format!(
            "there is no typed message at position {position} in the part read"
        ));
    };
    let mut reasons = Vec::new();
    quote_problem(m, client, there, quote, &mut reasons)?;
    match reasons.is_empty() {
        true => Ok(()),
        false => Err(reasons.join("; ")),
    }
}

/// [`statement_holds`] for a `project_set` call: the typed message of the
/// registered session `session`, read from its transcript (or the tool's
/// archive when the transcript is gone).
pub(crate) fn check_statement(
    data: &Path,
    session: Option<&str>,
    position: usize,
    quote: &str,
    (now, by): (&str, By),
) -> Result<(), String> {
    let Some(session) = session else {
        return Err("a quote needs the session it was typed in".into());
    };
    let entry = queue_view(data)
        .map_err(|e| e.to_string())?
        .find(session)
        .cloned()
        .ok_or_else(|| format!("session {session} is not registered"))?;
    let (t, _, _, _) = read_or_archive(data, &entry, &[]).map_err(|e| e.to_string())?;
    statement_holds(
        t.message(position),
        Client::of(&entry.transcript),
        person_there(by, t.last_time.as_deref(), now),
        position,
        quote,
    )
}

/// The message a resolution quotes as this read has it, and what bears on
/// whether what it answers can be compared with a record's.
pub(crate) struct MessageRead<'a> {
    pub msg: Option<&'a crate::transcript::TypedMessage>,
    /// The chat's boundary left out some of the assistant's text before it.
    pub asked_cut: bool,
    /// A chat read whole now that was read from a boundary before: what the
    /// message answered under that boundary.
    pub asked_since: Option<Option<String>>,
}

/// Whether the message changed around the quote that `old` and `new` share:
/// the person's other words in it, or for a short quote what it answers. A
/// difference that only comes from how much of the chat is read is none. A
/// pure decision.
fn evidence_changed(old: &Record, new: &Record, read: &MessageRead) -> bool {
    read.msg.is_some_and(|m| !old.stands_in(&m.own_text()))
        || (old.quote_is_short() && asked_changed(old, new, read))
}

fn asked_changed(old: &Record, new: &Record, read: &MessageRead) -> bool {
    let text = |x: &Option<String>| crate::transcript::collapse(x.as_deref().unwrap_or(""));
    let (o, n) = (text(&old.asked), text(&new.asked));
    if o == n || read.asked_since.as_ref().is_some_and(|s| text(s) == o) {
        return false;
    }
    if read.asked_cut {
        // One of the two is the end of the other, or nothing is known.
        let (o, n) = (o.trim_start_matches("..."), n.trim_start_matches("..."));
        return !o.ends_with(n) && !n.ends_with(o);
    }
    true
}

/// What a note's answer says when a resolution's quote and the words around
/// it are the ones a record holds, but what the note says about them is
/// not: nothing is changed, and that is said. `None` when nothing differs.
/// A pure decision.
fn kept_as_is(old: &Record, new: &Record) -> Option<String> {
    let differs: Vec<&str> = [
        ("area", old.area != new.area),
        ("kind", old.kind != new.kind),
        ("text", old.text != new.text),
        ("subject", old.subject != new.subject),
        ("key", old.key != new.key),
        ("value", old.value != new.value),
        ("unit", old.unit != new.unit),
    ]
    .into_iter()
    .filter_map(|(n, d)| d.then_some(n))
    .collect();
    (!differs.is_empty()).then(|| {
        format!(
            "{} (message {}): the person's words are the ones {} was recorded from, so {} stays as it is; this note's other {} {} not stored",
            new.topic,
            new.position,
            old.id,
            old.id,
            differs.join(", "),
            if differs.len() == 1 { "is" } else { "are" }
        )
    })
}

/// Why a new version took the place of `old`, for its change line: what
/// changed around the same quote, and that a confirmation does not carry
/// over. `None` for other words of an unconfirmed record. A pure function.
fn version_reason(old: &Record, new: &Record) -> Option<String> {
    let same = crate::transcript::collapse(&old.quote) == crate::transcript::collapse(&new.quote);
    let mut why = Vec::new();
    if same {
        why.push(format!(
            "{} changed since {}: a new version of it",
            if old.words_differ(new) {
                "the words around the quote"
            } else {
                "what the message answers"
            },
            old.id
        ));
    }
    if old.confirmed.is_some() {
        why.push(format!(
            "the person confirmed {}, and that does not carry over to these words: ask them whether they hold",
            old.id
        ));
    }
    (!why.is_empty()).then(|| why.join("; "))
}

/// Give `new` its place among the records of the same session, position
/// and topic (its versions). The latest version (the one no other names as
/// earlier) with the same words: `new` is that record (a retry adds
/// nothing), unless the message changed around them ([`evidence_changed`]):
/// then it is a new version like one with other words; when `new` names in
/// `replaces` a record the latest one does not name yet, that record's id is
/// returned for the caller to set (`Ok(Some)`).
/// Other words: a new version after the latest one, which it supersedes;
/// words of an older version that come back are a new version too. A
/// confirmed latest version is not replaced by another sentence of its
/// message while the message (as read now) is unchanged, unless `new` names
/// it in `replaces`. A pure decision on the records.
pub(crate) fn version_of(
    all: &[Record],
    new: &mut Record,
    read: &MessageRead,
) -> Result<Option<String>, String> {
    let versions: Vec<&Record> = all
        .iter()
        .filter(|x| x.session == new.session && x.position == new.position && x.topic == new.topic)
        .collect();
    let get = |id: &str| versions.iter().find(|v| v.id == id).copied();
    let Some(latest) = versions
        .iter()
        .filter(|x| {
            !versions
                .iter()
                .any(|y| earlier_version(y, get).is_some_and(|e| e.id == x.id))
        })
        .max_by(|a, b| crate::record::later(a, b))
        .or(versions.last())
    else {
        return Ok(None);
    };
    let named = new.replaces.as_deref().map(str::trim);
    let same_quote =
        crate::transcript::collapse(&latest.quote) == crate::transcript::collapse(&new.quote);
    if same_quote && !evidence_changed(latest, new, read) {
        new.id = latest.id.clone();
        // The record it names already (not an earlier version of its own).
        let has = latest
            .replaces
            .as_deref()
            .filter(|p| latest.previous.is_some() || !versions.iter().any(|v| v.id == *p));
        return match (named, has) {
            (None, _) => Ok(None),
            (Some(x), _) if x == latest.id => Err(format!(
                "replaces names {x}, the record of this message and topic itself; name the record of another topic it replaces"
            )),
            (Some(x), Some(y)) if x == y => Ok(None),
            (Some(x), None) => Ok(Some(x.to_string())),
            (Some(x), Some(y)) => Err(format!(
                "{} replaces {y} already, and a record replaces one record by name; it does not take {x} as well. Ask the person which one it replaces, or note the other under a topic of its own",
                latest.id
            )),
        };
    }
    if !same_quote
        && latest.confirmed.is_some()
        && named != Some(latest.id.as_str())
        && read
            .msg
            .is_some_and(|m| m.holds_quote(&latest.quote) && latest.stands_in(&m.own_text()))
    {
        return Err(format!(
            "{} was confirmed by the person, and message {} still holds its words unchanged: another sentence of the same message does not replace it. Note that sentence under a topic of its own, or, when the person says it replaces {}, name {} in `replaces`",
            latest.id, new.position, latest.id, latest.id
        ));
    }
    new.previous = Some(latest.id.clone());
    new.id = version_id(
        &new.session,
        new.position,
        &new.topic,
        &new.quote,
        &new.context(),
        &latest.id,
    );
    Ok(None)
}

/// Why a resolution's `replaces` cannot stand: it names no record, or one
/// of another area. A pure decision on the records.
pub(crate) fn replaces_problem(all: &[Record], id: &str, area: &str) -> Option<String> {
    match all.iter().find(|r| r.id == id.trim()) {
        None => Some(format!(
            "replaces names no record {}; the current topics in session_digest and the decisions listing give the ids",
            europenny_facts::one_line(id)
        )),
        Some(r) if r.area != area => Some(format!(
            "replaces names {} of another area ({}); a record replaces only one of its own area ({area})",
            r.id, r.area
        )),
        Some(_) => None,
    }
}

/// Which record of another session states the same as `r` already: the same
/// quote at the same time, from a message with the same words as far as
/// both tell. Such a resolution adds no record of its own.
fn same_elsewhere(all: &[Record], r: &Record) -> Option<usize> {
    all.iter().position(|x| {
        x.session != r.session
            && x.same_statement(r)
            && (x.words.is_none() || r.words.is_none() || x.words == r.words)
    })
}

/// The answer to a resolution (`at`) sent with `propose` about the record
/// `id`, which was decided: it stays, or the one that replaced it is named.
fn doubt_answer(all: &[Record], at: &str, id: &str) -> String {
    let nothing = "sent with propose, nothing of this resolution is stored, also not what it names in replaces or settles";
    match current_for(all, id) {
        Some(c) if c.id == id => format!(
            "{at}: {id} is on record as decided and stays so; {nothing}. If it does not hold, only the person says so (decision_confirm)"
        ),
        Some(c) => format!(
            "{at}: a later statement replaced {id}, and {} counts now; {nothing}",
            c.id
        ),
        None => format!("{at}: a later statement replaced {id}; {nothing}"),
    }
}

/// What is said when the resolution `r` is the record `there` of another
/// session and names one in `replaces` that `there` does not replace: the
/// name is not taken over, and how to give it, when that would be taken.
/// `None` when nothing is lost. A pure decision.
fn dropped_replaces(all: &[Record], there: &Record, r: &Record) -> Option<String> {
    let x = r.replaces.as_deref()?;
    let one = |id: &str| current_for(all, id).map(|c| c.id.as_str());
    if x == there.id
        || there.replaces.as_deref() == Some(x)
        || (one(x).is_some() && one(x) == one(&there.id))
    {
        return None;
    }
    let current = |id: &str| one(id) == Some(id);
    let mut s =
        format!("; that record does not replace {x}, and this note's `replaces` was not stored");
    if there.replaces.is_none()
        && current(x)
        && current(&there.id)
        && all.iter().any(|o| o.id == x && o.area == there.area)
    {
        s.push_str(&format!(
            ": to have it replaced, read session {} again (reread: true, attended) with that resolution naming {x}",
            there.session
        ));
    }
    Some(s)
}

/// The records of a note that act when it is stored: new ones, and ones
/// that are there and name a record in `replaces` only now. Not the note
/// sent again, nor what is not added (rejected before, or another session's
/// record already).
fn acting<'a>(all: &[Record], new: &'a [Record]) -> Vec<&'a Record> {
    new.iter()
        .filter(|r| match all.iter().find(|o| o.id == r.id) {
            Some(o) => r.replaces.is_some() && o.replaces != r.replaces,
            None => !all.iter().any(|x| x.blocks(r)) && same_elsewhere(all, r).is_none(),
        })
        .collect()
}

/// Set the record `r` replaces by name; one written before `previous`
/// existed moves its earlier version there first.
fn set_replaces(r: &mut Record, x: &str) {
    if r.previous.is_none() {
        r.previous = r.replaces.take();
    }
    r.replaces = Some(x.to_string());
}

/// A record as an answer names it: id, topic, quote and date.
fn told(r: &Record) -> String {
    let when = r.when();
    format!(
        "{} ({}: \"{}\", {})",
        r.id,
        r.topic,
        europenny_facts::one_line(&r.quote),
        when.get(..10).unwrap_or(when)
    )
}

/// Why the records a note adds cannot replace what they name: a record that
/// is superseded already (another one took its place, which the writer has
/// not looked at) or that the person rejected, or one that two resolutions
/// of the note name. The note sent again stands, and so does a later version
/// of the record that took its place. A pure decision on the records.
pub(crate) fn stale_replaces(all: &[Record], new: &[Record]) -> Vec<String> {
    let mut settled = all.to_vec();
    settle(&mut settled);
    let mut out = Vec::new();
    let mut named: BTreeMap<&str, &str> = BTreeMap::new();
    for r in acting(all, new) {
        let Some(x) = r.replaces.as_deref() else {
            continue;
        };
        if let Some(first) = named.insert(x, &r.topic) {
            out.push(format!(
                "two resolutions name {x} in `replaces` ({first} and {}), and one record takes its place: name it in the one that does",
                r.topic
            ));
            continue;
        }
        let Some(old) = settled.iter().find(|o| o.id == x) else {
            continue;
        };
        let what = match old.state {
            RecordState::Superseded => "is superseded already",
            RecordState::Rejected => "the person rejected",
            RecordState::Current | RecordState::Proposed => continue,
        };
        let now = live_for(&settled, x);
        if old.same_source(r) || now.is_some_and(|n| n.same_source(r)) {
            continue;
        }
        let advice = match now {
            None => "nothing is current in its place: leave `replaces` out".to_string(),
            // Only a record of its own area can be named.
            Some(n) if n.area != r.area => format!(
                "current for it now is {} of the area {}, and a record replaces only one of its own area: note the resolution there if it replaces that one, else leave `replaces` out",
                told(n),
                n.area
            ),
            Some(n) => format!(
                "current for it now is {}. Look at that one: name {} if this resolution replaces it, else leave `replaces` out",
                told(n),
                n.id
            ),
        };
        out.push(format!(
            "resolution for message {} ({}): replaces names {x}, which {what}; {advice}",
            r.position, r.topic
        ));
    }
    out
}

/// Why the records a note adds cannot stand as they are: together with what
/// they name they would make one decision of two that each have a current
/// record, and one of those would vanish behind the other. A current record
/// that a later version of it takes the place of is not counted. A pure
/// decision on the records.
pub(crate) fn joining_replaces(all: &[Record], new: &[Record]) -> Vec<String> {
    let acting = acting(all, new);
    let mut was = all.to_vec();
    settle(&mut was);
    let mut then = all.to_vec();
    for r in &acting {
        match then.iter_mut().find(|o| o.id == r.id) {
            Some(o) => {
                if let Some(x) = &r.replaces {
                    set_replaces(o, x);
                }
            }
            None => then.push((*r).clone()),
        }
    }
    settle(&mut then);
    let now = |id: &str| current_for(&then, id).map(|c| c.id.clone());
    let mut joined: BTreeMap<String, Vec<&Record>> = BTreeMap::new();
    for r in was
        .iter()
        .filter(|r| r.state == RecordState::Current && !acting.iter().any(|a| a.same_source(r)))
    {
        if let Some(c) = now(&r.id) {
            joined.entry(c).or_default().push(r);
        }
    }
    joined
        .into_iter()
        .filter(|(_, l)| l.len() > 1)
        .map(|(c, l)| {
            let by: Vec<String> = acting
                .iter()
                .filter(|a| now(&a.id).as_ref() == Some(&c))
                .map(|a| format!("message {} ({})", a.position, a.topic))
                .collect();
            // Works for a statement later than both.
            let both = if l.len() == 2 && acting.iter().any(|a| a.id == c && a.replaces.is_some()) {
                ". If both are one matter that this resolution settles, note it without `replaces` first, then read this session again (reread: true, attended) with it naming the other in `replaces`"
            } else {
                ""
            };
            let names: Vec<String> = l.into_iter().map(told).collect();
            format!(
                "resolution for {}: its topic and what it names in `replaces` would make one decision of {} that are current now: {}. Give it the topic of the one it replaces, or a topic of its own with that one in `replaces`{both}",
                by.join(" and "),
                names.len(),
                names.join(" and ")
            )
        })
        .collect()
}

/// Why a record is superseded by one of another topic, for its change line:
/// the names that make the two topics one decision, and the way back when
/// they are two things. `before` is what was there before the change. `None`
/// when they share the topic. A pure function on settled records.
fn joined_reason(
    before: &BTreeMap<String, Record>,
    after: &[Record],
    x: &Record,
) -> Option<String> {
    let c = current_for(after, x.superseded_by.as_deref()?)?;
    if c.replaces.as_deref() == Some(x.id.as_str()) {
        return Some(format!("{} names it in `replaces`", c.id));
    }
    let way = crate::record::joined_by(after, x, c);
    if way.is_empty() {
        return None;
    }
    let steps: Vec<String> = way
        .iter()
        .map(|(by, to)| format!("{} ({}) replaces {} ({})", by.id, by.topic, to.id, to.topic))
        .collect();
    let started = way
        .iter()
        .find(|(by, _)| !before.get(&by.id).is_some_and(Record::counts));
    let back = match started {
        Some((by, _)) => format!("reject {} (decision_confirm)", by.id),
        None => format!(
            "read session {} again (session_note with reread: true, stating its other resolutions too) with {} under a topic of its own, then reject {} (decision_confirm), in this order",
            c.session, c.id, c.id
        ),
    };
    Some(format!(
        "the topics {} and {} are one decision: {}. If they are two things, {back}",
        x.topic,
        c.topic,
        steps.join("; ")
    ))
}

/// What a note's answer says about topics: for each topic it opened in an
/// area that had current topics before (`before`), one line naming them;
/// then, per area it wrote to, the current topics now. No likeness is
/// guessed and nothing is merged: the reading session decides, and a
/// later note names the record it replaces in `replaces`. A pure function.
pub(crate) fn topic_lines(
    before: &BTreeMap<String, Record>,
    all: &[Record],
    new_ids: &BTreeSet<String>,
    stated_now: &BTreeSet<String>,
) -> Vec<String> {
    let earlier: Vec<Record> = before.values().cloned().collect();
    let shown = crate::record::topic_list;
    let mut out = Vec::new();
    let mut opened = BTreeSet::new();
    for r in all.iter().filter(|r| new_ids.contains(&r.id)) {
        if earlier
            .iter()
            .any(|b| b.area == r.area && b.topic == r.topic)
            || !opened.insert((r.area.clone(), r.topic.clone()))
        {
            continue;
        }
        let beside = current_topics(&earlier, &r.area);
        if !beside.is_empty() {
            out.push(format!(
                "new topic {} in {} beside its current topics {}: if it is one of them under another name, ask the person; on their word, read this session again (session_digest, then session_note with reread: true in an attended session) with this resolution naming that id in `replaces`",
                r.topic,
                r.area,
                shown(&beside)
            ));
        }
    }
    let areas: BTreeSet<&str> = all
        .iter()
        .filter(|r| stated_now.contains(&r.id))
        .map(|r| r.area.as_str())
        .collect();
    for a in areas {
        let ts = current_topics(all, a);
        if !ts.is_empty() {
            out.push(format!("current topics in {a}: {}", shown(&ts)));
        }
    }
    out
}

/// An unattended run does not replace what counts: a new record (in
/// `new_ids`) that would supersede a record current `before` (same topic,
/// or named in `replaces`), or that would join it by name to a decision whose
/// current record is another one, waits for the person instead, with why,
/// and the current one stays. Settled again until nothing more is held, since
/// holding one record can make another new one the replacer. A pure
/// decision on the records.
pub(crate) fn hold_unattended_replacements(
    before: &BTreeMap<String, Record>,
    all: &mut [Record],
    new_ids: &BTreeSet<String>,
) {
    loop {
        let displaced: Vec<(String, String)> = all
            .iter()
            .filter(|x| {
                x.state == RecordState::Superseded
                    && before
                        .get(&x.id)
                        .is_some_and(|b| b.state == RecordState::Current)
            })
            .flat_map(|x| {
                let by = x.superseded_by.as_ref().filter(|by| new_ids.contains(*by));
                let now = current_for(all, &x.id).map(|r| &r.id);
                all.iter()
                    .filter(|r| new_ids.contains(&r.id) && r.counts())
                    .filter(|r| match by {
                        Some(by) => r.id == *by,
                        None => {
                            r.replaces.is_some() && current_for(all, &r.id).map(|c| &c.id) == now
                        }
                    })
                    .map(|r| (r.id.clone(), x.id.clone()))
                    .collect::<Vec<_>>()
            })
            .collect();
        let mut held = false;
        for (by, x) in displaced {
            if let Some(r) = all
                .iter_mut()
                .find(|r| r.id == by && r.proposal_reason.is_none())
            {
                r.proposal_reason = Some(format!(
                    "it would replace {x}, which counts, and was written unattended: the person confirms it or not"
                ));
                held = true;
            }
        }
        if !held {
            return;
        }
        settle(all);
    }
}

/// Every stage a note can reach, in order; the projects only when the note
/// opens one. A failure names the stages stored, and sending the same note
/// again finishes it.
fn stage_err(stages: &[&str], done: usize, e: SessionError) -> SessionError {
    let reached = if done == 0 {
        "nothing was stored".to_string()
    } else {
        format!("stored: {}", stages[..done].join(", "))
    };
    SessionError::refused(format!(
        "{reached}; not stored: {} ({e}). Send the same note again to finish it: nothing is stored twice",
        stages[done..].join(", ")
    ))
}

/// Check and store one session's note. See the module docs. `by` is the
/// profile of the run. A note covers the typed messages after the ones the
/// session's notes read before, up to its stamp; it leaves the records and
/// log lines of earlier messages as they are. In the full profile it may
/// also add a record for an earlier message that has none, also when no
/// message is new; the read mark does not move back. `reread: true` (full
/// profile only) replaces the session's note: it covers the transcript from
/// the start again, and a record of the session the note no longer states
/// is marked, never removed.
pub fn note_session(
    cfg: &IntakeConfig,
    d: &NoteDraft,
    now: &str,
    by: By,
) -> Result<NoteOutcome, SessionError> {
    let data = cfg.require_data()?.to_path_buf();
    let mut problems = draft_problems(d);
    if d.reread && by == By::Unattended {
        problems.push(
            "reread: true replaces the session's note and may mark records: only a run of the full profile sends it".into(),
        );
    }
    if by == By::Unattended {
        for (i, l) in d.log.iter().enumerate() {
            problems.extend(unattended_problem(l).map(|e| format!("log {}: {e}", i + 1)));
        }
    }
    if !problems.is_empty() {
        problems.push(GUIDE_HINT.to_string());
        return Err(SessionError::Refused(problems));
    }
    // The start of an id that names one session stands for it, as in the
    // digest. A running session no hook has reported yet is found by its id
    // and registered (under the lock, which is let go again).
    let known = queue_view(&data)?
        .find(&d.session)
        .map(|e| e.session_id.clone());
    let whole;
    let d = match &known {
        Some(id) if *id != d.session => {
            whole = NoteDraft {
                session: id.clone(),
                ..d.clone()
            };
            &whole
        }
        _ => d,
    };
    if known.is_none() {
        register_from_roots(&data, &d.session, now)?
            .ok_or_else(|| not_registered(&d.session, true))?;
        if queue_view(&data)?.find(&d.session).is_none() {
            return Err(SessionError::refused(format!(
                "every typed message of session {} lies before europenny began reading this client's chats, so nothing of it can be noted; to have it read, name the transcripts folder in [sessions] roots of _europenny/europenny.toml",
                d.session
            )));
        }
    }
    // The note is bound to the part of the transcript the digest read: the
    // file may have grown since (a running session grows with every tool
    // call), but those bytes must be unchanged. Checked under the lock.
    let Some((bound, hash)) = parse_stamp(&d.stamp) else {
        return Err(SessionError::refused(format!(
            "the stamp {} is not one session_digest gives (<bytes>:<hash>); read session_digest again and note from that. {GUIDE_HINT}",
            europenny_facts::one_line(&d.stamp)
        )));
    };
    let stamp = format!("{bound}:{hash}");
    // Everything from here is decided on the queue as loaded under the
    // lock: a second reader that waited for it sees what the first stored.
    let lock = JournalLock::acquire(&data)?;
    let mut l = load_locked(&lock)?;
    let entry = match l.queue.entries.iter().find(|e| e.session_id == d.session) {
        Some(e) if e.state == State::Own => {
            return Err(crate::digest::never_read(e));
        }
        Some(e) if e.state == State::Refused => {
            return Err(SessionError::refused(format!(
                "this session is refused ({}); it is never read",
                e.reason
                    .as_deref()
                    .unwrap_or("outside the transcript roots")
            )));
        }
        Some(e) => e.clone(),
        None => return Err(not_registered(&d.session, true)),
    };
    let client = Client::of(&entry.transcript);
    let part = noted_part(&entry);
    let mut marks = vec![bound];
    marks.extend(part.as_ref().map(|(n, _)| *n));
    // The archive as it is under this lock: its furthest point is a mark,
    // so that the read can be compared with it. A problem with it never
    // stops the note; it is a warning.
    let archive = crate::archive::read_archive(&data, &d.session);
    marks.extend(
        archive
            .as_ref()
            .ok()
            .and_then(|a| a.as_ref()?.latest()?.reach())
            .map(|(n, _)| n),
    );
    let (t, st, from_archive, hidden) = read_or_archive(&data, &entry, &marks)?;
    if t.read_bytes < bound || t.hash_at(bound) != Some(hash.as_str()) {
        return Err(SessionError::refused(format!(
            "the transcript has changed since the digest you read: its first {bound} bytes are not the ones the stamp was taken from (now {} bytes); read session_digest again and note from that",
            t.read_bytes
        )));
    }
    // Rewritten (or shrunk) since its last note: positions may have
    // changed, so only a re-read covers it, and its counts start afresh.
    let rewritten = entry.state == State::Rewritten
        || part
            .as_ref()
            .is_some_and(|(n, h)| beyond_noted(&t, *n, h) == Beyond::Rewritten);
    if rewritten && !d.reread {
        return Err(SessionError::refused(format!(
            "{REWRITTEN}. Read session_digest again and send the note with reread: true, covering the whole transcript (full profile)"
        )));
    }
    if let Some((n, _)) = &part
        && !rewritten
        && bound < *n
    {
        return Err(SessionError::refused(format!(
            "the stamp is older than the last note of this session, which read up to message {}; a note never moves the session back. Read session_digest again and note from that",
            entry.read_position.unwrap_or(0)
        )));
    }
    // The same part as the last note read: nothing new to note. A
    // `nothing` note says so and stores nothing; any other is refused, so
    // no block is stored twice.
    let already = !d.reread
        && !rewritten
        && part
            .as_ref()
            .is_some_and(|(n, h)| bound == *n && hash == *h);
    if already && d.nothing && d.new_projects.is_empty() {
        return Ok(NoteOutcome {
            session: d.session.clone(),
            nothing: true,
            changes: Vec::new(),
            not_added: Vec::new(),
            written: Vec::new(),
            warnings: vec![format!(
                "this part of the transcript was noted already (up to message {}): nothing was stored",
                entry.read_position.unwrap_or(0)
            )],
            created_projects: Vec::new(),
            not_created: Vec::new(),
            project_notes: Vec::new(),
            topics: Vec::new(),
            strands: Vec::new(),
        });
    }
    let there = person_there(by, t.last_time.as_deref(), now);
    // The range this note covers: after what earlier notes read, up to
    // the last typed message within the stamp.
    let after = if d.reread {
        0
    } else {
        entry.read_position.unwrap_or(0)
    };
    let to = t
        .messages
        .iter()
        .filter(|m| m.end <= bound)
        .map(|m| m.position)
        .max()
        .unwrap_or(0);
    let note_name = format!("{}.md", d.session);
    let earlier_blocks = match read_own_file(&note_path(&data, &d.session))? {
        None => Vec::new(),
        Some(text) => parse_note_file(&text).map_err(|e| {
            SessionError::not_parsed(&note_file(&note_name), &e, format!(
                "_europenny/{SESSIONS_DIR}/{NOTES_DIR}/{note_name} does not have the shape europenny writes ({e}); it is not overwritten - undo the hand edit or move the file away"
            ))
        })?,
    };
    let mut all = read_records(&data)?;
    // In the full profile a note may add a record for an earlier message,
    // inside the part already noted, that has none (a decision an earlier
    // note missed): checked like any other, it leaves every other record,
    // mark and log line alone. A message that has a record is refused.
    // The same note sent again after a failed stage finds its own records:
    // the last block is this note's, and it added them.
    let resent_block = earlier_blocks
        .last()
        .filter(|b| b.stamp == stamp && b.after_position == after && b.reread == d.reread);
    // A record this note's own earlier send added for an earlier message.
    let resent_own = |x: &Record| {
        resent_block.is_some_and(|b| {
            b.adds_earlier.contains(&x.position) && b.resolutions.iter().any(|n| n.id == x.id)
        })
    };
    // The record of this session in the way of a resolution for the
    // earlier message `pos` (under `topic`, when known), if any.
    let in_the_way = |pos: usize, topic: Option<&str>| -> Option<&Record> {
        all.iter().find(|x| {
            x.session == d.session
                && x.position == pos
                && !(resent_own(x) && topic.is_none_or(|t| x.id == record_id(&d.session, pos, t)))
        })
    };
    // The record of the same words under the same topic, which `settles` is
    // added to: that touches no other record.
    let completes = |r: &ResolutionDraft| {
        let words = crate::transcript::collapse(&r.quote);
        by == By::Full
            && !r.propose
            && !r.settles.is_empty()
            && all.iter().any(|x| {
                x.session == d.session
                    && x.position == r.position
                    && x.topic == r.topic
                    && crate::transcript::collapse(&x.quote) == words
                    && x.rejected.is_none()
                    && (x.key.is_none() || !x.settles().is_empty())
                    && !all.iter().any(|y| y.previous.as_ref() == Some(&x.id))
            })
    };
    // The earlier messages this note means to add a record for; which ones
    // got one is settled after the store.
    let mut adding: BTreeSet<usize> = BTreeSet::new();
    // Projects the note opens, checked like project_set: set up only with
    // evidence the tool checks. One that is not set up is no error: what
    // the note says about it goes to the role's area it names, or to
    // `general`, so nothing is dropped.
    let mut reg = Registry::load(&data)?;
    let mut created: Vec<String> = Vec::new();
    // Slug and the area its lines go to instead.
    let mut not_created: Vec<(String, String)> = Vec::new();
    let mut not_created_lines: Vec<String> = Vec::new();
    let mut project_notes: Vec<String> = Vec::new();
    let mut applied: Vec<(ProjectSet, Applied)> = Vec::new();
    let roles = all_areas(cfg, &[]);
    let cited = if d.new_projects.iter().any(|np| !np.evidence.is_empty()) {
        read_records(&data)?
    } else {
        Vec::new()
    };
    for np in &d.new_projects {
        let slug = np.slug.trim().to_string();
        let fallback = np
            .area
            .as_deref()
            .map(str::trim)
            .unwrap_or(GENERAL_AREA)
            .to_string();
        if !roles.contains(&fallback) || fallback.starts_with(PROJECT_AREA_PREFIX) {
            problems.push(format!(
                "new_projects {slug}: area `{}` is not a role's area; it names where the note goes when the project is not set up: one of {}",
                europenny_facts::one_line(&fallback),
                roles.join(", ")
            ));
            continue;
        }
        // Sent again after a stage failed: this session set it up already.
        if reg.project(&slug).is_some_and(|p| {
            p.title == europenny_facts::one_line(np.title.trim())
                && p.session.as_deref() == Some(d.session.as_str())
        }) {
            continue;
        }
        let mut set = np.as_set(Some(&d.session));
        if !np.evidence.is_empty() {
            // The second sighting is this note's own: a resolution for the
            // project whose quote holds as the person's typed words, with no
            // reason to wait for the person. A log line does not count.
            let own = format!("{PROJECT_AREA_PREFIX}{slug}");
            let sighted = d.resolutions.iter().any(|r| {
                r.area.trim() == own
                    && !r.propose
                    && (r.position > after
                        || (by == By::Full && in_the_way(r.position, None).is_none()))
                    && statement_holds(
                        t.message(r.position).filter(|m| m.end <= bound),
                        client,
                        there,
                        r.position,
                        &r.quote,
                    )
                    .is_ok()
            });
            set.checked.evidence =
                crate::project::evidence_problem(&np.evidence, Some(&d.session), &cited).or_else(
                    || {
                        (!sighted)
                            .then(|| "this session has no decision of the person on it".to_string())
                    },
                );
        }
        if let (Some(q), Some(pos)) = (&np.quote, np.position) {
            set.checked.quote = Some(statement_holds(
                t.message(pos).filter(|m| m.end <= bound),
                client,
                there,
                pos,
                q,
            ));
        }
        match apply_set(&mut reg, &set, now, by) {
            Ok(a) => {
                match &a {
                    Applied::Created { notes } => {
                        created.push(slug.clone());
                        project_notes.extend(notes.iter().map(|n| format!("{slug}: {n}")));
                    }
                    Applied::NotCreated { why } => {
                        not_created_lines.push(crate::project::not_created_line(
                            &slug,
                            Some(&fallback),
                            why,
                        ));
                        not_created.push((slug.clone(), fallback));
                    }
                    Applied::Changed { .. } | Applied::Already => {}
                }
                applied.push((set, a));
            }
            Err(ps) => problems.extend(ps.into_iter().map(|e| format!("new_projects {slug}: {e}"))),
        }
    }
    // A project not set up: its resolutions and log lines go to the area
    // the note named for it, the topic led by its slug, the log line marked.
    let instead = |a: &str| {
        a.strip_prefix(PROJECT_AREA_PREFIX)
            .and_then(|s| not_created.iter().find(|(n, _)| n == s))
            .cloned()
    };
    let resolutions: Vec<ResolutionDraft> = d
        .resolutions
        .iter()
        .map(|r| match instead(&r.area) {
            Some((slug, area)) => ResolutionDraft {
                area,
                topic: matter_topic(&slug, &r.topic),
                ..r.clone()
            },
            None => r.clone(),
        })
        .collect();
    let logs: Vec<LogDraft> = d
        .log
        .iter()
        .map(|x| match instead(&x.area) {
            // No project, no strand: all it says goes on as words.
            Some((slug, area)) => LogDraft {
                area,
                done: match &x.open {
                    Some(_) => format!("[{}] {}", of_strand(&slug, x), x.done.trim()),
                    None => format!("[{}] {}{}", of_strand(&slug, x), x.done.trim(), in_words(x)),
                },
                open: x
                    .open
                    .as_ref()
                    .map(|o| format!("{}{}", o.trim(), in_words(x))),
                files: x.files.clone(),
                strand: None,
                position: None,
                waits_for: None,
                due: None,
                due_is: DueIs::Unsaid,
                hint_settled: false,
                source: None,
                to: None,
                ended: None,
                quote: None,
            },
            None => x.clone(),
        })
        .collect();
    let projects = reg.projects.clone();
    let projects_folder = crate::names::areas(cfg).iter().any(|a| a == "projects");
    let known = all_areas(cfg, &projects);
    let area_problem = |a: &str| {
        (!known.iter().any(|k| k == a)).then(|| match a.strip_prefix(PROJECT_AREA_PREFIX) {
            Some(slug) => unknown_project(slug, &projects),
            None => format!(
                "`{}` is not an area of this data folder; areas: {}{}",
                europenny_facts::one_line(a),
                known.join(", "),
                if projects_folder {
                    " (the top folder named projects is not a role: projects/<slug> are the project areas)"
                } else {
                    ""
                }
            ),
        })
    };
    let older = t.format == TranscriptFormat::NoTypedMarker;
    let mut base: Option<Result<FactBase, String>> = None;
    let ended = t
        .last_time
        .clone()
        .or_else(|| entry.modified.clone())
        .unwrap_or_else(|| now.to_string());
    // What is stored of the text around a quote goes by the boundary of
    // stored context, which can be later than what is read of the chat: then
    // it is taken from `bounded`, the transcript as read from there.
    let mut context_since = hidden.since.clone();
    let mut bounded = None;
    if context_since.is_none() {
        let sc = crate::queue::sessions_config(&data).map_err(|e| e.to_string());
        let sc = sc.as_ref().map_err(String::as_str);
        let since = crate::queue::context_boundary(&data, &entry, sc);
        if since != Ok(None) {
            let mut x = t.clone();
            match &since {
                Ok(Some(s)) => {
                    crate::queue::hide_before(&mut x, s);
                }
                _ => x.messages.clear(),
            }
            bounded = Some(x);
        }
        context_since = since.ok().flatten();
    }
    let mut records: Vec<Record> = Vec::new();
    for (i, r) in resolutions.iter().enumerate() {
        let at = format!("resolution {} ({})", i + 1, r.topic);
        problems.extend(area_problem(&r.area).map(|e| format!("{at}: {e}")));
        let mut reasons: Vec<String> = Vec::new();
        if r.propose {
            reasons.push(NOT_SURE.into());
        }
        if older {
            reasons.push(
                "read from a transcript of the older format, where typed messages are guessed"
                    .into(),
            );
        }
        // With `bounded`, the message with what may be stored of the text
        // before it.
        let later = bounded.as_ref().map(|b| b.message(r.position));
        let msg = t
            .message(r.position)
            .filter(|m| m.end <= bound)
            .map(|m| match later {
                None => m.clone(),
                Some(x) => TypedMessage {
                    asked: x.and_then(|x| x.asked.clone()),
                    ..m.clone()
                },
            });
        let msg = msg.as_ref();
        let mut context: Context = (None, None);
        let earlier = r.position <= after;
        let completed = earlier && completes(r);
        let blocked = if earlier && !completed {
            in_the_way(r.position, Some(&r.topic))
        } else {
            None
        };
        if earlier && by == By::Full && blocked.is_none() {
            adding.insert(r.position);
        }
        match msg {
            _ if earlier && (by != By::Full || blocked.is_some()) => {
                problems.push(format!(
                    "{at}: message {} was noted before: the notes of this session reach message {after}, and a note covers the messages after it; its records stay as they are{}",
                    r.position,
                    match blocked {
                        Some(x) if by == By::Full => format!(
                            " (it has a record, {}, topic {}: a note adds a record for an earlier message only when it has none; settles is added to a record by its own words under its topic)",
                            x.id, x.topic
                        ),
                        _ => String::new(),
                    }
                ));
            }
            None if t.message(r.position).is_some() => problems.push(format!(
                "{at}: message {} lies beyond the part of the transcript the digest read; read session_digest again to quote it",
                r.position
            )),
            None => problems.push(format!(
                "{at}: there is no typed message at position {}; this transcript has {}",
                r.position,
                t.messages.len()
            )),
            Some(m) => match quote_problem(m, client, there, &r.quote, &mut reasons) {
                Ok(c) if later.is_none_or(|x| x.is_some()) => context = c,
                Ok(_) => {}
                Err(e) => problems.push(format!("{at}: {e}")),
            },
        }
        let mut value = r.value.as_ref().and_then(|v| scalar_text(v).ok());
        if !r.settles.is_empty() {
            if by == By::Unattended {
                reasons.push("it closes a deadline and was written unattended".into());
            }
            let fb = base.get_or_insert_with(|| cfg.load_base().map_err(|e| e.to_string()));
            match settles_value(cfg, fb.as_ref(), &r.settles) {
                Ok(v) => value = Some(v),
                Err(ps) => problems.extend(ps.into_iter().map(|e| format!("{at}: {e}"))),
            }
        }
        if let (Some(s), Some(k), Some(v)) = (&r.subject, &r.key, &value) {
            let fb = base.get_or_insert_with(|| cfg.load_base().map_err(|e| e.to_string()));
            let why = match fb {
                Ok(fb) => sheet_disagrees(fb, s, k, v, r.unit.as_deref()),
                Err(e) => Some(format!("the fact sheets could not be read to compare: {e}")),
            };
            reasons.extend(why);
        }
        if let Some(x) = &r.replaces {
            problems.extend(replaces_problem(&all, x, &r.area).map(|e| format!("{at}: {e}")));
        }
        records.push(Record {
            id: record_id(&d.session, r.position, &r.topic),
            area: r.area.clone(),
            topic: r.topic.clone(),
            kind: Kind::parse(&r.kind).unwrap_or(Kind::Decision),
            state: RecordState::Current,
            text: europenny_facts::one_line(r.text.trim()),
            quote: r.quote.trim().to_string(),
            before: context.0,
            after: context.1,
            asked: msg.and_then(|m| m.asked.clone()),
            words: msg.map(|m| words_digest(&m.own_text())),
            context_since: context_since.clone(),
            context_removed: None,
            session: d.session.clone(),
            also_in: Vec::new(),
            position: r.position,
            stated: msg.and_then(|m| m.time.clone()),
            recorded: now.to_string(),
            format: t.format.as_str().to_string(),
            by: by.as_str().to_string(),
            proposal_reason: (!reasons.is_empty()).then(|| reasons.join("; ")),
            confirmed: None,
            rejected: None,
            not_in_latest_note: false,
            message_gone: None,
            message_unchecked: None,
            from: from_archive.as_ref().map(|_| "archive".to_string()),
            subject: r.subject.clone(),
            key: if r.settles.is_empty() {
                r.key.clone()
            } else {
                Some(SETTLES.to_string())
            },
            value,
            unit: r.unit.clone(),
            previous: None,
            replaces: r.replaces.as_ref().map(|x| x.trim().to_string()),
            superseded_by: None,
            withheld: None,
            review: None,
        });
    }
    // Its place among the versions of its message and topic: a rewritten
    // message read again is a new version that replaces the latest one,
    // both kept; the same words again keep their id; a confirmed record
    // stays while its message holds its words.
    let mut name_on: Vec<(String, String)> = Vec::new();
    // Resolutions sent with `propose` about what is on record as decided, by
    // this chat or one it is a copy of, and that record: they change nothing,
    // on that record or another.
    let mut moot: BTreeMap<String, String> = BTreeMap::new();
    // A chat read whole now that was read from a boundary before (the person
    // named its root since): as it was read then.
    let since_then = match (
        entry.read_from.as_ref().and_then(|r| r.since()),
        &hidden.since,
    ) {
        (Some(since), None) => {
            let mut x = t.clone();
            crate::queue::hide_before(&mut x, since);
            Some(x)
        }
        _ => None,
    };
    for (r, sent) in records.iter_mut().zip(&resolutions) {
        let at = format!("resolution for message {} ({})", r.position, r.topic);
        let msg = t.message(r.position).filter(|m| m.end <= bound);
        let read = MessageRead {
            msg,
            asked_cut: bounded.is_some() || t.sources.get(&r.position).is_some_and(|s| s.cut),
            asked_since: since_then
                .as_ref()
                .and_then(|x| x.message(r.position))
                .map(|m| m.asked.clone()),
        };
        let names = version_of(&all, r, &read);
        let known = all.iter().position(|x| x.id == r.id);
        let known = known.or_else(|| same_elsewhere(&all, r)).map(|i| &all[i]);
        match names {
            Ok(_) if sent.propose && known.is_some_and(Record::counts) => {
                r.replaces = None;
                moot.extend(known.map(|x| (r.id.clone(), x.id.clone())));
            }
            Ok(Some(x)) => name_on.push((r.id.clone(), x)),
            Ok(None) => {}
            Err(e) => problems.push(format!("{at}: {e}")),
        }
    }
    let stale = stale_replaces(&all, &records);
    // An unattended run's record that joins two decisions waits instead.
    if by == By::Full && stale.is_empty() {
        problems.extend(joining_replaces(&all, &records));
    }
    problems.extend(stale);
    // When each strand line was said, by its place in `logs`.
    let mut times: BTreeMap<usize, String> = BTreeMap::new();
    for (i, l) in logs.iter().enumerate() {
        problems.extend(area_problem(&l.area).map(|e| format!("log {}: {e}", i + 1)));
        // As it was sent: a line whose project is not set up is checked too.
        // draft_problems asks for a position with every strand.
        let l = d.log.get(i).unwrap_or(l);
        let (Some(name), Some(pos)) = (&l.strand, l.position) else {
            continue;
        };
        let at = format!("log {} ({name})", i + 1);
        let m = t.message(pos).filter(|m| m.end <= bound);
        match line_time(m, pos, after, by) {
            Ok(time) => {
                times.insert(i, time);
            }
            Err(e) => problems.push(format!("{at}: {e}")),
        }
        if let Some(q) = l.quote.as_ref().filter(|_| m.is_some()) {
            problems.extend(statement_holds(m, client, there, pos, q).err().map(|e| {
                if l.ended == Some(true) {
                    format!("{at}: only the person's plain statement ends a strand: {e}. If it is in doubt, leave ended out and ask them whether it is done")
                } else {
                    format!("{at}: a day binds only by the person's plain statement: {e}. Without one it is a target: leave due_is and quote out")
                }
            }));
        }
    }
    // A day a filed paper states: found among its deadlines.
    for (i, l) in d.log.iter().enumerate() {
        if let (Some(src), Some(due)) = (&l.source, &l.due) {
            let fb = base.get_or_insert_with(|| cfg.load_base().map_err(|e| e.to_string()));
            let named = format!("{} | {}", src.trim(), due.trim());
            if let Err(ps) = settles_value(cfg, fb.as_ref(), &[named]) {
                problems.extend(
                    ps.into_iter()
                        .map(|e| format!("log {}: source: {e}", i + 1)),
                );
            }
        }
    }
    // The area logs and the strands are made from every note: one that a
    // newer version wrote stops this note before anything is written. Read
    // under the lock, so two chats that write at once see each other.
    let (mut notes, unreadable) = read_notes(&data)?;
    // Without what this note replaces.
    let mut gone = taken_back_in(&data, &notes);
    // This chat as read now, which its archive may not know yet.
    let back = t.messages.iter().filter(|m| m.taken_back);
    gone.extend(back.filter_map(|m| Some((d.session.clone(), m.time.clone()?))));
    let strands_were = strands_without(&notes, &gone);
    if d.reread {
        problems.extend(left_out(&notes, &d.session, &gone, &logs));
    }
    let others: Vec<&SessionNote> = notes
        .iter()
        .filter(|n| n.session != d.session || (!d.reread && resent_block != Some(*n)))
        .collect();
    let strands_before = strands_without(others.iter().copied(), &gone);
    for (i, l) in logs.iter().enumerate() {
        let Some(name) = &l.strand else { continue };
        let at = format!("log {} ({name})", i + 1);
        let same_time = times.get(&i).is_some_and(|t| {
            let of = (l.area.as_str(), name.as_str());
            opened_at(others.iter().copied(), &gone, of, t)
        });
        if l.ended == Some(true) && same_time {
            problems.push(format!(
                "{at}: what is open was stated at the same message; {END_AND_OPEN}"
            ));
        }
    }
    problems.extend(crate::strand::note_problems(&strands_before, &logs));
    let log: Vec<NoteLog> = logs
        .iter()
        .enumerate()
        .map(|(i, x)| NoteLog {
            area: x.area.clone(),
            done: europenny_facts::one_line(x.done.trim()),
            open: x.open.as_ref().map(|o| europenny_facts::one_line(o.trim())),
            files: x
                .files
                .iter()
                .map(|f| europenny_facts::one_line(f.trim()))
                .collect(),
            strand: x.strand.clone(),
            waits_for: x.waits_for.as_deref().map(crate::strand::whose_turn),
            due: x.due.as_ref().map(|v| v.trim().to_string()),
            due_is: x.due_is,
            source: x
                .source
                .as_ref()
                .map(|v| europenny_facts::one_line(v.trim())),
            to: x.to.as_ref().map(|v| europenny_facts::one_line(v.trim())),
            ended: x.ended,
            hint_settled: x.hint_settled,
            quote: x
                .quote
                .as_ref()
                .map(|q| europenny_facts::one_line(q.trim())),
            position: x.position,
            at: x.strand.as_ref().and_then(|_| times.get(&i).cloned()),
            unattended: by == By::Unattended && x.strand.is_some(),
        })
        .collect();
    // What a night run read an attended note may still end or date, and what
    // it said of a message it may correct: a line that differs from the last
    // one on its message is new.
    let new_line = |l: &NoteLog| {
        let mut all = earlier_blocks.iter().rev().flat_map(|b| &b.log);
        let same = |x: &&NoteLog| {
            !x.unattended && (&x.area, &x.strand, x.position) == (&l.area, &l.strand, l.position)
        };
        l.strand.is_some() && all.find(same) != Some(l)
    };
    let more = by == By::Full && log.iter().any(new_line);
    if already && adding.is_empty() && !more {
        problems.push(format!(
            "this part of the transcript is noted already (up to message {}, stamp {stamp}): nothing new to note. Read session_digest again when the session has gone on",
            entry.read_position.unwrap_or(0)
        ));
    }
    let ids: BTreeSet<(usize, &str)> = records
        .iter()
        .map(|r| (r.position, r.topic.as_str()))
        .collect();
    if ids.len() != records.len() {
        problems.push("two resolutions name the same topic and position; give each once".into());
    }
    if !problems.is_empty() {
        problems.push(GUIDE_HINT.to_string());
        return Err(SessionError::Refused(problems));
    }
    // Store, under the lock taken before the queue was read.
    let before: BTreeMap<String, Record> = all.iter().map(|r| (r.id.clone(), r.clone())).collect();
    let stated_now: BTreeSet<String> = records.iter().map(|r| r.id.clone()).collect();
    // A rejection keeps out any later record of the same message, whatever
    // its topic, and the same statement from any session; the same
    // statement from another session (a forked transcript) is one record,
    // which notes the second session.
    let mut new_ids = BTreeSet::new();
    let mut not_added = Vec::new();
    let mut doubted = Vec::new();
    for r in records {
        if let Some(id) = moot.get(&r.id) {
            doubted.push((format!("{} (message {})", r.topic, r.position), id));
            continue;
        }
        if let Some(old) = all.iter_mut().find(|x| x.id == r.id)
            && by == By::Full
            && !r.settles().is_empty()
            && (old.key.is_none() || !old.settles().is_empty())
        {
            // The same words, with what they settle as named now.
            (old.key, old.value) = (r.key, r.value);
            continue;
        }
        if let Some(old) = before.get(&r.id) {
            not_added.extend(kept_as_is(old, &r));
            continue;
        }
        if let Some(x) = all.iter().find(|x| x.blocks(&r)) {
            not_added.push(format!(
                "{} (message {}): the person rejected {} for this statement; it is not added again",
                r.topic, r.position, x.id
            ));
            continue;
        }
        if let Some(i) = same_elsewhere(&all, &r) {
            let dropped = dropped_replaces(&all, &all[i], &r).unwrap_or_default();
            let x = &mut all[i];
            // This chat holds the message, whatever its own has lost.
            x.message_gone = None;
            x.message_unchecked = None;
            if !x.also_in.contains(&r.session) {
                x.also_in.push(r.session.clone());
            }
            not_added.push(format!(
                "{} (message {}): the same statement, at the same time, is {} of session {}; noted there as also in this session{dropped}",
                r.topic, r.position, x.id, x.session
            ));
            continue;
        }
        new_ids.insert(r.id.clone());
        all.push(r);
    }
    // A record noted again with the same words that now names the record it
    // replaces: the name is kept on it (a record written before `previous`
    // existed moves its earlier version there first).
    for (id, x) in &name_on {
        if let Some(r) = all.iter_mut().find(|r| &r.id == id) {
            set_replaces(r, x);
        }
    }
    // A note never removes or changes a record of messages it does not
    // cover. A re-read covers them again, by their message and not by the
    // position it had: a record it no longer states is marked, also one
    // whose message a rewritten transcript lost, and one it states again
    // loses the mark. A record whose message nothing holds is marked for the
    // person, unless they confirmed it; one that may be held where nothing
    // could be read is marked as that instead.
    let mut not_checked: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut reader = ContextReader::new(&data, None);
    let mut own_problem = None;
    let archived = if d.reread {
        // Without what was taken back since the archive took the chat in.
        let known = match &archive {
            Ok(Some(a)) => &Ok(Some(a.seen_with(&t))),
            other => other,
        };
        let a = archive_source(&data, &entry, known, hidden.since.as_deref());
        own_problem = match &from_archive {
            // Read from the archive: is the transcript gone, or not readable?
            Some(_) => transcript_source(&entry, None).problem,
            None => damaged(&t),
        }
        .or(a.problem);
        a.messages
    } else {
        Vec::new()
    };
    let open =
        |r: &&mut Record| r.state != RecordState::Rejected && !moot.values().any(|m| *m == r.id);
    for r in all.iter_mut().filter(open) {
        let own = r.session == d.session;
        if stated_now.contains(&r.id) {
            r.not_in_latest_note = false;
            r.message_gone = None;
            r.message_unchecked = None;
        } else if d.reread && (own || r.also_in.contains(&d.session)) {
            let here = message_of(&t.messages, r);
            if own && here.is_none_or(|m| m.end <= bound) {
                r.not_in_latest_note = true;
            }
            // Typed before the chat's boundary: not looked at, so not known.
            let unseen = hidden.since.as_deref().is_some_and(|s| {
                r.stated.is_some() && !crate::queue::typed_after(r.stated.as_deref(), s)
            });
            let mut problem = own_problem.clone();
            let held = here.is_some()
                || message_of(&archived, r).is_some()
                || std::iter::once(&r.session)
                    .chain(&r.also_in)
                    .filter(|s| **s != d.session)
                    .any(|s| match reader.holds(s, r) {
                        Ok(held) => held,
                        Err(why) => {
                            problem.get_or_insert(Problem {
                                why: format!("session {s}: {}", why.why),
                                ..why
                            });
                            false
                        }
                    });
            if held || r.confirmed.is_some() {
                r.message_gone = None;
                r.message_unchecked = None;
            } else if !unseen && r.message_gone.is_none() {
                match problem {
                    Some(why) => {
                        r.message_unchecked.get_or_insert(now.to_string());
                        not_checked.entry(why.why).or_default().push(r.id.clone());
                    }
                    None => {
                        r.message_gone = Some(now.to_string());
                        r.message_unchecked = None;
                    }
                }
            }
        }
    }
    settle(&mut all);
    if by == By::Unattended {
        // A record sent again that names one only now counts as new here.
        let mut acting = new_ids.clone();
        acting.extend(name_on.iter().map(|(id, _)| id.clone()));
        // What the file as it was settles to: a file from before a rule
        // changed is not held against this note.
        let mut was: Vec<Record> = before.values().cloned().collect();
        settle(&mut was);
        let was = was.into_iter().map(|r| (r.id.clone(), r)).collect();
        hold_unattended_replacements(&was, &mut all, &acting);
    }
    // As it stands after this note, which may have replaced it.
    let answers = doubted.iter().map(|(at, id)| doubt_answer(&all, at, id));
    not_added.extend(answers);
    let mut cs = changes(&before, &all, &new_ids, by);
    hide_in_changes(&data, &mut cs, &all);
    let topics = topic_lines(&before, &all, &new_ids, &stated_now);
    let opened = opened_again(&all, &cs);
    // The earlier messages this note added a record for: a record of this
    // session that it stored now, or that the block it replaces added (the
    // same note sent again). A statement found in another session's record
    // adds nothing here. The last block is replaced when this note is that
    // block sent again: by stamp, range and re-read, and, for a note with no
    // new message, by adding at least what that block added.
    let own_earlier = |pick: &dyn Fn(&Record) -> bool| -> BTreeSet<usize> {
        all.iter()
            .filter(|r| {
                r.session == d.session
                    && r.position <= after
                    && !d.reread
                    && stated_now.contains(&r.id)
                    && pick(r)
            })
            .map(|r| r.position)
            .collect()
    };
    let fresh = own_earlier(&|r| new_ids.contains(&r.id));
    let with_own = own_earlier(&|r| new_ids.contains(&r.id) || resent_own(r));
    let noted_lines = log.clone();
    // A block that added no record is this note's only with the same lines.
    let resent = resent_block.is_some_and(|b| {
        to > after
            || b.adds_earlier.iter().all(|p| with_own.contains(p))
                && (!b.adds_earlier.is_empty() || b.log == log)
    });
    let adds_earlier = if resent { with_own } else { fresh };
    // A record an earlier block added stays that block's when this note does
    // not replace it: listed once, so its log line shows once.
    let in_block = |r: &Record| r.position > after || adds_earlier.contains(&r.position);
    let note = SessionNote {
        session: d.session.clone(),
        transcript: entry.transcript.clone(),
        stamp: stamp.clone(),
        format: t.format.as_str().to_string(),
        started: t.first_time.clone(),
        ended: ended.clone(),
        noted: now.to_string(),
        nothing: d.nothing,
        reader_session: d.reader_session.clone(),
        after_position: after,
        to_position: Some(to),
        reread: d.reread,
        adds_earlier: adds_earlier.iter().copied().collect(),
        resolutions: all
            .iter()
            .filter(|r| r.session == d.session && stated_now.contains(&r.id) && in_block(r))
            .map(|r| NoteResolution {
                id: r.id.clone(),
                area: r.area.clone(),
                kind: r.kind.as_str().into(),
                topic: r.topic.clone(),
                text: r.text.clone(),
                quote: r.quote.clone(),
                position: r.position,
                state: r.state.as_str().into(),
                subject: r.subject.clone(),
                key: r.key.clone(),
                value: r.value.clone(),
                unit: r.unit.clone(),
                proposal_reason: r.proposal_reason.clone(),
            })
            .collect(),
        log,
    };
    // One block per note, appended; the same note sent again (its stage
    // failed before the queue moved on, or corrected) replaces its own
    // block only.
    let mut blocks = earlier_blocks;
    if resent {
        blocks.pop();
    }
    let mut touched: BTreeSet<String> = note.areas().into_iter().collect();
    if d.reread || resent {
        // Blocks a re-read covers leave the logs.
        for b in &blocks {
            touched.extend(b.areas());
        }
    }
    blocks.push(note);
    // Records of other sessions whose state changed show in their area's log.
    for c in &cs {
        touched.insert(c.area.clone());
    }
    touched.retain(|a| known.contains(a));

    notes.retain(|n| n.session != d.session);
    notes.extend(current_blocks(blocks.clone()));

    let mut stages: Vec<&str> = Vec::new();
    let projects_stage = reg.projects_changed;
    if projects_stage {
        stages.push("the projects");
    }
    stages.extend([
        "the session note",
        "the decision records",
        "the area logs",
        "the queue",
    ]);
    let mut written = Vec::new();
    let mut warnings: Vec<String> = not_checked
        .iter()
        .map(|(why, ids)| {
            format!(
                "whether a copy of the message of {} is still kept could not be checked ({why}); read this session again (reread: true) when it can be",
                ids.join(", ")
            )
        })
        .collect();
    warnings.extend(opened);
    // A failure names the stage in the answer and in the run log.
    let fail = |done: usize, e: SessionError| -> SessionError {
        let err = stage_err(&stages, done, e);
        let _ = lock.note(
            &JournalEntry::new("session_note", if done == 0 { "failed" } else { "partial" })
                .id(d.session.clone())
                .detail(err.to_string()),
        );
        err
    };
    let mut done = 0;
    let mut created_projects: Vec<Project> = Vec::new();
    if projects_stage {
        reg.store(&lock).map_err(|e| fail(done, e))?;
        written.push(crate::project::PROJECTS_FILE.to_string());
        for (set, a) in &applied {
            warnings.extend(journal_applied(&lock, &reg, set, a, by));
        }
        done += 1;
    }
    for slug in &created {
        if let Some(p) = reg.project(slug) {
            created_projects.push(p.clone());
        }
    }
    lock.replace_tool_file(
        &[SESSIONS_DIR, NOTES_DIR],
        &note_name,
        render_note_file(&blocks).as_bytes(),
    )
    .map_err(|e| fail(done, e.into()))?;
    written.push(format!("_europenny/{SESSIONS_DIR}/{NOTES_DIR}/{note_name}"));
    done += 1;
    lock.replace_tool_file(&[], DECISIONS_NAME, render(&all).as_bytes())
        .map_err(|e| fail(done, e.into()))?;
    written.push(DECISIONS_FILE.to_string());
    done += 1;
    warnings.extend(journal_changes(&lock, &d.session, &cs));
    for a in &touched {
        let name = log_file_name(a);
        lock.replace_tool_file(
            &[SESSIONS_DIR, LOGS_DIR],
            &name,
            render_area_log(a, &notes, unreadable).as_bytes(),
        )
        .map_err(|e| fail(done, e.into()))?;
        written.push(format!("_europenny/{SESSIONS_DIR}/{LOGS_DIR}/{name}"));
    }
    done += 1;
    if let Some(e) = l
        .queue
        .entries
        .iter_mut()
        .find(|e| e.session_id == d.session)
    {
        // Typed messages beyond the bound: the session keeps an unread
        // part. None (only the assistant's lines, or a line still being
        // written): it is read as far as it was read now.
        let typed_beyond = t.messages.iter().any(|m| m.end > bound && !m.taken_back);
        e.state = match (typed_beyond, &from_archive) {
            // A transcript that is there but cannot be read stays
            // unreadable with its reason: the note covered what the archive
            // kept so far.
            (_, Some(f)) if !f.gone => State::Unreadable,
            (true, None) => State::New,
            // Read from the archive: what is left is kept only there.
            (true, Some(_)) => State::Archived,
            (false, _) => State::Read,
        };
        e.reason = match (&from_archive, e.state) {
            (Some(f), State::Unreadable) => Some(f.reason.clone()),
            (_, State::Archived) => Some(crate::archive::ARCHIVED_REASON.to_string()),
            _ => None,
        };
        if let Some(f) = &from_archive {
            // What the archive never took in stays counted as lost.
            if e.lost_bytes.is_none() {
                e.lost_bytes = f.lost_bytes;
            }
        }
        e.noted = Some(now.to_string());
        let (reach, noted_stamp) = if typed_beyond || t.read_bytes <= bound {
            (bound, stamp.clone())
        } else {
            (t.read_bytes, t.stamp())
        };
        let position = t
            .messages
            .iter()
            .filter(|m| m.end <= reach)
            .map(|m| m.position)
            .max();
        // A note never moves the session back; only a rewritten transcript,
        // whose old positions mean nothing now, starts afresh.
        let back = !rewritten && e.read_bytes.is_some_and(|old| old > reach);
        if !back {
            e.read_bytes = Some(reach);
            e.noted_stamp = Some(noted_stamp);
            e.read_position = if rewritten {
                position
            } else {
                position.max(e.read_position)
            };
        }
        // The stat taken before the transcript was read: a later write
        // changes it, and the sweep looks again.
        if let Some(st) = &st {
            e.size = Some(st.size);
            e.modified = st.modified.clone();
            e.probed = Some(st.stamp.clone());
            e.stamp = Some(st.stamp.clone());
            // The tool's own copy of what was read, under the same lock.
            match &archive {
                Ok(a) => match crate::archive::take_in(&lock, e, &t, &st.stamp, now, a.as_ref()) {
                    Ok(_) => {}
                    Err(err) => warnings.push(format!("the session was not archived: {err}")),
                },
                Err(err) => warnings.push(format!("the session was not archived: {err}")),
            }
        }
    }
    if let Some(r) = &d.reader_session {
        register(&mut l.queue.entries, r, "", None, None, now, "note");
        if let Some(e) = l.queue.entries.iter_mut().find(|e| &e.session_id == r) {
            e.state = State::Own;
            e.reason = Some("the reading run's own session".into());
        }
    }
    warnings.extend(store_locked(&lock, &l).map_err(|e| fail(done, e))?);
    written.push(QUEUE_FILE.to_string());
    let count = |w: &str| cs.iter().filter(|c| c.what == w).count();
    warnings.extend(
        lock.note(
            &JournalEntry::new("session_note", if d.nothing { "nothing" } else { "ok" })
                .id(d.session.clone())
                .detail(format!(
                    "messages {} to {}{}{}: {} recorded, {} superseded, {} proposed, {} not in this note; by {}; areas: {}",
                    after + 1,
                    to,
                    if d.reread { " (re-read)" } else { "" },
                    if adds_earlier.is_empty() {
                        String::new()
                    } else {
                        format!(
                            ", adds earlier {}",
                            adds_earlier.iter().map(usize::to_string).collect::<Vec<_>>().join(", ")
                        )
                    },
                    count("recorded"),
                    count("superseded") + count("superseded_on_arrival"),
                    count("proposed"),
                    count("not_in_latest_note"),
                    by.as_str(),
                    if touched.is_empty() {
                        "none".to_string()
                    } else {
                        touched.iter().cloned().collect::<Vec<_>>().join(", ")
                    }
                )),
        ),
    );
    let told = crate::strand::told(
        &strands_were,
        &strands_without(&notes, &gone),
        &noted_lines,
        &projects,
        by,
    );
    Ok(NoteOutcome {
        session: d.session.clone(),
        nothing: d.nothing,
        changes: cs,
        not_added,
        written,
        warnings,
        created_projects,
        not_created: not_created_lines,
        project_notes,
        topics,
        strands: told,
    })
}

/// What an answer did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConfirmOutcome {
    pub id: String,
    pub confirmed: bool,
    pub changes: Vec<Change>,
    pub warnings: Vec<String>,
}

impl ConfirmOutcome {
    pub fn render_text(&self) -> String {
        let mut s = format!(
            "{} {}\n",
            if self.confirmed {
                "confirmed"
            } else {
                "rejected"
            },
            self.id
        );
        for c in &self.changes {
            let _ = writeln!(s, "  {}", c.line());
        }
        for w in &self.warnings {
            let _ = writeln!(s, "warning: {}", europenny_facts::one_line(w));
        }
        s
    }
}

/// The person's yes or no to any record, by its id or a unique prefix of
/// at least 4 characters: yes confirms it (a proposal then counts), no
/// rejects it. A rejected record is kept, shown with `--all`, and never
/// added again by a later note.
pub fn confirm(
    data: &Path,
    id: &str,
    yes: bool,
    now: &str,
) -> Result<ConfirmOutcome, SessionError> {
    if !data.is_dir() {
        return Err(SessionError::DataNotFound(europenny_intake::shown(data)));
    }
    let lock = JournalLock::acquire(data)?;
    let mut all = read_records(data)?;
    let want = id.trim();
    if want.chars().count() < 4 {
        return Err(SessionError::refused(
            "give the record's id, at least 4 characters",
        ));
    }
    let hits: Vec<usize> = all
        .iter()
        .enumerate()
        .filter(|(_, r)| r.id.starts_with(want) || r.id.trim_start_matches("d-").starts_with(want))
        .map(|(i, _)| i)
        .collect();
    let i = match hits.as_slice() {
        [i] => *i,
        [] => {
            return Err(SessionError::refused(format!(
                "no record has the id `{}`; decisions lists them",
                europenny_facts::one_line(want)
            )));
        }
        _ => {
            return Err(SessionError::refused(format!(
                "`{}` fits {} records; give more of the id",
                europenny_facts::one_line(want),
                hits.len()
            )));
        }
    };
    let already = if yes {
        all[i].confirmed.is_some() && all[i].rejected.is_none()
    } else {
        all[i].rejected.is_some()
    };
    if already {
        return Err(SessionError::refused(format!(
            "{} is already {}; nothing to change",
            all[i].id,
            if yes { "confirmed" } else { "rejected" }
        )));
    }
    let before: BTreeMap<String, Record> = all.iter().map(|r| (r.id.clone(), r.clone())).collect();
    if yes {
        all[i].confirmed = Some(now.to_string());
        all[i].message_gone = None;
        all[i].message_unchecked = None;
        all[i].rejected = None;
    } else {
        all[i].rejected = Some(now.to_string());
    }
    let rid = all[i].id.clone();
    let session = all[i].session.clone();
    settle(&mut all);
    let mut cs = changes(&before, &all, &BTreeSet::new(), By::Full);
    hide_in_changes(data, &mut cs, &all);
    lock.replace_tool_file(&[], DECISIONS_NAME, render(&all).as_bytes())?;
    let mut warnings = journal_changes(&lock, &session, &cs);
    warnings.extend(lock.note(
        &JournalEntry::new("decision_confirm", if yes { "yes" } else { "no" }).id(rid.clone()),
    ));
    Ok(ConfirmOutcome {
        id: rid,
        confirmed: yes,
        changes: cs,
        warnings,
    })
}

/// The records of an area (or all), for `decisions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DecisionList {
    pub area: Option<String>,
    pub current: Vec<Record>,
    pub proposed: Vec<Record>,
    /// Only with `all`: superseded and rejected ones.
    pub earlier: Vec<Record>,
    /// Whether superseded and rejected ones were asked for; then the
    /// sentences around each quote are shown too.
    pub all: bool,
    /// How many records of the scope the person rejected, and when last.
    pub rejected: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_rejected: Option<String>,
    /// Where the record of chats may be behind.
    pub coverage: Coverage,
}

/// The records of `area` (all areas when `None`): current first, then
/// proposals waiting, then with `all` the superseded and rejected ones.
pub fn list_decisions(
    data: &Path,
    area: Option<&str>,
    all: bool,
) -> Result<DecisionList, SessionError> {
    list_decisions_cached(data, area, all, &mut ViewCache::default())
}

/// [`list_decisions`] with what a server run keeps ([`ViewCache`]).
pub fn list_decisions_cached(
    data: &Path,
    area: Option<&str>,
    all: bool,
    cache: &mut ViewCache,
) -> Result<DecisionList, SessionError> {
    if !data.is_dir() {
        return Err(SessionError::DataNotFound(europenny_intake::shown(data)));
    }
    let mut records = read_records(data)?;
    records.retain(|r| area.is_none_or(|a| r.area == a));
    let rejected: Vec<String> = records
        .iter()
        .filter(|r| r.state == RecordState::Rejected)
        .map(|r| r.rejected.clone().unwrap_or_default())
        .collect();
    // Only what is listed is decided on.
    records.retain(|r| all || matches!(r.state, RecordState::Current | RecordState::Proposed));
    let mut records = records_for_view(data, records, cache);
    let roots = crate::queue::sessions_config(data).map_or(0, |c| c.all_roots().len());
    let coverage = queue_view(data)?.coverage(roots);
    // `general` first, then the areas in order.
    records.sort_by_key(|r| r.area != GENERAL_AREA);
    let pick = |s: &[RecordState]| -> Vec<Record> {
        records
            .iter()
            .filter(|r| s.contains(&r.state))
            .cloned()
            .collect()
    };
    Ok(DecisionList {
        area: area.map(str::to_string),
        all,
        rejected: rejected.len(),
        last_rejected: rejected.into_iter().filter(|t| !t.is_empty()).max(),
        current: pick(&[RecordState::Current]),
        proposed: pick(&[RecordState::Proposed]),
        earlier: pick(&[RecordState::Superseded, RecordState::Rejected]),
        coverage,
    })
}

/// One area or project that has records, for `decisions` without an area.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AreaSummary {
    pub area: String,
    pub current: usize,
    pub proposed: usize,
    /// The date of the newest record: when it was said, else recorded.
    pub newest: Option<String>,
}

/// `decisions` without an area: one line per area and project with
/// records, `general` first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DecisionSummary {
    pub areas: Vec<AreaSummary>,
    /// Where the record of chats may be behind.
    pub coverage: Coverage,
}

/// The summary of every area that has records: counts of current records
/// and proposals and the newest date; the records themselves need an area.
pub fn decision_summary(data: &Path) -> Result<DecisionSummary, SessionError> {
    if !data.is_dir() {
        return Err(SessionError::DataNotFound(europenny_intake::shown(data)));
    }
    let records = read_records(data)?;
    let roots = crate::queue::sessions_config(data).map_or(0, |c| c.all_roots().len());
    let coverage = queue_view(data)?.coverage(roots);
    let mut by: BTreeMap<(bool, String), AreaSummary> = BTreeMap::new();
    for r in &records {
        let s = by
            .entry((r.area != GENERAL_AREA, r.area.clone()))
            .or_insert_with(|| AreaSummary {
                area: r.area.clone(),
                current: 0,
                proposed: 0,
                newest: None,
            });
        match r.state {
            RecordState::Current => s.current += 1,
            RecordState::Proposed => s.proposed += 1,
            _ => {}
        }
        let when = r.stated.as_deref().unwrap_or(&r.recorded);
        let day = when.get(..10).unwrap_or(when).to_string();
        if s.newest.as_ref().is_none_or(|n| day > *n) {
            s.newest = Some(day);
        }
    }
    Ok(DecisionSummary {
        areas: by.into_values().collect(),
        coverage,
    })
}

impl DecisionSummary {
    pub fn render_text(&self) -> String {
        let mut s = String::new();
        if self.areas.is_empty() {
            s.push_str("no decisions recorded\n");
        } else {
            s.push_str(
                "decisions by area; give area for its records (all_areas for every record):\n",
            );
        }
        for a in &self.areas {
            let _ = writeln!(
                s,
                "  {}: {} current, {} proposed, newest {}",
                a.area,
                a.current,
                a.proposed,
                a.newest.as_deref().unwrap_or("unknown")
            );
        }
        for l in self.coverage.lines() {
            let _ = writeln!(s, "{l}");
        }
        s
    }
}

fn record_lines(r: &Record, context: bool) -> Vec<String> {
    let when = r.stated.as_deref().unwrap_or("no time");
    let mut head = format!(
        "{} [{}] {}/{}: \"{}\" (the person, session {}, {})",
        r.id,
        r.kind.as_str(),
        r.area,
        r.topic,
        europenny_facts::one_line(&r.quote),
        r.session.get(..8).unwrap_or(&r.session),
        when.get(..10).unwrap_or(when)
    );
    let settles = r.settles();
    if !settles.is_empty() {
        let all: Vec<String> = settles.iter().map(ToString::to_string).collect();
        let _ = write!(head, " settles {}", all.join("; "));
    } else if let (Some(k), Some(v)) = (&r.key, &r.value) {
        let _ = write!(
            head,
            " {}.{k} = {v}{}",
            r.subject.as_deref().unwrap_or("?"),
            r.unit
                .as_deref()
                .map(|u| format!(" {u}"))
                .unwrap_or_default()
        );
    }
    let mut marks = Vec::new();
    if r.by == By::Unattended.as_str() {
        marks.push("written by an unattended run".to_string());
    }
    if r.confirmed.is_some() {
        marks.push("confirmed by the person".to_string());
    }
    if r.not_in_latest_note {
        marks.push("not in the latest note of its session".to_string());
    }
    if r.from.as_deref() == Some("archive") {
        marks.push("noted from the tool's archive".to_string());
    }
    if !r.also_in.is_empty() {
        marks.push(format!("also in session {}", r.also_in.join(", ")));
    }
    if let Some(b) = &r.superseded_by {
        marks.push(format!("superseded by {b}"));
    }
    if !marks.is_empty() {
        let _ = write!(head, " [{}]", marks.join("; "));
    }
    let mut out = vec![head];
    if let Some(x) = &r.review {
        out.push(format!("    {x}"));
    }
    if context && let Some(x) = &r.before {
        out.push(format!(
            "    the sentence before it: \"{}\"",
            europenny_facts::one_line(x)
        ));
    }
    // What the message goes on to say is always shown under a quote that is
    // not the whole message: the next sentence may take it back.
    if let Some(x) = &r.after {
        out.push(format!(
            "    the message goes on: \"{}\"",
            europenny_facts::one_line(x)
        ));
    }
    if let Some(a) = &r.asked
        && r.quote_is_short()
    {
        out.push(format!(
            "    in answer to the assistant: \"{}\"",
            europenny_facts::one_line(a)
        ));
    }
    if let Some(x) = &r.withheld
        && (context || r.quote_is_short())
    {
        out.push(format!("    {x}"));
    }
    out.push(format!(
        "    summary by the reading session: {}",
        europenny_facts::one_line(&r.text)
    ));
    if let Some(p) = &r.proposal_reason
        && r.state == RecordState::Proposed
    {
        out.push(format!(
            "    why it waits for the person: {}",
            europenny_facts::one_line(p)
        ));
    }
    out
}

impl DecisionList {
    pub fn render_text(&self) -> String {
        let scope = self
            .area
            .as_deref()
            .map(|a| format!("area {a}"))
            .unwrap_or_else(|| "all areas".into());
        let mut s = String::new();
        let push = |s: &mut String, r: &Record, state: bool| {
            for (i, l) in record_lines(r, self.all).into_iter().enumerate() {
                // A superseded one says by which already.
                if i == 0 && state && r.superseded_by.is_none() {
                    let _ = writeln!(s, "  {l} [{}]", r.state.as_str());
                } else {
                    let _ = writeln!(s, "  {l}");
                }
            }
        };
        if self.current.is_empty() && self.proposed.is_empty() && self.earlier.is_empty() {
            if self.rejected > 0 {
                let last = self.last_rejected.as_deref().unwrap_or("");
                let _ = writeln!(
                    s,
                    "no current decision for {scope}; {} rejected, last on {} (all: true shows them)",
                    self.rejected,
                    last.get(..10).unwrap_or(last)
                );
            } else {
                let _ = writeln!(s, "no decisions recorded for {scope}");
            }
        } else {
            let _ = writeln!(
                s,
                "decisions for {scope}: {} current, {} proposed; the quote is what counts",
                self.current.len(),
                self.proposed.len()
            );
            for r in &self.current {
                push(&mut s, r, false);
            }
            if !self.proposed.is_empty() {
                s.push_str("proposals waiting for the person (decision_confirm only on their explicit word):\n");
                for r in &self.proposed {
                    push(&mut s, r, false);
                }
            }
            if !self.earlier.is_empty() {
                s.push_str("superseded or rejected (kept, never removed):\n");
                for r in &self.earlier {
                    push(&mut s, r, true);
                }
            }
        }
        let lines = self.coverage.lines();
        if lines.is_empty() {
            s.push_str("every registered session is read\n");
        }
        for l in lines {
            let _ = writeln!(s, "{l}");
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(json: serde_json::Value) -> NoteDraft {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn values_agree_as_numbers_dates_and_text() {
        let n = Value::Number("512.40".parse().unwrap());
        assert!(agrees(&n, Some("EUR"), "512.4", Some("eur")));
        assert!(agrees(&n, None, "512,40", None));
        assert!(!agrees(&n, None, "512.41", None));
        assert!(!agrees(&n, Some("EUR"), "512.40", Some("USD")));
        assert!(!agrees(&n, None, "viel", None));
        let d = Value::Date(chrono::NaiveDate::from_ymd_opt(2026, 12, 17).unwrap());
        assert!(agrees(&d, None, "2026-12-17", None));
        assert!(!agrees(&d, None, "2026-12-16", None));
        assert!(agrees(&Value::Bool(true), None, "TRUE", None));
        assert!(agrees(
            &Value::Text("Beispiel".into()),
            None,
            "beispiel ",
            None
        ));
    }

    #[test]
    fn draft_checks_need_no_file() {
        let ok = draft(serde_json::json!({
            "session": "s1", "stamp": "1-1",
            "resolutions": [{"area": "wohnen", "kind": "decision", "topic": "rent", "text": "Stays.", "quote": "bleibt", "position": 1}]
        }));
        assert!(draft_problems(&ok).is_empty());
        let bad = draft(serde_json::json!({
            "session": "S1", "stamp": " ", "nothing": true, "reader_session": "S1",
            "resolutions": [
                {"area": "a", "kind": "wish", "topic": "Bad Topic", "text": "", "quote": "", "position": 0},
                {"area": "a", "kind": "decision", "topic": "t", "text": "x", "quote": "y", "position": 1, "key": "Rent", "value": 9.5}
            ],
            "log": [{"area": "a", "done": ""}, {"area": "a", "done": "x"}]
        }));
        let p = draft_problems(&bad).join("\n");
        for want in [
            "lowercase letters",
            "reader_session",
            "stamp is missing",
            "nothing: true goes without",
            "kind must be",
            "kebab-case",
            "text is empty",
            "quote is empty",
            "position counts from 1",
            "belong to a fact",
            "key `Rent`",
            "floating point",
            "done is empty",
            "appears twice",
        ] {
            assert!(p.contains(want), "{want}: {p}");
        }
        let empty = draft(serde_json::json!({"session": "s1", "stamp": "1"}));
        assert!(draft_problems(&empty)[0].contains("give resolutions"));
        assert!(scalar_text(&Scalar::Int(5)).unwrap() == "5");
        assert!(scalar_text(&Scalar::Bool(true)).unwrap() == "true");
        // Unknown fields are refused when the draft is read.
        assert!(
            serde_json::from_value::<NoteDraft>(
                serde_json::json!({"session": "s", "stamp": "1", "mood": 1})
            )
            .is_err()
        );
    }
}
