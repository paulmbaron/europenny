//! What a record still rests on, and what a view says when that is gone.
//!
//! A record's words are proven by the typed message they come from: in the
//! transcript, in the tool's archive, or in a chat that holds a copy of it.
//! A re-read ([`crate::note_session`] with `reread`) looks for that message
//! and marks a record nothing holds any more ([`Record::message_gone`]).
//! The record stays what it was: a transcript that lost its end does not
//! say that the person changed their mind. The person's yes settles it.

use std::path::Path;

use crate::digest::read_or_archive;
use crate::error::SessionError;
use crate::note::read_records;
use crate::queue::queue_view;
use crate::record::Record;
use crate::transcript::TypedMessage;

/// Said of a record whose message nothing holds any more.
pub const MESSAGE_GONE: &str = "its chat no longer holds this message, and no copy of it is kept: ask the person whether it still holds before relying on it (decision_confirm records their answer)";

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

/// The records as a view shows them: with what to ask the person before
/// relying on one ([`Record::review`]). Never written back.
pub(crate) fn for_view(mut records: Vec<Record>) -> Vec<Record> {
    for r in &mut records {
        r.review = r.message_gone.as_ref().map(|_| MESSAGE_GONE.to_string());
    }
    records
}

/// The decision records as a view shows them: what every reader that is not
/// about to write them uses.
pub fn shown_records(data: &Path) -> Result<Vec<Record>, SessionError> {
    Ok(for_view(read_records(data)?))
}
