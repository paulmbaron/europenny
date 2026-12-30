//! Which folders may be drop folders, and how one is opted in.
//!
//! A folder is a drop folder only when the person set it up with
//! `europenny intake drop-init`: that writes a marker file `.europenny-drop` into
//! it (the data folder's path, the folder's path, a random token) and adds
//! the folder with the same token to `<data>/_europenny/europenny.toml`. A pull
//! and a recovery that would delete a source check the marker against the
//! configuration every time; no marker, no pull.
//!
//! Some folders are never drop folders, whatever is configured: network
//! and device paths, drive roots, the folder of all user profiles and each
//! profile root, the well-known folders directly in a profile root
//! (Desktop, Documents, Downloads and the like) and sync roots there
//! (OneDrive, Dropbox, iCloud, Google Drive; a subfolder below one is
//! fine), the folder holding a profile outside a standard `Users` folder,
//! the Windows, Program Files, ProgramData and AppData trees and the other
//! system folders by name on any drive (Windows.old, Recovery,
//! $Recycle.Bin, System Volume Information, $WinREAgent, PerfLogs, Boot,
//! EFI), the data folder and anything containing or contained in it, a
//! repository working tree, and a folder that is or lies under a link or
//! junction. The text rules are decided on the path as given and on its
//! canonical form ([`drop_path_refusal`], no file system access); the
//! containment rules then again on file identity (volume serial number and
//! the 128-bit file id on Windows where the file system has one, else the
//! 64-bit file index; device and inode elsewhere), walking the parents, so
//! two spellings of one folder are never judged different.
//!
//! `drop-init` wants a dedicated folder: one holding anything a pull would
//! not take (subfolders other than `_europenny-duplicates`, hidden, temporary
//! or unsupported files) is refused with the list unless adopted, and a
//! missing one is created only on request.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::IntakeConfig;
use crate::error::{IntakeError, io_err};
use crate::safety::{is_link, shown};

/// The configuration file, relative to the data folder.
pub const CONFIG_FILE: &str = "_europenny/europenny.toml";
/// The marker file in a drop folder.
pub const DROP_MARKER: &str = ".europenny-drop";
/// Cloud placeholders downloaded per run unless configured otherwise.
pub const DEFAULT_MAX_PLACEHOLDERS: usize = 25;
/// Files a pull moves at most per run unless configured (or, on the
/// command line, given) otherwise.
pub const DEFAULT_MAX_FILES: usize = 50;
const MARKER_VERSION: u32 = 1;
const MAX_MARKER_BYTES: u64 = 4096;

/// System folders a drop folder may not be or lie in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemDirs {
    /// Refused with everything below them: Windows, Program Files,
    /// ProgramData, the person's AppData.
    pub trees: Vec<PathBuf>,
    /// Refused themselves: the person's profile, the folder of all profiles.
    pub exact: Vec<PathBuf>,
    /// Also refuse `<drive>:\Users\<name>\AppData` of every profile, by name.
    pub every_appdata: bool,
    /// The person's profile root (`USERPROFILE`, `HOME`): its well-known
    /// folders are refused wherever it lies, and the folder holding it when
    /// it is not in a standard `Users` (or `home`) folder.
    pub profile: Option<PathBuf>,
    /// The client's folder where `CLAUDE_CONFIG_DIR` names it; also one of
    /// `trees`.
    pub client: Option<PathBuf>,
    /// Refuse an original below a folder with the hidden or system attribute
    /// (Windows); the names starting with a dot are refused always.
    pub hidden_folders: bool,
    /// Folders of cloud drives below a refused tree, where originals may lie:
    /// iCloud Drive and the other providers of macOS. Drop folders may not.
    pub cloud: Vec<PathBuf>,
    /// Environment variables that were not set, so the checks that need
    /// them could not be applied; a pull warns about them.
    pub unset: Vec<String>,
}

/// Top folders of any drive that are never drop folders, nor anything in
/// them (lowercase).
const SYSTEM_TOP: [&str; 12] = [
    "windows",
    "program files",
    "program files (x86)",
    "programdata",
    "windows.old",
    "recovery",
    "$recycle.bin",
    "system volume information",
    "$winreagent",
    "perflogs",
    "boot",
    "efi",
];

/// The well-known folders directly in a profile root (lowercase).
const PROFILE_FOLDERS: [&str; 14] = [
    "desktop",
    "documents",
    "dokumente",
    "downloads",
    "pictures",
    "bilder",
    "music",
    "musik",
    "videos",
    "favorites",
    "contacts",
    "links",
    "saved games",
    "searches",
];

/// Name starts of sync roots in a profile root (lowercase).
const SYNC_ROOTS: [&str; 4] = ["onedrive", "dropbox", "icloud", "google drive"];

/// Why a folder of this name directly in a profile root is never a drop
/// folder: a well-known folder or a sync root.
fn well_known_refusal(name: &str) -> Option<String> {
    let lower = name.to_lowercase();
    if PROFILE_FOLDERS.contains(&lower.as_str()) {
        Some(format!(
            "is the well-known profile folder `{name}`; set up a dedicated folder, for example a new subfolder"
        ))
    } else if SYNC_ROOTS.iter().any(|s| lower.starts_with(s)) {
        Some(format!(
            "is the sync root `{name}`; a dedicated subfolder below it is fine"
        ))
    } else {
        None
    }
}

impl SystemDirs {
    /// The folders of this machine, from the environment.
    pub fn from_env() -> Self {
        SystemDirs::from_vars(|k| std::env::var_os(k))
    }

    /// The folders from environment variables as `var` reads them; the
    /// variables a check needs and `var` lacks are listed in `unset`.
    pub fn from_vars(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Self {
        let path = |k: &str| var(k).map(PathBuf::from).filter(|p| p.is_absolute());
        let mut s = SystemDirs {
            every_appdata: true,
            hidden_folders: true,
            ..SystemDirs::default()
        };
        let need = |k: &str, s: &mut SystemDirs| {
            let p = path(k);
            if p.is_none() {
                s.unset.push(k.to_string());
            }
            p
        };
        // The client's own configuration (keys, transcripts) when it does not
        // lie in the usual hidden folder.
        s.client = path("CLAUDE_CONFIG_DIR");
        s.trees.extend(s.client.clone());
        if cfg!(windows) {
            for k in [
                "SystemRoot",
                "ProgramFiles",
                "ProgramData",
                "APPDATA",
                "LOCALAPPDATA",
            ] {
                let p = need(k, &mut s);
                s.trees.extend(p);
            }
            for k in [
                "windir",
                "ProgramFiles(x86)",
                "ProgramW6432",
                "ALLUSERSPROFILE",
            ] {
                s.trees.extend(path(k));
            }
            if let Some(p) = need("USERPROFILE", &mut s) {
                s.trees.push(p.join("AppData"));
                s.exact.push(p.clone());
                s.profile = Some(p);
            }
            s.exact.extend(path("PUBLIC"));
            match var("SystemDrive") {
                Some(d) => s
                    .exact
                    .push(PathBuf::from(format!("{}\\Users", d.to_string_lossy()))),
                None => s.unset.push("SystemDrive".into()),
            }
        } else {
            for t in [
                "/etc", "/usr", "/bin", "/sbin", "/lib", "/boot", "/dev", "/proc", "/sys",
                "/System", "/Library",
            ] {
                s.trees.push(PathBuf::from(t));
            }
            if let Some(h) = need("HOME", &mut s) {
                s.trees.push(h.join(".config"));
                s.trees.push(h.join("Library"));
                for c in ["Library/Mobile Documents", "Library/CloudStorage"] {
                    s.cloud.push(h.join(c));
                }
                s.exact.push(h.clone());
                s.profile = Some(h);
            }
        }
        s
    }

    /// The warning a pull gives when some checks could not be applied.
    pub fn unset_warning(&self) -> Option<String> {
        (!self.unset.is_empty()).then(|| {
            format!(
                "some profile and system folder checks could not be applied: {} not set",
                self.unset.join(", ")
            )
        })
    }

    /// No machine folders: only the rules that need none (network paths,
    /// roots, profiles by name, Windows and Program Files on any drive).
    /// For tests, whose temporary folders lie in AppData.
    pub fn none() -> Self {
        SystemDirs::default()
    }
}

/// `\\?\C:\x` as `C:\x`; `None` for a verbatim UNC or device path.
pub(crate) fn strip_verbatim(p: &str) -> Option<&str> {
    match p.strip_prefix(r"\\?\") {
        Some(rest) => {
            let b = rest.as_bytes();
            (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':').then_some(rest)
        }
        None => Some(p),
    }
}

pub(crate) fn is_network_or_device(p: &str) -> bool {
    p.starts_with(r"\\") || p.starts_with("//") || p.starts_with(r"\/") || p.starts_with(r"/\")
}

/// True for a network or device path, also in canonical form
/// (`\\?\UNC\...`); a canonical local path (`\\?\C:\...`) is not one.
pub(crate) fn is_remote_text(p: &str) -> bool {
    strip_verbatim(p).is_none_or(is_network_or_device)
}

/// The segments of a path, for comparisons: separators `/` and `\`, empty
/// and `.` segments dropped; lowercase on Windows. `None` with a `..`.
pub(crate) fn segments(p: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for s in p.split(['/', '\\']) {
        match s {
            "" | "." => {}
            ".." => return None,
            s if cfg!(windows) => out.push(s.to_lowercase()),
            s => out.push(s.to_string()),
        }
    }
    Some(out)
}

/// True when `inner` is `outer` or lies below it (by segments).
pub(crate) fn within(inner: &[String], outer: &[String]) -> bool {
    !outer.is_empty() && inner.len() >= outer.len() && inner[..outer.len()] == *outer
}

/// True for the folder of all user profiles as the first segment: `Users`
/// or `Documents and Settings` on a drive, `home` or `Users` elsewhere.
pub(crate) fn standard_profiles(drive: bool, first_lower: &str) -> bool {
    if drive {
        first_lower == "users" || first_lower == "documents and settings"
    } else {
        first_lower == "home" || first_lower == "users"
    }
}

/// Why a path of these segments lies in a system folder: the system
/// folders by name on any drive, every user's AppData, the trees of
/// `dirs`. Shared by the drop folders and the originals filed from where
/// they are. A pure decision.
pub(crate) fn system_refusal(seg: &[String], dirs: &SystemDirs) -> Option<String> {
    let drive = seg.first().is_some_and(|s| is_drive(s));
    let rest = if drive { &seg[1..] } else { seg };
    let first = rest.first()?.to_lowercase();
    if drive && SYSTEM_TOP.contains(&first.as_str()) {
        return Some(format!("lies in the system folder `{}`", rest[0]));
    }
    if dirs.every_appdata
        && standard_profiles(drive, &first)
        && rest
            .get(2)
            .is_some_and(|s| s.eq_ignore_ascii_case("appdata"))
    {
        return Some("lies in a user's AppData".into());
    }
    dirs.trees
        .iter()
        .find(|t| segments(&shown(t)).is_some_and(|ts| within(seg, &ts)))
        .map(|t| format!("lies in the system folder {}", shown(t)))
}

/// `c:` and the like.
pub(crate) fn is_drive(s: &str) -> bool {
    s.len() == 2 && s.ends_with(':') && s.as_bytes()[0].is_ascii_alphabetic()
}

/// Why `given` (as configured or typed) with its canonical form may not be
/// a drop folder; `None` when the text rules allow it. No file system
/// access: [`check_drop_path`] adds the rules that need it.
pub fn drop_path_refusal(
    given: &str,
    canonical: &str,
    data_dir: &str,
    dirs: &SystemDirs,
) -> Option<String> {
    let network =
        || Some("is a network (UNC) or device path; a drop folder is a local folder".into());
    // As given, any `\\` prefix is refused (`\\server`, `\\?\`, `\\.\`); the
    // canonical form of a local folder is `\\?\C:\...` on Windows.
    for (p, is_given) in [(given, true), (canonical, false)] {
        if p.trim().is_empty() {
            return Some("is empty".into());
        }
        let p = if is_given {
            p
        } else {
            match strip_verbatim(p) {
                Some(s) => s,
                None => return network(),
            }
        };
        if is_network_or_device(p) {
            return network();
        }
        let Some(seg) = segments(p) else {
            return Some("contains `..`".into());
        };
        let drive = seg.first().is_some_and(|s| is_drive(s));
        let rest: &[String] = if drive { &seg[1..] } else { &seg };
        if rest.is_empty() {
            return Some("is a drive root".into());
        }
        if let Some(why) = system_refusal(&seg, dirs) {
            return Some(why);
        }
        let first = rest[0].to_lowercase();
        let profiles = standard_profiles(drive, &first);
        if profiles && rest.len() == 1 {
            return Some("is the folder of all user profiles".into());
        }
        if profiles && rest.len() == 2 {
            return Some("is a user profile root".into());
        }
        if profiles
            && rest.len() == 3
            && let Some(why) = well_known_refusal(&rest[2])
        {
            return Some(why);
        }
        // The person's own profile, wherever it lies.
        if let Some(pr) = dirs.profile.as_ref().and_then(|p| segments(&shown(p))) {
            if seg.len() == pr.len() + 1
                && within(&seg, &pr)
                && let Some(why) = seg.last().and_then(|n| well_known_refusal(n))
            {
                return Some(why);
            }
            let pr_drive = pr.first().is_some_and(|s| s.len() == 2 && s.ends_with(':'));
            let pr_rest = if pr_drive { &pr[1..] } else { &pr[..] };
            let standard =
                pr_rest.len() == 2 && standard_profiles(pr_drive, &pr_rest[0].to_lowercase());
            if !standard && pr.len() >= 2 && seg == pr[..pr.len() - 1] {
                return Some(format!(
                    "holds the user profile {}, which is not in a standard Users folder",
                    dirs.profile.as_deref().map(shown).unwrap_or_default()
                ));
            }
        }
        for e in &dirs.exact {
            if segments(&shown(e)).is_some_and(|es| es == seg) {
                return Some(format!("is the profile folder {}", shown(e)));
            }
        }
        if let (Some(d), true) = (
            segments(strip_verbatim(data_dir).unwrap_or(data_dir)),
            !data_dir.is_empty(),
        ) && (within(&seg, &d) || within(&d, &seg))
        {
            return Some("and the data folder contain one another".into());
        }
    }
    None
}

/// The identity of a file or folder by its path: on Windows the volume
/// serial number with the full 128-bit file id (`FileIdInfo`, which ReFS
/// needs to tell files apart), or the 64-bit file index where the file
/// system gives no 128-bit id; device and inode elsewhere.
pub(crate) fn identity(p: &Path) -> Option<(u64, u128)> {
    #[cfg(windows)]
    {
        match file_id::get_file_id(p).ok()? {
            file_id::FileId::HighRes {
                volume_serial_number,
                file_id,
            } => Some((volume_serial_number, file_id)),
            file_id::FileId::LowRes {
                volume_serial_number,
                file_index,
            } => Some((u64::from(volume_serial_number), u128::from(file_index))),
            file_id::FileId::Inode {
                device_id,
                inode_number,
            } => Some((device_id, u128::from(inode_number))),
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::metadata(p).ok()?;
        Some((m.dev(), u128::from(m.ino())))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = p;
        None
    }
}

/// The identity of a file by its path in the form [`identity_of_file`]
/// gives for an open handle, to tell whether a name still names the file
/// a handle holds: on Windows the volume serial number and the 64-bit file
/// index (an open handle's 128-bit id needs a system call that only unsafe
/// code can make, so the guards pair this with [`identity`] taken when the
/// file was opened); device and inode elsewhere.
pub(crate) fn handle_identity(p: &Path) -> Option<(u64, u64)> {
    #[cfg(windows)]
    {
        let h = winapi_util::Handle::from_path_any(p).ok()?;
        let i = winapi_util::file::information(&h).ok()?;
        Some((i.volume_serial_number(), i.file_index()))
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::metadata(p).ok()?;
        Some((m.dev(), m.ino()))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = p;
        None
    }
}

/// The identity of an open file, as [`handle_identity`] gives it for a path.
pub(crate) fn identity_of_file(f: &std::fs::File) -> Option<(u64, u64)> {
    #[cfg(windows)]
    {
        let i = winapi_util::file::information(f).ok()?;
        Some((i.volume_serial_number(), i.file_index()))
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = f.metadata().ok()?;
        Some((m.dev(), m.ino()))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = f;
        None
    }
}

/// True when `inner` or one of its parents has the identity of `outer`.
pub(crate) fn within_by_identity(inner: &Path, outer: &Path) -> bool {
    let Some(o) = identity(outer) else {
        return false;
    };
    inner.ancestors().any(|a| identity(a) == Some(o))
}

/// Check a folder against every rule; its canonical path when allowed.
pub(crate) fn check_drop_path(cfg: &IntakeConfig, given: &Path) -> Result<PathBuf, String> {
    let shown_g = shown(given);
    let refuse = |why: String| format!("the folder {shown_g} cannot be a drop folder: it {why}");
    let data = std::fs::canonicalize(&cfg.data_dir)
        .map_err(|e| format!("the data folder {}: {e}", shown(&cfg.data_dir)))?;
    let given_s = given.to_string_lossy();
    // Text first: a network path is never touched.
    if let Some(why) = drop_path_refusal(
        &given_s,
        &given_s,
        &data.to_string_lossy(),
        &cfg.system_dirs,
    ) {
        return Err(refuse(why));
    }
    if !given.is_absolute() {
        return Err(refuse("is not an absolute path".into()));
    }
    if let Some(l) = given.ancestors().find(|a| is_link(a)) {
        return Err(refuse(format!(
            "is or lies under a link or junction ({})",
            shown(l)
        )));
    }
    if !given.is_dir() {
        return Err(refuse("does not exist or is not a folder".into()));
    }
    let canon =
        std::fs::canonicalize(given).map_err(|e| refuse(format!("cannot be resolved: {e}")))?;
    if let Some(why) = drop_path_refusal(
        &given_s,
        &canon.to_string_lossy(),
        &data.to_string_lossy(),
        &cfg.system_dirs,
    ) {
        return Err(refuse(why));
    }
    if within_by_identity(&canon, &data) || within_by_identity(&data, &canon) {
        return Err(refuse("and the data folder contain one another".into()));
    }
    for t in &cfg.system_dirs.trees {
        if within_by_identity(&canon, t) {
            return Err(refuse(format!("lies in the system folder {}", shown(t))));
        }
    }
    for e in &cfg.system_dirs.exact {
        if identity(e).is_some() && identity(e) == identity(&canon) {
            return Err(refuse(format!("is the profile folder {}", shown(e))));
        }
    }
    if canon.parent().is_none() {
        return Err(refuse("is a drive root".into()));
    }
    if let Some(r) = canon
        .ancestors()
        .find(|a| std::fs::symlink_metadata(a.join(".git")).is_ok())
    {
        return Err(refuse(format!(
            "lies in a repository working tree ({} has a .git)",
            shown(r)
        )));
    }
    Ok(canon)
}

/// One configured drop folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DropEntry {
    /// As configured (absolute).
    pub path: PathBuf,
    /// A short name for output and the run log.
    pub label: String,
    #[serde(skip)]
    pub token: String,
}

/// The `[intake]` settings of `europenny.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DropConfig {
    pub drops: Vec<DropEntry>,
    pub max_placeholders: usize,
    pub max_files: usize,
}

impl Default for DropConfig {
    fn default() -> Self {
        DropConfig {
            drops: Vec::new(),
            max_placeholders: DEFAULT_MAX_PLACEHOLDERS,
            max_files: DEFAULT_MAX_FILES,
        }
    }
}

impl DropConfig {
    /// The configured folder that is `given`: the same path, the same
    /// canonical path or the same folder by identity.
    /// A network or device path is compared as text only, never opened.
    pub fn find(&self, given: &Path) -> Result<&DropEntry, IntakeError> {
        let local = |p: &Path| !is_network_or_device(&p.to_string_lossy());
        let canon = local(given)
            .then(|| std::fs::canonicalize(given).ok())
            .flatten();
        let id = local(given).then(|| identity(given)).flatten();
        self.drops
            .iter()
            .find(|d| {
                d.path == given
                    || (local(&d.path)
                        && ((canon.is_some() && std::fs::canonicalize(&d.path).ok() == canon)
                            || (id.is_some() && identity(&d.path) == id)))
            })
            .ok_or_else(|| {
                IntakeError::Refused(vec![format!(
                    "{} is not a drop folder set up with `europenny intake drop-init`; configured: {}",
                    shown(given),
                    if self.drops.is_empty() {
                        "none".to_string()
                    } else {
                        self.drops
                            .iter()
                            .map(|d| format!("{} ({})", shown(&d.path), d.label))
                            .collect::<Vec<_>>()
                            .join(", ")
                    }
                )])
            })
    }

    pub fn by_label(&self, label: &str) -> Option<&DropEntry> {
        self.drops.iter().find(|d| d.label == label)
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DropToml {
    path: String,
    token: String,
    #[serde(default)]
    label: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct IntakeTable {
    #[serde(default)]
    drop: Vec<DropToml>,
    #[serde(default)]
    max_placeholders: Option<usize>,
    #[serde(default)]
    max_files: Option<usize>,
    #[serde(default)]
    drop_folders: Option<toml::Value>,
}

#[derive(Debug, Deserialize)]
struct ConfigFile {
    #[serde(default)]
    intake: Option<IntakeTable>,
}

/// A label: lowercase letters, digits, `-` and `_`, 1 to 40 characters.
fn valid_label(l: &str) -> bool {
    !l.is_empty()
        && l.len() <= 40
        && l.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// A label from a folder name.
fn label_from(p: &Path) -> String {
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let mut l: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    l = l.trim_matches('-').chars().take(30).collect();
    if l.is_empty() { "drop".into() } else { l }
}

/// Read `<data>/_europenny/europenny.toml`; a missing file means no drop folder.
pub fn load_drop_config(data_dir: &Path) -> Result<DropConfig, IntakeError> {
    let path = data_dir.join("_europenny").join("europenny.toml");
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(DropConfig::default()),
        Err(e) => return Err(io_err(&path)(e)),
    };
    parse_config(&text)
}

fn parse_config(text: &str) -> Result<DropConfig, IntakeError> {
    let bad = |m: String| IntakeError::Refused(vec![format!("{CONFIG_FILE}: {m}")]);
    let file: ConfigFile =
        toml::from_str(text).map_err(|e| bad(europenny_facts::one_line(e.to_string().trim())))?;
    let Some(t) = file.intake else {
        return Ok(DropConfig::default());
    };
    if t.drop_folders.is_some() {
        return Err(bad(
            "`drop_folders` is no longer read: set a drop folder up with `europenny intake drop-init <folder> --data <dir>`, which writes a marker into it".into(),
        ));
    }
    let mut out = DropConfig {
        drops: Vec::new(),
        max_placeholders: t.max_placeholders.unwrap_or(DEFAULT_MAX_PLACEHOLDERS),
        max_files: t.max_files.unwrap_or(DEFAULT_MAX_FILES),
    };
    for d in t.drop {
        let p = PathBuf::from(&d.path);
        if !p.is_absolute() {
            return Err(bad(format!(
                "the drop folder `{}` is not an absolute path",
                d.path
            )));
        }
        let label = d.label.unwrap_or_else(|| label_from(&p));
        if !valid_label(&label) {
            return Err(bad(format!(
                "the label `{label}` may use lowercase letters, digits, `-` and `_` only"
            )));
        }
        if out.by_label(&label).is_some() {
            return Err(bad(format!("the label `{label}` is used twice")));
        }
        out.drops.push(DropEntry {
            path: p,
            label,
            token: d.token,
        });
    }
    Ok(out)
}

/// The marker file's content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Marker {
    pub europenny_drop: u32,
    pub created: String,
    /// The data folder, canonical, without `\\?\`.
    pub data_dir: String,
    /// The drop folder, canonical, without `\\?\`.
    pub folder: String,
    pub token: String,
}

fn same_text_path(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// Check the folder and its marker against the configuration; the canonical
/// folder when it is a drop folder.
pub fn validate_drop(cfg: &IntakeConfig, e: &DropEntry) -> Result<PathBuf, IntakeError> {
    let refuse = |m: String| IntakeError::Refused(vec![m]);
    let canon = check_drop_path(cfg, &e.path).map_err(refuse)?;
    let mp = canon.join(DROP_MARKER);
    let no = |why: &str| {
        refuse(format!(
            "{} is not a drop folder: {why}; set it up with `europenny intake drop-init`",
            shown(&e.path)
        ))
    };
    let meta =
        std::fs::symlink_metadata(&mp).map_err(|_| no("it has no .europenny-drop marker"))?;
    if !meta.is_file() || is_link(&mp) || meta.len() > MAX_MARKER_BYTES {
        return Err(no("its .europenny-drop is not a marker europenny wrote"));
    }
    let text = std::fs::read_to_string(&mp).unwrap_or_default();
    let parsed = serde_json::from_str::<Marker>(&text).map_err(|e| e.to_string());
    let error = parsed.as_ref().err().map(String::as_str);
    if let Some(d) = crate::recover::newer_json(&text, "europenny_drop", MARKER_VERSION, error) {
        return Err(refuse(europenny_facts::newer_version(&shown(&mp), &d)));
    }
    let m = parsed.map_err(|_| no("its .europenny-drop is not a marker europenny wrote"))?;
    let data = std::fs::canonicalize(&cfg.data_dir).map_err(io_err(&cfg.data_dir))?;
    if m.europenny_drop != MARKER_VERSION || e.token.is_empty() || m.token != e.token {
        return Err(no("its marker's token does not match the configuration"));
    }
    if !same_text_path(&m.data_dir, &shown(&data)) {
        return Err(no("its marker belongs to another data folder"));
    }
    if !same_text_path(&m.folder, &shown(&canon)) {
        return Err(no("its marker was written for another folder"));
    }
    Ok(canon)
}

/// A token for a marker: 128 bits from the standard library's randomly
/// seeded hasher (an opt-in mark, not a secret).
fn new_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    (0..2u8)
        .map(|i| {
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_u128(nanos);
            h.write_u32(std::process::id());
            h.write_u8(i);
            format!("{:016x}", h.finish())
        })
        .collect()
}

/// TOML basic string.
fn toml_str(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// What `drop-init` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DropInit {
    /// The folder, as given.
    pub folder: String,
    pub label: String,
    /// The folder was created (`--create`).
    pub created: bool,
    /// What a pull will not take and that stays in the folder
    /// (`--adopt-existing`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub left_in_place: Vec<String>,
    /// What a pull would do with it now.
    pub preview: crate::pull::PullReport,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl DropInit {
    pub fn render_text(&self) -> String {
        let mut s = format!(
            "{} is now the drop folder `{}`: {}marker {DROP_MARKER} written, added to {CONFIG_FILE}\n",
            self.folder,
            self.label,
            if self.created { "created, " } else { "" }
        );
        if !self.left_in_place.is_empty() {
            s.push_str(&europenny_facts::one_line(&format!(
                "adopted with what is in it: {} a pull will not take stay{} where they are: {}",
                self.left_in_place.len(),
                if self.left_in_place.len() == 1 {
                    "s"
                } else {
                    ""
                },
                self.left_in_place
                    .iter()
                    .take(10)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
            s.push('\n');
        }
        s.push_str(&self.preview.render_preview(10));
        for w in &self.warnings {
            s.push_str(&europenny_facts::one_line(&format!("warning: {w}")));
            s.push('\n');
        }
        s
    }
}

/// How `drop-init` sets a folder up.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DropInitOptions<'a> {
    /// The label; default from the folder name.
    pub label: Option<&'a str>,
    /// Set the folder up although it holds things a pull would not take
    /// (they stay where they are).
    pub adopt_existing: bool,
    /// Create the folder when it is missing (its parent must exist).
    pub create: bool,
}

/// What lies in `canon` that a pull would not take, by the preview: any
/// folder but `_europenny-duplicates`, and every file the preview skips for
/// good (not one still changing or a placeholder left for later).
fn in_the_way(canon: &Path, preview: &crate::pull::PullReport) -> Vec<String> {
    use crate::pull::{DUPLICATES_DIR, SkipReason};
    let mut out: Vec<String> = Vec::new();
    for n in crate::recover::names_in(canon) {
        let p = canon.join(&n);
        let real_dir = std::fs::symlink_metadata(&p).is_ok_and(|m| m.is_dir()) && !is_link(&p);
        if real_dir && n != DUPLICATES_DIR {
            out.push(format!("{n}/ (a folder)"));
        }
    }
    for s in &preview.skipped {
        if matches!(
            s.reason,
            SkipReason::Changing | SkipReason::PlaceholderLater
        ) {
            continue;
        }
        let name = Path::new(&s.path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| s.path.clone());
        out.push(format!("{name} ({})", s.reason.as_str()));
    }
    out.sort();
    out
}

/// Create a missing drop folder: the text rules first, then only the last
/// segment, in an existing parent that is no link.
fn create_drop_folder(cfg: &IntakeConfig, folder: &Path) -> Result<(), String> {
    let shown_f = shown(folder);
    let refuse = |why: String| format!("the folder {shown_f} cannot be a drop folder: it {why}");
    let data = std::fs::canonicalize(&cfg.data_dir)
        .map_err(|e| format!("the data folder {}: {e}", shown(&cfg.data_dir)))?;
    let s = folder.to_string_lossy();
    if let Some(why) = drop_path_refusal(&s, &s, &data.to_string_lossy(), &cfg.system_dirs) {
        return Err(refuse(why));
    }
    if !folder.is_absolute() {
        return Err(refuse("is not an absolute path".into()));
    }
    let Some(parent) = folder.parent().filter(|p| p.is_dir()) else {
        return Err(format!(
            "{shown_f} cannot be created: its parent folder does not exist (only the last folder is created)"
        ));
    };
    if let Some(l) = parent.ancestors().find(|a| is_link(a)) {
        return Err(refuse(format!(
            "would lie under a link or junction ({})",
            shown(l)
        )));
    }
    std::fs::create_dir(folder).map_err(|e| format!("{shown_f} cannot be created: {e}"))
}

/// Set a folder up as a drop folder (CLI only): check it, list what a pull
/// would take from it now, write the marker and add it to `europenny.toml`.
/// A dedicated, empty folder is the intended use: a folder holding
/// anything a pull would not take is refused, with the list, unless
/// `adopt_existing`; with `create` a missing folder is created (and removed
/// again when the setup is refused).
pub fn drop_init(
    cfg: &IntakeConfig,
    folder: &Path,
    opts: &DropInitOptions<'_>,
) -> Result<DropInit, IntakeError> {
    cfg.require_data()?;
    let created = opts.create && std::fs::symlink_metadata(folder).is_err();
    if created {
        create_drop_folder(cfg, folder).map_err(|m| IntakeError::Refused(vec![m]))?;
    }
    let r = init_checked(cfg, folder, opts);
    if r.is_err() && created {
        let _ = std::fs::remove_dir(folder);
    }
    r.map(|d| DropInit { created, ..d })
}

fn init_checked(
    cfg: &IntakeConfig,
    folder: &Path,
    opts: &DropInitOptions<'_>,
) -> Result<DropInit, IntakeError> {
    let root = cfg.require_data()?;
    let label = opts.label;
    let refuse = |m: String| IntakeError::Refused(vec![m]);
    let canon = check_drop_path(cfg, folder).map_err(|m| {
        if !opts.create && !folder.exists() {
            refuse(format!(
                "{m}; give --create to create it as a new, empty drop folder"
            ))
        } else {
            refuse(m)
        }
    })?;
    let conf = load_drop_config(root)?;
    if let Ok(e) = conf.find(folder) {
        return Err(refuse(format!(
            "{} is already the drop folder `{}`; to set it up again, remove its [[intake.drop]] entry from {CONFIG_FILE} and its {DROP_MARKER} first",
            shown(folder),
            e.label
        )));
    }
    if std::fs::symlink_metadata(canon.join(DROP_MARKER)).is_ok() {
        return Err(refuse(format!(
            "{} already has a {DROP_MARKER} that the configuration does not name (copied, or from an earlier setup); delete it to set the folder up",
            shown(folder)
        )));
    }
    let label = match label {
        Some(l) if valid_label(l) => l.to_string(),
        Some(l) => {
            return Err(refuse(format!(
                "the label `{l}` may use lowercase letters, digits, `-` and `_` only (at most 40)"
            )));
        }
        None => {
            let base = label_from(folder);
            (1..1000)
                .map(|n| {
                    if n == 1 {
                        base.clone()
                    } else {
                        format!("{base}-{n}")
                    }
                })
                .find(|l| conf.by_label(l).is_none())
                .unwrap_or(base)
        }
    };
    if conf.by_label(&label).is_some() {
        return Err(refuse(format!("the label `{label}` is taken")));
    }
    if shown(folder).chars().any(char::is_control) {
        return Err(refuse("the folder name contains control characters".into()));
    }
    let entry = DropEntry {
        path: folder.to_path_buf(),
        label: label.clone(),
        token: new_token(),
    };
    let preview = crate::pull::preview(cfg, &entry, &canon, conf.max_placeholders)?;
    let in_way = in_the_way(&canon, &preview);
    if !in_way.is_empty() && !opts.adopt_existing {
        let more = in_way.len().saturating_sub(10);
        return Err(refuse(format!(
            "{} is not empty: it holds what a pull would not take: {}{}; set up a new, empty folder for europenny (`europenny intake drop-init <new folder> --create`), or give --adopt-existing to set this one up anyway (what is there stays where it is)",
            shown(folder),
            in_way
                .iter()
                .take(10)
                .cloned()
                .collect::<Vec<_>>()
                .join(", "),
            if more > 0 {
                format!(", and {more} more")
            } else {
                String::new()
            }
        )));
    }
    let lock = crate::lock::WriteLock::acquire(root, None).map_err(IntakeError::from_lock)?;
    let data = std::fs::canonicalize(root).map_err(io_err(root))?;
    let marker = Marker {
        europenny_drop: MARKER_VERSION,
        created: crate::journal::now_stamp(),
        data_dir: shown(&data),
        folder: shown(&canon),
        token: entry.token.clone(),
    };
    let text = serde_json::to_string_pretty(&marker)
        .map_err(|e| refuse(format!("the marker could not be made: {e}")))?;
    let mp = canon.join(DROP_MARKER);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&mp)
        .map_err(io_err(&mp))?;
    f.write_all(text.as_bytes())
        .and_then(|()| f.sync_all())
        .map_err(io_err(&mp))?;
    drop(f);
    // Add the entry; on any failure the marker goes again.
    let added = (|| -> Result<(), IntakeError> {
        let cp = root.join("_europenny").join("europenny.toml");
        crate::safety::tool_dir(root).map_err(io_err(&cp))?;
        let old = match std::fs::read_to_string(&cp) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(io_err(&cp)(e)),
        };
        let mut new = old.clone();
        if !new.is_empty() && !new.ends_with('\n') {
            new.push('\n');
        }
        new.push_str(&format!(
            "\n[[intake.drop]]\npath = {}\nlabel = {}\ntoken = {}\n",
            toml_str(&shown(folder)),
            toml_str(&label),
            toml_str(&entry.token)
        ));
        let parsed = parse_config(&new)?;
        if parsed.by_label(&label).map(|e| &e.token) != Some(&entry.token) {
            return Err(refuse(format!(
                "{CONFIG_FILE} could not take the new entry"
            )));
        }
        // A new file renamed into place: never written through the old name.
        crate::safety::replace_with_new_file(&cp, new.as_bytes(), || Ok(())).map_err(io_err(&cp))
    })();
    if let Err(e) = added {
        let _ = std::fs::remove_file(&mp);
        return Err(e);
    }
    let mut warnings = Vec::new();
    warnings.extend(crate::journal::note(
        &lock,
        root,
        &crate::journal::JournalEntry::new("drop_init", "ok")
            .id(label.clone())
            .path(CONFIG_FILE, "")
            .detail(format!("drop folder `{label}` set up")),
    ));
    Ok(DropInit {
        folder: shown(folder),
        label,
        created: false,
        left_in_place: in_way,
        preview,
        warnings,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A path as a TOML string, for configurations a test writes by hand.
    pub(crate) fn toml_path(p: &Path) -> String {
        toml_str(&p.to_string_lossy())
    }

    #[cfg(windows)]
    fn fake_dirs() -> SystemDirs {
        SystemDirs {
            trees: vec![
                PathBuf::from(r"E:\Sys"),
                PathBuf::from(r"C:\Users\anna\AppData"),
            ],
            exact: vec![PathBuf::from(r"E:\Home\anna")],
            every_appdata: true,
            hidden_folders: true,
            profile: Some(PathBuf::from(r"E:\Home\anna")),
            cloud: vec![],
            client: None,
            unset: Vec::new(),
        }
    }

    #[cfg(windows)]
    fn refused(given: &str, canonical: &str) -> Option<String> {
        drop_path_refusal(given, canonical, r"\\?\D:\Daten\europenny", &fake_dirs())
    }

    /// Every text rule, on path strings only (no file system access).
    #[cfg(windows)]
    #[test]
    fn the_text_rules() {
        for (given, canonical, why) in [
            (r"\\server\share\scans", r"\\server\share\scans", "network"),
            (r"\\localhost\c$\Users", r"\\localhost\c$\Users", "network"),
            (r"//server/share", "//server/share", "network"),
            (r"\\?\C:\Scans", r"\\?\C:\Scans", "network"),
            (r"\\.\C:\Scans", r"\\.\C:\Scans", "network"),
            (
                r"\\?\UNC\localhost\c$\x",
                r"\\?\UNC\localhost\c$\x",
                "network",
            ),
            // A mapped drive whose canonical form is a network path.
            (r"Z:\Scans", r"\\?\UNC\server\share\Scans", "network"),
            (r"C:\", r"\\?\C:\", "drive root"),
            ("C:", r"\\?\C:\", "drive root"),
            ("D:/", r"\\?\D:\", "drive root"),
            (r"C:\Users", r"\\?\C:\Users", "all user profiles"),
            (r"c:\users\", r"\\?\C:\Users", "all user profiles"),
            (r"C:\Users\anna", r"\\?\C:\Users\anna", "profile root"),
            (r"C:\Users\Anna\.", r"\\?\C:\Users\Anna", "profile root"),
            (r"C:\Users\anna\Documents\..", r"\\?\C:\Users\anna", ".."),
            (
                r"C:\Documents and Settings\anna",
                r"\\?\C:\Documents and Settings\anna",
                "profile root",
            ),
            (
                r"C:\Users\bob\AppData\Local\Temp\x",
                r"\\?\C:\Users\bob\AppData\Local\Temp\x",
                "AppData",
            ),
            (
                r"C:\Windows\Temp\scans",
                r"\\?\C:\Windows\Temp\scans",
                "system folder",
            ),
            (
                r"D:\Program Files\x",
                r"\\?\D:\Program Files\x",
                "system folder",
            ),
            (
                r"C:\Program Files (x86)",
                r"\\?\C:\Program Files (x86)",
                "system folder",
            ),
            (
                r"C:\ProgramData\x",
                r"\\?\C:\ProgramData\x",
                "system folder",
            ),
            (r"e:\sys\x", r"\\?\E:\Sys\x", "system folder"),
            (r"E:\Home\anna", r"\\?\E:\Home\anna", "profile folder"),
            (
                r"D:\Daten\europenny",
                r"\\?\D:\Daten\europenny",
                "contain one another",
            ),
            (
                r"D:\Daten\europenny\eingang",
                r"\\?\D:\Daten\europenny\eingang",
                "contain one another",
            ),
            (r"d:\DATEN", r"\\?\D:\Daten", "contain one another"),
            // A harmless spelling whose canonical form is a system folder.
            (r"S:\scans", r"\\?\C:\Windows\scans", "system folder"),
            ("", "", "empty"),
            // Round 8: system folders by name on any drive.
            (
                r"D:\Windows.old\x",
                r"\\?\D:\Windows.old\x",
                "system folder",
            ),
            (r"C:\Recovery", r"\\?\C:\Recovery", "system folder"),
            (
                r"E:\$Recycle.Bin\S-1-5",
                r"\\?\E:\$Recycle.Bin\S-1-5",
                "system folder",
            ),
            (
                r"D:\System Volume Information",
                r"\\?\D:\System Volume Information",
                "system folder",
            ),
            (r"C:\$WinREAgent", r"\\?\C:\$WinREAgent", "system folder"),
            (r"C:\PerfLogs", r"\\?\C:\PerfLogs", "system folder"),
            (r"C:\Boot", r"\\?\C:\Boot", "system folder"),
            (
                r"D:\EFI\Microsoft",
                r"\\?\D:\EFI\Microsoft",
                "system folder",
            ),
            // Well-known folders and sync roots directly in a profile root.
            (
                r"C:\Users\anna\Desktop",
                r"\\?\C:\Users\anna\Desktop",
                "well-known",
            ),
            (
                r"C:\Users\anna\Dokumente",
                r"\\?\C:\Users\anna\Dokumente",
                "well-known",
            ),
            (
                r"C:\Users\bob\Downloads",
                r"\\?\C:\Users\bob\Downloads",
                "well-known",
            ),
            (
                r"C:\Users\anna\Saved Games",
                r"\\?\C:\Users\anna\Saved Games",
                "well-known",
            ),
            (
                r"C:\Users\anna\Musik",
                r"\\?\C:\Users\anna\Musik",
                "well-known",
            ),
            (
                r"C:\Users\anna\OneDrive - Beispiel GmbH",
                r"\\?\C:\Users\anna\OneDrive - Beispiel GmbH",
                "sync root",
            ),
            (
                r"C:\Users\anna\Dropbox",
                r"\\?\C:\Users\anna\Dropbox",
                "sync root",
            ),
            (
                r"C:\Users\anna\iCloudDrive",
                r"\\?\C:\Users\anna\iCloudDrive",
                "sync root",
            ),
            (
                r"C:\Users\anna\Google Drive",
                r"\\?\C:\Users\anna\Google Drive",
                "sync root",
            ),
            // The person's profile outside a Users folder.
            (
                r"E:\Home\anna\Bilder",
                r"\\?\E:\Home\anna\Bilder",
                "well-known",
            ),
            (r"E:\Home", r"\\?\E:\Home", "holds the user profile"),
        ] {
            let r = refused(given, canonical).unwrap_or_else(|| panic!("{given} allowed"));
            assert!(r.contains(why), "{given}: {r}");
        }
        for ok in [
            r"D:\Scans",
            r"C:\Users\anna\Documents\Scans",
            r"E:\Home\anna\Scans",
            r"D:\Daten\europenny-drop",
            r"C:\Users\anna\OneDrive\europenny-drop",
            r"C:\Users\anna\Dropbox\Scans",
            r"D:\Boots",
            r"D:\Daten\EFI",
            r"E:\Homes",
        ] {
            assert_eq!(refused(ok, &format!(r"\\?\{ok}")), None, "{ok}");
        }
        // A path recovery would open: canonical local yes, network never.
        for (p, remote) in [
            (r"\\?\C:\Scans\a.pdf", false),
            (r"C:\Scans\a.pdf", false),
            (r"\\?\UNC\localhost\c$\a.pdf", true),
            (r"\\localhost\c$\a.pdf", true),
            (r"\\.\C:\a.pdf", true),
            (r"\\?\Volume{0}\a.pdf", true),
        ] {
            assert_eq!(is_remote_text(p), remote, "{p}");
        }
        // Without machine folders the AppData of other profiles is still
        // refused by name, unless that rule is off too (tests only).
        let none = SystemDirs::none();
        let t = r"C:\Users\bob\AppData\Local\Temp\x";
        assert_eq!(drop_path_refusal(t, t, "", &none), None);
        let mut by_name = SystemDirs::none();
        by_name.every_appdata = true;
        assert!(drop_path_refusal(t, t, "", &by_name).is_some());
    }

    #[test]
    fn unix_style_text_rules() {
        let d = SystemDirs {
            trees: vec![PathBuf::from("/etc")],
            exact: vec![],
            every_appdata: true,
            hidden_folders: true,
            profile: Some(PathBuf::from("/var/lib/anna")),
            cloud: vec![],
            client: None,
            unset: Vec::new(),
        };
        for p in [
            "/",
            "/home",
            "/home/anna",
            "/Users/anna",
            "/etc/x",
            "/home/anna/Documents",
            "/Users/anna/Downloads",
            "/home/anna/Dropbox",
            // A profile outside /home: its well-known folders and its parent.
            "/var/lib/anna/Desktop",
            "/var/lib",
        ] {
            assert!(drop_path_refusal(p, p, "/srv/data", &d).is_some(), "{p}");
        }
        for p in [
            "/home/anna/Documents/scans",
            "/home/anna/Dropbox/europenny-drop",
            "/var/lib/anna/scans",
        ] {
            assert_eq!(drop_path_refusal(p, p, "/srv/data", &d), None, "{p}");
        }
        for p in ["/srv/data/x", "/srv"] {
            assert!(
                drop_path_refusal(p, p, "/srv/data", &d)
                    .unwrap()
                    .contains("contain"),
                "{p}"
            );
        }
        assert_eq!(
            drop_path_refusal("/home/anna/scans", "/home/anna/scans", "/srv/data", &d),
            None
        );
    }

    /// Round 8, item 5: the machine folders from variables (a fake
    /// environment, path strings only), and what is missing is named.
    #[test]
    fn system_dirs_from_variables_and_what_is_unset() {
        let none = SystemDirs::from_vars(|_| None);
        let w = none.unset_warning().unwrap();
        assert!(w.contains("could not be applied"), "{w}");
        assert!(none.profile.is_none());
        let profile = if cfg!(windows) {
            assert!(none.unset.iter().any(|v| v == "USERPROFILE"), "{w}");
            r"C:\Users\anna"
        } else {
            assert!(none.unset.iter().any(|v| v == "HOME"), "{w}");
            "/home/anna"
        };
        let vars: std::collections::HashMap<&str, &str> = if cfg!(windows) {
            [
                ("SystemRoot", r"C:\Windows"),
                ("ProgramFiles", r"C:\Program Files"),
                ("ProgramData", r"C:\ProgramData"),
                ("APPDATA", r"C:\Users\anna\AppData\Roaming"),
                ("LOCALAPPDATA", r"C:\Users\anna\AppData\Local"),
                ("USERPROFILE", profile),
                ("SystemDrive", "C:"),
            ]
            .into_iter()
            .collect()
        } else {
            [("HOME", profile)].into_iter().collect()
        };
        let all = SystemDirs::from_vars(|k| vars.get(k).map(std::ffi::OsString::from));
        assert!(all.unset.is_empty(), "{:?}", all.unset);
        assert_eq!(all.unset_warning(), None);
        assert_eq!(all.profile, Some(PathBuf::from(profile)));
        assert!(all.exact.contains(&PathBuf::from(profile)));
        // A relative value counts as unset.
        let rel = SystemDirs::from_vars(|k| {
            (k == "USERPROFILE" || k == "HOME").then(|| std::ffi::OsString::from("anna"))
        });
        assert!(rel.profile.is_none());
    }

    #[test]
    fn config_entries_labels_and_tokens() {
        let c = parse_config(
            "[intake]\nmax_files = 10\n\n[[intake.drop]]\npath = \"D:/Scans\"\ntoken = \"t1\"\n\n[[intake.drop]]\npath = \"D:/Mail Inbox\"\ntoken = \"t2\"\nlabel = \"mail\"\n",
        );
        #[cfg(windows)]
        {
            let c = c.unwrap();
            assert_eq!(c.max_files, 10);
            assert_eq!(c.max_placeholders, DEFAULT_MAX_PLACEHOLDERS);
            assert_eq!(c.drops[0].label, "scans");
            assert_eq!(c.drops[1].label, "mail");
            assert_eq!(c.by_label("mail").unwrap().token, "t2");
        }
        let _ = c;
        for bad in [
            "[intake]\ndrop_folders = [\"D:/x\"]\n",
            "[[intake.drop]]\npath = \"relativ\"\ntoken = \"t\"\n",
            "[[intake.drop]]\npath = \"/abs\"\n",
            "[[intake.drop]]\npath = \"/abs\"\ntoken = \"t\"\nlabel = \"Bad Label\"\n",
            "[[intake.drop]]\npath = \"/a\"\ntoken = \"t\"\nlabel = \"x\"\n[[intake.drop]]\npath = \"/b\"\ntoken = \"u\"\nlabel = \"x\"\n",
            "[intake]\nunknown = 1\n",
        ] {
            assert!(parse_config(bad).is_err(), "{bad}");
        }
        assert!(parse_config("[other]\nx = 1\n").unwrap().drops.is_empty());
        assert_eq!(label_from(Path::new("/x/Scans 2026!")), "scans-2026");
        assert_eq!(label_from(Path::new("/x/!!!")), "drop");
        assert_eq!(toml_str(r#"C:\a "b""#), r#""C:\\a \"b\"""#);
        assert_eq!(new_token().len(), 32);
        assert_ne!(new_token(), new_token());
        assert!(SystemDirs::from_env().every_appdata);
    }
}
