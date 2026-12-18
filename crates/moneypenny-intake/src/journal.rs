//! The run log: one JSON line per writing operation in
//! `<data>/_moneypenny/journal.jsonl`.
//!
//! Every operation that changes the data folder or the bank store (pull,
//! sheet write, review, deadline done, bulk review, recover, bank import,
//! acknowledgement, inbox note, digest mark) appends one line while it holds
//! the write lock, so lines never interleave. The file is only appended to.
//! A line cut short by a crash is tolerated when read: it is skipped and
//! counted, and the next append starts on a new line.

use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::IntakeConfig;
use crate::error::{IntakeError, io_err};
use crate::lock::WriteLock;

/// The run log, relative to the data folder.
pub const JOURNAL_FILE: &str = "_moneypenny/journal.jsonl";

/// One line of the run log.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalEntry {
    /// When the operation ended: RFC 3339, UTC, microseconds.
    pub time: String,
    /// `pull`, `sheet_write`, `review`, `review_all_clean`, `deadline_done`,
    /// `recover`, `bank_import`, `bank_ack`, `inbox_note`, `digest_mark_read`.
    pub op: String,
    /// Sheet ids, finding ids or import names the operation concerns.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ids: Vec<String>,
    /// Paths it created, moved or changed: relative to the data folder,
    /// absolute for a drop folder. `from -> to` for a move.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// SHA-256 of the files in `paths`, in the same order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hashes: Vec<String>,
    /// `ok`, `failed` (undone), `partial` or a short word the operation uses.
    pub outcome: String,
    /// One line of detail: counts, a note, the reason of a failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl JournalEntry {
    /// An entry of `op` with `outcome`, stamped now.
    pub fn new(op: &str, outcome: &str) -> Self {
        JournalEntry {
            time: now_stamp(),
            op: op.to_string(),
            outcome: outcome.to_string(),
            ..JournalEntry::default()
        }
    }

    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.ids.push(id.into());
        self
    }

    pub fn path(mut self, path: impl Into<String>, sha256: impl Into<String>) -> Self {
        self.paths.push(path.into());
        self.hashes.push(sha256.into());
        self
    }

    pub fn detail(mut self, d: impl Into<String>) -> Self {
        self.detail = Some(moneypenny_facts::one_line(&d.into()));
        self
    }
}

/// The time format of the log: sorts as text.
pub(crate) fn now_stamp() -> String {
    chrono::Utc::now()
        .format("%Y-%m-%dT%H:%M:%S%.6fZ")
        .to_string()
}

fn journal_path(data_dir: &Path) -> PathBuf {
    data_dir.join("_moneypenny").join("journal.jsonl")
}

/// Append one line; the caller holds the write lock.
pub(crate) fn append(
    _held: &WriteLock,
    data_dir: &Path,
    entry: &JournalEntry,
) -> Result<(), IntakeError> {
    let path = journal_path(data_dir);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(io_err(dir))?;
    }
    let mut line = serde_json::to_string(entry).map_err(|e| {
        IntakeError::Refused(vec![format!("the journal line could not be made: {e}")])
    })?;
    line.push('\n');
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .open(&path)
        .map_err(io_err(&path))?;
    // A torn last line (a crash in mid-append) is closed first, so this
    // line stands on its own.
    let len = f.metadata().map_err(io_err(&path))?.len();
    if len > 0 {
        let mut last = [0u8; 1];
        f.seek(SeekFrom::Start(len - 1)).map_err(io_err(&path))?;
        f.read_exact(&mut last).map_err(io_err(&path))?;
        if last[0] != b'\n' {
            line.insert(0, '\n');
        }
    }
    // One write call per line.
    f.write_all(line.as_bytes()).map_err(io_err(&path))?;
    f.sync_data().map_err(io_err(&path))?;
    Ok(())
}

/// Append a line. A failure does not undo the operation (it has happened);
/// it comes back as a warning line for the result. The caller holds the lock.
pub(crate) fn note(held: &WriteLock, data_dir: &Path, entry: &JournalEntry) -> Option<String> {
    let r = crate::write::fault("journal-append").map_err(|e| io_err(&journal_path(data_dir))(e));
    r.and_then(|()| append(held, data_dir, entry))
        .err()
        .map(|e| journal_warning(&entry.op, &e))
}

/// The warning line of a run log line that was not written.
pub fn journal_warning(op: &str, e: &IntakeError) -> String {
    moneypenny_facts::one_line(&format!(
        "the run log line for {op} was not written ({e}); the operation itself stands"
    ))
}

/// The run log as read: the lines that parse, and how many did not.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Journal {
    pub entries: Vec<JournalEntry>,
    /// Lines that did not parse: a torn last line after a crash, or damage.
    pub unreadable: usize,
}

/// Read the run log. A missing log is empty; unreadable lines (a torn last
/// line) are skipped and counted.
pub fn read_journal(data_dir: &Path) -> Result<Journal, IntakeError> {
    read_journal_since(data_dir, 0).map(|(j, _)| j)
}

/// Read the run log from byte `from` on (the end position an earlier read
/// returned), so a long log is not read again from the start; the entries
/// and the new end position. From the start when `from` is past the end or
/// not at the start of a line (the log was replaced).
pub fn read_journal_since(data_dir: &Path, from: u64) -> Result<(Journal, u64), IntakeError> {
    let path = journal_path(data_dir);
    let mut f = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((Journal::default(), 0)),
        Err(e) => return Err(io_err(&path)(e)),
    };
    let len = f.metadata().map_err(io_err(&path))?.len();
    let mut start = from;
    if start > len {
        start = 0;
    } else if start > 0 {
        let mut b = [0u8; 1];
        f.seek(SeekFrom::Start(start - 1)).map_err(io_err(&path))?;
        f.read_exact(&mut b).map_err(io_err(&path))?;
        if b[0] != b'\n' {
            start = 0;
        }
    }
    f.seek(SeekFrom::Start(start)).map_err(io_err(&path))?;
    let mut bytes = Vec::new();
    f.read_to_end(&mut bytes).map_err(io_err(&path))?;
    // The end position is after the last whole line: a torn or unfinished
    // last line is counted as unreadable now and read again next time.
    let whole = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let end = start + whole as u64;
    let text = String::from_utf8_lossy(&bytes);
    Ok((parse_lines(&text), end))
}

/// The run log lines between two positions a read returned: `from` (where
/// an earlier read ended) up to `to` (a checked cut-off). A log shorter than
/// `to` is read to its end.
pub(crate) fn read_journal_between(
    data_dir: &Path,
    from: u64,
    to: u64,
) -> Result<Journal, IntakeError> {
    let path = journal_path(data_dir);
    let mut f = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Journal::default()),
        Err(e) => return Err(io_err(&path)(e)),
    };
    f.seek(SeekFrom::Start(from)).map_err(io_err(&path))?;
    let mut bytes = Vec::new();
    f.take(to.saturating_sub(from))
        .read_to_end(&mut bytes)
        .map_err(io_err(&path))?;
    Ok(parse_lines(&String::from_utf8_lossy(&bytes)))
}

/// Bytes before a cut-off that its check covers.
const CUTOFF_WINDOW: u64 = 4096;

/// The bytes of the run log just before `end`; `None` when the log is
/// shorter than `end`. A missing log is empty.
fn window_before(data_dir: &Path, end: u64) -> Result<Option<Vec<u8>>, IntakeError> {
    let path = journal_path(data_dir);
    let mut f = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok((end == 0).then(Vec::new));
        }
        Err(e) => return Err(io_err(&path)(e)),
    };
    let len = f.metadata().map_err(io_err(&path))?.len();
    if end > len {
        return Ok(None);
    }
    let start = end.saturating_sub(CUTOFF_WINDOW);
    f.seek(SeekFrom::Start(start)).map_err(io_err(&path))?;
    let mut bytes = Vec::new();
    f.take(end - start)
        .read_to_end(&mut bytes)
        .map_err(io_err(&path))?;
    Ok(Some(bytes))
}

/// The cut-off a digest prints for the run log read up to `end` (a
/// position after a whole line): the position and a check over the bytes
/// before it, for example `18342-3fa9c2d1`. The check tells a cut-off of
/// this log from a typed, guessed or stale one.
pub(crate) fn cutoff_at(data_dir: &Path, end: u64) -> Result<String, IntakeError> {
    let window = window_before(data_dir, end)?.unwrap_or_default();
    let sum = moneypenny_facts::sha256_hex(&window);
    Ok(format!("{end}-{}", sum.get(..8).unwrap_or(&sum)))
}

/// Check a cut-off given back by the person or the session against the run
/// log and the position the last read digest ended at (`marked`); its
/// position when it is one a digest of this log printed, at or after
/// `marked`, with the position to read from (`marked`, or the start when
/// the log no longer reaches it). Otherwise the reason, which says where to
/// get a good one.
pub(crate) fn check_cutoff(data_dir: &Path, text: &str, marked: u64) -> Result<(u64, u64), String> {
    let marked = match window_before(data_dir, marked) {
        Ok(Some(w)) if marked == 0 || w.last() == Some(&b'\n') => marked,
        _ => 0,
    };
    let again = "show the digest again and give its read_until line";
    let t = text.trim();
    let parsed = t.split_once('-').and_then(|(pos, sum)| {
        let ok = !pos.is_empty()
            && pos.len() <= 20
            && pos.bytes().all(|b| b.is_ascii_digit())
            && sum.len() == 8
            && sum.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        ok.then(|| pos.parse::<u64>().ok().map(|p| (p, sum)))
            .flatten()
    });
    let Some((end, sum)) = parsed else {
        return Err(format!(
            "`{}` is not a cut-off: it looks like 18342-3fa9c2d1; {again}",
            moneypenny_facts::one_line(&t.chars().take(40).collect::<String>())
        ));
    };
    let window = match window_before(data_dir, end) {
        Ok(Some(w)) => w,
        Ok(None) => {
            return Err(format!(
                "cut-off {t} lies beyond the end of the run log, so no digest of this data folder printed it; {again}"
            ));
        }
        Err(e) => return Err(format!("the run log could not be read: {e}")),
    };
    let whole_line = end == 0 || window.last() == Some(&b'\n');
    let own = moneypenny_facts::sha256_hex(&window);
    if !whole_line || own.get(..8) != Some(sum) {
        return Err(format!(
            "cut-off {t} does not match the run log (not printed by a digest of this data folder, or the log was replaced); {again}"
        ));
    }
    if end < marked {
        return Err(format!(
            "cut-off {t} is from a digest older than the one last marked read; nothing up to it is left to act on; {again}"
        ));
    }
    Ok((marked, end))
}

fn parse_lines(text: &str) -> Journal {
    let mut j = Journal::default();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        match serde_json::from_str::<JournalEntry>(line) {
            Ok(e) => j.entries.push(e),
            Err(_) => j.unreadable += 1,
        }
    }
    j
}

/// The write lock with the run log, for operations outside this crate
/// (bank import, acknowledgement): take it before acting, append the line
/// after, drop it at the end.
#[derive(Debug)]
pub struct JournalLock {
    lock: WriteLock,
    data_dir: PathBuf,
}

impl JournalLock {
    /// Take the data folder's write lock, waiting briefly for a running
    /// write; [`IntakeError::Busy`] when it does not finish.
    pub fn acquire(data_dir: &Path) -> Result<JournalLock, IntakeError> {
        if !data_dir.is_dir() {
            return Err(IntakeError::DataNotFound(data_dir.to_path_buf()));
        }
        let lock = WriteLock::acquire(data_dir, None).map_err(IntakeError::from_lock)?;
        Ok(JournalLock {
            lock,
            data_dir: data_dir.to_path_buf(),
        })
    }

    /// Append one line under the held lock.
    pub fn append(&self, entry: &JournalEntry) -> Result<(), IntakeError> {
        append(&self.lock, &self.data_dir, entry)
    }
}

/// The data folder of a bank store at `<data>/_moneypenny/<file>`, where its
/// operations are logged; `None` for a store elsewhere.
pub fn data_dir_of_store(db: &Path) -> Option<PathBuf> {
    let moneypenny = db.parent()?;
    if moneypenny.file_name()? != "_moneypenny" {
        return None;
    }
    let data = moneypenny.parent()?;
    let data = if data.as_os_str().is_empty() {
        Path::new(".")
    } else {
        data
    };
    data.is_dir().then(|| data.to_path_buf())
}

/// Record a note about an inbox file the session could not read or file
/// (unattended run): the file stays where it is, the digest shows the note.
pub fn note_inbox_file(cfg: &IntakeConfig, file: &str, text: &str) -> Result<String, IntakeError> {
    let root = cfg.require_data()?;
    let segs = crate::safety::plain_segments(file).map_err(|e| IntakeError::Refused(vec![e]))?;
    let rel = segs.join("/");
    let inbox_prefix = format!("{}/", cfg.inbox_dir);
    if !rel.starts_with(&inbox_prefix) || segs.len() > 3 {
        return Err(IntakeError::Refused(vec![format!(
            "`{rel}` is not a file of the inbox; give the path as the inbox listing shows it"
        )]));
    }
    let abs = segs.iter().fold(root.to_path_buf(), |p, s| p.join(s));
    if !abs.is_file() || crate::safety::is_link(&abs) {
        return Err(IntakeError::Refused(vec![format!(
            "`{rel}` is not a file in the inbox"
        )]));
    }
    let text = moneypenny_facts::one_line(text.trim());
    if text.is_empty() {
        return Err(IntakeError::Refused(vec!["the note is empty".into()]));
    }
    let text: String = text.chars().take(500).collect();
    let sha = moneypenny_facts::sha256_file(&abs).map_err(io_err(&abs))?;
    let lock = WriteLock::acquire(root, None).map_err(IntakeError::from_lock)?;
    append(
        &lock,
        root,
        &JournalEntry::new("inbox_note", "noted")
            .path(rel.clone(), sha)
            .detail(text),
    )?;
    Ok(rel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::data_copy;

    #[test]
    fn lines_round_trip_and_a_torn_line_is_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        assert_eq!(read_journal(root).unwrap(), Journal::default());
        let j = JournalLock::acquire(root).unwrap();
        let e = JournalEntry::new("review", "ok")
            .id("2026-11-28-x")
            .path("vertraege/akten/x.md", "ab".repeat(32))
            .detail("line one\nline two");
        j.append(&e).unwrap();
        // A crash in mid-append leaves a torn line.
        let p = root.join(JOURNAL_FILE);
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        f.write_all(br#"{"time":"2026-12-04T0"#).unwrap();
        drop(f);
        let r = read_journal(root).unwrap();
        assert_eq!(r.entries, vec![e.clone()]);
        assert_eq!(r.unreadable, 1);
        assert_eq!(r.entries[0].detail.as_deref(), Some("line one / line two"));
        // The next line starts on its own line.
        j.append(&JournalEntry::new("pull", "ok")).unwrap();
        let r = read_journal(root).unwrap();
        assert_eq!(r.entries.len(), 2);
        assert_eq!(r.unreadable, 1);
        assert_eq!(r.entries[1].op, "pull");
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.ends_with("\n"));
        assert!(
            !text.contains("\"ids\":[]"),
            "empty lists are left out: {text}"
        );
        assert!(now_stamp() > e.time || now_stamp() == e.time);
    }

    #[test]
    fn reading_from_a_position_and_a_failed_append_is_a_warning() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        assert_eq!(
            read_journal_since(root, 7).unwrap(),
            (Journal::default(), 0)
        );
        let j = JournalLock::acquire(root).unwrap();
        j.append(&JournalEntry::new("pull", "ok")).unwrap();
        let (r, end) = read_journal_since(root, 0).unwrap();
        assert_eq!(r.entries.len(), 1);
        j.append(&JournalEntry::new("review", "ok")).unwrap();
        let (r, end2) = read_journal_since(root, end).unwrap();
        assert_eq!(r.entries.len(), 1);
        assert_eq!(r.entries[0].op, "review");
        assert!(end2 > end);
        assert!(read_journal_since(root, end2).unwrap().0.entries.is_empty());
        // Past the end or in mid-line (the log was replaced): from the start.
        assert_eq!(
            read_journal_since(root, end2 + 10).unwrap().0.entries.len(),
            2
        );
        assert_eq!(read_journal_since(root, 3).unwrap().0.entries.len(), 2);
        drop(j);
        let lock = WriteLock::acquire(root, None).unwrap();
        crate::write::faults::set(Some("journal-append"));
        let w = note(&lock, root, &JournalEntry::new("pull", "ok"));
        crate::write::faults::set(None);
        let w = w.unwrap();
        assert!(w.contains("run log line for pull was not written"), "{w}");
        assert!(w.contains("the operation itself stands"), "{w}");
        assert!(note(&lock, root, &JournalEntry::new("pull", "ok")).is_none());
    }

    #[test]
    fn concurrent_appends_never_interleave() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let threads: Vec<_> = (0..6)
            .map(|t| {
                let root = root.clone();
                std::thread::spawn(move || {
                    for i in 0..15 {
                        // Six writers in a loop may wait longer than the
                        // lock's patience; a refused one tries again.
                        let j = loop {
                            match JournalLock::acquire(&root) {
                                Ok(j) => break j,
                                Err(IntakeError::Busy(_)) => continue,
                                Err(e) => panic!("{e}"),
                            }
                        };
                        j.append(
                            &JournalEntry::new("bank_ack", "ok")
                                .id(format!("t{t}-{i}"))
                                .detail("x".repeat(2000)),
                        )
                        .unwrap();
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let r = read_journal(&root).unwrap();
        assert_eq!(r.unreadable, 0);
        assert_eq!(r.entries.len(), 90);
        let mut ids: Vec<&str> = r.entries.iter().map(|e| e.ids[0].as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 90);
    }

    #[test]
    fn store_folders_and_inbox_notes() {
        let tmp = data_copy();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("_moneypenny")).unwrap();
        assert_eq!(
            data_dir_of_store(&root.join("_moneypenny").join("moneypenny.db")).as_deref(),
            Some(root)
        );
        assert_eq!(data_dir_of_store(&root.join("bank.db")), None);
        let cfg = IntakeConfig::new(root);
        let name = std::fs::read_dir(root.join("eingang"))
            .unwrap()
            .map(|e| e.unwrap())
            .find(|e| e.path().is_file())
            .unwrap()
            .file_name()
            .to_string_lossy()
            .into_owned();
        let rel = note_inbox_file(&cfg, &format!("eingang/{name}"), "page 2 unreadable").unwrap();
        let r = read_journal(root).unwrap();
        assert_eq!(r.entries[0].op, "inbox_note");
        assert_eq!(r.entries[0].paths, vec![rel]);
        assert_eq!(r.entries[0].detail.as_deref(), Some("page 2 unreadable"));
        for bad in [
            "vertraege/akten/x.md",
            "eingang/missing.pdf",
            "../x",
            "eingang",
        ] {
            assert!(note_inbox_file(&cfg, bad, "x").is_err(), "{bad}");
        }
        assert!(note_inbox_file(&cfg, &format!("eingang/{name}"), "  ").is_err());
    }
}
