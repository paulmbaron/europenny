//! Catching up in the background when a chat starts: the person's own run
//! script, started at most every few days, once they switched that on.
//!
//! The switch belongs to one person on one computer. It is kept in their
//! own state folder ([`state_folder`]), and with it the files that are run
//! ([`run_folder`]), never in the data folder: a data folder that is copied,
//! synced or shared starts nothing anywhere else, and whoever can write into
//! it cannot have anything started.
//!
//! This module decides and records. Starting the script is the program's
//! part. A start is recorded before it happens, under a lock: two chats
//! that start at once start one run, and a crash costs one interval.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, NaiveDateTime, SecondsFormat, TimeDelta, TimeZone as _, Utc};
use europenny_facts::{one_line, sha256_hex};
use europenny_intake::shown;
use serde::{Deserialize, Serialize};

use crate::error::SessionError;
use crate::live::written_within;
use crate::onboarding::{Check, NIGHTLY_DIR, REPORTS_DIR, Standing};
use crate::queue::{RUN_ENV, State, not_started, queue_view};

/// Names the state folder instead of the usual place; an absolute path.
pub const STATE_ENV: &str = "EUROPENNY_STATE_DIR";
/// The most days between two runs that can be asked for, and the usual.
pub const MAX_EVERY_DAYS: u8 = 14;
pub const EVERY_DAYS: u8 = 2;
/// The run script of this system.
pub const RUN_SCRIPT: &str = if cfg!(windows) { "run.ps1" } else { "run.sh" };
/// The name of this part in the status.
pub const BACKGROUND_ITEM: &str = "background";

/// The switches' folder below the state folder.
const SWITCHES: &str = "background";
const SWITCH_VERSION: u32 = 1;
/// The extension of the file beside a switch that holds [`files_then`].
const FILES: &str = "files";
/// A chat written to within this time is still at work: no run reads it.
const RUNNING_MINUTES: i64 = 30;
/// A run that left no report after this time went wrong.
const REPORT_MINUTES: i64 = 60;
/// Reports this young show that something starts a run set up by hand.
const RECENT_DAYS: i64 = 14;
/// A log written this close to a report belongs to that run.
const ALONG_MINUTES: i64 = 10;
/// The largest report, switch or run file read.
const MAX_BYTES: u64 = 4 * 1024 * 1024;
/// How long switching on or off waits for another chat's look.
const SWITCH_WAIT: Duration = Duration::from_secs(5);
/// How much of the reason of a failed run is shown.
const REASON_CHARS: usize = 200;

/// The person's own state folder of europenny, by the environment:
/// `%LOCALAPPDATA%\europenny`, `~/Library/Application Support/europenny`, or
/// `europenny` below `$XDG_STATE_HOME`, else below `~/.local/state`. Asks no
/// disk. A development build, and any build run by cargo, has none unless
/// [`STATE_ENV`] names one, so no test can reach the person's by accident.
pub fn state_folder(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let development = cfg!(debug_assertions) || var("CARGO_MANIFEST_DIR").is_some();
    state_folder_on(std::env::consts::OS, development, var)
}

/// [`state_folder`] for the system `os`. A pure decision.
pub(crate) fn state_folder_on(
    os: &str,
    development: bool,
    var: impl Fn(&str) -> Option<OsString>,
) -> Option<PathBuf> {
    let set = |k: &str| {
        var(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    if let Some(named) = var(STATE_ENV).filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(named)).filter(|p| p.is_absolute());
    }
    if development {
        return None;
    }
    let base = match os {
        "windows" => set("LOCALAPPDATA")?,
        "macos" => set("HOME")?.join("Library").join("Application Support"),
        _ => set("XDG_STATE_HOME").or_else(|| Some(set("HOME")?.join(".local").join("state")))?,
    };
    Some(base.join("europenny"))
}

/// Whether the program that connected or started this chat is itself run by
/// a program: a reading run, a build server, or a chat without a person.
/// Such a chat starts nothing.
pub fn started_by_program(var: impl Fn(&str) -> Option<OsString>) -> bool {
    let text = |k: &str| var(k).map(|v| v.to_string_lossy().to_ascii_lowercase());
    let on = |k: &str| text(k).is_some_and(|v| !matches!(v.as_str(), "" | "0" | "false"));
    on(RUN_ENV)
        || on("CI")
        || text("CLAUDE_CODE_ENTRYPOINT")
            .is_some_and(|e| e.starts_with("sdk") || e.contains("action"))
}

/// Whether the variable `name` is taken out of the run's environment: what
/// ties a program to the chat it was started from, so that the run's own
/// `claude` is a session for itself. What signs the person in stays, as does
/// where Claude Code keeps its files.
pub fn session_variable(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    if n == "CLAUDECODE" {
        return true;
    }
    if !n.starts_with("CLAUDE_") || n == "CLAUDE_CONFIG_DIR" {
        return false;
    }
    let signs_in = [
        "CLAUDE_CODE_OAUTH_",
        "CLAUDE_CODE_API_KEY_",
        "CLAUDE_CODE_USE_",
        "CLAUDE_CODE_CLIENT_",
        "CLAUDE_CODE_GIT_BASH_PATH",
    ]
    .iter()
    .any(|p| n.starts_with(p))
        || (n.starts_with("CLAUDE_CODE_SKIP_") && n.ends_with("_AUTH"));
    // An open file of the other process is worth nothing here.
    !signs_in || n.ends_with("_FILE_DESCRIPTOR")
}

/// The session a hook's input reports as started, `None` for any other
/// event. A compaction goes on with a chat and starts none.
pub fn chat_started(input: &[u8]) -> Option<String> {
    let v: serde_json::Value = serde_json::from_slice(input).ok()?;
    let text = |k: &str| v.get(k).and_then(serde_json::Value::as_str);
    (text("hook_event_name") == Some("SessionStart") && text("source") != Some("compact"))
        .then(|| text("session_id").unwrap_or_default().to_string())
}

/// What the person switched on for one data folder on this computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Switch {
    v: u32,
    /// The data folder by its real path.
    pub data: String,
    pub on: bool,
    pub every_days: u8,
    pub changed: String,
    /// Where the person's Claude was signed in to when it was switched on
    /// ([`SignIn`]), as a hash with `salt`.
    salt: String,
    sign_in: String,
    /// When a chat last started a run, written before it was started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_start: Option<String>,
    /// Why the script could not be started then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_problem: Option<String>,
    /// Why the last chat that started could not look at everything that may
    /// wait for a run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look_problem: Option<String>,
    /// Since when a run is due and only chats with another sign-in started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_sign_in: Option<String>,
    /// The day a chat was last told that the last run failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub told: Option<String>,
}

/// What decides which endpoint a run would talk to and on whose account, as
/// the environment has it. A project can set these for its own chats: a run
/// started from one would send what it reads there. Holds values, so it is
/// never shown; what is kept of it is a salted hash.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SignIn(Vec<(String, String)>);

impl SignIn {
    /// From the variables of the environment. Of the tokens only that there
    /// is one: they are renewed.
    pub fn from_vars(vars: impl Iterator<Item = (OsString, OsString)>) -> SignIn {
        let mut out: Vec<_> = vars
            .filter(|(_, v)| !v.is_empty())
            .filter_map(|(k, v)| {
                let k = k.to_string_lossy().to_ascii_uppercase();
                let token = k == "ANTHROPIC_AUTH_TOKEN"
                    || (k.starts_with("CLAUDE_CODE_OAUTH_") && !session_variable(&k));
                let value = matches!(k.as_str(), "ANTHROPIC_API_KEY" | "CLAUDE_CONFIG_DIR")
                    || (k.starts_with("ANTHROPIC_") && k.ends_with("_BASE_URL"))
                    || k.starts_with("CLAUDE_CODE_USE_");
                match (token, value) {
                    (true, _) => Some((k, String::new())),
                    (_, true) => Some((k, v.to_string_lossy().into_owned())),
                    _ => None,
                }
            })
            .collect();
        out.sort();
        SignIn(out)
    }

    fn hash(&self, salt: &str) -> String {
        let each: String = self
            .0
            .iter()
            .map(|(k, v)| format!("{k}={}:{v}\n", v.len()))
            .collect();
        sha256_hex(format!("{salt}\n{each}").as_bytes())
    }
}

/// A salt nobody can guess, from the keys the standard library draws from
/// the system for its hash maps.
fn new_salt() -> String {
    use std::hash::{BuildHasher as _, RandomState};
    let drawn: Vec<u64> = (0..4u8).map(|n| RandomState::new().hash_one(n)).collect();
    sha256_hex(format!("{drawn:?} {:?} {}", Utc::now(), std::process::id()).as_bytes())
}

fn refused(why: impl Into<String>) -> SessionError {
    SessionError::refused(why.into())
}

/// The real path of the data folder, as text.
fn real(data: &Path) -> Result<(PathBuf, String), SessionError> {
    let p = std::fs::canonicalize(data)
        .map_err(|e| refused(format!("{} cannot be looked at ({e})", shown(data))))?;
    let text = p
        .to_str()
        .ok_or_else(|| refused("the path of the data folder is not plain text"))?
        .to_string();
    Ok((p, text))
}

/// What the state folder keeps of one data folder.
pub(crate) struct Place {
    /// The data folder by its real path, and that as text.
    pub path: PathBuf,
    pub real: String,
    /// `<state>/<kind>/<id>`: a folder, and with an extension a file.
    pub base: PathBuf,
}

/// Where the state folder keeps `kind` of the data folder. Refused when that
/// lies inside the data folder: it would be copied and shared with it, and
/// what lies there is anybody's word. Makes nothing.
pub(crate) fn place(state: &Path, data: &Path, kind: &str) -> Result<Place, SessionError> {
    let (path, real) = real(data)?;
    let id = &sha256_hex(real.as_bytes())[..32];
    let base = state.join(kind).join(id);
    let there = base.ancestors().find_map(|a| std::fs::canonicalize(a).ok());
    if there.is_none_or(|t| t.starts_with(&path)) {
        return Err(refused(format!(
            "{} lies inside the data folder; what is switched on is never kept there, as the folder can be copied to another computer",
            shown(state)
        )));
    }
    Ok(Place { path, real, base })
}

/// The folder in the person's state folder that holds the files of the
/// background run of `data`; they are run from there and from nowhere else.
/// Makes nothing; refused when it would lie inside the data folder.
pub fn run_folder(state: &Path, data: &Path) -> Result<PathBuf, SessionError> {
    Ok(place(state, data, SWITCHES)?.base)
}

fn small_file(p: &Path) -> Result<Option<Vec<u8>>, String> {
    let cannot = |why: String| format!("{} cannot be read ({why})", shown(p));
    match std::fs::metadata(p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(cannot(e.to_string())),
        Ok(m) if !m.is_file() => return Err(cannot("it is not a file".into())),
        Ok(m) if m.len() > MAX_BYTES => return Err(cannot("it is too large".into())),
        Ok(_) => {}
    }
    std::fs::read(p)
        .map(Some)
        .map_err(|e| cannot(e.to_string()))
}

fn load(at: &Place) -> Result<Option<Switch>, SessionError> {
    let file = &at.base.with_extension("json");
    let Some(bytes) = small_file(file).map_err(refused)? else {
        return Ok(None);
    };
    let s: Switch = serde_json::from_slice(&bytes)
        .map_err(|e| refused(format!("{} cannot be understood ({e})", shown(file))))?;
    if s.v != SWITCH_VERSION || s.data != at.real {
        return Err(refused(format!(
            "{} is not the switch of this folder",
            shown(file)
        )));
    }
    Ok(Some(s))
}

/// What the state folder keeps of a data folder, as its `json` file.
pub(crate) fn store(at: &Place, s: &impl Serialize) -> Result<(), SessionError> {
    let file = at.base.with_extension("json");
    let text = serde_json::to_string_pretty(s)
        .map_err(|e| refused(format!("{} cannot be written ({e})", shown(&file))))?;
    put(&file, &text)
}

/// Written whole beside the old one and then put in its place, below the
/// state folder.
fn put(file: &Path, text: &str) -> Result<(), SessionError> {
    let cannot = |e: std::io::Error| refused(format!("{} cannot be written ({e})", shown(file)));
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder).map_err(cannot)?;
    }
    let new = file.with_extension("new");
    let mut f = File::create(&new).map_err(cannot)?;
    f.write_all(text.as_bytes()).map_err(cannot)?;
    f.sync_all().map_err(cannot)?;
    drop(f);
    std::fs::rename(&new, file).map_err(cannot)
}

/// The files that waited when the last run started, as [`files_waiting`]
/// marks them. In a file of its own beside the switch: versions up to 0.1.4
/// read no switch with a field they do not know. One that is not there or
/// cannot be read counts as none.
fn files_then(at: &Place) -> Option<String> {
    let bytes = small_file(&at.base.with_extension(FILES)).ok().flatten()?;
    Some(String::from_utf8(bytes).ok()?.trim().to_string())
}

/// Keep that mark, under the switch's lock; without one nothing stays.
fn keep_files(at: &Place, mark: Option<&str>) -> Result<(), SessionError> {
    let file = at.base.with_extension(FILES);
    match mark {
        Some(m) => put(&file, m),
        None => match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(refused(format!("{} cannot be removed ({e})", shown(&file))))
            }
            _ => Ok(()),
        },
    }
}

/// Hold the switch's lock, released when the file closes or the process
/// ends. `None` when another process holds it for longer than `wait`.
fn hold(at: &Place, wait: Duration) -> Result<Option<File>, SessionError> {
    let path = at.base.with_extension("lock");
    let cannot = |e: std::io::Error| refused(format!("{} cannot be locked ({e})", shown(&path)));
    let f = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(cannot)?;
    let start = Instant::now();
    loop {
        match f.try_lock() {
            Ok(()) => return Ok(Some(f)),
            Err(TryLockError::WouldBlock) if start.elapsed() < wait => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(e)) => return Err(cannot(e)),
        }
    }
}

/// Why a start could not be noted in the state folder, if so: found out by
/// writing there, and nothing stays of it.
fn not_writable(at: &Place) -> Option<String> {
    let probe = || -> Result<(), SessionError> {
        if hold(at, Duration::ZERO)?.is_some() {
            let new = at.base.with_extension("new");
            File::create(&new)
                .and_then(|_| std::fs::remove_file(&new))
                .map_err(|e| refused(format!("{} cannot be written ({e})", shown(&new))))?;
        }
        Ok(())
    };
    probe().err().map(|e| e.to_string())
}

const BUSY: &str =
    "another chat is looking at the switch right now; nothing was changed, try again";

/// The files of a run: its prompt, its server and its script.
fn run_files() -> [&'static str; 3] {
    ["prompt.md", "mcp.json", RUN_SCRIPT]
}

/// The command of the only server in the text of an `mcp.json`, which must be
/// `europenny`; else why it is not that.
pub fn server_command(text: &str) -> Result<String, String> {
    let v: serde_json::Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("it cannot be understood ({e})"))?;
    let servers = v.get("mcpServers").and_then(serde_json::Value::as_object);
    match servers.map(|s| (s.len(), s.get("europenny"))) {
        Some((1, Some(own))) => own
            .get("command")
            .and_then(serde_json::Value::as_str)
            .map(String::from)
            .ok_or_else(|| "its server names no program".into()),
        Some((_, Some(_))) => Err("it names another server beside europenny".into()),
        _ => Err("it names no server europenny".into()),
    }
}

/// Why nothing can be run from `dir`, if so: a file is missing, or the
/// program its server starts is.
fn run_problem(dir: &Path) -> Option<String> {
    let mut server = Vec::new();
    for n in run_files() {
        match small_file(&dir.join(n)) {
            Err(why) => return Some(why),
            Ok(None) => return Some(format!("there is no {n} in {}", shown(dir))),
            Ok(Some(b)) if n == "mcp.json" => server = b,
            Ok(Some(_)) => {}
        }
    }
    match server_command(&String::from_utf8_lossy(&server)) {
        Err(why) => Some(format!("the mcp.json in {}: {why}", shown(dir))),
        Ok(c) if !Path::new(&c).is_absolute() || !Path::new(&c).is_file() => Some(format!(
            "the program {} that the mcp.json in {} names is not there",
            one_line(&c),
            shown(dir)
        )),
        Ok(_) => None,
    }
}

/// Switch the background start on for `data`, on this computer: on the
/// person's word only. The run's files must lie in [`run_folder`] already.
/// `sign_in` is that of the chat or terminal it is switched on from. When a
/// run last started is kept, not which files it started with.
pub fn switch_on(
    state: &Path,
    data: &Path,
    every_days: u8,
    now: &str,
    sign_in: &SignIn,
) -> Result<Switch, SessionError> {
    if !(1..=MAX_EVERY_DAYS).contains(&every_days) {
        return Err(refused(format!(
            "every {every_days} days is not possible: 1 to {MAX_EVERY_DAYS}"
        )));
    }
    let at = place(state, data, SWITCHES)?;
    if let Some(why) = run_problem(&at.base) {
        return Err(refused(why));
    }
    let _held = hold(&at, SWITCH_WAIT)?.ok_or_else(|| refused(BUSY))?;
    keep_files(&at, None)?;
    // One that cannot be read is replaced: this is the person's word.
    let old = load(&at).ok().flatten();
    let salt = new_salt();
    let s = Switch {
        v: SWITCH_VERSION,
        data: at.real.clone(),
        on: true,
        every_days,
        changed: now.to_string(),
        sign_in: sign_in.hash(&salt),
        salt,
        last_start: old.as_ref().and_then(|o| o.last_start.clone()),
        start_problem: old.as_ref().and_then(|o| o.start_problem.clone()),
        look_problem: None,
        other_sign_in: None,
        told: old.and_then(|o| o.told),
    };
    store(&at, &s)?;
    Ok(s)
}

/// Switch it off again. Whether it was on.
pub fn switch_off(state: &Path, data: &Path, now: &str) -> Result<bool, SessionError> {
    let at = place(state, data, SWITCHES)?;
    let file = at.base.with_extension("json");
    if small_file(&file).is_ok_and(|b| b.is_none()) {
        return Ok(false);
    }
    let _held = hold(&at, SWITCH_WAIT)?.ok_or_else(|| refused(BUSY))?;
    // Switching on forgets it as well, so a failure here keeps nothing on.
    let _ = keep_files(&at, None);
    let Ok(Some(mut s)) = load(&at) else {
        // Not to be understood: gone is as good as off.
        std::fs::remove_file(&file)
            .map_err(|e| refused(format!("{} cannot be removed ({e})", shown(&file))))?;
        return Ok(true);
    };
    let was = s.on;
    s.on = false;
    s.changed = now.to_string();
    store(&at, &s)?;
    Ok(was)
}

/// The switch of `data` on this computer; `None` when it was never on.
pub fn read_switch(state: &Path, data: &Path) -> Result<Option<Switch>, SessionError> {
    load(&place(state, data, SWITCHES)?)
}

/// How a run ended, by its report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunResult {
    Ok,
    Failed {
        why: String,
        /// It had used the person's plan before it failed.
        used: bool,
    },
    /// Started, and no report yet: still running, or stopped.
    NoReport,
    /// A report of another form.
    NotKnown,
}

/// The newest run by its report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastRun {
    /// When it started: by the report's name, else when that was written.
    pub at: DateTime<Utc>,
    /// When its report was last written.
    pub written: DateTime<Utc>,
    pub result: RunResult,
}

/// The time a report is named after, in this computer's time.
fn named_time(stem: &str) -> Option<DateTime<Utc>> {
    let t = NaiveDateTime::parse_from_str(stem, "%Y-%m-%d-%H%M%S").ok()?;
    Some(Local.from_local_datetime(&t).earliest()?.to_utc())
}

fn first_line(text: &str) -> String {
    let l = text.lines().map(str::trim).find(|l| !l.is_empty());
    let l = one_line(l.unwrap_or("no reason given"));
    l.chars().take(REASON_CHARS).collect()
}

/// What the client's JSON report says. A pure function.
fn json_result(text: &str) -> RunResult {
    let parse = |t: &str| serde_json::from_str::<serde_json::Value>(t).ok();
    // Another line can stand before it.
    let v = parse(text).or_else(|| text.lines().rev().find_map(|l| parse(l.trim())));
    let Some(error) = v.as_ref().and_then(|v| v.get("is_error")?.as_bool()) else {
        return RunResult::NotKnown;
    };
    if !error {
        return RunResult::Ok;
    }
    let get = |k: &str| v.as_ref().and_then(|v| v.get(k));
    let said = |k: &str| {
        get(k)
            .and_then(|x| x.as_str())
            .filter(|s| !s.trim().is_empty())
    };
    RunResult::Failed {
        why: first_line(
            said("result")
                .or_else(|| said("subtype"))
                .unwrap_or_default(),
        ),
        used: get("total_cost_usd")
            .and_then(serde_json::Value::as_f64)
            .is_some_and(|c| c > 0.0),
    }
}

/// Whether what a run left instead of a report says that it never came to use
/// anything: `claude` was not there, or not signed in. A pure function.
fn never_began(log: &str) -> bool {
    let l = log.to_lowercase();
    let says = |w: &str| l.contains(w);
    (says("claude") && (says("not found") || says("not recognized")))
        || says("/login")
        || says("not logged in")
        || says("invalid api key")
}

/// The newest run by the files in the run's reports folder. A `.log` beside
/// a report of its name holds warnings; alone it is why there is none. One
/// that is not named after a time and was written along with a report is the
/// running log of a script somebody made.
pub fn last_report(data: &Path) -> Result<Option<LastRun>, String> {
    let dir = data.join("_europenny").join(NIGHTLY_DIR).join(REPORTS_DIR);
    let cannot = |e: std::io::Error| format!("the reports of the runs cannot be read ({e})");
    let list = match std::fs::read_dir(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        r => r.map_err(cannot)?,
    };
    // Per run its files by extension.
    let mut runs: BTreeMap<String, Vec<(String, PathBuf, DateTime<Utc>)>> = BTreeMap::new();
    for e in list {
        let e = e.map_err(cannot)?;
        let m = e.metadata().map_err(cannot)?;
        let path = e.path();
        let part = |p: Option<&std::ffi::OsStr>| p.map(|s| s.to_string_lossy().into_owned());
        let (Some(stem), Some(ext)) = (part(path.file_stem()), part(path.extension())) else {
            continue;
        };
        if !m.is_file() || (ext == "tmp" && named_time(&stem).is_none()) {
            continue;
        }
        let written = m.modified().map_err(cannot)?.into();
        runs.entry(stem).or_default().push((ext, path, written));
    }
    let reports: Vec<DateTime<Utc>> = runs
        .values()
        .flatten()
        .filter(|f| f.0 != "log" && f.0 != "tmp")
        .map(|f| f.2)
        .collect();
    let along = |t: DateTime<Utc>| {
        let near = |r: &DateTime<Utc>| (t - *r).abs() < TimeDelta::minutes(ALONG_MINUTES);
        reports.iter().any(near)
    };
    let newest = runs
        .into_iter()
        .filter(|(stem, files)| {
            named_time(stem).is_some() || !files.iter().all(|f| f.0 == "log" && along(f.2))
        })
        .filter_map(|(stem, files)| {
            let written = files.iter().map(|f| f.2).max()?;
            Some((named_time(&stem).unwrap_or(written), written, files))
        })
        .max_by_key(|(at, ..)| *at);
    let Some((at, written, files)) = newest else {
        return Ok(None);
    };
    let of = |x: &str| files.iter().find(|f| f.0 == x).map(|f| &f.1);
    let text = |p: &Path| {
        small_file(p).map(|b| String::from_utf8_lossy(&b.unwrap_or_default()).into_owned())
    };
    let result = if let Some(p) = of("json") {
        text(p).map_or(RunResult::NotKnown, |t| json_result(&t))
    } else if files.iter().any(|f| f.0 != "log" && f.0 != "tmp") {
        RunResult::NotKnown
    } else {
        match of("log").map(|p| text(p)) {
            Some(Ok(t)) if !t.trim().is_empty() => RunResult::Failed {
                why: first_line(&t),
                used: !never_began(&t),
            },
            Some(Err(_)) => RunResult::NotKnown,
            _ => RunResult::NoReport,
        }
    };
    Ok(Some(LastRun {
        at,
        written,
        result,
    }))
}

/// The last run, by the switch and by the reports: a report written after
/// the last start is that start's or a later one's. A pure decision.
fn last_run(s: Option<&Switch>, report: Option<LastRun>, now: DateTime<Utc>) -> Option<LastRun> {
    // A time ahead of the clock is a mistake; it must not stop every run.
    let past = |t: DateTime<Utc>| t <= now + TimeDelta::days(1);
    let report = report.filter(|r| past(r.at));
    let start = s
        .and_then(|s| parse(s.last_start.as_deref()?))
        .filter(|t| past(*t));
    match (start, report) {
        (None, r) => r,
        (Some(t), Some(r)) if r.written >= t => Some(LastRun {
            at: r.at.max(t),
            ..r
        }),
        (Some(t), _) => Some(LastRun {
            at: t,
            written: t,
            result: match s.and_then(|s| s.start_problem.clone()) {
                Some(why) => RunResult::Failed { why, used: false },
                None => RunResult::NoReport,
            },
        }),
    }
}

fn parse(t: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(t).ok().map(|t| t.to_utc())
}

/// Why no run starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotDue {
    /// Not switched on for this folder on this computer.
    Off,
    /// Its files cannot be run, and why.
    Broken(String),
    /// The last one was too short a time ago; the next can start then.
    TooSoon(DateTime<Utc>),
    /// No chat waits to be read, and no file the last run did not see.
    NothingWaits,
    /// This chat's Claude is signed in elsewhere than when it was switched
    /// on, or talks to another endpoint.
    OtherSignIn,
    /// Another chat is starting one at this moment.
    Taken,
}

/// Whether a run is due. A run that failed before it used anything can be
/// tried again after a day; every other one, finished or not, counts for
/// the whole interval. A pure decision.
pub fn due(
    on: bool,
    every_days: u8,
    broken: Option<&str>,
    last: Option<&LastRun>,
    waiting: usize,
    now: DateTime<Utc>,
) -> Result<(), NotDue> {
    if !on {
        return Err(NotDue::Off);
    }
    if let Some(why) = broken {
        return Err(NotDue::Broken(why.into()));
    }
    if let Some(l) = last {
        let days = match l.result {
            RunResult::Failed { used: false, .. } => 1,
            _ => i64::from(every_days),
        };
        let next = l.at + TimeDelta::days(days);
        if now < next {
            return Err(NotDue::TooSoon(next));
        }
    }
    if waiting == 0 {
        return Err(NotDue::NothingWaits);
    }
    Ok(())
}

/// How many chats a run could read now: not the one that is starting
/// (`starting`), nor any that is running, by when it was last written to.
/// One that cannot be read does not count: no run gets further with it.
pub fn waiting_for_run(
    data: &Path,
    starting: Option<&str>,
    now: DateTime<Utc>,
) -> Result<usize, SessionError> {
    Ok(queue_view(data)?
        .entries
        .iter()
        .filter(|e| {
            matches!(e.state, State::New | State::Archived)
                && !not_started(e)
                && Some(e.session_id.as_str()) != starting
                && !written_within(e.modified.as_deref(), now, RUNNING_MINUTES)
        })
        .count())
}

/// The files of the index roots that are new or changed since they were read,
/// as one mark that is another as soon as one of them is: over path, state,
/// size and time. `None` when none waits. Opens none of them and writes
/// nothing; a file whose time alone changed counts, as only its content would
/// tell.
pub fn files_waiting(data: &Path) -> Result<Option<String>, SessionError> {
    let todo = europenny_intake::index_todo(
        &europenny_intake::IntakeConfig::new(data),
        &europenny_intake::TodoOptions {
            limit: usize::MAX,
            report_only: true,
            ..Default::default()
        },
    )
    .map_err(|e| refused(format!("the files that wait could not be listed: {e}")))?;
    let mut text = String::new();
    for f in todo.next.iter().flat_map(|g| &g.files) {
        let time = std::fs::symlink_metadata(data.join(&f.path)).and_then(|m| m.modified());
        let time = time.ok().map(|t| DateTime::<Utc>::from(t).to_rfc3339());
        text.push_str(&format!(
            "{}\t{:?}\t{}\t{time:?}\n",
            f.path, f.state, f.size
        ));
    }
    Ok((!text.is_empty()).then(|| sha256_hex(text.as_bytes())))
}

/// Whether files alone are reason enough for a run: some wait, and they are
/// not just those the last run started with. What that one left it could not
/// read, or it left it to the person; a run for the same files every few days
/// would only use the plan up. One that used nothing or left no report has
/// not tried them. A pure decision.
pub fn files_due(now: Option<&str>, then: Option<&str>, last: Option<&LastRun>) -> bool {
    let tried = last.is_some_and(|l| {
        !matches!(
            l.result,
            RunResult::NoReport | RunResult::Failed { used: false, .. }
        )
    });
    now.is_some() && !(tried && now == then)
}

/// A run to be started now, already recorded as started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    /// The run's script, in [`run_folder`].
    pub script: PathBuf,
}

/// Decide whether a run starts now, and if so record the start before the
/// caller makes it: of several chats asking at once one gets the claim.
/// `starting` is the chat that is just starting, when it is known. A folder
/// that was never switched on costs one look for a file. Why a look failed is
/// kept for the status.
pub fn claim(
    state: &Path,
    data: &Path,
    starting: Option<&str>,
    now: &str,
    sign_in: &SignIn,
) -> Result<Result<Claim, NotDue>, SessionError> {
    let at = parse(now).ok_or_else(|| refused("the time now cannot be read"))?;
    let place = place(state, data, SWITCHES)?;
    // What the switch `s` says with so much waiting, and the last run.
    let due_with = |s: &Switch, waiting: usize| {
        let last = last_run(Some(s), last_report(&place.path).map_err(refused)?, at);
        let broken = run_problem(&place.base);
        let due = due(
            s.on,
            s.every_days,
            broken.as_deref(),
            last.as_ref(),
            waiting,
            at,
        );
        Ok::<_, SessionError>((due, last))
    };
    let Some(s) = load(&place)?.filter(|s| s.on) else {
        return Ok(Err(NotDue::Off));
    };
    // The files are looked at only when all else is due, and before the lock
    // is taken: that walks their folders, which can take long.
    let files = match due_with(&s, 1) {
        Ok((Ok(()), _)) => files_waiting(&place.path),
        _ => Ok(None),
    };
    let Some(_held) = hold(&place, Duration::ZERO)? else {
        return Ok(Err(NotDue::Taken));
    };
    // As it is now that no one else can change it.
    let Some(was) = load(&place)? else {
        return Ok(Err(NotDue::Off));
    };
    let mut s = was.clone();
    let same = s.sign_in == sign_in.hash(&s.salt);
    if same {
        s.other_sign_in = None;
    }
    let look = || -> Result<Result<(), NotDue>, SessionError> {
        let chats = waiting_for_run(&place.path, starting, at)?;
        let (due, last) = due_with(&was, chats)?;
        let now = files.as_ref().ok().and_then(|f| f.as_deref());
        let due = match due {
            Err(NotDue::NothingWaits)
                if files_due(now, files_then(&place).as_deref(), last.as_ref()) =>
            {
                Ok(())
            }
            due => due,
        };
        Ok(due.and(if same {
            Ok(())
        } else {
            Err(NotDue::OtherSignIn)
        }))
    };
    let out = look();
    let stamp = || at.to_rfc3339_opts(SecondsFormat::Millis, true);
    // Files that cannot be listed hold up no run for chats, and are said.
    let problem = out.as_ref().err().or(files.as_ref().err());
    s.look_problem = problem.map(|e| first_line(&e.to_string()));
    match &out {
        Ok(Ok(())) => {
            s.last_start = Some(stamp());
            s.start_problem = None;
        }
        Ok(Err(NotDue::OtherSignIn)) => {
            s.other_sign_in.get_or_insert_with(stamp);
        }
        _ => {}
    }
    if s != was {
        store(&place, &s)?;
    }
    match (&out, files) {
        // After the start: a crash between the two leaves a run without a
        // report, which has tried no file. A mark that cannot be kept costs
        // one run more.
        (Ok(Ok(())), files) => {
            let _ = keep_files(&place, files.ok().flatten().as_deref());
        }
        // Then it is not known whether any waits.
        (Ok(Err(NotDue::NothingWaits)), Err(e)) => return Err(e),
        _ => {}
    }
    let script = place.base.join(RUN_SCRIPT);
    Ok(out?.map(|()| Claim { script }))
}

/// Keep why the claimed run could not be started, for the status. The
/// claim stands: the next try is a day later.
pub fn start_failed(state: &Path, data: &Path, why: &str) -> Result<(), SessionError> {
    let at = place(state, data, SWITCHES)?;
    let _held = hold(&at, SWITCH_WAIT)?.ok_or_else(|| refused(BUSY))?;
    if let Some(mut s) = load(&at)? {
        s.start_problem = Some(first_line(why));
        store(&at, &s)?;
    }
    Ok(())
}

/// The day of the last background run when that failed and no chat was told
/// today: for one line in the start brief. Noted as told; `None` when that
/// cannot be noted, as every chat would be told then.
pub fn failure_to_tell(state: &Path, data: &Path, now: &str) -> Option<String> {
    let at = parse(now)?;
    let today = day(at);
    let place = place(state, data, SWITCHES).ok()?;
    let news = |s: &Switch| s.on && s.told.as_ref() != Some(&today);
    if !load(&place).ok()?.is_some_and(|s| news(&s)) {
        return None;
    }
    let _held = hold(&place, Duration::ZERO).ok()??;
    let mut s = load(&place).ok()?.filter(news)?;
    let last = last_run(Some(&s), last_report(&place.path).ok()?, at)?;
    if !matches!(last.result, RunResult::Failed { .. }) {
        return None;
    }
    s.told = Some(today);
    store(&place, &s).ok()?;
    Some(day(last.at))
}

/// The day of `t` where the person is.
fn day(t: DateTime<Utc>) -> String {
    t.with_timezone(&Local).format("%Y-%m-%d").to_string()
}

/// `n` days as an interval, in words.
pub fn every(n: u8) -> String {
    if n == 1 {
        "every day".into()
    } else {
        format!("every {n} days")
    }
}

/// Whether the last run went wrong: it failed, or left no report for long.
fn went_wrong(l: &LastRun, now: DateTime<Utc>) -> bool {
    match l.result {
        RunResult::Failed { .. } => true,
        RunResult::NoReport => now - l.at > TimeDelta::minutes(REPORT_MINUTES),
        RunResult::Ok | RunResult::NotKnown => false,
    }
}

fn last_text(last: Option<&LastRun>, now: DateTime<Utc>) -> String {
    let Some(l) = last else {
        return "it has not run yet".into();
    };
    let day = day(l.at);
    match &l.result {
        RunResult::NoReport if went_wrong(l, now) => {
            format!("the last run, started on {day}, left no report")
        }
        RunResult::NoReport => format!("a run started on {day} and has not reported yet"),
        RunResult::Ok => format!("last run {day}, ok"),
        RunResult::Failed { why, .. } => format!("the last run on {day} failed: {why}"),
        RunResult::NotKnown => format!("last run {day}, its result is not known"),
    }
}

/// The status line: whether europenny catches up in the background for
/// `data`, and how the last run went; a last run that failed is never done.
/// Changes nothing.
pub(crate) fn background_check(data: &Path, state: Option<&Path>, now: &str) -> Check {
    let line = |s, t: String| Check::new(BACKGROUND_ITEM, s, t);
    let at = parse(now).unwrap_or_else(Utc::now);
    let broken = |why: &str| line(Standing::Missing, format!("not working: {why}"));
    // A folder that is not there yet was never switched on.
    let state = state.filter(|_| data.is_dir());
    let own = match state.map(|s| place(s, data, SWITCHES)).transpose() {
        Err(e) => return broken(&e.to_string()),
        Ok(p) => p,
    };
    let switch = match own.as_ref().map(load).transpose() {
        Err(e) => return broken(&e.to_string()),
        Ok(s) => s.flatten(),
    };
    let on = own.as_ref().zip(switch.as_ref().filter(|s| s.on));
    let report = match last_report(data) {
        Err(why) if on.is_some() => return broken(&why),
        Err(why) => return line(Standing::NotKnown, why),
        Ok(r) => r,
    };
    let last = last_run(switch.as_ref(), report, at);
    let told = last_text(last.as_ref(), at);
    let running = if last.as_ref().is_some_and(|l| went_wrong(l, at)) {
        Standing::Missing
    } else {
        Standing::Done
    };
    if let Some((own, s)) = on {
        if let Some(why) = run_problem(&own.base) {
            return broken(&format!("{why}; switch it on again; {told}"));
        }
        if let Some(why) = not_writable(own) {
            return broken(&format!("{why}, so no start can be noted; {told}"));
        }
        if let Some(why) = &s.look_problem {
            return broken(&format!(
                "the last chat that started could not look at everything that may wait: {why}; {told}"
            ));
        }
        let since = last.as_ref().map(|l| l.at).max(parse(&s.changed));
        let long = since.is_none_or(|t| at - t > TimeDelta::days(s.every_days.into()));
        if let Some(t) = s.other_sign_in.as_deref().and_then(parse).filter(|_| long) {
            return broken(&format!(
                "every chat since {} is signed in elsewhere or uses another address than when it was switched on, and such a chat starts nothing; switch it on again from a chat as you usually open it; {told}",
                day(t)
            ));
        }
        return line(
            running,
            format!(
                "on: catches up when a chat starts, at most {}; {told}",
                every(s.every_days)
            ),
        );
    }
    // A run from before it was switched off says nothing of what comes.
    let off = switch.as_ref().and_then(|s| parse(&s.changed));
    let recent = last
        .as_ref()
        .is_some_and(|l| at - l.at < TimeDelta::days(RECENT_DAYS) && off.is_none_or(|t| l.at > t));
    if recent {
        return line(
            running,
            format!("a scheduler starts it, or somebody by hand; {told}"),
        );
    }
    if switch.is_some() {
        return line(Standing::Missing, format!("switched off; {told}"));
    }
    let dir = data.join("_europenny").join(NIGHTLY_DIR);
    let there = |n: &str| dir.join(n).try_exists();
    match (there("run.ps1"), there("run.sh")) {
        (Ok(false), Ok(false)) => line(Standing::Missing, "nothing is set up".into()),
        (Err(e), _) | (_, Err(e)) => line(
            Standing::NotKnown,
            format!("_europenny/{NIGHTLY_DIR} cannot be read ({e})"),
        ),
        _ => line(
            Standing::NotKnown,
            format!(
                "its files are there, and it is not switched on for the start of a chat on this computer; whether a scheduler starts it cannot be told; {told}"
            ),
        ),
    }
}
