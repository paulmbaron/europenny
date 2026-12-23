//! Files the disk knows and nothing describes: the names in the folders the
//! chats wrote in or were started in, and in those of a project. A script saves a picture, the command names only the
//! script, and this is the one place the picture's name is known.
//!
//! It is no disk index: the files directly in such a folder and none below,
//! not in the home folder or its Downloads, Desktop or Documents, not in a
//! repository (it stands for its files), a hidden, tool, system or temporary
//! folder. One thread reads the names, waited for until a deadline; no file
//! is opened, no link or junction followed, on the way to the folder either,
//! nothing stored. What was left out is said; a folder behind a link, or on a
//! drive that is not there, only when no file was found.

use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use europenny_facts::Unchecked;
use europenny_intake::{EntryState, path_meta};
use europenny_sessions::{is_network_or_device, parent};

/// The most time for all folders, the most names taken of them all, and the
/// most entries looked at in one.
pub(crate) const TIME: Duration = Duration::from_millis(if cfg!(test) { 120_000 } else { 400 });
const NAMES: usize = 20_000;
const ENTRIES: usize = if cfg!(test) { 50 } else { 5_000 };

/// Folders of a home folder that hold what nobody sorted.
const UNSORTED: [&str; 7] = [
    "downloads",
    "desktop",
    "documents",
    "schreibtisch",
    "dokumente",
    "onedrive",
    "pictures",
];
/// Folders that tools fill.
const TOOLS: [&str; 12] = [
    "node_modules",
    "target",
    "__pycache__",
    "venv",
    "site-packages",
    "appdata",
    "program files",
    "program files (x86)",
    "programdata",
    "windows",
    "temp",
    "tmp",
];

/// Whether the names in a folder may be listed: a decision on the paths
/// alone, both in normal form.
pub(crate) fn may_list(folder: &str, home: Option<&str>) -> bool {
    let k = folder.to_lowercase();
    if is_network_or_device(folder) || parent(folder).is_none() {
        return false;
    }
    let tool = |part: &str| part.starts_with('.') || TOOLS.contains(&part);
    if k.split('/').any(tool) {
        return false;
    }
    let home = home.map(str::to_lowercase);
    // The home folder, of any user, and what lies above it.
    let above = |h: &str| h == k || h.starts_with(&format!("{k}/"));
    let users = parent(&k).is_some_and(|p| p.ends_with("/users") || p == "/home");
    if users || home.as_deref().is_some_and(above) {
        return false;
    }
    let (up, name) = k.rsplit_once('/').unwrap_or(("", &k));
    let at_home = home.as_deref().is_some_and(|h| up == h)
        || home
            .as_deref()
            .is_some_and(|h| up == format!("{h}/onedrive"));
    !(at_home && UNSORTED.contains(&name))
}

/// What a listing gave.
#[derive(Debug, Default)]
pub(crate) struct Listed {
    pub files: Vec<String>,
    /// Folders not read, or not to their end.
    pub cut: usize,
    /// Folders behind a link, or on a drive that is not there: so for good,
    /// and no gap of this answer.
    pub away: Vec<String>,
}

/// How the names of one folder were read.
#[derive(Debug, PartialEq, Eq)]
enum Read {
    Whole,
    Cut,
    Away,
}

/// The files directly in `folders`, without hidden ones and clutter.
pub(crate) fn list(folders: Vec<String>, time: Duration) -> Listed {
    let until = Instant::now() + time;
    let all = folders.len();
    let (to, from) = mpsc::channel();
    let thread = std::thread::Builder::new().spawn(move || {
        for f in folders {
            if Instant::now() >= until || to.send((names_in(&f), f)).is_err() {
                break;
            }
        }
    });
    let mut out = Listed::default();
    let mut whole = 0;
    if thread.is_ok() {
        while out.files.len() < NAMES {
            let left = until.saturating_duration_since(Instant::now());
            let Ok(((names, read), folder)) = from.recv_timeout(left) else {
                break;
            };
            whole += usize::from(read != Read::Cut);
            if read == Read::Away {
                out.away.push(folder);
            }
            out.files.extend(names);
        }
    }
    out.cut = all - whole;
    out
}

/// The names in one folder, and how they were read: a link or junction on
/// the way to it leads elsewhere, and a folder that cannot be read may hold
/// anything. One that went away holds nothing, but not when its whole drive
/// is not there.
fn names_in(folder: &str) -> (Vec<String>, Read) {
    let (root, rel) = below_root(folder);
    if let Err(e) = std::fs::symlink_metadata(root) {
        let refused = e.kind() == std::io::ErrorKind::PermissionDenied;
        return (Vec::new(), if refused { Read::Cut } else { Read::Away });
    }
    match path_meta(Path::new(root), rel) {
        Ok(m) if m.is_dir() => {}
        Ok(_) | Err(EntryState::Gone | EntryState::Unchecked(Unchecked::PathNotFolder)) => {
            return (Vec::new(), Read::Whole);
        }
        Err(EntryState::Unchecked(Unchecked::BehindLink)) => return (Vec::new(), Read::Away),
        Err(_) => return (Vec::new(), Read::Cut),
    }
    let read = match std::fs::read_dir(folder) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (Vec::new(), Read::Whole),
        Err(_) => return (Vec::new(), Read::Cut),
    };
    let (mut names, mut seen) = (Vec::new(), 0);
    for e in read {
        seen += 1;
        let Ok(e) = e else {
            return (names, Read::Cut);
        };
        if seen > ENTRIES {
            return (names, Read::Cut);
        }
        let name = e.file_name().to_string_lossy().into_owned();
        let file = e.file_type().is_ok_and(|t| t.is_file());
        if file && !name.starts_with('.') && !europenny_intake::clutter_name(&name) {
            names.push(format!("{}/{name}", folder.trim_end_matches('/')));
        }
    }
    names.sort();
    (names, Read::Whole)
}

/// `folder` as the place its names are looked at from, and the rest. That
/// place is the drive; elsewhere the first folder, which only the system
/// makes and which may be a link of its own (`/var` and `/tmp` on macOS).
/// A pure decision.
fn below_root(folder: &str) -> (&str, &str) {
    let from = usize::from(folder.starts_with('/'));
    match folder[from..].find('/') {
        Some(i) => folder.split_at(from + i + 1),
        None => (folder, ""),
    }
}

/// [`may_list`] on this machine.
pub(crate) fn here(folder: &str) -> bool {
    // Of this machine's own form: another names nothing here.
    if (folder.as_bytes().get(1) == Some(&b':')) != cfg!(windows) {
        return false;
    }
    // The folders of tests lie in the temporary folder, which is a tool's.
    if cfg!(test) {
        return true;
    }
    let home = std::env::home_dir()
        .and_then(|h| europenny_sessions::normal_path(&h.to_string_lossy(), ""));
    may_list(folder, home.as_deref())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn only_folders_of_work_are_listed() {
        let home = Some("c:/users/eva");
        for yes in [
            "C:/Users/eva/plans",
            "C:/Users/eva/Downloads/boiler",
            "D:/scans/2026",
            "C:/Users/eva/Documents/tax",
        ] {
            assert!(may_list(yes, home), "{yes}");
        }
        for no in [
            "C:/",
            "D:/",
            "C:/Users",
            "C:/Users/eva",
            "C:/Users/tom",
            "C:/Users/eva/Downloads",
            "C:/Users/eva/Desktop",
            "C:/Users/eva/OneDrive",
            "C:/Users/eva/OneDrive/Dokumente",
            "C:/Users/eva/.config/tool",
            "C:/Users/eva/AppData/Roaming/x",
            "C:/Users/eva/app/node_modules/x",
            "C:/Windows/System32",
            "C:/Users/eva/work/tmp",
            "D:/Temp/scans",
            "//host/share/plans",
        ] {
            assert!(!may_list(no, home), "{no}");
        }
        assert!(!may_list("/home/eva", Some("/home/eva")));
        assert!(may_list("/home/eva/plans", Some("/home/eva")));
    }

    #[test]
    fn names_are_of_the_folder_itself_and_a_cut_is_counted() {
        let tmp = tempfile::tempdir().unwrap();
        let at = tmp.path().to_string_lossy().replace('\\', "/");
        std::fs::create_dir_all(tmp.path().join("below")).unwrap();
        for f in ["b.png", "a.md", ".hidden", "~$a.docx", "below/c.md"] {
            std::fs::write(tmp.path().join(f), "x").unwrap();
        }
        let long = Duration::from_secs(120);
        let r = list(vec![at.clone(), format!("{at}/none")], long);
        assert_eq!(r.files, [format!("{at}/a.md"), format!("{at}/b.png")]);
        assert_eq!(r.cut, 0);
        let r = list(vec![at], Duration::ZERO);
        assert_eq!((r.files.len(), r.cut), (0, 1));
    }

    pub(crate) fn link(link: &Path, to: &Path) {
        #[cfg(windows)]
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(to)
            .output()
            .is_ok_and(|o| o.status.success());
        #[cfg(not(windows))]
        let made = std::os::unix::fs::symlink(to, link).is_ok();
        assert!(made);
    }

    /// Not through a link or junction, wherever on the way it is; such a
    /// folder is named apart from the ones cut short, as is one whose drive
    /// is not there.
    #[test]
    fn a_folder_behind_a_link_is_not_listed_and_named() {
        let tmp = tempfile::tempdir().unwrap();
        let at = tmp.path().to_string_lossy().replace('\\', "/");
        std::fs::create_dir_all(tmp.path().join("other/Reports")).unwrap();
        std::fs::write(tmp.path().join("other/Reports/c.md"), "x").unwrap();
        link(&tmp.path().join("Client"), &tmp.path().join("other"));
        assert!(tmp.path().join("Client/Reports/c.md").exists());
        let long = Duration::from_secs(120);
        for (folder, away) in [
            ("Client", true),
            ("Client/Reports", true),
            ("other/Reports", false),
        ] {
            let folder = format!("{at}/{folder}");
            let r = list(vec![folder.clone()], long);
            assert_eq!((r.files.is_empty(), r.cut), (away, 0), "{folder}");
            assert_eq!(r.away.contains(&folder), away, "{folder}");
        }
        let none = if cfg!(windows) {
            let free = (b'D'..=b'Z').rev().map(|c| format!("{}:/", char::from(c)));
            free.into_iter()
                .find(|d| std::fs::symlink_metadata(d).is_err())
                .map(|d| format!("{d}plans"))
        } else {
            Some("/no-such-first-folder/plans".to_string())
        };
        if let Some(none) = none {
            let r = list(vec![none.clone()], long);
            assert_eq!((r.cut, r.away), (0, vec![none]));
        }
    }

    /// A folder that is there and cannot be read is not an empty one; one
    /// that is gone, or a file now, holds nothing.
    #[test]
    fn a_folder_that_cannot_be_read_is_counted() {
        let tmp = tempfile::tempdir().unwrap();
        let at = tmp.path().to_string_lossy().replace('\\', "/");
        let shut = tmp.path().join("shut");
        std::fs::create_dir(&shut).unwrap();
        std::fs::write(tmp.path().join("file"), "x").unwrap();
        #[cfg(windows)]
        let access = |how: &[&str]| {
            let o = std::process::Command::new("icacls")
                .arg(&shut)
                .args(how)
                .output();
            assert!(o.is_ok_and(|o| o.status.success()));
        };
        // Everyone, by its number: its name differs by language.
        #[cfg(windows)]
        access(&["/deny", "*S-1-1-0:(RD)"]);
        #[cfg(unix)]
        let access = |mode: u32| {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        #[cfg(unix)]
        access(0o000);
        let refused = std::fs::read_dir(&shut).is_err();
        let of = |n: &str| list(vec![format!("{at}/{n}")], Duration::from_secs(120)).cut;
        let cut = of("shut");
        #[cfg(windows)]
        access(&["/remove:d", "*S-1-1-0"]);
        #[cfg(unix)]
        access(0o700);
        if refused {
            assert_eq!(cut, 1);
        } else {
            eprintln!("this user reads every folder; skipped");
        }
        assert_eq!(
            (of("shut"), of("none"), of("file"), of("file/x")),
            (0, 0, 0, 0)
        );
    }

    #[test]
    fn the_way_to_a_folder_is_looked_at_from_the_drive_or_the_first_folder() {
        for (folder, root, rel) in [
            ("C:/work/a", "C:/", "work/a"),
            ("/var/folders/x", "/var/", "folders/x"),
            ("/home/eva/plans", "/home/", "eva/plans"),
        ] {
            assert_eq!(below_root(folder), (root, rel));
        }
    }
}
