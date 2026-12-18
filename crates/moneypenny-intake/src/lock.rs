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
//! The lock file itself stays in the data folder and holds no data. On
//! Windows it is opened without delete sharing, so it cannot be deleted or
//! renamed while held. Where that cannot be prevented, [`WriteLock::verify`]
//! checks that the path still names the locked file; a write and a recovery
//! call it before they act and stop cleanly otherwise. A small holder file
//! next to it names the id of the write holding the lock, for the message a
//! second write gets (a locked file cannot be read by another process on
//! Windows).

use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The lock file, directly in the data folder. Hidden: no loader reads it.
pub(crate) const LOCK_FILE: &str = ".moneypenny-write.lock";
/// Names the id of the write that holds the lock.
pub(crate) const HOLDER_FILE: &str = ".moneypenny-write.holder";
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
pub(crate) const BUSY: &str = "another moneypenny write is running";

/// Open the lock file. On Windows without delete sharing: while any handle
/// is open, the file cannot be deleted or renamed.
fn open_lock(path: &Path) -> std::io::Result<File> {
    let mut o = OpenOptions::new();
    o.read(true).write(true).create(true).truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ | FILE_SHARE_WRITE, no FILE_SHARE_DELETE.
        o.share_mode(0x1 | 0x2);
    }
    o.open(path)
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
    /// starts with [`BUSY`] when it does not finish in time.
    pub(crate) fn acquire(data_dir: &Path, id: Option<&str>) -> Result<WriteLock, String> {
        Self::acquire_within(data_dir, id, LOCK_WAIT)
    }

    /// [`WriteLock::acquire`] with another wait.
    pub(crate) fn acquire_within(
        data_dir: &Path,
        id: Option<&str>,
        wait: Duration,
    ) -> Result<WriteLock, String> {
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
                Err(e) => {
                    return Err(format!(
                        "cannot open the write lock {LOCK_FILE} in the data folder: {e}; check that the data folder is writable"
                    ));
                }
            };
            match file.try_lock() {
                Ok(()) => {
                    // Best effort: only messages read it.
                    if let Ok(mut h) = File::create(data_dir.join(HOLDER_FILE)) {
                        let _ = writeln!(
                            h,
                            "id {}\npid {}",
                            id.unwrap_or_default(),
                            std::process::id()
                        );
                    }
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
            moneypenny_facts::one_line(i)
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

    #[test]
    fn a_waiting_writer_gets_the_lock_when_the_first_ends() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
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
