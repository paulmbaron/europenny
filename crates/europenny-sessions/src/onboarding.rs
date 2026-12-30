//! Setting europenny up with the person in a chat: how far it is
//! ([`setup_checks`], which changes nothing), and the past chats read when
//! they want that ([`read_past`]).
//!
//! What lies outside the data folder is only looked at: the pointer's two
//! marks in the clients' instruction files, europenny's entry in Codex's
//! settings, and the names and times of the chat files. A thing that cannot
//! be read is said to be not known, never missing and never done.

use std::path::{Path, PathBuf};

use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use europenny_intake::{JournalEntry, JournalLock, shown};
use serde::Serialize;

use crate::background::{place, store};
use crate::client::{Client, ClientHomes, found_clients, list_by_name, next_clients};
use crate::error::SessionError;
use crate::queue::{
    QUEUE_FILE, QueueEntry, ReadFrom, SessionsConfig, State, after_learned, closed, load_locked,
    not_started, queue_view, read_own_file, read_queue, sessions_config, store_locked,
};

/// The most days back [`read_past`] goes.
pub const MAX_PAST_DAYS: i64 = 365;
/// How far back [`setup_checks`] counts the chats that are not read.
const LOOK_BACK_DAYS: i64 = 30;
/// The two marks around the pointer in a client's instructions.
pub const POINTER_START: &str = "<!-- europenny -->";
pub const POINTER_END: &str = "<!-- /europenny -->";
/// The pointer as it goes into a client's instructions; docs/SETUP.md and
/// docs/CODEX.md show the same.
pub const POINTER_BLOCK: &str = "<!-- europenny -->
My decisions, preferences, projects, papers and the work of earlier chats, at work and at home, are kept in europenny (MCP server `europenny`). Look there before you ask me for them, search the disk for them, or advise, draft or plan for me. What I decide or tell you about myself belongs there, in the way its tools describe. Before you write to your own memory: what matters only once its subject comes up belongs in europenny, a wish about how it is done too. Your own memory takes only what must hold in every chat before any lookup, and technical facts about the machine or a repo. Never both. If its tools are missing in a chat, say so.
<!-- /europenny -->";
/// What earlier releases put between the two marks (0.1.1, then 0.1.3 to
/// 0.1.5): a block that still says just this is offered the present one, one
/// the person wrote or changed is theirs.
pub(crate) const EARLIER_POINTERS: [&str; 2] = [
    "My papers, decisions, projects and the work of earlier chats are kept in europenny (MCP server `europenny`). Look there before you ask me for them, search the disk for them or advise me on them. What I decide or tell you about myself belongs there, in the way its tools describe. If its tools are missing in a chat, say so.",
    "My decisions, preferences, projects, papers and the work of earlier chats, at work and at home, are kept in europenny (MCP server `europenny`). Look there before you ask me for them, search the disk for them, or advise, draft or plan for me. What I decide or tell you about myself belongs there, in the way its tools describe. If its tools are missing in a chat, say so.",
];
/// How the status names the pointer of each client: this, then its name.
pub const POINTER_ITEM: &str = "pointer, ";
/// The nightly run's folder below `_europenny`, and its reports' folder.
pub const NIGHTLY_DIR: &str = "nightly";
pub const REPORTS_DIR: &str = "reports";
/// The largest instructions or settings file looked at.
const MAX_LOOK_BYTES: u64 = 4 * 1024 * 1024;

/// The clients' own folders, as the program knows them ([`Outside::from_env`]).
/// The library never looks them up itself; a test names folders it made.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outside {
    /// The folder of Claude Code's own files.
    pub claude: Option<PathBuf>,
    /// The folders of the clients without hooks.
    pub homes: ClientHomes,
    /// The person's own state folder on this computer
    /// ([`crate::state_folder`]).
    pub state: Option<PathBuf>,
}

impl Outside {
    /// By the environment: `CLAUDE_CONFIG_DIR`, else `.claude` in the
    /// person's home folder; the others by [`ClientHomes::from_env`]. Asks no
    /// disk.
    pub fn from_env(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Outside {
        let set = |k: &str| var(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        let home = set(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
        Outside {
            claude: set("CLAUDE_CONFIG_DIR").or_else(|| home.map(|h| h.join(".claude"))),
            homes: ClientHomes::from_env(&var),
            state: crate::background::state_folder(&var),
        }
    }
}

/// How far one part of the set-up is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    Done,
    Missing,
    NotKnown,
}

/// One line of the status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Check {
    pub item: String,
    pub state: Standing,
    /// What is there, what is missing, or why it is not known.
    pub text: String,
}

impl Check {
    pub fn new(item: impl Into<String>, state: Standing, text: impl Into<String>) -> Check {
        Check {
            item: item.into(),
            state,
            text: text.into(),
        }
    }

    pub fn render(&self) -> String {
        let state = match self.state {
            Standing::Done => "done",
            Standing::Missing => "missing",
            Standing::NotKnown => "not known",
        };
        europenny_facts::one_line(&format!("{}: {state}: {}", self.item, self.text))
    }
}

/// A folder is there, is not, or cannot be told.
fn folder(p: &Path) -> Result<bool, String> {
    match std::fs::metadata(p) {
        Ok(m) => Ok(m.is_dir()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{} cannot be looked at ({e})", shown(p))),
    }
}

/// A small text file of a client: its text, `None` when it is not there, or
/// why it cannot be read.
fn look_at(p: &Path) -> Result<Option<String>, String> {
    let cannot = |why: String| format!("{} cannot be read ({why})", shown(p));
    let m = match std::fs::metadata(p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(cannot(e.to_string())),
        Ok(m) => m,
    };
    if !m.is_file() {
        return Err(cannot("it is not a file".into()));
    }
    if m.len() > MAX_LOOK_BYTES {
        return Err(cannot(format!("it is larger than {MAX_LOOK_BYTES} bytes")));
    }
    if europenny_intake::not_local(&m) {
        return Err(cannot("it is not stored on this computer".into()));
    }
    let bytes = std::fs::read(p).map_err(|e| cannot(e.to_string()))?;
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

/// Whether the instructions file at `path` holds the pointer: only its two
/// marks are looked for, and whether an earlier release's words stand between
/// them; nothing of the file is shown or kept.
fn pointer(item: &str, path: &Path) -> Check {
    let at = shown(path);
    match look_at(path) {
        Err(why) => Check::new(item, Standing::NotKnown, why),
        Ok(None) => Check::new(item, Standing::Missing, format!("there is no {at}")),
        Ok(Some(text)) => {
            let start = text.find(POINTER_START);
            let inner = start.and_then(|s| {
                let rest = &text[s + POINTER_START.len()..];
                rest.find(POINTER_END).map(|e| rest[..e].trim())
            });
            if let Some(inner) = inner {
                if EARLIER_POINTERS.contains(&inner) {
                    Check::new(
                        item,
                        Standing::Missing,
                        format!(
                            "the block in {at} is an earlier version's: replace it, marks included"
                        ),
                    )
                } else {
                    Check::new(item, Standing::Done, format!("the block is in {at}"))
                }
            } else if start.is_some() || text.contains(POINTER_END) {
                Check::new(
                    item,
                    Standing::Missing,
                    format!(
                        "{at} holds only one of the block's two marks, or both the wrong way round"
                    ),
                )
            } else {
                Check::new(item, Standing::Missing, format!("no block in {at}"))
            }
        }
    }
}

/// The folder of the kept times below the state folder.
const AGREED: &str = "past-chats";

#[derive(Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Agreed {
    /// The data folder by its real path.
    data: String,
    since: String,
}

/// From when on the person agreed, on this computer, to have their chats
/// read ([`read_past`]), if they did; why it cannot be told. Kept in their
/// state folder: the yes is about their chats, and a data folder that is
/// copied to somebody else must not bring it along.
pub(crate) fn agreed_since(state: Option<&Path>, data: &Path) -> Result<Option<String>, String> {
    let Some(state) = state else { return Ok(None) };
    let at = place(state, data, AGREED).map_err(|e| e.to_string())?;
    let file = at.base.with_extension("json");
    let Some(text) = read_own_file(&file).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    match serde_json::from_str::<Agreed>(&text) {
        Ok(a) if a.data == at.real && parse(&a.since).is_some() => Ok(Some(a.since)),
        _ => Err(format!(
            "{} holds no time for this folder; remove it and say again how far back chats are read",
            shown(&file)
        )),
    }
}

/// The same folder: by its real path when both are there, else as text.
fn same_folder(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => crate::setup::same_root(&a.to_string_lossy(), &b.to_string_lossy()),
    }
}

/// What Codex's settings say of europenny: whether a server of that name is
/// there, and whether it works on the folder `data` (absolute). Nothing else
/// of the file is shown.
pub fn codex_server(config: &str, data: &Path) -> (Standing, String) {
    use Standing::{Done, Missing, NotKnown};
    let Ok(file) = config.trim_start_matches('\u{feff}').parse::<toml::Table>() else {
        return (NotKnown, "Codex's config.toml is not valid TOML".into());
    };
    let Some(server) = file.get("mcp_servers").and_then(|s| s.get("europenny")) else {
        return (
            Missing,
            "Codex's config.toml names no MCP server europenny".into(),
        );
    };
    if server.get("enabled").and_then(toml::Value::as_bool) == Some(false) {
        return (
            Missing,
            "the server europenny is switched off in Codex's config.toml".into(),
        );
    }
    let args: Vec<&str> = server
        .get("args")
        .and_then(toml::Value::as_array)
        .map(|a| a.iter().filter_map(toml::Value::as_str).collect())
        .unwrap_or_default();
    let named = args.iter().enumerate().find_map(|(i, a)| match *a {
        "--data" => args.get(i + 1).copied(),
        a => a.strip_prefix("--data="),
    });
    let Some(named) = named else {
        return (
            NotKnown,
            "the server europenny is there, but the folder it works on cannot be told".into(),
        );
    };
    let path = Path::new(named);
    if !path.is_absolute() {
        return (
            NotKnown,
            "the server europenny is there, but its --data is not an absolute path".into(),
        );
    }
    if same_folder(path, data) {
        (Done, "the server europenny works on this folder".into())
    } else {
        (
            Missing,
            format!(
                "the server europenny works on another folder, {}, so Codex has a record of its own",
                shown(path)
            ),
        )
    }
}

/// A time as the person reads it, to the minute.
fn minute(t: &str) -> String {
    format!("{} UTC", t.get(..16).unwrap_or(t).replace('T', " "))
}

/// `n` chat files, in words.
fn files(n: usize) -> String {
    format!("{n} chat file{}", if n == 1 { "" } else { "s" })
}

fn parse(t: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(t).ok().map(|t| t.to_utc())
}

/// `days` before `now`, in the queue's form.
fn days_before(now: &str, days: i64) -> Option<String> {
    let t = parse(now)?.checked_sub_signed(TimeDelta::try_days(days)?)?;
    Some(t.to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// How many chat files of `client` below `roots` were last written from
/// `from` on, but before the time their root is read from. By name and time
/// alone: no file is opened, and a subagent's file is not counted.
fn written_before(
    client: Client,
    roots: &[(String, String)],
    cfg: &SessionsConfig,
    from: &str,
) -> Result<usize, String> {
    let mut n = 0;
    for (root, since) in roots {
        let path = Path::new(root);
        // Codex makes the folder of archived chats when it first needs it.
        if !folder(path)? && !client.has_hooks() {
            continue;
        }
        let l =
            list_by_name(path, cfg).ok_or_else(|| format!("{} cannot be listed", shown(path)))?;
        if l.not_listed > 0 {
            return Err(format!(
                "{} folder(s) below {} cannot be listed",
                l.not_listed,
                shown(path)
            ));
        }
        n += l
            .files
            .iter()
            .filter(|(id, file, st)| {
                let modified = st.modified.as_deref();
                Client::of(&file.to_string_lossy()) == client
                    && !(client == Client::ClaudeCode && id.starts_with("agent-"))
                    && after_learned(modified, from)
                    && !after_learned(modified, since)
            })
            .count();
    }
    Ok(n)
}

/// The line of `europenny.toml` that has the folders `more` read as well,
/// with those named there already.
fn roots_line(cfg: &SessionsConfig, more: &[String]) -> String {
    let all: Vec<String> = cfg
        .roots
        .iter()
        .chain(more)
        .map(|r| toml::Value::from(r.as_str()).to_string())
        .collect();
    format!(
        "to have them read whole, this is the line under [sessions] in _europenny/europenny.toml: roots = [{}]",
        all.join(", ")
    )
}

/// From when on the chats of one client are read. `None` for a client that
/// is not used here.
fn chats(
    client: Client,
    cfg: &SessionsConfig,
    outside: &Outside,
    now: &str,
) -> Option<(Standing, String)> {
    use Standing::{Done, Missing, NotKnown};
    if cfg.left_out(client) {
        return Some((
            Done,
            "left out by the person ([sessions] leave_out): none of its chats is read".into(),
        ));
    }
    let configured = !cfg.learned && !cfg.roots.is_empty();
    let named = |r: &str| cfg.roots.iter().any(|x| crate::setup::same_root(x, r));
    // What the configured roots leave out, when they name another client's.
    let mut unnamed: Vec<String> = Vec::new();
    let present: Vec<String> = outside
        .homes
        .present()
        .into_iter()
        .filter(|(c, _)| *c == client)
        .map(|(_, h)| h)
        .collect();
    let mut roots: Vec<(String, String)> = Vec::new();
    if client.has_hooks() {
        let codex: Vec<String> = outside
            .homes
            .present()
            .iter()
            .flat_map(|(c, h)| c.roots_below(h))
            .collect();
        let of_codex = |r: &String| codex.iter().any(|c| crate::setup::same_root(c, r));
        if configured && cfg.roots.iter().all(of_codex) {
            let dir = outside
                .claude
                .as_ref()?
                .join(crate::setup::TRANSCRIPT_ROOT_NAME);
            return match folder(&dir) {
                Ok(true) => Some((
                    Missing,
                    format!(
                        "[sessions] roots names no folder of it, so none of its chats is read; {}",
                        roots_line(cfg, &[dir.to_string_lossy().into_owned()])
                    ),
                )),
                Ok(false) => None,
                Err(why) => Some((NotKnown, why)),
            };
        }
        if configured {
            return Some((
                Done,
                "the folders named in [sessions] roots are read whole, past chats included".into(),
            ));
        }
        if let Some(why) = &cfg.learned_problem {
            return Some((NotKnown, why.clone()));
        }
        if cfg.learned {
            roots = cfg
                .roots
                .iter()
                .cloned()
                .zip(cfg.learned_since.iter().cloned())
                .collect();
        }
    } else {
        if let Some(why) = &cfg.clients_problem {
            return Some((NotKnown, why.clone()));
        }
        for c in cfg.clients.iter().filter(|c| c.client == client) {
            for r in c.roots() {
                if !(configured && named(&r)) {
                    if configured && folder(Path::new(&r)) == Ok(true) {
                        unnamed.push(r.clone());
                    }
                    roots.push((r, c.found.clone()));
                }
            }
        }
        let all_named = || {
            let mut dirs = present.iter().flat_map(|h| client.roots_below(h));
            dirs.any(|r| named(&r))
        };
        if roots.is_empty() && configured && !present.is_empty() && all_named() {
            return Some((
                Done,
                "the folders named in [sessions] roots are read whole, past chats included".into(),
            ));
        }
    }
    let from = days_before(now, LOOK_BACK_DAYS)?;
    if roots.is_empty() {
        // Its chats lie here, and europenny does not read them yet.
        let (dirs, why): (Vec<String>, _) = if client.has_hooks() {
            let dir = outside
                .claude
                .as_ref()?
                .join(crate::setup::TRANSCRIPT_ROOT_NAME);
            match folder(&dir) {
                Ok(true) => {}
                Ok(false) => return None,
                Err(why) => return Some((NotKnown, why)),
            }
            (
                vec![dir.to_string_lossy().into_owned()],
                "no chat has told europenny yet where its chats are kept (the plugin's hook does, at the start of a chat)",
            )
        } else {
            if present.is_empty() {
                return None;
            }
            (
                present.iter().flat_map(|h| client.roots_below(h)).collect(),
                "no sweep has found its chats yet",
            )
        };
        let dirs: Vec<(String, String)> = dirs.into_iter().map(|d| (d, now.to_string())).collect();
        return Some(match written_before(client, &dirs, cfg, &from) {
            Ok(n) => (
                Missing,
                format!(
                    "{why}; {} of the last {LOOK_BACK_DAYS} days {} there",
                    files(n),
                    if n == 1 { "lies" } else { "lie" }
                ),
            ),
            Err(e) => (NotKnown, format!("{why}; {e}")),
        });
    }
    let first = roots.iter().map(|(_, t)| t).min()?;
    let last = roots.iter().map(|(_, t)| t).max()?;
    let mut when = format!("read from {} on", minute(first));
    if minute(first) != minute(last) {
        when.push_str(&format!(" (one folder only from {})", minute(last)));
    }
    Some(match written_before(client, &roots, cfg, &from) {
        Err(e) => (
            NotKnown,
            format!("{when}; how many chats lie before that: {e}"),
        ),
        Ok(0) => (
            Done,
            format!("{when}; no chat file of the last {LOOK_BACK_DAYS} days lies before that"),
        ),
        Ok(n) => {
            let by_name = if client.has_hooks() {
                ""
            } else {
                ", counted by name, so chats a program started are among them"
            };
            (
                Missing,
                format!(
                    "{when}; {} of the last {LOOK_BACK_DAYS} days {} before that{by_name}{}",
                    files(n),
                    if n == 1 { "lies" } else { "lie" },
                    if unnamed.is_empty() {
                        String::new()
                    } else {
                        format!("; {}", roots_line(cfg, &unnamed))
                    }
                ),
            )
        }
    })
}

/// How far the set-up of the data folder is, but for the record itself: one
/// line each for the past chats of each client, the pointers, Codex's
/// settings and the catching up in the background. Changes nothing.
pub fn setup_checks(data_dir: &Path, outside: &Outside, now: &str) -> Vec<Check> {
    let mut out = Vec::new();
    match sessions_config(data_dir) {
        Err(e) => out.push(Check::new("past chats", Standing::NotKnown, e.to_string())),
        Ok(cfg) => {
            for client in Client::ALL {
                if let Some((state, text)) = chats(client, &cfg, outside, now) {
                    let item = format!("past chats, {}", client.label());
                    out.push(Check::new(item, state, text));
                }
            }
            if out.is_empty() {
                out.push(Check::new(
                    "past chats",
                    Standing::Missing,
                    "no chats of Claude Code or Codex are found on this computer",
                ));
            }
        }
    }
    let codex = outside.homes.home(Client::Codex);
    let codex_there = codex.map_or(Ok(false), folder);
    let claude = format!("{POINTER_ITEM}{}", Client::ClaudeCode.label());
    match &outside.claude {
        None => out.push(Check::new(
            claude,
            Standing::NotKnown,
            "the home folder is not known",
        )),
        // Somebody who uses Codex only needs none.
        Some(dir) if codex_there == Ok(true) && folder(dir) == Ok(false) => {}
        Some(dir) => out.push(pointer(&claude, &dir.join("CLAUDE.md"))),
    }
    match (codex, codex_there) {
        (Some(dir), Ok(true)) => {
            out.push(pointer(
                &format!("{POINTER_ITEM}{}", Client::Codex.label()),
                &dir.join("AGENTS.md"),
            ));
            let data = std::path::absolute(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
            let (state, text) = match look_at(&dir.join("config.toml")) {
                Err(why) => (Standing::NotKnown, why),
                Ok(None) => (Standing::Missing, "Codex has no config.toml yet".into()),
                Ok(Some(t)) => codex_server(&t, &data),
            };
            out.push(Check::new("Codex connected", state, text));
        }
        (_, Err(why)) => out.push(Check::new("Codex connected", Standing::NotKnown, why)),
        _ => {}
    }
    out.push(crate::background::background_check(
        data_dir,
        outside.state.as_deref(),
        now,
    ));
    out
}

/// What [`read_past`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Past {
    /// `[sessions] roots` is configured: these are read whole, and nothing
    /// was changed.
    pub configured: bool,
    /// From when on chats are read at the latest now.
    pub since: String,
    /// Learned folders and found clients moved back.
    pub roots: usize,
    /// Registered chats, never noted, that are read from an earlier time now.
    pub chats: usize,
    /// Chats noted already that were read from a later time: they keep it.
    pub noted: usize,
    /// No folder with chats is known yet: the time is kept for the first one
    /// found, when `kept`.
    pub no_folder: bool,
    /// The time is kept on this computer.
    pub kept: bool,
    /// Clients the person leaves out, by name: left alone.
    pub left_out: Vec<&'static str>,
    /// Run log lines that could not be written and the like.
    pub warnings: Vec<String>,
}

/// True when `since` lies before `t`.
pub(crate) fn before(since: &str, t: &str) -> bool {
    match (crate::transcript::utc(since), crate::transcript::utc(t)) {
        (Some(a), Some(b)) => a < b,
        _ => false,
    }
}

/// Read a registered chat that was never noted from `since` on when it was
/// read from later: looked at again as a new one, its copy taken again. Not
/// the person's chats, refused and forgotten ones stay as they are. Whether
/// it was changed. A pure decision on the entry.
pub fn move_back(e: &mut QueueEntry, since: &str) -> bool {
    let later = matches!(&e.read_from, Some(ReadFrom::Since(t)) if before(since, t));
    if !later
        || e.noted.is_some()
        || e.forgotten.is_some()
        || matches!(e.state, State::Own | State::Refused)
    {
        return false;
    }
    e.read_from = Some(ReadFrom::Since(since.to_string()));
    if e.state == State::Read {
        // Settled without a note, as nothing in it was typed since then.
        e.state = State::New;
        e.reason = None;
        e.read_bytes = None;
        e.noted_stamp = None;
    }
    e.probed = None;
    e.archived = None;
    true
}

/// Have the chats of the last `days` days read, on the person's yes: the
/// time every learned folder and found client is read from moves back to
/// then, never forward, and with it that of the registered chats nobody
/// noted yet ([`move_back`]). The time is kept, and a folder found later is
/// read from it too. A client that keeps chats in `homes` and was
/// not found yet is found. Without a state folder the time is not kept. Under the write lock; the caller sweeps after it.
/// Doing it again changes nothing.
pub fn read_past(
    data_dir: &Path,
    days: i64,
    now: &str,
    outside: &Outside,
) -> Result<Past, SessionError> {
    if !(1..=MAX_PAST_DAYS).contains(&days) {
        return Err(SessionError::refused(format!(
            "past_days is 1 to {MAX_PAST_DAYS}, not {days}; nothing was changed"
        )));
    }
    let since = days_before(now, days)
        .ok_or_else(|| SessionError::refused("the time now cannot be read".to_string()))?;
    crate::setup::ensure_data_dir(data_dir)?;
    let cfg = sessions_config(data_dir)?;
    let mut out = Past {
        left_out: Client::ALL
            .into_iter()
            .filter(|c| cfg.left_out(*c))
            .map(Client::label)
            .collect(),
        ..Past::default()
    };
    if !cfg.learned && !cfg.roots.is_empty() {
        out.configured = true;
        return Ok(out);
    }
    if let Some(why) = cfg
        .learned_problem
        .as_ref()
        .or(cfg.clients_problem.as_ref())
    {
        return Err(SessionError::refused(format!("{why}; nothing was changed")));
    }
    let lock = JournalLock::acquire(data_dir)?;
    let state = outside.state.as_deref();
    let agreed = agreed_since(state, data_dir).map_err(SessionError::refused)?;
    let wider = agreed.as_deref().is_none_or(|a| before(&since, a));
    out.kept = agreed.is_some();
    if let Some(state) = state.filter(|_| wider) {
        let kept = place(state, data_dir, AGREED).and_then(|at| {
            let data = at.real.clone();
            let since = since.clone();
            store(&at, &Agreed { data, since })
        });
        out.kept = kept.is_ok();
        out.warnings.extend(kept.err().map(|e| e.to_string()));
    }
    // Never forward: what was agreed to before still stands.
    let since = agreed.filter(|_| !wider).unwrap_or(since);
    out.since.clone_from(&since);
    // The folders first: a registration folded in below is stamped by them.
    let known = found_clients(data_dir).map_err(SessionError::refused)?;
    let mut present = outside.homes.present();
    present.retain(|(c, _)| !cfg.left_out(*c));
    let (mut clients, _) =
        next_clients(&known, &present, &read_queue(data_dir)?.entries, None, now);
    for c in &mut clients {
        if !cfg.left_out(c.client) && before(&since, &c.found) {
            c.found.clone_from(&since);
            out.roots += 1;
        }
    }
    let learned = !cfg.roots.is_empty() && !cfg.left_out(Client::ClaudeCode);
    out.no_folder = !learned && !clients.iter().any(|c| !cfg.left_out(c.client));
    if clients != known {
        crate::client::store_clients(&lock, &clients)?;
    }
    if !cfg.left_out(Client::ClaudeCode) {
        out.roots += crate::setup::move_roots_back(&lock, |t| before(&since, t), &since)?;
    }
    let mut l = load_locked(&lock)?;
    for e in &mut l.queue.entries {
        if closed(Ok(&cfg), &e.transcript).is_some() {
            continue;
        }
        if move_back(e, &since) {
            out.chats += 1;
        } else if e.noted.is_some()
            && matches!(&e.read_from, Some(ReadFrom::Since(t)) if before(&since, t))
        {
            out.noted += 1;
        }
    }
    if out.chats > 0 {
        out.warnings.extend(store_locked(&lock, &l)?);
    }
    if (wider && out.kept) || out.chats + out.roots > 0 {
        let entry = JournalEntry::new("session_past", "ok")
            .path(QUEUE_FILE, "")
            .detail(format!(
                "chats read from {since} on, {days} days back: {} folders and clients, {} registered chats",
                out.roots, out.chats
            ));
        out.warnings.extend(lock.note(&entry));
    }
    Ok(out)
}

/// How many chats wait to be read, per client with any chat registered.
pub fn chats_waiting(data_dir: &Path) -> Result<Vec<(Client, usize)>, SessionError> {
    let view = queue_view(data_dir)?;
    Ok(Client::ALL
        .into_iter()
        .filter_map(|c| {
            let mut own = view
                .entries
                .iter()
                .filter(|e| Client::of(&e.transcript) == c)
                .peekable();
            own.peek()?;
            Some((
                c,
                own.filter(|e| e.state.is_unread() && !not_started(e))
                    .count(),
            ))
        })
        .collect())
}
