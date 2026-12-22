//! What `recent_work` asks the disk: whether a path is there, and where the
//! nearest `.git` is. A path may lie on a mapped drive that is off, and one
//! question there can take a minute: a network path is never asked for, a
//! drive is asked once, on a thread that is waited for only a moment, and
//! all questions of one answer share a deadline. No file is opened and no
//! link followed; what was not asked is said to be not checked.

use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::names::is_network_or_device;

/// How long the root of a drive may take to answer.
const DRIVE_TIME: Duration = Duration::from_millis(500);
/// The most time one answer spends on the disk.
const DISK_TIME: Duration = Duration::from_secs(1);

/// How two paths are told to be one: without case where the path has a
/// drive letter.
pub(crate) fn key_of(p: &str) -> String {
    if p.as_bytes().get(1) == Some(&b':') {
        p.to_lowercase()
    } else {
        p.to_string()
    }
}

/// The folder of a normal path.
pub(crate) fn parent(p: &str) -> Option<&str> {
    let i = p.rfind('/')?;
    let root = i == 0 || (i == 2 && p.as_bytes()[1] == b':');
    let up = if root { &p[..=i] } else { &p[..i] };
    (up.len() < p.len() && !up.ends_with("//") && up != "/").then_some(up)
}

/// True when `ask` answers with true within `limit`. One that hangs is left
/// behind on its thread.
fn in_time(limit: Duration, ask: impl FnOnce() -> bool + Send + 'static) -> bool {
    let (tx, rx) = mpsc::channel();
    let asked = std::thread::Builder::new().spawn(move || {
        let _ = tx.send(ask());
    });
    asked.is_ok() && rx.recv_timeout(limit).unwrap_or(false)
}

/// The questions of one answer, each asked once.
pub(crate) struct Disk {
    until: Instant,
    drives: HashMap<String, bool>,
    there: HashMap<String, bool>,
    /// Per folder what its `.git` is: `Some(true)` a folder, `Some(false)` a
    /// file, as in a worktree.
    git: HashMap<String, Option<bool>>,
    probe: fn(&str) -> bool,
}

impl Disk {
    pub(crate) fn new() -> Disk {
        Disk {
            until: Instant::now() + DISK_TIME,
            drives: HashMap::new(),
            there: HashMap::new(),
            git: HashMap::new(),
            probe: |root| {
                let root = root.to_string();
                in_time(DRIVE_TIME, move || std::fs::symlink_metadata(root).is_ok())
            },
        }
    }

    /// With another answer for the root of a drive, and no deadline.
    #[cfg(test)]
    pub(crate) fn with_probe(probe: fn(&str) -> bool) -> Disk {
        Disk {
            until: Instant::now() + Duration::from_secs(3600),
            probe,
            ..Disk::new()
        }
    }

    /// Whether the disk may be asked for a normal path: only one of this
    /// machine's own form, on a drive that answers, in time.
    fn may_ask(&mut self, p: &str) -> bool {
        let drive = p.as_bytes().get(1) == Some(&b':');
        if is_network_or_device(p) || drive != cfg!(windows) || Instant::now() >= self.until {
            return false;
        }
        let probe = self.probe;
        !drive
            || p.get(..3).is_some_and(|root| {
                *self
                    .drives
                    .entry(key_of(root))
                    .or_insert_with(|| probe(root))
            })
    }

    /// Whether a path is there; `None` when it was not asked.
    pub(crate) fn exists(&mut self, p: &str) -> Option<bool> {
        if let Some(x) = self.there.get(&key_of(p)) {
            return Some(*x);
        }
        let x = self
            .may_ask(p)
            .then(|| std::fs::symlink_metadata(p).is_ok())?;
        self.there.insert(key_of(p), x);
        Some(x)
    }

    /// The nearest folder from `path` up that holds `.git`, and whether that
    /// is a file: a worktree of a repository elsewhere. The file is not
    /// read, so where it points is never asked.
    pub(crate) fn repo_of(&mut self, path: &str) -> Option<(String, bool)> {
        let mut at = Some(path);
        while let Some(p) = at {
            let git = match self.git.get(&key_of(p)) {
                Some(g) => *g,
                None => {
                    if !self.may_ask(p) {
                        return None;
                    }
                    let m = std::fs::symlink_metadata(Path::new(p).join(".git"));
                    let g = m.ok().map(|m| !m.is_file());
                    self.git.insert(key_of(p), g);
                    g
                }
            };
            if let Some(folder) = git {
                return Some((p.to_string(), !folder));
            }
            at = parent(p);
        }
        None
    }

    /// For a folder that is gone, the highest folder that went with it, so
    /// that a deleted copy is one place; `folder` itself when it is there.
    pub(crate) fn standing(&mut self, folder: &str) -> String {
        let mut top = folder;
        while self.exists(top) == Some(false) {
            match parent(top) {
                Some(up) if self.exists(up) != Some(false) => return top.to_string(),
                Some(up) => top = up,
                None => break,
            }
        }
        folder.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn a_drive_that_hangs_is_asked_once_and_not_waited_for() {
        let start = Instant::now();
        assert!(!in_time(Duration::from_millis(20), || {
            std::thread::sleep(Duration::from_secs(5));
            true
        }));
        assert!(start.elapsed() < Duration::from_secs(4));
        assert!(in_time(Duration::from_secs(60), || true));

        static ASKED: AtomicUsize = AtomicUsize::new(0);
        let mut d = Disk::with_probe(|root| {
            assert_eq!(root.to_uppercase(), "W:/");
            ASKED.fetch_add(1, Ordering::SeqCst);
            false
        });
        for p in ["W:/a/b.md", "w:/c/d.md", "W:/a"] {
            assert_eq!(d.exists(p), None);
            assert_eq!(d.repo_of(p), None);
            assert_eq!(d.standing(p), p);
        }
        assert_eq!(ASKED.load(Ordering::SeqCst), usize::from(cfg!(windows)));
        // Never asked: a network path, one of another system, all of them
        // once the time is up.
        let other = if cfg!(windows) { "/w/a.md" } else { "C:/a.md" };
        for p in ["//host/share/a", other] {
            assert_eq!((d.exists(p), d.repo_of(p)), (None, None), "{p}");
        }
        let mut late = Disk::new();
        late.until = Instant::now();
        let here = std::env::temp_dir().to_string_lossy().replace('\\', "/");
        assert_eq!(late.exists(&here), None);
        assert_eq!(Disk::new().exists(&here), Some(true));
    }

    #[test]
    fn a_git_file_is_seen_and_not_followed() {
        let tmp = tempfile::tempdir().unwrap();
        let at = |p: &str| tmp.path().join(p).to_string_lossy().replace('\\', "/");
        for d in ["main/.git", "main/src/deep", "tree/src"] {
            std::fs::create_dir_all(tmp.path().join(d)).unwrap();
        }
        std::fs::write(
            tmp.path().join("tree/.git"),
            "gitdir: //host/share/main/.git/worktrees/tree\n",
        )
        .unwrap();
        let mut d = Disk::new();
        assert_eq!(d.repo_of(&at("main/src/deep")), Some((at("main"), false)));
        assert_eq!(d.repo_of(&at("tree/src")), Some((at("tree"), true)));
        assert_eq!(d.standing(&at("none/a/b")), at("none"));
        assert_eq!(d.standing(&at("tree/src")), at("tree/src"));
    }
}
