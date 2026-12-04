//! Fact sheets: parsing, validation, integrity check, subject cards and deadlines.
//! See docs/SCHEMA.md. The library never reads the system clock and never touches the network.

mod base;
mod check;
mod model;
mod parse;
mod report;

pub use base::{
    CardFact, DeadlineEntry, DueDeadline, FactBase, FactsError, SheetRef, SubjectCard,
    SubjectSummary,
};
pub use model::{Config, Deadline, Fact, Level, Reviewed, Sheet, SheetType, Status, Value};
pub use parse::{Location, Parsed, parse_iso_date, parse_sheet, split_frontmatter, valid_key};
pub use report::{Finding, FindingKind, Report, Severity, Side, UnreviewedSheet};
