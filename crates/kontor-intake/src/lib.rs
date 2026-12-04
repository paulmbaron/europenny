//! Document intake for kontor: the clerk and the checker.
//!
//! kontor makes no model and no network call. The session reads the
//! document; this crate lists the inbox, suggests the subject, checks the
//! session's draft against the real fact base, files the sheet with its
//! originals all or nothing, and makes the small edits that follow (review,
//! deadline done). Whatever a careless caller sends, the data folder stays
//! consistent: no original is lost or overwritten, no sheet is written that
//! `kontor facts check` would reject, nothing is written outside the data
//! folder, and every refusal says what to do instead.

mod config;
mod draft;
mod error;
mod inbox;
mod review;
mod safety;
mod suggest;
mod write;

#[cfg(test)]
mod testutil;

pub use config::IntakeConfig;
pub use draft::{DraftCheck, Problem, check_draft};
pub use error::IntakeError;
pub use inbox::{FileKind, FileState, InboxFile, InboxListing, PageGroup, human_size, list_inbox};
pub use review::{EditOutcome, find_sheet, mark_deadline_done, review_sheet};
pub use safety::{
    MAX_ID_CHARS, MAX_VAULT_CHARS, canonical_inside, check_folder_setting, check_id, check_vault,
    is_link, plain_segments, shown,
};
pub use suggest::{
    MAX_SUGGESTIONS, PayeeSeries, Strength, SubjectMatch, payee_series, suggest_subjects,
};
pub use write::{
    PlannedOriginal, WriteError, WriteOutcome, WritePlan, WriteRequest, plan_write, write_sheet,
};
