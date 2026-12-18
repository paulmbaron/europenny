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
//! use moneypenny_bank::{FindingsConfig, Profile, Store, Date, findings, parse_csv};
//! # fn main() -> Result<(), moneypenny_bank::BankError> {
//! let profile = Profile::builtin("c24")?;
//! let bytes = std::fs::read("export.csv").map_err(|source| moneypenny_bank::BankError::Io {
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

mod amount;
mod csv_import;
mod date;
mod error;
mod findings;
mod model;
mod normalize;
mod profile;
mod query;
mod recurring;
mod store;
#[cfg(test)]
mod testutil;

pub use amount::{AmountFormat, SignConvention, format_minor, parse_amount};
pub use csv_import::parse_csv;
pub use date::{Date, days_in_month};
pub use error::{BankError, Result};
pub use findings::{
    Acknowledgement, DataHorizon, Finding, FindingKind, FindingsConfig, Severity, UNCHECKED_LISTED,
    UncheckedPayment, apply_acknowledgements, data_horizon, data_horizon_with, finding_id,
    findings, findings_with, series_findings,
};
pub use model::{Direction, ParsedRow, Transaction, TxKind};
pub use normalize::{normalize_iban, normalize_payee};
pub use profile::{BUILTIN_PROFILES, Columns, Profile};
pub use query::{CounterpartyQuery, CounterpartyReport, DirectionTotal, counterparty_report};
pub use recurring::{
    AmountKind, Cadence, Candidate, Detection, Initiator, MIN_OCCURRENCES, MatchQuality,
    Occurrence, ScheduleChange, Series, SeriesClass, SeriesMatch, counterparty_key, detect_series,
};
pub use store::{ImportRecord, ImportReport, SCHEMA_VERSION, Store};
