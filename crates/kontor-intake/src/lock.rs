//! One write at a time per data folder, held by the operating system.
//!
//! A write (and a recovery) opens the lock file in the data folder and holds
//! an exclusive OS lock on it (`File::try_lock`: `LockFileEx` on Windows,
//! `flock` on Unix) until it ends. The operating system releases the lock
//! when the file handle closes, which includes the process dying: a crashed
//! write never blocks the next one, and a live write can never be taken
//! over. A second write is refused at once.
//!
//! The lock file itself stays in the data folder and holds no data:
//! removing it while another process has it open would let two writers lock
//! two different files. A small holder file next to it names the id of the
//! write holding the lock, for the message a second write gets (a locked
//! file cannot be read by another process on Windows).

use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write as _;
use std::path::Path;

/// The lock file, directly in the data folder. Hidden: no loader reads it.
pub(crate) const LOCK_FILE: &str = ".kontor-write.lock";
/// Names the id of the write that holds the lock.
pub(crate) const HOLDER_FILE: &str = ".kontor-write.holder";

/// Held while a write or recovery runs; the OS lock ends when it is dropped
/// or the process ends.
#[derive(Debug)]
pub(crate) struct WriteLock {
    _file: File,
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

impl WriteLock {
    /// Take the lock for a write of `id` (`None` for a recovery). Refused
    /// at once with a message when another live process holds it.
    pub(crate) fn acquire(data_dir: &Path, id: Option<&str>) -> Result<WriteLock, String> {
        let path = data_dir.join(LOCK_FILE);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|e| format!("cannot open the write lock {LOCK_FILE}: {e}"))?;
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
                Ok(WriteLock { _file: file })
            }
            Err(TryLockError::WouldBlock) => {
                let other = holder(data_dir);
                Err(match id {
                    Some(i) if !i.is_empty() && i == other => format!(
                        "another kontor write is running: another write of this id (`{i}`) is in progress or completed; nothing was changed - when it has finished, check the inbox and the sheet before writing again"
                    ),
                    _ => "another kontor write is running in this data folder; nothing was changed - try again when it has finished".to_string(),
                })
            }
            Err(TryLockError::Error(e)) => {
                Err(format!("cannot lock the write lock {LOCK_FILE}: {e}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_write_at_a_time() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let a = WriteLock::acquire(root, Some("2026-01-01-a")).unwrap();
        assert!(root.join(LOCK_FILE).exists());
        let e = WriteLock::acquire(root, Some("2026-01-01-a")).unwrap_err();
        assert!(
            e.contains("another write of this id (`2026-01-01-a`) is in progress or completed"),
            "{e}"
        );
        let e = WriteLock::acquire(root, Some("2026-01-01-b")).unwrap_err();
        assert!(e.contains("another kontor write is running"), "{e}");
        let e = WriteLock::acquire(root, None).unwrap_err();
        assert!(e.contains("another kontor write is running"), "{e}");
        drop(a);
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
}
