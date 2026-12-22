//! Test helpers: the synthetic fixtures, temp copies of them and a digest of
//! a whole folder tree.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use europenny_bank::{Profile, Store, Transaction, parse_csv};

pub fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

/// Copy a folder tree.
pub fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let target = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_tree(&e.path(), &target);
        } else {
            std::fs::copy(e.path(), &target).unwrap();
        }
    }
}

/// Make `link` a directory junction (Windows) or symlink to `target`; true
/// when it was made. Both paths lie in a test's temporary folder.
pub fn dir_link(link: &Path, target: &Path) -> bool {
    #[cfg(windows)]
    {
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link.to_string_lossy().replace('/', "\\"))
            .arg(target.to_string_lossy().replace('/', "\\"))
            .output()
            .is_ok_and(|o| o.status.success())
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (link, target);
        false
    }
}

/// A temporary folder with no link on its path: on macOS the system's temp
/// folder lies under `/var`, a link to `/private/var`, and a drop folder
/// under a link is refused. Windows keeps the plain path (a canonical path
/// there carries the verbatim prefix).
pub fn tempdir() -> tempfile::TempDir {
    if cfg!(windows) {
        return tempfile::tempdir().unwrap();
    }
    let base = std::fs::canonicalize(std::env::temp_dir()).unwrap();
    tempfile::tempdir_in(base).unwrap()
}

/// Mark `root` as a data folder europenny is in use in: only such a one is
/// written into.
pub fn used(root: &Path) {
    std::fs::create_dir_all(root.join("_europenny/index")).unwrap();
}

/// A temp copy of `fixtures/data` with `fixtures/intake/eingang` as its inbox.
pub fn data_copy() -> tempfile::TempDir {
    let tmp = tempdir();
    copy_tree(&fixtures().join("data"), tmp.path());
    copy_tree(
        &fixtures().join("intake").join("eingang"),
        &tmp.path().join("eingang"),
    );
    tmp
}

/// A synthetic draft from `fixtures/intake/drafts`.
pub fn draft(name: &str) -> String {
    std::fs::read_to_string(fixtures().join("intake").join("drafts").join(name)).unwrap()
}

/// Every path under `root` (folders too) with the SHA-256 of each file's
/// content: equal digests mean a byte-identical tree. The write lock and
/// its holder file at the root are europenny's own and hold no data; they are
/// left out.
pub fn tree_digest(root: &Path) -> BTreeMap<String, String> {
    let mut out = tree_digest_all(root);
    out.remove(crate::lock::LOCK_FILE);
    out.remove(crate::lock::HOLDER_FILE);
    // The run log and the digest marker are europenny's records, not data.
    out.remove(crate::journal::JOURNAL_FILE);
    out.remove(crate::digest::MARKER_FILE);
    if !out
        .keys()
        .any(|k| k.starts_with("_europenny/") && k != "_europenny/")
    {
        out.remove("_europenny/");
    }
    out
}

/// [`tree_digest`] including everything.
pub fn tree_digest_all(root: &Path) -> BTreeMap<String, String> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        entries.sort();
        for p in entries {
            let rel = p
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let meta = std::fs::symlink_metadata(&p).unwrap();
            if meta.file_type().is_symlink() || crate::safety::is_link(&p) {
                // Links (and junctions) are recorded, never followed.
                out.insert(format!("{rel}@"), String::new());
            } else if meta.is_dir() {
                out.insert(format!("{rel}/"), String::new());
                walk(root, &p, out);
            } else if rel == crate::lock::LOCK_FILE {
                // Held files cannot be read on Windows; it holds no data.
                out.insert(rel, String::new());
            } else {
                out.insert(rel, europenny_facts::sha256_file(&p).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

/// A directory junction `link` pointing at `target` (Windows).
#[cfg(windows)]
pub fn junction(link: &Path, target: &Path) {
    let out = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link.to_string_lossy().replace('/', "\\"))
        .arg(target.to_string_lossy().replace('/', "\\"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The bookings of both synthetic bank exports.
pub fn fixture_bookings() -> Vec<Transaction> {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("europenny.db");
    let profile = Profile::load(&fixtures().join("bank/profiles/musterbank-west.toml")).unwrap();
    let mut store = Store::open(&db).unwrap();
    for (name, at) in [
        (
            "musterbank-west-2025-10-to-2026-08.csv",
            "2026-09-01T07:00:00Z",
        ),
        (
            "musterbank-west-2026-07-to-2026-11.csv",
            "2026-12-01T07:00:00Z",
        ),
    ] {
        let bytes = std::fs::read(fixtures().join("bank").join(name)).unwrap();
        let rows = parse_csv(&bytes, &profile).unwrap();
        store.import(&rows, name, at).unwrap();
    }
    store.transactions(None, None).unwrap()
}
