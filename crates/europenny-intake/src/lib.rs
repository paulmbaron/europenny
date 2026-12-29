//! Document intake for europenny: the clerk and the checker.
//!
//! europenny makes no model and no network call. The session reads the
//! document; this crate lists the inbox, suggests the subject, checks the
//! session's draft against the real fact base, files the sheet with its
//! originals all or nothing, and makes the small edits that follow (review,
//! deadline done). Whatever a careless caller sends, the data folder stays
//! consistent: no original is lost or overwritten, no sheet is written that
//! `europenny facts check` would reject, nothing is written outside the data
//! folder, and every refusal says what to do instead.

mod config;
mod correct;
mod digest;
mod draft;
mod drop;
mod error;
mod held;
mod inbox;
mod index_scope;
#[cfg(test)]
mod index_tests;
mod index_write;
mod journal;
mod lock;
mod outside;
#[cfg(test)]
mod outside_tests;
mod pdf;
mod pull;
mod read_check;
mod recover;
mod review;
mod safety;
mod suggest;
mod write;

#[cfg(test)]
mod testutil;

pub use config::{DEFAULT_MAX_ORIGINAL_MB, Folders, IntakeConfig, used_before};
pub use digest::{
    DEADLINE_DAYS, DIGEST_TARGET_CHARS, Digest, DigestOptions, EVENT_LIST_CAP, Event, FiledLine,
    MARKER_FILE, MarkRead, Section, Since, digest, digest_read_until, digest_unseen, events_of,
    mark_read, split_events,
};
pub use draft::{DraftCheck, Problem, check_draft};
pub use drop::{
    CONFIG_FILE, DEFAULT_MAX_FILES, DEFAULT_MAX_PLACEHOLDERS, DROP_MARKER, DropConfig, DropEntry,
    DropInit, DropInitOptions, SystemDirs, drop_init, drop_path_refusal, load_drop_config,
};
pub use error::IntakeError;
pub use held::{HELD_BYTES, HeldCheck, Standing};
pub use inbox::{
    FileKind, FileState, InboxFile, InboxListing, MAX_LISTED, PageGroup, human_size, list_inbox,
};
pub use index_scope::{
    Counts, Coverage, DEFAULT_TODO_LIMIT, EntryChecker, EntryState, FileStatus, Gap, IndexScope,
    IndexState, IndexTodo, OPEN_ITEMS, RootCounts, TodoFile, TodoGroup, TodoOptions, clutter_name,
    coverage, coverage_fingerprint, index_todo, is_area_name, not_local, path_meta,
};
pub use index_write::{
    EntryCheck, EntryWritten, HadSince, INDEX_GUIDE, PruneReport, SourceStamp, check_entry,
    check_entry_seen, index_stat, prune_index, write_entry, write_entry_seen,
};
pub use journal::{
    JOURNAL_FILE, Journal, JournalEntry, JournalLock, data_dir_of_store, journal_warning,
    note_inbox_file, read_journal, read_journal_since,
};
pub use outside::{is_document, is_picture, outside_path_refusal};
pub use pdf::{MAX_PDF_BYTES, PageCount, count_pages, is_pdf_name, pdf_page_count};
pub use pull::{
    DUPLICATES_DIR, PullOptions, PullReport, PullRun, PullSkip, PulledDuplicate, PulledFile,
    SETTLE, SkipReason, pull, pull_configured,
};
pub use read_check::{PageTotal, page_total, read_problems};
pub use recover::{Leftover, LeftoverState, RecoveryReport, recover};
pub use review::{
    BulkReview, EditOutcome, SkippedSheet, find_sheet, mark_deadline_done, review_all_clean,
    review_sheet,
};
pub use safety::{
    MAX_ID_CHARS, MAX_VAULT_CHARS, canonical_inside, check_folder_setting, check_id, check_vault,
    is_link, plain_segments, shown, spelling_on_disk, tool_subdir,
};
pub use suggest::{
    MAX_SUGGESTIONS, PayeeSeries, Strength, SubjectMatch, payee_series, suggest_subjects,
};
pub use write::{
    MAX_ORIGINALS, PlannedOriginal, WriteError, WriteOutcome, WritePlan, WriteRequest, plan_write,
    receipt, receipt_problem, write_sheet, write_sheet_checked,
};
