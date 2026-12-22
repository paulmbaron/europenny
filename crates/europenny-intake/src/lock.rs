//! One write at a time per data folder, held by the operating system.
//!
//! A write, a recovery, an edit (review, deadline done) and a pull open the
//! lock file in the data folder and hold an exclusive OS lock on it
//! (`File::try_lock`: `LockFileEx` on Windows, `flock` on Unix) until they
//! end. The operating system releases the lock when the file handle closes,
//! which includes the process dying: a crashed write never blocks the next
//! one, and a live write can never be taken over. A second writer waits up
//! to [`LOCK_WAIT`] for the first to finish, then is refused.
//!
//! The lock file itself stays in the data folder and holds no data: it is
//! created exclusively when missing and only ever opened for reading, and a
//! name that holds data or is a link is refused, so no other file is opened
//! for writing or locked through it. On Windows it is opened without delete
//! sharing, so it cannot be deleted or renamed while held. Where that cannot
//! be prevented, [`WriteLock::verify`] checks that the path still names the
//! locked file; a write and a recovery call it before they act and stop
//! cleanly otherwise. A small holder file next to it names the id of the
//! write holding the lock, for the message a second write gets (a locked
//! file cannot be read by another process on Windows); it is written as a
//! new file renamed into place, never through the old name.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The lock file, directly in the data folder. Hidden: no loader reads it.
pub(crate) const LOCK_FILE: &str = ".europenny-write.lock";
/// Names the id of the write that holds the lock.
pub(crate) const HOLDER_FILE: &str = ".europenny-write.holder";
/// How long a writer waits for a running one before it is refused.
pub(crate) const LOCK_WAIT: Duration = Duration::from_secs(2);

/// Held while a write or recovery runs; the OS lock ends when it is dropped
/// or the process ends.
#[derive(Debug)]
pub(crate) struct WriteLock {
    file: File,
    path: PathBuf,
}

/// The message of a refused writer starts with this.
pub(crate) const BUSY: &str = "another europenny write is running";

/// Why the name `path` cannot be the lock file, from its metadata (not
/// following a link): it must be a regular file that holds no data. A lock
/// file is always empty, so a name that holds bytes is a paper or another
/// file that took the name (a hard link, say), and is never locked. A pure
/// decision on the metadata.
fn lock_file_problem(meta: &std::fs::Metadata) -> Option<&'static str> {
    if meta.file_type().is_symlink() {
        Some("is a link")
    } else if !meta.is_file() {
        Some("is not a regular file")
    } else if meta.len() != 0 {
        Some("holds data, so it is not europenny's empty lock file")
    } else {
        None
    }
}

/// Open the lock file for reading only: it is created empty when missing
/// (exclusively, so an existing file is never opened for writing) and then
/// opened read-only; the OS lock needs no write access. A name that is a
/// link, not a regular file or not empty is refused, so nothing else is
/// ever locked. On Windows without delete sharing: while any handle is
/// open, the file cannot be deleted or renamed.
fn open_lock(path: &Path) -> std::io::Result<File> {
    match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(f) => drop(f),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let meta = std::fs::symlink_metadata(path)?;
    if let Some(why) = lock_file_problem(&meta) {
        return Err(std::io::Error::other(why));
    }
    let mut o = OpenOptions::new();
    o.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ | FILE_SHARE_WRITE, no FILE_SHARE_DELETE;
        // FILE_FLAG_OPEN_REPARSE_POINT: a link is opened as itself.
        o.share_mode(0x1 | 0x2).custom_flags(0x0020_0000);
    }
    let f = o.open(path)?;
    // Checked again on the opened handle: the name may have changed since.
    let m = f.metadata()?;
    if let Some(why) = lock_file_problem(&m) {
        return Err(std::io::Error::other(why));
    }
    // One name only: a lock file that is a hard link of another file is not
    // europenny's own.
    if let Some(why) = crate::safety::write_through_problem(
        m.file_type().is_symlink(),
        m.is_file(),
        crate::safety::link_count(&f),
    ) {
        return Err(std::io::Error::other(why));
    }
    Ok(f)
}

/// The id of the write holding the lock, as its holder file says.
fn holder(data_dir: &Path) -> String {
    std::fs::read_to_string(data_dir.join(HOLDER_FILE))
        .ok()
        .and_then(|t| {
            t.lines()
                .find_map(|l| l.strip_prefix("id ").map(|s| s.trim().to_string()))
        })
        .unwrap_or_default()
}

/// True while another handle holds the lock: a write is running. Takes a
/// shared lock for an instant when it is free; a writer arriving in that
/// instant waits ([`LOCK_WAIT`]) instead of being refused.
pub(crate) fn write_running(data_dir: &Path) -> bool {
    let path = data_dir.join(LOCK_FILE);
    if !path.is_file() {
        return false;
    }
    let Ok(f) = OpenOptions::new().read(true).open(&path) else {
        // Opened by a writer without the sharing we ask for: running.
        return true;
    };
    matches!(f.try_lock_shared(), Err(TryLockError::WouldBlock))
}

impl WriteLock {
    /// Take the lock for a write of `id` (`None` for a recovery), waiting
    /// up to [`LOCK_WAIT`] for a running write. Refused with a message that
    /// starts with [`BUSY`] when it does not finish in time, and for a data
    /// folder that is not set up ([`crate::config::Folders::known`]).
    pub(crate) fn acquire(data_dir: &Path, id: Option<&str>) -> Result<WriteLock, String> {
        Self::acquire_within(data_dir, id, LOCK_WAIT)
    }

    /// [`WriteLock::acquire`] with another wait.
    pub(crate) fn acquire_within(
        data_dir: &Path,
        id: Option<&str>,
        wait: Duration,
    ) -> Result<WriteLock, String> {
        // Before anything is written, the lock file included.
        crate::config::Folders::known(data_dir)?;
        let lock = Self::take(data_dir, id, wait)?;
        crate::config::follow_table(data_dir);
        Ok(lock)
    }

    /// The lock for set-up, which gives a data folder its names, and for a
    /// folder that is no data folder (a bank store elsewhere).
    pub(crate) fn for_set_up(dir: &Path) -> Result<WriteLock, String> {
        Self::take(dir, None, LOCK_WAIT)
    }

    fn take(data_dir: &Path, id: Option<&str>, wait: Duration) -> Result<WriteLock, String> {
        let path = data_dir.join(LOCK_FILE);
        let start = Instant::now();
        loop {
            let file = match open_lock(&path) {
                Ok(f) => f,
                // Windows: a sharing violation while a handle without our
                // sharing is open counts as busy, the same as a held lock.
                Err(e) if e.raw_os_error() == Some(32) && start.elapsed() < wait => {
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
                Err(e) if e.raw_os_error() == Some(32) => return Err(busy(data_dir, id)),
                Err(e) if e.kind() == std::io::ErrorKind::Other && e.raw_os_error().is_none() => {
                    return Err(format!(
                        "the write lock {LOCK_FILE} in the data folder {e}; nothing was changed - it was not opened for writing; move that file away so europenny can make its own"
                    ));
                }
                Err(e) => {
                    return Err(format!(
                        "cannot open the write lock {LOCK_FILE} in the data folder: {e}; check that the data folder is writable"
                    ));
                }
            };
            match file.try_lock() {
                Ok(()) => {
                    // Best effort: only messages read it. A new file renamed
                    // into place: whatever the name held before (a hard
                    // link to a paper, say) keeps its content.
                    let text = format!(
                        "id {}\npid {}\n",
                        id.unwrap_or_default(),
                        std::process::id()
                    );
                    let _ = crate::safety::replace_with_new_file(
                        &data_dir.join(HOLDER_FILE),
                        text.as_bytes(),
                        || Ok(()),
                    );
                    return Ok(WriteLock { file, path });
                }
                Err(TryLockError::WouldBlock) if start.elapsed() < wait => {
                    drop(file);
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(TryLockError::WouldBlock) => return Err(busy(data_dir, id)),
                Err(TryLockError::Error(e)) => {
                    return Err(format!(
                        "cannot lock the write lock {LOCK_FILE} in the data folder: {e}; check that the data folder is writable"
                    ));
                }
            }
        }
    }

    /// Check that the lock path still names the file this lock holds: on
    /// Windows it cannot be deleted or renamed while held; elsewhere it is
    /// compared by device and inode. An error means another writer may run
    /// beside this one: stop before acting.
    pub(crate) fn verify(&self, at: &str) -> Result<(), String> {
        #[cfg(test)]
        if crate::write::faults::hit(&format!("lockgone:{at}")) {
            return Err(lock_gone());
        }
        let _ = at;
        let on_disk = std::fs::symlink_metadata(&self.path).map_err(|_| lock_gone())?;
        let held = self.file.metadata().map_err(|_| lock_gone())?;
        if !on_disk.is_file() || !same_file(&on_disk, &held) {
            return Err(lock_gone());
        }
        Ok(())
    }
}

fn lock_gone() -> String {
    format!(
        "the write lock {LOCK_FILE} was removed or replaced while this write held it, so another writer may be running; stopped before acting - check the data folder, then run intake_recover"
    )
}

#[cfg(unix)]
fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    // Windows: the held file cannot be deleted or renamed (no delete
    // sharing), so the path still names it; compare what std exposes.
    a.len() == b.len() && a.is_file() == b.is_file()
}

fn busy(data_dir: &Path, id: Option<&str>) -> String {
    let other = holder(data_dir);
    match id {
        Some(i) if !i.is_empty() && i == other => format!(
            "{BUSY}: another write of this id (`{}`) is in progress or completed; nothing was changed - when it has finished, check the inbox and the sheet before writing again",
            europenny_facts::one_line(i)
        ),
        _ => format!(
            "{BUSY} in this data folder; nothing was changed - try again when it has finished"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Duration = Duration::ZERO;

    #[test]
    fn one_write_at_a_time() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        crate::testutil::used(root);
        assert!(!write_running(root));
        let a = WriteLock::acquire(root, Some("2026-01-01-a")).unwrap();
        assert!(root.join(LOCK_FILE).exists());
        assert!(write_running(root));
        a.verify("test").unwrap();
        let e = WriteLock::acquire_within(root, Some("2026-01-01-a"), NOW).unwrap_err();
        assert!(
            e.contains("another write of this id (`2026-01-01-a`) is in progress or completed"),
            "{e}"
        );
        let e = WriteLock::acquire_within(root, Some("2026-01-01-b"), NOW).unwrap_err();
        assert!(e.starts_with(BUSY), "{e}");
        let e = WriteLock::acquire_within(root, None, NOW).unwrap_err();
        assert!(e.starts_with(BUSY), "{e}");
        // The probe does not take the lock away.
        assert!(write_running(root));
        a.verify("test").unwrap();
        drop(a);
        assert!(!write_running(root));
        // Released on drop; the file stays, holding no data.
        let b = WriteLock::acquire(root, None).unwrap();
        drop(b);
        assert!(root.join(LOCK_FILE).exists());
        assert_eq!(std::fs::metadata(root.join(LOCK_FILE)).unwrap().len(), 0);
        // An old lock file left by anything is no obstacle: only a held lock counts.
        let f = File::options()
            .write(true)
            .open(root.join(LOCK_FILE))
            .unwrap();
        f.set_modified(std::time::SystemTime::UNIX_EPOCH).unwrap();
        drop(f);
        WriteLock::acquire(root, Some("x")).unwrap();
    }

    /// Reviewer probe: the holder name and the lock name as hard links to
    /// papers outside the data folder. Taking the lock changes neither.
    #[test]
    fn lock_and_holder_never_write_through_a_hard_link() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("data");
        crate::testutil::used(&root);
        let paper = tmp.path().join("model-paper");
        std::fs::write(&paper, "SYNTHETIC PAPER").unwrap();
        std::fs::hard_link(&paper, root.join(HOLDER_FILE)).unwrap();
        let a = WriteLock::acquire(&root, Some("2026-01-01-a")).unwrap();
        assert_eq!(std::fs::read_to_string(&paper).unwrap(), "SYNTHETIC PAPER");
        assert!(
            std::fs::read_to_string(root.join(HOLDER_FILE))
                .unwrap()
                .starts_with("id 2026-01-01-a\n")
        );
        drop(a);
        // A lock name that holds data is never opened for writing or locked.
        let other = tmp.path().join("data2");
        crate::testutil::used(&other);
        let paper2 = tmp.path().join("model-paper-2");
        std::fs::write(&paper2, "SYNTHETIC PAPER").unwrap();
        std::fs::hard_link(&paper2, other.join(LOCK_FILE)).unwrap();
        let e = WriteLock::acquire_within(&other, None, NOW).unwrap_err();
        assert!(e.contains("holds data"), "{e}");
        assert_eq!(std::fs::read_to_string(&paper2).unwrap(), "SYNTHETIC PAPER");
        assert!(!other.join(HOLDER_FILE).exists());
        // An empty lock name with a second name (a hard link of an empty
        // file elsewhere) is not europenny's own: refused, not locked.
        let third = tmp.path().join("data3");
        crate::testutil::used(&third);
        let empty = tmp.path().join("model-empty");
        std::fs::write(&empty, "").unwrap();
        std::fs::hard_link(&empty, third.join(LOCK_FILE)).unwrap();
        let e = WriteLock::acquire_within(&third, None, NOW).unwrap_err();
        assert!(e.contains("names"), "{e}");
        assert!(!third.join(HOLDER_FILE).exists());
        assert_eq!(std::fs::metadata(&empty).unwrap().len(), 0);
    }

    /// The lock file's metadata decides: a pure decision.
    #[test]
    fn only_an_empty_regular_file_is_a_lock_file() {
        let tmp = tempfile::tempdir().unwrap();
        let empty = tmp.path().join("empty");
        std::fs::write(&empty, "").unwrap();
        let full = tmp.path().join("full");
        std::fs::write(&full, "x").unwrap();
        let meta = |p: &Path| std::fs::symlink_metadata(p).unwrap();
        assert_eq!(lock_file_problem(&meta(&empty)), None);
        assert!(lock_file_problem(&meta(&full)).is_some());
        assert!(lock_file_problem(&meta(tmp.path())).is_some());
    }

    #[test]
    fn a_waiting_writer_gets_the_lock_when_the_first_ends() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        crate::testutil::used(&root);
        let a = WriteLock::acquire(&root, None).unwrap();
        let r = root.clone();
        let t = std::thread::spawn(move || WriteLock::acquire(&r, None).map(|_| ()));
        std::thread::sleep(Duration::from_millis(300));
        drop(a);
        t.join().unwrap().unwrap();
    }

    #[test]
    fn the_held_lock_file_cannot_be_removed_or_is_noticed() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        crate::testutil::used(root);
        let a = WriteLock::acquire(root, None).unwrap();
        let removed = std::fs::remove_file(root.join(LOCK_FILE));
        let renamed = std::fs::rename(root.join(LOCK_FILE), root.join("moved"));
        if cfg!(windows) {
            // No delete sharing: neither works while it is held.
            assert!(removed.is_err() && renamed.is_err());
            a.verify("test").unwrap();
            // A second writer still cannot get in.
            assert!(WriteLock::acquire_within(root, None, NOW).is_err());
        } else {
            // Possible elsewhere, but noticed: the write stops before acting.
            let e = a.verify("test").unwrap_err();
            assert!(e.contains("was removed or replaced"), "{e}");
        }
    }
}
