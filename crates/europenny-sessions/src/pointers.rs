//! What earlier chats worked on, what was pasted into them and what the
//! person took back in them, for archives from before it was kept.
//!
//! Such an archive has only the files the client's file tools wrote, or of a
//! paste only the length. The sweep reads each such transcript once more,
//! newest chat first, exactly as far as it is archived and only when it
//! still hashes the same, and appends what the turns lack to a `read` line,
//! and a `withdrawn` or `restored` line per message taken back, or given
//! back since: a version that knows no rewinds may have read the chat between.
//! The messages, their positions, the points read and the stamps stay as
//! they are, no stretch starts, and a chat whose transcript is gone keeps
//! what it has.
//!
//! That a chat was read for this stands in the last `read` line of its
//! archive (`work`), not in the queue: a version that does not know a field
//! of the queue refuses it, and a chat open during an update runs one.
//! Such a version, a digest and a note append a line without it, and the
//! chat is read again.

use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};

use europenny_intake::{JournalEntry, JournalLock};
use serde::{Deserialize, Serialize};

use crate::agents::{AGENT_BYTES, add_agents};
use crate::archive::{
    ArchiveLine, ArchivedMessage, RAW_FOLDER, Stretch, archive_path, archiving, by_newer,
    known_hash, latest_by_newer, read_archive_print, write_lines,
};
use crate::client::Client;
use crate::error::SessionError;
use crate::kinds::Page;
use crate::names::transcript_path_problem;
use crate::queue::{
    QueueEntry, SessionsConfig, State, SweepReport, hide_entry, newest, read_queue, sessions_config,
};
use crate::transcript::{
    Paste, Segment, Touched, Transcript, TranscriptError, TypedMessage, is_zero,
    read_transcript_file_at,
};

/// The version of what the archive keeps of a turn beside its words: 1 what
/// it worked on, 2 also what was pasted, 3 what a rewind of a Claude Code
/// chat took back.
pub(crate) const POINTER_VERSION: u32 = 3;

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
    #[serde(default, skip_serializing_if = "is_zero")]
    pub unresolved: usize,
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
    /// What was pasted into the message, when its line lacks it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pastes: Vec<Paste>,
}

impl TurnPointers {
    fn of(m: ArchivedMessage) -> TurnPointers {
        TurnPointers {
            position: m.position,
            files: m.files,
            files_more: m.files_more,
            named: m.named,
            named_more: m.named_more,
            unresolved: m.unresolved,
            read: m.read,
            read_more: m.read_more,
            pages: m.pages,
            folders: m.folders,
            until: m.until,
            pastes: m.pastes,
        }
    }

    pub(crate) fn apply(self, m: &mut ArchivedMessage) {
        m.files = self.files;
        m.files_more = self.files_more;
        m.named = self.named;
        m.named_more = self.named_more;
        m.unresolved = self.unresolved;
        m.read = self.read;
        m.read_more = self.read_more;
        m.pages = self.pages;
        m.folders = self.folders;
        m.until = self.until;
        if !self.pastes.is_empty() {
            m.pastes = self.pastes;
        }
    }
}

/// True for an archived chat this version may read again. A pure decision.
pub(crate) fn may_reread(e: &QueueEntry) -> bool {
    !matches!(e.state, State::Own | State::Refused | State::Unreadable)
        && e.forgotten.is_none()
        && e.archived.is_some()
        && !by_newer(e)
        && transcript_path_problem(&e.transcript).is_none()
}

/// True when the transcript is there, on this machine.
pub(crate) fn at_hand(e: &QueueEntry) -> bool {
    std::fs::symlink_metadata(&e.transcript)
        .is_ok_and(|m| m.is_file() && !europenny_intake::not_local(&m))
}

/// The most bytes of a `read` line without pointers.
const LAST_LINE: u64 = 8 * 1024;

/// The end of an archive's file; empty when it cannot be read.
fn end_of(data: &Path, session: &str) -> Vec<u8> {
    let end = || -> std::io::Result<Vec<u8>> {
        let mut f = std::fs::File::open(archive_path(data, session))?;
        let len = f.metadata()?.len();
        f.seek(SeekFrom::Start(len.saturating_sub(LAST_LINE)))?;
        let mut v = Vec::new();
        f.take(LAST_LINE).read_to_end(&mut v)?;
        Ok(v)
    };
    end().unwrap_or_default()
}

/// True when the archive's last line says that the chat was read for all
/// this version keeps of it. Reads the end of the file only.
fn marked(data: &Path, session: &str) -> bool {
    let end = end_of(data, session);
    let line = end.trim_ascii_end().rsplit(|b| *b == b'\n').next();
    matches!(
        line.map(serde_json::from_slice::<ArchiveLine>),
        Some(Ok(ArchiveLine::Read { work: Some(w), .. })) if w >= POINTER_VERSION
    )
}

/// How many earlier chats wait to be read again for what a rewind took back
/// in them: until then such words are still found. Codex chats need no second
/// read for it. A chat only a digest took in has no mark that says which
/// version did: it is not counted, and the next sweep reads it. Reads the end of each archive only.
pub(crate) fn waiting(data: &Path, cfg: &SessionsConfig, entries: &[QueueEntry]) -> usize {
    let older = |session: &str| {
        let end = end_of(data, session);
        let lines = end.split(|b| *b == b'\n').filter_map(|l| {
            match serde_json::from_slice::<ArchiveLine>(l) {
                Ok(ArchiveLine::Read { work, .. }) => work,
                _ => None,
            }
        });
        lines.max().is_some_and(|w| w < POINTER_VERSION)
    };
    let waits = |e: &&QueueEntry| {
        Client::of(&e.transcript) == Client::ClaudeCode
            && archiving(cfg, e)
            && may_reread(e)
            && older(&e.session_id)
            && at_hand(e)
    };
    entries.iter().filter(waits).count()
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
            k.unresolved = k.unresolved.max(m.unresolved);
            k.read_more = k.read_more.max(m.read_more);
            k.touch(Touched {
                files: m.files.clone(),
                targets: m.named.clone(),
                unresolved: 0,
                read: m.read.clone(),
                pages: m.pages.clone(),
                folders: m.folders.clone(),
                until: m.until.clone(),
                ..Touched::default()
            });
            if k.pastes.is_empty() {
                k.pastes.clone_from(&m.pastes);
            }
            let mut a = ArchivedMessage::of(&k);
            (a != *l).then(|| {
                if !l.pastes.is_empty() {
                    a.pastes.clear();
                }
                TurnPointers::of(a)
            })
        })
        .collect()
}

/// True when the archive has all a second read could give: its work was read
/// already, no paste is known by its length only, and its rewinds are known
/// (of a Codex chat they always were).
fn complete(s: &Stretch, client: Client) -> bool {
    s.work.is_some_and(|w| w >= 3 || client == Client::Codex)
        && s.messages.iter().all(|m| {
            let pasted = |x: &&Segment| matches!(x, Segment::Pasted(_));
            m.pastes.len() == m.segments.iter().filter(pasted).count()
        })
}

/// Read one chat again. The transcript bytes read; `None` when it was left
/// for a later sweep.
fn reread_one(data: &Path, session: &str, now: &str) -> Result<Option<u64>, SessionError> {
    let q = read_queue(data)?;
    let Some(e) = q.entries.iter().find(|e| e.session_id == session) else {
        return Ok(None);
    };
    let path = PathBuf::from(&e.transcript);
    let before = read_archive_print(data, session)?;
    if latest_by_newer(before.as_ref()) {
        return Ok(None);
    }
    let stretch = before.as_ref().and_then(|(a, _)| a.latest());
    let Some((s, (n, h))) = stretch.and_then(|s| Some((s, s.reach()?))) else {
        return Ok(None);
    };
    let again = || read_transcript_file_at(&path, n, Some(session), &[]);
    let (mut back, mut restored) = (Vec::new(), Vec::new());
    let (pointers, read) = match (!complete(s, Client::of(&e.transcript))).then(again) {
        // Only the mark is missing: the transcript is not needed.
        None => (Vec::new(), before.as_ref().map_or(0, |(_, p)| p.0)),
        Some(Ok(mut t)) if known_hash(&t, n) == Some(h) => {
            back = before
                .as_ref()
                .map_or(back, |(a, _)| a.withdrawn_by(&t, true));
            // What is given back obeys the chat's boundary like any words.
            let mut seen = t.clone();
            let cfg = sessions_config(data)?;
            if hide_entry(e, Ok(&cfg), &mut seen).is_err() {
                return Ok(None);
            }
            if let Some((a, _)) = &before {
                restored = a.restored_by(&seen);
            }
            let agents = add_agents(&mut t, &path, session, None, AGENT_BYTES, None);
            (gained(&s.messages, &t), n + agents)
        }
        Some(Err(TranscriptError::Io(_))) => return Ok(None),
        // Rewritten or unreadable since: a changed transcript is taken in
        // anew by the archive step, with what its turns worked on.
        _ => (Vec::new(), n),
    };
    let line = |work, pointers| ArchiveLine::Read {
        bytes: n,
        hash: h.to_string(),
        at: now.to_string(),
        stats: None,
        work,
        pointers,
    };
    // The mark on a line of its own, so that the end of the file tells.
    let mut lines = vec![line(Some(POINTER_VERSION), Vec::new())];
    if !pointers.is_empty() {
        lines.insert(0, line(None, pointers));
    }
    let back = back
        .into_iter()
        .map(|(stretch, position)| ArchiveLine::Withdrawn {
            stretch,
            position,
            at: now.to_string(),
        });
    let restored = restored.into_iter().map(|m| ArchiveLine::Restored {
        stretch: s.number,
        at: now.to_string(),
        message: Box::new(m),
    });
    lines.splice(0..0, back.chain(restored));
    let lock = JournalLock::acquire(data)?;
    let q = read_queue(data)?;
    let now_print = read_archive_print(data, session)?;
    let same = now_print.as_ref().map(|(_, p)| p) == before.as_ref().map(|(_, p)| p);
    let still = |e: &QueueEntry| e.session_id == session && may_reread(e);
    if !same || !q.entries.iter().any(still) {
        return Ok(None);
    }
    write_lines(&lock, session, &lines)?;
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
        .filter(|e| {
            archiving(cfg, e) && may_reread(e) && at_hand(e) && !marked(data, &e.session_id)
        })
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
