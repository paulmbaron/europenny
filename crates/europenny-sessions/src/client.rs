//! The clients whose chats are read, and all that differs between them: where
//! a client keeps its transcripts, how one of its files is recognised, and
//! which reader takes its lines. Everything after the reader (queue,
//! archive, digest, note, search) is one path that never asks for the
//! client.
//!
//! A client that runs europenny's hooks tells its transcripts folder itself
//! ([`crate::setup`]). One without hooks is found: a sweep given the
//! client's own folder ([`ClientHomes`]) remembers it with the time in
//! `_europenny/sessions/clients.json`, and from then on its chats are read
//! under the same boundary as those below a learned root. Client folders
//! are only ever read.
//!
//! A further client is a variant of [`Client`] with an arm in each method
//! here, an entry in [`ClientHomes::from_env`] and a line reader beside
//! `transcript/codex.rs`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::SessionError;
use crate::names::{root_problem, session_id_problem};
use crate::queue::{
    QueueEntry, SESSIONS_DIR, SessionsConfig, Stat, below_root, read_own_file, stat_at, stat_of,
};

/// A client whose transcripts europenny reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Client {
    ClaudeCode,
    Codex,
}

/// How deep below `sessions` Codex keeps a day's files: year, month, day.
const CODEX_DEPTH: usize = 3;

impl Client {
    pub const ALL: [Client; 2] = [Client::ClaudeCode, Client::Codex];

    /// The name in files, JSON and `[sessions] leave_out`.
    pub fn as_str(self) -> &'static str {
        match self {
            Client::ClaudeCode => "claude-code",
            Client::Codex => "codex",
        }
    }

    /// The name a person knows.
    pub fn label(self) -> &'static str {
        match self {
            Client::ClaudeCode => "Claude Code",
            Client::Codex => "Codex",
        }
    }

    /// The client named `name` ([`Client::as_str`]).
    pub fn named(name: &str) -> Option<Client> {
        Client::ALL.into_iter().find(|c| c.as_str() == name)
    }

    /// True when the client runs europenny's hooks.
    pub fn has_hooks(self) -> bool {
        self == Client::ClaudeCode
    }

    /// The most own characters of a message whose quote stands without the
    /// person's yes. Codex marks no paste at all, so it is lower there.
    pub fn plain_chars(self) -> usize {
        match self {
            Client::ClaudeCode => 2_000,
            Client::Codex => 1_000,
        }
    }

    /// What stands in a line of its transcript when the person typed
    /// something or took it back, as the client writes it; empty for a
    /// client whose hooks say when to look.
    pub(crate) fn typed_marks(self) -> &'static [&'static str] {
        match self {
            Client::ClaudeCode => &[],
            Client::Codex => &[
                r#""type":"UserMessage""#,
                r#""type":"user_message""#,
                r#""type":"thread_rolled_back""#,
            ],
        }
    }

    /// The client that wrote the transcript at `path`, by its file name
    /// alone; Claude Code when no other client's name fits. A pure decision
    /// on the string, so every read of the file, from the start or from the
    /// middle, takes the same reader.
    pub fn of(path: &str) -> Client {
        if codex_session(file_name(path)).is_some() {
            Client::Codex
        } else {
            Client::ClaudeCode
        }
    }

    /// The folders below the client's own folder `home` that hold its
    /// transcripts. Empty for a client whose hooks name them.
    pub(crate) fn roots_below(self, home: &str) -> Vec<String> {
        match self {
            Client::ClaudeCode => Vec::new(),
            Client::Codex => ["sessions", "archived_sessions"]
                .iter()
                .map(|d| Path::new(home).join(d).to_string_lossy().into_owned())
                .collect(),
        }
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// True for the text form of a UUID in lowercase.
pub(crate) fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
}

/// The thread of a session id: what stands before the `_` of a chat that
/// was set back ([`codex_session`]), else the id itself. A pure decision.
pub(crate) fn thread_of(id: &str) -> &str {
    match id.split_once('_') {
        Some((thread, rollout)) if is_uuid(thread) && is_uuid(rollout) => thread,
        _ => id,
    }
}

/// The session id in the name of a Codex transcript,
/// `rollout-<YYYY-MM-DDThh-mm-ss>-<thread>.jsonl`, or `<thread>_<rollout>`
/// for a thread that was set back and goes on in a new file: each file is a
/// session of its own. With `.zst` behind it when the client packed it
/// ([`crate::packed`]): the same session. `None` for any other name. A pure
/// decision.
pub fn codex_session(name: &str) -> Option<String> {
    let id = name
        .strip_suffix(".zst")
        .unwrap_or(name)
        .strip_prefix("rollout-")?
        .strip_suffix(".jsonl")?
        .split_at_checked(20)
        .filter(|(t, _)| {
            t.bytes().enumerate().all(|(i, b)| match i {
                4 | 7 | 13 | 16 | 19 => b == b'-',
                10 => b == b'T',
                _ => b.is_ascii_digit(),
            })
        })?
        .1;
    let ok = match id.split_once('_') {
        Some((thread, rollout)) => is_uuid(thread) && is_uuid(rollout),
        None => is_uuid(id),
    };
    ok.then(|| id.to_string())
}

/// What listing a root found.
#[derive(Debug, Default)]
pub(crate) struct Listing {
    pub files: Vec<(String, PathBuf, Stat)>,
    /// Files whose name is not a session id.
    pub skipped_names: usize,
    /// Folders below the root that could not be listed.
    pub not_listed: usize,
}

/// The transcripts below `root`, each client's where it keeps them: for
/// Claude Code `<root>/<project>/<session>.jsonl`, for Codex the root itself
/// (`archived_sessions`) and `<root>/YYYY/MM/DD` (`sessions`). Links are not
/// followed; names and stats only (of a packed file its head, for the size).
/// Those of a client `cfg` leaves out are passed over by their names. `None`
/// when the root cannot be listed.
pub(crate) fn list_transcripts(root: &Path, cfg: &SessionsConfig) -> Option<Listing> {
    list_with(root, cfg, stat_at)
}

/// [`list_transcripts`] that opens no file at all: the size of a packed one
/// is its own.
pub(crate) fn list_by_name(root: &Path, cfg: &SessionsConfig) -> Option<Listing> {
    list_with(root, cfg, |_, m| stat_of(m))
}

fn list_with(
    root: &Path,
    cfg: &SessionsConfig,
    stat: impl Fn(&Path, &std::fs::Metadata) -> Stat,
) -> Option<Listing> {
    let mut out = Listing::default();
    let mut dirs = vec![(root.to_path_buf(), 0usize, true)];
    std::fs::read_dir(root).ok()?;
    while let Some((dir, depth, dated)) = dirs.pop() {
        let Ok(list) = std::fs::read_dir(&dir) else {
            out.not_listed += 1;
            continue;
        };
        for e in list.filter_map(Result::ok) {
            let path = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(m) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if m.file_type().is_symlink() {
                continue;
            }
            if m.is_dir() {
                let digits = dated && name.bytes().all(|b| b.is_ascii_digit());
                if depth == 0 || (digits && depth < CODEX_DEPTH) {
                    dirs.push((path, depth + 1, digits));
                }
                continue;
            }
            if !m.is_file() || cfg.left_out(Client::of(&name)) {
                continue;
            }
            if let Some(id) = codex_session(&name) {
                if depth == 0 || dated {
                    out.files.push((id, path.clone(), stat(&path, &m)));
                }
            } else if depth == 1
                && path
                    .extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("jsonl"))
            {
                let stem = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if session_id_problem(&stem).is_some() {
                    out.skipped_names += 1;
                } else {
                    out.files.push((stem, path, stat_of(&m)));
                }
            }
        }
    }
    // While the client packs or unpacks a file both are there: the plain one
    // counts, as for the client.
    let plain: std::collections::HashSet<PathBuf> =
        out.files.iter().map(|(_, p, _)| p.clone()).collect();
    out.files.retain(|(_, p, _)| {
        !crate::packed::is_packed(p)
            || !plain.contains(Path::new(&crate::packed::other_name(&p.to_string_lossy())))
    });
    Some(out)
}

/// The own folders of the clients without hooks, as the caller knows them.
/// The library never looks them up: only the program does
/// ([`ClientHomes::from_env`]), and a test names a folder it made.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClientHomes(Vec<(Client, PathBuf)>);

impl ClientHomes {
    /// No client folder: only roots already known are read.
    pub fn none() -> ClientHomes {
        ClientHomes::default()
    }

    /// Add a client's own folder.
    pub fn with(mut self, client: Client, home: impl Into<PathBuf>) -> ClientHomes {
        self.0.push((client, home.into()));
        self
    }

    /// The own folder of `client`, if it was given.
    pub fn home(&self, client: Client) -> Option<&Path> {
        self.0
            .iter()
            .find(|(c, _)| *c == client)
            .map(|(_, h)| h.as_path())
    }

    /// The folders by the environment (`var` reads a variable): for Codex
    /// `CODEX_HOME`, else `.codex` in the person's home folder. Asks no
    /// disk.
    pub fn from_env(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> ClientHomes {
        let set = |k: &str| var(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        let home = if cfg!(windows) {
            set("USERPROFILE")
        } else {
            set("HOME")
        };
        match set("CODEX_HOME").or_else(|| home.map(|h| h.join(".codex"))) {
            Some(h) => ClientHomes::none().with(Client::Codex, h),
            None => ClientHomes::none(),
        }
    }

    /// The clients that keep transcripts here now, with the folder as text.
    pub fn present(&self) -> Vec<(Client, String)> {
        self.0
            .iter()
            .map(|(c, h)| (*c, h.to_string_lossy().into_owned()))
            .filter(|(c, h)| {
                root_problem(h).is_none()
                    && c.roots_below(h).iter().any(|r| {
                        std::fs::symlink_metadata(r)
                            .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
                    })
            })
            .collect()
    }
}

/// The record of the clients found, relative to the data folder.
pub const CLIENTS_FILE: &str = "_europenny/sessions/clients.json";
const CLIENTS_NAME: &str = "clients.json";
/// Client folders remembered at most.
const MAX_CLIENTS: usize = 16;

/// A client found without a hook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FoundClient {
    pub client: Client,
    /// Its own folder.
    pub home: String,
    /// When a sweep first saw it: what was typed before is not read.
    pub found: String,
}

impl FoundClient {
    /// Its transcript folders.
    pub fn roots(&self) -> Vec<String> {
        self.client.roots_below(&self.home)
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientsFile {
    clients: Vec<FoundClient>,
}

/// The clients in `bytes`, or why they are not such a list. A pure decision.
pub fn parse_clients(text: &str) -> Result<Vec<FoundClient>, String> {
    let f: ClientsFile = serde_json::from_str(text).map_err(|e| match e.to_string() {
        why if europenny_facts::is_newer_data(&why) => {
            europenny_facts::newer_version(CLIENTS_FILE, &why)
        }
        _ => format!(
            "{CLIENTS_FILE} is damaged; remove it, and the next sweep finds the clients again"
        ),
    })?;
    if f.clients
        .iter()
        .any(|c| root_problem(&c.home).is_some() || crate::transcript::utc(&c.found).is_none())
    {
        return Err(format!(
            "{CLIENTS_FILE} names a folder or a time that cannot be used; remove it, and the next sweep finds the clients again"
        ));
    }
    Ok(f.clients)
}

/// The clients found so far; why the record cannot be used, if it cannot:
/// then none of their chats is read.
pub fn found_clients(data_dir: &Path) -> Result<Vec<FoundClient>, String> {
    match read_own_file(&data_dir.join(CLIENTS_FILE)) {
        Ok(None) => Ok(Vec::new()),
        Ok(Some(t)) => parse_clients(&t),
        Err(e) => Err(e.to_string()),
    }
}

/// `known` with the clients present now added, each found `now`; one whose
/// chats are in the queue already keeps the earliest time stamped on them
/// (the record was lost), and none is found later than `agreed`, from when on
/// the person wants their chats read. How many are new. A pure decision.
pub fn next_clients(
    known: &[FoundClient],
    present: &[(Client, String)],
    entries: &[QueueEntry],
    agreed: Option<&str>,
    now: &str,
) -> (Vec<FoundClient>, usize) {
    let mut out = known.to_vec();
    for (client, home) in present {
        let have = out
            .iter()
            .any(|k| k.client == *client && crate::setup::same_root(&k.home, home));
        if have || out.len() >= MAX_CLIENTS {
            continue;
        }
        let mut f = FoundClient {
            client: *client,
            home: home.clone(),
            found: now.to_string(),
        };
        let roots = f.roots();
        if let Some(t) = entries
            .iter()
            .filter(|e| below_root(&e.transcript, &roots))
            .filter_map(|e| e.read_from.as_ref()?.since())
            .chain(agreed.filter(|a| crate::onboarding::before(a, now)))
            .filter_map(crate::transcript::utc)
            .min()
        {
            f.found = t;
        }
        out.push(f);
    }
    let new = out.len() - known.len();
    (out, new)
}

/// Write the record under the held lock.
pub(crate) fn store_clients(
    lock: &europenny_intake::JournalLock,
    clients: &[FoundClient],
) -> Result<(), SessionError> {
    let bytes = serde_json::to_vec_pretty(&ClientsFile {
        clients: clients.to_vec(),
    })
    .map_err(|e| SessionError::refused(e.to_string()))?;
    lock.replace_tool_file(&[SESSIONS_DIR], CLIENTS_NAME, &bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "0199a1b2-0000-7000-8000-00000000000a";
    const B: &str = "0199a1b2-0000-7000-8000-00000000000b";

    fn abs(p: &str) -> String {
        if cfg!(windows) {
            format!("C:/none/{p}")
        } else {
            format!("/none/{p}")
        }
    }

    #[test]
    fn a_transcript_is_told_by_its_name() {
        let n = format!("rollout-2026-12-20T09-00-00-{A}.jsonl");
        assert_eq!(codex_session(&n).as_deref(), Some(A));
        let set_back = format!("rollout-2026-12-20T09-00-00-{A}_{B}.jsonl");
        assert_eq!(codex_session(&set_back), Some(format!("{A}_{B}")));
        assert_eq!(Client::of(&abs(&format!("x/{n}"))), Client::Codex);
        assert_eq!(Client::of(&format!("C:\\x\\{n}")), Client::Codex);
        for other in [
            format!("{A}.jsonl"),
            format!("rollout-{A}.jsonl"),
            format!("rollout-2026-12-20T09-00-00-{A}.zst"),
            format!("rollout-2026-12-20T09-00-00-{A}_x.jsonl"),
            "rollout-2026-12-20T09-00-0\u{e4}.jsonl".into(),
            "rollout-.jsonl".into(),
        ] {
            assert!(codex_session(&other).is_none(), "{other}");
            assert_eq!(Client::of(&other), Client::ClaudeCode);
        }
        for c in Client::ALL {
            assert_eq!(
                serde_json::to_string(&c).unwrap(),
                format!("\"{}\"", c.as_str())
            );
            assert!(!c.label().is_empty());
        }
    }

    #[test]
    fn homes_come_from_the_variables_given() {
        let home_var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let env = |set: &'static [(&'static str, &'static str)]| {
            ClientHomes::from_env(move |k| {
                set.iter().find(|(n, _)| *n == k).map(|(_, v)| (*v).into())
            })
        };
        assert_eq!(env(&[]), ClientHomes::none());
        assert_eq!(
            env(&[
                ("CODEX_HOME", "/none/c"),
                ("HOME", "/none/h"),
                ("USERPROFILE", "/none/h")
            ]),
            ClientHomes::none().with(Client::Codex, "/none/c")
        );
        let h = ClientHomes::from_env(|k| (k == home_var).then(|| "/none/h".into()));
        assert_eq!(
            h,
            ClientHomes::none().with(Client::Codex, Path::new("/none/h").join(".codex"))
        );
        assert!(h.present().is_empty());
    }

    #[test]
    fn each_client_is_listed_where_it_keeps_its_files() {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        let put = |p: String| {
            let p = r.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "x").unwrap();
        };
        let n = |id: &str| format!("rollout-2026-12-20T09-00-00-{id}.jsonl");
        put(format!("sessions/2026/12/20/{}", n(A)));
        put(format!("sessions/2026/12/19/{}.zst", n(B)));
        put("sessions/2026/12/20/other.jsonl".into());
        put(format!("archived_sessions/{}", n(B)));
        put("projects/p/s-1.jsonl".into());
        put("projects/p/deep/s-2.jsonl".into());
        put("projects/p/Not An Id.jsonl".into());
        let ids = |d: &str| {
            let l = list_transcripts(&r.join(d), &SessionsConfig::default()).unwrap();
            let mut f: Vec<String> = l.files.iter().map(|f| f.0.clone()).collect();
            f.sort();
            (f, l.skipped_names)
        };
        assert_eq!(ids("sessions"), (vec![A.to_string(), B.to_string()], 0));
        assert_eq!(ids("archived_sessions"), (vec![B.to_string()], 0));
        assert_eq!(ids("projects"), (vec!["s-1".to_string()], 1));
        assert!(list_transcripts(&r.join("none"), &SessionsConfig::default()).is_none());
        let homes = ClientHomes::none().with(Client::Codex, r);
        assert_eq!(homes.present().len(), 1);
    }

    #[test]
    fn a_client_is_remembered_from_when_it_was_found() {
        let home = abs("codex");
        let present = [(Client::Codex, home.clone())];
        let (l, new) = next_clients(&[], &present, &[], None, "2026-12-20T09:00:00.000Z");
        assert_eq!((l.len(), new), (1, 1));
        assert_eq!(l[0].roots().len(), 2);
        let (again, new) = next_clients(&l, &present, &[], None, "2026-12-21T09:00:00.000Z");
        assert_eq!((again.as_slice(), new), (l.as_slice(), 0));
        // The record was lost: the time stamped on its chats stands.
        let mut entries = Vec::new();
        let t = format!(
            "{}/2026/12/20/rollout-2026-12-20T09-00-00-{A}.jsonl",
            l[0].roots()[0]
        );
        crate::queue::register(
            &mut entries,
            A,
            &t,
            None,
            None,
            "2026-12-20T10:00:00Z",
            "sweep",
        );
        entries[0].read_from = Some(crate::queue::ReadFrom::Since(l[0].found.clone()));
        let (back, _) = next_clients(&[], &present, &entries, None, "2026-12-22T09:00:00.000Z");
        assert_eq!(back, l);
        assert_eq!(Client::named("codex"), Some(Client::Codex));
        assert_eq!(Client::named("Codex"), None);
        assert!(Client::ClaudeCode.has_hooks() && !Client::Codex.has_hooks());
        assert!(Client::Codex.plain_chars() < Client::ClaudeCode.plain_chars());
    }

    #[test]
    fn a_record_that_cannot_be_used_names_the_fix() {
        let good = format!(
            r#"{{"clients":[{{"client":"codex","home":"{}","found":"2026-12-20T09:00:00.000Z"}}]}}"#,
            abs("c")
        );
        assert_eq!(parse_clients(&good).unwrap().len(), 1);
        assert!(parse_clients("nope").unwrap_err().contains("remove it"));
        assert!(
            parse_clients(&good.replace("2026-12-20T09:00:00.000Z", "then"))
                .unwrap_err()
                .contains("remove it")
        );
        for newer in [
            good.replace("\"codex\"", "\"another\""),
            good.replace("\"clients\"", "\"more\":1,\"clients\""),
        ] {
            let e = parse_clients(&newer).unwrap_err();
            assert!(e.contains(europenny_facts::NEWER_VERSION), "{e}");
        }
        let tmp = tempfile::tempdir().unwrap();
        assert!(found_clients(tmp.path()).unwrap().is_empty());
    }
}
