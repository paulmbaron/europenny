//! What is waiting in the inbox: files with kind, size, date, hash and
//! whether a sheet already lists them as an original, plus a guess at which
//! files are pages of one document.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use europenny_facts::FactBase;
use serde::Serialize;

use crate::config::IntakeConfig;
use crate::error::{IntakeError, io_err};
use crate::safety::shown;

/// What a file is, from its extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum FileKind {
    Image,
    Pdf,
    Mail,
    Text,
    Other,
}

impl FileKind {
    /// Kind from the extension, case-insensitive.
    pub fn of(name: &str) -> FileKind {
        let ext = Path::new(name)
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "jpg" | "jpeg" | "png" | "webp" | "heic" | "heif" | "tif" | "tiff" => FileKind::Image,
            "pdf" => FileKind::Pdf,
            "eml" | "msg" => FileKind::Mail,
            "txt" | "md" | "html" | "htm" => FileKind::Text,
            _ => FileKind::Other,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            FileKind::Image => "image",
            FileKind::Pdf => "pdf",
            FileKind::Mail => "mail",
            FileKind::Text => "text",
            FileKind::Other => "other",
        }
    }
}

/// Whether a file still needs an intake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
#[non_exhaustive]
pub enum FileState {
    New,
    /// Its hash equals an `originals` entry of these sheets.
    Filed {
        sheets: Vec<String>,
    },
    /// It could not be read; the reason.
    Unreadable {
        error: String,
    },
}

/// One file in the inbox.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InboxFile {
    /// Path relative to the data folder, forward slashes: `eingang/brief.jpg`.
    pub path: String,
    pub kind: FileKind,
    pub size: u64,
    /// Local modification time, `YYYY-MM-DD HH:MM`.
    pub modified: Option<String>,
    /// SHA-256, 64 lowercase hex digits; empty when unreadable.
    pub sha256: String,
    #[serde(flatten)]
    pub state: FileState,
    /// For example: HEIC may need conversion before a model can read it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip)]
    modified_at: Option<SystemTime>,
}

/// Files that are probably pages of one document. Always a guess.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PageGroup {
    pub files: Vec<String>,
    pub reasons: Vec<String>,
    pub guess: bool,
}

/// The inbox as the session sees it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InboxListing {
    /// Inbox path relative to the data folder.
    pub inbox: String,
    pub exists: bool,
    /// The oldest files, at most [`MAX_LISTED`], oldest first. Only these are hashed.
    pub files: Vec<InboxFile>,
    /// All files waiting, listed or not.
    pub total_files: usize,
    /// Files not listed because of the limit (the newest ones).
    pub not_listed: usize,
    pub groups: Vec<PageGroup>,
    /// What was skipped and why, and leftovers of an interrupted write.
    pub notes: Vec<String>,
}

const HEIC_NOTE: &str = "HEIC/HEIF: may need conversion before a model can read it";
/// Photos taken this close together are probably pages of one letter.
const PHOTO_GAP_SECS: u64 = 120;
/// Prefix of the folder a write stages inbox files in until it is done.
pub(crate) const STAGING_PREFIX: &str = ".europenny-staging-";
/// The most files one listing shows (and hashes); the oldest come first.
pub const MAX_LISTED: usize = 50;

/// Hashes of inbox files keyed by path, size and modification time, kept
/// for the life of the process: a long-running server hashes each file once.
type HashKey = (PathBuf, u64, SystemTime);

fn hash_cache() -> &'static Mutex<HashMap<HashKey, String>> {
    static CACHE: OnceLock<Mutex<HashMap<HashKey, String>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// SHA-256 of a file, from the cache when its size and modification time
/// are unchanged.
fn cached_sha256(path: &Path, meta: Option<&std::fs::Metadata>) -> std::io::Result<String> {
    let key = meta.and_then(|m| Some((path.to_path_buf(), m.len(), m.modified().ok()?)));
    if let Some(k) = &key
        && let Ok(c) = hash_cache().lock()
        && let Some(h) = c.get(k)
    {
        return Ok(h.clone());
    }
    let h = europenny_facts::sha256_file(path)?;
    if let Some(k) = key
        && let Ok(mut c) = hash_cache().lock()
    {
        if c.len() > 10_000 {
            c.clear();
        }
        c.insert(k, h.clone());
    }
    Ok(h)
}

fn local_time(t: SystemTime) -> String {
    chrono::DateTime::<chrono::Local>::from(t)
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

/// A stem's base and page number when it ends in a page or counter suffix:
/// `brief-2`, `brief_p2`, `Brief Seite 2`, `scan (3)`. At most three digits,
/// so camera counters such as `IMG_1234` are not taken for page numbers.
pub(crate) fn page_base(stem: &str) -> Option<(String, u32)> {
    let s = stem.trim().to_lowercase();
    if let Some(inner) = s.strip_suffix(')') {
        let (base, num) = inner.rsplit_once('(')?;
        let n: u32 = num.trim().parse().ok().filter(|_| num.trim().len() <= 3)?;
        let base = base.trim().to_string();
        return (!base.is_empty()).then_some((base, n));
    }
    let digits = s.chars().rev().take_while(char::is_ascii_digit).count();
    if digits == 0 || digits > 3 {
        return None;
    }
    let (head, num) = s.split_at(s.len() - digits);
    let n: u32 = num.parse().ok()?;
    let mut base = head.trim_end_matches(['-', '_', ' ', '.']);
    for word in ["seite", "page", "p", "s"] {
        if let Some(b) = base.strip_suffix(word)
            && (b.is_empty() || b.ends_with(['-', '_', ' ', '.']))
            && b != head
        {
            base = b.trim_end_matches(['-', '_', ' ', '.']);
            break;
        }
    }
    // A separator or a page word must stand before the number (`brief2` is a name).
    if base.len() == head.len() || base.is_empty() || base.ends_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    Some((base.to_string(), n))
}

fn find(parent: &mut [usize], x: usize) -> usize {
    let mut r = x;
    while parent[r] != r {
        r = parent[r];
    }
    let mut c = x;
    while parent[c] != r {
        let next = parent[c];
        parent[c] = r;
        c = next;
    }
    r
}

/// Groups of probable pages: same name with page numbers in one folder, or
/// photos modified within two minutes of each other.
fn group_pages(files: &[InboxFile]) -> Vec<PageGroup> {
    let n = files.len();
    let mut parent: Vec<usize> = (0..n).collect();
    let mut reasons: Vec<Vec<&'static str>> = vec![Vec::new(); n];
    let union = |parent: &mut Vec<usize>, a: usize, b: usize| {
        let (ra, rb) = (find(parent, a), find(parent, b));
        if ra != rb {
            parent[rb] = ra;
        }
    };
    // Same base name in the same folder, at least one with a page suffix.
    let mut by_base: BTreeMap<(String, String), Vec<(usize, bool)>> = BTreeMap::new();
    for (i, f) in files.iter().enumerate() {
        let p = Path::new(&f.path);
        let folder = p.parent().map(shown).unwrap_or_default();
        let stem = p
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (base, numbered) = match page_base(&stem) {
            Some((b, _)) => (b, true),
            None => (stem.trim().to_lowercase(), false),
        };
        by_base
            .entry((folder, base))
            .or_default()
            .push((i, numbered));
    }
    for members in by_base.values() {
        if members.len() > 1 && members.iter().any(|(_, numbered)| *numbered) {
            for (i, _) in members {
                union(&mut parent, members[0].0, *i);
                reasons[*i].push("same name with page numbers");
            }
        }
    }
    // Photos close in time.
    let mut photos: Vec<(SystemTime, usize)> = files
        .iter()
        .enumerate()
        .filter(|(_, f)| f.kind == FileKind::Image)
        .filter_map(|(i, f)| f.modified_at.map(|t| (t, i)))
        .collect();
    photos.sort();
    for w in photos.windows(2) {
        let gap = w[1]
            .0
            .duration_since(w[0].0)
            .map(|d| d.as_secs())
            .unwrap_or(u64::MAX);
        if gap <= PHOTO_GAP_SECS {
            union(&mut parent, w[0].1, w[1].1);
            for i in [w[0].1, w[1].1] {
                reasons[i].push("photos taken within 2 minutes of each other");
            }
        }
    }
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in 0..n {
        let r = find(&mut parent, i);
        groups.entry(r).or_default().push(i);
    }
    groups
        .into_values()
        .filter(|m| m.len() > 1)
        .map(|mut m| {
            // Likely page order: an unnumbered name first, then by page
            // number, then by time, then by name.
            m.sort_by_key(|&i| {
                let f = &files[i];
                let stem = Path::new(&f.path)
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let page = page_base(&stem).map_or(0, |(_, n)| n);
                (page, f.modified_at, f.path.clone())
            });
            let mut rs: Vec<String> = m
                .iter()
                .flat_map(|i| reasons[*i].iter().map(|r| r.to_string()))
                .collect();
            rs.sort();
            rs.dedup();
            PageGroup {
                files: m.iter().map(|i| files[*i].path.clone()).collect(),
                reasons: rs,
                guess: true,
            }
        })
        .collect()
}

fn sorted_entries(dir: &Path) -> Result<Vec<std::fs::DirEntry>, IntakeError> {
    let mut v: Vec<std::fs::DirEntry> = std::fs::read_dir(dir)
        .map_err(io_err(dir))?
        .filter_map(Result::ok)
        .collect();
    v.sort_by_key(std::fs::DirEntry::file_name);
    Ok(v)
}

fn skipped_name(name: &str) -> bool {
    name.starts_with('.') || name.eq_ignore_ascii_case("readme.md")
}

/// Index of `originals` hashes to sheet ids.
pub(crate) fn filed_hashes(base: &FactBase) -> HashMap<String, Vec<String>> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    for s in base.sheets() {
        for o in &s.originals {
            let ids = map.entry(o.sha256.clone()).or_default();
            if !ids.contains(&s.id) {
                ids.push(s.id.clone());
            }
        }
    }
    map
}

fn describe(path: &Path, rel: String, filed: &HashMap<String, Vec<String>>) -> InboxFile {
    let meta = std::fs::metadata(path);
    let modified_at = meta.as_ref().ok().and_then(|m| m.modified().ok());
    let kind = FileKind::of(&rel);
    let ext = Path::new(&rel)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let note = matches!(ext.as_str(), "heic" | "heif").then(|| HEIC_NOTE.to_string());
    let (sha256, state) = match cached_sha256(path, meta.as_ref().ok()) {
        Ok(h) => {
            let state = match filed.get(&h) {
                Some(ids) => FileState::Filed {
                    sheets: ids.clone(),
                },
                None => FileState::New,
            };
            (h, state)
        }
        Err(e) => (
            String::new(),
            FileState::Unreadable {
                error: e.to_string(),
            },
        ),
    };
    InboxFile {
        path: rel,
        kind,
        size: meta.as_ref().map(std::fs::Metadata::len).unwrap_or(0),
        modified: modified_at.map(local_time),
        sha256,
        state,
        note,
        modified_at,
    }
}

/// List the inbox: files directly in it and in its subfolders one level
/// deep; `README.md` and names starting with `.` are left out, links are
/// skipped with a note. A missing inbox is an empty listing, not an error.
pub fn list_inbox(cfg: &IntakeConfig, base: &FactBase) -> Result<InboxListing, IntakeError> {
    cfg.require_data()?;
    let inbox = cfg.inbox_path();
    let mut listing = InboxListing {
        inbox: cfg.inbox_dir.clone(),
        exists: inbox.is_dir(),
        files: Vec::new(),
        total_files: 0,
        not_listed: 0,
        groups: Vec::new(),
        notes: Vec::new(),
    };
    // Leftovers of an interrupted write, in the terms recovery uses.
    // While a write runs, its staging folder is named as such, not a leftover.
    if let Ok(r) = crate::recover::run_for_listing(cfg, base) {
        let running = r
            .leftovers
            .iter()
            .any(|l| l.state == crate::recover::LeftoverState::WriteRunning);
        for l in r.summary_lines() {
            listing.notes.push(if running {
                l
            } else {
                format!("left from a write that did not finish: {l}")
            });
        }
        if !r.is_clean() && !running {
            listing
                .notes
                .push("intake_recover (europenny intake recover) repairs these leftovers; every write runs it first".into());
        }
    }
    if !listing.exists {
        return Ok(listing);
    }
    let filed = filed_hashes(base);
    let rel = |parts: &[&str]| {
        std::iter::once(cfg.inbox_dir.as_str())
            .chain(parts.iter().copied())
            .collect::<Vec<_>>()
            .join("/")
    };
    // Every file first, unhashed; only the listed ones are hashed.
    let mut found: Vec<(Option<SystemTime>, String, PathBuf)> = Vec::new();
    for e in sorted_entries(&inbox)? {
        let name = e.file_name().to_string_lossy().into_owned();
        let path = e.path();
        if name.starts_with(STAGING_PREFIX) {
            continue;
        }
        if skipped_name(&name) {
            continue;
        }
        let ft = e.file_type().map_err(io_err(&path))?;
        if crate::safety::is_own_folder_name(&name) {
            listing.notes.push(format!(
                "{} is not read: it is the own folder of a europenny",
                rel(&[&name])
            ));
        } else if ft.is_symlink() {
            listing
                .notes
                .push(format!("{} is a link and is not read", rel(&[&name])));
        } else if ft.is_dir() {
            for sub in sorted_entries(&path)? {
                let sname = sub.file_name().to_string_lossy().into_owned();
                if skipped_name(&sname) {
                    continue;
                }
                let spath = sub.path();
                let sft = sub.file_type().map_err(io_err(&spath))?;
                if sft.is_symlink() {
                    listing.notes.push(format!(
                        "{} is a link and is not read",
                        rel(&[&name, &sname])
                    ));
                } else if sft.is_dir() {
                    listing.notes.push(format!(
                        "{} is not read: only one level of subfolders is",
                        rel(&[&name, &sname])
                    ));
                } else {
                    let t = std::fs::metadata(&spath).and_then(|m| m.modified()).ok();
                    found.push((t, rel(&[&name, &sname]), spath));
                }
            }
        } else {
            let t = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
            found.push((t, rel(&[&name]), path));
        }
    }
    // Oldest first: what waits longest is dealt with first.
    found.sort();
    listing.total_files = found.len();
    listing.not_listed = found.len().saturating_sub(MAX_LISTED);
    for (_, r, p) in found.into_iter().take(MAX_LISTED) {
        listing.files.push(describe(&p, r, &filed));
    }
    listing.groups = group_pages(&listing.files);
    Ok(listing)
}

/// Bytes as `812 B`, `45 KB` or `3.2 MB`.
pub fn human_size(n: u64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{} KB", n.div_ceil(1024))
    } else {
        let tenths = (n * 10).div_ceil(1024 * 1024);
        format!("{}.{} MB", tenths / 10, tenths % 10)
    }
}

impl InboxListing {
    /// Files that still need an intake.
    pub fn new_files(&self) -> usize {
        self.files
            .iter()
            .filter(|f| matches!(f.state, FileState::New))
            .count()
    }

    /// Compact text: one line per file, then the page groups and notes.
    pub fn render_text(&self) -> String {
        use std::fmt::Write as _;
        let mut s = String::new();
        if !self.exists {
            let _ = writeln!(s, "inbox {}/ does not exist; nothing waiting", self.inbox);
            return s;
        }
        let total = self.total_files.max(self.files.len());
        let _ = writeln!(
            s,
            "inbox {}/: {} {}, {} new{}",
            self.inbox,
            total,
            if total == 1 { "file" } else { "files" },
            self.new_files(),
            if self.not_listed > 0 {
                format!(" among the {} oldest listed", self.files.len())
            } else {
                String::new()
            }
        );
        for f in &self.files {
            let state = match &f.state {
                FileState::New => "new".to_string(),
                FileState::Filed { sheets } => format!("already filed as {}", sheets.join(", ")),
                FileState::Unreadable { error } => format!("UNREADABLE: {error}"),
            };
            let short = f.sha256.get(..12).unwrap_or("-");
            let mut line = format!(
                "{} | {} | {} | {} | sha256 {short} | {state}",
                f.path,
                f.kind.as_str(),
                human_size(f.size),
                f.modified.as_deref().unwrap_or("?")
            );
            if let Some(n) = &f.note {
                let _ = write!(line, " | {n}");
            }
            let _ = writeln!(s, "{}", europenny_facts::one_line(&line));
        }
        if self.not_listed > 0 {
            let _ = writeln!(
                s,
                "... {} more, newer files; they are listed once the older ones are filed",
                self.not_listed
            );
        }
        for g in &self.groups {
            let line = format!(
                "maybe one document, in likely page order (a guess: {}): {}",
                g.reasons.join("; "),
                g.files.join(", ")
            );
            let _ = writeln!(s, "{}", europenny_facts::one_line(&line));
        }
        for n in &self.notes {
            let _ = writeln!(s, "note: {}", europenny_facts::one_line(n));
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn file(path: &str, kind: FileKind, t: u64) -> InboxFile {
        InboxFile {
            path: path.into(),
            kind,
            size: 1,
            modified: None,
            sha256: String::new(),
            state: FileState::New,
            note: None,
            modified_at: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(t)),
        }
    }

    #[test]
    fn kinds_from_extensions() {
        assert_eq!(FileKind::of("a.JPG"), FileKind::Image);
        assert_eq!(FileKind::of("a.heic"), FileKind::Image);
        assert_eq!(FileKind::of("a.tiff"), FileKind::Image);
        assert_eq!(FileKind::of("a.pdf"), FileKind::Pdf);
        assert_eq!(FileKind::of("a.eml"), FileKind::Mail);
        assert_eq!(FileKind::of("a.msg"), FileKind::Mail);
        assert_eq!(FileKind::of("a.html"), FileKind::Text);
        assert_eq!(FileKind::of("a.md"), FileKind::Text);
        assert_eq!(FileKind::of("a.docx"), FileKind::Other);
        assert_eq!(FileKind::of("noext"), FileKind::Other);
        assert_eq!(FileKind::Pdf.as_str(), "pdf");
    }

    #[test]
    fn page_suffixes() {
        assert_eq!(page_base("brief-2"), Some(("brief".into(), 2)));
        assert_eq!(page_base("Brief Seite 3"), Some(("brief".into(), 3)));
        assert_eq!(page_base("scan_p01"), Some(("scan".into(), 1)));
        assert_eq!(page_base("scan (2)"), Some(("scan".into(), 2)));
        assert_eq!(page_base("rechnung.1"), Some(("rechnung".into(), 1)));
        assert_eq!(page_base("IMG_1234"), None);
        assert_eq!(page_base("brief2"), None);
        assert_eq!(page_base("rechnung"), None);
        assert_eq!(page_base("2026-11-28"), None);
        assert_eq!(page_base("(2)"), None);
    }

    #[test]
    fn grouping_by_name_and_time() {
        let files = vec![
            file("eingang/brief.jpg", FileKind::Image, 0),
            file("eingang/brief-2.jpg", FileKind::Image, 10_000),
            file("eingang/IMG_1001.jpg", FileKind::Image, 50_000),
            file("eingang/IMG_1002.jpg", FileKind::Image, 50_090),
            file("eingang/IMG_1003.jpg", FileKind::Image, 50_400),
            file("eingang/rechnung.pdf", FileKind::Pdf, 50_010),
        ];
        let g = group_pages(&files);
        assert_eq!(g.len(), 2, "{g:?}");
        assert_eq!(g[0].files, ["eingang/brief.jpg", "eingang/brief-2.jpg"]);
        assert_eq!(g[0].reasons, ["same name with page numbers"]);
        assert_eq!(g[1].files, ["eingang/IMG_1001.jpg", "eingang/IMG_1002.jpg"]);
        assert!(g.iter().all(|x| x.guess));
    }

    #[test]
    fn sizes() {
        assert_eq!(human_size(812), "812 B");
        assert_eq!(human_size(45 * 1024), "45 KB");
        assert_eq!(human_size(3 * 1024 * 1024 + 200 * 1024), "3.2 MB");
    }

    #[test]
    fn listing_states_subfolders_and_skips() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let inbox = root.join("eingang");
        std::fs::create_dir_all(inbox.join("scan/deeper")).unwrap();
        std::fs::write(inbox.join("README.md"), "how to use").unwrap();
        std::fs::write(inbox.join(".DS_Store"), "x").unwrap();
        std::fs::write(inbox.join("brief.heic"), "photo").unwrap();
        std::fs::write(inbox.join("filed.pdf"), "already filed").unwrap();
        std::fs::write(inbox.join("scan/page-1.png"), "p1").unwrap();
        std::fs::write(inbox.join("scan/deeper/x.png"), "x").unwrap();
        std::fs::create_dir_all(inbox.join(".europenny-staging-x")).unwrap();
        let h = europenny_facts::sha256_hex(b"already filed");
        std::fs::create_dir_all(root.join("v/akten")).unwrap();
        std::fs::write(
            root.join("v/akten/2026-01-01-a-b.md"),
            format!("---\nid: 2026-01-01-a-b\ntitle: T\nvault: v\ntype: letter\nsubject: s\ncounterparty: C\ndoc_date: 2026-01-01\nsource: v/akten/2026-01-01-a-b.pdf\noriginals:\n  - {{file: v/akten/2026-01-01-a-b.pdf, sha256: {h}}}\nstatus: open\nreviewed: false\nfacts: []\n---\n"),
        )
        .unwrap();
        let cfg = IntakeConfig::new(root);
        let base = cfg.load_base().unwrap();
        let l = list_inbox(&cfg, &base).unwrap();
        let paths: Vec<&str> = l.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "eingang/brief.heic",
                "eingang/filed.pdf",
                "eingang/scan/page-1.png"
            ]
        );
        assert_eq!(l.files[0].note.as_deref(), Some(HEIC_NOTE));
        assert_eq!(
            l.files[1].state,
            FileState::Filed {
                sheets: vec!["2026-01-01-a-b".into()]
            }
        );
        assert_eq!(l.new_files(), 2);
        assert!(
            l.notes
                .iter()
                .any(|n| n.contains("eingang/scan/deeper is not read"))
        );
        assert!(l.notes.iter().any(|n| n.contains("did not finish")));
        let text = l.render_text();
        assert!(
            text.starts_with("inbox eingang/: 3 files, 2 new\n"),
            "{text}"
        );
        assert!(text.contains("already filed as 2026-01-01-a-b"), "{text}");
        let json = serde_json::to_value(&l).unwrap();
        assert_eq!(json["files"][1]["state"], "filed");
        assert_eq!(json["files"][0]["kind"], "image");
        // A missing inbox is empty, not an error.
        let cfg = IntakeConfig::new(root).with_inbox_dir("nothing");
        let l = list_inbox(&cfg, &base).unwrap();
        assert!(!l.exists && l.files.is_empty());
        assert!(l.render_text().contains("does not exist"));
        assert!(list_inbox(&IntakeConfig::new(root.join("x")), &base).is_err());
    }

    fn set_mtime(p: &Path, secs: u64) {
        let f = std::fs::File::options().write(true).open(p).unwrap();
        f.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
            .unwrap();
    }

    #[test]
    fn at_most_fifty_listed_oldest_first() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let inbox = root.join("eingang");
        std::fs::create_dir_all(&inbox).unwrap();
        // 55 files; the name order is the reverse of the age order.
        for i in 0..55u64 {
            let p = inbox.join(format!("f{:02}.pdf", 99 - i));
            std::fs::write(&p, format!("page {i}")).unwrap();
            set_mtime(&p, 1_700_000_000 + i * 60);
        }
        let cfg = IntakeConfig::new(root);
        let base = cfg.load_base().unwrap();
        let l = list_inbox(&cfg, &base).unwrap();
        assert_eq!(l.files.len(), MAX_LISTED);
        assert_eq!(l.total_files, 55);
        assert_eq!(l.not_listed, 5);
        assert_eq!(l.files[0].path, "eingang/f99.pdf");
        assert_eq!(l.files[49].path, "eingang/f50.pdf");
        let text = l.render_text();
        assert!(
            text.starts_with("inbox eingang/: 55 files, 50 new among the 50 oldest listed\n"),
            "{text}"
        );
        assert!(
            text.contains("... 5 more, newer files; they are listed once the older ones are filed"),
            "{text}"
        );
        let json = serde_json::to_value(&l).unwrap();
        assert_eq!(json["total_files"], 55);
        assert_eq!(json["not_listed"], 5);
    }

    #[test]
    fn hashes_are_cached_by_path_size_and_time() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("a.pdf");
        std::fs::write(&p, "first").unwrap();
        set_mtime(&p, 1_700_000_000);
        let meta = std::fs::metadata(&p).unwrap();
        let h1 = cached_sha256(&p, Some(&meta)).unwrap();
        assert_eq!(h1, europenny_facts::sha256_hex(b"first"));
        // Same size and time: the cached hash (the file is not read again).
        std::fs::write(&p, "fir5t").unwrap();
        set_mtime(&p, 1_700_000_000);
        let meta = std::fs::metadata(&p).unwrap();
        assert_eq!(cached_sha256(&p, Some(&meta)).unwrap(), h1);
        // A new time: hashed again.
        set_mtime(&p, 1_700_000_060);
        let meta = std::fs::metadata(&p).unwrap();
        assert_eq!(
            cached_sha256(&p, Some(&meta)).unwrap(),
            europenny_facts::sha256_hex(b"fir5t")
        );
        // Without metadata: always read.
        assert_eq!(
            cached_sha256(&p, None).unwrap(),
            europenny_facts::sha256_hex(b"fir5t")
        );
    }
}
