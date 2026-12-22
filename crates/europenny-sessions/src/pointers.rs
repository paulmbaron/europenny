//! What earlier chats worked on, for archives from before it was kept.
//!
//! Such an archive has only the files the client's file tools wrote. The
//! sweep reads each such transcript once more, newest chat first, exactly as
//! far as it is archived and only when it still hashes the same, and
//! appends what the turns worked on to a `read` line. The messages, their
//! positions, the points read and the stamps stay as they are, no stretch
//! starts, and a chat whose transcript is gone keeps what it has.

use std::path::{Path, PathBuf};

use europenny_intake::{JournalEntry, JournalLock};
use serde::{Deserialize, Serialize};

use crate::agents::{AGENT_BYTES, add_agents};
use crate::archive::{
    ArchiveLine, ArchivedMessage, RAW_FOLDER, archiving, by_newer, known_hash, latest_by_newer,
    read_archive_print, write_lines,
};
use crate::error::SessionError;
use crate::kinds::Page;
use crate::names::transcript_path_problem;
use crate::queue::{
    QueueEntry, SessionsConfig, State, SweepReport, newest, read_queue, store_queue,
};
use crate::transcript::{
    Touched, Transcript, TranscriptError, TypedMessage, is_zero, read_transcript_file_at,
};

/// The version of what the archive keeps of a turn's work.
pub(crate) const POINTER_VERSION: u32 = 1;

/// What one archived turn worked on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnPointers {
    pub position: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub files_more: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub named: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub named_more: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub read_more: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pages: Vec<Page>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
}

impl TurnPointers {
    fn of(m: ArchivedMessage) -> TurnPointers {
        TurnPointers {
            position: m.position,
            files: m.files,
            files_more: m.files_more,
            named: m.named,
            named_more: m.named_more,
            read: m.read,
            read_more: m.read_more,
            pages: m.pages,
            folders: m.folders,
            until: m.until,
        }
    }

    pub(crate) fn apply(self, m: &mut ArchivedMessage) {
        m.files = self.files;
        m.files_more = self.files_more;
        m.named = self.named;
        m.named_more = self.named_more;
        m.read = self.read;
        m.read_more = self.read_more;
        m.pages = self.pages;
        m.folders = self.folders;
        m.until = self.until;
    }
}

/// True for an archived chat whose transcript was still there when last
/// looked at and that was not read for what it worked on. A pure decision.
pub(crate) fn pointers_due(e: &QueueEntry) -> bool {
    !matches!(
        e.state,
        State::Own | State::Refused | State::Gone | State::Archived | State::Unreadable
    ) && e.forgotten.is_none()
        && e.archived.is_some()
        && e.archived_pointers.is_none()
        && !by_newer(e)
        && transcript_path_problem(&e.transcript).is_none()
}

/// What the turns of `t` worked on beyond what the archived `messages` say:
/// the same turns, by position and place in the transcript. A pure decision.
fn gained(messages: &[ArchivedMessage], t: &Transcript) -> Vec<TurnPointers> {
    let known = |m: &TypedMessage| {
        let i = messages.binary_search_by_key(&m.position, |l| l.position);
        i.ok()
            .and_then(|i| messages.get(i))
            .filter(|l| l.start == m.start && l.time == m.time)
    };
    t.messages
        .iter()
        .filter_map(|m| {
            let l = known(m)?;
            let mut k = l.typed();
            k.files_more = k.files_more.max(m.files_more);
            k.named_more = k.named_more.max(m.named_more);
            k.read_more = k.read_more.max(m.read_more);
            k.touch(Touched {
                files: m.files.clone(),
                targets: m.named.clone(),
                mentions: Vec::new(),
                read: m.read.clone(),
                pages: m.pages.clone(),
                folders: m.folders.clone(),
                until: m.until.clone(),
            });
            let a = ArchivedMessage::of(&k);
            (a != *l).then(|| TurnPointers::of(a))
        })
        .collect()
}

/// Read one chat again. The transcript bytes read; `None` when it was left
/// for a later sweep.
fn reread_one(data: &Path, session: &str, now: &str) -> Result<Option<u64>, SessionError> {
    let q = read_queue(data)?;
    let Some(e) = q.entries.iter().find(|e| e.session_id == session) else {
        return Ok(None);
    };
    let path = PathBuf::from(&e.transcript);
    if std::fs::symlink_metadata(&path).map_or(true, |m| europenny_intake::not_local(&m)) {
        return Ok(None);
    }
    let before = read_archive_print(data, session)?;
    if latest_by_newer(before.as_ref()) {
        return Ok(None);
    }
    let stretch = before.as_ref().and_then(|(a, _)| a.latest());
    let mut line = None;
    let mut read = 0;
    if let Some((s, (n, h))) = stretch.and_then(|s| Some((s, s.reach()?))) {
        match read_transcript_file_at(&path, n, Some(session), &[]) {
            Ok(mut t) if known_hash(&t, n) == Some(h) => {
                read = n + add_agents(&mut t, &path, session, None, AGENT_BYTES, None);
                let pointers = gained(&s.messages, &t);
                line = (!pointers.is_empty()).then(|| ArchiveLine::Read {
                    bytes: n,
                    hash: h.to_string(),
                    at: now.to_string(),
                    stats: None,
                    pointers,
                });
            }
            Err(TranscriptError::Io(_)) => return Ok(None),
            // Rewritten or unreadable since: a changed transcript is taken
            // in anew by the archive step, with what its turns worked on.
            _ => read = n,
        }
    }
    let lock = JournalLock::acquire(data)?;
    let mut q = read_queue(data)?;
    let now_print = read_archive_print(data, session)?;
    let same = now_print.as_ref().map(|(_, p)| p) == before.as_ref().map(|(_, p)| p);
    let Some(e) = q
        .entries
        .iter_mut()
        .find(|e| e.session_id == session)
        .filter(|e| same && pointers_due(e))
    else {
        return Ok(None);
    };
    if let Some(l) = line {
        write_lines(&lock, session, &[l])?;
    }
    e.archived_pointers = Some(POINTER_VERSION);
    store_queue(&lock, &q)?;
    Ok(Some(read))
}

/// The sweep's last step: earlier chats, newest first, at most `bound`
/// bytes of transcripts (the one that crosses it is finished).
pub(crate) fn sweep_pointers(
    data: &Path,
    cfg: &SessionsConfig,
    now: &str,
    dry_run: bool,
    rep: &mut SweepReport,
    bound: u64,
) -> Result<(), SessionError> {
    let entries = read_queue(data)?.entries;
    let mut due: Vec<&QueueEntry> = entries
        .iter()
        .filter(|e| archiving(cfg, e) && pointers_due(e))
        .collect();
    let a = &mut rep.archive;
    if dry_run {
        a.reread_left = due.len();
        return Ok(());
    }
    due.sort_by(|a, b| {
        newest(b)
            .cmp(newest(a))
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    let mut bytes = 0;
    for e in due {
        if bytes >= bound {
            a.reread_left += 1;
            continue;
        }
        match reread_one(data, &e.session_id, now) {
            Ok(Some(n)) => {
                bytes += n;
                a.reread += 1;
            }
            Ok(None) => a.reread_left += 1,
            Err(err) => a.warnings.push(format!(
                "session {} was not read again for what it worked on: {err}",
                e.session_id
            )),
        }
    }
    if a.reread > 0 {
        let lock = JournalLock::acquire(data)?;
        a.warnings.extend(
            lock.note(
                &JournalEntry::new("session_archive", "ok")
                    .path(RAW_FOLDER, "")
                    .detail(format!(
                        "{} earlier chats read again for what they worked on, {} wait for the next sweep",
                        a.reread, a.reread_left
                    )),
            ),
        );
    }
    Ok(())
}
