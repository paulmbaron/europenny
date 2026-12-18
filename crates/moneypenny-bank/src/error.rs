//! The crate's error type.

use std::path::PathBuf;

/// Everything that can go wrong in the bank crate.
#[derive(Debug, thiserror::Error)]
pub enum BankError {
    /// A date string did not match the expected format.
    #[error("invalid date {input:?}: {reason}")]
    Date { input: String, reason: String },

    /// An amount string could not be parsed into minor units.
    #[error("invalid amount {input:?}: {reason}")]
    Amount { input: String, reason: String },

    /// A profile could not be parsed or is inconsistent.
    #[error("invalid profile: {0}")]
    Profile(String),

    /// No built-in profile has this name.
    #[error("unknown built-in profile {0:?}")]
    UnknownProfile(String),

    /// The export holds no data at all.
    #[error("the file is empty")]
    EmptyFile,

    /// A CSV export could not be read with the given profile.
    #[error("CSV line {line}: {reason}")]
    Csv { line: u64, reason: String },

    /// Reading a file failed.
    #[error("cannot read {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    /// The SQLite store reported an error.
    #[error("store: {0}")]
    Store(#[from] rusqlite::Error),

    /// The store was written by a newer version of moneypenny.
    #[error("store schema version {found} is newer than this build supports ({supported})")]
    SchemaTooNew { found: i64, supported: i64 },

    /// A value read back from the store is not valid.
    #[error("store holds an invalid value: {0}")]
    Corrupt(String),
}

/// Result alias for this crate.
pub type Result<T> = std::result::Result<T, BankError>;
