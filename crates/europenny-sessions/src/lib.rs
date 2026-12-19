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
mod guide;
mod names;
mod note;
mod notefile;
mod project;
mod queue;
mod record;
mod transcript;

pub use digest::{
    DigestRequest, DigestTurn, MESSAGE_CHARS, PAGE_CHARS, REPLY_CHARS, SessionDigest,
    session_digest,
};
pub use error::SessionError;
pub use guide::{SESSION_GUIDE, session_guide};
pub use names::{
    MAX_SESSION_CHARS, MAX_TOPIC_CHARS, areas, is_network_or_device, root_problem,
    session_id_problem, topic_problem, transcript_path_problem,
};
pub use note::{
    AreaSummary, By, Change, ConfirmOutcome, DecisionList, DecisionSummary, GUIDE_HINT,
    LONG_MESSAGE_CHARS, LogDraft, MAX_ITEMS, MAX_QUOTE_CHARS, MAX_TEXT_CHARS, NoteDraft,
    NoteOutcome, ResolutionDraft, Scalar, UNATTENDED_MARK, agrees, candidate_topic, confirm,
    decision_summary, draft_problems, list_decisions, note_session, read_records,
};
pub use notefile::{
    NoteLog, NoteResolution, SessionNote, current_blocks, parse_note_file, render_area_log,
    render_note_file,
};
pub use project::{
    CANDIDATES_FILE, CARD_LOG_BLOCKS, Candidate, CandidateState, DistinctFrom, FieldChange,
    GENERAL_AREA, Likeness, LogBlock, MAX_WHERE, NOT_A_PROJECT, NewProject, PROJECT_AREA_PREFIX,
    PROJECTS_FILE, Project, ProjectCard, ProjectList, ProjectOutcome, ProjectSet, ProjectState,
    Resemblance, SetAction, UNATTENDED_UNSEEN_MAX, alike, all_areas, cwd_projects, likeness,
    list_projects, log_file_name, normalised, overview_line as projects_overview_line,
    parse_candidates, parse_projects, project_card, read_candidates, read_projects,
    render_candidates, render_projects, resembling, set_project, slug_problem, tell_changed_line,
    tell_line, unknown_project, where_problem,
};
pub use queue::{
    Beyond, Coverage, MAX_HOOK_INPUT, QUEUE_FILE, QueueEntry, QueueFile, QueueView, REWRITTEN,
    RUN_ENV, Registered, SESSIONS_DIR, SPOOL_BAD_DIR, SPOOL_TMP_PREFIX, SessionsConfig, Spool,
    SpoolMark, Stat, State, SweepReport, below_root, beyond_noted, coverage, find_in_roots,
    gone_before_read, link_on_the_way, mark, mark_start, newest, noted_part, now_text,
    parse_hook_input, partly_read, queue_view, read_queue, read_spool, register,
    register_from_roots, sessions_config, settle_beyond, spool_waiting, start_line, stat, stat_of,
    sweep, tmp_is_young,
};
pub use record::{
    DECISIONS_FILE, Kind, Record, RecordState, parse as parse_decisions, record_id,
    render as render_decisions, settle,
};
pub use transcript::{
    ABBREVIATIONS, CONTEXT_CHARS, MAX_ASKED_CHARS, MAX_LINE_BYTES, MAX_MESSAGE_CHARS,
    MAX_REPLY_CHARS, Probe, QuoteCheck, ReadStats, SHORT_QUOTE_CHARS, STAMP_HASH_HEX, Segment,
    Transcript, TranscriptError, TranscriptFormat, TypedMessage, WHOLE_MESSAGE_CHARS, boundary,
    collapse, ends_with_mark, parse_stamp, probe, read_transcript, read_transcript_at,
    read_transcript_file, read_transcript_file_at, segments_of, sentences,
};

#[cfg(test)]
mod acceptance;
