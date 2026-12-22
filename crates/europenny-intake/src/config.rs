//! Where the data folder and its inbox are, and how sheets are read.

use std::path::{Path, PathBuf};

use europenny_facts::{Config, FactBase};

use crate::drop::SystemDirs;
use crate::error::IntakeError;

/// Settings of the intake: the data folder, the inbox folder name inside it and
/// the facts crate's parse settings (sheets folder, user aliases).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntakeConfig {
    pub data_dir: PathBuf,
    /// Name of the inbox folder inside the data folder; default `eingang`.
    pub inbox_dir: String,
    pub facts: Config,
    /// Largest original a write files, in bytes; default
    /// [`DEFAULT_MAX_ORIGINAL_MB`] MB.
    pub max_original_bytes: u64,
    /// System folders a drop folder may not be or lie in; from the
    /// environment by default.
    pub system_dirs: SystemDirs,
    /// True when a write may copy originals from outside the inbox, named by
    /// absolute path: only with the person present (the full profile).
    pub outside_originals: bool,
}

/// The default size limit per original, in megabytes (1024 * 1024 bytes).
pub const DEFAULT_MAX_ORIGINAL_MB: u64 = 250;

impl IntakeConfig {
    /// Defaults: inbox `eingang`, sheets in `akten`, no user alias, at most
    /// 250 MB per original.
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        IntakeConfig {
            data_dir: data_dir.into(),
            inbox_dir: "eingang".to_string(),
            facts: Config::default(),
            max_original_bytes: DEFAULT_MAX_ORIGINAL_MB * 1024 * 1024,
            system_dirs: SystemDirs::from_env(),
            outside_originals: false,
        }
    }

    pub fn with_inbox_dir(mut self, name: &str) -> Self {
        self.inbox_dir = name.to_string();
        self
    }

    /// The size limit per original in megabytes.
    pub fn with_max_original_mb(mut self, mb: u64) -> Self {
        self.max_original_bytes = mb.saturating_mul(1024 * 1024);
        self
    }

    /// Other system folders for the drop folder rules (tests use
    /// [`SystemDirs::none`], their temporary folders lie in AppData).
    pub fn with_system_dirs(mut self, dirs: SystemDirs) -> Self {
        self.system_dirs = dirs;
        self
    }

    /// Allow originals from outside the inbox.
    pub fn with_outside_originals(mut self, on: bool) -> Self {
        self.outside_originals = on;
        self
    }

    pub fn with_facts(mut self, facts: Config) -> Self {
        self.facts = facts;
        self
    }

    /// `<data>/<inbox>`.
    pub fn inbox_path(&self) -> PathBuf {
        self.data_dir.join(&self.inbox_dir)
    }

    /// Load all sheets with the real loader.
    pub fn load_base(&self) -> Result<FactBase, IntakeError> {
        self.require_data()?;
        Ok(FactBase::load(&self.data_dir, &self.facts)?)
    }

    /// An error when the data folder does not exist.
    pub fn require_data(&self) -> Result<&Path, IntakeError> {
        if self.data_dir.is_dir() {
            Ok(&self.data_dir)
        } else {
            Err(IntakeError::DataNotFound(self.data_dir.clone()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_paths() {
        let c = IntakeConfig::new("d")
            .with_inbox_dir("inbox")
            .with_facts(Config::default().with_sheets_dir("papiere"));
        assert_eq!(c.inbox_path(), Path::new("d").join("inbox"));
        assert_eq!(c.facts.sheets_dir(), "papiere");
        assert!(matches!(c.load_base(), Err(IntakeError::DataNotFound(_))));
        let tmp = tempfile::tempdir().unwrap();
        let c = IntakeConfig::new(tmp.path());
        assert_eq!(c.inbox_dir, "eingang");
        assert!(c.require_data().is_ok());
        assert_eq!(c.load_base().unwrap().sheets().len(), 0);
        assert_eq!(c.max_original_bytes, 250 * 1024 * 1024);
        assert_eq!(
            c.clone().with_max_original_mb(1).max_original_bytes,
            1024 * 1024
        );
        assert_eq!(c.system_dirs, SystemDirs::from_env());
        assert_eq!(
            c.with_system_dirs(SystemDirs::none()).system_dirs,
            SystemDirs::none()
        );
    }
}
