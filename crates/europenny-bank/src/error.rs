//! The crate's error type.

use std::path::PathBuf;

/// What is said of a store or a profile a newer version wrote; the text of
/// `europenny_facts::NEWER_VERSION`, which this crate does not depend on (a
/// test of the CLI compares them).
pub const NEWER_VERSION: &str = "this was written by a newer europenny; restart this chat, and if that does not help say \"update europenny\"";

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

    /// No profile of this name is installed in the data folder.
    #[error(
        "no profile {0:?} is installed in the data folder; install one with `europenny bank profile-install` (examples in the repository's profiles/ folder) or write one with profile_write"
    )]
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

    /// The store was written by a newer version of europenny.
    #[error("{said} (store schema version {found}, this program supports {supported})", said = NEWER_VERSION)]
    SchemaTooNew { found: i64, supported: i64 },

    /// A write was refused before anything changed; the text says why and
    /// what to do instead.
    #[error("{0}")]
    Refused(String),

    /// An import stored nothing: its report says what it would have done
    /// and every refusal (`refusals`).
    #[error("nothing was imported: {}", .0.refusals.join("; "))]
    ImportRefused(Box<crate::store::ImportReport>),

    /// A value read back from the store is not valid.
    #[error("store holds an invalid value: {0}")]
    Corrupt(String),

    /// The file holds tables but none of the store's schema: another
    /// program's database, never opened as a store or changed.
    #[error(
        "{0} is not a europenny bank store (it has no schema_migrations table); it is left as it is"
    )]
    NotAStore(PathBuf),

    /// The store file, or its journal beside it, may not be written through:
    /// a link, not a regular file, or a file with another name.
    #[error("the bank store file {path} {reason}; it is not opened for writing")]
    Unsafe { path: PathBuf, reason: String },
}

/// Result alias for this crate.
pub type Result<T> = std::result::Result<T, BankError>;
