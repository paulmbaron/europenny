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
//! `sessions/` (spool, queue, notes, area logs, the archive of typed
//! messages in `sessions/raw/`). No file of the person is
//! written, and a transcript is only ever read. See docs/SESSIONS.md.

mod agents;
mod archive;
mod background;
mod client;
mod closing;
mod commands;
mod digest;
mod disk;
mod error;
mod guide;
mod handed;
mod kinds;
mod live;
mod names;
mod note;
mod notefile;
mod onboarding;
mod packed;
mod pointers;
mod project;
mod proof;
mod queue;
mod recent;
mod record;
mod setup;
mod strand;
mod transcript;
mod update;

pub use archive::{
    ARCHIVE_VERSION, ARCHIVED_FROM, Archive, ArchiveLine, ArchiveStep, ArchiveSweep,
    ArchivedMessage, CHAT_READ_BOUND, ChatArchive, ChatCache, ChatMessage, ForgetReport,
    ForgottenWith, FromArchive, RAW_DIR, RAW_FOLDER, SWEEP_ARCHIVE_BYTES, Stretch, Sums,
    archive_order, archive_path, archived_chats, archived_chats_cached, forget, holds_typed,
    lost_beyond, parse_archive, plan_append, read_archive,
};
pub use background::{
    BACKGROUND_ITEM, Claim, EVERY_DAYS, LastRun, MAX_EVERY_DAYS, NotDue, RUN_SCRIPT, RunResult,
    STATE_ENV, SignIn, Switch, chat_started, claim, due, every, failure_to_tell, files_due,
    files_waiting, last_report, read_switch, run_folder, server_command, session_variable,
    start_failed, started_by_program, state_folder, switch_off, switch_on, waiting_for_run,
};
pub use client::{
    CLIENTS_FILE, Client, ClientHomes, FoundClient, codex_session, found_clients, next_clients,
    parse_clients,
};
pub use digest::{
    DigestRequest, DigestTurn, MESSAGE_CHARS, PAGE_CHARS, REPLY_CHARS, SessionDigest,
    session_digest,
};
pub use disk::{DISK_TIME, Disk, key_of, parent};
pub use error::SessionError;
pub use guide::{SESSION_GUIDE, session_guide};
pub use handed::{
    HANDED_FILE, Handed, KEPT_DAYS, Waiting, done_since, had_since, handed_in_prompt,
    handed_waiting, settle_handed, take_off,
};
pub use kinds::{FileKind, kind_of};
pub use live::{CURRENT, Caller, Watch, current_session};
pub use names::{
    MAX_SESSION_CHARS, MAX_TOPIC_CHARS, areas, is_network_or_device, root_problem,
    session_id_problem, topic_problem, transcript_path_problem,
};
pub use note::{
    AreaSummary, By, Change, ConfirmOutcome, DecisionList, DecisionSummary, GUIDE_HINT, LogDraft,
    LogLine, MAX_ITEMS, MAX_QUOTE_CHARS, MAX_TEXT_CHARS, NOT_SURE, NoteDraft, NoteOutcome,
    QUESTION_FOLLOWS, ResolutionDraft, Scalar, UNATTENDED_MARK, agrees, confirm, decision_summary,
    draft_problems, list_decisions, list_decisions_cached, log_lines, matter_topic, note_session,
    read_records, settled_deadlines,
};
pub use notefile::{
    NoteLog, NoteResolution, SessionNote, current_blocks, parse_note_file, render_area_log,
    render_note_file,
};
pub use onboarding::{
    Check, MAX_PAST_DAYS, NIGHTLY_DIR, Outside, POINTER_BLOCK, POINTER_END, POINTER_ITEM,
    POINTER_START, Past, REPORTS_DIR, Standing, chats_waiting, codex_server, move_back, read_past,
    setup_checks,
};
pub use project::{
    CARD_DECISIONS, CARD_LOG_BLOCKS, CARD_OPEN_BLOCKS, Checked, DistinctFrom, FieldChange,
    GENERAL_AREA, Likeness, LogBlock, MAX_EVIDENCE, MAX_WHERE, NOT_A_PROJECT, NewProject, OpenLine,
    Origin, PROJECT_AREA_PREFIX, PROJECTS_FILE, Project, ProjectCard, ProjectList, ProjectOutcome,
    ProjectSet, ProjectState, ProjectsView, Resemblance, SetAction, alike, all_areas, cwd_projects,
    evidence_problem, likeness, list_projects, log_file_name, normalised, not_created_line,
    overview_line as projects_overview_line, parse_projects, project_card, project_card_cached,
    projects_view, read_projects, render_projects, resembling, set_project, slug_problem,
    tell_changed_line, tell_line, unknown_project, where_problem,
};
pub use proof::{
    ContextReport, MESSAGE_GONE, Undecided, ViewCache, WITHHELD, old_context, records_for_view,
};
pub use queue::{
    Beyond, Coverage, Left, MAX_HOOK_INPUT, MarkStart, QUEUE_FILE, QueueEntry, QueueFile,
    QueueView, REWRITTEN, RUN_ENV, ReadFrom, Registered, SESSIONS_DIR, SPOOL_BAD_DIR,
    SPOOL_TMP_PREFIX, Seen, SessionsConfig, Spool, SpoolMark, Stat, State, SweepReport,
    after_learned, below_root, beyond_noted, boundary_for_new, closed, content_boundary, coverage,
    entry_read_from, find_in_roots, gone_before_read, hide_before, in_reading_run, link_on_the_way,
    mark, mark_start, mark_start_with, newest, not_started, noted_part, now_text, parse_hook_input,
    partly_read, queue_view, read_queue, read_spool, register, register_from_roots,
    sessions_config, settle_beyond, spool_waiting, stamp_read_from, start_line, start_refusal,
    stat, stat_of, sweep, sweep_with, tmp_is_young, visible,
};
pub use recent::{
    ChatWork, LIVE_BYTES, LIVE_CHAT_BYTES, LIVE_TIME, Origins, Reach, RecentRequest, RecentWork,
    Skip, Trace, WorkFile, WorkPlace, WorkTouch, archived_work, chat_work, normal_path,
    recent_work, traces,
};
pub use record::{
    DECISIONS_FILE, Kind, Record, RecordState, current_topics, other_topics_line,
    parse as parse_decisions, record_id, render as render_decisions, settle, topic_list,
    topics_line, version_id, words_digest,
};
pub use setup::{
    HookRoots, LEARNED_ROOT_FILE, LearnedRoot, MAX_LEARNED_ROOTS, NextRoots, OFFERED_FILE,
    RootsProblem, TELL_FILE, TRANSCRIPT_ROOT_NAME, create_problem, ensure_data_dir,
    learn_from_hook, learned_roots, next_learned_roots, offer_setup_once, parse_learned_roots,
    person_line, read_learned_roots, root_of_transcript, salvage_roots, set_aside_name,
};
pub use strand::{
    DueIs, FADED_DAYS, Hint, ME, Matters, Now, NowLine, Strand, name_problem, now_view, strands,
};
pub use transcript::{
    ABBREVIATIONS, AssistantText, CONTEXT_CHARS, MAX_ASKED_CHARS, MAX_LINE_BYTES,
    MAX_MESSAGE_CHARS, MAX_PASTE_BYTES, MAX_REPLY_CHARS, PARSER_VERSION, Paste, Probe, QuoteCheck,
    ReadStats, Resume, SHORT_QUOTE_CHARS, STAMP_HASH_HEX, Segment, Transcript, TranscriptError,
    TranscriptFormat, TypedMessage, WHOLE_MESSAGE_CHARS, boundary, collapse, ends_with_mark,
    parse_stamp, probe, read_transcript, read_transcript_at, read_transcript_file,
    read_transcript_file_at, read_transcript_file_resumed, read_transcript_resumed, segments_of,
    sentences,
};
pub use update::{UPDATE_REMINDED_PREFIX, UPDATE_TOLD_PREFIX, newer_plugin, tell_update};

#[cfg(test)]
mod acceptance;
#[cfg(test)]
mod archive_tests;
#[cfg(test)]
mod background_tests;
#[cfg(test)]
mod boundary_tests;
#[cfg(test)]
mod client_tests;
#[cfg(test)]
mod live_tests;
#[cfg(test)]
mod onboarding_tests;
#[cfg(test)]
mod project_tests;
#[cfg(test)]
mod recent_tests;
#[cfg(test)]
mod replace_tests;
#[cfg(test)]
mod rewind_tests;
