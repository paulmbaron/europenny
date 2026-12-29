//! Fact sheets: parsing, validation, integrity check, subject cards and deadlines.
//! See docs/SCHEMA.md. The library never reads the system clock and never touches the network.
//!
//! # Principle
//! Nothing disappears silently. A sheet stays in the model whenever its YAML parses
//! and its `subject` is readable; bad fields become issues. Unknown field names are
//! warnings. Supersession loops replace nothing. Equal-level disagreements are errors.
//!
//! # JSON contract (stable, for the MCP server)
//! * Dates are `"YYYY-MM-DD"` strings. Enums are lowercase strings.
//! * A fact value is flattened into its parent as a pair `"kind"` and `"value"`:
//!   `"number"` with the exact decimal as a **string** (`"512.40"`, never a float),
//!   `"text"`, `"date"` or `"bool"` (a JSON boolean).
//! * Numbers come from the scalar text as written. Text with a leading zero (`004711`),
//!   hex, exponent form or more digits than a decimal holds stays `"text"`. `refs` are
//!   always text. A quoted `"512.40"` and an unquoted `512.40` are the same number.
//! * `SubjectCard`: `subject`, `counterparties`, `facts[]` (`key`, `kind`, `value`,
//!   `unit`, `level`, `note`, `sheet`, `doc_date`, `reviewed`, `status`, `disputed`,
//!   `competing[]`, `newer_unknown`), `refs[]` (`key`, `value`, `sheet`),
//!   `open_deadlines[]`, `sheets[]`, `conflicts[]`, `issues[]`.
//! * `DeadlineReport`: `as_of`, `within_days`, `unreadable_sheets`, `items[]`; each item
//!   has `date`, `what`, `action`, `sheet`, `subject`, `sheet_status`, `overdue`, `days_until`.
//! * `Report`: `sheets_checked`, `findings[]` (`severity`, `kind`, `sheet`, `path`,
//!   `subject`, `key`, `a`, `b`, `message`), `unreviewed[]`.
//! * Public enums are `#[non_exhaustive]`; new variants and fields may be added.

mod base;
mod check;
mod compare;
pub mod coverage;
mod due;
pub mod edit;
mod entry_update;
mod hash;
pub mod index;
pub mod index_card;
pub mod matching;
mod model;
mod newer;
mod parse;
mod report;
mod settled;
pub mod vocab;
mod vocab_check;
mod yaml;

pub use base::{
    CardFact, CardRef, DeadlineEntry, DeadlineReport, DeadlineRisk, DueDeadline, FactBase,
    FactsError, LoadState, SheetRef, SubjectCard, SubjectSummary,
};
pub use compare::{Agreement, ROUNDING, compare, unit_currency, within_rounding};
pub use coverage::{
    ContentGap, Coverage, DeadlineCheck, DeadlineGap, Extent, PageClaim, READ_FIELD_HELP, ReadFrom,
    ReadRecord,
};
pub use due::{Matter, same_deadlines};
pub use entry_update::{
    ChangeKind, ENTRY_REVISION, EntryChange, EntryUpdate, NEW_DOCUMENT, entry_revision,
    revision_given, update_entry,
};
pub use hash::{sha256_copy, sha256_file, sha256_hex};
pub use index::{
    Entry, EntryDeadline, EntryFact, EntryFile, FOLDER_ENTRY_NAME, INDEX_DIR, IndexBase,
    MAX_ENTRY_BYTES, MAX_ENTRY_DEADLINES, MAX_ENTRY_FACTS, MAX_FOLDER_DEPTH, MAX_SUMMARY_CHARS,
    OPEN_ITEMS, OUTSIDE_DIR, ParsedEntry, STAMP_FIELDS, STANDARD_KINDS, TMP_SUFFIX,
    entries_to_remove, entry_location, entry_target, entry_vocab_findings, folder_depth,
    in_own_folder, index_dir_in_place, index_fingerprint, index_root_problem, is_outside,
    parse_entry, stamp_fields_given,
};
pub use index_card::{
    EntryMark, IndexDeadline, IndexDiffers, IndexDue, IndexFile, IndexPicture, IndexedFact,
    IndexedSide, Unchecked,
};
pub use model::person_aliases;
pub use model::{Config, Deadline, Fact, Level, Original, Reviewed, Scope, Sheet, Status, Value};
pub use newer::{NEWER_VERSION, is_newer_data, newer_version};
pub use parse::{
    Location, Parsed, has_control_chars, is_relative_inside, parse_iso_date, parse_sheet,
    split_frontmatter, valid_key,
};
pub use report::{Finding, FindingKind, Report, Severity, Side, UnreviewedSheet, one_line};
pub use settled::{Closed, DeadlineRef, StatedDeadline, named_deadline, stated_deadlines};
pub use vocab::{
    Cadence, KeyDef, KeyKind, KeyReading, TypeDef, TypeReading, VocabError, Vocabulary,
};
