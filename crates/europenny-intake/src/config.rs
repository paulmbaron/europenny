//! Where the data folder and its inbox are, and how sheets are read.

use std::path::{Path, PathBuf};

use europenny_facts::{Config, FactBase};
use serde::{Deserialize, Serialize};

use crate::drop::{CONFIG_FILE, SystemDirs};
use crate::error::{IntakeError, io_err};
use crate::safety::check_vault;
use crate::write::checkpoint;

/// The names of the inbox folder and of the sheets folder inside each
/// vault. [`Names::read`] is the one place that decides them.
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
fn new_settings(old: Option<&str>, names: &Folders) -> String {
    let Folders { inbox, sheets } = names;
    let table = format!(
        "# The names of the folders in it: what waits, and the sheets inside each top
# folder. Keep this table: europenny finds its sheets by it.
[folders]
inbox = \"{inbox}\"
sheets = \"{sheets}\"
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
# To keep no copy of what you type in your chats, remove the # from the
# next two lines.
# [sessions]
# archive = false
"
        ),
    }
}

/// Whether a sheet, also a damaged one, lies in a folder of the old name, or
/// what of it cannot be read.
fn holds_sheet(data_dir: &Path) -> Result<bool, String> {
    if !data_dir.is_dir() {
        return Ok(false);
    }
    let base = FactBase::load(data_dir, &Config::default())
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

/// europenny's own record of the names it chose at set-up, so that they do
/// not depend on the settings file, which the person edits.
const RECORD: &str = "folders.json";

/// What [`RECORD`] holds.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    inbox: String,
    sheets: String,
    /// The names the inbox had before, in use at a start or a write, each
    /// once: recovery looks there, too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    earlier_inboxes: Vec<String>,
}

impl Record {
    fn names(&self) -> Folders {
        Folders {
            inbox: self.inbox.clone(),
            sheets: self.sheets.clone(),
        }
    }
}

/// True when europenny worked in `data_dir` before: `_europenny` holds
/// something beside the settings, which can be written before the first
/// start, and the record, or cannot be read. A name that starts with a dot
/// is a file being written just now or the system's.
pub fn used_before(data_dir: &Path) -> bool {
    has_trace(data_dir).unwrap_or(true)
}

/// [`used_before`], or why it cannot be told.
fn has_trace(data_dir: &Path) -> std::io::Result<bool> {
    let no_trace = |name: &str| {
        name.starts_with('.')
            || name.eq_ignore_ascii_case("europenny.toml")
            || name == RECORD
            || crate::index_scope::clutter_name(name)
    };
    let entries = match std::fs::read_dir(data_dir.join("_europenny")) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        r => r?,
    };
    for e in entries {
        if !no_trace(&e?.file_name().to_string_lossy()) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// True when a write or pull of europenny was cut off in the `eingang` of
/// this folder: a staging folder there holds its manifest.
fn cut_off_in_old_inbox(data_dir: &Path) -> bool {
    std::fs::read_dir(data_dir.join(Folders::default().inbox)).is_ok_and(|d| {
        d.filter_map(Result::ok).any(|e| {
            crate::pull::is_staging_name(&e.file_name().to_string_lossy())
                && e.path().join(crate::recover::MANIFEST).is_file()
        })
    })
}

/// The names of the folders in a data folder and where they stand.
struct Names {
    /// `[folders]` of the settings file.
    table: Option<FoldersTable>,
    /// What set-up recorded.
    record: Option<Record>,
    /// The record is a newer version's: it is never written over.
    newer: bool,
    /// The names; `None` for a new folder, not yet set up.
    known: Option<Folders>,
}

impl Names {
    /// Each name from the table, else from the record, else the old one
    /// where europenny was used before there was a record. What the person's
    /// own folders are called decides nothing.
    fn read(data_dir: &Path) -> Result<Names, IntakeError> {
        let table = settings_text(data_dir)?.map_or(Ok(None), |t| folders_table(&t))?;
        let (inbox, sheets) = match &table {
            Some(t) => (t.inbox.clone(), t.sheets.clone()),
            None => (None, None),
        };
        // Then nothing else is needed, not even a record that can be read.
        let both = inbox.is_some() && sheets.is_some();
        let (record, newer) = match record(data_dir) {
            Err(e) if both => {
                let newer = e.to_string().contains(europenny_facts::NEWER_VERSION);
                (newer.then(|| known_part(data_dir)).flatten(), newer)
            }
            r => (r?, false),
        };
        let base = match &record {
            Some(r) => Some(r.names()),
            None if both
                || has_trace(data_dir)
                    .map_err(|e| problem(&format!("_europenny cannot be read ({e})")))?
                || cut_off_in_old_inbox(data_dir)
                || holds_sheet(data_dir)
                    .map_err(|p| problem(&format!("{p} cannot be read")))? =>
            {
                Some(Folders::default())
            }
            None => None,
        };
        let known = base.map(|b| Folders {
            inbox: inbox.unwrap_or(b.inbox),
            sheets: sheets.unwrap_or(b.sheets),
        });
        Ok(Names {
            table,
            record,
            newer,
            known,
        })
    }

    /// True when the table names other folders than the record, which is
    /// this version's to write.
    fn behind(&self) -> bool {
        !self.newer
            && self.table.is_some()
            && self.known.is_some()
            && self.record.as_ref().map(Record::names) != self.known
    }

    /// The names a new folder gets; `reserve` makes its inbox.
    fn choose(&self, data_dir: &Path, reserve: bool) -> Result<Folders, IntakeError> {
        let t = self.table.as_ref();
        Ok(Folders {
            inbox: match t.and_then(|t| t.inbox.clone()) {
                Some(n) => n,
                None => free_inbox(data_dir, reserve)?,
            },
            sheets: t
                .and_then(|t| t.sheets.clone())
                .unwrap_or_else(|| NEW_SHEETS.to_string()),
        })
    }
}

/// The record of set-up; `None` when there is none.
fn record(data_dir: &Path) -> Result<Option<Record>, IntakeError> {
    let bad = |e: String| problem(&format!("_europenny/{RECORD} cannot be read ({e})"));
    let text = match std::fs::read_to_string(data_dir.join("_europenny").join(RECORD)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(bad(e.to_string())),
    };
    let r: Record = serde_json::from_str(&text).map_err(|e| match e.to_string() {
        why if europenny_facts::is_newer_data(&why) => {
            IntakeError::Refused(vec![europenny_facts::newer_version(
                &format!("_europenny/{RECORD}"),
                &why,
            )])
        }
        why => bad(why),
    })?;
    for n in [&r.inbox, &r.sheets].into_iter().chain(&r.earlier_inboxes) {
        check_vault(n, "").map_err(bad)?;
    }
    Ok(Some(r))
}

/// The names a newer version's record holds where this version looks for
/// them, `None` when they are not there: recovery looks into its earlier
/// inboxes, too.
fn known_part(data_dir: &Path) -> Option<Record> {
    #[derive(Deserialize)]
    struct Known {
        inbox: String,
        sheets: String,
        #[serde(default)]
        earlier_inboxes: Vec<String>,
    }
    let text = std::fs::read_to_string(data_dir.join("_europenny").join(RECORD)).ok()?;
    let k: Known = serde_json::from_str(&text).ok()?;
    let named = |n: &String| check_vault(n, "").is_ok();
    if !(named(&k.inbox) && named(&k.sheets) && k.earlier_inboxes.iter().all(named)) {
        return None;
    }
    Some(Record {
        inbox: k.inbox,
        sheets: k.sheets,
        earlier_inboxes: k.earlier_inboxes,
    })
}

/// Write the record for `names`, after the one that stood until now: its
/// inbox joins the earlier ones, each kept once.
fn write_record(data_dir: &Path, names: &Folders, old: Option<Record>) -> std::io::Result<()> {
    let mut earlier = Vec::new();
    if let Some(r) = old {
        earlier = r.earlier_inboxes;
        earlier.retain(|n| *n != r.inbox);
        earlier.push(r.inbox);
        earlier.retain(|n| *n != names.inbox);
    }
    let record = Record {
        inbox: names.inbox.clone(),
        sheets: names.sheets.clone(),
        earlier_inboxes: earlier,
    };
    let path = crate::safety::make_tool_dir(data_dir)?.join(RECORD);
    let text = serde_json::to_string_pretty(&record)?;
    crate::safety::replace_with_new_file(&path, text.as_bytes(), || Ok(()))
}

/// The record follows the table, for the day the table is lost and for
/// recovery after the next change; the names stand without it. The write
/// lock does this before every write, so an inbox something was moved
/// through is always recorded.
pub(crate) fn follow_table(data_dir: &Path) {
    if let Ok(n) = Names::read(data_dir)
        && n.behind()
        && let Some(f) = &n.known
    {
        let _ = write_record(data_dir, f, n.record);
    }
}

/// The inbox a new data folder gets: the first of [`inbox_names`] that is
/// not there or is an empty real folder; `reserve` makes it. A folder with
/// something in it is the person's own, whatever its name.
fn free_inbox(data_dir: &Path, reserve: bool) -> Result<String, IntakeError> {
    for name in inbox_names() {
        let p = data_dir.join(&name);
        match std::fs::symlink_metadata(&p) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if reserve {
                    std::fs::create_dir(&p).map_err(io_err(&p))?;
                }
                return Ok(name);
            }
            _ if crate::safety::is_link(&p) => {}
            _ if std::fs::read_dir(&p).is_ok_and(|mut d| d.next().is_none()) => return Ok(name),
            _ => {}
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

/// Add `[folders]` with `names` to the settings file, behind what is in it.
fn add_table(data_dir: &Path, names: &Folders) -> Result<(), IntakeError> {
    let path = settings_path(data_dir);
    let old = settings_text(data_dir)?;
    let text = new_settings(old.as_deref(), names);
    if folders_table(&text)?.is_none() {
        return Err(problem(&format!("{CONFIG_FILE} is damaged")));
    }
    crate::safety::replace_with_new_file(&path, text.as_bytes(), || {
        // Never over what the person wrote meanwhile.
        match settings_text(data_dir) {
            Ok(now) if now == old => Ok(()),
            _ => Err(std::io::Error::other("it was changed just now")),
        }
    })
    .map_err(io_err(&path))
}

impl Folders {
    /// The names for `data_dir`: one given on the command line wins, then
    /// those of the folder ([`Names::read`]); for a new folder the names it
    /// will get. An error when the settings or the record cannot be used.
    pub fn of(
        data_dir: &Path,
        inbox: Option<&str>,
        sheets: Option<&str>,
    ) -> Result<Folders, IntakeError> {
        if let (Some(i), Some(s)) = (inbox, sheets) {
            return Ok(Folders {
                inbox: i.to_string(),
                sheets: s.to_string(),
            });
        }
        let names = Names::read(data_dir)?;
        let base = match names.known {
            Some(f) => f,
            None => {
                check_whole(data_dir)?;
                names.choose(data_dir, false)?
            }
        };
        Ok(Folders {
            inbox: inbox.map_or(base.inbox, str::to_string),
            sheets: sheets.map_or(base.sheets, str::to_string),
        })
    }

    /// The names of a data folder that has them. An error for a new one: a
    /// file written into it before [`Folders::set_up_new`] would look like
    /// earlier use, and the person's own `eingang` like the inbox of that
    /// time. Every writer passes here, with the write lock or with the
    /// folder it writes into.
    pub fn known(data_dir: &Path) -> Result<Folders, String> {
        let names = Names::read(data_dir).map_err(|e| match e {
            IntakeError::Refused(why) => why.join("; "),
            e => e.to_string(),
        })?;
        names.known.ok_or_else(|| {
            format!(
                "the data folder {} is not set up yet, so nothing in it is known to be europenny's and nothing is written; a chat with the person, or a command that files or notes something, sets it up when it starts and says so when it cannot",
                crate::safety::shown(data_dir)
            )
        })
    }

    /// Give a new data folder its names, once: an inbox no one else uses,
    /// the record of the names, and `[folders]` in the settings file, added
    /// to what the person wrote in it before. In this order and under the
    /// write lock, so a start cut off after any step is finished by the
    /// next one and starts at once agree. Nothing is ever removed. True when
    /// this call did it; nothing changes in a folder used before, except
    /// that the record follows the table.
    pub fn set_up_new(data_dir: &Path) -> Result<bool, IntakeError> {
        if Names::read(data_dir)?.behind() {
            // The lock lets the record follow; the names stand without it.
            let _ = crate::lock::WriteLock::acquire(data_dir, None);
        }
        let to_do = || -> Result<Option<Names>, IntakeError> {
            let n = Names::read(data_dir)?;
            // New, or cut off between the record and the table.
            let open = n.known.is_none()
                || (n.record.is_some() && n.table.is_none() && !used_before(data_dir));
            Ok(open.then_some(n))
        };
        if to_do()?.is_none() {
            return Ok(false);
        }
        check_whole(data_dir)?;
        let own = data_dir.join("_europenny");
        crate::safety::make_tool_dir(data_dir).map_err(io_err(&own))?;
        let _lock = crate::lock::WriteLock::for_set_up(data_dir).map_err(IntakeError::from_lock)?;
        let Some(names) = to_do()? else {
            return Ok(false);
        };
        let f = match &names.known {
            Some(f) => f.clone(),
            None => {
                let f = names.choose(data_dir, true)?;
                checkpoint("setup-reserved");
                write_record(data_dir, &f, None).map_err(io_err(&own.join(RECORD)))?;
                f
            }
        };
        checkpoint("setup-recorded");
        if names.table.is_none() {
            add_table(data_dir, &f)?;
        }
        checkpoint("setup-settings");
        Ok(true)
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
    /// True with the person present (the full profile, no reading run):
    /// only then a write may copy originals from outside the inbox, named by
    /// absolute path, or replace a whole index entry.
    pub person_present: bool,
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
            person_present: false,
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

    /// The person is present ([`IntakeConfig::person_present`]).
    pub fn with_person_present(mut self, on: bool) -> Self {
        self.person_present = on;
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
    /// the one of this data folder ([`Folders::known`]). A folder's name is
    /// no permission: it may be the person's own. Every write and pull asks
    /// this when it plans and again under the write lock.
    pub(crate) fn inbox_problem(&self) -> Option<String> {
        match Folders::known(&self.data_dir) {
            Err(e) => Some(format!("{NOT_THE_INBOX}: {e}")),
            Ok(f) => (f.inbox != self.inbox_dir).then(|| {
                format!(
                    "{NOT_THE_INBOX}: the inbox of this data folder is {}/, not {}/; nothing is moved. [folders] in {CONFIG_FILE} can name another: inbox = \"...\"",
                    f.inbox, self.inbox_dir
                )
            }),
        }
    }

    /// These settings for every inbox and sheets folder europenny may have
    /// written into: the ones in use first, then the ones of the table, the
    /// record, its earlier inboxes and the old names. Recovery looks for cut
    /// off writes in all; nothing else takes files from them.
    pub(crate) fn everywhere(&self) -> Vec<IntakeConfig> {
        let mut all = vec![self.clone()];
        let names = Names::read(&self.data_dir).ok();
        let (known, record) = names.map_or((None, None), |n| (n.known, n.record));
        let recorded = record.iter().flat_map(|r| {
            let earlier = r.earlier_inboxes.iter().map(|inbox| Folders {
                inbox: inbox.clone(),
                ..r.names()
            });
            std::iter::once(r.names()).chain(earlier)
        });
        for f in known
            .into_iter()
            .chain(recorded)
            .chain([Folders::default()])
        {
            let facts = self.facts.clone().with_sheets_dir(&f.sheets);
            let c = self.clone().with_inbox_dir(&f.inbox).with_facts(facts);
            if !all.contains(&c) {
                all.push(c);
            }
        }
        all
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
            assert!(!d.join("inbox").exists() && Folders::known(&d).is_err());
            assert!(Folders::set_up_new(&d).unwrap());
            assert!(d.join("inbox").is_dir());
            assert_eq!(Folders::known(&d).unwrap(), new);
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
            assert!(Folders::known(&d).is_ok());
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

    /// A record that cannot be read is a problem, never a guess, unless the
    /// table names both folders; then it is written again.
    #[test]
    fn an_unusable_record() {
        let tmp = tempfile::tempdir().unwrap();
        for (i, bad) in ["", "{}", "{\"inbox\": \"../x\", \"sheets\": \"s\"}"]
            .iter()
            .enumerate()
        {
            let d = dir(tmp.path(), &format!("d{i}"), &["Eingang"]);
            assert!(Folders::set_up_new(&d).unwrap());
            let path = d.join("_europenny").join(RECORD);
            std::fs::write(&path, bad).unwrap();
            assert_eq!(names(&d).unwrap().0, "inbox");
            let kept = std::fs::read_to_string(settings_path(&d)).unwrap();
            std::fs::remove_file(settings_path(&d)).unwrap();
            let e = names(&d).unwrap_err().to_string();
            assert!(e.contains(RECORD), "{e}");
            assert!(Folders::set_up_new(&d).is_err());
            std::fs::write(settings_path(&d), kept).unwrap();
            assert!(!Folders::set_up_new(&d).unwrap());
            std::fs::remove_file(settings_path(&d)).unwrap();
            assert_eq!(names(&d).unwrap().0, "inbox");
        }
    }

    /// A record of a newer version is never written over. Both names in the
    /// table are enough to work with; without them it is refused in its own
    /// words.
    #[test]
    fn a_record_of_a_newer_version() {
        let tmp = tempfile::tempdir().unwrap();
        let d = dir(tmp.path(), "d", &[]);
        assert!(Folders::set_up_new(&d).unwrap());
        let path = d.join("_europenny").join(RECORD);
        let newer = std::fs::read_to_string(&path).unwrap().replacen(
            '{',
            "{\"later\": 1, \"earlier_inboxes\": [\"old\"],",
            1,
        );
        std::fs::write(&path, &newer).unwrap();
        let table = "[folders]\ninbox = \"post\"\nsheets = \"papers\"\n";
        std::fs::write(settings_path(&d), table).unwrap();
        assert_eq!(names(&d).unwrap(), ("post".into(), "papers".into()));
        assert!(!Folders::set_up_new(&d).unwrap());
        drop(crate::lock::WriteLock::acquire(&d, None).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
        // Recovery still looks where the newer version's inbox was before.
        let inboxes: Vec<String> = IntakeConfig::new(&d)
            .everywhere()
            .into_iter()
            .map(|c| c.inbox_dir)
            .collect();
        for n in ["post", "inbox", "old"] {
            assert!(inboxes.iter().any(|i| i == n), "{n}: {inboxes:?}");
        }
        std::fs::write(settings_path(&d), "[folders]\ninbox = \"post\"\n").unwrap();
        for e in [
            names(&d).unwrap_err().to_string(),
            Folders::set_up_new(&d).unwrap_err().to_string(),
        ] {
            assert!(e.contains(europenny_facts::NEWER_VERSION), "{e}");
            assert!(e.contains(RECORD) && e.contains("`later`"), "{e}");
            assert!(!e.contains("correct"), "{e}");
        }
        drop(crate::lock::WriteLock::acquire(&d, None));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
    }

    /// The person renames in the table, before the first start or later: the
    /// record follows it. A table with one name leaves the other as it was.
    #[test]
    fn the_record_follows_the_table() {
        let tmp = tempfile::tempdir().unwrap();
        let d = dir(tmp.path(), "d", &["_europenny"]);
        std::fs::write(settings_path(&d), "[folders]\nsheets = \"papers\"\n").unwrap();
        assert!(Folders::set_up_new(&d).unwrap());
        assert_eq!(names(&d).unwrap(), ("inbox".into(), "papers".into()));
        assert_eq!(
            std::fs::read_to_string(settings_path(&d)).unwrap(),
            "[folders]\nsheets = \"papers\"\n"
        );
        std::fs::write(settings_path(&d), "[folders]\ninbox = \"post\"\n").unwrap();
        assert!(!Folders::set_up_new(&d).unwrap());
        std::fs::remove_file(settings_path(&d)).unwrap();
        assert_eq!(names(&d).unwrap(), ("post".into(), "papers".into()));
    }

    /// Earlier inboxes stay in the record, each once and never the one of
    /// now; a name nothing was done under is no inbox.
    #[test]
    fn the_record_keeps_earlier_inboxes() {
        let tmp = tempfile::tempdir().unwrap();
        let d = dir(tmp.path(), "d", &[]);
        assert!(Folders::set_up_new(&d).unwrap());
        for (name, earlier) in [
            ("post", &["inbox"][..]),
            ("post", &["inbox"]),
            ("mail", &["inbox", "post"]),
            ("inbox", &["post", "mail"]),
            ("mail", &["post", "inbox"]),
        ] {
            // Never in use: replaced before any start or write.
            for n in ["typo", name] {
                std::fs::write(settings_path(&d), format!("[folders]\ninbox = \"{n}\"\n")).unwrap();
            }
            Folders::set_up_new(&d).unwrap();
            let t = std::fs::read_to_string(d.join("_europenny").join(RECORD)).unwrap();
            let v: serde_json::Value = serde_json::from_str(&t).unwrap();
            assert_eq!(v["inbox"], name);
            assert_eq!(v["earlier_inboxes"], serde_json::json!(earlier), "{name}");
        }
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
            assert_eq!(std::fs::read_dir(d.join("_europenny")).unwrap().count(), 2);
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
        assert!(e.contains("the inbox of this data folder is inbox/"), "{e}");
        assert_eq!(std::fs::read(d.join("Post/doc.jpg")).unwrap(), b"MINE");
        let named = "[folders]\ninbox = \"Post\"\nsheets = \"sheets\"\n";
        std::fs::write(settings_path(&d), named).unwrap();
        assert!(file(&d, &f, "Post/doc.jpg").is_ok());
    }

    /// The settings lost or replaced after set-up: the record names the same
    /// folders, moves go on, and the person's own `Eingang` is never listed.
    #[test]
    fn a_lost_settings_file_changes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        for (i, now) in [None, Some("[sessions]\narchive = false\n")]
            .into_iter()
            .enumerate()
        {
            let d = dir(tmp.path(), &format!("d{i}"), &["Eingang"]);
            std::fs::write(d.join("Eingang/doc.jpg"), "MINE").unwrap();
            assert!(Folders::set_up_new(&d).unwrap());
            // In use since, and as fresh as set-up left it.
            for used in [false, true] {
                if used {
                    std::fs::create_dir_all(d.join("_europenny/sessions")).unwrap();
                }
                match now {
                    None => std::fs::remove_file(settings_path(&d)).unwrap(),
                    Some(t) => std::fs::write(settings_path(&d), t).unwrap(),
                }
                let f = Folders::of(&d, None, None).unwrap();
                assert_eq!((f.inbox.as_str(), f.sheets.as_str()), ("inbox", "sheets"));
                let cfg = IntakeConfig::new(&d).with_inbox_dir(&f.inbox);
                let base = cfg.load_base().unwrap();
                assert_eq!(crate::list_inbox(&cfg, &base).unwrap().total_files, 0);
                assert!(file(&d, &f, "Eingang/doc.jpg").is_err());
                assert!(file(&d, &Folders::default(), "eingang/doc.jpg").is_err());
                Folders::set_up_new(&d).unwrap();
                assert_eq!(Folders::of(&d, None, None).unwrap(), f);
            }
            let f = Folders::of(&d, None, None).unwrap();
            std::fs::write(d.join("inbox/new.jpg"), "NEW").unwrap();
            file(&d, &f, "inbox/new.jpg").unwrap();
            assert_eq!(std::fs::read(d.join("Eingang/doc.jpg")).unwrap(), b"MINE");
        }
    }

    /// Someone from before the record keeps the old names, whatever folders
    /// of their own look like the new ones.
    #[test]
    fn an_old_user_keeps_the_old_names() {
        let tmp = tempfile::tempdir().unwrap();
        for (i, trace) in ["journal.jsonl", "europenny.db", "decisions.md"]
            .iter()
            .enumerate()
        {
            let d = dir(
                tmp.path(),
                &format!("o{i}"),
                &[
                    "_europenny",
                    "eingang",
                    "inbox",
                    "Music/sheets",
                    "europenny-inbox",
                ],
            );
            std::fs::write(d.join("_europenny").join(trace), "").unwrap();
            std::fs::write(d.join("eingang/doc.jpg"), "DOC").unwrap();
            std::fs::write(d.join("inbox/mine.jpg"), "MINE").unwrap();
            assert!(!Folders::set_up_new(&d).unwrap());
            let f = Folders::of(&d, None, None).unwrap();
            assert_eq!(f, Folders::default());
            let out = file(&d, &f, "eingang/doc.jpg").unwrap();
            assert_eq!(std::fs::read(d.join(&out.originals[0].to)).unwrap(), b"DOC");
            assert_eq!(std::fs::read(d.join("inbox/mine.jpg")).unwrap(), b"MINE");
        }
    }

    /// Stopped after any step, the next start ends at the same names, and
    /// says once that the folder was new.
    #[test]
    fn a_first_start_cut_off_anywhere_is_finished_by_the_next() {
        for point in ["setup-reserved", "setup-recorded", "setup-settings"] {
            let tmp = tempfile::tempdir().unwrap();
            let d = dir(tmp.path(), "d", &["Eingang", "_europenny"]);
            std::fs::write(d.join("Eingang/doc.jpg"), "MINE").unwrap();
            std::fs::write(settings_path(&d), "[sessions]\narchive = false\n").unwrap();
            crate::write::faults::set(Some(&format!("crash:{point}")));
            let cut = std::panic::catch_unwind(|| Folders::set_up_new(&d));
            crate::write::faults::set(None);
            assert!(cut.is_err(), "{point}");
            assert_eq!(Folders::set_up_new(&d).unwrap(), point != "setup-settings");
            assert_eq!(names(&d).unwrap(), ("inbox".into(), "sheets".into()));
            let t = std::fs::read_to_string(settings_path(&d)).unwrap();
            assert!(t.starts_with("[sessions]"), "{t}");
            assert_eq!(t.matches("[folders]").count(), 1, "{t}");
            assert!(!Folders::set_up_new(&d).unwrap());
            let mut top: Vec<_> = std::fs::read_dir(&d)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .filter(|n| !n.starts_with('.'))
                .collect();
            top.sort();
            assert_eq!(top, ["Eingang", "_europenny", "inbox"], "{point}");
        }
    }

    /// Many first starts at once end at one inbox, which is there.
    #[test]
    fn first_starts_at_once_agree() {
        let tmp = tempfile::tempdir().unwrap();
        for i in 0..150 {
            let own: &[&str] = if i % 2 == 0 { &[] } else { &["inbox/mine"] };
            let d = dir(tmp.path(), &format!("r{i}"), own);
            let gate = std::sync::Barrier::new(4);
            let new: usize = std::thread::scope(|s| {
                let runs: Vec<_> = (0..4)
                    .map(|_| {
                        s.spawn(|| {
                            gate.wait();
                            // A slow machine may outlast the wait for the lock: try again, as it says.
                            loop {
                                match Folders::set_up_new(&d) {
                                    Err(IntakeError::Busy(_)) => {}
                                    r => break usize::from(r.unwrap()),
                                }
                            }
                        })
                    })
                    .collect();
                runs.into_iter().map(|r| r.join().unwrap()).sum()
            });
            assert_eq!(new, 1, "one of them says that it was new");
            let want = if i % 2 == 0 {
                "inbox"
            } else {
                "europenny-inbox"
            };
            assert_eq!(names(&d).unwrap().0, want);
            assert!(d.join(want).is_dir(), "round {i}: the inbox is gone");
            let t = std::fs::read_to_string(settings_path(&d)).unwrap();
            assert_eq!(t.matches("[folders]").count(), 1, "{t}");
        }
    }

    /// Before a folder has its names nothing is written into it: neither
    /// under the lock nor beside it.
    #[test]
    fn nothing_is_written_before_the_names() {
        let tmp = tempfile::tempdir().unwrap();
        let d = dir(tmp.path(), "d", &["eingang"]);
        std::fs::write(d.join("eingang/doc.jpg"), "MINE").unwrap();
        let before = crate::testutil::tree_digest_all(&d);
        let cfg = IntakeConfig::new(&d);
        // What stands in its place is not earlier use either.
        let odd = dir(tmp.path(), "odd", &["Eingang"]);
        std::fs::write(odd.join("_europenny"), "a file").unwrap();
        assert!(Folders::known(&odd).is_err());
        assert!(Folders::set_up_new(&odd).is_err());
        assert!(crate::JournalLock::acquire(&odd).is_err());
        assert_eq!(std::fs::read_dir(&odd).unwrap().count(), 2);
        let said = [
            crate::JournalLock::acquire(&d)
                .map(|_| ())
                .unwrap_err()
                .to_string(),
            crate::tool_subdir(&d, &["sessions"]).unwrap_err(),
            crate::recover(&cfg).unwrap_err().to_string(),
            crate::note_inbox_file(&cfg, "eingang/doc.jpg", "x")
                .unwrap_err()
                .to_string(),
        ];
        for e in said {
            assert!(e.contains("not set up"), "{e}");
        }
        assert_eq!(crate::testutil::tree_digest_all(&d), before);
    }

    /// A staging folder with europenny's manifest in `eingang` is a trace.
    #[test]
    fn an_interrupted_first_write_is_a_trace() {
        let tmp = tempfile::tempdir().unwrap();
        for (i, (rel, old)) in [
            (".europenny-staging-x/europenny-manifest.json", true),
            (".europenny-pull-1/europenny-manifest.json", true),
            (".europenny-staging-x/1-doc.jpg", false),
            ("x/europenny-manifest.json", false),
        ]
        .into_iter()
        .enumerate()
        {
            let d = dir(tmp.path(), &format!("m{i}"), &["eingang"]);
            let f = d.join("eingang").join(rel);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, "{}").unwrap();
            assert_eq!(names(&d).unwrap().0 == "eingang", old, "{rel}");
        }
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
