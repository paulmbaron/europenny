//! What a record still rests on, and what a view says when that is gone.
//!
//! A record's words are proven by the typed message they come from: in the
//! transcript, in the tool's archive, or in a chat that holds a copy of it.
//! A re-read ([`crate::note_session`] with `reread`) looks for that message
//! and marks a record nothing holds any more ([`Record::message_gone`]).
//! The record stays what it was: a transcript that lost its end does not
//! say that the person changed their mind. The person's yes settles it.
//!
//! The context stored with a record (`asked`, `before`, `after`) goes by
//! its chat's boundary (docs/SESSIONS.md) like everything else a chat holds.
//! A record written since that was so carries the boundary it was read under;
//! an older one may hold what the assistant wrote before it. Such context is
//! shown only when something proves it later: the archive or the transcript,
//! read from the boundary, or a chat that began after it. A place that
//! cannot be read proves nothing either way: it is never taken for empty.

use std::collections::HashMap;
use std::path::Path;

use europenny_intake::{JournalEntry, JournalLock};
use serde::Serialize;

use crate::archive::Archive;
use crate::digest::read_queued_at;
use crate::error::SessionError;
use crate::note::{Change, note_path, read_records};
use crate::notefile::{SessionNote, parse_note_file};
use crate::queue::{
    QueueEntry, SessionsConfig, State, context_boundary, entry_read_from, hide_before, queue_view,
    read_own_file, sessions_config, stat, typed_after,
};
use crate::record::{DECISIONS_NAME, Record, RecordState, render};
use crate::transcript::{Transcript, TypedMessage, collapse};

/// Said of a record whose message nothing holds any more.
pub const MESSAGE_GONE: &str = "its chat no longer holds this message, and no copy of it is kept: ask the person whether it still holds before relying on it (decision_confirm records their answer)";

/// Said of a record whose message was not found where not everything could be
/// read.
const MESSAGE_UNCHECKED: &str = "not everything that may hold this message could be read, and it was not found in the rest: check with the person before relying on it (decision_confirm records their answer)";

/// Said of a record whose chat was rewritten and not read again since.
const CHAT_CHANGED: &str = "the chat was changed since this was noted: check with the person, or read the chat again, before relying on it";

/// Said in place of context that is not shown.
pub const WITHHELD: &str = "earlier context is withheld: nothing shows that it was written after europenny began reading this client's chats";
/// Said once the person had it removed.
const REMOVED: &str = "earlier context was removed: it was from before europenny began reading this client's chats, or nothing showed that it was not";
/// Said of a short answer whose question is not shown.
const ANSWER_ALONE: &str = "a short answer, and what it answers is not shown: ask the person what it stands for before relying on it (decision_confirm records their answer)";

/// The message `r` was recorded from among `messages`: the person's words
/// are the ones it was recorded with, and it has the same time. Its position
/// may have changed. With another time it is the same one only at the same
/// position, and never for a short quote: "Yes." is said more than once. A
/// pure decision.
pub(crate) fn message_of<'a>(messages: &'a [TypedMessage], r: &Record) -> Option<&'a TypedMessage> {
    messages.iter().find(|m| {
        let same_time = r.stated.is_some() && m.time == r.stated;
        let same_place = m.position == r.position && (r.stated.is_none() || !r.quote_is_short());
        (same_time || same_place) && m.holds_quote(&r.quote) && r.stands_in(&m.own_text())
    })
}

/// Why a message that was not found may still be there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Problem {
    pub why: String,
    /// The file was read and only some of its lines are damaged: that stays
    /// so until the file changes. Anything else may be over at any moment.
    pub damaged_lines: bool,
}

impl Problem {
    fn unread(why: impl Into<String>) -> Problem {
        Problem {
            why: why.into(),
            damaged_lines: false,
        }
    }

    /// The one of two that counts: one that may be over before one that
    /// stays, else the first. A pure decision.
    fn of(a: Option<Problem>, b: Option<Problem>) -> Option<Problem> {
        match (a, b) {
            (Some(a), Some(b)) if a.damaged_lines && !b.damaged_lines => Some(b),
            (a, b) => a.or(b),
        }
    }
}

/// What looking in one place for a chat's typed messages gave.
#[derive(Debug, Default)]
pub(crate) struct Source {
    pub messages: Vec<TypedMessage>,
    /// Why a message not among them may still be there: the place could not
    /// be read, or not all of it. `None` when it was read whole, or is gone.
    pub problem: Option<Problem>,
}

/// The tool's archive of the chat `e` as `read` gave it, every stretch of
/// it, from the boundary `since`.
pub(crate) fn archive_source(
    data: &Path,
    e: &QueueEntry,
    read: &Result<Option<Archive>, SessionError>,
    since: Option<&str>,
) -> Source {
    let mut out = Source::default();
    match read {
        // Deleted at the person's word.
        _ if e.forgotten.is_some() => {}
        Err(err) => {
            out.problem = Some(Problem::unread(format!(
                "the tool's archive cannot be read: {err}"
            )))
        }
        Ok(None) => {
            let dir = crate::archive::archive_path(data, &e.session_id);
            if e.archived_position.is_some_and(|p| p > 0) && !folder_there(&dir) {
                out.problem = Some(Problem::unread(
                    "the folder of the tool's archive is not there to be read",
                ));
            }
        }
        Ok(Some(a)) => {
            for s in &a.stretches {
                let mut t = s.transcript(&e.session_id, None);
                if let Some(since) = since {
                    hide_before(&mut t, since);
                }
                out.messages.append(&mut t.messages);
            }
            if a.skipped > 0 {
                out.problem = Some(Problem {
                    why: format!("{} lines of the tool's archive cannot be read", a.skipped),
                    damaged_lines: true,
                });
            }
        }
    }
    out
}

/// The transcript of the chat `e` as it is now, from the boundary `since`.
/// It is gone only when the folder it was in is there without it: a drive
/// that is not mounted takes the folder along. Not opened when the person
/// leaves its client out (`cfg`).
pub(crate) fn transcript_source(
    e: &QueueEntry,
    since: Option<&str>,
    cfg: Option<&SessionsConfig>,
) -> Source {
    let client = crate::client::Client::of(&e.transcript);
    if cfg.is_some_and(|c| c.left_out(client)) {
        return Source {
            messages: Vec::new(),
            problem: Some(Problem::unread(format!(
                "its transcript is not read: [sessions] leave_out names {}",
                client.as_str()
            ))),
        };
    }
    let path = Path::new(&e.transcript);
    let missing = matches!(
        std::fs::symlink_metadata(path),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound
    );
    if missing && folder_there(path) {
        return Source::default();
    }
    if missing {
        return Source {
            messages: Vec::new(),
            problem: Some(Problem::unread(
                "the folder of its transcript is not there to be read",
            )),
        };
    }
    match read_queued_at(&e.session_id, &e.transcript, &[]) {
        Err(err) => Source {
            messages: Vec::new(),
            problem: Some(Problem::unread(format!(
                "its transcript cannot be read: {err}"
            ))),
        },
        Ok((mut t, _)) => {
            if let Some(since) = since {
                hide_before(&mut t, since);
            }
            Source {
                problem: damaged(&t),
                messages: t.messages,
            }
        }
    }
}

/// That lines of a transcript could not be read, when some could not. A pure
/// decision.
pub(crate) fn damaged(t: &Transcript) -> Option<Problem> {
    let n = t.stats.unparsable + t.stats.too_long;
    (n > 0).then(|| Problem {
        why: format!("{n} lines of its transcript cannot be read"),
        damaged_lines: true,
    })
}

fn folder_there(file: &Path) -> bool {
    file.parent()
        .is_some_and(|d| std::fs::metadata(d).is_ok_and(|m| m.is_dir()))
}

/// What may be shown of the context stored with a record.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Context {
    /// All of it.
    Shown,
    /// Only this later part of `asked`, and the sentences around the quote.
    Later(String),
    /// Not `asked`; the sentences around the quote, of the message itself,
    /// when `sentences`.
    Withheld { sentences: bool },
    /// As `Withheld`, but not known to be earlier: why it cannot be decided.
    Undecided { sentences: bool, why: Problem },
}

impl Context {
    /// Leave out of `r` what may not be shown.
    fn strip(self, r: &mut Record) {
        let sentences = match self {
            Context::Shown => return,
            Context::Later(part) => {
                r.asked = Some(part);
                true
            }
            Context::Withheld { sentences } | Context::Undecided { sentences, .. } => {
                r.asked = None;
                sentences
            }
        };
        if !sentences {
            r.before = None;
            r.after = None;
        }
    }
}

/// The size and time of a chat's archive, transcript and note file.
type Stamps = [Option<String>; 3];

/// What was decided on stored context, kept for a server run: decided again
/// only when the record, its chat's boundary or a file it rests on changed.
#[derive(Debug, Default)]
pub struct ViewCache {
    verdicts: HashMap<String, (String, Stamps, Context)>,
}

/// Decides on stored context, reading each chat at most once and only when
/// a record needs it.
pub(crate) struct ContextReader<'a> {
    data: &'a Path,
    cfg: Result<SessionsConfig, String>,
    entries: Result<Vec<QueueEntry>, String>,
    cache: Option<&'a mut ViewCache>,
    /// Per chat: its boundary, and its files' stamps before they were read.
    since: HashMap<String, Result<Option<String>, String>>,
    stamps: HashMap<String, Stamps>,
    /// A chat read from a boundary: its archive (`true`) or its transcript.
    read: HashMap<(String, bool, Option<String>), Source>,
    /// The blocks of a chat's note file.
    notes: HashMap<String, Result<Vec<SessionNote>, String>>,
}

impl<'a> ContextReader<'a> {
    pub(crate) fn new(data: &'a Path, cache: Option<&'a mut ViewCache>) -> ContextReader<'a> {
        ContextReader {
            data,
            cfg: sessions_config(data).map_err(|e| e.to_string()),
            entries: queue_view(data)
                .map(|q| q.entries)
                .map_err(|e| format!("the queue cannot be read: {e}")),
            cache,
            since: HashMap::new(),
            stamps: HashMap::new(),
            read: HashMap::new(),
            notes: HashMap::new(),
        }
    }

    fn entry(&self, session: &str) -> Result<&QueueEntry, String> {
        let entries = self.entries.as_ref().map_err(String::clone)?;
        entries
            .iter()
            .find(|e| e.session_id == session)
            .ok_or_else(|| "its chat is not in the queue".to_string())
    }

    /// The boundary of the chat's stored context ([`context_boundary`]).
    fn since(&mut self, session: &str) -> Result<Option<String>, String> {
        if let Some(s) = self.since.get(session) {
            return s.clone();
        }
        let cfg = self.cfg.as_ref().map_err(String::as_str);
        let s = self
            .entry(session)
            .and_then(|e| context_boundary(self.data, e, cfg));
        self.since.insert(session.to_string(), s.clone());
        s
    }

    fn source(&mut self, session: &str, archive: bool, since: Option<&str>) -> &Source {
        let key = (session.to_string(), archive, since.map(str::to_string));
        if !self.read.contains_key(&key) {
            let s = match self.entry(session) {
                Err(why) => Source {
                    messages: Vec::new(),
                    problem: Some(Problem::unread(why)),
                },
                Ok(e) if archive => {
                    let a = crate::archive::read_archive(self.data, session);
                    archive_source(self.data, e, &a, since)
                }
                Ok(e) => transcript_source(e, since, self.cfg.as_ref().ok()),
            };
            self.read.insert(key.clone(), s);
        }
        self.read.entry(key).or_default()
    }

    /// Whether the chat `session` holds the message of `r`, in its archive
    /// or its transcript as they are now; `Err` when that cannot be told.
    pub(crate) fn holds(&mut self, session: &str, r: &Record) -> Result<bool, Problem> {
        let cfg = self.cfg.as_ref().map_err(String::as_str);
        let since = self
            .entry(session)
            .and_then(|e| entry_read_from(e, cfg))
            .map_err(Problem::unread)?;
        let since = since.since();
        if since.is_some_and(|s| !typed_after(r.stated.as_deref(), s)) {
            return Err(Problem::unread(
                "it was typed before that chat is read from",
            ));
        }
        let mut problem = None;
        for archive in [true, false] {
            let s = self.source(session, archive, since);
            if message_of(&s.messages, r).is_some() {
                return Ok(true);
            }
            problem = Problem::of(problem, s.problem.clone());
        }
        problem.map_or(Ok(false), Err)
    }

    /// True when the chat of `r` began at or after `since`: by the first
    /// time in its transcript, as every note on it kept it. A note from the
    /// archive says nothing about the start.
    fn began_after(&mut self, r: &Record, since: &str) -> Result<bool, String> {
        if r.from.is_some() {
            return Ok(false);
        }
        let data = self.data;
        let blocks = self.notes.entry(r.session.clone()).or_insert_with(|| {
            let bad = |e: String| format!("the notes of its chat cannot be read: {e}");
            match read_own_file(&note_path(data, &r.session)).map_err(|e| bad(e.to_string()))? {
                Some(t) => parse_note_file(&t).map_err(bad),
                None => Ok(Vec::new()),
            }
        });
        let blocks = blocks.as_ref().map_err(String::clone)?;
        Ok(blocks
            .iter()
            .any(|b| b.resolutions.iter().any(|x| x.id == r.id))
            && blocks
                .iter()
                .all(|b| typed_after(b.started.as_deref(), since)))
    }

    fn stamps(&mut self, session: &str) -> Stamps {
        if let Some(s) = self.stamps.get(session) {
            return s.clone();
        }
        let of = |p: &Path| stat(p).map(|s| s.stamp);
        let s = [
            of(&crate::archive::archive_path(self.data, session)),
            self.entry(session)
                .ok()
                .and_then(|e| of(Path::new(&e.transcript))),
            of(&note_path(self.data, session)),
        ];
        self.stamps.insert(session.to_string(), s.clone());
        s
    }

    fn context(&mut self, r: &Record) -> Context {
        if r.asked.is_none() && r.before.is_none() && r.after.is_none() {
            return Context::Shown;
        }
        let since = match self.since(&r.session) {
            Ok(None) => return Context::Shown,
            Ok(Some(s)) => s,
            Err(why) => {
                return Context::Undecided {
                    sentences: false,
                    why: Problem::unread(why),
                };
            }
        };
        if typed_after(r.context_since.as_deref(), &since) {
            return Context::Shown;
        }
        let sentences = typed_after(r.stated.as_deref(), &since);
        if r.stated.is_some() && !sentences {
            return Context::Withheld { sentences };
        }
        if sentences && r.asked.is_none() {
            return Context::Shown;
        }
        if self.cache.is_none() {
            return self.prove(r, &since, sentences);
        }
        let rests_on = format!(
            "{:?}",
            (
                (&since, &r.session, r.position, &r.stated, &r.from),
                (&r.quote, &r.before, &r.after, &r.asked, &r.words)
            )
        );
        let stamps = self.stamps(&r.session);
        if let Some((on, at, c)) = self.cache.as_ref().and_then(|c| c.verdicts.get(&r.id))
            && *on == rests_on
            && *at == stamps
        {
            return c.clone();
        }
        let c = self.prove(r, &since, sentences);
        // A file that could not be read may be readable the next time.
        let again = matches!(&c, Context::Undecided { why, .. } if !why.damaged_lines);
        if let Some(cache) = &mut self.cache
            && !again
        {
            cache
                .verdicts
                .insert(r.id.clone(), (rests_on, stamps, c.clone()));
        }
        c
    }

    /// Look for what proves the context of `r` later than `since`.
    fn prove(&mut self, r: &Record, since: &str, mut sentences: bool) -> Context {
        let mut problem = match self.began_after(r, since) {
            Ok(true) => return Context::Shown,
            Ok(false) => None,
            Err(why) => Some(Problem::unread(why)),
        };
        let asked = collapse(r.asked.as_deref().unwrap_or(""));
        // The transcript, which costs more to read, only when the archive
        // does not say.
        for archive in [true, false] {
            let s = self.source(&r.session, archive, Some(since));
            problem = Problem::of(problem, s.problem.clone());
            let Some(m) = message_of(&s.messages, r) else {
                continue;
            };
            sentences = true;
            let later = collapse(m.asked.as_deref().unwrap_or(""));
            // Either may be cut at its start.
            let (a, l) = (
                asked.trim_start_matches("..."),
                later.trim_start_matches("..."),
            );
            if a.is_empty() || (!l.is_empty() && l.ends_with(a)) {
                return Context::Shown;
            }
            if let Some(part) = m.asked.clone().filter(|_| !l.is_empty() && a.ends_with(l)) {
                return Context::Later(part);
            }
        }
        match problem {
            Some(why) => Context::Undecided { sentences, why },
            None => Context::Withheld { sentences },
        }
    }

    /// The chat was rewritten since its last note, and not read again.
    fn rewritten(&self, session: &str) -> bool {
        self.entry(session)
            .is_ok_and(|e| e.state == State::Rewritten)
    }
}

/// `records` as a view shows them: without context the chat's boundary
/// leaves out ([`Record::withheld`]), and with what to ask the person before
/// relying on one ([`Record::review`]). Never written back. Give only the
/// records the view shows: deciding on one may read its chat. A server keeps
/// `cache` between its calls.
pub fn records_for_view(
    data: &Path,
    mut records: Vec<Record>,
    cache: &mut ViewCache,
) -> Vec<Record> {
    let mut reader = ContextReader::new(data, Some(cache));
    for r in &mut records {
        let c = reader.context(r);
        if !matches!(c, Context::Shown) {
            c.strip(r);
            r.withheld = Some(WITHHELD.to_string());
        } else if r.context_removed.is_some() {
            r.withheld = Some(REMOVED.to_string());
        }
        let open = r.confirmed.is_none();
        let review = match r.state {
            // Nobody relies on these.
            RecordState::Superseded | RecordState::Rejected => None,
            _ if r.message_gone.is_some() => Some(MESSAGE_GONE),
            _ if r.message_unchecked.is_some() => Some(MESSAGE_UNCHECKED),
            _ if open && r.withheld.is_some() && r.asked.is_none() && r.quote_is_short() => {
                Some(ANSWER_ALONE)
            }
            RecordState::Current if open && reader.rewritten(&r.session) => Some(CHAT_CHANGED),
            _ => None,
        };
        r.review = review.map(str::to_string);
    }
    records
}

/// Leave out of `changes` the sentences around a quote that a view of the
/// record (in `all`) does not show: what an answer and the run log say.
pub(crate) fn hide_in_changes(data: &Path, changes: &mut [Change], all: &[Record]) {
    let mut reader = ContextReader::new(data, None);
    for c in changes {
        if c.before.is_none() && c.after.is_none() {
            continue;
        }
        let Some(r) = all.iter().find(|r| r.id == c.id) else {
            continue;
        };
        // Not `asked`: a change does not carry it.
        let mut r = Record {
            asked: None,
            ..r.clone()
        };
        reader.context(&r).strip(&mut r);
        if r.before.is_none() && r.after.is_none() {
            (c.before, c.after) = (None, None);
            c.withheld = Some(WITHHELD.to_string());
        }
    }
}

/// A record whose context cannot be decided on now, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Undecided {
    pub id: String,
    pub reason: String,
}

/// Which records hold context a view withholds. Ids only, never their text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ContextReport {
    pub dry_run: bool,
    /// Records with context that is not shown to lie after the boundary:
    /// removed from them, or in a dry run what would be.
    pub affected: Vec<String>,
    /// Records whose chat is not in the queue, whose boundary cannot be
    /// decided now, or whose transcript or archive cannot be read: withheld
    /// in every view, and left as they are.
    pub undecided: Vec<Undecided>,
    pub warnings: Vec<String>,
}

/// A root the person had configured and took out again leaves its chats to
/// the learned root's time.
const NAMED_BEFORE: &str = "If the person once named a transcripts folder in [sessions] roots of _europenny/europenny.toml and took it out, naming that folder there again (before --remove) keeps the context of the chats below it and shows it\n";

/// The run log is only ever added to.
const RUN_LOG_STAYS: &str =
    "Lines already in the run log, which can hold the sentences around a quote, are not changed";

impl ContextReport {
    pub fn render_text(&self) -> String {
        let mut s = String::new();
        let n = self.affected.len();
        s.push_str(&match (n, self.dry_run) {
            (0, _) => "no record holds earlier context to remove\n".to_string(),
            (_, true) => format!(
                "dry run (nothing changed): {n} record(s) hold earlier context that no view shows: {}\n--remove deletes that text from them; the quote stays, and there is no undo. {RUN_LOG_STAYS}\n",
                self.affected.join(", ")
            ),
            (_, false) => format!(
                "removed the earlier context of {n} record(s): {}\n{RUN_LOG_STAYS}\n",
                self.affected.join(", ")
            ),
        });
        if !self.undecided.is_empty() {
            s.push_str(&format!(
                "left as they are, withheld in every view: {} record(s) that cannot be decided on now\n",
                self.undecided.len()
            ));
            for u in &self.undecided {
                s.push_str(&format!(
                    "  {}: {}\n",
                    u.id,
                    europenny_facts::one_line(&u.reason)
                ));
            }
        }
        if n + self.undecided.len() > 0 {
            s.push_str(NAMED_BEFORE);
        }
        for w in &self.warnings {
            s.push_str(&format!("warning: {}\n", europenny_facts::one_line(w)));
        }
        s
    }
}

/// The records whose stored context the views withhold; with `remove` that
/// text is deleted from `decisions.md`, under the write lock with a run log
/// line. The quote and everything else stay. There is no undo. The caller
/// refuses it under `EUROPENNY_SESSION_RUN`.
pub fn old_context(data: &Path, now: &str, remove: bool) -> Result<ContextReport, SessionError> {
    if !data.is_dir() {
        return Err(SessionError::DataNotFound(europenny_intake::shown(data)));
    }
    let lock = match remove {
        true => Some(JournalLock::acquire(data)?),
        false => None,
    };
    let mut all = read_records(data)?;
    let mut reader = ContextReader::new(data, None);
    let mut rep = ContextReport {
        dry_run: !remove,
        ..ContextReport::default()
    };
    for r in &mut all {
        match reader.context(r) {
            Context::Shown => continue,
            Context::Undecided { why, .. } => {
                rep.undecided.push(Undecided {
                    id: r.id.clone(),
                    reason: why.why,
                });
                continue;
            }
            c => c.strip(r),
        }
        // What is left is shown to be later.
        r.context_since = reader.since(&r.session).ok().flatten();
        r.context_removed = Some(now.to_string());
        rep.affected.push(r.id.clone());
    }
    if let (Some(lock), false) = (lock, rep.affected.is_empty()) {
        lock.replace_tool_file(&[], DECISIONS_NAME, render(&all).as_bytes())?;
        let mut e = JournalEntry::new("session_context", "removed");
        for id in &rep.affected {
            e = e.id(id.clone());
        }
        rep.warnings.extend(lock.note(&e.detail(
            "the person had context from before the chats' boundary removed from these records",
        )));
    }
    Ok(rep)
}
