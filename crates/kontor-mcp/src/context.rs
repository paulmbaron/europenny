//! Settings, the per-call context and loading of facts and bank data.

use std::path::{Path, PathBuf};

use chrono::NaiveDate;
use kontor_bank::{
    Date, Finding, FindingsConfig, ImportRecord, Store, Transaction, apply_acknowledgements,
    findings,
};
use kontor_facts::{Config, FactBase};

/// Where the data lives and how sheets are read. Fixed for the server's lifetime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// The data folder (vaults with their sheets folders).
    pub data_dir: PathBuf,
    /// The bank store; it may be missing.
    pub db_path: PathBuf,
    /// Name of the sheets folder inside each vault.
    pub sheets_dir: String,
    /// Names accepted as the `user` level.
    pub user_aliases: Vec<String>,
}

impl Settings {
    /// Defaults: the store at `<data>/_kontor/kontor.db`, sheets in `akten`.
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        let data_dir = data_dir.into();
        Settings {
            db_path: data_dir.join("_kontor").join("kontor.db"),
            data_dir,
            sheets_dir: "akten".to_string(),
            user_aliases: Vec::new(),
        }
    }

    /// The facts crate's parse settings.
    pub fn config(&self) -> Config {
        self.user_aliases.iter().fold(
            Config::default().with_sheets_dir(&self.sheets_dir),
            |c, a| c.with_user_alias(a),
        )
    }
}

/// What one tool call works with: settings, the date it treats as today and
/// the timestamp it records for acknowledgements.
#[derive(Debug, Clone)]
pub struct Ctx<'a> {
    /// Where the data lives.
    pub settings: &'a Settings,
    /// The default `as_of` date.
    pub today: NaiveDate,
    /// Timestamp recorded with an acknowledgement, for example `2026-12-04T08:00:00Z`.
    pub now: String,
}

/// The bank store with all its bookings, read for one call.
pub(crate) struct Bank {
    pub store: Store,
    pub txns: Vec<Transaction>,
}

impl Bank {
    /// Latest booking date in the store.
    pub fn latest_booking(&self) -> Option<Date> {
        self.txns.iter().map(|t| t.booking_date).max()
    }

    /// The most recent import, if the store recorded one.
    pub fn last_import(&self) -> Result<Option<ImportRecord>, String> {
        let imports = self
            .store
            .imports()
            .map_err(|e| format!("bank store: {e}"))?;
        Ok(imports
            .into_iter()
            .max_by(|a, b| a.imported_at.cmp(&b.imported_at)))
    }

    /// All findings as of a date (historic and acknowledged included), with
    /// acknowledgements applied.
    pub fn findings(&self, as_of: Date) -> Result<Vec<Finding>, String> {
        let mut list = findings(&self.txns, as_of, &FindingsConfig::default());
        let acks = self
            .store
            .acknowledgements()
            .map_err(|e| format!("bank store: {e}"))?;
        apply_acknowledgements(&mut list, &acks);
        Ok(list)
    }
}

/// The bank side: absent (nothing imported yet) or open.
pub(crate) enum BankState {
    Missing(PathBuf),
    Open(Bank),
}

/// The sentence for a missing store.
pub(crate) fn no_bank_message(path: &Path) -> String {
    format!(
        "no bank data has been imported (no store at {}); run `kontor bank import` first",
        display(path)
    )
}

/// A path with forward slashes, for messages.
pub(crate) fn display(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

impl Ctx<'_> {
    /// Load the fact sheets. A missing folder is an error message, not a panic.
    pub(crate) fn facts(&self) -> Result<FactBase, String> {
        FactBase::load(&self.settings.data_dir, &self.settings.config())
            .map_err(|e| format!("cannot read the fact sheets: {e}"))
    }

    /// Open the bank store if it exists. The store is never created here.
    pub(crate) fn bank(&self) -> Result<BankState, String> {
        let path = &self.settings.db_path;
        if !path.exists() {
            return Ok(BankState::Missing(path.clone()));
        }
        if !path.is_file() {
            return Err(format!("bank store {} is not a file", display(path)));
        }
        let store = Store::open(path)
            .map_err(|e| format!("cannot open the bank store {}: {e}", display(path)))?;
        let txns = store
            .transactions(None, None)
            .map_err(|e| format!("cannot read the bank store {}: {e}", display(path)))?;
        Ok(BankState::Open(Bank { store, txns }))
    }

    /// `as_of` from an argument, else today.
    pub(crate) fn as_of(&self, arg: Option<&str>) -> Result<NaiveDate, String> {
        match arg {
            None => Ok(self.today),
            Some(s) => parse_date(s, "as_of"),
        }
    }
}

/// Parse `YYYY-MM-DD` or say which argument is wrong.
pub(crate) fn parse_date(s: &str, what: &str) -> Result<NaiveDate, String> {
    kontor_facts::parse_iso_date(s)
        .ok_or_else(|| format!("{what} must be a date YYYY-MM-DD, got {s:?}"))
}

/// The bank crate's date type for a chrono date.
pub(crate) fn bank_date(d: NaiveDate) -> Result<Date, String> {
    Date::parse_iso(&d.to_string()).map_err(|e| format!("date {d}: {e}"))
}

#[cfg(test)]
pub(crate) mod testutil {
    //! Shared fixtures: the synthetic data folder and a store with both
    //! synthetic bank exports imported.

    use std::path::PathBuf;

    use chrono::NaiveDate;
    use kontor_bank::{Profile, Store, parse_csv};

    use super::{Ctx, Settings};

    pub fn fixtures() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
    }

    pub fn d(s: &str) -> NaiveDate {
        kontor_facts::parse_iso_date(s).unwrap()
    }

    /// A temporary folder with the bank fixtures imported into `kontor.db`.
    pub struct Env {
        pub settings: Settings,
        _tmp: tempfile::TempDir,
    }

    impl Env {
        pub fn ctx(&self) -> Ctx<'_> {
            Ctx {
                settings: &self.settings,
                today: d("2026-12-04"),
                now: "2026-12-04T08:00:00Z".to_string(),
            }
        }
    }

    pub fn import_fixtures(db: &std::path::Path) {
        let profile = Profile::builtin("c24").unwrap();
        let mut store = Store::open(db).unwrap();
        for (name, at) in [
            ("c24-2025-10-to-2026-08.csv", "2026-09-01T07:00:00Z"),
            ("c24-2026-07-to-2026-11.csv", "2026-12-01T07:00:00Z"),
        ] {
            let bytes = std::fs::read(fixtures().join("bank").join(name)).unwrap();
            let rows = parse_csv(&bytes, &profile).unwrap();
            store.import(&rows, name, at).unwrap();
        }
    }

    /// Fixture data folder plus an imported store.
    pub fn env() -> Env {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("kontor.db");
        import_fixtures(&db);
        let mut settings = Settings::new(fixtures().join("data"));
        settings.db_path = db;
        Env {
            settings,
            _tmp: tmp,
        }
    }

    /// Fixture data folder, no store.
    pub fn env_without_bank() -> Env {
        let tmp = tempfile::tempdir().unwrap();
        let mut settings = Settings::new(fixtures().join("data"));
        settings.db_path = tmp.path().join("missing.db");
        Env {
            settings,
            _tmp: tmp,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::*;
    use super::*;

    #[test]
    fn settings_defaults_and_config() {
        let mut s = Settings::new("data");
        assert_eq!(
            s.db_path,
            Path::new("data").join("_kontor").join("kontor.db")
        );
        assert_eq!(s.sheets_dir, "akten");
        s.user_aliases.push("Anna".into());
        s.sheets_dir = "papiere".into();
        let cfg = s.config();
        assert_eq!(cfg.sheets_dir(), "papiere");
        assert_eq!(cfg.user_aliases(), ["Anna".to_string()]);
    }

    #[test]
    fn missing_store_is_not_an_error_and_is_not_created() {
        let env = env_without_bank();
        let ctx = env.ctx();
        assert!(matches!(ctx.bank(), Ok(BankState::Missing(_))));
        assert!(!env.settings.db_path.exists());
        assert!(no_bank_message(&env.settings.db_path).contains("no bank data has been imported"));
    }

    #[test]
    fn store_that_is_a_folder_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let mut settings = Settings::new(fixtures().join("data"));
        settings.db_path = tmp.path().to_path_buf();
        let ctx = Ctx {
            settings: &settings,
            today: d("2026-12-04"),
            now: String::new(),
        };
        assert!(ctx.bank().err().unwrap().contains("is not a file"));
    }

    #[test]
    fn open_bank_reads_bookings_imports_and_findings() {
        let env = env();
        let BankState::Open(bank) = env.ctx().bank().unwrap() else {
            panic!("store expected");
        };
        assert_eq!(bank.latest_booking().unwrap().to_string(), "2026-11-30");
        let last = bank.last_import().unwrap().unwrap();
        assert_eq!(last.source_file, "c24-2026-07-to-2026-11.csv");
        let list = bank.findings(bank_date(d("2026-12-04")).unwrap()).unwrap();
        assert!(list.iter().any(|f| f.counterparty.contains("Streamflix")));
    }

    #[test]
    fn facts_load_and_missing_folder() {
        let env = env();
        assert!(env.ctx().facts().unwrap().sheets().len() > 5);
        let settings = Settings::new("no/such/folder");
        let ctx = Ctx {
            settings: &settings,
            today: d("2026-12-04"),
            now: String::new(),
        };
        assert!(ctx.facts().err().unwrap().contains("data folder not found"));
    }

    #[test]
    fn dates_parse_or_explain() {
        let env = env_without_bank();
        let ctx = env.ctx();
        assert_eq!(ctx.as_of(None).unwrap(), d("2026-12-04"));
        assert_eq!(ctx.as_of(Some("2026-01-31")).unwrap(), d("2026-01-31"));
        assert!(
            ctx.as_of(Some("31.01.2026"))
                .unwrap_err()
                .contains("as_of must be a date")
        );
        assert!(
            parse_date("2026-02-30", "from")
                .unwrap_err()
                .contains("from")
        );
        assert_eq!(
            bank_date(d("2026-02-28")).unwrap().to_string(),
            "2026-02-28"
        );
        assert_eq!(display(Path::new("a\\b")), "a/b");
    }
}
