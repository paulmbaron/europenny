//! Where the data folder and its inbox are, and how sheets are read.

use std::path::{Path, PathBuf};

use europenny_facts::{Config, FactBase};
use serde::Deserialize;

use crate::drop::{CONFIG_FILE, SystemDirs};
use crate::error::{IntakeError, io_err};
use crate::safety::check_vault;

/// The names of the inbox folder and of the sheets folder inside each
/// vault. [`Folders::of`] is the one place that decides them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folders {
    pub inbox: String,
    pub sheets: String,
}

impl Default for Folders {
    /// The names of a data folder from before `[folders]`: `eingang` and
    /// `akten`.
    fn default() -> Self {
        Folders {
            inbox: "eingang".to_string(),
            sheets: Config::default().sheets_dir().to_string(),
        }
    }
}

/// The settings file a new data folder starts with.
const NEW_SETTINGS: &str = "# Settings of this europenny data folder.

# The names of the folders in it: what waits, and the sheets inside each top
# folder. Without this table europenny looks for eingang and akten.
[folders]
inbox = \"inbox\"
sheets = \"sheets\"

# To keep no copy of what you type in Claude Code chats, remove the # from the
# next two lines.
# [sessions]
# archive = false
";

impl Folders {
    /// The names for `data_dir`: a name given on the command line wins, then
    /// `[folders]` of its settings file, then the old defaults. An error
    /// when the table is there and cannot be used; a file without the table
    /// that does not parse is left to those who need the rest of it.
    pub fn of(
        data_dir: &Path,
        inbox: Option<&str>,
        sheets: Option<&str>,
    ) -> Result<Folders, IntakeError> {
        let mut f = match std::fs::read_to_string(settings_path(data_dir)) {
            Ok(text) => Folders::parse(&text)?,
            Err(_) => Folders::default(),
        };
        if let Some(n) = inbox {
            f.inbox = n.to_string();
        }
        if let Some(n) = sheets {
            f.sheets = n.to_string();
        }
        Ok(f)
    }

    /// The names in the text of a settings file. A pure decision.
    fn parse(text: &str) -> Result<Folders, IntakeError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Table {
            inbox: Option<String>,
            sheets: Option<String>,
        }
        #[derive(Deserialize)]
        struct File {
            folders: Option<Table>,
        }
        let bad = |m: String| {
            IntakeError::Refused(vec![format!(
                "{CONFIG_FILE} in the data folder cannot be used, and [folders] there names the inbox and the sheets folders: {m}; correct the file"
            )])
        };
        let named = text.lines().any(|l| l.trim_start().starts_with("[folders"));
        let table = match toml::from_str::<File>(text) {
            Ok(f) => f.folders,
            Err(e) if named => return Err(bad(europenny_facts::one_line(e.to_string().trim()))),
            Err(_) => None,
        };
        let mut f = Folders::default();
        if let Some(t) = table {
            f.inbox = t.inbox.unwrap_or(f.inbox);
            f.sheets = t.sheets.unwrap_or(f.sheets);
            check_vault(&f.inbox, "").map_err(bad)?;
            check_vault(&f.sheets, "").map_err(bad)?;
        }
        Ok(f)
    }

    /// Give a new data folder its names, once: the settings file with
    /// `[folders]` and the empty inbox. Nothing is done, and nothing in it
    /// changes, for a folder that has a settings file, an `eingang` or an
    /// `akten` in a top folder. True when it was new.
    pub fn set_up_new(data_dir: &Path) -> Result<bool, IntakeError> {
        if !is_new(data_dir) {
            return Ok(false);
        }
        let path = settings_path(data_dir);
        crate::safety::tool_dir(data_dir).map_err(io_err(&path))?;
        // Two starts at once write the same text; a file that appeared
        // meanwhile is never replaced.
        let written = crate::safety::replace_with_new_file(&path, NEW_SETTINGS.as_bytes(), || {
            if std::fs::symlink_metadata(&path).is_ok() {
                Err(std::io::ErrorKind::AlreadyExists.into())
            } else {
                Ok(())
            }
        });
        match written {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
            Err(e) => return Err(io_err(&path)(e)),
        }
        let inbox = data_dir.join(Folders::parse(NEW_SETTINGS)?.inbox);
        match std::fs::create_dir(&inbox) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => Err(io_err(&inbox)(e)),
            _ => Ok(true),
        }
    }
}

fn settings_path(data_dir: &Path) -> PathBuf {
    data_dir.join("_europenny").join("europenny.toml")
}

/// True when nothing in `data_dir` shows an earlier europenny. A folder that
/// cannot be listed is not new.
fn is_new(data_dir: &Path) -> bool {
    let old = Folders::default();
    let missing = |p: &Path| matches!(std::fs::symlink_metadata(p), Err(e) if e.kind() == std::io::ErrorKind::NotFound);
    if !missing(&settings_path(data_dir)) || !missing(&data_dir.join(&old.inbox)) {
        return false;
    }
    std::fs::read_dir(data_dir)
        .is_ok_and(|mut rd| rd.all(|e| e.is_ok_and(|e| !e.path().join(&old.sheets).is_dir())))
}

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
    /// Defaults: the old folder names ([`Folders::of`] gives those of a data
    /// folder), no user alias, at most 250 MB per original.
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        IntakeConfig {
            data_dir: data_dir.into(),
            inbox_dir: Folders::default().inbox,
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
    fn a_new_folder_gets_plain_names_and_an_old_one_keeps_its_own() {
        let tmp = tempfile::tempdir().unwrap();
        let mk = |n: &str, dirs: &[&str]| {
            let d = tmp.path().join(n);
            std::fs::create_dir(&d).unwrap();
            for x in dirs {
                std::fs::create_dir_all(d.join(x)).unwrap();
            }
            d
        };
        let new = Folders {
            inbox: "inbox".into(),
            sheets: "sheets".into(),
        };
        // Empty, or the person's own papers without a trace of europenny.
        for d in [mk("empty", &[]), mk("papers", &["Auto/2024", "Wohnen"])] {
            assert_eq!(Folders::of(&d, None, None).unwrap(), Folders::default());
            assert!(Folders::set_up_new(&d).unwrap());
            assert!(d.join("inbox").is_dir());
            assert_eq!(Folders::of(&d, None, None).unwrap(), new);
            assert!(!Folders::set_up_new(&d).unwrap());
            // A flag wins over the file.
            let f = Folders::of(&d, Some("post"), None).unwrap();
            assert_eq!((f.inbox.as_str(), f.sheets.as_str()), ("post", "sheets"));
        }
        let configured = mk("configured", &["_europenny"]);
        std::fs::write(settings_path(&configured), "[sessions]\n").unwrap();
        for d in [
            mk("inbox-only", &["eingang"]),
            mk("sheets-only", &["auto/akten"]),
            configured,
        ] {
            let before = crate::testutil::tree_digest_all(&d);
            assert!(!Folders::set_up_new(&d).unwrap());
            assert_eq!(crate::testutil::tree_digest_all(&d), before);
            assert_eq!(Folders::of(&d, None, None).unwrap(), Folders::default());
        }
    }

    #[test]
    fn the_folders_table() {
        let f = Folders::parse("[folders]\ninbox = \"post\"\n").unwrap();
        assert_eq!((f.inbox.as_str(), f.sheets.as_str()), ("post", "akten"));
        for bad in [
            "[folders]\ninbox = \"../x\"\n",
            "[folders]\nsheets = \"_x\"\n",
            "[folders]\nakten = \"x\"\n",
            "[folders]\ninbox = \"x\"\n[sessions\n",
        ] {
            assert!(Folders::parse(bad).is_err(), "{bad}");
        }
        // Damage elsewhere in a file without the table is as before.
        assert_eq!(Folders::parse("[sessions\n").unwrap(), Folders::default());
    }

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
