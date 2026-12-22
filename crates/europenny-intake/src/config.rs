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

/// The names of a new data folder; the inbox is the first of
/// [`inbox_names`] that is free.
pub(crate) const NEW_INBOX: &str = "inbox";
const NEW_SHEETS: &str = "sheets";
pub(crate) const OWN_INBOX: &str = "europenny-inbox";

/// The names a new inbox may get, in order: `inbox`, `europenny-inbox`,
/// `europenny-inbox-2`, ...
fn inbox_names() -> impl Iterator<Item = String> {
    [NEW_INBOX.to_string(), OWN_INBOX.to_string()]
        .into_iter()
        .chain((2..1000).map(|n| format!("{OWN_INBOX}-{n}")))
}

/// The settings text `old` of a new data folder (`None`: no file yet) with
/// its `[folders]` table; what was in it stays as it is.
fn new_settings(old: Option<&str>, inbox: &str) -> String {
    let table = format!(
        "# The names of the folders in it: what waits, and the sheets inside each top
# folder. Keep this table: europenny finds its sheets by it.
[folders]
inbox = \"{inbox}\"
sheets = \"{NEW_SHEETS}\"
"
    );
    match old {
        Some(old) => {
            let gap = match old {
                "" => "",
                o if o.ends_with('\n') => "\n",
                _ => "\n\n",
            };
            let added = format!("{gap}{table}");
            // Line ends as the file has them.
            let added = if old.contains("\r\n") {
                added.replace('\n', "\r\n")
            } else {
                added
            };
            format!("{old}{added}")
        }
        None => format!(
            "# Settings of this europenny data folder.

{table}
# To keep no copy of what you type in Claude Code chats, remove the # from the
# next two lines.
# [sessions]
# archive = false
"
        ),
    }
}

/// What the top of a data folder shows about its folder names.
#[derive(Debug, Default)]
struct Seen {
    /// europenny worked here before ([`used_before`]), or its settings have
    /// a `[folders]` table.
    used: bool,
    /// A sheet of europenny lies in an `akten` folder: proof by itself.
    /// Looked for only where the rest does not decide.
    old_sheet: bool,
    /// Folders of the old names. The person may have their own.
    eingang: bool,
    akten: bool,
    /// Folders of the new names: a `sheets` in a top folder, the inboxes.
    sheets: bool,
    inbox: bool,
    own_inbox: bool,
    /// The first place that could not be read.
    unreadable: Option<String>,
}

impl Seen {
    /// A folder name alone proves nothing: without a trace of earlier use
    /// the folder is new, whatever the person's own folders are called.
    fn is_new(&self) -> bool {
        !self.used && !self.old_sheet
    }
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

/// Look at the top of `data_dir` (`table`: its settings have a `[folders]`
/// table); a missing folder shows nothing.
fn look(data_dir: &Path, table: bool) -> Seen {
    let old = Folders::default();
    let mut seen = Seen {
        used: table || used_before(data_dir),
        ..Seen::default()
    };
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
    seen.eingang = eingang;
    seen.akten = akten;
    seen.sheets = sheets;
    seen.inbox = inbox;
    seen.own_inbox = own_inbox;
    // The person's own `Akten` is no trace of europenny; a sheet in it is.
    if akten && (!seen.used || inbox || own_inbox) {
        match holds_sheet(data_dir) {
            Ok(x) => seen.old_sheet = x,
            Err(p) => {
                seen.unreadable.get_or_insert(p);
            }
        }
    }
    seen
}

/// Whether a sheet, also a damaged one, lies in a folder of the old name, or
/// what of it cannot be read.
fn holds_sheet(data_dir: &Path) -> Result<bool, String> {
    let base = europenny_facts::FactBase::load(data_dir, &Config::default())
        .map_err(|e| europenny_facts::one_line(&e.to_string()))?;
    if !base.sheets().is_empty() {
        return Ok(true);
    }
    let mut shut = None;
    for p in base.load_issues().iter().filter_map(|f| f.path.as_deref()) {
        match std::fs::read(data_dir.join(p)) {
            Ok(b) if like_a_sheet(&String::from_utf8_lossy(&b)) => return Ok(true),
            Ok(_) => {}
            Err(_) => shut = shut.or(Some(p.to_string())),
        }
    }
    shut.map_or(Ok(false), Err)
}

/// True for a text with the head of a fact sheet: front matter that names an
/// id and a subject. A sheet with a mistake in it is one all the same.
fn like_a_sheet(text: &str) -> bool {
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    let front = lines.next().is_some_and(|l| l.trim_end() == "---");
    let head: Vec<&str> = lines.take_while(|l| l.trim_end() != "---").collect();
    let has = |key: &str| head.iter().any(|l| l.starts_with(key));
    front && has("id:") && has("subject:")
}

/// True when europenny worked in `data_dir` before: `_europenny` holds
/// something beside the settings file, or cannot be read. Settings can be
/// written before the first start (to keep no copy of the chats, say), and a
/// name that starts with a dot is a file another start is writing just now
/// or the system's: neither counts.
pub fn used_before(data_dir: &Path) -> bool {
    let no_trace = |name: &str| {
        name.starts_with('.')
            || name.eq_ignore_ascii_case("europenny.toml")
            || crate::index_scope::clutter_name(name)
    };
    match std::fs::read_dir(data_dir.join("_europenny")) {
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
        Ok(mut d) => !d.all(|e| e.is_ok_and(|e| no_trace(&e.file_name().to_string_lossy()))),
    }
}

/// The names for a data folder without a table that is not new, or why they
/// cannot be told: never the old ones where the folder shows the new; `None`
/// for a new folder. A pure decision.
fn names_from(seen: &Seen) -> Result<Option<Folders>, String> {
    let new_names = seen.sheets && (seen.inbox || seen.own_inbox);
    if seen.old_sheet || (seen.used && (seen.eingang || seen.akten) && !new_names) {
        return Ok(Some(Folders::default()));
    }
    if let Some(p) = &seen.unreadable {
        return Err(format!("{p} cannot be read"));
    }
    if seen.is_new() {
        return Ok(None);
    }
    match (seen.sheets, seen.inbox, seen.own_inbox) {
        (false, false, false) => Ok(Some(Folders::default())),
        (false, ..) => {
            Err("there is an inbox folder of the new names, but no table that names it".to_string())
        }
        (true, true, false) => Ok(Some(Folders {
            inbox: NEW_INBOX.to_string(),
            sheets: NEW_SHEETS.to_string(),
        })),
        _ => Err("there are `sheets` folders but not one clear inbox folder".to_string()),
    }
}

/// True for a real folder with nothing in it.
fn is_empty_dir(p: &Path) -> bool {
    !crate::safety::is_link(p) && std::fs::read_dir(p).is_ok_and(|mut d| d.next().is_none())
}

/// The inbox a new data folder gets: the first of [`inbox_names`] that is
/// not there or is empty. With `reserve` it is made, by exclusive creation,
/// and the second value says whether this call made it. A folder with
/// something in it is the person's own, whatever its name.
fn free_inbox(data_dir: &Path, reserve: bool) -> Result<(String, bool), IntakeError> {
    for name in inbox_names() {
        let p = data_dir.join(&name);
        if is_empty_dir(&p) {
            return Ok((name, false));
        }
        if there(&p) != Some(false) {
            continue;
        }
        if !reserve {
            return Ok((name, false));
        }
        match std::fs::create_dir(&p) {
            Ok(()) => return Ok((name, true)),
            // Made meanwhile by another start: it is empty, or not ours.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if is_empty_dir(&p) {
                    return Ok((name, false));
                }
            }
            Err(e) => return Err(io_err(&p)(e)),
        }
    }
    Err(problem("there is no free name for the inbox folder"))
}

/// The text of the settings file; `None` when there is none.
fn settings_text(data_dir: &Path) -> Result<Option<String>, IntakeError> {
    match std::fs::read_to_string(settings_path(data_dir)) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(problem(&format!("{CONFIG_FILE} cannot be read ({e})"))),
    }
}

/// The `[folders]` table of the data folder; `None` without one.
fn table_of(data_dir: &Path) -> Result<Option<FoldersTable>, IntakeError> {
    settings_text(data_dir)?.map_or(Ok(None), |t| folders_table(&t))
}

impl Folders {
    /// The names for `data_dir`: a name given on the command line wins, then
    /// `[folders]` of its settings file, then what the folder itself shows
    /// ([`names_from`]); for a new folder the names it will get. An error
    /// when the settings file cannot be read or its table cannot be used, or
    /// when the names cannot be told.
    pub fn of(
        data_dir: &Path,
        inbox: Option<&str>,
        sheets: Option<&str>,
    ) -> Result<Folders, IntakeError> {
        let own = |n: Option<&str>| n.map(str::to_string);
        let (mut inbox, mut sheets) = (own(inbox), own(sheets));
        let mut table = false;
        if (inbox.is_none() || sheets.is_none())
            && let Some(t) = table_of(data_dir)?
        {
            table = true;
            inbox = inbox.or(t.inbox);
            sheets = sheets.or(t.sheets);
        }
        if let (Some(inbox), Some(sheets)) = (&inbox, &sheets) {
            return Ok(Folders {
                inbox: inbox.clone(),
                sheets: sheets.clone(),
            });
        }
        let base = match names_from(&look(data_dir, table)).map_err(|why| problem(&why))? {
            Some(f) => f,
            None => {
                check_whole(data_dir)?;
                Folders {
                    inbox: free_inbox(data_dir, false)?.0,
                    sheets: NEW_SHEETS.to_string(),
                }
            }
        };
        Ok(Folders {
            inbox: inbox.unwrap_or(base.inbox),
            sheets: sheets.unwrap_or(base.sheets),
        })
    }

    /// True when the folder names of `data_dir` are settled: by its settings
    /// or by a trace of earlier use. False for a folder that
    /// [`Folders::set_up_new`] has yet to set up.
    pub fn settled(data_dir: &Path) -> bool {
        matches!(table_of(data_dir), Ok(Some(_))) || !look(data_dir, false).is_new()
    }

    /// Give a new data folder its names, once: an inbox no one else uses and
    /// the settings file with `[folders]`, added to what the person wrote in
    /// it before. Nothing is done, and nothing in it changes, for a folder
    /// that shows an earlier use. True when it was new; an error when that,
    /// or the settings, cannot be read.
    pub fn set_up_new(data_dir: &Path) -> Result<bool, IntakeError> {
        let path = settings_path(data_dir);
        // Again when another start wrote the settings meanwhile.
        for _ in 0..3 {
            let seen = look(data_dir, false);
            if !seen.is_new() {
                return Ok(false);
            }
            if table_of(data_dir)?.is_some() {
                return Ok(false);
            }
            if let Some(p) = &seen.unreadable {
                return Err(problem(&format!("{p} cannot be read")));
            }
            check_whole(data_dir)?;
            let old = settings_text(data_dir)?;
            crate::safety::tool_dir(data_dir).map_err(io_err(&path))?;
            let (name, made) = free_inbox(data_dir, true)?;
            let inbox = data_dir.join(&name);
            let text = new_settings(old.as_deref(), &name);
            let named = folders_table(&text).map(|t| t.and_then(|t| t.inbox));
            let written = if named.is_ok_and(|n| n.as_ref() == Some(&name)) {
                crate::safety::replace_with_new_file(&path, text.as_bytes(), || {
                    // Never over what someone wrote meanwhile, and never a
                    // name whose folder was filled meanwhile.
                    let same = settings_text(data_dir).is_ok_and(|now| now == old);
                    if same && is_empty_dir(&inbox) {
                        Ok(())
                    } else {
                        Err(std::io::ErrorKind::AlreadyExists.into())
                    }
                })
            } else {
                Err(std::io::Error::other("it cannot take the [folders] table"))
            };
            let Err(e) = written else {
                return Ok(true);
            };
            if made {
                // Only while empty; another start may be using it by now.
                let _ = std::fs::remove_dir(&inbox);
            }
            if e.kind() != std::io::ErrorKind::AlreadyExists {
                return Err(io_err(&path)(e));
            }
        }
        Err(problem(&format!("{CONFIG_FILE} changes all the time")))
    }
}

/// An error when the settings file is there and is not TOML: nothing is
/// added to a damaged file, and nothing is taken for granted from it.
fn check_whole(data_dir: &Path) -> Result<(), IntakeError> {
    match settings_text(data_dir)?.map(|t| t.parse::<toml::Table>()) {
        Some(Err(e)) => Err(problem(&format!("{CONFIG_FILE} is damaged: {e}"))),
        _ => Ok(()),
    }
}

/// How a refusal by [`IntakeConfig::inbox_problem`] starts.
pub(crate) const NOT_THE_INBOX: &str = "the inbox is not settled";

/// A refusal of every tool until the folder names are known, with the fix.
fn problem(why: &str) -> IntakeError {
    IntakeError::Refused(vec![format!(
        "the names of the inbox and sheets folders of this data folder are not known: {}; correct {CONFIG_FILE} there, whose [folders] table names them: inbox = \"...\" and sheets = \"...\"",
        europenny_facts::one_line(why)
    )])
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FoldersTable {
    inbox: Option<String>,
    sheets: Option<String>,
}

/// `[folders]` in the text of a settings file, `None` without it. A file
/// that mentions folders in any spelling and has no table that can be used
/// is an error; other damage is left to those who need the rest of the
/// file. A pure decision.
fn folders_table(text: &str) -> Result<Option<FoldersTable>, IntakeError> {
    let bad = |m: String| problem(&format!("{CONFIG_FILE} is damaged: {m}"));
    let file = match text.parse::<toml::Table>() {
        Ok(f) => f,
        Err(e) if text.to_lowercase().contains("folders") => return Err(bad(e.to_string())),
        Err(_) => return Ok(None),
    };
    if let Some(k) = file
        .keys()
        .find(|k| *k != "folders" && matches!(k.to_lowercase().trim(), "folders" | "folder"))
    {
        return Err(bad(format!("the table is spelled [{k}], not [folders]")));
    }
    let Some(table) = file.get("folders") else {
        return Ok(None);
    };
    let t: FoldersTable = table
        .clone()
        .try_into()
        .map_err(|e: toml::de::Error| bad(e.to_string()))?;
    for n in [&t.inbox, &t.sheets].into_iter().flatten() {
        check_vault(n, "").map_err(bad)?;
    }
    Ok(Some(t))
}

fn settings_path(data_dir: &Path) -> PathBuf {
    data_dir.join("_europenny").join("europenny.toml")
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

    /// Why nothing may be moved out of, into or through the inbox: it is not
    /// the one the settings name nor, without a name there, the `eingang` of
    /// a folder europenny used before. A folder's name is no permission: it
    /// may be the person's own. Every write and pull asks this when it plans
    /// and again under the write lock.
    pub(crate) fn inbox_problem(&self) -> Option<String> {
        let table = match table_of(&self.data_dir) {
            Ok(t) => t,
            Err(e) => return Some(e.to_string()),
        };
        let inbox = &self.inbox_dir;
        if let Some(named) = table.and_then(|t| t.inbox) {
            return (named != *inbox).then(|| {
                format!("{NOT_THE_INBOX}: {CONFIG_FILE} names {named}/ as the inbox, not {inbox}/; nothing is moved")
            });
        }
        let old = Folders::default();
        match names_from(&look(&self.data_dir, false)) {
            Ok(Some(f)) if f == old && *inbox == old.inbox => None,
            _ => Some(format!(
                "{NOT_THE_INBOX}: no settings name {inbox}/ as the inbox of this data folder, so it may be the person's own; nothing is moved. A chat with the person sets a new folder up at its start; else [folders] in {CONFIG_FILE} names it: inbox = \"...\""
            )),
        }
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
            // The names it will get, before and after.
            assert_eq!(Folders::of(&d, None, None).unwrap(), new);
            assert!(!d.join("inbox").exists() && !Folders::settled(&d));
            assert!(Folders::set_up_new(&d).unwrap());
            assert!(d.join("inbox").is_dir() && Folders::settled(&d));
            assert_eq!(Folders::of(&d, None, None).unwrap(), new);
            assert!(!Folders::set_up_new(&d).unwrap());
            // A flag wins over the file.
            let f = Folders::of(&d, Some("post"), None).unwrap();
            assert_eq!((f.inbox.as_str(), f.sheets.as_str()), ("post", "sheets"));
        }
        let sheets_only = mk("sheets-only", &["auto/akten"]);
        std::fs::write(sheets_only.join("auto/akten/a.md"), SHEET).unwrap();
        for d in [
            mk("inbox-used", &["eingang", "_europenny/index"]),
            sheets_only,
        ] {
            assert!(Folders::settled(&d));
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

    /// A sheet that does not load is a trace all the same, a note is not.
    #[test]
    fn a_damaged_sheet_is_a_trace() {
        let tmp = tempfile::tempdir().unwrap();
        let damaged = SHEET.replace("subject", "Deadlines: x\nsubject");
        for (i, (text, old)) in [
            (damaged.as_str(), true),
            ("---\nid: a\ntitle: my note\n---\n", false),
            ("id: a\nsubject: b\n", false),
        ]
        .into_iter()
        .enumerate()
        {
            let d = dir(tmp.path(), &format!("t{i}"), &["auto/akten"]);
            std::fs::write(d.join("auto/akten/a.md"), text).unwrap();
            assert_eq!(names(&d).unwrap().1 == "akten", old, "{text}");
            assert_eq!(Folders::set_up_new(&d).unwrap(), !old, "{text}");
        }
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
        assert!(names(&d).is_err());
        // Damaged elsewhere, in a folder europenny used: its names are known.
        std::fs::create_dir(d.join("_europenny/index")).unwrap();
        assert_eq!(names(&d).unwrap().1, "akten");
    }

    /// Without the table the folders on disk decide, or it is a problem.
    #[test]
    fn a_lost_table_is_never_read_as_the_old_names() {
        let tmp = tempfile::tempdir().unwrap();
        let of = |n: &str, dirs: &[&str]| names(&dir(tmp.path(), n, dirs));
        let new = ("inbox".to_string(), "sheets".to_string());
        let old = ("eingang".to_string(), "akten".to_string());
        let used = "_europenny/index";
        assert_eq!(of("a", &["inbox", "home/sheets", used]).unwrap(), new);
        assert_eq!(of("b", &["inbox", "auto/akten", used]).unwrap(), old);
        assert_eq!(of("c", &["eingang", "music/sheets", used]).unwrap(), old);
        // Never used: a new folder, whatever the person has in it.
        assert_eq!(of("g", &["inbox", "home"]).unwrap(), new);
        assert_eq!(
            of("h", &["_europenny", "eingang", "home/sheets"]).unwrap(),
            new
        );
        for (n, dirs) in [
            ("d", &["home/sheets", used][..]),
            ("e", &["inbox", "europenny-inbox", "home/sheets", used]),
            ("f", &["europenny-inbox", "home/sheets", used]),
            ("j", &["inbox", used]),
            ("i", &[used, "europenny-inbox", "home"]),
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
            old_sheet: true,
            ..unreadable
        };
        assert_eq!(names_from(&old).unwrap(), Some(Folders::default()));
    }

    /// File `given` with a small draft into a new vault, as a session would.
    fn file(d: &Path, f: &Folders, given: &str) -> Result<crate::WriteOutcome, String> {
        let cfg = IntakeConfig::new(d)
            .with_inbox_dir(&f.inbox)
            .with_facts(Config::default().with_sheets_dir(&f.sheets));
        let draft = crate::testutil::draft("gym-price-letter.md");
        let req = crate::WriteRequest {
            draft: &draft,
            vault: Some("vertraege"),
            originals: &[given.to_string()],
            create_vault: true,
        };
        let day = europenny_facts::parse_iso_date("2026-12-04").unwrap();
        crate::write_sheet(&cfg, &req, day).map_err(|e| e.to_string())
    }

    /// `Eingang` without a trace of europenny is the person's: the folder is
    /// new, gets the new names, and nothing leaves theirs, neither before
    /// the first start nor after it.
    #[test]
    fn an_own_eingang_is_never_taken() {
        let tmp = tempfile::tempdir().unwrap();
        for (n, own) in [("a", "Eingang"), ("b", "eingang")] {
            let d = dir(tmp.path(), n, &[own, "Wohnen/Akten"]);
            let mine = d.join(own).join("doc.jpg");
            std::fs::write(&mine, "MINE").unwrap();
            let before = crate::testutil::tree_digest_all(&d);
            // Never set up: neither the name found nor the old one moves.
            for f in [Folders::of(&d, None, None).unwrap(), Folders::default()] {
                for given in ["eingang/doc.jpg", "doc.jpg"] {
                    assert!(file(&d, &f, given).is_err(), "{f:?} {given}");
                }
            }
            assert_eq!(crate::testutil::tree_digest_all(&d), before);
            assert!(Folders::set_up_new(&d).unwrap());
            assert_eq!(names(&d).unwrap(), ("inbox".into(), "sheets".into()));
            for f in [Folders::of(&d, None, None).unwrap(), Folders::default()] {
                assert!(file(&d, &f, "eingang/doc.jpg").is_err(), "{f:?}");
            }
            assert_eq!(std::fs::read(&mine).unwrap(), b"MINE");
            // What waits in the new inbox is filed.
            std::fs::write(d.join("inbox/new.jpg"), "NEW").unwrap();
            let f = Folders::of(&d, None, None).unwrap();
            let out = file(&d, &f, "inbox/new.jpg").unwrap();
            assert_eq!(std::fs::read(d.join(&out.originals[0].to)).unwrap(), b"NEW");
            assert_eq!(std::fs::read(&mine).unwrap(), b"MINE");
        }
    }

    /// Settings written before the first start stay byte for byte; the table
    /// is added behind them.
    #[test]
    fn settings_written_beforehand_are_kept() {
        let tmp = tempfile::tempdir().unwrap();
        for (i, text) in [
            "",
            "[sessions]\narchive = false\n",
            "[sessions]\r\narchive = false   # mine\r\n",
            "# [folders] later\n\n[sessions]\narchive = false",
            "[index]\nexclude = [\n  \"a/**\",\n]\n\n\n",
        ]
        .iter()
        .enumerate()
        {
            let d = dir(tmp.path(), &format!("s{i}"), &["_europenny", "inbox"]);
            std::fs::write(d.join("inbox/mine.txt"), "x").unwrap();
            std::fs::write(settings_path(&d), text).unwrap();
            assert!(Folders::set_up_new(&d).unwrap(), "{text:?}");
            let now = std::fs::read_to_string(settings_path(&d)).unwrap();
            assert!(now.starts_with(text), "{now:?}");
            assert_eq!(
                names(&d).unwrap(),
                ("europenny-inbox".into(), "sheets".into())
            );
            let mut t: toml::Table = now.parse().unwrap();
            t.remove("folders");
            assert_eq!(t, text.parse::<toml::Table>().unwrap());
            // Once: nothing changes at the next start, no part file is left.
            assert!(!Folders::set_up_new(&d).unwrap());
            assert_eq!(std::fs::read_to_string(settings_path(&d)).unwrap(), now);
            assert_eq!(std::fs::read_dir(d.join("_europenny")).unwrap().count(), 1);
        }
        // Damaged settings are not added to and not passed over.
        let d = dir(tmp.path(), "damaged", &["_europenny", "Eingang"]);
        std::fs::write(settings_path(&d), "[sessions\n").unwrap();
        let before = crate::testutil::tree_digest_all(&d);
        assert!(Folders::set_up_new(&d).is_err());
        assert!(names(&d).is_err());
        assert_eq!(crate::testutil::tree_digest_all(&d), before);
    }

    /// The first free name is taken, never a folder with something in it.
    #[test]
    fn a_filled_fallback_is_not_taken_either() {
        let tmp = tempfile::tempdir().unwrap();
        let all = [
            "inbox",
            "europenny-inbox",
            "europenny-inbox-2",
            "europenny-inbox-3",
        ];
        for filled in 0..all.len() {
            let d = dir(tmp.path(), &format!("f{filled}"), &all[..filled]);
            for n in &all[..filled] {
                std::fs::write(d.join(n).join("doc.jpg"), n).unwrap();
            }
            assert!(Folders::set_up_new(&d).unwrap());
            assert_eq!(names(&d).unwrap().0, all[filled]);
            assert_eq!(std::fs::read_dir(d.join(all[filled])).unwrap().count(), 0);
            for n in &all[..filled] {
                let f = Folders::of(&d, None, None).unwrap();
                assert!(file(&d, &f, &format!("{n}/doc.jpg")).is_err());
                assert_eq!(
                    std::fs::read(d.join(n).join("doc.jpg")).unwrap(),
                    n.as_bytes()
                );
            }
        }
        // A file or a link of that name is no folder to take.
        let d = dir(tmp.path(), "file", &["elsewhere"]);
        std::fs::write(d.join("inbox"), "x").unwrap();
        assert!(crate::testutil::dir_link(
            &d.join("europenny-inbox"),
            &d.join("elsewhere")
        ));
        assert!(Folders::set_up_new(&d).unwrap());
        assert_eq!(names(&d).unwrap().0, "europenny-inbox-2");
    }

    /// Someone who used europenny before the table sees no change, with and
    /// without a settings file.
    #[test]
    fn an_existing_user_sees_no_change() {
        let tmp = tempfile::tempdir().unwrap();
        for (i, settings) in [None, Some("[sessions]\narchive = false\n")]
            .into_iter()
            .enumerate()
        {
            for (j, trace) in ["_europenny/journal.jsonl", "vertraege/akten/a.md"]
                .iter()
                .enumerate()
            {
                let d = dir(
                    tmp.path(),
                    &format!("u{i}{j}"),
                    &["_europenny", "eingang", "vertraege/akten"],
                );
                std::fs::write(d.join(trace), if j == 0 { "" } else { SHEET }).unwrap();
                if let Some(t) = settings {
                    std::fs::write(settings_path(&d), t).unwrap();
                }
                std::fs::write(d.join("eingang/doc.jpg"), "DOC").unwrap();
                let before = crate::testutil::tree_digest_all(&d);
                assert!(!Folders::set_up_new(&d).unwrap());
                assert_eq!(crate::testutil::tree_digest_all(&d), before);
                let f = Folders::of(&d, None, None).unwrap();
                assert_eq!(f, Folders::default());
                let out = file(&d, &f, "eingang/doc.jpg").unwrap();
                assert_eq!(std::fs::read(d.join(&out.originals[0].to)).unwrap(), b"DOC");
                assert!(!d.join("eingang/doc.jpg").exists());
                assert_eq!(
                    std::fs::read_to_string(settings_path(&d)).ok().as_deref(),
                    settings
                );
            }
        }
    }

    /// A write takes from the inbox the settings name now, whatever name it
    /// was started with.
    #[test]
    fn a_move_asks_the_settings_again() {
        let tmp = tempfile::tempdir().unwrap();
        let d = dir(tmp.path(), "d", &["Post"]);
        std::fs::write(d.join("Post/doc.jpg"), "MINE").unwrap();
        assert!(Folders::set_up_new(&d).unwrap());
        let f = Folders::of(&d, Some("Post"), None).unwrap();
        let e = file(&d, &f, "Post/doc.jpg").unwrap_err();
        assert!(e.contains("names inbox/ as the inbox"), "{e}");
        assert_eq!(std::fs::read(d.join("Post/doc.jpg")).unwrap(), b"MINE");
        let named = "[folders]\ninbox = \"Post\"\nsheets = \"sheets\"\n";
        std::fs::write(settings_path(&d), named).unwrap();
        assert!(file(&d, &f, "Post/doc.jpg").is_ok());
    }

    #[test]
    fn the_folders_table() {
        let t = folders_table("[folders]\ninbox = \"post\"\n")
            .unwrap()
            .unwrap();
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
        assert!(folders_table("[sessions\n").unwrap().is_none());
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
