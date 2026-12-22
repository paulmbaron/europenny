//! Originals filed from where they lie: Downloads, the Desktop, an
//! attachment saved to disk, another folder of the data folder. Such a file
//! is only ever read; the write copies it into the vault and never moves,
//! changes or deletes it.
//!
//! Images, PDF and mail only. The places refused are those of the drop
//! folders ([`crate::drop`]: network and device paths, system folders,
//! AppData), and, as a session names the file, everything below a hidden
//! folder or one whose name starts with a dot (keys, credentials, the
//! client's own configuration), other people's homes, another europenny data
//! folder, links and junctions on the way, and cloud files that are not on
//! this machine. In the data folder itself, europenny's own folder is
//! refused, and by the write what is filed already or belongs to a sheet.
//!
//! Every refusal ends with a next step for the session that asks the
//! person and never says how to get round the rule.

use std::path::{Path, PathBuf};

use crate::config::IntakeConfig;
use crate::drop::{
    SystemDirs, is_drive, is_network_or_device, segments, standard_profiles, strip_verbatim,
    system_refusal, within, within_by_identity,
};
use crate::inbox::FileKind;
use crate::index_scope::{hidden_or_system, not_local};
use crate::safety::{InboxPath, file_name_rules, is_link, same_place, shown, spelled_below};

/// The next step for a place that is off limits.
const ASK: &str = "ask the person to save it to Downloads or the Desktop and say where";

/// Why the file name `name` is of no kind filed from outside the inbox.
fn kind_refusal(name: &str) -> Option<String> {
    (!matches!(
        FileKind::of(name),
        FileKind::Image | FileKind::Pdf | FileKind::Mail
    ))
    .then(|| {
        "is not an image, PDF or mail file (jpg, jpeg, png, webp, heic, heif, tif, tiff, pdf, eml, msg); ask the person for the paper as a PDF or a photo".to_string()
    })
}

/// Why a path with these folder and file names is hidden by a dot.
fn dot_refusal(names: &[String]) -> Option<String> {
    let s = names.iter().find(|s| s.starts_with('.'))?;
    Some(format!(
        "is hidden or lies in a hidden folder (`{s}`), where keys and settings are kept; {ASK}"
    ))
}

/// `dirs` for a path of these segments: below a cloud drive the trees
/// that hold the drive itself (`~/Library`) do not count.
fn for_path(seg: &[String], dirs: &SystemDirs) -> SystemDirs {
    let mut d = dirs.clone();
    if let Some(c) = dirs
        .cloud
        .iter()
        .filter_map(|c| segments(&shown(c)))
        .find(|c| within(seg, c))
    {
        d.trees
            .retain(|t| !segments(&shown(t)).is_some_and(|t| within(&c, &t)));
    }
    d
}

/// True when `given` is written as an absolute path (or names a drive or a
/// share): not a path inside the inbox. A pure decision on the text, the
/// same on every system.
pub(crate) fn is_absolute_text(given: &str) -> bool {
    let b = given.trim().as_bytes();
    matches!(b.first(), Some(b'/' | b'\\'))
        || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
}

/// Why the text rules refuse the original at `path` (as given, or in its
/// canonical form with `canonical`); `None` when they allow it. No file
/// system access.
pub fn outside_path_refusal(path: &str, canonical: bool, dirs: &SystemDirs) -> Option<String> {
    let network = || Some(format!("is a network (UNC) or device path; {ASK}"));
    let p = if canonical {
        match strip_verbatim(path) {
            Some(p) => p,
            None => return network(),
        }
    } else {
        path.trim()
    };
    if is_network_or_device(p) {
        return network();
    }
    if p.chars().any(char::is_control) {
        return Some(format!("holds control characters; {ASK}"));
    }
    let Some(seg) = segments(p) else {
        return Some("contains `..`; give the full path without it".into());
    };
    let drive = seg.first().is_some_and(|s| is_drive(s));
    let rest = if drive { &seg[1..] } else { &seg[..] };
    let Some(name) = rest.last() else {
        return Some("is a drive root; ask the person which file they mean".into());
    };
    if drive {
        // Windows names: no stream, no device, nothing Windows rewrites.
        if let Some(why) = rest.iter().find_map(|s| file_name_rules(s)) {
            return Some(format!("is not a plain path: {why}; {ASK}"));
        }
    } else if p.contains('\\') {
        return Some(format!("holds a backslash; {ASK}"));
    }
    if let Some(why) = system_refusal(&seg, &for_path(&seg, dirs)) {
        return Some(format!("{why}; {ASK}"));
    }
    dot_refusal(rest).or_else(|| kind_refusal(name))
}

/// Why the canonical `path` lies in another person's home: a folder beside
/// the person's own, or any home below `Users` or `home` that is not
/// theirs. Where their own is not known, every home is refused. A pure
/// decision.
pub(crate) fn other_home_refusal(path: &str, dirs: &SystemDirs) -> Option<String> {
    let seg = segments(path)?;
    let own = dirs.profile.as_ref().and_then(|p| segments(&shown(p)));
    if own.as_ref().is_some_and(|o| within(&seg, o)) || (own.is_none() && !dirs.every_appdata) {
        return None;
    }
    let skip = |s: &[String]| usize::from(s.first().is_some_and(|x| is_drive(x)));
    let drive = skip(&seg);
    let by_name =
        seg.len() > drive + 1 && standard_profiles(drive == 1, &seg[drive].to_lowercase());
    // Beside the own home, wherever that is; not where it lies at the root.
    let beside = own.is_some_and(|o| o.len() > skip(&o) + 1 && within(&seg, &o[..o.len() - 1]));
    (by_name || beside).then(|| format!("lies in the home folder of another user; {ASK}"))
}

/// Why the file at `rel` (relative to the data folder, `/` between parts)
/// is not filed from there. A pure decision.
fn in_data_refusal(rel: &str) -> Option<String> {
    let seg: Vec<String> = rel.split('/').map(str::to_string).collect();
    if seg[0].eq_ignore_ascii_case("_europenny") {
        return Some(
            "belongs to europenny itself; ask the person which of their papers they mean".into(),
        );
    }
    if cfg!(windows)
        && let Some(why) = seg.iter().find_map(|s| file_name_rules(s))
    {
        return Some(format!("is not a plain path: {why}; {ASK}"));
    }
    dot_refusal(&seg).or_else(|| kind_refusal(seg.last().map_or("", String::as_str)))
}

/// Where an absolute path leads.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Place {
    /// Into the inbox.
    Inbox(InboxPath),
    /// Anywhere else, allowed: the canonical path.
    Outside(PathBuf),
}

/// Check the absolute path `given` against every rule. Reads names and
/// attributes only, never content, and changes nothing.
pub(crate) fn locate(cfg: &IntakeConfig, given: &str) -> Result<Place, String> {
    let given = given.trim();
    let refuse = |why: String| format!("`{given}` cannot be filed from where it is: it {why}");
    let path = Path::new(given);
    // A network or device path is never touched.
    if is_network_or_device(given) {
        return Err(refuse(format!("is a network (UNC) or device path; {ASK}")));
    }
    if !path.is_absolute() {
        return Err(refuse(
            "is not a full path on this system; give it as the system writes it, with the drive on Windows".into(),
        ));
    }
    if segments(given).is_none() {
        return Err(refuse(
            "contains `..`; give the full path without it".into(),
        ));
    }
    let gone = |e: std::io::Error| {
        format!(
            "`{given}` is not there or cannot be opened ({e}); ask the person where the file is"
        )
    };
    let canon = std::fs::canonicalize(path).map_err(gone)?;
    let data = std::fs::canonicalize(&cfg.data_dir)
        .map_err(|e| format!("the data folder {}: {e}", shown(&cfg.data_dir)))?;
    let spelled = spelled_below(&data, &canon);
    let in_data = spelled.is_some();
    let canon = spelled.unwrap_or(canon);
    let at_data =
        |a: &Path| in_data && std::fs::canonicalize(a).is_ok_and(|c| same_place(&c, &data));
    let linked = || path.ancestors().take_while(|a| !at_data(a)).any(is_link);
    let through_link = || refuse(format!("passes through a link or junction; {ASK}"));
    let mut dirs = cfg.system_dirs.clone();
    if in_data {
        let inbox = cfg.inbox_path();
        let below = std::fs::canonicalize(&inbox)
            .ok()
            .filter(|i| !is_link(&inbox) && *i != canon)
            .and_then(|i| InboxPath::canonical(&i, &spelled_below(&i, &canon)?));
        if let Some(at) = below {
            // What moves is the file named, not one a link leads to.
            return match at {
                Ok(_) if linked() => Err(through_link()),
                Ok(at) => Ok(Place::Inbox(at)),
                Err(why) => Err(format!("`{given}` cannot be filed: {why}")),
            };
        }
        // Where the person keeps the data folder is their choice; the rules
        // count from there on.
        let why = match canon.strip_prefix(&data) {
            Ok(rel) if !rel.as_os_str().is_empty() => in_data_refusal(&shown(rel)),
            _ => Some("is the data folder; ask the person which file they mean".into()),
        };
        if let Some(why) = why {
            return Err(refuse(why));
        }
    } else {
        let canon_s = canon.to_string_lossy().into_owned();
        for (p, canonical) in [(given, false), (canon_s.as_str(), true)] {
            if let Some(why) = outside_path_refusal(p, canonical, &dirs) {
                return Err(refuse(why));
            }
        }
        if !dirs
            .profile
            .as_ref()
            .is_some_and(|h| within_by_identity(&canon, h))
            && let Some(why) = other_home_refusal(&shown(&canon), &dirs)
        {
            return Err(refuse(why));
        }
        if let Some(seg) = segments(&shown(&canon)) {
            dirs = for_path(&seg, &dirs);
        }
        if dirs.trees.iter().any(|t| within_by_identity(&canon, t)) {
            return Err(refuse(format!("lies in a system folder; {ASK}")));
        }
    }
    if linked() {
        return Err(through_link());
    }
    // Another europenny data folder, up to the own one.
    let holds = |a: &Path| match std::fs::symlink_metadata(a.join("_europenny")) {
        Ok(_) => true,
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    };
    if canon
        .ancestors()
        .skip(1)
        .take_while(|a| !(in_data && *a == data))
        .any(holds)
    {
        return Err(refuse(format!(
            "lies in the data folder of another europenny; {ASK}"
        )));
    }
    let meta = std::fs::symlink_metadata(&canon).map_err(gone)?;
    if !meta.is_file() {
        return Err(refuse(
            "is not a file; ask the person which file they mean".into(),
        ));
    }
    // A drive root carries both attributes itself, so it is left out.
    let hidden = |p: &Path| std::fs::symlink_metadata(p).is_ok_and(|m| hidden_or_system(&m));
    if hidden_or_system(&meta)
        || (cfg.system_dirs.hidden_folders
            && canon
                .ancestors()
                .skip(1)
                .take_while(|a| !(in_data && *a == data))
                .any(|a| a.parent().is_some() && hidden(a)))
    {
        return Err(refuse(format!(
            "is hidden or lies in a hidden folder; {ASK}"
        )));
    }
    if not_local(&meta) {
        return Err(refuse(
            "is a cloud file that is not on this machine yet; ask the person to open it once, then try again".into(),
        ));
    }
    Ok(Place::Outside(canon))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs() -> SystemDirs {
        SystemDirs {
            trees: vec![PathBuf::from("/etc"), PathBuf::from("D:/client")],
            every_appdata: true,
            hidden_folders: true,
            ..SystemDirs::default()
        }
    }

    /// Strings only: nothing here is opened.
    #[test]
    fn which_paths_are_filed_from_where_they_are() {
        for ok in [
            r"C:\Users\anna\Downloads\Rechnung 10.pdf",
            "C:/Users/anna/Desktop/scan.JPG",
            r"D:\Post\brief.eml",
            "/home/anna/Downloads/lease.pdf",
            "/Users/anna/Desktop/letter 10:30.png",
        ] {
            assert_eq!(outside_path_refusal(ok, false, &dirs()), None, "{ok}");
        }
        for (bad, why) in [
            (r"\\server\share\x.pdf", "network"),
            ("//server/share/x.pdf", "network"),
            (r"\\?\C:\x.pdf", "network"),
            (r"\\.\pipe\x.pdf", "network"),
            (r"C:\Users\anna\..\ben\x.pdf", "`..`"),
            (r"C:\", "drive root"),
            (r"C:\Windows\x.pdf", "Downloads or the Desktop"),
            (r"C:\Windows\x.txt", "system folder"),
            (r"C:\ProgramData\x.pdf", "system folder"),
            (r"C:\Users\anna\AppData\Local\x.pdf", "AppData"),
            (r"D:\client\x.txt", "system folder"),
            ("/etc/x.txt", "system folder"),
            (r"C:\Users\anna\.claude\x.txt", "hidden"),
            ("/home/anna/.ssh/key.txt", "hidden"),
            ("/home/anna/Downloads/.secret.txt", "hidden"),
            (r"C:\Users\anna\x.txt:stream.pdf", "plain path"),
            (r"C:\Users\anna\con.txt", "plain path"),
            (r"C:\Users\anna\Downloads \x.pdf", "plain path"),
            ("/home/anna/a\\b.pdf", "backslash"),
            ("/home/anna/a\nb.pdf", "control"),
            ("/home/anna/.ssh/scan.pdf", "Downloads or the Desktop"),
            ("/home/anna/notes.txt", "eml"),
            ("/home/anna/notes.md", "not an image"),
            ("/home/anna/page.html", "not an image"),
            ("/home/anna/id_rsa", "not an image"),
            (r"C:\Users\anna\wallet.kdbx", "not an image"),
        ] {
            let e = outside_path_refusal(bad, false, &dirs()).unwrap_or_default();
            assert!(e.contains(why), "{bad}: {e}");
        }
        // The canonical form of a local file is verbatim on Windows.
        assert_eq!(
            outside_path_refusal(r"\\?\C:\Users\anna\x.pdf", true, &dirs()),
            None
        );
        assert!(outside_path_refusal(r"\\?\UNC\server\s\x.pdf", true, &dirs()).is_some());
    }

    /// The cloud drives of macOS lie below ~/Library, which is refused.
    #[test]
    fn cloud_drives_below_library_are_allowed() {
        let d = SystemDirs {
            trees: vec![PathBuf::from("/Users/anna/Library")],
            cloud: vec![
                PathBuf::from("/Users/anna/Library/Mobile Documents"),
                PathBuf::from("/Users/anna/Library/CloudStorage"),
            ],
            ..dirs()
        };
        for (p, ok) in [
            (
                "/Users/anna/Library/Mobile Documents/com~apple~CloudDocs/a.pdf",
                true,
            ),
            ("/Users/anna/Library/CloudStorage/Drive-x/a.pdf", true),
            (
                "/Users/anna/Library/CloudStorage/Drive-x/.keys/a.pdf",
                false,
            ),
            ("/Users/anna/Library/Mail/a.pdf", false),
            ("/Users/anna/Library/a.pdf", false),
        ] {
            assert_eq!(outside_path_refusal(p, false, &d).is_none(), ok, "{p}");
        }
        #[cfg(not(windows))]
        assert_eq!(
            SystemDirs::from_vars(|k| (k == "HOME").then(|| "/Users/anna".into())).cloud,
            d.cloud
        );
    }

    #[test]
    fn other_peoples_homes_are_refused() {
        let with = |p: &str| SystemDirs {
            profile: Some(PathBuf::from(p)),
            ..dirs()
        };
        for (home, path, ok) in [
            (r"C:\Users\anna", r"C:\Users\anna\Downloads\a.pdf", true),
            (r"C:\Users\anna", r"C:\Users\ben\Downloads\a.pdf", false),
            (r"C:\Users\anna", r"C:\Users\Public\a.pdf", false),
            (r"C:\Users\anna", r"D:\Users\ben\a.pdf", false),
            (r"C:\Users\anna", r"D:\Post\a.pdf", true),
            ("/home/anna", "/home/ben/a.pdf", false),
            ("/home/anna", "/home/annabel/a.pdf", false),
            ("/home/anna", "/media/stick/a.pdf", true),
            ("/srv/people/anna", "/srv/people/ben/a.pdf", false),
            ("/srv/people/anna", "/srv/people/anna/a.pdf", true),
            ("/root", "/mnt/a.pdf", true),
            ("/root", "/home/ben/a.pdf", false),
        ] {
            let e = other_home_refusal(path, &with(home));
            assert_eq!(e.is_none(), ok, "{home} {path} {e:?}");
        }
        // Whose home it is cannot be told: refused.
        assert!(other_home_refusal("/home/anna/a.pdf", &dirs()).is_some());
    }

    #[test]
    fn absolute_is_decided_on_the_text() {
        for yes in ["/a", r"\a", "C:/a", r"c:\a", "C:a", "//s/x"] {
            assert!(is_absolute_text(yes), "{yes}");
        }
        for no in ["inbox/a.pdf", "a.pdf", "", "~/a.pdf", "1:x"] {
            assert!(!is_absolute_text(no), "{no}");
        }
    }
}
