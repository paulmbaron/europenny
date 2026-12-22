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

/// The names of a new data folder; the inbox is [`OWN_INBOX`] when the
/// person has an `inbox` with something in it already.
pub(crate) const NEW_INBOX: &str = "inbox";
const NEW_SHEETS: &str = "sheets";
pub(crate) const OWN_INBOX: &str = "europenny-inbox";

/// The settings file a new data folder starts with.
fn new_settings(inbox: &str) -> String {
    format!(
        "# Settings of this europenny data folder.

# The names of the folders in it: what waits, and the sheets inside each top
# folder. Keep this table: europenny finds its sheets by it.
[folders]
inbox = \"{inbox}\"
sheets = \"{NEW_SHEETS}\"

# To keep no copy of what you type in Claude Code chats, remove the # from the
# next two lines.
# [sessions]
# archive = false
"
    )
}

/// What the top of a data folder shows about its folder names.
#[derive(Debug, Default)]
struct Seen {
    /// `eingang`, or an `akten` in a top folder that is europenny's: it
    /// holds a sheet, or `_europenny` was used before.
    old: bool,
    /// `_europenny`, used or not.
    tool: bool,
    /// A `sheets` in a top folder.
    sheets: bool,
    inbox: bool,
    own_inbox: bool,
    /// The first place that could not be read.
    unreadable: Option<String>,
}

/// Whether `p` is there; `None` when that cannot be told: only "not found"
/// means that it is not.
fn there(p: &Path) -> Option<bool> {
    match std::fs::symlink_metadata(p) {
        Ok(_) => Some(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(false),
        Err(_) => None,
    }
}

/// Look at the top of `data_dir`; a missing folder shows nothing.
fn look(data_dir: &Path) -> Seen {
    let old = Folders::default();
    let mut seen = Seen::default();
    let mut has = |p: PathBuf| {
        there(&p).unwrap_or_else(|| {
            seen.unreadable
                .get_or_insert_with(|| crate::safety::shown(&p));
            false
        })
    };
    let (mut akten, mut sheets) = (false, false);
    let eingang = has(data_dir.join(&old.inbox));
    let inbox = data_dir.join(NEW_INBOX);
    let inbox = has(inbox.clone()) && inbox.is_dir();
    let own_inbox = has(data_dir.join(OWN_INBOX));
    match std::fs::read_dir(data_dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => {
            seen.unreadable = Some(crate::safety::shown(data_dir));
        }
        Ok(entries) => {
            for e in entries {
                let Ok(e) = e else {
                    seen.unreadable = Some(crate::safety::shown(data_dir));
                    continue;
                };
                let name = e.file_name().to_string_lossy().into_owned();
                let p = e.path();
                // System folders at the root of a drive cannot be read.
                if name.starts_with('.')
                    || !p.is_dir()
                    || e.metadata()
                        .is_ok_and(|m| crate::index_scope::hidden_or_system(&m))
                {
                    continue;
                }
                let mut has = |p: PathBuf| {
                    there(&p).unwrap_or_else(|| {
                        seen.unreadable
                            .get_or_insert_with(|| crate::safety::shown(&p));
                        false
                    })
                };
                akten |= has(p.join(&old.sheets));
                sheets |=
                    crate::index_scope::is_area_name(&name, NEW_INBOX) && has(p.join(NEW_SHEETS));
            }
        }
    }
    // The person's own `Akten` is no trace of europenny.
    if akten && !used_before(data_dir) {
        match holds_sheet(data_dir) {
            Ok(x) => akten = x,
            Err(p) => {
                akten = false;
                seen.unreadable.get_or_insert(p);
            }
        }
    }
    seen.tool = there(&data_dir.join("_europenny")) != Some(false);
    seen.old = eingang || akten;
    seen.sheets = sheets;
    seen.inbox = inbox;
    seen.own_inbox = own_inbox;
    seen
}

/// Whether a sheet lies in a folder of the old name, or what of it cannot be
/// read.
fn holds_sheet(data_dir: &Path) -> Result<bool, String> {
    let base = europenny_facts::FactBase::load(data_dir, &Config::default())
        .map_err(|e| europenny_facts::one_line(&e.to_string()))?;
    if !base.sheets().is_empty() {
        return Ok(true);
    }
    let shut = base
        .load_issues()
        .iter()
        .filter_map(|f| f.path.as_deref())
        .find(|p| std::fs::File::open(data_dir.join(p)).is_err());
    shut.map_or(Ok(false), |p| Err(p.to_string()))
}

/// True when europenny worked in `data_dir` before: `_europenny` holds
/// something, or cannot be read. A file another start is writing just now
/// (its name starts with a dot) does not count.
pub fn used_before(data_dir: &Path) -> bool {
    match std::fs::read_dir(data_dir.join("_europenny")) {
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
        Ok(mut d) => !d.all(|e| e.is_ok_and(|e| e.file_name().to_string_lossy().starts_with('.'))),
    }
}

/// The names for a data folder without a table, or why they cannot be
/// told: never the old ones where the folder shows the new. A pure decision.
fn names_from(seen: &Seen) -> Result<Folders, String> {
    if seen.old {
        return Ok(Folders::default());
    }
    if let Some(p) = &seen.unreadable {
        return Err(format!("{p} cannot be read"));
    }
    match (seen.sheets, seen.inbox, seen.own_inbox) {
        (false, inbox, own) if seen.tool && (inbox || own) => {
            Err("there is an inbox folder of the new names, but no table that names it".to_string())
        }
        (false, ..) => Ok(Folders::default()),
        (true, true, false) => Ok(Folders {
            inbox: NEW_INBOX.to_string(),
            sheets: NEW_SHEETS.to_string(),
        }),
        _ => Err("there are `sheets` folders but not one clear inbox folder".to_string()),
    }
}

impl Folders {
    /// The names for `data_dir`: a name given on the command line wins, then
    /// `[folders]` of its settings file, then what the folder itself shows
    /// ([`names_from`]). An error when the settings file cannot be read or
    /// its table cannot be used, or when the names cannot be told.
    pub fn of(
        data_dir: &Path,
        inbox: Option<&str>,
        sheets: Option<&str>,
    ) -> Result<Folders, IntakeError> {
        let own = |n: Option<&str>| n.map(str::to_string);
        let (mut inbox, mut sheets) = (own(inbox), own(sheets));
        if inbox.is_none() || sheets.is_none() {
            match std::fs::read_to_string(settings_path(data_dir)) {
                Ok(text) => {
                    let table = folders_table(&text)?;
                    inbox = inbox.or(table.inbox);
                    sheets = sheets.or(table.sheets);
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(problem(&format!("{CONFIG_FILE} cannot be read ({e})")));
                }
            }
        }
        if let (Some(inbox), Some(sheets)) = (&inbox, &sheets) {
            return Ok(Folders {
                inbox: inbox.clone(),
                sheets: sheets.clone(),
            });
        }
        let base = names_from(&look(data_dir)).map_err(|why| problem(&why))?;
        Ok(Folders {
            inbox: inbox.unwrap_or(base.inbox),
            sheets: sheets.unwrap_or(base.sheets),
        })
    }

    /// Give a new data folder its names, once: the settings file with
    /// `[folders]` and the empty inbox. Nothing is done, and nothing in it
    /// changes, for a folder that shows an earlier use ([`is_new`]). True
    /// when it was new.
    pub fn set_up_new(data_dir: &Path) -> Result<bool, IntakeError> {
        if !is_new(data_dir) {
            return Ok(false);
        }
        let path = settings_path(data_dir);
        crate::safety::tool_dir(data_dir).map_err(io_err(&path))?;
        // An inbox with something in it is the person's own.
        let free = data_dir.join(NEW_INBOX);
        let free = there(&free) == Some(false)
            || (!crate::safety::is_link(&free)
                && std::fs::read_dir(&free).is_ok_and(|mut d| d.next().is_none()));
        let inbox = if free { NEW_INBOX } else { OWN_INBOX };
        // Two starts at once write the same text; a file that appeared
        // meanwhile is never replaced.
        let text = new_settings(inbox);
        let written = crate::safety::replace_with_new_file(&path, text.as_bytes(), || {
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
        let inbox = data_dir.join(inbox);
        match std::fs::create_dir(&inbox) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => Err(io_err(&inbox)(e)),
            _ => Ok(true),
        }
    }
}

/// A refusal of every tool until the folder names are known, with the fix.
fn problem(why: &str) -> IntakeError {
    IntakeError::Refused(vec![format!(
        "the names of the inbox and sheets folders of this data folder are not known: {}; correct {CONFIG_FILE} there, whose [folders] table names them: inbox = \"...\" and sheets = \"...\"",
        europenny_facts::one_line(why)
    )])
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FoldersTable {
    inbox: Option<String>,
    sheets: Option<String>,
}

/// `[folders]` in the text of a settings file, empty without it. A file
/// that mentions folders in any spelling and has no table that can be used
/// is an error; other damage is left to those who need the rest of the
/// file. A pure decision.
fn folders_table(text: &str) -> Result<FoldersTable, IntakeError> {
    let bad = |m: String| problem(&format!("{CONFIG_FILE} is damaged: {m}"));
    let file = match text.parse::<toml::Table>() {
        Ok(f) => f,
        Err(e) if text.to_lowercase().contains("folders") => return Err(bad(e.to_string())),
        Err(_) => return Ok(FoldersTable::default()),
    };
    if let Some(k) = file
        .keys()
        .find(|k| *k != "folders" && matches!(k.to_lowercase().trim(), "folders" | "folder"))
    {
        return Err(bad(format!("the table is spelled [{k}], not [folders]")));
    }
    let Some(table) = file.get("folders") else {
        return Ok(FoldersTable::default());
    };
    let t: FoldersTable = table
        .clone()
        .try_into()
        .map_err(|e: toml::de::Error| bad(e.to_string()))?;
    for n in [&t.inbox, &t.sheets].into_iter().flatten() {
        check_vault(n, "").map_err(bad)?;
    }
    Ok(t)
}

fn settings_path(data_dir: &Path) -> PathBuf {
    data_dir.join("_europenny").join("europenny.toml")
}

/// True when nothing in `data_dir` shows an earlier europenny: neither
/// `_europenny` nor the folders. What cannot be read is not new.
fn is_new(data_dir: &Path) -> bool {
    let seen = look(data_dir);
    !(seen.old || seen.unreadable.is_some() || used_before(data_dir))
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
            {
                let d = mk("sheets-only", &["auto/akten"]);
                std::fs::write(d.join("auto/akten/a.md"), SHEET).unwrap();
                d
            },
            configured,
        ] {
            let before = crate::testutil::tree_digest_all(&d);
            assert!(!Folders::set_up_new(&d).unwrap());
            assert_eq!(crate::testutil::tree_digest_all(&d), before);
            assert_eq!(Folders::of(&d, None, None).unwrap(), Folders::default());
        }
    }

    const SHEET: &str = "---\nid: a\nsubject: car\n---\n";

    /// The person's own `Akten` is no trace of europenny; a sheet in one,
    /// or an `_europenny` in use beside it, is.
    #[test]
    fn an_own_akten_folder_is_not_an_old_europenny() {
        let tmp = tempfile::tempdir().unwrap();
        let mk = |n: &str, note: &str| {
            let d = dir(tmp.path(), n, &["Auto/akten"]);
            std::fs::write(d.join("Auto/akten/Vertrag.pdf"), "x").unwrap();
            std::fs::write(d.join("Auto/akten/note.md"), note).unwrap();
            d
        };
        let own = mk("own", "# Call them\n");
        assert!(Folders::set_up_new(&own).unwrap());
        assert_eq!(names(&own).unwrap(), ("inbox".into(), "sheets".into()));
        let old = ("eingang".to_string(), "akten".to_string());
        let sheet = mk("sheet", SHEET);
        assert!(!Folders::set_up_new(&sheet).unwrap());
        assert_eq!(names(&sheet).unwrap(), old);
        let used = mk("used", "");
        std::fs::create_dir(used.join("_europenny")).unwrap();
        std::fs::write(used.join("_europenny/europenny.db"), "x").unwrap();
        std::fs::create_dir(used.join("inbox")).unwrap();
        assert!(!Folders::set_up_new(&used).unwrap());
        assert_eq!(names(&used).unwrap(), old);
    }

    fn dir(tmp: &Path, n: &str, dirs: &[&str]) -> PathBuf {
        let d = tmp.join(n);
        std::fs::create_dir(&d).unwrap();
        for x in dirs {
            std::fs::create_dir_all(d.join(x)).unwrap();
        }
        d
    }

    fn names(d: &Path) -> Result<(String, String), IntakeError> {
        Folders::of(d, None, None).map(|f| (f.inbox, f.sheets))
    }

    /// A trace of earlier use keeps the folder as it is.
    #[test]
    fn a_used_folder_is_not_new() {
        let tmp = tempfile::tempdir().unwrap();
        for (i, rel) in [
            "europenny.db",
            "decisions.md",
            "index/a.md",
            "sessions/queue.jsonl",
        ]
        .iter()
        .enumerate()
        {
            let d = dir(tmp.path(), &format!("d{i}"), &["Wohnen"]);
            let f = d.join("_europenny").join(rel);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(&f, "x").unwrap();
            let before = crate::testutil::tree_digest_all(&d);
            assert!(used_before(&d), "{rel}");
            assert!(!Folders::set_up_new(&d).unwrap(), "{rel}");
            assert_eq!(crate::testutil::tree_digest_all(&d), before);
            assert_eq!(names(&d).unwrap(), ("eingang".into(), "akten".into()));
        }
        // The empty folder an interrupted first start left is no use.
        let d = dir(tmp.path(), "begun", &["_europenny"]);
        assert!(!used_before(&d) && !used_before(&d.join("missing")));
        std::fs::write(d.join("_europenny/.part"), "x").unwrap();
        assert!(!used_before(&d));
        assert!(Folders::set_up_new(&d).unwrap());
    }

    /// The person's own inbox folder with something in it is left alone.
    #[test]
    fn a_filled_inbox_folder_is_not_taken_over() {
        let tmp = tempfile::tempdir().unwrap();
        let d = dir(tmp.path(), "mine", &["inbox"]);
        std::fs::write(d.join("inbox/todo.txt"), "x").unwrap();
        assert!(Folders::set_up_new(&d).unwrap());
        assert_eq!(
            names(&d).unwrap(),
            ("europenny-inbox".into(), "sheets".into())
        );
        assert!(d.join("europenny-inbox").is_dir());
        assert_eq!(std::fs::read_dir(d.join("inbox")).unwrap().count(), 1);
        let empty = dir(tmp.path(), "empty-inbox", &["inbox"]);
        assert!(Folders::set_up_new(&empty).unwrap());
        assert_eq!(names(&empty).unwrap().0, "inbox");
    }

    /// Settings that cannot be read, or are damaged where they may name the
    /// folders, are a problem and never the old names.
    #[test]
    fn unusable_settings_are_a_problem() {
        let tmp = tempfile::tempdir().unwrap();
        let d = dir(tmp.path(), "folder", &["_europenny/europenny.toml"]);
        assert!(names(&d).is_err());
        let d = dir(tmp.path(), "file", &["_europenny"]);
        for bad in [
            &b"\xff\xfe[folders]"[..],
            b"[ folders ]\ninbox = \n",
            b"[\"folders\"]\ninbox = \n",
            b"folders.inbox = \n",
            b"[Folders]\ninbox = \"x\"\n",
            b"[FOLDERS\n",
        ] {
            std::fs::write(settings_path(&d), bad).unwrap();
            assert!(names(&d).is_err(), "{}", String::from_utf8_lossy(bad));
        }
        // Both names given on the command line need no file.
        assert!(Folders::of(&d, Some("a"), Some("b")).is_ok());
        std::fs::write(settings_path(&d), "[sessions\n").unwrap();
        assert_eq!(names(&d).unwrap().1, "akten");
    }

    /// Without the table the folders on disk decide, or it is a problem.
    #[test]
    fn a_lost_table_is_never_read_as_the_old_names() {
        let tmp = tempfile::tempdir().unwrap();
        let of = |n: &str, dirs: &[&str]| names(&dir(tmp.path(), n, dirs));
        let new = ("inbox".to_string(), "sheets".to_string());
        let old = ("eingang".to_string(), "akten".to_string());
        assert_eq!(of("a", &["inbox", "home/sheets"]).unwrap(), new);
        assert_eq!(
            of(
                "b",
                &["inbox", "home/sheets", "auto/akten", "_europenny/index"]
            )
            .unwrap(),
            old
        );
        // An inbox of the new names beside europenny's own folder.
        assert_eq!(of("g", &["inbox", "home"]).unwrap(), old);
        assert_eq!(of("c", &["eingang", "music/sheets"]).unwrap(), old);
        for (n, dirs) in [
            ("d", &["home/sheets"][..]),
            ("e", &["inbox", "europenny-inbox", "home/sheets"]),
            ("f", &["europenny-inbox", "home/sheets"]),
            ("h", &["_europenny", "inbox"]),
            ("i", &["_europenny/index", "europenny-inbox", "home"]),
        ] {
            let e = of(n, dirs).unwrap_err().to_string();
            assert!(e.contains("[folders]"), "{e}");
        }
    }

    /// Only "not found" means that there is none.
    #[test]
    fn what_cannot_be_read_is_not_empty() {
        let unreadable = Seen {
            unreadable: Some("auto/akten".into()),
            ..Seen::default()
        };
        assert!(names_from(&unreadable).is_err());
        let old = Seen {
            old: true,
            ..unreadable
        };
        assert_eq!(names_from(&old).unwrap(), Folders::default());
    }

    #[test]
    fn the_folders_table() {
        let t = folders_table("[folders]\ninbox = \"post\"\n").unwrap();
        assert_eq!((t.inbox.as_deref(), t.sheets), (Some("post"), None));
        for bad in [
            "[folders]\ninbox = \"../x\"\n",
            "[folders]\nsheets = \"_x\"\n",
            "[folders]\nakten = \"x\"\n",
            "[folders]\ninbox = \"x\"\n[sessions\n",
        ] {
            assert!(folders_table(bad).is_err(), "{bad}");
        }
        // Damage elsewhere in a file without the table is as before.
        assert!(folders_table("[sessions\n").unwrap().inbox.is_none());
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
