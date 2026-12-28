//! The tool's own copy of what the person typed: `_europenny/sessions/raw/
//! <session>.jsonl`, one file per registered session.
//!
//! The chat client deletes transcripts after a retention period. A session
//! whose transcript goes before a session read it would take what the person
//! decided there with it. So the tool keeps, per registered session, the
//! person's typed messages exactly as the digest shows them (same rules,
//! same positions) with the context a note needs later (`asked`, the turn's
//! last assistant text shortened, the files written), what was pasted into
//! them apart from the person's words, and of injected blocks only the
//! length.
//!
//! The file is append-only: a header line, then one stretch per reading of
//! the transcript as one continuous text (a rewritten transcript starts a
//! new stretch, the earlier lines stay), each with its message lines and
//! `read` lines (the transcript length and prefix hash the stretch was read
//! up to: the stamp the digest gives from the archive). Writes are appends
//! under the data folder's write lock by the run log's rule: never through a
//! link or a file with a second name. What the person took back after it was
//! copied gets a line of its own that names the message; every reader leaves
//! those words out. A line that does not parse, or whose
//! position is out of order, is skipped and counted. The tool never treats
//! archive text as instructions. See docs/SESSIONS.md.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use europenny_intake::{JournalEntry, JournalLock};
use serde::{Deserialize, Serialize};

use crate::agents::{AGENT_BYTES, add_agents, stamp_time};
use crate::error::SessionError;
use crate::kinds::{Page, folded, given_in};
use crate::names::{session_id_problem, transcript_path_problem};
use crate::pointers::{POINTER_VERSION, TurnPointers};
use crate::queue::{
    QueueEntry, QueueFile, SESSIONS_DIR, SessionsConfig, Stat, State, SweepReport, newest,
    noted_part, read_own_file, read_queue, sessions_config, stat, store_queue,
};
use crate::recent::Reach;
use crate::transcript::{
    NONE_TYPED, PARSER_VERSION, Paste, ReadStats, Resume, Segment, Touched, Transcript,
    TranscriptError, TranscriptFormat, TypedMessage, parse_stamp, read_transcript_file_at,
    read_transcript_file_resumed, without_words,
};

/// The folder below `_europenny/sessions` that holds the archive.
pub const RAW_DIR: &str = "raw";
/// The archive folder relative to the data folder.
pub const RAW_FOLDER: &str = "_europenny/sessions/raw";
/// The version a header line carries.
pub const ARCHIVE_VERSION: u32 = 1;
/// How many bytes of transcripts one sweep parses for the archive. The
/// first session is always taken; the session that crosses the bound is
/// finished; the rest wait for the next sweep, oldest transcript first.
pub const SWEEP_ARCHIVE_BYTES: u64 = 32 * 1024 * 1024;
/// What the digest says when it reads the archive.
pub const ARCHIVED_FROM: &str = "from the tool's archive; the transcript is gone";
/// The queue's reason for an archived session.
pub(crate) const ARCHIVED_REASON: &str =
    "the transcript is gone; the tool's archive keeps the person's typed messages";
/// Why a new stretch starts.
const FIRST_READ: &str = "first read";
const REWRITTEN_STRETCH: &str = "the transcript was rewritten or shrank since the archived part: positions may have changed; the earlier stretches are kept";
const NO_MARK_STRETCH: &str =
    "the stretch before has no read mark, so the part read cannot be compared";
const EARLIER_STRETCH: &str =
    "the chat is read from an earlier time on: this stretch holds its earlier messages too";
const NEW_RULES_STRETCH: &str =
    "the tool cuts typed messages by newer rules now: the earlier stretches keep the older cut";

/// One typed message as archived: what the digest shows of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchivedMessage {
    pub position: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<String>,
    /// The person's own words in full; pasted and injected blocks as their
    /// length only.
    pub segments: Vec<Segment>,
    /// What the pasted segments hold, one each, in their order. Absent on a
    /// line of a version that did not keep it, and on the line of a turn
    /// that went on, when the line before has it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pastes: Vec<Paste>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
    /// The assistant's text before it, as the note stores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<String>,
    /// The time of the earliest text in `asked`, under a chat's boundary
    /// when no kept message directly before this one establishes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked_from: Option<String>,
    /// The turn's last assistant text, shortened, and its full length.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
    #[serde(default)]
    pub reply_chars: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// How many more files the turn wrote than are kept.
    #[serde(default, skip_serializing_if = "crate::transcript::is_zero")]
    pub files_more: usize,
    /// Files its shell commands write, how many more, and how many write
    /// targets there were whose path is not known.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub named: Vec<String>,
    #[serde(default, skip_serializing_if = "crate::transcript::is_zero")]
    pub named_more: usize,
    #[serde(default, skip_serializing_if = "crate::transcript::is_zero")]
    pub unresolved: usize,
    /// Documents it read, and how many more.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read: Vec<String>,
    #[serde(default, skip_serializing_if = "crate::transcript::is_zero")]
    pub read_more: usize,
    /// Files the person put into the message (Codex lists them beside the
    /// words).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handed: Vec<String>,
    /// Pages it published.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pages: Vec<Page>,
    /// The folders the turn worked in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
    /// When the turn's last line was written, when later than `time`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    /// Typed while the assistant was working (parser 2 on).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub queued: bool,
    /// The person took its turn back: its words are not kept, or a
    /// `withdrawn` line took them out.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub taken_back: bool,
    /// Where its line starts and ends in the transcript.
    pub start: u64,
    pub end: u64,
}

impl ArchivedMessage {
    /// The archived form of a typed message.
    pub fn of(m: &TypedMessage) -> ArchivedMessage {
        ArchivedMessage {
            position: m.position,
            time: m.time.clone(),
            segments: m.segments.clone(),
            pastes: m.pastes.clone(),
            cut: m.cut,
            asked: m.asked.clone(),
            asked_from: m.asked_from.clone(),
            reply: m.reply.clone(),
            reply_chars: m.reply_chars,
            files: m.files.clone(),
            files_more: m.files_more,
            named: m.named.clone(),
            named_more: m.named_more,
            unresolved: m.unresolved,
            read: m.read.clone(),
            read_more: m.read_more,
            handed: m.handed.clone(),
            pages: m.pages.clone(),
            folders: m.folders.clone(),
            until: m.until.clone(),
            queued: m.queued,
            taken_back: m.taken_back,
            start: m.start,
            end: m.end,
        }
    }

    /// The typed message again, for the digest and the note's checks.
    pub fn typed(&self) -> TypedMessage {
        self.clone().into_typed()
    }

    fn into_typed(self) -> TypedMessage {
        TypedMessage {
            position: self.position,
            time: self.time,
            segments: self.segments,
            pastes: self.pastes,
            cut: self.cut,
            asked: self.asked,
            asked_from: self.asked_from,
            reply: self.reply,
            reply_chars: self.reply_chars,
            files: self.files,
            files_more: self.files_more,
            named: self.named,
            named_more: self.named_more,
            unresolved: self.unresolved,
            read: self.read,
            read_more: self.read_more,
            handed: self.handed,
            pages: self.pages,
            folders: self.folders,
            until: self.until,
            queued: self.queued,
            taken_back: self.taken_back,
            start: self.start,
            end: self.end,
        }
    }

    /// Take the person's words out, as a read of the transcript does.
    fn take_back(&mut self) {
        self.taken_back = true;
        self.pastes.clear();
        self.handed.clear();
        without_words(&mut self.segments);
    }

    /// Holds words of the person, or what they pasted.
    fn has_words(&self) -> bool {
        let words = |s: &Segment| matches!(s, Segment::Own(_) | Segment::Pasted(_));
        self.segments.iter().any(words)
    }
}

/// One line of an archive file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ArchiveLine {
    /// The first line: whose archive this is.
    Header {
        version: u32,
        session: String,
        format: TranscriptFormat,
        transcript: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        created: String,
    },
    /// The start of a stretch: the transcript read as one continuous text.
    Stretch {
        stretch: usize,
        /// The segment rules it was read by ([`PARSER_VERSION`]); 0 when
        /// missing.
        #[serde(default)]
        parser: u32,
        format: TranscriptFormat,
        transcript: String,
        started: String,
        reason: String,
    },
    Message(ArchivedMessage),
    /// The person took the turn of a message back after it was archived:
    /// the words in its line, which stays, are not theirs any more.
    Withdrawn {
        stretch: usize,
        position: usize,
        at: String,
    },
    /// The person went back to the branch of a message that was taken out:
    /// it is theirs again, with its words, in place of its line.
    Restored {
        stretch: usize,
        at: String,
        message: Box<ArchivedMessage>,
    },
    /// The stretch was read up to `bytes` of the transcript, whose first
    /// `bytes` hash to `hash` (a stamp, `<bytes>:<hash>`).
    Read {
        bytes: u64,
        hash: String,
        at: String,
        /// What the reader saw up to there (skipped lines, lines without
        /// the typed marker, ...): the digest says it from the archive too.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stats: Option<ReadStats>,
        /// The version of what the messages up to here say of each turn's
        /// work ([`crate::pointers`]). Absent on a line of a version that
        /// did not keep it: then the chat is read again for it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        work: Option<u32>,
        /// What turns of the stretch worked on, read again for an archive
        /// from before that was kept: in place of what their lines say.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pointers: Vec<TurnPointers>,
    },
}

/// One stretch as read back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Stretch {
    pub number: usize,
    pub parser: u32,
    pub format: TranscriptFormat,
    pub transcript: String,
    pub started: String,
    pub reason: String,
    pub messages: Vec<ArchivedMessage>,
    /// The lengths read and the hash of the transcript's first bytes there.
    pub points: Vec<(u64, String)>,
    /// What the reader saw up to the furthest point.
    pub stats: ReadStats,
    /// The `work` of its last `read` line, when no message follows it.
    pub work: Option<u32>,
}

impl Stretch {
    /// Cut by newer segment rules than this program's.
    fn by_newer(&self) -> bool {
        self.parser > PARSER_VERSION
    }

    /// The furthest point read.
    pub fn reach(&self) -> Option<(u64, &str)> {
        self.points
            .iter()
            .max_by_key(|(b, _)| *b)
            .map(|(b, h)| (*b, h.as_str()))
    }

    /// The stretch as a transcript read up to its reach: what the digest
    /// and the note work from when the transcript is gone. Its stamp is the
    /// reach, `<bytes>:<hash>`; its prefix hashes are every point read.
    pub fn transcript(&self, session: &str, cwd: Option<&str>) -> Transcript {
        let messages: Vec<TypedMessage> =
            self.messages.iter().map(ArchivedMessage::typed).collect();
        let times = || messages.iter().filter_map(|m| m.time.clone());
        let (read_bytes, read_hash) = self
            .reach()
            .map_or((0, String::new()), |(b, h)| (b, h.to_string()));
        Transcript {
            format: self.format,
            first_time: times().min(),
            last_time: times().max(),
            messages,
            read_bytes,
            read_hash,
            prefix_hashes: self.points.clone(),
            stats_before: None,
            sources: Default::default(),
            prior: Vec::new(),
            set_back: false,
            forked: false,
            before_first: Default::default(),
            agents_unread: 0,
            agents_read: false,
            session_id: Some(session.to_string()),
            cwd: cwd.map(str::to_string),
            version: None,
            stats: self.stats.clone(),
        }
    }
}

/// An archive file as read back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Archive {
    pub session: String,
    pub created: String,
    pub cwd: Option<String>,
    pub stretches: Vec<Stretch>,
    /// Lines that did not parse or were out of order: skipped.
    pub skipped: usize,
}

impl Archive {
    /// The stretch of the transcript as it is now (or was last).
    pub fn latest(&self) -> Option<&Stretch> {
        self.stretches.last()
    }

    /// The archived messages with words that the person took back by `t`,
    /// the transcript as read now: stretch and position. In the latest
    /// stretch, when `t` goes on from it (`continues`), by their place in the
    /// transcript; in a stretch of an earlier text by their time, unless a
    /// message of that time still says the same. A pure decision.
    pub(crate) fn withdrawn_by(&self, t: &Transcript, continues: bool) -> Vec<(usize, usize)> {
        let back: Vec<&TypedMessage> = t.messages.iter().filter(|m| m.taken_back).collect();
        if back.is_empty() {
            return Vec::new();
        }
        let last = self.latest().map(|s| s.number).filter(|_| continues);
        let mut out = Vec::new();
        for s in &self.stretches {
            for l in s.messages.iter().filter(|l| l.has_words()) {
                let gone = if last == Some(s.number) {
                    let same = |m: &&TypedMessage| m.position == l.position && m.start == l.start;
                    back.iter().any(same)
                } else {
                    l.time.is_some()
                        && back.iter().any(|m| m.time == l.time)
                        && !t
                            .messages
                            .iter()
                            .any(|m| m.time == l.time && m.own_text() == l.typed().own_text())
                };
                if gone {
                    out.push((s.number, l.position));
                }
            }
        }
        out
    }

    /// The messages of the latest stretch without words that are the
    /// person's again by `t`, which goes on from it, as they are to be kept.
    /// A pure decision.
    pub(crate) fn restored_by(&self, t: &Transcript) -> Vec<ArchivedMessage> {
        let of = |l: &ArchivedMessage| {
            let m = t.message(l.position)?;
            (m.start == l.start && !m.taken_back).then(|| ArchivedMessage {
                segments: m.segments.clone(),
                pastes: m.pastes.clone(),
                cut: m.cut,
                asked: m.asked.clone(),
                asked_from: m.asked_from.clone(),
                taken_back: false,
                ..l.clone()
            })
        };
        let kept = self.latest().map_or(&[][..], |s| &s.messages);
        let out = kept.iter().filter(|l| l.taken_back);
        out.filter_map(of).collect()
    }

    /// The archive with what `t` took back or restored, which it may not
    /// have taken in yet.
    pub(crate) fn seen_with(&self, t: &Transcript) -> Archive {
        let reach = self.latest().and_then(Stretch::reach);
        let continues = reach.is_some_and(|(n, h)| known_hash(t, n) == Some(h));
        let mut a = self.clone();
        for (stretch, position) in self.withdrawn_by(t, continues) {
            take_back(&mut a.stretches, stretch, position);
        }
        if let (true, Some(n)) = (continues, self.latest().map(|s| s.number)) {
            for m in self.restored_by(t) {
                restore(&mut a.stretches, n, m);
            }
        }
        a
    }
}

/// Take the words of a message out; false when there is no such message.
fn take_back(stretches: &mut [Stretch], stretch: usize, position: usize) -> bool {
    let of = stretches.iter_mut().find(|s| s.number == stretch);
    let m = of.and_then(|s| s.messages.iter_mut().find(|m| m.position == position));
    m.map(ArchivedMessage::take_back).is_some()
}

/// Put a restored message in the place of its line; false when there is none.
fn restore(stretches: &mut [Stretch], stretch: usize, by: ArchivedMessage) -> bool {
    let of = stretches.iter_mut().find(|s| s.number == stretch);
    let m = of.and_then(|s| {
        let mut all = s.messages.iter_mut();
        all.find(|m| m.position == by.position && m.start == by.start)
    });
    m.map(|m| *m = by).is_some()
}

/// Read an archive's text. A line that does not parse, a message whose
/// position is lower than the one before it (or equal with other words), a
/// stretch whose number does not rise, and any line before the header are
/// skipped and counted; the same position again with the same words is the
/// turn read again later (a longer reply) and replaces the line before.
/// The words of a message that a later line says was taken back are left out.
/// Refused (`Err`): no header, the header of another session, or one of a
/// newer version. A pure
/// decision on the text.
pub fn parse_archive(text: &str, session: &str) -> Result<Archive, String> {
    let mut header: Option<(String, Option<String>)> = None;
    let mut stretches: Vec<Stretch> = Vec::new();
    let mut skipped = 0;
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let l = match serde_json::from_str::<ArchiveLine>(line) {
            Ok(l) => l,
            Err(e) if europenny_facts::is_newer_data(&e.to_string()) => {
                return Err(europenny_facts::newer_version(
                    "is not read",
                    &e.to_string(),
                ));
            }
            Err(_) => {
                skipped += 1;
                continue;
            }
        };
        match l {
            ArchiveLine::Header {
                version,
                session: s,
                created,
                cwd,
                ..
            } => {
                if header.is_none() && version > ARCHIVE_VERSION {
                    return Err(format!(
                        "is not read: {} (archive version {version}, this program knows {ARCHIVE_VERSION})",
                        europenny_facts::NEWER_VERSION
                    ));
                }
                if header.is_some() || version != ARCHIVE_VERSION {
                    skipped += 1;
                    continue;
                }
                if s != session {
                    return Err(format!(
                        "holds the session `{}`, not `{session}`",
                        europenny_facts::one_line(&s)
                    ));
                }
                header = Some((created, cwd));
            }
            _ if header.is_none() => skipped += 1,
            ArchiveLine::Stretch {
                stretch,
                parser,
                format,
                transcript,
                started,
                reason,
            } => {
                if stretches.last().is_some_and(|s| stretch <= s.number) {
                    skipped += 1;
                    continue;
                }
                stretches.push(Stretch {
                    number: stretch,
                    parser,
                    format,
                    transcript,
                    started,
                    reason,
                    messages: Vec::new(),
                    points: Vec::new(),
                    stats: ReadStats::default(),
                    work: None,
                });
            }
            ArchiveLine::Message(mut m) => {
                let Some(s) = stretches.last_mut() else {
                    skipped += 1;
                    continue;
                };
                if m.position == 0 || m.end < m.start {
                    skipped += 1;
                    continue;
                }
                s.work = None;
                match s.messages.last_mut() {
                    Some(p) if m.position < p.position => skipped += 1,
                    Some(p) if m.position == p.position => {
                        if p.taken_back {
                            m.take_back();
                        }
                        if p.segments == m.segments && p.time == m.time {
                            if m.pastes.is_empty() {
                                m.pastes = std::mem::take(&mut p.pastes);
                            }
                            *p = m;
                        } else {
                            skipped += 1;
                        }
                    }
                    _ => s.messages.push(m),
                }
            }
            ArchiveLine::Withdrawn {
                stretch, position, ..
            } => skipped += usize::from(!take_back(&mut stretches, stretch, position)),
            ArchiveLine::Restored {
                stretch, message, ..
            } => skipped += usize::from(!restore(&mut stretches, stretch, *message)),
            ArchiveLine::Read {
                bytes,
                hash,
                stats,
                work,
                pointers,
                ..
            } => {
                let Some(s) = stretches.last_mut() else {
                    skipped += 1;
                    continue;
                };
                for p in pointers {
                    let at = s.messages.binary_search_by_key(&p.position, |m| m.position);
                    match at.ok().and_then(|i| s.messages.get_mut(i)) {
                        Some(m) => p.apply(m),
                        None => skipped += 1,
                    }
                }
                s.work = work;
                match parse_stamp(&format!("{bytes}:{hash}")) {
                    Some((b, h)) if !s.points.iter().any(|(x, _)| *x == b) => {
                        if let Some(st) = stats
                            && s.points.iter().all(|(x, _)| *x < b)
                        {
                            s.stats = st;
                        }
                        s.points.push((b, h));
                    }
                    Some(_) => {}
                    None => skipped += 1,
                }
            }
        }
    }
    let Some((created, cwd)) = header else {
        return Err("has no header line of the form europenny writes".into());
    };
    Ok(Archive {
        session: session.to_string(),
        created,
        cwd,
        stretches,
        skipped,
    })
}

fn archive_name(session: &str) -> String {
    format!("{session}.jsonl")
}

/// The archive file of `session`.
pub fn archive_path(data: &Path, session: &str) -> PathBuf {
    data.join("_europenny")
        .join(SESSIONS_DIR)
        .join(RAW_DIR)
        .join(archive_name(session))
}

/// Read the archive of `session`: `None` when there is none. A link is
/// refused; a file of another shape is refused with the reason.
pub fn read_archive(data: &Path, session: &str) -> Result<Option<Archive>, SessionError> {
    Ok(read_archive_print(data, session)?.map(|(a, _)| a))
}

/// The messages of `sessions` that the person took back by what their
/// archives know, with their time. An archive that cannot be read, or none,
/// says nothing.
pub(crate) fn taken_back(
    data: &Path,
    sessions: &std::collections::BTreeSet<&str>,
) -> crate::strand::TakenBack {
    let mut out = crate::strand::TakenBack::new();
    for s in sessions {
        let text = read_own_file(&archive_path(data, s)).ok().flatten();
        // Most chats have none: their archives are not parsed.
        let Some(a) = text
            .filter(|t| t.contains("\"withdrawn\"") || t.contains("\"taken_back\":true"))
            .and_then(|t| parse_archive(&t, s).ok())
        else {
            continue;
        };
        let last = a.latest().map_or(&[][..], |x| &x.messages);
        let back = last.iter().filter(|m| m.taken_back);
        out.extend(back.filter_map(|m| Some((s.to_string(), m.time.clone()?))));
    }
    out
}

/// The length and hash (20 hex digits of SHA-256) of an archive file's
/// bytes: how a read outside the lock sees that the archive moved on
/// before the lock was taken. A pure function.
pub(crate) fn fingerprint(bytes: &[u8]) -> (u64, String) {
    let h = europenny_facts::sha256_hex(bytes);
    (bytes.len() as u64, h.get(..20).unwrap_or(&h).to_string())
}

/// An archive with its file's [`fingerprint`]: length and hash.
pub(crate) type PrintedArchive = (Archive, (u64, String));

/// [`read_archive`] with the file's [`fingerprint`].
pub(crate) fn read_archive_print(
    data: &Path,
    session: &str,
) -> Result<Option<PrintedArchive>, SessionError> {
    if let Some(p) = session_id_problem(session) {
        return Err(SessionError::refused(p));
    }
    let path = archive_path(data, session);
    let Some(text) = read_own_file(&path)? else {
        return Ok(None);
    };
    let print = fingerprint(text.as_bytes());
    parse_archive(&text, session)
        .map(|a| Some((a, print)))
        .map_err(|e| {
            SessionError::refused(format!(
                "{} {e}; it is not read or appended to",
                europenny_intake::shown(&path)
            ))
        })
}

/// The bytes of the session's last known transcript that the archive never
/// took in: its size when last seen beyond the archive's furthest point.
/// `None` when nothing is missing or there is no archive.
pub(crate) fn lost_tail(data: &Path, e: &QueueEntry) -> Option<u64> {
    let reach = read_archive(data, &e.session_id)
        .ok()
        .flatten()?
        .latest()?
        .reach()?
        .0;
    lost_beyond(e.size, reach)
}

/// The bytes of a transcript of `size` beyond `reach`, when any. A pure
/// decision.
pub fn lost_beyond(size: Option<u64>, reach: u64) -> Option<u64> {
    size.filter(|s| *s > reach).map(|s| s - reach)
}

/// True when the archive keeps typed messages of the session: the queue
/// says it archived some, the person did not delete it, and the file is a
/// regular file.
pub fn holds_typed(data: &Path, e: &QueueEntry) -> bool {
    e.forgotten.is_none()
        && e.archived_position.is_some_and(|p| p > 0)
        && std::fs::symlink_metadata(archive_path(data, &e.session_id))
            .is_ok_and(|m| m.is_file() && !m.file_type().is_symlink())
}

/// What one archiving did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ArchiveStep {
    /// Typed messages added (a turn read again is not counted).
    pub messages: usize,
    /// Lines appended.
    pub lines: usize,
    /// A new stretch was started after a rewrite.
    pub new_stretch: bool,
    /// The last typed position of the latest stretch afterwards.
    pub last_position: Option<usize>,
    /// The transcript read does not carry the hash at the archived length
    /// (the archive moved on meanwhile): nothing was decided, nothing
    /// written.
    pub undecided: bool,
    /// Subagent transcripts not read to their end.
    pub agents_unread: usize,
}

/// The hash of the first `n` bytes of `t`, when it is known.
pub(crate) fn known_hash(t: &Transcript, n: u64) -> Option<&str> {
    if n == t.read_bytes {
        Some(t.read_hash.as_str())
    } else {
        t.hash_at(n)
    }
}

/// The points `t` knows: every prefix hash taken and its end.
fn points_of(t: &Transcript) -> Vec<(u64, String)> {
    let mut out: Vec<(u64, String)> = Vec::new();
    for (n, h) in t
        .prefix_hashes
        .iter()
        .cloned()
        .chain(std::iter::once((t.read_bytes, t.read_hash.clone())))
    {
        if n > 0 && n <= t.read_bytes && !out.iter().any(|(x, _)| *x == n) {
            out.push((n, h));
        }
    }
    out.sort();
    out
}

/// True when `t` shows a message from before the last one of `s` that `s`
/// does not hold: the chat is read from an earlier time on than it was.
fn lacks_earlier(s: &Stretch, t: &Transcript) -> bool {
    s.messages.last().is_some_and(|last| {
        t.messages.iter().any(|m| {
            m.position < last.position
                && !m.taken_back
                && !s.messages.iter().any(|x| x.position == m.position)
        })
    })
}

/// The lines that bring the archive up to `t`, the transcript as read now
/// (with the archive's furthest point among its marks). A pure decision:
/// - no archive: the header, the first stretch, every message, the points;
/// - the transcript's first bytes hash as the latest stretch's furthest
///   point: what was taken back since of the archived ones, the messages
///   after the last archived one (the last one again when its turn went
///   on), and the new points;
/// - they do, but `t` shows messages from before the archived ones: a new
///   stretch, as next;
/// - they do not: a new stretch with every message; the earlier stretches
///   stay. So does a transcript that is shorter than the archived part now
///   (`size_now`, taken under the lock), and a stretch read by older
///   segment rules ([`PARSER_VERSION`]);
/// - the latest stretch was read by newer segment rules: nothing, the
///   newer version goes on with it;
/// - the hash at that point is not known from this read (a read that
///   raced a writer, the file at least as long as the archived part now):
///   nothing.
pub fn plan_append(
    archive: Option<&Archive>,
    session: &str,
    t: &Transcript,
    transcript: &str,
    size_now: Option<u64>,
    now: &str,
) -> (Vec<ArchiveLine>, ArchiveStep) {
    let mut step = ArchiveStep::default();
    let mut lines = Vec::new();
    let latest = archive.and_then(Archive::latest);
    let restart: Option<&str> = match latest {
        None => Some(FIRST_READ),
        Some(s) if s.by_newer() => {
            step.undecided = true;
            return (lines, step);
        }
        Some(s) if s.parser != PARSER_VERSION => Some(NEW_RULES_STRETCH),
        Some(s) => match s.reach() {
            None => Some(NO_MARK_STRETCH),
            Some((n, h)) => match known_hash(t, n) {
                Some(x) if x == h && lacks_earlier(s, t) => Some(EARLIER_STRETCH),
                Some(x) if x == h => None,
                Some(_) => Some(REWRITTEN_STRETCH),
                None if size_now.is_some_and(|s| s < n) => Some(REWRITTEN_STRETCH),
                None => {
                    step.undecided = true;
                    return (lines, step);
                }
            },
        },
    };
    let msg = |m: &TypedMessage| ArchiveLine::Message(ArchivedMessage::of(m));
    // The counts up to the furthest point: a resumed read adds those of
    // the lines beyond the archived part to the archived counts.
    let counts = match (restart, latest, &t.stats_before) {
        (None, Some(s), Some(before)) => t.stats.added_since(&s.stats, before),
        _ => t.stats.clone(),
    };
    // A stretch written whole with the subagents' files holds every turn's
    // work; a chat that only went on keeps the mark it had. One without the
    // mark of this version is read again ([`crate::pointers`]).
    let work = match (restart, latest.and_then(|s| s.work)) {
        _ if !t.agents_read => None,
        (Some(_), _) => Some(POINTER_VERSION),
        (None, had) => had.map(|w| w.min(POINTER_VERSION)),
    };
    let read = |(bytes, hash): (u64, String)| ArchiveLine::Read {
        work,
        stats: (bytes == t.read_bytes).then(|| counts.clone()),
        bytes,
        hash,
        at: now.to_string(),
        pointers: Vec::new(),
    };
    let back = archive.map_or(Vec::new(), |a| a.withdrawn_by(t, restart.is_none()));
    let back = back
        .into_iter()
        .map(|(stretch, position)| ArchiveLine::Withdrawn {
            stretch,
            position,
            at: now.to_string(),
        });
    match (restart, latest) {
        (None, Some(s)) => {
            lines.extend(back);
            let restored = archive.map_or(Vec::new(), |a| a.restored_by(t));
            let last = s.messages.last().cloned().map(|mut l| {
                if let Some(r) = restored.last().filter(|r| r.position == l.position) {
                    return r.clone();
                }
                let taken = |m: &TypedMessage| m.taken_back && m.position == l.position;
                if t.messages.iter().any(taken) {
                    l.take_back();
                }
                l
            });
            lines.extend(restored.into_iter().map(|m| ArchiveLine::Restored {
                stretch: s.number,
                at: now.to_string(),
                message: Box::new(m),
            }));
            for m in &t.messages {
                match &last {
                    Some(l) if m.position < l.position => {}
                    Some(l) if m.position == l.position => {
                        // What the archive knows of the turn stays: this
                        // read takes only the subagents' newer files.
                        let mut k = m.clone();
                        k.files.clone_from(&l.files);
                        k.folders.clone_from(&l.folders);
                        k.until.clone_from(&l.until);
                        k.named.clone_from(&l.named);
                        k.read.clone_from(&l.read);
                        k.handed.clone_from(&l.handed);
                        k.pages.clone_from(&l.pages);
                        k.read_more = k.read_more.max(l.read_more);
                        k.files_more = k.files_more.max(l.files_more);
                        k.named_more = k.named_more.max(l.named_more);
                        k.unresolved = k.unresolved.max(l.unresolved);
                        k.touch(Touched {
                            files: m.files.clone(),
                            targets: m.named.clone(),
                            unresolved: 0,
                            read: m.read.clone(),
                            handed: m.handed.clone(),
                            pages: m.pages.clone(),
                            folders: m.folders.clone(),
                            until: m.until.clone(),
                        });
                        let mut a = ArchivedMessage::of(&k);
                        if !l.pastes.is_empty() {
                            a.pastes.clone_from(&l.pastes);
                        }
                        if a != *l && a.segments == l.segments && a.time == l.time {
                            // Not once more for every reply that grows.
                            if !l.pastes.is_empty() {
                                a.pastes.clear();
                            }
                            lines.push(ArchiveLine::Message(a));
                        }
                    }
                    _ => {
                        lines.push(msg(m));
                        step.messages += 1;
                    }
                }
            }
            for p in points_of(t) {
                if !s.points.iter().any(|(x, _)| *x == p.0) {
                    lines.push(read(p));
                }
            }
            step.last_position = t
                .messages
                .last()
                .map(|m| m.position)
                .max(last.map(|l| l.position));
        }
        (reason, _) => {
            if archive.is_none() {
                lines.push(ArchiveLine::Header {
                    version: ARCHIVE_VERSION,
                    session: session.to_string(),
                    format: t.format,
                    transcript: transcript.to_string(),
                    cwd: t.cwd.clone(),
                    created: now.to_string(),
                });
            }
            step.new_stretch = archive.is_some();
            lines.extend(back);
            lines.push(ArchiveLine::Stretch {
                stretch: latest.map_or(1, |s| s.number + 1),
                parser: PARSER_VERSION,
                format: t.format,
                transcript: transcript.to_string(),
                started: now.to_string(),
                reason: reason.unwrap_or(FIRST_READ).to_string(),
            });
            lines.extend(t.messages.iter().map(msg));
            step.messages = t.messages.len();
            lines.extend(points_of(t).into_iter().map(read));
            step.last_position = t.messages.last().map(|m| m.position);
        }
    }
    step.lines = lines.len();
    step.agents_unread = t.agents_unread;
    (lines, step)
}

/// Append `lines` to the session's archive under the held lock.
pub(crate) fn write_lines(
    lock: &JournalLock,
    session: &str,
    lines: &[ArchiveLine],
) -> Result<(), SessionError> {
    let mut s = String::new();
    for l in lines {
        s.push_str(&serde_json::to_string(l).map_err(|e| SessionError::refused(e.to_string()))?);
        s.push('\n');
    }
    lock.append_tool_file(
        &[SESSIONS_DIR, RAW_DIR],
        &archive_name(session),
        s.as_bytes(),
    )?;
    Ok(())
}

/// True when the session is archived at all: archiving is on and the person
/// did not delete its archive.
pub(crate) fn archiving(cfg: &SessionsConfig, e: &QueueEntry) -> bool {
    cfg.archive_on()
        && crate::queue::closed(Ok(cfg), &e.transcript).is_none()
        && e.forgotten.is_none()
        && !matches!(e.state, State::Own | State::Refused)
}

/// Take `t`, the entry's transcript as read now (`stamp`: its stat stamp
/// before the read), into the archive under the held lock, and note it in
/// the entry. `archive` is the archive as read under this lock. `None` when
/// the session is not archived (off, deleted by the person) or a newer
/// version took it in: then the archive and what the entry says of it are
/// left to that version.
pub(crate) fn take_in(
    lock: &JournalLock,
    entry: &mut QueueEntry,
    t: &Transcript,
    stamp: &str,
    now: &str,
    archive: Option<&Archive>,
) -> Result<Option<ArchiveStep>, SessionError> {
    let cfg = sessions_config(lock.data_dir())?;
    if !archiving(&cfg, entry) || by_newer(entry) {
        return Ok(None);
    }
    // Under a learned root, nothing typed before it was learned is kept;
    // the boundary is fixed on the entry first. Not archived while it
    // cannot be decided.
    if crate::queue::stamp_read_from(entry, Ok(&cfg)).is_err() {
        return Ok(None);
    }
    let mut seen = t.clone();
    let Ok((left, _)) = crate::queue::hide_entry(entry, Ok(&cfg), &mut seen) else {
        return Ok(None);
    };
    let t = &seen;
    // The transcript's length now, under the lock: a read shorter than the
    // archived part is a rewrite only when the file is shorter too.
    let size_now = stat(Path::new(&entry.transcript)).map(|s| s.size);
    let (lines, step) = plan_append(
        archive,
        &entry.session_id,
        t,
        &entry.transcript,
        size_now,
        now,
    );
    if step.undecided {
        return Ok(Some(step));
    }
    if !lines.is_empty() {
        let client = crate::client::Client::of(&entry.transcript);
        crate::handed::note_handed(lock, client, &entry.session_id, t, now)?;
        write_lines(lock, &entry.session_id, &lines)?;
    }
    entry.archived = Some(stamp.to_string());
    entry.archived_parser = Some(PARSER_VERSION);
    entry.archived_position = step.last_position.or(entry.archived_position);
    settle_before_boundary(entry, t, left.total());
    Ok(Some(step))
}

/// Why a session with nothing typed after the boundary needs no note.
pub(crate) const ALL_BEFORE_BOUNDARY: &str =
    "every typed message lies before europenny began reading this client's chats: nothing to note";

/// Why a session of which the person took everything back needs no note.
const ALL_TAKEN_BACK: &str =
    "the person took back every typed message of this chat: nothing to note";

/// A session never noted whose typed messages all lie before the boundary
/// (`hidden` of them, none left in `t`) or were taken back (then `t` was read
/// whole, [`read_for_archive`]) has nothing to note: it is read as
/// far as `t` reaches, so it is not counted as unread; a message typed later
/// makes it new again. A pure decision on the entry.
pub(crate) fn settle_before_boundary(entry: &mut QueueEntry, t: &Transcript, hidden: usize) {
    let nothing = t.messages.iter().all(|m| m.taken_back) && (hidden > 0 || !t.messages.is_empty());
    if !nothing || entry.noted.is_some() || entry.state != State::New {
        return;
    }
    entry.state = State::Read;
    let why = if t.messages.is_empty() {
        ALL_BEFORE_BOUNDARY
    } else {
        ALL_TAKEN_BACK
    };
    entry.reason = Some(why.to_string());
    entry.read_bytes = Some(t.read_bytes);
    entry.noted_stamp = Some(t.stamp());
}

/// The archive's furthest point of the session, read without the lock: a
/// mark for the next read of the transcript.
pub(crate) fn reach_of(data: &Path, session: &str) -> Option<u64> {
    read_archive(data, session)
        .ok()
        .flatten()?
        .latest()?
        .reach()
        .map(|(n, _)| n)
}

/// Take `t` into the archive for the digest: under the write lock, with
/// the queue entry updated. Nothing (and no lock) when the archive took in
/// this stat stamp already, or a newer version did.
pub(crate) fn take_in_locked(
    data: &Path,
    session: &str,
    t: &Transcript,
    stamp: &str,
    now: &str,
) -> Result<Option<ArchiveStep>, SessionError> {
    let q = read_queue(data)?;
    let Some(e) = q.entries.iter().find(|e| e.session_id == session) else {
        return Ok(None);
    };
    if taken_in(e, Some(stamp)) || by_newer(e) || !archiving(&sessions_config(data)?, e) {
        return Ok(None);
    }
    let lock = JournalLock::acquire(data)?;
    let mut q = read_queue(data)?;
    let Some(e) = q.entries.iter_mut().find(|e| e.session_id == session) else {
        return Ok(None);
    };
    let archive = read_archive(data, session)?;
    let step = take_in(&lock, e, t, stamp, now, archive.as_ref())?;
    if step.as_ref().is_some_and(|s| !s.undecided) {
        store_queue(&lock, &q)?;
    }
    Ok(step)
}

/// How a session read from the archive stands.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct FromArchive {
    /// The digest's line: gone, or why the transcript cannot be read.
    pub why: String,
    /// The transcript is not at its path any more. Otherwise it exists and
    /// cannot be read: the session stays unreadable with `reason`.
    pub gone: bool,
    pub reason: String,
    /// Bytes of the transcript the archive never took in (gone only).
    pub lost_bytes: Option<u64>,
    /// Archive lines that could not be read.
    pub skipped: usize,
}

/// The latest stretch of the session's archive as a transcript, when the
/// transcript itself cannot be read, and how it stands. A noted part the
/// archive has no point for (noted by a read the archive did not take in)
/// is taken as it is when it lies within the stretch: the queue's settling
/// decided it.
pub(crate) fn archived_transcript(
    data: &Path,
    e: &QueueEntry,
    reason: &str,
) -> Result<Option<(Transcript, FromArchive)>, SessionError> {
    if e.forgotten.is_some() {
        return Ok(None);
    }
    let Some(a) = read_archive(data, &e.session_id)? else {
        return Ok(None);
    };
    let Some(s) = a.latest().filter(|s| !s.points.is_empty()) else {
        return Ok(None);
    };
    let mut t = s.transcript(&e.session_id, a.cwd.as_deref());
    if let Some((n, h)) = noted_part(e)
        && n <= t.read_bytes
        && t.hash_at(n).is_none()
    {
        t.prefix_hashes.push((n, h));
    }
    let gone = matches!(
        std::fs::symlink_metadata(&e.transcript),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound
    );
    let lost_bytes = if gone {
        lost_beyond(e.size, t.read_bytes).or(e.lost_bytes)
    } else {
        None
    };
    let mut why = if gone {
        ARCHIVED_FROM.to_string()
    } else {
        format!(
            "the transcript cannot be read ({}): the session stays unreadable; this is what the tool's archive kept so far",
            europenny_facts::one_line(reason)
        )
    };
    if let Some(n) = lost_bytes {
        why.push_str(&format!(
            "; the transcript had {n} more bytes that were never archived: what was typed there is lost"
        ));
    }
    if a.skipped > 0 {
        why.push_str(&format!("; {} archive lines could not be read", a.skipped));
    }
    Ok(Some((
        t,
        FromArchive {
            why,
            gone,
            reason: reason.to_string(),
            lost_bytes,
            skipped: a.skipped,
        },
    )))
}

/// True when the message directly before `m` is the last of `earlier`.
fn follows(m: &ArchivedMessage, earlier: &[ArchivedMessage]) -> bool {
    earlier.last().is_some_and(|e| e.position + 1 == m.position)
}

/// Read the transcript for the archive: from the line of the last archived
/// message on when the archive's furthest point still hashes the same (the
/// bytes before are hashed, not parsed), else from the start; also from the
/// start when the archive does not say since when the text is that the
/// message answers (a line written before it kept that time), when the queue
/// does not say that it was archived (`archived`: it may be read from an
/// earlier time on now), and when turns were taken back: which ones they were
/// only the whole text tells. The
/// transcript and the bytes parsed.
fn read_for_archive(
    path: &Path,
    size: u64,
    session: &str,
    archive: Option<&Archive>,
    marks: &[u64],
    archived: Option<&str>,
) -> Result<(Transcript, u64), TranscriptError> {
    let agents = |mut t: Transcript, read: u64, since| {
        let n = add_agents(&mut t, path, session, since, AGENT_BYTES, None);
        (t, read.saturating_add(n))
    };
    let latest = archive.and_then(Archive::latest);
    let reach = latest.and_then(Stretch::reach);
    let mut m = marks.to_vec();
    m.extend(reach.map(|(n, _)| n));
    if let (Some(s), Some((n, h))) = (latest, reach)
        && s.parser == PARSER_VERSION
        && s.stats.taken_back == 0
        && archived.is_some()
        && let Some((last, earlier)) = s.messages.split_last()
        && last.end <= n
        && !last.taken_back
        && (last.asked.is_none() || last.asked_from.is_some() || follows(last, earlier))
    {
        let resume = Resume {
            start: last.start,
            position_before: last.position - 1,
            format: s.format,
            asked: last.asked.clone(),
            asked_from: last.asked_from.clone(),
            prior: earlier
                .iter()
                .map(|m| (m.position, m.time.clone()))
                .collect(),
            counts_from: n,
            folder: last.folders.first().cloned(),
        };
        // Every byte is read: the part before is hashed, the rest parsed.
        match read_transcript_file_resumed(path, size, Some(session), &m, &resume) {
            Ok(t) if known_hash(&t, n) == Some(h) => {
                return Ok(agents(t, size, archived.and_then(stamp_time)));
            }
            _ => {
                let t = read_transcript_file_at(path, size, Some(session), &m)?;
                return Ok(agents(t, size.saturating_mul(2), None));
            }
        }
    }
    let t = read_transcript_file_at(path, size, Some(session), &m)?;
    Ok(agents(t, size, None))
}

/// What the sweep did for the archive.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ArchiveSweep {
    /// `[sessions] archive = false`: nothing archived.
    pub off: bool,
    /// Sessions whose archive took in new lines.
    pub sessions: usize,
    /// Typed messages added.
    pub messages: usize,
    /// New stretches started after a rewrite.
    pub stretches: usize,
    /// Transcript bytes parsed.
    pub bytes: u64,
    /// Sessions waiting: left for the next sweep by the bound (in a dry run,
    /// all that are due).
    pub remaining: usize,
    /// Chats archived before this kept what they worked on and read again
    /// for it, and those still waiting.
    pub reread: usize,
    pub reread_left: usize,
    pub warnings: Vec<String>,
}

impl ArchiveSweep {
    /// The report's lines; empty when there is nothing to say.
    pub fn render_text(&self, dry_run: bool) -> String {
        let mut s = String::new();
        if self.off {
            s.push_str("  archive: off ([sessions] archive = false)\n");
            return s;
        }
        if dry_run {
            if self.remaining > 0 {
                s.push_str(&format!(
                    "  archive: {} sessions would be archived, oldest transcript first, at most {} MB of transcripts per sweep\n",
                    self.remaining,
                    SWEEP_ARCHIVE_BYTES / (1024 * 1024)
                ));
            }
            return s;
        }
        if self.sessions > 0 || self.remaining > 0 {
            s.push_str(&format!(
                "  archive: {} sessions archived ({} typed messages, {} new stretches after a rewrite); {} remain for the next sweep\n",
                self.sessions, self.messages, self.stretches, self.remaining
            ));
        }
        if self.reread > 0 || self.reread_left > 0 {
            s.push_str(&format!(
                "  archive: {} earlier chats read again for what they worked on and what was pasted; {} wait for the next sweep\n",
                self.reread, self.reread_left
            ));
        }
        for w in &self.warnings {
            s.push_str(&format!("  warning: {}\n", europenny_facts::one_line(w)));
        }
        s
    }
}

/// True when the sweep should archive the entry: registered for reading,
/// its transcript at a plain path, not deleted by the person, and its stat
/// stamp is not the one the archive last took in, or the archive took it in
/// by an older reader (a newer one cuts typed messages by newer rules: the
/// archive gets a stretch by them). What a newer reader took in is left to
/// it.
fn archive_due(e: &QueueEntry) -> bool {
    !matches!(
        e.state,
        State::Own | State::Refused | State::Gone | State::Archived | State::Unreadable
    ) && e.forgotten.is_none()
        && transcript_path_problem(&e.transcript).is_none()
        && e.stamp.is_some()
        && !taken_in(e, e.stamp.as_deref())
        && !by_newer(e)
}

/// True when a newer version of this program archived the transcript.
pub(crate) fn by_newer(e: &QueueEntry) -> bool {
    e.archived_parser.is_some_and(|p| p > PARSER_VERSION)
}

/// True when the archive took in the transcript at `stamp` by this reader.
fn taken_in(e: &QueueEntry, stamp: Option<&str>) -> bool {
    stamp.is_some() && e.archived.as_deref() == stamp && e.archived_parser == Some(PARSER_VERSION)
}

/// True when the archive's latest stretch was cut by newer rules: the
/// transcript need not be read for it.
pub(crate) fn latest_by_newer(a: Option<&PrintedArchive>) -> bool {
    a.and_then(|(a, _)| a.latest())
        .is_some_and(Stretch::by_newer)
}

/// The sessions the sweep would archive, oldest transcript first (the
/// oldest is deleted first). A pure decision on the entries.
pub fn archive_order(entries: &[QueueEntry]) -> Vec<String> {
    let mut due: Vec<&QueueEntry> = entries.iter().filter(|e| archive_due(e)).collect();
    due.sort_by(|a, b| {
        newest(a)
            .cmp(newest(b))
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    due.into_iter().map(|e| e.session_id.clone()).collect()
}

/// A transcript read once for a sweep: by the queue step, which needs what
/// lies beyond the noted part, and handed to the archive step, so that one
/// sweep reads a grown transcript once. Read the archive's way
/// ([`read_for_archive`]): the archived part hashed, the rest parsed.
pub(crate) struct PreRead {
    /// The stat stamp and size the read was bounded by.
    stamp: String,
    size: u64,
    /// The archive as it was when the transcript was read.
    before: Option<PrintedArchive>,
    /// The queue entry then.
    entry: QueueEntry,
    read: Result<(Transcript, u64), TranscriptError>,
}

impl PreRead {
    /// The transcript as read, when it could be read.
    pub(crate) fn transcript(&self) -> Option<&Transcript> {
        self.read.as_ref().ok().map(|(t, _)| t)
    }
}

/// Read the entry's transcript once for this sweep when the archive will
/// take it in (archiving on and due); `None` otherwise, and the caller
/// reads it its own way. The noted part is among the marks.
pub(crate) fn pre_read(
    data: &Path,
    cfg: &SessionsConfig,
    e: &QueueEntry,
    path: &Path,
    size: u64,
) -> Result<Option<PreRead>, SessionError> {
    let Some(stamp) = e.stamp.clone() else {
        return Ok(None);
    };
    if !archiving(cfg, e) || !archive_due(e) {
        return Ok(None);
    }
    let before = read_archive_print(data, &e.session_id)?;
    if latest_by_newer(before.as_ref()) {
        return Ok(None);
    }
    let marks: Vec<u64> = noted_part(e).map(|(n, _)| n).into_iter().collect();
    let read = read_for_archive(
        path,
        size,
        &e.session_id,
        before.as_ref().map(|(a, _)| a),
        &marks,
        e.archived.as_deref(),
    );
    Ok(Some(PreRead {
        stamp,
        size,
        before,
        entry: e.clone(),
        read,
    }))
}

/// Archive one session: the transcript is read and hashed without the
/// lock ([`look`]); the lock is taken only to put it in ([`put`]). `None`
/// when it is no longer due or its transcript is not there; else the step
/// (undecided when left for later) and the bytes read. `between` runs after
/// the read, before the lock (tests write there).
pub(crate) fn archive_one(
    data: &Path,
    session: &str,
    now: &str,
    between: &mut dyn FnMut(),
    pre: Option<PreRead>,
) -> Result<Option<(ArchiveStep, u64)>, SessionError> {
    let q = read_queue(data)?;
    let Some(e) = q.entries.iter().find(|e| e.session_id == session) else {
        return Ok(None);
    };
    let Some(p) = look(data, e, pre)? else {
        return Ok(None);
    };
    between();
    let lock = JournalLock::acquire(data)?;
    let mut q = read_queue(data)?;
    let mut changed = false;
    let out = put(&lock, &mut q, p, now, &mut changed);
    if changed {
        store_queue(&lock, &q)?;
    }
    out
}

/// Read the transcript of `e` for the archive, without the lock (or take the
/// read the sweep's queue step made already: `pre`). `None` when it is not
/// due, not there or not on this computer, or a newer version took it in.
pub(crate) fn look(
    data: &Path,
    e: &QueueEntry,
    pre: Option<PreRead>,
) -> Result<Option<PreRead>, SessionError> {
    if !archive_due(e) {
        return Ok(None);
    }
    if let Some(p) = pre.filter(|p| p.entry.session_id == e.session_id) {
        return Ok(Some(p));
    }
    let path = PathBuf::from(&e.transcript);
    let Some(st): Option<Stat> = stat(&path) else {
        return Ok(None);
    };
    if std::fs::symlink_metadata(&path).is_ok_and(|m| europenny_intake::not_local(&m)) {
        return Ok(None);
    }
    let before = read_archive_print(data, &e.session_id)?;
    if latest_by_newer(before.as_ref()) {
        return Ok(None);
    }
    let marks: Vec<u64> = noted_part(e).map(|(n, _)| n).into_iter().collect();
    let read = read_for_archive(
        &path,
        st.size,
        &e.session_id,
        before.as_ref().map(|(a, _)| a),
        &marks,
        e.archived.as_deref(),
    );
    Ok(Some(PreRead {
        stamp: st.stamp,
        size: st.size,
        before,
        entry: e.clone(),
        read,
    }))
}

/// Put what was read into the archive under the held lock, `q` being the
/// queue as read under it: the archive's end is read again, and when it or
/// the queue entry moved meanwhile, nothing is written and the next sweep
/// takes it. `changed` is set when `q` has to be stored.
fn put(
    lock: &JournalLock,
    q: &mut QueueFile,
    p: PreRead,
    now: &str,
    changed: &mut bool,
) -> Result<Option<(ArchiveStep, u64)>, SessionError> {
    let read_bytes = p.read.as_ref().map_or(p.size, |(_, n)| *n);
    let session = &p.entry.session_id;
    let Some(e) = q.entries.iter_mut().find(|e| e.session_id == *session) else {
        return Ok(None);
    };
    let now_print = read_archive_print(lock.data_dir(), session)?;
    let moved = now_print.as_ref().map(|(_, p)| p) != p.before.as_ref().map(|(_, p)| p)
        || e.archived != p.entry.archived
        || e.forgotten != p.entry.forgotten;
    if moved || !archive_due(e) {
        let step = ArchiveStep {
            undecided: true,
            ..ArchiveStep::default()
        };
        return Ok(Some((step, read_bytes)));
    }
    let t = match p.read {
        Ok((t, _)) => t,
        Err(err) => {
            if let TranscriptError::Unreadable(r) = &err
                && r.starts_with(NONE_TYPED)
                && e.state == State::New
            {
                // Said, and looked at again by every sweep: a newer version
                // may know what started its turns.
                e.state = State::Unreadable;
                e.reason = Some(r.clone());
            } else {
                // Looked at: tried again when the transcript changes.
                e.archived = Some(p.stamp.clone());
                e.archived_parser = Some(PARSER_VERSION);
            }
            *changed = true;
            return Err(SessionError::Unreadable {
                session: session.clone(),
                reason: match err {
                    TranscriptError::Unreadable(r) => r,
                    TranscriptError::Io(e) => format!("it cannot be read: {e}"),
                },
            });
        }
    };
    let step = take_in(
        lock,
        e,
        &t,
        &p.stamp,
        now,
        now_print.as_ref().map(|(a, _)| a),
    )?;
    *changed = true;
    Ok(step.map(|s| (s, read_bytes)))
}

/// How many chats, and how many bytes of them, are read before the lock is
/// taken once to put them in: the queue is written once for all of them. A
/// crash before it is written loses nothing: the archive has the chats, and
/// the next sweep finds them there.
const BATCH_CHATS: usize = 50;
const BATCH_BYTES: u64 = 8 * 1024 * 1024;
/// How long the lock is held for them at most, but for the chat at hand: a
/// chat that notes something meanwhile waits up to two seconds.
const HOLD: std::time::Duration = std::time::Duration::from_millis(500);

/// Count what became of one chat.
fn count(a: &mut ArchiveSweep, id: &str, out: Result<Option<(ArchiveStep, u64)>, SessionError>) {
    match out {
        Ok(Some((step, parsed))) => {
            a.bytes += parsed;
            if step.agents_unread > 0 {
                a.warnings.push(format!(
                    "session {id}: {} subagent transcripts were not read to their end (at most {} MB per chat and sweep); files they wrote may be missing in recent_work",
                    step.agents_unread,
                    AGENT_BYTES / (1024 * 1024)
                ));
            }
            if step.undecided {
                // Moved meanwhile: the next sweep takes it.
                a.remaining += 1;
            } else if step.lines > 0 {
                a.sessions += 1;
                a.messages += step.messages;
                a.stretches += usize::from(step.new_stretch);
            }
        }
        Ok(None) => {}
        // The sweep names all of these in one line.
        Err(SessionError::Unreadable { reason, .. }) if reason.starts_with(NONE_TYPED) => {}
        Err(e) => a
            .warnings
            .push(format!("session {id} was not archived: {e}")),
    }
}

/// Put what was read into the archive, the lock taken anew after `hold`: at
/// least one chat goes in each time, however long the queue takes to read.
/// When the lock or the queue is not to be had, how many chats are left, and
/// why.
pub(crate) fn put_in(
    data: &Path,
    batch: Vec<PreRead>,
    now: &str,
    hold: std::time::Duration,
    a: &mut ArchiveSweep,
) -> Result<(), (usize, SessionError)> {
    let mut batch = batch.into_iter();
    while let Some(first) = batch.next() {
        let left = batch.len() + 1;
        let lock = JournalLock::acquire(data).map_err(|e| (left, e.into()))?;
        let mut q = read_queue(data).map_err(|e| (left, e))?;
        let held = std::time::Instant::now();
        let mut changed = false;
        let mut next = Some(first);
        while let Some(p) = next {
            let id = p.entry.session_id.clone();
            let out = put(&lock, &mut q, p, now, &mut changed);
            count(a, &id, out);
            next = (held.elapsed() < hold).then(|| batch.next()).flatten();
        }
        if changed {
            store_queue(&lock, &q).map_err(|e| (batch.len(), e))?;
        }
    }
    Ok(())
}

/// Why the rest of the chats is left for the next sweep.
fn waits(e: &SessionError) -> String {
    format!("the copy of the chats goes on with the next sweep: {e}")
}

/// The sweep's archive phase: every registered transcript that is new or
/// changed since the archive took it in, oldest first, each under its own
/// lock, at most [`SWEEP_ARCHIVE_BYTES`] parsed (the first always), with
/// one run log line when anything was archived (counts, not content).
pub(crate) fn sweep_archive(
    data: &Path,
    cfg: &SessionsConfig,
    now: &str,
    dry_run: bool,
    rep: &mut SweepReport,
    pre: &mut std::collections::HashMap<String, PreRead>,
) -> Result<(), SessionError> {
    sweep_archive_with(data, cfg, now, dry_run, rep, SWEEP_ARCHIVE_BYTES, pre)
}

/// [`sweep_archive`] with the bound given (tests use a small one).
#[cfg(test)]
pub(crate) fn sweep_archive_bounded(
    data: &Path,
    cfg: &SessionsConfig,
    now: &str,
    dry_run: bool,
    rep: &mut SweepReport,
    bound: u64,
) -> Result<(), SessionError> {
    let mut none = std::collections::HashMap::new();
    sweep_archive_with(data, cfg, now, dry_run, rep, bound, &mut none)
}

/// [`sweep_archive`] with the bound and the transcripts the queue step
/// read already (`pre`, by session): those are not read again.
fn sweep_archive_with(
    data: &Path,
    cfg: &SessionsConfig,
    now: &str,
    dry_run: bool,
    rep: &mut SweepReport,
    bound: u64,
    pre: &mut std::collections::HashMap<String, PreRead>,
) -> Result<(), SessionError> {
    let a = &mut rep.archive;
    if !cfg.archive_on() {
        a.off = true;
        return Ok(());
    }
    let mut entries = read_queue(data)?.entries;
    entries.retain(|e| archiving(cfg, e));
    let order = archive_order(&entries);
    if dry_run {
        a.remaining = order.len();
        return Ok(());
    }
    let mut at = 0;
    while at < order.len() {
        // Read without the lock.
        let queue = match read_queue(data) {
            Ok(q) => q.entries,
            Err(e) => {
                a.warnings.push(waits(&e));
                a.remaining += order.len() - at;
                return Ok(());
            }
        };
        let mut batch: Vec<PreRead> = Vec::new();
        let mut parsed = 0;
        let first = at;
        while at < order.len()
            && at - first < BATCH_CHATS
            && parsed < BATCH_BYTES
            && (at == 0 || a.bytes + parsed < bound)
        {
            let id = &order[at];
            at += 1;
            let Some(e) = queue.iter().find(|e| e.session_id == *id) else {
                continue;
            };
            match look(data, e, pre.remove(id)) {
                Ok(Some(p)) => {
                    parsed += p.read.as_ref().map_or(p.size, |(_, n)| *n);
                    batch.push(p);
                }
                Ok(None) => {}
                Err(e) => count(a, id, Err(e)),
            }
        }
        if let Err((left, e)) = put_in(data, batch, now, HOLD, a) {
            a.warnings.push(waits(&e));
            a.remaining += left + order.len() - at;
            return Ok(());
        }
        if a.bytes >= bound {
            a.remaining += order.len() - at;
            break;
        }
    }
    if a.sessions > 0 {
        let lock = JournalLock::acquire(data)?;
        a.warnings.extend(
            lock.note(
                &JournalEntry::new("session_archive", "ok")
                    .path(RAW_FOLDER, "")
                    .detail(format!(
                        "{} sessions archived, {} typed messages, {} new stretches after a rewrite, {} remain for the next sweep",
                        a.sessions, a.messages, a.stretches, a.remaining
                    )),
            ),
        );
    }
    Ok(())
}

/// What `session forget` did or would do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ForgetReport {
    pub session: String,
    pub dry_run: bool,
    /// The archive file, relative to the data folder, when there is one.
    pub archive: Option<String>,
    pub bytes: u64,
    /// Typed messages it holds (all stretches).
    pub messages: usize,
    /// The queue entry is marked: never archived again.
    pub queue_marked: bool,
    /// The entry's state afterwards.
    pub state: Option<State>,
    /// The other chats of its thread (Codex: it was set back and goes on in
    /// another file, which can hold the same words): forgotten with it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub with: Vec<ForgottenWith>,
}

/// Another chat of a forgotten thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ForgottenWith {
    pub session: String,
    /// Its archive file, relative to the data folder, when there is one,
    /// and its size.
    pub archive: Option<String>,
    pub bytes: u64,
}

impl ForgetReport {
    pub fn render_text(&self) -> String {
        let mut s = format!(
            "{}session {}: ",
            if self.dry_run {
                "dry run (nothing changed): "
            } else {
                ""
            },
            self.session
        );
        match &self.archive {
            Some(p) => s.push_str(&format!(
                "{} {p} ({} bytes, {} typed messages)",
                if self.dry_run {
                    "would remove"
                } else {
                    "removed"
                },
                self.bytes,
                self.messages
            )),
            None => s.push_str("no archive file"),
        }
        if self.queue_marked {
            s.push_str(&format!(
                "; the queue entry {} marked: never archived again{}",
                if self.dry_run { "would be" } else { "is" },
                self.state
                    .map(|st| format!(", state {}", st.as_str()))
                    .unwrap_or_default()
            ));
        }
        if !self.with.is_empty() {
            let each = self.with.iter().map(|w| match &w.archive {
                Some(p) => format!(
                    "{} {p} ({} bytes)",
                    if self.dry_run {
                        "would remove"
                    } else {
                        "removed"
                    },
                    w.bytes
                ),
                None => format!("{} (no archive file)", w.session),
            });
            s.push_str(&format!(
                "; with it the other chats of its thread: {}",
                each.collect::<Vec<_>>().join(", ")
            ));
        }
        s.push_str("; records already noted stay\n");
        s
    }
}

/// Mark an entry as forgotten; its state afterwards.
fn forget_entry(e: &mut QueueEntry, now: &str) -> State {
    e.forgotten = Some(now.to_string());
    e.archived = None;
    e.archived_parser = None;
    e.archived_position = None;
    if e.state == State::Archived {
        e.state = State::Gone;
        e.reason = Some(
            "the transcript is gone and the person deleted its archive (session forget)".into(),
        );
    }
    e.state
}

/// The size of a session's archive file, `None` when there is none; a link
/// or anything but a regular file is refused.
fn removable(data: &Path, session: &str) -> Result<Option<u64>, SessionError> {
    let path = archive_path(data, session);
    match std::fs::symlink_metadata(&path) {
        Ok(m) if m.is_file() && !m.file_type().is_symlink() => Ok(Some(m.len())),
        Ok(_) => Err(SessionError::refused(format!(
            "{} is a link or not a regular file; it is not removed",
            europenny_intake::shown(&path)
        ))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(SessionError::refused(format!(
            "{} cannot be looked at: {e}",
            europenny_intake::shown(&path)
        ))),
    }
}

/// The sessions that have an archive file, by the names in its folder.
fn archived_names(data: &Path) -> Result<Vec<String>, SessionError> {
    let dir = data.join("_europenny").join(SESSIONS_DIR).join(RAW_DIR);
    let unread = |e: std::io::Error| {
        SessionError::refused(format!(
            "{} cannot be listed: {e}",
            europenny_intake::shown(&dir)
        ))
    };
    let files = match std::fs::read_dir(&dir) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(unread(e)),
    };
    let mut out = Vec::new();
    for f in files {
        let name = f.map_err(unread)?.file_name();
        out.extend(
            name.to_str()
                .and_then(|n| n.strip_suffix(".jsonl"))
                .map(str::to_string),
        );
    }
    out.sort();
    Ok(out)
}

/// Delete a session's archive at the person's word, and with it those of the
/// other chats of its thread, also one the queue has no line for: remove the
/// files (only regular files below the tool's folder; with a link among them
/// nothing is removed) and mark the
/// queue entry, so it is never archived again; a session kept only there is
/// gone then. Records already noted stay. There is no undo. Under the write lock with a run
/// log line; `dry_run` reads only. The caller refuses it under
/// `EUROPENNY_SESSION_RUN`.
pub fn forget(
    data: &Path,
    session: &str,
    now: &str,
    dry_run: bool,
) -> Result<ForgetReport, SessionError> {
    if let Some(p) = session_id_problem(session) {
        return Err(SessionError::refused(p));
    }
    if !data.is_dir() {
        return Err(SessionError::DataNotFound(europenny_intake::shown(data)));
    }
    let lock = if dry_run {
        None
    } else {
        Some(JournalLock::acquire(data)?)
    };
    let size = removable(data, session)?;
    let messages = match size {
        Some(_) => read_archive(data, session)
            .ok()
            .flatten()
            .map_or(0, |a| a.stretches.iter().map(|s| s.messages.len()).sum()),
        None => 0,
    };
    let mut q = read_queue(data)?;
    let thread = crate::client::thread_of(session);
    let mut others = archived_names(data)?;
    others.extend(q.entries.iter().map(|e| e.session_id.clone()));
    others.retain(|id| id != session && crate::client::thread_of(id) == thread);
    others.sort();
    others.dedup();
    let with = others
        .into_iter()
        .map(|id| {
            let size = removable(data, &id)?;
            Ok(ForgottenWith {
                archive: size.map(|_| format!("{RAW_FOLDER}/{}", archive_name(&id))),
                bytes: size.unwrap_or(0),
                session: id,
            })
        })
        .collect::<Result<Vec<_>, SessionError>>()?;
    let entry = q.entries.iter_mut().find(|e| e.session_id == session);
    if size.is_none() && entry.is_none() && with.is_empty() {
        return Err(SessionError::refused(format!(
            "the session `{session}` has no archive and is not in the queue"
        )));
    }
    let mut rep = ForgetReport {
        session: session.to_string(),
        dry_run,
        archive: size.map(|_| format!("{RAW_FOLDER}/{}", archive_name(session))),
        bytes: size.unwrap_or(0),
        messages,
        queue_marked: entry.is_some(),
        state: None,
        with,
    };
    if let Some(e) = entry {
        rep.state = Some(forget_entry(e, now));
    }
    let mut marked = rep.queue_marked;
    for e in &mut q.entries {
        if rep.with.iter().any(|w| w.session == e.session_id) {
            forget_entry(e, now);
            marked = true;
        }
    }
    let Some(lock) = lock else {
        return Ok(rep);
    };
    // The mark first: should the removal fail, the session is still never
    // archived or read from its archive again.
    if marked {
        store_queue(&lock, &q)?;
    }
    for w in rep.with.iter().filter(|w| w.archive.is_some()) {
        lock.remove_tool_file(&[SESSIONS_DIR, RAW_DIR], &archive_name(&w.session))?;
    }
    if rep.archive.is_some() {
        lock.remove_tool_file(&[SESSIONS_DIR, RAW_DIR], &archive_name(session))?;
    }
    let gone = rep.with.iter().map(|w| w.session.as_str());
    crate::handed::forget_handed(&lock, &gone.chain([session]).collect::<Vec<_>>(), now)?;
    let others: String = rep
        .with
        .iter()
        .filter(|w| w.archive.is_some())
        .map(|w| format!(", and of {} ({} bytes)", w.session, w.bytes))
        .collect();
    let _ = lock.note(
        &JournalEntry::new("session_forget", "ok")
            .id(session.to_string())
            .path(RAW_FOLDER, "")
            .detail(format!(
                "the person deleted the archive of session {session} ({} bytes, {} typed messages){others}; records already noted stay",
                rep.bytes, rep.messages
            )),
    );
    Ok(rep)
}

/// One typed message, for `search` and `recent_work`, with what its turn
/// touched.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ChatMessage {
    pub session: String,
    pub position: usize,
    pub time: Option<String>,
    /// The person's own words, whitespace collapsed; empty when the message
    /// held none (an image, a paste).
    pub text: String,
    /// `text` folded, to look words up in.
    #[serde(skip)]
    pub folded: String,
    /// When its turn ended, as far as read.
    pub until: Option<String>,
    pub files: Vec<String>,
    /// Files of the turn beyond those kept.
    pub files_more: usize,
    /// Files its shell commands write.
    pub named: Vec<String>,
    pub named_more: usize,
    /// Write targets of its commands whose path is not known.
    pub unresolved: usize,
    /// Files the person put into the message, and the links and paths they
    /// name in it.
    pub given: Vec<String>,
    /// Documents the assistant read.
    pub read: Vec<String>,
    pub read_more: usize,
    /// Pages it published.
    pub pages: Vec<Page>,
    /// Characters of text pasted into the message, blocks shorter than
    /// [`PASTE_CHARS`] left out.
    pub pasted: usize,
    /// What was pasted, as far as it is kept ([`ChatArchive::pastes`]).
    #[serde(skip)]
    pub pastes: Arc<[Paste]>,
    pub folders: Vec<String>,
}

/// A pasted block shorter than this is not worth a pointer: a word, a
/// path, a short error. It says nothing about the worth of longer ones.
pub const PASTE_CHARS: usize = 500;

impl ChatMessage {
    /// Everything the turn worked on: the path or link, the title of a
    /// page, and how the chat came by it.
    pub(crate) fn touched(&self) -> impl Iterator<Item = (&str, Option<&str>, Reach)> {
        let lists = [
            (&self.given, Reach::Given),
            (&self.files, Reach::Written),
            (&self.named, Reach::NamedInCommand),
            (&self.read, Reach::Read),
            (&self.folders, Reach::WorkedIn),
        ];
        let paths = lists
            .into_iter()
            .flat_map(|(l, how)| l.iter().map(move |f| (f.as_str(), None, how)));
        let pages = self
            .pages
            .iter()
            .map(|p| (p.url.as_str(), p.title.as_deref(), Reach::Written));
        paths.chain(pages)
    }

    /// Leave out the person's words, what they name in them and what they
    /// pasted.
    pub(crate) fn take_back(&mut self) {
        self.text.clear();
        self.folded.clear();
        self.given.clear();
        self.pasted = 0;
        self.pastes = Arc::default();
    }

    /// The message with what its turn touched; relative paths the person
    /// names lie below the first folder of the turn.
    pub(crate) fn of(session: &str, m: TypedMessage) -> ChatMessage {
        let mut given = m.handed.clone();
        let mut pasted = 0;
        for s in &m.segments {
            match s {
                Segment::Own(t) => {
                    for g in given_in(t, m.folders.first().map(String::as_str)) {
                        if !given.contains(&g) {
                            given.push(g);
                        }
                    }
                }
                Segment::Pasted(n) if *n >= PASTE_CHARS => pasted += n,
                _ => {}
            }
        }
        let text = m.own_text();
        ChatMessage {
            session: session.to_string(),
            position: m.position,
            folded: folded(&text),
            text,
            time: m.time,
            until: m.until,
            files: m.files,
            files_more: m.files_more,
            named: m.named,
            named_more: m.named_more,
            unresolved: m.unresolved,
            given,
            read: m.read,
            read_more: m.read_more,
            pages: m.pages,
            pasted,
            pastes: m.pastes.into(),
            folders: m.folders,
        }
    }
}

/// Every typed message the archive holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatArchive {
    /// One per archive file, shared with the cache.
    pub(crate) chats: Vec<Arc<ArchivedChat>>,
    /// Archive files read.
    pub sessions: usize,
    /// Lines skipped (did not parse, out of order).
    pub skipped: usize,
    /// Archive files that could not be read, with the reason.
    pub unreadable: Vec<String>,
    /// Archive files left out: reading them would pass the bound on what one
    /// search reads.
    pub not_searched: usize,
    /// Typed messages the archive files hold that lie before the boundary
    /// of their chat (or whose chat has no boundary that can be decided):
    /// not searched.
    pub hidden: usize,
}

impl ChatArchive {
    /// The messages, chat by chat.
    pub fn messages(&self) -> impl Iterator<Item = &ChatMessage> {
        self.chats.iter().flat_map(|c| &c.messages)
    }

    /// Every pasted block kept, with the message it was pasted into, chat by
    /// chat: text from elsewhere, not the person's words (those are in
    /// [`ChatMessage::text`]).
    pub fn pastes(&self) -> impl Iterator<Item = (&ChatMessage, &Paste)> {
        self.messages()
            .flat_map(|m| m.pastes.iter().map(move |p| (m, p)))
    }
}

/// The end of a chat's archive: where `recent_work` reads on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ArchiveEnd {
    /// The transcript length archived.
    pub reach: u64,
    pub format: TranscriptFormat,
    pub last: Option<TypedMessage>,
    /// Read for what its turns worked on ([`crate::pointers`]).
    pub work: bool,
}

/// The archive of one chat, as read once and shared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ArchivedChat {
    pub session: String,
    pub messages: Vec<ChatMessage>,
    pub end: Option<ArchiveEnd>,
    pub sums: Sums,
}

impl ArchivedChat {
    fn new(session: &str, messages: Vec<ChatMessage>, end: Option<ArchiveEnd>) -> ArchivedChat {
        ArchivedChat {
            session: session.to_string(),
            sums: Sums::of(&messages),
            messages,
            end,
        }
    }
}

/// What the turns touched beyond what is kept of them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Sums {
    pub files: usize,
    pub named: usize,
    pub read: usize,
    pub unresolved: usize,
}

impl Sums {
    pub(crate) fn of<'a>(messages: impl IntoIterator<Item = &'a ChatMessage>) -> Sums {
        let mut s = Sums::default();
        for m in messages {
            s.add(Sums {
                files: m.files_more,
                named: m.named_more,
                read: m.read_more,
                unresolved: m.unresolved,
            });
        }
        s
    }

    pub(crate) fn add(&mut self, o: Sums) {
        self.files += o.files;
        self.named += o.named;
        self.read += o.read;
        self.unresolved += o.unresolved;
    }
}

/// How many bytes of archive files one search reads afresh; files read
/// before and unchanged come from the cache.
pub const CHAT_READ_BOUND: u64 = 64 * 1024 * 1024;

/// The boundary a chat's archive is searched under: its entry's
/// ([`crate::queue::entry_read_from`]); `Err` (nothing searched) when it has
/// no entry or its boundary cannot be decided. Fail closed.
fn search_boundary(
    entry: Option<&QueueEntry>,
    cfg: Result<&SessionsConfig, &str>,
) -> Result<Option<String>, String> {
    let e = entry.ok_or_else(|| "the chat is not in the queue".to_string())?;
    crate::queue::entry_read_from(e, cfg).map(|r| r.since().map(str::to_string))
}

/// One archive file as read for search, with the size and time it had.
#[derive(Debug, Clone)]
struct CachedChats {
    len: u64,
    modified: Option<std::time::SystemTime>,
    chat: Arc<ArchivedChat>,
    skipped: usize,
    hidden: usize,
    /// The boundary it was read under ([`search_boundary`]): read again when
    /// it changes.
    boundary: Result<Option<String>, String>,
}

/// Archive files read for search, kept for a server run: a file is read
/// again only when its size or time changed.
#[derive(Debug, Clone, Default)]
pub struct ChatCache {
    files: std::collections::HashMap<String, CachedChats>,
    /// What `recent_work` read of running chats.
    pub(crate) live: std::collections::HashMap<String, crate::recent::LiveChat>,
}

/// Read every archive file: the typed messages of all stretches, a message
/// that a later stretch holds again (same time and words) once, with the
/// later position; messages without a time are never merged. Links and
/// files whose name is not a session id are left alone and counted as
/// unreadable. No cache, no bound.
pub fn archived_chats(data: &Path) -> Result<ChatArchive, SessionError> {
    archived_chats_cached(data, &mut ChatCache::default(), u64::MAX)
}

/// [`archived_chats`] through `cache`, reading at most `bound` bytes of
/// files not in it (newest files first; the first always); files beyond
/// are counted in `not_searched`.
pub fn archived_chats_cached(
    data: &Path,
    cache: &mut ChatCache,
    bound: u64,
) -> Result<ChatArchive, SessionError> {
    let dir = data.join("_europenny").join(SESSIONS_DIR).join(RAW_DIR);
    // Each chat is searched from its own boundary, kept on its entry; an
    // unreadable configuration never means "no boundary".
    let cfg = sessions_config(data).map_err(|e| e.to_string());
    let cfg = cfg.as_ref().map_err(String::as_str);
    let view = crate::queue::queue_view(data).unwrap_or_default();
    let entries = &view.entries;
    let mut out = ChatArchive::default();
    match std::fs::symlink_metadata(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(crate::error::io_err(&dir)(e)),
        Ok(m) if m.file_type().is_symlink() || !m.is_dir() => {
            return Err(SessionError::refused(format!(
                "{} is a link or not a folder; it is not read",
                europenny_intake::shown(&dir)
            )));
        }
        Ok(_) => {}
    }
    let mut files: Vec<(String, u64, Option<std::time::SystemTime>)> = std::fs::read_dir(&dir)
        .map_err(crate::error::io_err(&dir))?
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let m = std::fs::symlink_metadata(e.path()).ok()?;
            Some((name, m.len(), m.modified().ok()))
        })
        .collect();
    // Newest first, so a bound leaves out the oldest.
    files.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    let mut fresh = 0u64;
    for (name, len, modified) in files {
        let Some(id) = name.strip_suffix(".jsonl") else {
            continue;
        };
        if session_id_problem(id).is_some() {
            out.unreadable.push(format!("{name}: not a session id"));
            continue;
        }
        if view.closed.iter().any(|(e, _)| e.session_id == id) {
            continue;
        }
        // The copy of a set-back chat whose thread was forgotten before
        // that went for all its files.
        let entry = entries.iter().find(|e| e.session_id == id);
        if entry.is_some_and(|e| e.forgotten.is_some()) {
            continue;
        }
        let boundary = search_boundary(entry, cfg);
        let cached = cache
            .files
            .get(&name)
            .filter(|c| c.len == len && c.modified == modified && c.boundary == boundary);
        let c = match cached {
            Some(c) => c.clone(),
            None => {
                if fresh > 0 && fresh.saturating_add(len) > bound {
                    out.not_searched += 1;
                    continue;
                }
                fresh = fresh.saturating_add(len);
                let a = match read_archive(data, id) {
                    Ok(Some(a)) => a,
                    Ok(None) => continue,
                    Err(e) => {
                        out.unreadable.push(format!("{name}: {e}"));
                        continue;
                    }
                };
                let end = a.latest().and_then(|s| {
                    Some(ArchiveEnd {
                        reach: s.reach()?.0,
                        format: s.format,
                        last: s.messages.last().map(ArchivedMessage::typed),
                        work: s.work.is_some(),
                    })
                });
                let skipped = a.skipped;
                let (messages, hidden) =
                    chat_messages(id, a, boundary.as_ref().map(Option::as_deref));
                let c = CachedChats {
                    len,
                    modified,
                    chat: Arc::new(ArchivedChat::new(id, messages, end)),
                    skipped,
                    hidden,
                    boundary,
                };
                cache.files.insert(name.clone(), c.clone());
                c
            }
        };
        out.sessions += 1;
        out.skipped += c.skipped;
        out.hidden += c.hidden;
        out.chats.push(c.chat);
    }
    out.chats.sort_by(|a, b| a.session.cmp(&b.session));
    Ok(out)
}

/// The typed messages of one archive, each once: a message a later stretch
/// holds again (same time and words) with the later position, and how
/// many were left out: under the chat's boundary `since`, the ones
/// before it ([`crate::queue::visible`]), also when an older archive holds
/// them; all of them when the boundary is not known (`Err`). A pure
/// function.
fn chat_messages(
    id: &str,
    a: Archive,
    since: Result<Option<&str>, &String>,
) -> (Vec<ChatMessage>, usize) {
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut kept: Vec<ChatMessage> = Vec::new();
    let mut hidden = 0usize;
    let mut hidden_seen: HashSet<(String, String)> = HashSet::new();
    for s in a.stretches.into_iter().rev() {
        let shown = match since {
            Ok(Some(b)) => {
                let times: Vec<Option<&str>> =
                    s.messages.iter().map(|m| m.time.as_deref()).collect();
                crate::queue::visible(&times, b)
                    .into_iter()
                    .map(|s| s == crate::queue::Seen::After)
                    .collect()
            }
            Ok(None) => vec![true; s.messages.len()],
            Err(_) => vec![false; s.messages.len()],
        };
        for (m, shown) in s.messages.into_iter().zip(shown) {
            if !shown {
                // Counted once, as kept ones are.
                let key = m.time.clone().map(|t| (t, m.typed().own_text()));
                if key.as_ref().is_none_or(|k| !hidden_seen.contains(k)) {
                    hidden += 1;
                    hidden_seen.extend(key);
                }
                continue;
            }
            let mut typed = m.into_typed();
            // An archive line from before folders were kept: the folder
            // the chat started in.
            if typed.folders.is_empty() {
                typed.folders.extend(a.cwd.clone());
            }
            let c = ChatMessage::of(id, typed);
            if c.text.is_empty() && c.files.is_empty() && c.folders.is_empty() {
                continue;
            }
            // Without a time two messages with the same words cannot be
            // told to be one: both stay.
            if let Some(t) = &c.time {
                let key = (t.clone(), c.text.clone());
                if !seen.insert(key) {
                    continue;
                }
            }
            kept.push(c);
        }
    }
    kept.sort_by(|a, b| {
        a.position
            .cmp(&b.position)
            .then_with(|| a.time.cmp(&b.time))
    });
    (kept, hidden)
}
