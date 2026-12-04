//! One write at a time per data folder. A write (and a recovery) holds a
//! lock file in the data folder from start to end; a second write finds it
//! and is refused, so recovery never mistakes a write in progress for an
//! interrupted one. A lock older than [`STALE_AFTER`] is left from a crash
//! and is taken over.

use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// The lock file, directly in the data folder. Hidden: no loader reads it.
pub(crate) const LOCK_FILE: &str = ".kontor-write.lock";
/// A lock this old belongs to a write that crashed.
pub(crate) const STALE_AFTER: Duration = Duration::from_secs(30 * 60);

/// Held while a write or recovery runs; the file is removed on drop.
#[derive(Debug)]
pub(crate) struct WriteLock {
    path: PathBuf,
}

/// What the lock file says: the id of the write holding it (empty for a recovery).
fn holder(path: &Path) -> String {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| {
            t.lines()
                .find_map(|l| l.strip_prefix("id ").map(|s| s.trim().to_string()))
        })
        .unwrap_or_default()
}

fn is_stale(path: &Path) -> bool {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_some_and(|age| age > STALE_AFTER)
}

impl WriteLock {
    /// Take the lock for a write of `id` (`None` for a recovery). Refused
    /// with a message when another write holds it.
    pub(crate) fn acquire(data_dir: &Path, id: Option<&str>) -> Result<WriteLock, String> {
        let path = data_dir.join(LOCK_FILE);
        for attempt in 0..2 {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut f) => {
                    let _ = writeln!(
                        f,
                        "pid {}\nid {}\nsince {}",
                        std::process::id(),
                        id.unwrap_or_default(),
                        chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ")
                    );
                    return Ok(WriteLock { path });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if attempt == 0 && is_stale(&path) {
                        let _ = std::fs::remove_file(&path);
                        continue;
                    }
                    let other = holder(&path);
                    return Err(match id {
                        Some(i) if i == other => format!(
                            "another write of this id (`{i}`) is in progress or completed; wait for it, then check the inbox and the sheet before writing again"
                        ),
                        _ if other.is_empty() => "another write or recovery is in progress in this data folder; try again in a moment".to_string(),
                        _ => format!(
                            "another write (`{other}`) is in progress in this data folder; try again in a moment"
                        ),
                    });
                }
                Err(e) => {
                    return Err(format!("cannot create the write lock {LOCK_FILE}: {e}"));
                }
            }
        }
        Err(format!("cannot take the write lock {LOCK_FILE}"))
    }
}

impl Drop for WriteLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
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
        assert!(e.contains("another write (`2026-01-01-a`)"), "{e}");
        let e = WriteLock::acquire(root, None).unwrap_err();
        assert!(e.contains("another write"), "{e}");
        drop(a);
        assert!(!root.join(LOCK_FILE).exists());
        // A stale lock is taken over.
        std::fs::write(root.join(LOCK_FILE), "pid 1\nid old\n").unwrap();
        let f = std::fs::File::options()
            .write(true)
            .open(root.join(LOCK_FILE))
            .unwrap();
        f.set_modified(SystemTime::now() - STALE_AFTER - Duration::from_secs(60))
            .unwrap();
        drop(f);
        let b = WriteLock::acquire(root, None).unwrap();
        drop(b);
        assert!(!root.join(LOCK_FILE).exists());
    }
}
