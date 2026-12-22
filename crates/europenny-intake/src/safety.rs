//! Names and paths that a session sends must never lead outside the data
//! folder. Names are checked as text first (no separators, no `..`, no drive
//! letters, no reserved Windows names); paths are then resolved with
//! `canonicalize`, which follows symlinks and junctions, and must still lie
//! inside the expected folder. Links themselves are refused as originals and
//! as folders the intake writes into.

use std::path::{Component, Path, PathBuf};

use crate::config::Folders;
use crate::drop::identity;
use crate::write::checkpoint;

/// Longest sheet id.
pub const MAX_ID_CHARS: usize = 120;
/// Longest vault name.
pub const MAX_VAULT_CHARS: usize = 64;

/// Device names Windows reserves in every folder, with or without extension.
fn reserved_windows_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|p| {
        stem.strip_prefix(p).is_some_and(|n| {
            matches!(
                n,
                "1" | "2"
                    | "3"
                    | "4"
                    | "5"
                    | "6"
                    | "7"
                    | "8"
                    | "9"
                    | "\u{b9}"
                    | "\u{b2}"
                    | "\u{b3}"
            )
        })
    })
}

/// Problems shared by ids and vault names: empty, separators, drive or stream
/// colons, wildcard characters, control characters, `.`/`..`, a trailing dot
/// or space (Windows drops them), reserved device names.
fn plain_name_problem(what: &str, name: &str, max: usize) -> Option<String> {
    if name.is_empty() {
        return Some(format!("{what} is empty"));
    }
    if name.chars().count() > max {
        return Some(format!("{what} is longer than {max} characters"));
    }
    if name.contains(['/', '\\']) {
        return Some(format!(
            "{what} `{name}` contains a path separator; give a plain name"
        ));
    }
    if name.contains([':', '<', '>', '"', '|', '?', '*']) || name.chars().any(char::is_control) {
        return Some(format!(
            "{what} `{name}` contains a character not allowed in file names"
        ));
    }
    if name == "." || name == ".." {
        return Some(format!("{what} must not be `.` or `..`"));
    }
    if name.ends_with(['.', ' ']) || name.starts_with(' ') {
        return Some(format!(
            "{what} `{name}` must not start with a space or end with a dot or space"
        ));
    }
    if reserved_windows_name(name) {
        return Some(format!("{what} `{name}` is a reserved name on Windows"));
    }
    None
}

/// A sheet id usable as a file name: lowercase letters, digits, `-`, `_` and
/// `.`, not starting with `.`, `_` or `-` (the loader skips files starting
/// with `_` or `.`), at most [`MAX_ID_CHARS`] characters.
pub fn check_id(id: &str) -> Result<(), String> {
    if let Some(p) = plain_name_problem("the id", id, MAX_ID_CHARS) {
        return Err(p);
    }
    if !europenny_facts::valid_key(id) {
        return Err(format!(
            "the id `{id}` may use lowercase letters, digits, `-`, `_` and `.` only (YYYY-MM-DD-<counterparty>-<what>)"
        ));
    }
    if id.starts_with(['.', '_', '-']) || id.contains("..") {
        return Err(format!(
            "the id `{id}` must not start with `.`, `_` or `-` or contain `..`"
        ));
    }
    Ok(())
}

/// A vault name: one plain folder name directly in the data folder, not
/// hidden (the loader skips names starting with `_` or `.`), not the inbox.
pub fn check_vault(vault: &str, inbox_dir: &str) -> Result<(), String> {
    if let Some(p) = plain_name_problem("the vault", vault, MAX_VAULT_CHARS) {
        return Err(p);
    }
    if vault.starts_with(['.', '_']) {
        return Err(format!(
            "the vault `{vault}` starts with `.` or `_`; such folders are not read"
        ));
    }
    if vault.eq_ignore_ascii_case(inbox_dir) {
        return Err(format!("the vault must not be the inbox `{inbox_dir}`"));
    }
    if vault.starts_with('$')
        || ["system volume information", "desktop.ini", "thumbs.db"]
            .iter()
            .any(|n| vault.eq_ignore_ascii_case(n))
    {
        return Err(format!(
            "the vault `{vault}` is a name Windows uses for its own files; choose another name"
        ));
    }
    Ok(())
}

/// The spelling a folder has on disk when it differs from `name` only in
/// case: `Some("Vertraege")` for `vertraege`. `None` when there is no such
/// folder or the spelling is the same.
pub fn spelling_on_disk(parent: &Path, name: &str) -> Option<String> {
    let want = name.to_lowercase();
    std::fs::read_dir(parent)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .find(|n| n != name && n.to_lowercase() == want)
}

/// A folder name from the configuration (sheets folder, inbox) must be plain too.
pub fn check_folder_setting(what: &str, name: &str) -> Result<(), String> {
    match plain_name_problem(what, name, MAX_VAULT_CHARS) {
        Some(p) => Err(p),
        None => Ok(()),
    }
}

/// True when `path` is a symlink or a junction (any reparse point Rust reports
/// as a link). Missing paths are not links.
pub fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

/// Make `dest`'s folder ready to receive a file moved back into the inbox:
/// every folder from the inbox down must be a real folder (missing ones are
/// created, one by one, never through a link or junction), and the
/// canonical folder must lie inside the canonical inbox. Nothing is moved
/// through a link that a person or a program put in place meanwhile.
pub(crate) fn ensure_inbox_parent(inbox: &Path, dest: &Path) -> Result<(), String> {
    if is_link(inbox) || !inbox.is_dir() {
        return Err(format!(
            "the inbox {} is a link or not a folder",
            shown(inbox)
        ));
    }
    let inbox_canon = std::fs::canonicalize(inbox).map_err(|e| format!("{}: {e}", shown(inbox)))?;
    let parent = dest
        .parent()
        .ok_or_else(|| format!("{} has no folder", shown(dest)))?;
    let below = parent
        .strip_prefix(inbox)
        .map_err(|_| format!("{} lies outside the inbox", shown(dest)))?;
    let mut cur = inbox.to_path_buf();
    for c in below.components() {
        let std::path::Component::Normal(name) = c else {
            return Err(format!("{} is not a plain path in the inbox", shown(dest)));
        };
        cur.push(name);
        match std::fs::symlink_metadata(&cur) {
            Ok(m) if m.is_dir() && !is_link(&cur) => {}
            Ok(_) => {
                return Err(format!(
                    "{} is a link or a file; nothing is moved there",
                    shown(&cur)
                ));
            }
            Err(_) => std::fs::create_dir(&cur).map_err(|e| format!("{}: {e}", shown(&cur)))?,
        }
    }
    let c = std::fs::canonicalize(parent).map_err(|e| format!("{}: {e}", shown(parent)))?;
    if c.starts_with(&inbox_canon) {
        Ok(())
    } else {
        Err(format!("{} lies outside the inbox", shown(parent)))
    }
}

/// The canonical form of `path`, which must exist and lie inside `root`
/// (itself canonical).
pub fn canonical_inside(root: &Path, path: &Path) -> Result<PathBuf, String> {
    let c = std::fs::canonicalize(path).map_err(|e| format!("{}: {e}", shown(path)))?;
    if c.starts_with(root) {
        Ok(c)
    } else {
        Err(format!("{} lies outside the data folder", shown(path)))
    }
}

/// The suffix of every temporary file europenny writes; the loaders treat a
/// hidden name with it as a leftover of an interrupted write.
pub(crate) const TMP_SUFFIX: &str = ".europenny-tmp";

/// How many temporary names a write tries (opens) before it gives up.
const TMP_ATTEMPTS: u32 = 16;

/// The number of names (hard links) of an open file; `None` when it cannot
/// be read.
pub(crate) fn link_count(f: &std::fs::File) -> Option<u64> {
    #[cfg(windows)]
    {
        winapi_util::file::information(f)
            .ok()
            .map(|i| i.number_of_links())
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        f.metadata().ok().map(|m| m.nlink())
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = f;
        None
    }
}

/// Kept in step with `write_refusal` in europenny-bank's `store.rs`: the
/// bank crate cannot depend on this crate (this crate depends on bank), so
/// the decision exists twice.
/// Why an opened file may not be written through: a link, not a regular
/// file, or a file with more than one name (a hard link, whose other name
/// may be a paper). A pure decision on what the handle says.
pub(crate) fn write_through_problem(
    is_link: bool,
    is_file: bool,
    links: Option<u64>,
) -> Option<String> {
    if is_link {
        Some("is a link".into())
    } else if !is_file {
        Some("is not a regular file".into())
    } else {
        match links {
            Some(1) => None,
            Some(n) => Some(format!(
                "has {n} names (hard links); europenny does not write through a file with another name"
            )),
            None => Some("its number of names cannot be read, so it is not written through".into()),
        }
    }
}

/// Open an existing plain file with `opts` (append, read) without following
/// a link, and refuse unless the opened handle is a regular file with one
/// name. On Windows the link itself is opened (`FILE_FLAG_OPEN_REPARSE_POINT`);
/// elsewhere the opened file must be the one the name showed before.
pub(crate) fn open_plain_file(
    path: &Path,
    opts: &mut std::fs::OpenOptions,
) -> std::io::Result<std::fs::File> {
    let before = std::fs::symlink_metadata(path)?;
    if let Some(why) =
        write_through_problem(before.file_type().is_symlink(), before.is_file(), Some(1))
    {
        return Err(std::io::Error::other(why));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(0x0020_0000);
    }
    let f = opts.open(path)?;
    let m = f.metadata()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (m.dev(), m.ino()) != (before.dev(), before.ino()) {
            return Err(std::io::Error::other("changed while it was opened"));
        }
    }
    if let Some(why) =
        write_through_problem(m.file_type().is_symlink(), m.is_file(), link_count(&f))
    {
        return Err(std::io::Error::other(why));
    }
    Ok(f)
}

/// A temporary name beside `target` that no earlier write used: hidden,
/// with the process id and a counter, ending with [`TMP_SUFFIX`].
fn fresh_tmp(target: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    target.with_file_name(format!(".{name}.{}-{n}{TMP_SUFFIX}", std::process::id()))
}

/// Give `target` the content `bytes` without ever opening an existing file
/// for writing: the bytes go into a new file created exclusively beside it
/// (`create_new` fails on any name that exists, a link included, so nothing
/// is written through one), which is synced and then renamed over `target`.
/// The rename replaces the directory entry `target`, never the content of
/// the file it named: when that name was a hard link or a link to a paper,
/// the paper keeps its content. `before_rename` runs between the write and
/// the rename (fault injection in tests). On failure the temporary file this
/// call created is removed, and nothing else.
pub(crate) fn replace_with_new_file(
    target: &Path,
    bytes: &[u8],
    before_rename: impl FnOnce() -> std::io::Result<()>,
) -> std::io::Result<()> {
    use std::io::Write as _;
    // A leftover with the same name (an earlier run of a process with this
    // id) is never reused or replaced: the next name is tried, a bounded
    // number of times.
    let mut attempt = 1;
    let (tmp, mut f) = loop {
        let tmp = fresh_tmp(target);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Ok(f) => break (tmp, f),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && attempt < TMP_ATTEMPTS => {
                attempt += 1;
            }
            Err(e) => return Err(e),
        }
    };
    let r = (|| {
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        before_rename()?;
        std::fs::rename(&tmp, target)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

/// The folder `<data>/_europenny`, made when missing, after checking that it
/// is a plain folder and not a link or junction: the tool's small state
/// files (run log, holder, marker, settings) are never written through one.
/// Refused before the data folder has its names ([`Folders::known`]).
pub(crate) fn tool_dir(data_dir: &Path) -> std::io::Result<PathBuf> {
    Folders::known(data_dir).map_err(std::io::Error::other)?;
    make_tool_dir(data_dir)
}

/// [`tool_dir`] for set-up itself, which gives the names.
pub(crate) fn make_tool_dir(data_dir: &Path) -> std::io::Result<PathBuf> {
    let dir = data_dir.join("_europenny");
    match std::fs::symlink_metadata(&dir) {
        Ok(m) if m.is_dir() && !m.file_type().is_symlink() => Ok(dir),
        Ok(_) => Err(std::io::Error::other(format!(
            "{} is a link, a junction or a file; europenny writes its own files only into a plain folder",
            shown(&dir)
        ))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            match std::fs::create_dir(&dir) {
                // Made meanwhile by another start: looked at again.
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => make_tool_dir(data_dir),
                r => r.map(|()| dir),
            }
        }
        Err(e) => Err(e),
    }
}

/// The folder `<data>/_europenny/<segs...>`, made folder by folder when
/// missing. Every folder on the way must be a plain folder (not a link, a
/// junction or a file), each segment a plain name, and the canonical result
/// must lie inside the canonical `_europenny`: nothing the tool writes there
/// lands anywhere else. Takes no lock; creating a folder that a concurrent
/// call created first is fine.
pub fn tool_subdir(data_dir: &Path, segs: &[&str]) -> Result<PathBuf, String> {
    let base = tool_dir(data_dir).map_err(|e| e.to_string())?;
    let mut cur = base.clone();
    for seg in segs {
        if let Some(p) = plain_name_problem("a folder of europenny", seg, MAX_VAULT_CHARS) {
            return Err(p);
        }
        cur.push(seg);
        match std::fs::symlink_metadata(&cur) {
            Ok(m) if m.is_dir() && !m.file_type().is_symlink() => {}
            Ok(_) => {
                return Err(format!(
                    "{} is a link, a junction or a file; europenny writes its own files only into a plain folder",
                    shown(&cur)
                ));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                match std::fs::create_dir(&cur) {
                    Ok(()) => {}
                    // Made meanwhile by a concurrent call: checked below.
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                        if is_link(&cur) || !cur.is_dir() {
                            return Err(format!("{} is a link, a junction or a file", shown(&cur)));
                        }
                    }
                    Err(e) => return Err(format!("{}: {e}", shown(&cur))),
                }
            }
            Err(e) => return Err(format!("{}: {e}", shown(&cur))),
        }
    }
    let canon_base = std::fs::canonicalize(&base).map_err(|e| format!("{}: {e}", shown(&base)))?;
    canonical_inside(&canon_base, &cur).map_err(|_| {
        format!(
            "{} does not lie inside {}; nothing is written there",
            shown(&cur),
            shown(&base)
        )
    })?;
    Ok(cur)
}

/// Why `name` is no plain Windows file name: the rules of ids and vault
/// names, at the length a file system allows.
pub(crate) fn file_name_rules(name: &str) -> Option<String> {
    plain_name_problem("the name", name, 255)
}

/// Why `name` is not a plain file name for a file of europenny's own: the
/// rules of ids and vault names, at most [`MAX_ID_CHARS`] characters.
pub(crate) fn file_name_problem(name: &str) -> Option<String> {
    plain_name_problem("a file of europenny", name, MAX_ID_CHARS)
}

/// Give the file `name` in `dir` (a folder [`tool_subdir`] returned) the
/// content `bytes`, as a new file renamed over the old name; never written
/// through an existing file, a link or a hard link.
pub(crate) fn replace_tool_file(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    if let Some(p) = file_name_problem(name) {
        return Err(p);
    }
    let path = dir.join(name);
    if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
        return Err(format!("{} is a folder", shown(&path)));
    }
    replace_with_new_file(&path, bytes, || Ok(())).map_err(|e| format!("{}: {e}", shown(&path)))?;
    Ok(path)
}

/// A path for messages: forward slashes.
pub fn shown(p: &Path) -> String {
    let s = p.display().to_string();
    // A canonical Windows path is shown as typed: `\\?\C:\x` as `C:/x`,
    // `\\?\UNC\server\x` as `//server/x`.
    let s = match s.strip_prefix(r"\\?\") {
        Some(rest) if rest.len() > 4 && rest[..4].eq_ignore_ascii_case("UNC\\") => {
            format!(r"\\{}", &rest[4..])
        }
        Some(rest) => rest.to_string(),
        None => s,
    };
    s.replace('\\', "/")
}

/// Split a path the session gave into plain segments, refusing anything
/// that could leave the folder it is relative to: absolute paths, drive
/// letters, UNC and device prefixes, `..`, `.`, colons (alternate data
/// streams), empty segments. Both `/` and `\` separate.
pub fn plain_segments(given: &str) -> Result<Vec<String>, String> {
    let g = given.trim();
    if g.is_empty() {
        return Err("an empty path".to_string());
    }
    if g.starts_with(['/', '\\']) || g.contains(':') {
        return Err(format!(
            "`{g}` is absolute or names a drive; give the path inside the inbox as listed"
        ));
    }
    if Path::new(g)
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(format!("`{g}` contains `..`, `.` or a prefix"));
    }
    let segs: Vec<String> = g.split(['/', '\\']).map(str::to_string).collect();
    if segs.iter().any(|s| s.is_empty() || s == "." || s == "..") {
        return Err(format!("`{g}` contains `..`, `.` or an empty segment"));
    }
    Ok(segs)
}

/// True for the name of a europenny's own folder, in any case.
pub(crate) fn is_own_folder_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("_europenny")
}

/// `file` spelled below `folder` when it lies in it: by its text, else by
/// the identity of a folder above it, for a volume that ignores case and
/// keeps the spelling it was given in a canonical path (macOS).
pub(crate) fn spelled_below(folder: &Path, file: &Path) -> Option<PathBuf> {
    if file.starts_with(folder) {
        return Some(file.to_path_buf());
    }
    let id = identity(folder)?;
    let above = file.ancestors().find(|a| identity(a) == Some(id))?;
    file.strip_prefix(above).ok().map(|r| folder.join(r))
}

/// True when two canonical paths lead to the same place, also in another
/// spelling.
pub(crate) fn same_place(a: &Path, b: &Path) -> bool {
    a == b || identity(a).is_some_and(|i| identity(b) == Some(i))
}

/// The path of a file below the inbox, its parts without the inbox's name.
/// The only form in which the intake carries such a path: the inbox name in
/// front is read once, by the constructor that fits the text, so a folder
/// in the inbox that is called like the inbox is never taken for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InboxPath(Vec<String>);

impl InboxPath {
    /// The one rule for a path in the inbox, at any depth: every part a
    /// plain name that does not start with a dot (hidden files, europenny's
    /// staging folders) and is not a europenny's own folder. A pure decision
    /// on strings.
    fn of(parts: Vec<String>) -> Result<Self, String> {
        if let Some(p) = parts.iter().find(|p| is_own_folder_name(p)) {
            return Err(format!(
                "`{}` is in the own folder of a europenny ({p}), from which nothing is filed",
                parts.join("/")
            ));
        }
        Self::plain(parts)
    }

    /// [`InboxPath::of`] for where a file is put back: an earlier version
    /// took files from an own folder too.
    fn plain(parts: Vec<String>) -> Result<Self, String> {
        let odd = |p: &String| p.is_empty() || p.starts_with('.') || p.contains(['/', '\\', ':']);
        match parts.iter().find(|p| odd(p)) {
            Some(p) => Err(format!(
                "`{}` is not a file of the inbox: `{p}` is hidden or no plain name",
                parts.join("/")
            )),
            None if parts.is_empty() => Err("the inbox itself is not a file".into()),
            None => Ok(InboxPath(parts)),
        }
    }

    /// A relative path as a session writes it: as the listing shows it,
    /// `<inbox>/...`, or without the inbox's name.
    pub(crate) fn given(text: &str, inbox_dir: &str) -> Result<Self, String> {
        let mut segs = plain_segments(text)?;
        if segs.len() > 1 && segs[0].eq_ignore_ascii_case(inbox_dir) {
            segs.remove(0);
        }
        Self::of(segs)
    }

    /// A path as the listing shows it: always `<inbox>/...`.
    pub(crate) fn listed(text: &str, inbox_dir: &str) -> Result<Self, String> {
        Self::recorded(text, inbox_dir).and_then(|p| Self::of(p.0))
    }

    /// A path as a manifest records it, also of an earlier version.
    pub(crate) fn recorded(text: &str, inbox_dir: &str) -> Result<Self, String> {
        text.strip_prefix(inbox_dir)
            .and_then(|t| t.strip_prefix('/'))
            .ok_or_else(|| format!("`{text}` is not a file of the inbox"))
            .and_then(|t| Self::plain(t.split('/').map(str::to_string).collect()))
    }

    /// The canonical path `file` below the canonical `inbox`; `None` when it
    /// does not lie there.
    pub(crate) fn canonical(inbox: &Path, file: &Path) -> Option<Result<Self, String>> {
        let below = file.strip_prefix(inbox).ok()?;
        let parts: Option<Vec<String>> = below
            .components()
            .map(|c| c.as_os_str().to_str().map(str::to_string))
            .collect();
        Some(match parts {
            Some(p) => Self::of(p),
            None => Err(format!("`{}` is no plain name", shown(below))),
        })
    }

    /// Relative to the data folder, as the listing shows it.
    pub(crate) fn rel(&self, inbox_dir: &str) -> String {
        format!("{inbox_dir}/{}", self.0.join("/"))
    }

    /// The file's name.
    pub(crate) fn name(&self) -> &str {
        self.0.last().map_or("", String::as_str)
    }

    /// The file below `inbox`.
    pub(crate) fn abs(&self, inbox: &Path) -> PathBuf {
        self.0.iter().fold(inbox.to_path_buf(), |p, s| p.join(s))
    }

    /// True when the file or a folder on its way is a link or junction.
    pub(crate) fn linked(&self, inbox: &Path) -> bool {
        self.abs(inbox).ancestors().take(self.0.len()).any(is_link)
    }
}

/// Move the file `from` to `to` on the same drive, never over anything that
/// is there (`AlreadyExists`). After an error the file still has its old
/// name. When `from` is gone, or is another file by now, the new name is
/// the one the file has: it stays, and what `from` is now is not touched.
fn move_new(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::io::ErrorKind::{AlreadyExists, NotFound};
    match std::fs::hard_link(from, to) {
        Ok(()) => {}
        Err(e) if e.kind() == AlreadyExists => return Err(e),
        Err(_) => return move_reserved(from, to),
    }
    checkpoint("move-linked");
    let same = || Some(identity(from)? == identity(to)?);
    if same() == Some(false) {
        return Ok(());
    }
    match std::fs::remove_file(from) {
        Err(e) if e.kind() != NotFound => {
            if same() == Some(true) {
                let _ = std::fs::remove_file(to);
            }
            Err(e)
        }
        _ => Ok(()),
    }
}

/// [`move_new`] on a drive without hard links: reserve the name, then rename
/// onto it.
fn move_reserved(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)?;
    std::fs::rename(from, to).inspect_err(|_| {
        // The empty file made just now, never one with something in it.
        if std::fs::symlink_metadata(to).is_ok_and(|m| m.len() == 0) {
            let _ = std::fs::remove_file(to);
        }
    })
}

/// Put `staged` back into the inbox: to its place `at`, whose missing
/// folders are made again; where that place is taken or cannot be used (a
/// file or a link where a folder was), directly into the inbox under a free
/// name. Never over a file, never through a link. Where it is now.
pub(crate) fn put_back(inbox: &Path, at: &InboxPath, staged: &Path) -> Result<InboxPath, String> {
    let dest = at.abs(inbox);
    let placed = ensure_inbox_parent(inbox, &dest)
        .and_then(|()| move_new(staged, &dest).map_err(|e| e.to_string()));
    let Err(why) = placed else {
        return Ok(at.clone());
    };
    let name = Path::new(at.name());
    let stem: String = name
        .file_stem()
        .map(|s| s.to_string_lossy().chars().take(100).collect())
        .unwrap_or_default();
    let ext = name
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    for n in 1..1000 {
        let n = if n == 1 { String::new() } else { n.to_string() };
        let free = InboxPath::of(vec![format!("{stem}-recovered{n}{ext}")])?;
        let dest = free.abs(inbox);
        ensure_inbox_parent(inbox, &dest)?;
        match move_new(staged, &dest) {
            Ok(()) => return Ok(free),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("{why}; {e}")),
        }
    }
    Err(format!("{why}; no free name in the inbox"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Another case of the folder's name is the same folder where the volume
    /// ignores case, and another folder where it does not.
    #[test]
    fn a_folder_is_known_in_another_case() {
        let tmp = tempfile::tempdir().unwrap();
        let inbox = tmp.path().join("inbox");
        std::fs::create_dir_all(inbox.join("a")).unwrap();
        std::fs::write(inbox.join("a/doc.jpg"), "x").unwrap();
        let other = tmp.path().join("INBOX");
        let want = other.is_dir().then(|| inbox.join("a").join("doc.jpg"));
        assert_eq!(
            spelled_below(&inbox, &other.join("a").join("doc.jpg")),
            want
        );
        let own = inbox.join("a").join("doc.jpg");
        assert_eq!(spelled_below(&inbox, &own), Some(own));
        assert_eq!(spelled_below(&inbox, &tmp.path().join("b.jpg")), None);
    }

    /// Both ways to move never replace a file and leave nothing on an error.
    #[test]
    fn a_move_never_replaces() {
        for moved in [move_new, move_reserved] {
            let tmp = tempfile::tempdir().unwrap();
            let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
            assert!(moved(&a, &b).is_err());
            assert!(!b.exists());
            std::fs::write(&a, "A").unwrap();
            moved(&a, &b).unwrap();
            assert!(!a.exists());
            std::fs::write(&a, "OTHER").unwrap();
            let e = moved(&a, &b).unwrap_err();
            assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
            assert_eq!(std::fs::read(&a).unwrap(), b"OTHER");
            assert_eq!(std::fs::read(&b).unwrap(), b"A");
        }
    }

    /// The old name goes away, or becomes another file, while a file is
    /// moved: the new name is the only one left of it and stays.
    #[test]
    fn a_move_never_loses_the_last_name() {
        for other in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
            std::fs::write(&a, "ONLY COPY").unwrap();
            let gone = a.clone();
            crate::write::faults::hook("move-linked", move || {
                std::fs::remove_file(&gone).unwrap();
                if other {
                    std::fs::write(&gone, "ANOTHER").unwrap();
                }
            });
            let r = move_new(&a, &b);
            crate::write::faults::clear_hook();
            assert_eq!(std::fs::read(&b).unwrap(), b"ONLY COPY");
            assert!(r.is_ok(), "{r:?}");
            if other {
                assert_eq!(std::fs::read(&a).unwrap(), b"ANOTHER");
            }
        }
    }

    /// Back to its place, or under a free name; never over a file.
    #[test]
    fn a_staged_file_goes_back() {
        let tmp = tempfile::tempdir().unwrap();
        let inbox = tmp.path().join("inbox");
        std::fs::create_dir(&inbox).unwrap();
        let staged = tmp.path().join("staged");
        let at = InboxPath::given("a/b/doc.jpg", "inbox").unwrap();
        for (i, want) in ["a/b/doc.jpg", "doc-recovered.jpg", "doc-recovered2.jpg"]
            .iter()
            .enumerate()
        {
            std::fs::write(&staged, i.to_string()).unwrap();
            let now = put_back(&inbox, &at, &staged).unwrap();
            assert_eq!(now.rel("inbox"), format!("inbox/{want}"));
            assert!(!staged.exists());
        }
        for (i, f) in ["a/b/doc.jpg", "doc-recovered.jpg", "doc-recovered2.jpg"]
            .iter()
            .enumerate()
        {
            assert_eq!(
                std::fs::read_to_string(inbox.join(f)).unwrap(),
                i.to_string()
            );
        }
        // Nothing to move: an error, and nothing is left behind.
        let new = InboxPath::given("new.jpg", "inbox").unwrap();
        assert!(put_back(&inbox, &new, &staged).is_err());
        assert_eq!(std::fs::read_dir(&inbox).unwrap().count(), 3);
        assert!(!at.linked(&inbox));
        assert!(crate::testutil::dir_link(
            &inbox.join("l"),
            &inbox.join("a")
        ));
        let through = InboxPath::given("l/b/doc.jpg", "inbox").unwrap();
        assert!(through.linked(&inbox));
    }

    /// Strings only: the inbox name in front is read once.
    #[test]
    fn a_path_in_the_inbox() {
        let rel = |t: &str| InboxPath::given(t, "inbox").map(|p| p.rel("inbox"));
        for (given, want) in [
            ("inbox/a.jpg", "inbox/a.jpg"),
            ("a.jpg", "inbox/a.jpg"),
            ("Inbox\\a.jpg", "inbox/a.jpg"),
            ("inbox/inbox/a.jpg", "inbox/inbox/a.jpg"),
            ("inbox", "inbox/inbox"),
            ("a/b/c/d/e.jpg", "inbox/a/b/c/d/e.jpg"),
        ] {
            assert_eq!(rel(given).unwrap(), want, "{given}");
        }
        for bad in [
            "",
            "inbox/.hidden.jpg",
            "inbox/.europenny-staging-x/1-a.jpg",
            "a/.git/x",
            "../a.jpg",
            "a//b",
        ] {
            assert!(rel(bad).is_err(), "{bad}");
        }
        for t in [
            "a.jpg",
            "inbox/a/b/c/d.jpg",
            "inbox/inbox/a.jpg",
            "inbox/a .jpg",
        ] {
            let p = InboxPath::recorded(t, "inbox");
            assert_eq!(p.is_ok(), t != "a.jpg", "{t}");
            assert!(p.is_err() || p.unwrap().rel("inbox") == t);
        }
        for bad in [
            "inbox/",
            "inbox",
            "Inbox/a.jpg",
            "inboxes/a.jpg",
            "inbox/a/../b.jpg",
            "inbox/a\\b.jpg",
            "inbox/a//b.jpg",
            "inbox/C:/b.jpg",
            "inbox/a/.europenny-staging-x/1-b.jpg",
        ] {
            assert!(InboxPath::recorded(bad, "inbox").is_err(), "{bad}");
        }
        let of = |f: &str| InboxPath::canonical(Path::new("/d/inbox"), Path::new(f));
        let inner = of("/d/inbox/inbox/a.jpg").unwrap().unwrap();
        assert_eq!(inner.rel("inbox"), "inbox/inbox/a.jpg");
        assert_eq!(inner.name(), "a.jpg");
        assert_eq!(inner.abs(Path::new("i")), Path::new("i/inbox/a.jpg"));
        assert!(of("/d/inbox").unwrap().is_err());
        assert!(of("/d/other/a.jpg").is_none());
    }

    /// Path strings only, no file system access.
    #[test]
    fn shown_drops_the_verbatim_prefix() {
        assert_eq!(shown(Path::new(r"\\?\C:\Daten\x.pdf")), "C:/Daten/x.pdf");
        assert_eq!(
            shown(Path::new(r"\\?\UNC\server\share\x")),
            "//server/share/x"
        );
        assert_eq!(shown(Path::new(r"eingang\a.pdf")), "eingang/a.pdf");
    }

    #[test]
    fn ids() {
        assert!(check_id("2026-11-28-beispiel-fitness-preis").is_ok());
        for bad in [
            "",
            "../x",
            "a/b",
            "a\\b",
            ".hidden",
            "_draft",
            "-x",
            "a..b",
            "Upper",
            "con",
            "nul.txt",
            "com1",
            "lpt9",
            "x.",
            "a:b",
            "a b",
            &"x".repeat(121),
        ] {
            assert!(check_id(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn vaults() {
        assert!(check_vault("vertraege", "eingang").is_ok());
        assert!(check_vault("Auto 2", "eingang").is_ok());
        for bad in [
            "",
            "..",
            ".",
            "a/b",
            "a\\b",
            "C:",
            "C:x",
            "\\\\server\\share",
            "_europenny",
            ".git",
            "eingang",
            "EINGANG",
            "aux",
            "x.",
            "x ",
            " x",
            "a*b",
            "a\u{0}b",
            "$Recycle.Bin",
            "$x",
            "System Volume Information",
            "desktop.ini",
            "Thumbs.db",
        ] {
            assert!(check_vault(bad, "eingang").is_err(), "{bad:?}");
        }
        assert!(
            check_vault("Thumbs.db", "eingang")
                .unwrap_err()
                .contains("Windows uses")
        );
        assert!(check_folder_setting("sheets folder", "akten").is_ok());
        assert!(check_folder_setting("sheets folder", "../x").is_err());
    }

    #[test]
    fn segments() {
        assert_eq!(
            plain_segments("eingang/a.jpg").unwrap(),
            ["eingang", "a.jpg"]
        );
        assert_eq!(plain_segments("eingang\\sub\\a.jpg").unwrap().len(), 3);
        for bad in [
            "",
            "/etc/passwd",
            "\\x",
            "C:\\x.jpg",
            "C:x.jpg",
            "\\\\server\\share\\x.jpg",
            "\\\\?\\C:\\x.jpg",
            "eingang/../akten/x.md",
            "./a.jpg",
            "a//b",
            "a.jpg:stream",
        ] {
            assert!(plain_segments(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn containment_and_links() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        std::fs::create_dir(root.join("in")).unwrap();
        assert!(canonical_inside(&root, &root.join("in")).is_ok());
        let other = tempfile::tempdir().unwrap();
        assert!(canonical_inside(&root, other.path()).is_err());
        assert!(canonical_inside(&root, &root.join("missing")).is_err());
        assert!(!is_link(&root.join("in")));
        assert!(!is_link(&root.join("missing")));
        assert_eq!(shown(Path::new("a\\b")), "a/b");
        std::fs::create_dir(root.join("Vertraege")).unwrap();
        assert_eq!(
            spelling_on_disk(&root, "vertraege").as_deref(),
            Some("Vertraege")
        );
        assert_eq!(spelling_on_disk(&root, "Vertraege"), None);
        assert_eq!(spelling_on_disk(&root, "other"), None);
    }

    /// A state file that is a hard link to a paper outside: replacing it
    /// leaves the paper as it was, and no temporary file stays behind.
    #[test]
    fn replacing_never_writes_through_a_hard_link() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        std::fs::create_dir(&data).unwrap();
        let paper = tmp.path().join("model-paper");
        std::fs::write(&paper, "SYNTHETIC PAPER").unwrap();
        let state = data.join("state.json");
        std::fs::hard_link(&paper, &state).unwrap();
        replace_with_new_file(&state, b"new state", || Ok(())).unwrap();
        assert_eq!(std::fs::read_to_string(&paper).unwrap(), "SYNTHETIC PAPER");
        assert_eq!(std::fs::read_to_string(&state).unwrap(), "new state");
        // A failure before the rename leaves the old file and no temporary.
        let e = replace_with_new_file(&state, b"other", || Err(std::io::Error::other("fault")));
        assert!(e.is_err());
        assert_eq!(std::fs::read_to_string(&state).unwrap(), "new state");
        let names: Vec<String> = std::fs::read_dir(&data)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["state.json"]);
        // Each call takes a fresh temporary name: a leftover is no obstacle.
        assert_ne!(fresh_tmp(&state), fresh_tmp(&state));
        assert!(
            fresh_tmp(&state)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".state.json.")
        );
    }

    /// `_europenny` as a junction to another folder: no state file is
    /// written there.
    #[test]
    fn the_tool_folder_is_never_a_link() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        std::fs::create_dir(&data).unwrap();
        assert!(tool_dir(&data).is_err() && !data.join("_europenny").exists());
        assert_eq!(make_tool_dir(&data).unwrap(), data.join("_europenny"));
        crate::testutil::used(&data);
        assert_eq!(tool_dir(&data).unwrap(), data.join("_europenny"));
        assert!(data.join("_europenny").is_dir());
        let other = tempfile::tempdir().unwrap();
        let data2 = other.path().join("data");
        let elsewhere = other.path().join("elsewhere");
        std::fs::create_dir_all(&data2).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        assert!(crate::testutil::dir_link(
            &data2.join("_europenny"),
            &elsewhere
        ));
        std::fs::create_dir(elsewhere.join("index")).unwrap();
        let e = tool_dir(&data2).unwrap_err().to_string();
        assert!(e.contains("is a link"), "{e}");
        std::fs::remove_dir_all(data.join("_europenny")).unwrap();
        std::fs::write(data.join("_europenny"), "a file").unwrap();
        assert!(tool_dir(&data).is_err());
    }

    /// Folders below `_europenny` are made one by one, never through a link
    /// or a file; names must be plain.
    #[test]
    fn tool_subfolders_are_plain_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        std::fs::create_dir(&data).unwrap();
        crate::testutil::used(&data);
        let d = tool_subdir(&data, &["sessions", "spool"]).unwrap();
        assert_eq!(d, data.join("_europenny").join("sessions").join("spool"));
        assert!(d.is_dir());
        // Again: the folders exist, nothing changes.
        assert_eq!(tool_subdir(&data, &["sessions", "spool"]).unwrap(), d);
        for bad in ["..", "a/b", "", "c:x"] {
            assert!(tool_subdir(&data, &[bad]).is_err(), "{bad}");
        }
        // A file in the way.
        std::fs::write(data.join("_europenny").join("afile"), "x").unwrap();
        assert!(tool_subdir(&data, &["afile", "x"]).is_err());
        // A junction in the way: nothing is made behind it.
        let elsewhere = tmp.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        assert!(crate::testutil::dir_link(
            &data.join("_europenny").join("linked"),
            &elsewhere
        ));
        let e = tool_subdir(&data, &["linked", "spool"]).unwrap_err();
        assert!(e.contains("link"), "{e}");
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
        // A file written beside a hard link replaces the name only.
        let paper = tmp.path().join("model-paper");
        std::fs::write(&paper, "SYNTHETIC PAPER").unwrap();
        std::fs::hard_link(&paper, d.join("q.jsonl")).unwrap();
        replace_tool_file(&d, "q.jsonl", b"new").unwrap();
        assert_eq!(std::fs::read_to_string(&paper).unwrap(), "SYNTHETIC PAPER");
        assert_eq!(std::fs::read_to_string(d.join("q.jsonl")).unwrap(), "new");
        assert!(replace_tool_file(&d, "../x", b"new").is_err());
        assert!(file_name_problem("ok.json").is_none());
    }

    /// A file is written through only when it is a regular file with one
    /// name: a pure decision.
    #[test]
    fn only_a_plain_file_with_one_name_is_written_through() {
        assert_eq!(write_through_problem(false, true, Some(1)), None);
        assert!(write_through_problem(true, true, Some(1)).is_some());
        assert!(write_through_problem(false, false, Some(1)).is_some());
        let two = write_through_problem(false, true, Some(2)).unwrap();
        assert!(two.contains("2 names"), "{two}");
        assert!(write_through_problem(false, true, None).is_some());
        assert!(write_through_problem(false, true, Some(0)).is_some());
    }

    /// Opened in place only when the file has one name; a hard link to a
    /// paper is refused and the paper keeps its content.
    #[test]
    fn a_hard_linked_file_is_not_opened_for_appending() {
        let tmp = tempfile::tempdir().unwrap();
        let own = tmp.path().join("own.log");
        std::fs::write(&own, "a\n").unwrap();
        let mut o = std::fs::OpenOptions::new();
        assert!(open_plain_file(&own, o.append(true)).is_ok());
        let paper = tmp.path().join("model-paper");
        std::fs::write(&paper, "SYNTHETIC PAPER").unwrap();
        let link = tmp.path().join("log");
        std::fs::hard_link(&paper, &link).unwrap();
        assert_eq!(std::fs::metadata(&paper).unwrap().len(), 15);
        let mut o = std::fs::OpenOptions::new();
        let e = open_plain_file(&link, o.append(true)).unwrap_err();
        assert!(e.to_string().contains("names"), "{e}");
        assert_eq!(std::fs::read_to_string(&paper).unwrap(), "SYNTHETIC PAPER");
        let dir = tmp.path().join("folder");
        std::fs::create_dir(&dir).unwrap();
        let mut o = std::fs::OpenOptions::new();
        assert!(open_plain_file(&dir, o.read(true)).is_err());
    }

    /// A leftover temporary file under the next name is never reused or
    /// replaced: the write takes another name.
    #[test]
    fn a_leftover_temporary_name_is_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("state.json");
        // Lay leftovers under the next few names this process would take.
        let probe = fresh_tmp(&target);
        let name = probe.file_name().unwrap().to_string_lossy().into_owned();
        let seq: u64 = name
            .trim_end_matches(TMP_SUFFIX)
            .rsplit('-')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let mut planted = Vec::new();
        for k in 1..=3 {
            let p = target.with_file_name(name.replace(
                &format!("-{seq}{TMP_SUFFIX}"),
                &format!("-{}{TMP_SUFFIX}", seq + k),
            ));
            std::fs::write(&p, "leftover").unwrap();
            planted.push(p);
        }
        replace_with_new_file(&target, b"new", || Ok(())).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        // Other tests may take names meanwhile; the planted ones are kept.
        for p in &planted {
            assert_eq!(std::fs::read_to_string(p).unwrap(), "leftover");
        }
    }
}
