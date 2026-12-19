//! Sessions and decisions for europenny: what was said is not lost.
//!
//! A hook registers every chat session ([`mark`], no lock, no transcript
//! read); a sweep folds the registrations into the queue and finds the
//! sessions whose hook never ran ([`sweep`]). A later session reads a
//! registered transcript through [`session_digest`] (the person's typed
//! messages, newest first, no tool output, no thinking) and hands over what
//! the person decided with the exact quote ([`note_session`]). The tool
//! makes no model call: it checks that every quote is whole sentences of
//! the person's own typed words, stores the decisions per area and topic
//! with the latest statement current, never removes one, and proposes,
//! never applies, what contradicts a fact sheet or comes from words that
//! cannot be told from a paste.
//!
//! Everything is written below `<data>/_europenny/`: `decisions.md` and
//! `sessions/` (spool, queue, notes, area logs). No file of the person is
//! written, and a transcript is only ever read. See docs/SESSIONS.md.

mod digest;
mod error;
mod names;
mod note;
mod notefile;
mod queue;
mod record;
mod transcript;

pub use digest::{
    DigestRequest, DigestTurn, MESSAGE_CHARS, PAGE_CHARS, REPLY_CHARS, SessionDigest,
    session_digest,
};
pub use error::SessionError;
pub use names::{
    MAX_SESSION_CHARS, MAX_TOPIC_CHARS, areas, is_network_or_device, root_problem,
    session_id_problem, topic_problem, transcript_path_problem,
};
pub use note::{
    By, Change, ConfirmOutcome, DecisionList, LONG_MESSAGE_CHARS, LogDraft, MAX_ITEMS,
    MAX_QUOTE_CHARS, MAX_TEXT_CHARS, NoteDraft, NoteOutcome, ResolutionDraft, Scalar,
    UNATTENDED_MARK, agrees, confirm, draft_problems, list_decisions, note_session, read_records,
};
pub use notefile::{NoteLog, NoteResolution, SessionNote, render_area_log};
pub use queue::{
    Coverage, MAX_HOOK_INPUT, QUEUE_FILE, QueueEntry, QueueFile, QueueView, RUN_ENV, Registered,
    SESSIONS_DIR, SPOOL_BAD_DIR, SPOOL_TMP_PREFIX, SessionsConfig, Spool, SpoolMark, Stat, State,
    SweepReport, below_root, coverage, gone_before_read, link_on_the_way, mark, newest, now_text,
    parse_hook_input, queue_view, read_queue, read_spool, register, sessions_config, spool_waiting,
    stat, stat_of, sweep, tmp_is_young,
};
pub use record::{
    DECISIONS_FILE, Kind, Record, RecordState, parse as parse_decisions, record_id,
    render as render_decisions, settle,
};
pub use transcript::{
    ABBREVIATIONS, CONTEXT_CHARS, MAX_ASKED_CHARS, MAX_LINE_BYTES, MAX_MESSAGE_CHARS,
    MAX_REPLY_CHARS, Probe, QuoteCheck, ReadStats, SHORT_QUOTE_CHARS, Segment, Transcript,
    TranscriptError, TranscriptFormat, TypedMessage, WHOLE_MESSAGE_CHARS, boundary, collapse,
    ends_with_mark, probe, read_transcript, read_transcript_file, segments_of, sentences,
};

#[cfg(test)]
mod acceptance;
