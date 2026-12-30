//! Files used from where they lie: Downloads, the Desktop, an attachment
//! saved to disk, another folder of the data folder. Such a file is only ever
//! read, never moved, changed or deleted: a sheet copies its original into
//! the vault, an index entry says where the file lies ([`entry_file`]).
//!
//! As an original of a sheet: images, PDF and mail only; for an index entry
//! any document. The places refused are those of the drop folders
//! ([`crate::drop`]: network and device paths, system folders, AppData), and,
//! as a session names the file, everything below a hidden folder or one whose
//! name starts with a dot (keys, credentials, the client's own
//! configuration), other people's homes, another europenny data folder, links
//! and junctions on the way, and cloud files that are not on this machine. The
//! one exception: a sheet takes an original from the client's uploads folder
//! ([`upload_in`]); an index entry describes a copy of it instead. In
//! the data folder itself, europenny's own folder is refused, and by the
//! write what is filed already or belongs to a sheet.
//!
//! Every refusal ends with a next step for the session, which mostly asks the
//! person, and never says how to get round the rule.

use std::path::{Path, PathBuf};

use europenny_facts::entry_location;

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

/// The next step for an entry of a file in the client's uploads folder.
const COPY_UPLOAD: &str = "lies in the client's uploads folder, which the client may clear. Copy it (do not move it) into the folder of the data folder it belongs to, under a name that says what it is, and describe the copy; a formal paper goes in by intake_guide";

/// Extensions of documents: what holds knowledge by itself. The one list,
/// also for what the chats worked on.
const DOCUMENTS: [&str; 32] = [
    "pdf", "md", "markdown", "txt", "rtf", "doc", "docx", "docm", "odt", "pages", "tex", "epub",
    "xls", "xlsx", "xlsm", "xlsb", "ods", "numbers", "csv", "tsv", "ppt", "pptx", "odp", "html",
    "htm", "eml", "msg", "ics", "vcf", "ipynb", "rst", "org",
];
/// Extensions of pictures.
const PICTURES: [&str; 11] = [
    "png", "jpg", "jpeg", "gif", "bmp", "webp", "heic", "heif", "tif", "tiff", "ico",
];

/// The extension of the file at `path`, in lower case; `None` without one.
pub(crate) fn extension(path: &str) -> Option<String> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    name.rsplit_once('.').map(|(_, x)| x.to_lowercase())
}

/// True for the name of a document (a letter, a note, a table, a mail). A
/// pure decision on the extension.
pub fn is_document(path: &str) -> bool {
    extension(path).is_some_and(|x| DOCUMENTS.contains(&x.as_str()))
}

/// True for the name of a picture. A pure decision on the extension.
pub fn is_picture(path: &str) -> bool {
    extension(path).is_some_and(|x| PICTURES.contains(&x.as_str()))
}

/// What a file is taken for, which decides on the kinds let in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TakenFor {
    /// An original of a sheet.
    Sheet,
    /// A file an index entry describes where it lies.
    Entry,
}

/// Why the file name `name` is of no kind taken from outside the inbox.
fn kind_refusal(name: &str, what: TakenFor) -> Option<String> {
    match what {
        TakenFor::Sheet => (!matches!(
            FileKind::of(name),
            FileKind::Image | FileKind::Pdf | FileKind::Mail
        ))
        .then(|| {
            "is not an image, PDF or mail file (jpg, jpeg, png, webp, heic, heif, tif, tiff, pdf, eml, msg); ask the person for the paper as a PDF or a photo".to_string()
        }),
        TakenFor::Entry => (!is_document(name) && !is_picture(name)).then(|| {
            "is no document (pdf, docx, xlsx, csv, md, txt, html, eml, a picture and the like); programs, archives, keys and settings are not described".to_string()
        }),
    }
}

/// Why a path with these folder and file names is hidden by a dot.
fn dot_refusal(names: &[String]) -> Option<String> {
    let s = names.iter().find(|s| s.starts_with('.'))?;
    Some(format!(
        "is hidden or lies in a hidden folder (`{s}`), where keys and settings are kept; {ASK}"
    ))
}

/// The client's folder in which the path of these segments names a file that
/// the client stored when the person sent it into a chat (a photo from the
/// phone): exactly `<client>/uploads/<session uuid>/<name>`, the client's
/// folder being `<home>/.claude` or what `CLAUDE_CONFIG_DIR` names. That is
/// the person's own paper in a hidden folder, so it alone is let past the
/// dot rule; everything else there (settings, keys, transcripts) stays
/// refused. A pure decision.
fn upload_in(seg: &[String], dirs: &SystemDirs) -> Option<Vec<String>> {
    let [client @ .., uploads, session, name] = seg else {
        return None;
    };
    let uuid = session.len() == 36
        && session.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        });
    if uploads != "uploads" || !uuid || name.starts_with('.') {
        return None;
    }
    let own = |p: &Option<PathBuf>| p.as_ref().and_then(|p| segments(&shown(p)));
    let usual = own(&dirs.profile).map(|mut h| {
        h.push(".claude".into());
        h
    });
    [own(&dirs.client), usual]
        .into_iter()
        .flatten()
        .find(|c| c == client)
}

/// `dirs` for a path of these segments: below a cloud drive the trees
/// that hold the drive itself (`~/Library`) do not count, nor, for an
/// upload, those that hold the folder `CLAUDE_CONFIG_DIR` names.
fn for_path(seg: &[String], dirs: &SystemDirs) -> SystemDirs {
    let mut d = dirs.clone();
    let named = dirs.client.as_ref().and_then(|p| segments(&shown(p)));
    if let Some(c) = dirs
        .cloud
        .iter()
        .filter_map(|c| segments(&shown(c)))
        .find(|c| within(seg, c))
        .or_else(|| upload_in(seg, dirs).filter(|c| named.as_ref() == Some(c)))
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
    path_refusal(path, canonical, dirs, TakenFor::Sheet)
}

/// [`outside_path_refusal`] for a file taken for `what`. A pure decision.
pub(crate) fn path_refusal(
    path: &str,
    canonical: bool,
    dirs: &SystemDirs,
    what: TakenFor,
) -> Option<String> {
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
    // An upload is let past the dot rule; an entry of it is refused by
    // [`locate_for`], once every other check has passed.
    dot_refusal(rest)
        .filter(|_| upload_in(&seg, dirs).is_none())
        .or_else(|| kind_refusal(name, what))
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
fn in_data_refusal(rel: &str, what: TakenFor) -> Option<String> {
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
    dot_refusal(&seg).or_else(|| kind_refusal(seg.last().map_or("", String::as_str), what))
}

/// Where an absolute path leads.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Place {
    /// Into the inbox.
    Inbox(InboxPath),
    /// Anywhere else, allowed: the canonical path.
    Outside(PathBuf),
}

/// Check the absolute path `given` of an original of a sheet against every
/// rule. Reads names and attributes only, never content, and changes nothing.
pub(crate) fn locate(cfg: &IntakeConfig, given: &str) -> Result<Place, String> {
    locate_for(cfg, given, TakenFor::Sheet)
}

/// The file outside the data folder that an entry at the absolute path
/// `given` describes, as the disk spells its path (forward slashes), by the
/// rules of [`locate`]; or why it may not have one. It needs the person: a
/// run without them neither names such files nor reads them.
pub(crate) fn entry_file(cfg: &IntakeConfig, given: &str) -> Result<String, String> {
    if !cfg.person_present {
        return Err(format!(
            "`{given}` lies outside the data folder; such a file is described only in a chat with the person (this is a read-only or unattended server, or a reading run): leave it for one"
        ));
    }
    let at = match locate_for(cfg, given, TakenFor::Entry)? {
        Place::Inbox(at) => {
            return Err(format!(
                "`{given}` waits in the inbox ({}); file it with the intake (intake_guide)",
                at.rel(&cfg.inbox_dir)
            ));
        }
        Place::Outside(at) => at,
    };
    let data = std::fs::canonicalize(&cfg.data_dir).map_err(|e| format!("the data folder: {e}"))?;
    if let Some(p) = spelled_below(&data, &at) {
        let rel = p.strip_prefix(&data).map(shown).unwrap_or_default();
        return Err(format!(
            "`{given}` lies in the data folder; its path is `{rel}`"
        ));
    }
    let at = shown(&at);
    match entry_location(&at) {
        Some(_) => Ok(at),
        None => Err(format!(
            "`{given}` has a name that no entry can carry; {ASK}"
        )),
    }
}

/// The drive an absolute path (forward slashes) lies on, or the folder where
/// a Unix system mounts another, and the rest. A pure decision on the text.
pub(crate) fn drive_of(path: &str) -> (&str, &str) {
    let below = match path {
        p if p.starts_with("/run/media/") => 4,
        p if p.starts_with("/media/") => 3,
        p if p.starts_with("/Volumes/") || p.starts_with("/mnt/") => 2,
        _ => 0,
    };
    let mut at = path.match_indices('/').map(|(i, _)| i + 1);
    let end = at.clone().nth(below).or_else(|| at.next()).unwrap_or(0);
    path.split_at(end)
}

/// Whether the drive ([`drive_of`]) is there: a folder drives are mounted at
/// may stay behind, empty.
pub(crate) fn drive_there(drive: &str) -> bool {
    match drive.matches('/').count() {
        0 | 1 => std::fs::metadata(drive).is_ok(),
        _ => std::fs::read_dir(drive).is_ok_and(|mut d| d.next().is_some()),
    }
}

/// [`locate`] for a file taken for `what`.
pub(crate) fn locate_for(cfg: &IntakeConfig, given: &str, what: TakenFor) -> Result<Place, String> {
    let given = given.trim();
    let how = match what {
        TakenFor::Sheet => "filed from",
        TakenFor::Entry => "described",
    };
    let refuse = |why: String| format!("`{given}` cannot be {how} where it is: it {why}");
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
            Ok(rel) if !rel.as_os_str().is_empty() => in_data_refusal(&shown(rel), what),
            _ => Some("is the data folder; ask the person which file they mean".into()),
        };
        if let Some(why) = why {
            return Err(refuse(why));
        }
    } else {
        let canon_s = canon.to_string_lossy().into_owned();
        for (p, canonical) in [(given, false), (canon_s.as_str(), true)] {
            if let Some(why) = path_refusal(p, canonical, &dirs, what) {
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
    if what == TakenFor::Entry
        && segments(&shown(&canon)).is_some_and(|s| upload_in(&s, &cfg.system_dirs).is_some())
    {
        return Err(refuse(COPY_UPLOAD.into()));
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

    const SESSION: &str = "0a1b2c3d-4e5f-6789-abcd-ef0123456789";

    /// Strings only: nothing here is opened.
    #[test]
    fn uploads_of_the_client_are_the_one_exception() {
        // `{u}` stands for `uploads/<session uuid>` in the paths below.
        let at = |p: &str| {
            let sep = if p.contains('\\') { '\\' } else { '/' };
            p.replace("{u}", &format!("uploads{sep}{SESSION}"))
        };
        for (home, client, ok) in [
            (
                r"C:\Users\anna",
                r"D:\client",
                vec![
                    r"C:\Users\anna\.claude\{u}\1f2e3d4c-IMG 1.jpg",
                    "C:/Users/anna/.claude/{u}/scan.pdf",
                    r"D:\client\{u}\scan.pdf",
                ],
            ),
            (
                "/home/anna",
                "/home/anna/.config/client",
                vec![
                    "/home/anna/.claude/{u}/scan.pdf",
                    "/home/anna/.config/client/{u}/scan.pdf",
                ],
            ),
        ] {
            let d = SystemDirs {
                profile: Some(PathBuf::from(home)),
                client: Some(PathBuf::from(client)),
                trees: vec![PathBuf::from(client), PathBuf::from("/home/anna/.config")],
                ..dirs()
            };
            for p in ok {
                let p = at(p);
                for what in [TakenFor::Sheet, TakenFor::Entry] {
                    assert_eq!(path_refusal(&p, false, &d, what), None, "{p}");
                }
            }
        }
        let d = SystemDirs {
            profile: Some(PathBuf::from(r"C:\Users\anna")),
            client: Some(PathBuf::from(r"D:\client")),
            ..dirs()
        };
        let canonical = at(r"\\?\C:\Users\anna\.claude\{u}\scan.pdf");
        assert_eq!(outside_path_refusal(&canonical, true, &d), None);
        if cfg!(windows) {
            let mixed = at(r"c:\USERS\Anna\.Claude\{u}\SCAN.PDF")
                .replace("uploads", "Uploads")
                .replace("abcd", "ABCD");
            assert_eq!(outside_path_refusal(&mixed, false, &d), None, "{mixed}");
        }
        let unix = SystemDirs {
            profile: Some(PathBuf::from("/home/anna")),
            ..dirs()
        };
        for (dirs, bad) in [
            (&d, r"C:\Users\anna\.claude\x.pdf"),
            (&d, r"C:\Users\anna\.claude\uploads\x.pdf"),
            (&d, r"C:\Users\anna\.claude\uploads\notes\x.pdf"),
            (&d, r"C:\Users\anna\.claude\projects\p\x.pdf"),
            (&d, r"C:\Users\anna\.claude\projects\{u}\x.pdf"),
            (&d, r"C:\Users\anna\.claude\{u}\deeper\x.pdf"),
            (&d, r"C:\Users\anna\.claude\{u}\.x.pdf"),
            (&d, r"C:\Users\anna\.claude\{u}\..\x.pdf"),
            (&d, r"C:\Users\anna\.claude\{u}\x.pdf:s.pdf"),
            (&d, r"C:\Users\ben\.claude\{u}\x.pdf"),
            (&d, r"C:\Users\anna\.secret\.claude\{u}\x.pdf"),
            (&d, r"C:\Users\anna\sub\.claude\{u}\x.pdf"),
            (&d, r"C:\Users\anna\.codex\{u}\x.pdf"),
            (&d, r"C:\Users\anna\.claude\projects\{s}\x.pdf"),
            (&d, r"C:\Users\anna\.claude\uploads-old\{s}\x.pdf"),
            (&d, r"D:\client\x.pdf"),
            (&d, r"D:\client\projects\{u}\x.pdf"),
            (&d, r"\\server\share\.claude\{u}\x.pdf"),
            (&d, r"\\?\UNC\server\share\.claude\{u}\x.pdf"),
            (&unix, "/home/anna/.claude/x.pdf"),
            (&unix, "/home/anna/.claude/uploads/x.pdf"),
            (&unix, "/home/anna/.claude/{u}/a/x.pdf"),
            (&unix, "/home/ben/.claude/{u}/x.pdf"),
            (&unix, "/home/anna/.secret/.claude/{u}/x.pdf"),
            (&unix, "//server/.claude/{u}/x.pdf"),
            (&dirs(), "/home/anna/.claude/{u}/x.pdf"),
        ] {
            let bad = at(bad).replace("{s}", SESSION);
            for what in [TakenFor::Sheet, TakenFor::Entry] {
                for canonical in [false, true] {
                    let said = path_refusal(&bad, canonical, dirs, what);
                    assert!(said.is_some(), "{bad}");
                }
            }
        }
        // A session folder is a uuid, not something like one.
        for session in [
            "0a1b2c3d-4e5f-6789-abcd-ef012345678",
            "0a1b2c3d-4e5f-6789-abcd-ef01234567890",
            "0a1b2c3d-4e5f-6789-abcd-ef012345678g",
            "0a1b2c3d4-e5f-6789-abcd-ef0123456789",
        ] {
            let p = format!("/home/anna/.claude/uploads/{session}/x.pdf");
            assert!(outside_path_refusal(&p, false, &unix).is_some(), "{p}");
        }
        // The kinds of a sheet stay what they were.
        let text = at("/home/anna/.claude/{u}/x.txt");
        let said = outside_path_refusal(&text, false, &unix).unwrap_or_default();
        assert!(said.contains("not an image"), "{said}");
        // The client's folder is known from the environment, as a tree too.
        let set = if cfg!(windows) {
            r"D:\client"
        } else {
            "/srv/client"
        };
        let d = SystemDirs::from_vars(|k| (k == "CLAUDE_CONFIG_DIR").then(|| set.into()));
        assert_eq!(d.client, Some(PathBuf::from(set)));
        assert!(d.trees.contains(&PathBuf::from(set)));
    }

    #[test]
    fn a_path_is_split_at_its_drive() {
        for (path, drive, rest) in [
            ("C:/Users/x/a.pdf", "C:/", "Users/x/a.pdf"),
            ("/home/x/a.pdf", "/", "home/x/a.pdf"),
            ("/Volumes/Stick/a/b.pdf", "/Volumes/Stick/", "a/b.pdf"),
            ("/mnt/stick/a.pdf", "/mnt/stick/", "a.pdf"),
            ("/media/ann/stick/a.pdf", "/media/ann/stick/", "a.pdf"),
            (
                "/run/media/ann/stick/a.pdf",
                "/run/media/ann/stick/",
                "a.pdf",
            ),
            ("/mnt/a.pdf", "/", "mnt/a.pdf"),
        ] {
            assert_eq!(drive_of(path), (drive, rest), "{path}");
        }
        let tmp = tempfile::tempdir().unwrap();
        let at = format!("{}/", shown(tmp.path()));
        assert!(!drive_there(&at));
        std::fs::write(tmp.path().join("a"), "a").unwrap();
        assert!(drive_there(&at));
        assert!(!drive_there(&format!("{at}none/")));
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
