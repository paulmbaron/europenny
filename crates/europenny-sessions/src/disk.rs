//! What `recent_work` asks the disk: whether a path is there, and where the
//! nearest `.git` is. A path may lie on a drive or a mount that is off, and
//! one question there can take a minute: a network path is never asked for,
//! and one thread answers all questions of an answer, waited for until one
//! deadline. No file is opened and no link followed; what was not answered
//! is said to be not checked.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::names::is_network_or_device;

/// The most time one answer spends on the disk.
pub const DISK_TIME: Duration = Duration::from_secs(1);

/// How two paths are told to be one: without case where the path has a
/// drive letter.
pub fn key_of(p: &str) -> String {
    if p.as_bytes().get(1) == Some(&b':') {
        p.to_lowercase()
    } else {
        p.to_string()
    }
}

/// The folder of a normal path.
pub fn parent(p: &str) -> Option<&str> {
    let i = p.rfind('/')?;
    let root = i == 0 || (i == 2 && p.as_bytes()[1] == b':');
    let up = if root { &p[..=i] } else { &p[..i] };
    (up.len() < p.len() && !up.ends_with("//") && up != "/").then_some(up)
}

/// A path of this machine's own form, and not on the network.
fn own_form(p: &str) -> bool {
    let drive = p.as_bytes().get(1) == Some(&b':');
    !is_network_or_device(p) && drive == cfg!(windows)
}

/// What the disk says of a path: `None` when nothing is there, else whether
/// it is a file.
type Ask = fn(&str) -> Option<bool>;

/// The questions of one answer, each asked once.
pub struct Disk {
    until: Instant,
    /// The thread that asks: where questions go and answers come from. None
    /// after one that took too long, which is left behind.
    worker: Option<(mpsc::Sender<String>, mpsc::Receiver<Option<bool>>)>,
    there: HashMap<String, bool>,
    /// Per folder what its `.git` is: `Some(true)` a folder, `Some(false)` a
    /// file, as in a worktree.
    git: HashMap<String, Option<bool>>,
}

impl Disk {
    pub fn new(time: Duration) -> Disk {
        Disk::with(time, |p| {
            std::fs::symlink_metadata(p).ok().map(|m| m.is_file())
        })
    }

    /// With this much time and this for the disk.
    pub(crate) fn with(time: Duration, ask: Ask) -> Disk {
        let (to, questions) = mpsc::channel::<String>();
        let (answers, from) = mpsc::channel();
        let thread = std::thread::Builder::new().spawn(move || {
            for p in questions {
                if answers.send(ask(&p)).is_err() {
                    break;
                }
            }
        });
        Disk {
            until: Instant::now() + time,
            worker: thread.is_ok().then_some((to, from)),
            there: HashMap::new(),
            git: HashMap::new(),
        }
    }

    /// What the disk says of a normal path; `None` when it was not asked, not
    /// being of this machine's own form, or did not answer in time.
    fn ask(&mut self, p: &str) -> Option<Option<bool>> {
        if !own_form(p) {
            return None;
        }
        let left = self.until.saturating_duration_since(Instant::now());
        let (to, from) = self.worker.as_ref().filter(|_| !left.is_zero())?;
        let answer = to
            .send(p.to_string())
            .ok()
            .and_then(|()| from.recv_timeout(left).ok());
        if answer.is_none() {
            self.worker = None;
        }
        answer
    }

    /// Whether a question took too long, so that no more are asked.
    pub fn gave_up(&self) -> bool {
        self.worker.is_none() || Instant::now() >= self.until
    }

    /// Asks for the `.git` of all `folders` and of those above them in one
    /// go, for [`Disk::repo_of`]: waiting for each answer by itself takes
    /// longer than the disk does.
    pub fn look_for_repos<'a>(&mut self, folders: impl Iterator<Item = &'a str>) {
        let mut asked: Vec<String> = Vec::new();
        let mut known: HashSet<&str> = HashSet::new();
        for f in folders.filter(|f| own_form(f)) {
            let mut at = Some(f);
            while let Some(p) = at.filter(|p| known.insert(p)) {
                let key = key_of(p);
                let git = format!("{}/.git", p.trim_end_matches('/'));
                let new = !self.git.contains_key(&key);
                if let Some((to, _)) = self.worker.as_ref().filter(|_| new)
                    && to.send(git).is_ok()
                {
                    asked.push(key);
                }
                at = parent(p);
            }
        }
        for key in asked {
            let left = self.until.saturating_duration_since(Instant::now());
            let from = self.worker.as_ref().map(|w| &w.1);
            match from.and_then(|f| f.recv_timeout(left).ok()) {
                Some(git) => self.git.insert(key, git.map(|file| !file)),
                None => {
                    self.worker = None;
                    return;
                }
            };
        }
    }

    /// Whether a path is there; `None` when it was not asked.
    pub fn exists(&mut self, p: &str) -> Option<bool> {
        if let Some(x) = self.there.get(&key_of(p)) {
            return Some(*x);
        }
        let x = self.ask(p)?.is_some();
        self.there.insert(key_of(p), x);
        Some(x)
    }

    /// The nearest folder from `path` up that holds `.git`, and whether that
    /// is a file: a worktree of a repository elsewhere. The file is not
    /// read, so where it points is never asked.
    pub fn repo_of(&mut self, path: &str) -> Option<(String, bool)> {
        let mut at = Some(path);
        while let Some(p) = at {
            let git = match self.git.get(&key_of(p)) {
                Some(g) => *g,
                None => {
                    let inside = format!("{}/.git", p.trim_end_matches('/'));
                    let g = self.ask(&inside)?.map(|file| !file);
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
    fn a_mount_that_hangs_is_asked_once_and_not_waited_for() {
        static ASKED: AtomicUsize = AtomicUsize::new(0);
        let own = |p: &str| format!("{}{p}", if cfg!(windows) { "W:" } else { "" });
        let start = Instant::now();
        let mut d = Disk::with(Duration::from_millis(200), |p| {
            ASKED.fetch_add(1, Ordering::SeqCst);
            if p.contains("/off/") {
                std::thread::sleep(Duration::from_secs(20));
            }
            Some(true)
        });
        // Never asked: a network path, one of another system.
        let other = if cfg!(windows) { "/w/a.md" } else { "C:/a.md" };
        for p in ["//host/share/a", other] {
            assert_eq!((d.exists(p), d.repo_of(p)), (None, None), "{p}");
        }
        assert_eq!(ASKED.load(Ordering::SeqCst), 0);
        for p in ["/off/a/b.md", "/off/c/d.md", "/on/a"] {
            let p = own(p);
            assert_eq!((d.exists(&p), d.repo_of(&p)), (None, None), "{p}");
            assert_eq!(d.standing(&p), p);
            assert!(d.gave_up());
        }
        assert!(ASKED.load(Ordering::SeqCst) <= 1);
        d.look_for_repos([own("/off/x"), own("/off/y")].iter().map(String::as_str));
        assert!(ASKED.load(Ordering::SeqCst) <= 1);
        assert!(start.elapsed() < Duration::from_secs(15));
        let here = std::env::temp_dir().to_string_lossy().replace('\\', "/");
        assert_eq!(Disk::new(Duration::ZERO).exists(&here), None);
        assert_eq!(
            Disk::new(Duration::from_secs(120)).exists(&here),
            Some(true)
        );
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
        let mut d = Disk::new(Duration::from_secs(120));
        let [deep, tree] = [at("main/src/deep"), at("tree/src")];
        d.look_for_repos([&*deep, &*tree, "//host/share/a"].into_iter());
        assert_eq!(d.git.get(&key_of(&deep)), Some(&None));
        // What is asked for in one go is answered as one by one.
        assert_eq!(
            Disk::new(Duration::from_secs(120)).repo_of(&deep),
            d.repo_of(&deep)
        );
        assert_eq!(d.repo_of(&at("main/src/deep")), Some((at("main"), false)));
        assert_eq!(d.repo_of(&at("tree/src")), Some((at("tree"), true)));
        assert_eq!(d.standing(&at("none/a/b")), at("none"));
        assert_eq!(d.standing(&at("tree/src")), at("tree/src"));
    }
}
