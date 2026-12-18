//! Names and paths that a session sends must never lead outside the data
//! folder. Names are checked as text first (no separators, no `..`, no drive
//! letters, no reserved Windows names); paths are then resolved with
//! `canonicalize`, which follows symlinks and junctions, and must still lie
//! inside the expected folder. Links themselves are refused as originals and
//! as folders the intake writes into.

use std::path::{Component, Path, PathBuf};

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
    if !moneypenny_facts::valid_key(id) {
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

#[cfg(test)]
mod tests {
    use super::*;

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
            "_moneypenny",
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
}
