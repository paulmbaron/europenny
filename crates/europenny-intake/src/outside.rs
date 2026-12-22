//! Originals filed from where they lie: Downloads, the Desktop, an
//! attachment saved to disk. Such a file is only ever read; the write
//! copies it into the vault and never moves, changes or deletes it.
//!
//! The places refused are those of the drop folders ([`crate::drop`]:
//! network and device paths, system folders, AppData), and, as a session
//! names the file, everything below a hidden folder or one whose name
//! starts with a dot (keys, credentials, the client's own configuration),
//! links and junctions on the way, cloud files that are not on this
//! machine, and the data folder outside its inbox.

use std::path::{Path, PathBuf};

use crate::config::IntakeConfig;
use crate::drop::{
    SystemDirs, is_drive, is_network_or_device, segments, strip_verbatim, system_refusal, within,
    within_by_identity,
};
use crate::inbox::FileKind;
use crate::index_scope::{hidden_or_system, not_local};
use crate::safety::{file_name_rules, is_link, shown};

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
    let network = || Some("is a network (UNC) or device path".to_string());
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
        return Some("holds control characters".into());
    }
    let Some(seg) = segments(p) else {
        return Some("contains `..`".into());
    };
    let drive = seg.first().is_some_and(|s| is_drive(s));
    let rest = if drive { &seg[1..] } else { &seg[..] };
    let Some(name) = rest.last() else {
        return Some("is a drive root".into());
    };
    if drive {
        // Windows names: no stream, no device, nothing Windows rewrites.
        if let Some(why) = rest.iter().find_map(|s| file_name_rules(s)) {
            return Some(format!("is not a plain path: {why}"));
        }
    } else if p.contains('\\') {
        return Some("holds a backslash".into());
    }
    if let Some(why) = system_refusal(&seg, dirs) {
        return Some(why);
    }
    if let Some(s) = rest.iter().find(|s| s.starts_with('.')) {
        return Some(format!(
            "is hidden or lies in a hidden folder (`{s}`), where keys and settings are kept"
        ));
    }
    if FileKind::of(name) == FileKind::Other {
        return Some(
            "is not an image, PDF, mail or text file; save it as a PDF, or put it into the inbox"
                .into(),
        );
    }
    None
}

/// Where an absolute path leads.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Place {
    /// Into the inbox: its path relative to the inbox, `/` between parts.
    Inbox(String),
    /// Outside the data folder, allowed: the canonical path.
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
        return Err(refuse("is a network (UNC) or device path".into()));
    }
    if !path.is_absolute() {
        return Err(refuse(
            "is not a full path on this system (give it as the system writes it, with the drive on Windows)".into(),
        ));
    }
    if segments(given).is_none() {
        return Err(refuse("contains `..`".into()));
    }
    let canon = std::fs::canonicalize(path)
        .map_err(|e| format!("`{given}` is not there or cannot be opened: {e}"))?;
    let canon_s = canon.to_string_lossy().into_owned();
    let data = std::fs::canonicalize(&cfg.data_dir)
        .map_err(|e| format!("the data folder {}: {e}", shown(&cfg.data_dir)))?;
    let in_data = match (segments(&shown(&canon)), segments(&shown(&data))) {
        (Some(c), Some(d)) => within(&c, &d),
        _ => false,
    };
    if in_data || within_by_identity(&canon, &data) {
        let inbox = cfg.inbox_path();
        let below = std::fs::canonicalize(&inbox)
            .ok()
            .filter(|_| !is_link(&inbox))
            .and_then(|i| canon.strip_prefix(i).ok().map(shown));
        return match below {
            Some(rel) if !rel.is_empty() => Ok(Place::Inbox(rel)),
            _ => Err(refuse(format!(
                "lies in the data folder but not in its inbox {}/",
                cfg.inbox_dir
            ))),
        };
    }
    for (p, canonical) in [(given, false), (canon_s.as_str(), true)] {
        if let Some(why) = outside_path_refusal(p, canonical, &cfg.system_dirs) {
            return Err(refuse(why));
        }
    }
    if let Some(l) = path.ancestors().find(|a| is_link(a)) {
        return Err(refuse(format!(
            "passes through a link or junction ({}); give the path of the file itself",
            shown(l)
        )));
    }
    if cfg
        .system_dirs
        .trees
        .iter()
        .any(|t| within_by_identity(&canon, t))
    {
        return Err(refuse("lies in a system folder".into()));
    }
    let meta = std::fs::symlink_metadata(&canon)
        .map_err(|e| format!("`{given}` is not there or cannot be opened: {e}"))?;
    if !meta.is_file() {
        return Err(refuse("is not a file".into()));
    }
    // A drive root carries both attributes itself, so it is left out.
    let hidden = |p: &Path| std::fs::symlink_metadata(p).is_ok_and(|m| hidden_or_system(&m));
    if hidden_or_system(&meta)
        || (cfg.system_dirs.hidden_folders
            && canon
                .ancestors()
                .skip(1)
                .any(|a| a.parent().is_some() && hidden(a)))
    {
        return Err(refuse("is hidden or lies in a hidden folder".into()));
    }
    if not_local(&meta) {
        return Err(refuse(
            "is a cloud file that is not on this machine yet; open it once, then try again".into(),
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
