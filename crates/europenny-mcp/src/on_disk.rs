//! Files the disk knows and nothing describes: the names in the folders the
//! chats wrote in or were started in, and in those of a project. A script saves a picture, the command names only the
//! script, and this is the one place the picture's name is known.
//!
//! It is no disk index: the files directly in such a folder and none below,
//! not in the home folder or its Downloads, Desktop or Documents, not in a
//! repository (it stands for its files), a hidden, tool, system or temporary
//! folder. One thread reads the names, waited for until a deadline; no file
//! is opened, no link or junction followed, nothing stored. What was left out is said.

use std::sync::mpsc;
use std::time::{Duration, Instant};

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
}

/// The files directly in `folders`, without hidden ones and clutter.
pub(crate) fn list(folders: Vec<String>, time: Duration) -> Listed {
    let until = Instant::now() + time;
    let all = folders.len();
    let (to, from) = mpsc::channel();
    let thread = std::thread::Builder::new().spawn(move || {
        for f in folders {
            if Instant::now() >= until || to.send(names_in(&f)).is_err() {
                break;
            }
        }
    });
    let mut out = Listed::default();
    let mut whole = 0;
    if thread.is_ok() {
        while out.files.len() < NAMES {
            let left = until.saturating_duration_since(Instant::now());
            let Ok((names, cut)) = from.recv_timeout(left) else {
                break;
            };
            whole += usize::from(!cut);
            out.files.extend(names);
        }
    }
    out.cut = all - whole;
    out
}

/// The names in one folder, and whether there are more.
fn names_in(folder: &str) -> (Vec<String>, bool) {
    // A link or junction leads elsewhere.
    if std::fs::symlink_metadata(folder).is_ok_and(|m| m.file_type().is_symlink()) {
        return (Vec::new(), false);
    }
    // A folder that went away since holds nothing.
    let Ok(read) = std::fs::read_dir(folder) else {
        return (Vec::new(), false);
    };
    let (mut names, mut seen) = (Vec::new(), 0);
    for e in read.filter_map(Result::ok) {
        seen += 1;
        if seen > ENTRIES {
            return (names, true);
        }
        let name = e.file_name().to_string_lossy().into_owned();
        let file = e.file_type().is_ok_and(|t| t.is_file());
        if file && !name.starts_with('.') && !europenny_intake::clutter_name(&name) {
            names.push(format!("{}/{name}", folder.trim_end_matches('/')));
        }
    }
    names.sort();
    (names, false)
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
mod tests {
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
        // Nothing through a link or a junction.
        let link = tmp.path().join("link");
        #[cfg(windows)]
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(tmp.path().join("below"))
            .output()
            .is_ok_and(|o| o.status.success());
        #[cfg(not(windows))]
        let made = std::os::unix::fs::symlink(tmp.path().join("below"), &link).is_ok();
        assert!(made && link.join("c.md").exists());
        let r = list(vec![format!("{at}/link")], long);
        assert!(r.files.is_empty(), "{r:?}");
        let r = list(vec![at], Duration::ZERO);
        assert_eq!((r.files.len(), r.cut), (0, 1));
    }
}
