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
//! read from the boundary, or a chat that began after it.

use std::collections::BTreeMap;
use std::path::Path;

use europenny_intake::{JournalEntry, JournalLock};
use serde::Serialize;

use crate::digest::{read_or_archive, read_queued_at};
use crate::error::SessionError;
use crate::note::{note_path, read_records};
use crate::notefile::parse_note_file;
use crate::queue::{
    QueueEntry, SessionsConfig, entry_read_from, hide_before, queue_view, read_own_file,
    sessions_config, typed_after,
};
use crate::record::{DECISIONS_NAME, Record, render};
use crate::transcript::{TypedMessage, collapse};

/// Said of a record whose message nothing holds any more.
pub const MESSAGE_GONE: &str = "its chat no longer holds this message, and no copy of it is kept: ask the person whether it still holds before relying on it (decision_confirm records their answer)";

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

/// Every typed message the tool's archive of `session` holds, of all its
/// stretches; none when there is no archive or it cannot be read.
pub(crate) fn archived_messages(a: Option<&crate::archive::Archive>) -> Vec<TypedMessage> {
    a.iter()
        .flat_map(|a| &a.stretches)
        .flat_map(|s| s.messages.iter().map(|m| m.typed()))
        .collect()
}

/// True when the chat `session` holds the message of `r`, in its archive or
/// its transcript as they are now.
pub(crate) fn chat_holds(data: &Path, session: &str, r: &Record) -> bool {
    let archive = crate::archive::read_archive(data, session).ok().flatten();
    message_of(&archived_messages(archive.as_ref()), r).is_some()
        || queue_view(data)
            .ok()
            .and_then(|q| q.find(session).cloned())
            .and_then(|e| read_or_archive(data, &e, &[]).ok())
            .is_some_and(|(t, ..)| message_of(&t.messages, r).is_some())
}

/// What may be shown of the context stored with a record.
enum Context {
    /// All of it.
    Shown,
    /// Only this later part of `asked`, and the sentences around the quote.
    Later(String),
    /// Not `asked`; the sentences around the quote, of the message itself,
    /// when `sentences`.
    Withheld { sentences: bool },
    /// None of it: the chat's boundary cannot be decided.
    Undecided,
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
            Context::Withheld { sentences } => {
                r.asked = None;
                sentences
            }
            Context::Undecided => {
                r.asked = None;
                false
            }
        };
        if !sentences {
            r.before = None;
            r.after = None;
        }
    }
}

/// Decides on stored context, reading each chat at most once and only when
/// a record needs it.
struct ContextReader<'a> {
    data: &'a Path,
    cfg: Result<SessionsConfig, String>,
    entries: Vec<QueueEntry>,
    /// The typed messages of a chat read from its boundary: its archive
    /// (`true`) or its transcript.
    read: BTreeMap<(String, bool), Vec<TypedMessage>>,
}

impl ContextReader<'_> {
    fn new(data: &Path) -> ContextReader<'_> {
        ContextReader {
            data,
            cfg: sessions_config(data).map_err(|e| e.to_string()),
            entries: queue_view(data).map(|q| q.entries).unwrap_or_default(),
            read: BTreeMap::new(),
        }
    }

    /// The boundary of the chat, `None` when it is read whole; `Err` when it
    /// cannot be decided (as for `search`, also for a chat not in the queue).
    fn since(&self, session: &str) -> Result<Option<String>, ()> {
        let e = self.entries.iter().find(|e| e.session_id == session);
        let cfg = self.cfg.as_ref().map_err(String::as_str);
        entry_read_from(e.ok_or(())?, cfg)
            .map(|r| r.since().map(str::to_string))
            .map_err(|_| ())
    }

    fn messages(&mut self, session: &str, archive: bool, since: &str) -> &[TypedMessage] {
        let (data, entries) = (self.data, &self.entries);
        self.read
            .entry((session.to_string(), archive))
            .or_insert_with(|| {
                let mut read = if archive {
                    let a = crate::archive::read_archive(data, session).ok().flatten();
                    a.iter()
                        .flat_map(|a| &a.stretches)
                        .map(|s| s.transcript(session, None))
                        .collect()
                } else {
                    entries
                        .iter()
                        .find(|e| e.session_id == session)
                        .and_then(|e| read_queued_at(session, &e.transcript, &[]).ok())
                        .map(|(t, _)| t)
                        .into_iter()
                        .collect::<Vec<_>>()
                };
                for t in &mut read {
                    hide_before(t, since);
                }
                read.into_iter().flat_map(|t| t.messages).collect()
            })
    }

    /// True when the chat of `r` began at or after `since`: by the first
    /// time in its transcript, as every note on it kept it. A note from the
    /// archive says nothing about the start.
    fn began_after(&self, r: &Record, since: &str) -> bool {
        r.from.is_none()
            && read_own_file(&note_path(self.data, &r.session))
                .ok()
                .flatten()
                .and_then(|t| parse_note_file(&t).ok())
                .is_some_and(|blocks| {
                    blocks
                        .iter()
                        .any(|b| b.resolutions.iter().any(|x| x.id == r.id))
                        && blocks
                            .iter()
                            .all(|b| typed_after(b.started.as_deref(), since))
                })
    }

    fn context(&mut self, r: &Record) -> Context {
        if r.asked.is_none() && r.before.is_none() && r.after.is_none() {
            return Context::Shown;
        }
        let since = match self.since(&r.session) {
            Ok(None) => return Context::Shown,
            Ok(Some(s)) => s,
            Err(()) => return Context::Undecided,
        };
        if typed_after(r.context_since.as_deref(), &since) {
            return Context::Shown;
        }
        let mut sentences = typed_after(r.stated.as_deref(), &since);
        if r.stated.is_some() && !sentences {
            return Context::Withheld { sentences };
        }
        if (sentences && r.asked.is_none()) || self.began_after(r, &since) {
            return Context::Shown;
        }
        let asked = collapse(r.asked.as_deref().unwrap_or(""));
        // The transcript, which costs more to read, only when the archive
        // does not say.
        for archive in [true, false] {
            let Some(m) = message_of(self.messages(&r.session, archive, &since), r) else {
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
        Context::Withheld { sentences }
    }
}

/// The records as a view shows them: without context the chat's boundary
/// leaves out ([`Record::withheld`]), and with what to ask the person before
/// relying on one ([`Record::review`]). Never written back.
pub(crate) fn for_view(data: &Path, mut records: Vec<Record>) -> Vec<Record> {
    let mut reader = ContextReader::new(data);
    for r in &mut records {
        let c = reader.context(r);
        if !matches!(c, Context::Shown) {
            c.strip(r);
            r.withheld = Some(WITHHELD.to_string());
        } else if r.context_removed.is_some() {
            r.withheld = Some(REMOVED.to_string());
        }
        r.review = if r.message_gone.is_some() {
            Some(MESSAGE_GONE.to_string())
        } else if r.withheld.is_some()
            && r.asked.is_none()
            && r.quote_is_short()
            && r.confirmed.is_none()
        {
            Some(ANSWER_ALONE.to_string())
        } else {
            None
        };
    }
    records
}

/// Which records hold context a view withholds. Ids only, never their text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ContextReport {
    pub dry_run: bool,
    /// Records with context that is not shown to lie after the boundary:
    /// removed from them, or in a dry run what would be.
    pub affected: Vec<String>,
    /// Records whose chat is not in the queue, or whose boundary cannot be
    /// decided now: withheld in every view, and left as they are.
    pub undecided: Vec<String>,
    pub warnings: Vec<String>,
}

impl ContextReport {
    pub fn render_text(&self) -> String {
        let mut s = String::new();
        let n = self.affected.len();
        s.push_str(&match (n, self.dry_run) {
            (0, _) => "no record holds earlier context to remove\n".to_string(),
            (_, true) => format!(
                "dry run (nothing changed): {n} record(s) hold earlier context that no view shows: {}\n--remove deletes that text from them; the quote stays, and there is no undo\n",
                self.affected.join(", ")
            ),
            (_, false) => format!(
                "removed the earlier context of {n} record(s): {}\n",
                self.affected.join(", ")
            ),
        });
        if !self.undecided.is_empty() {
            s.push_str(&format!(
                "left as they are, withheld in every view: {} record(s) whose chat is not in the queue, or whose boundary cannot be decided now: {}\n",
                self.undecided.len(),
                self.undecided.join(", ")
            ));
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
    let mut reader = ContextReader::new(data);
    let mut rep = ContextReport {
        dry_run: !remove,
        ..ContextReport::default()
    };
    for r in &mut all {
        match reader.context(r) {
            Context::Shown => continue,
            Context::Undecided => {
                rep.undecided.push(r.id.clone());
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

/// The decision records as a view shows them: what every reader that is not
/// about to write them uses.
pub fn shown_records(data: &Path) -> Result<Vec<Record>, SessionError> {
    Ok(for_view(data, read_records(data)?))
}
