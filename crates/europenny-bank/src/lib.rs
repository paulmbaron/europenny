//! Bank import through CSV profiles, transaction store, recurring series and findings.
//!
//! The bank is ground truth for money. This crate reads a bank's CSV export
//! through a [`Profile`], stores the bookings in SQLite without duplicates,
//! detects recurring series, tells obligations from spending habits and
//! reports what a person should act on or confirm about obligations: a
//! payment that did not happen, a series that stopped, an amount or payment
//! day that changed, a new series, a payment made twice. Findings have
//! stable ids that a person can acknowledge.
//!
//! ```no_run
//! use europenny_bank::{FindingsConfig, Profile, Store, Date, findings, parse_csv};
//! # fn main() -> Result<(), europenny_bank::BankError> {
//! let profile = Profile::load(std::path::Path::new("profile.toml"))?;
//! let bytes = std::fs::read("export.csv").map_err(|source| europenny_bank::BankError::Io {
//!     path: "export.csv".into(),
//!     source,
//! })?;
//! let rows = parse_csv(&bytes, &profile)?;
//! let mut store = Store::open(std::path::Path::new("bank.db"))?;
//! store.import(&rows, "export.csv", "2026-12-04T08:00:00Z")?;
//! let txns = store.transactions(None, None)?;
//! for f in findings(&txns, Date::parse_iso("2026-12-04")?, &FindingsConfig::default()) {
//!     println!("{}", f.message);
//! }
//! # Ok(())
//! # }
//! ```
//!
//! The library never reads the system clock: import timestamps and the
//! "as of" date for findings come from the caller.

mod allocation;
mod amount;
pub mod anchors;
pub mod answers;
pub mod assess;
pub mod coverage;
mod csv_import;
mod date;
mod encoding;
mod error;
mod findings;
pub mod ids;
pub mod matching;
mod model;
mod normalize;
mod period;
mod probe;
mod profile;
mod profile_check;
mod profile_store;
mod query;
mod recurring;
mod report;
mod running;
mod statement;
mod store;
#[cfg(test)]
mod testutil;

pub use amount::{
    AmountFormat, SignConvention, currency_minor_digits, format_amount, format_minor, parse_amount,
};
pub use anchors::{
    AccountCoverage, Anchor, AnchorAt, AnchorSource, Basis, Coverage, ProofBooking, ProofInterval,
    Shortfall, Stretch, account_stretches, coverage_from, csv_anchors, prove,
};
pub use answers::{Answer, Answered, FindingState, apply_answers, migration_notice, payment_key};
pub use assess::{
    AccountHorizon, Allocated, Assessment, ExpectedPayment, PaymentState, SeriesAssessment, assess,
    basis_phrase,
};
pub use coverage::{
    CoverageInterval, CoverageRow, CoverageState, Firmness, coverage_on, coverage_state,
    merge_coverage,
};
pub use csv_import::{
    CsvRead, RefusedRow, RepeatedBankId, bank_id_problem, looks_like_status, parse_csv,
    parse_csv_full, parse_csv_lenient, repeated_bank_ids,
};
pub use date::{Date, days_in_month};
pub use encoding::{Encoding, decode_single_byte};
pub use error::{BankError, NEWER_VERSION, Result};
pub use findings::{
    Acknowledgement, DataHorizon, Finding, FindingKind, FindingsConfig, PeriodNote, Severity,
    UNCHECKED_LISTED, UncheckedPayment, UncheckedPeriod, data_horizon, finding_id, findings,
    masked_account,
};
pub use matching::{account_resembles, default_account_problem};
pub use model::{Direction, ParsedRow, Transaction, TxKind};
pub use normalize::{normalize_iban, normalize_payee};
pub use probe::{DelimiterCandidate, PROBE_LINE_CHARS, PROBE_LINES, Probe, mask_numbers, probe};
pub use profile::{Columns, DEFAULT_REDATE_DAYS, Profile, RowOrder};
pub use profile_check::{
    AccountCount, DateCheck, ProfileCheck, SampleRow, check_profile, date_check,
};
pub use profile_store::{
    EUROPENNY_DIR, FOLDER_EXPECTED, FOLDER_PROFILE, FOLDER_SAMPLE_STEM, MAX_PROFILE_NAME,
    PROFILES_DIR, ProfileFolder, ProfileOutcome, ProfileWritten, check_profile_text,
    linked_folder_file, named_profile, profile_folder_files, profile_name_problem,
    profile_write_plan, stored_profile_path, stored_profile_rel, stored_profiles,
    temp_profile_name, write_profile,
};
pub use query::{CounterpartyQuery, CounterpartyReport, DirectionTotal, counterparty_report};
pub use recurring::{
    AmountKind, Cadence, Candidate, Detection, Initiator, MIN_OCCURRENCES, MatchQuality,
    Occurrence, ScheduleChange, Series, SeriesClass, SeriesMatch, counterparty_key, detect_series,
};
pub use report::{
    AccountReport, CsvDryRun, DateRange, Field, HeldCount, LACKS_SHOWN, NOT_APPLICABLE, Outcome,
    ReadCounts, ReportSource, SourceReport, StatementDryRun, csv_dry_run, csv_report,
    import_log_detail, read_refusal, render_report, statement_check_report, statement_dry_run,
    statement_report,
};
pub use running::{BalanceBreak, BalanceStretch, RunningBalance, check_running_balance};
pub use statement::{
    Balance, BalanceBy, BookingCandidate, CHECK_LISTED, DraftBooking, KnownBooking, ProvenBy,
    StatementCheck, StatementDraft, StatementRecord, StoredBooking, UndecidedLine, account_shown,
    check_statement, parse_statement_draft, source_path_problem,
};
pub use store::{
    AccountClosure, AccountStatus, AccountTally, BankStatus, BookingDetail, BookingSource,
    DRY_RUN_COPY_LIMIT, HeldAccepted, HeldRow, ImportRecord, ImportReport, LegacyStretch, Overlap,
    OverlapState, ReadImport, RetiredBooking, SCHEMA_VERSION, StatementWritten, Store, Twin,
    backup_name, broken_line, broken_proof_text, copy_size_problem, held_class, held_line,
    legacy_stretches, upgrade_note_text,
};
