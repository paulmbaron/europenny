//! The one-time renumbering after the reader began to count messages the
//! person typed while the assistant was working (parser 2).
//!
//! Before, such a message was not counted, so every typed message after it
//! has a higher position now. Positions are stored in the decision records
//! (with the record id, which is taken over session, position and topic),
//! in the note blocks (their range and resolutions), in the queue's read
//! mark and in a project's origin. `renumber` reads each session's
//! transcript once, counts its messages both ways, and moves every stored
//! position that is of the earlier count to the same message under the
//! current one; record ids move with them, and the references to them
//! (superseded_by, a project's evidence, a note's resolution heading).
//!
//! Each stored value is tested against the transcript before it is moved,
//! so a run moves only what is of the earlier count and a second run moves
//! nothing: a record by its quote (and time) at its position, a range end
//! and the read mark by the rule that they are the last message within the
//! bytes their note read. A session whose values fit neither count (or two
//! records would share an id), whose noted part no longer hashes the same,
//! or whose transcript is gone or cannot be read is left whole as it is and
//! named; one whose transcript is still there gets the state `rewritten`,
//! which asks for an attended re-read. A gone transcript's archive keeps
//! the earlier count, and so do its records. A message typed while the
//! assistant was working that lies inside a part already noted was never
//! shown to a reader: it counts as read, and the report lists its position
//! for an attended re-read.
//!
//! A run under the write lock also archives each moved session by the
//! current rules (a new stretch), and makes the sweep archive again every
//! other session whose archive was cut by older rules. `--dry-run` reads
//! and reports and writes nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use europenny_intake::{JournalEntry, JournalLock};
use serde::Serialize;

use crate::archive::{archiving, read_archive, take_in};
use crate::error::SessionError;
use crate::note::{LOGS_DIR, NOTES_DIR, note_path, read_notes, read_records};
use crate::notefile::{SessionNote, parse_note_file, render_area_log, render_note_file};
use crate::project::{PROJECTS_NAME, Project, log_file_name, read_projects, render_projects};
use crate::queue::{
    QueueEntry, SESSIONS_DIR, State, noted_part, read_own_file, read_queue, sessions_config, stat,
    store_queue,
};
use crate::record::{DECISIONS_NAME, Record, record_id, render};
use crate::transcript::{
    PARSER_VERSION, Transcript, TypedMessage, parse_stamp, read_transcript_file_at,
};

/// A transcript's typed messages counted both ways: the current count, and
/// the earlier one, which left out the messages typed while the assistant
/// was working.
pub(crate) struct Numbering<'a> {
    messages: &'a [TypedMessage],
    /// Index into `messages` of each message of the earlier count, in order.
    earlier: Vec<usize>,
}

impl<'a> Numbering<'a> {
    /// The two counts of `t`, read from the transcript itself (positions
    /// 1, 2, ... in order).
    pub fn of(t: &'a Transcript) -> Numbering<'a> {
        let earlier = (0..t.messages.len())
            .filter(|&i| !t.messages[i].queued)
            .collect();
        Numbering {
            messages: &t.messages,
            earlier,
        }
    }

    /// How many messages the earlier count left out.
    pub fn queued(&self) -> usize {
        self.messages.len() - self.earlier.len()
    }

    /// The message at `position` of the earlier count.
    pub fn earlier_message(&self, position: usize) -> Option<&'a TypedMessage> {
        let i = *self.earlier.get(position.checked_sub(1)?)?;
        self.messages.get(i)
    }

    /// The message at `position` of the current count.
    pub fn current_message(&self, position: usize) -> Option<&'a TypedMessage> {
        self.messages.get(position.checked_sub(1)?)
    }

    /// The current position of the message at `position` of the earlier
    /// count; 0 stays 0.
    pub fn current_of(&self, position: usize) -> Option<usize> {
        if position == 0 {
            return Some(0);
        }
        self.earlier.get(position - 1).map(|i| i + 1)
    }

    /// The last position within the first `bytes` of the transcript, in the
    /// earlier count (`earlier`) or the current one; 0 when none.
    pub fn last_within(&self, bytes: u64, earlier: bool) -> usize {
        let within = |m: &TypedMessage| m.end <= bytes;
        if earlier {
            self.earlier
                .iter()
                .filter(|&&i| within(&self.messages[i]))
                .count()
        } else {
            self.messages.iter().filter(|m| within(m)).count()
        }
    }
}

/// Which count a stored value fits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fits {
    /// The earlier count only: it moves.
    Earlier,
    /// The current count only: it was moved already, or written since.
    Current,
    /// Both (nothing typed while working lies before it): it stays.
    Both,
    /// Neither: the session is left as it is.
    Neither,
}

impl Fits {
    fn of(earlier: bool, current: bool) -> Fits {
        match (earlier, current) {
            (true, true) => Fits::Both,
            (true, false) => Fits::Earlier,
            (false, true) => Fits::Current,
            (false, false) => Fits::Neither,
        }
    }
}

/// Which count a quote at `position` fits: the message there holds the
/// quote (and, when `stated` is given, has that time). A pure decision.
pub(crate) fn quote_fits(
    n: &Numbering,
    position: usize,
    quote: &str,
    stated: Option<&str>,
) -> Fits {
    let holds = |m: Option<&TypedMessage>| {
        m.is_some_and(|m| {
            m.holds_quote(quote) && stated.is_none_or(|s| m.time.as_deref() == Some(s))
        })
    };
    let (earlier, current) = (n.earlier_message(position), n.current_message(position));
    let same = matches!((earlier, current), (Some(a), Some(b)) if a.start == b.start);
    match Fits::of(holds(earlier), holds(current)) {
        // Two different messages that both hold it: which one was meant
        // cannot be told, so the session is left as it is.
        Fits::Both if !same => Fits::Neither,
        f => f,
    }
}

/// Which count a range end fits: the last message within `bytes`, the part
/// its note read. A pure decision.
pub(crate) fn end_fits(n: &Numbering, end: usize, bytes: u64) -> Fits {
    Fits::of(
        end == n.last_within(bytes, true),
        end == n.last_within(bytes, false),
    )
}

/// What the renumbering does, or would do, for one session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub(crate) struct SessionRenumber {
    pub session: String,
    /// Messages typed while the assistant was working, in the transcript.
    pub queued: usize,
    /// Of those, the current positions of the ones inside a part already
    /// noted: never shown to a reader; they count as read.
    pub inside_noted: Vec<usize>,
    /// Records moved: old id, new id, old and new position.
    pub records: Vec<(String, String, usize, usize)>,
    /// Note blocks changed.
    pub blocks: usize,
    /// The queue's read mark: old and new.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_position: Option<(usize, usize)>,
    /// Projects whose origin moved.
    pub origins: Vec<String>,
}

impl SessionRenumber {
    fn changes_anything(&self) -> bool {
        !self.records.is_empty()
            || self.blocks > 0
            || self.read_position.is_some()
            || !self.origins.is_empty()
    }
}

/// What a renumbering run did, or would do (`dry_run`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RenumberReport {
    pub(crate) dry_run: bool,
    /// Sessions whose stored positions move.
    pub(crate) moved: Vec<SessionRenumber>,
    /// Sessions with stored positions that need no move.
    pub(crate) unchanged: usize,
    /// Sessions left as they are, with why.
    pub(crate) kept: Vec<(String, String)>,
    /// Sessions archived again by the current rules in this run.
    pub(crate) archived: usize,
    /// Sessions the next sweeps archive again (their archive was cut by
    /// older rules).
    pub(crate) rearchive: usize,
    pub(crate) written: Vec<String>,
    pub(crate) warnings: Vec<String>,
}

impl RenumberReport {
    pub fn render_text(&self) -> String {
        let mut s = String::new();
        let would = if self.dry_run { "would move" } else { "moved" };
        let _ = writeln!(
            s,
            "renumber{}: {} sessions {would}, {} need no move, {} left as they are",
            if self.dry_run {
                " (dry run, nothing written)"
            } else {
                ""
            },
            self.moved.len(),
            self.unchanged,
            self.kept.len()
        );
        for m in &self.moved {
            let _ = writeln!(
                s,
                "  {}: {} typed while the assistant worked; {} records, {} note blocks{}{}",
                m.session,
                m.queued,
                m.records.len(),
                m.blocks,
                m.read_position
                    .map(|(a, b)| format!(", read mark {a} -> {b}"))
                    .unwrap_or_default(),
                if m.origins.is_empty() {
                    String::new()
                } else {
                    format!(", project origin of {}", m.origins.join(", "))
                }
            );
            for (old, new, a, b) in &m.records {
                let _ = writeln!(s, "    {old} -> {new} (message {a} -> {b})");
            }
            if !m.inside_noted.is_empty() {
                let _ = writeln!(
                    s,
                    "    messages {} lie inside a part already noted and were never read: an attended re-read (reread: true) reads them",
                    joined(&m.inside_noted)
                );
            }
        }
        for (id, why) in &self.kept {
            let _ = writeln!(
                s,
                "  left as it is: {id}: {}",
                europenny_facts::one_line(why)
            );
        }
        let _ = writeln!(
            s,
            "archive: {} sessions {} by the current rules now; {} {} by the next sweeps",
            self.archived,
            if self.dry_run {
                "would be archived"
            } else {
                "archived"
            },
            self.rearchive,
            if self.dry_run {
                "would be archived again"
            } else {
                "are archived again"
            }
        );
        for w in &self.warnings {
            let _ = writeln!(s, "warning: {}", europenny_facts::one_line(w));
        }
        s
    }
}

fn joined(ps: &[usize]) -> String {
    ps.iter()
        .map(usize::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// One session's planned move, with the transcript it was planned from.
struct Planned {
    report: SessionRenumber,
    /// Record id -> (new id, new position).
    records: BTreeMap<String, (String, usize)>,
    blocks: Option<Vec<SessionNote>>,
    read_position: Option<usize>,
    /// Project slug -> new origin position.
    origins: BTreeMap<String, usize>,
    transcript: Transcript,
    stat_stamp: String,
}

/// Plan the move of one session from its transcript as read now. `Err` is
/// why the session is left as it is. A pure decision on what was read.
fn plan(
    e: &QueueEntry,
    t: Transcript,
    stat_stamp: String,
    records: &[Record],
    blocks: Option<Vec<SessionNote>>,
    projects: &[Project],
) -> Result<Planned, String> {
    let s = e.session_id.as_str();
    let n = Numbering::of(&t);
    // The parts the notes read must still be what they were.
    let mut bounds: Vec<(u64, String)> = Vec::new();
    bounds.extend(noted_part(e));
    for b in blocks.iter().flatten() {
        match parse_stamp(&b.stamp) {
            Some(p) => bounds.push(p),
            None => return Err(format!("a note block has the stamp `{}`", b.stamp)),
        }
    }
    for (bytes, hash) in &bounds {
        let known = if *bytes == t.read_bytes {
            Some(t.read_hash.as_str())
        } else {
            t.hash_at(*bytes)
        };
        if known != Some(hash.as_str()) {
            return Err(
                "the transcript was rewritten since it was noted: positions may have changed already; an attended re-read numbers it afresh"
                    .into(),
            );
        }
    }
    let mut out = SessionRenumber {
        session: s.to_string(),
        queued: n.queued(),
        ..SessionRenumber::default()
    };
    let mut moved: BTreeMap<String, (String, usize)> = BTreeMap::new();
    for r in records.iter().filter(|r| r.session == s) {
        match quote_fits(&n, r.position, &r.quote, r.stated.as_deref()) {
            Fits::Earlier => {
                let p = n.current_of(r.position).unwrap_or(r.position);
                let id = record_id(s, p, &r.topic);
                out.records.push((r.id.clone(), id.clone(), r.position, p));
                moved.insert(r.id.clone(), (id, p));
            }
            Fits::Current | Fits::Both => {}
            Fits::Neither => {
                return Err(format!(
                    "the record {} (message {}) is not found at its position in exactly one count",
                    r.id, r.position
                ));
            }
        }
    }
    // Two records of the session must not end up with one id.
    let mut ids = BTreeSet::new();
    for r in records.iter().filter(|r| r.session == s) {
        let id = moved.get(&r.id).map_or(&r.id, |(n, _)| n);
        if !ids.insert(id.clone()) {
            return Err(format!(
                "two records would carry the id {id} after the move"
            ));
        }
    }
    // The note blocks: each range end is the last message within the part
    // its note read; a range start is the end of the block before it.
    let mut new_blocks = blocks.clone();
    if let Some(bs) = new_blocks.as_mut() {
        // Earlier-count ends and what they became, per block.
        let mut ends: Vec<(usize, usize)> = Vec::new();
        for b in bs.iter_mut() {
            let mut changed = false;
            let bytes = parse_stamp(&b.stamp).map_or(0, |(x, _)| x);
            let fits = match b.to_position {
                Some(to) => end_fits(&n, to, bytes),
                None => Fits::Both,
            };
            match fits {
                Fits::Neither => {
                    return Err(format!(
                        "a note block's range ends at message {} after {} bytes, which fits neither count",
                        b.to_position.unwrap_or(0),
                        bytes
                    ));
                }
                Fits::Earlier => {
                    let old_to = b.to_position.unwrap_or(0);
                    let new_to = n.last_within(bytes, false);
                    let new_after = ends
                        .iter()
                        .rev()
                        .find(|(o, _)| *o == b.after_position)
                        .map(|(_, w)| *w)
                        .or_else(|| n.current_of(b.after_position))
                        .unwrap_or(b.after_position);
                    ends.push((old_to, new_to));
                    changed |= b.to_position != Some(new_to) || b.after_position != new_after;
                    b.to_position = Some(new_to);
                    b.after_position = new_after;
                }
                Fits::Current | Fits::Both => {}
            }
            for r in &mut b.resolutions {
                match quote_fits(&n, r.position, &r.quote, None) {
                    Fits::Earlier => {
                        let p = n.current_of(r.position).unwrap_or(r.position);
                        r.position = p;
                        r.id = record_id(s, p, &r.topic);
                        changed = true;
                    }
                    Fits::Current | Fits::Both => {}
                    Fits::Neither => {
                        return Err(format!(
                            "a note's resolution {} (message {}) is not found at its position in exactly one count",
                            r.id, r.position
                        ));
                    }
                }
            }
            if changed {
                out.blocks += 1;
            }
        }
    }
    // The queue's read mark: the last message within the part read.
    let mut read_position = None;
    if let Some(rp) = e.read_position {
        match noted_part(e) {
            Some((bytes, _)) => match end_fits(&n, rp, bytes) {
                Fits::Earlier => {
                    let p = n.last_within(bytes, false);
                    out.read_position = Some((rp, p));
                    read_position = Some(p);
                }
                Fits::Current | Fits::Both => {}
                Fits::Neither => {
                    return Err(format!(
                        "the read mark (message {rp} within {bytes} bytes) fits neither count"
                    ));
                }
            },
            None if n.current_of(rp) == Some(rp) => {}
            None => {
                return Err(format!(
                    "the read mark (message {rp}) has no part read to test it against"
                ));
            }
        }
    }
    let mut origins = BTreeMap::new();
    for p in projects {
        let Some(o) = p.origin.as_ref().filter(|o| o.session == s) else {
            continue;
        };
        match quote_fits(&n, o.position, &o.quote, None) {
            Fits::Earlier => {
                origins.insert(
                    p.slug.clone(),
                    n.current_of(o.position).unwrap_or(o.position),
                );
                out.origins.push(p.slug.clone());
            }
            Fits::Current | Fits::Both => {}
            Fits::Neither => {
                return Err(format!(
                    "the origin of project {} (message {}) is not found at its position in exactly one count",
                    p.slug, o.position
                ));
            }
        }
    }
    let read_to = read_position.or(e.read_position).unwrap_or(0);
    out.inside_noted = t
        .messages
        .iter()
        .filter(|m| m.queued && m.position <= read_to)
        .map(|m| m.position)
        .collect();
    Ok(Planned {
        report: out,
        records: moved,
        blocks: new_blocks,
        read_position,
        origins,
        transcript: t,
        stat_stamp,
    })
}

/// The note blocks of a session: `None` when it has no note file; `Err`
/// when the file does not parse.
fn session_blocks(data: &Path, session: &str) -> Result<Option<Vec<SessionNote>>, String> {
    match read_own_file(&note_path(data, session)) {
        Ok(None) => Ok(None),
        Ok(Some(t)) => parse_note_file(&t)
            .map(Some)
            .map_err(|e| format!("its note file does not parse ({e})")),
        Err(e) => Err(format!("its note file cannot be read ({e})")),
    }
}

/// True when the session has a stored position of any kind.
fn has_positions(
    e: &QueueEntry,
    records: &[Record],
    projects: &[Project],
    blocks: &Option<Vec<SessionNote>>,
) -> bool {
    e.read_position.is_some()
        || blocks.is_some()
        || records.iter().any(|r| r.session == e.session_id)
        || projects
            .iter()
            .any(|p| p.origin.as_ref().is_some_and(|o| o.session == e.session_id))
}

/// True when the session's archive was cut by older rules than the
/// current ones.
fn archive_is_older(data: &Path, session: &str) -> bool {
    read_archive(data, session)
        .ok()
        .flatten()
        .and_then(|a| a.latest().map(|s| s.parser < PARSER_VERSION))
        .unwrap_or(false)
}

/// Renumber every stored position of the data folder once, by the current
/// count of typed messages (see the module). With `dry_run` nothing is
/// written and no lock is taken: the report says what would move. Refused
/// under the reading run's variable by the command line.
pub fn renumber(data: &Path, now: &str, dry_run: bool) -> Result<RenumberReport, SessionError> {
    if !data.is_dir() {
        return Err(SessionError::DataNotFound(europenny_intake::shown(data)));
    }
    let lock = if dry_run {
        None
    } else {
        Some(JournalLock::acquire(data)?)
    };
    let mut queue = read_queue(data)?;
    let mut records = read_records(data)?;
    let mut projects = read_projects(data)?;
    let mut report = RenumberReport {
        dry_run,
        ..RenumberReport::default()
    };
    let mut planned: Vec<Planned> = Vec::new();
    // Sessions with a transcript whose archive was cut by older rules and
    // that need no move: the sweep archives them again.
    let mut rearchive: BTreeSet<String> = BTreeSet::new();
    // Sessions that hold positions but are not in the queue: no transcript.
    let queued_ids: BTreeSet<&str> = queue
        .entries
        .iter()
        .map(|e| e.session_id.as_str())
        .collect();
    let orphans: BTreeSet<String> = records
        .iter()
        .map(|r| r.session.clone())
        .filter(|s| !queued_ids.contains(s.as_str()))
        .collect();
    for s in orphans {
        report.kept.push((
            s,
            "not in the queue: there is no transcript to count from".into(),
        ));
    }
    let cfg = sessions_config(data)?;
    // Sessions left as they are whose transcript is still there: the
    // existing `rewritten` state asks for an attended re-read, so no
    // already noted message is offered again under a new number.
    let mut rewrite: BTreeMap<String, String> = BTreeMap::new();
    for e in &queue.entries {
        let path = Path::new(&e.transcript);
        let gone = matches!(
            std::fs::symlink_metadata(path),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound
        );
        let blocks = match session_blocks(data, &e.session_id) {
            Ok(b) => b,
            Err(why) => {
                if !gone {
                    rewrite.insert(e.session_id.clone(), why.clone());
                }
                report.kept.push((e.session_id.clone(), why));
                continue;
            }
        };
        let positions = has_positions(e, &records, &projects, &blocks);
        let older =
            archiving(&cfg, e) && e.archived.is_some() && archive_is_older(data, &e.session_id);
        if gone {
            if positions {
                report.kept.push((
                    e.session_id.clone(),
                    "the transcript is gone: the tool's archive keeps the earlier count, and so do its records".into(),
                ));
            }
            continue;
        }
        if !positions {
            if older {
                rearchive.insert(e.session_id.clone());
            }
            continue;
        }
        let read = match stat(path) {
            None => Err("the transcript is a link or not a regular file".to_string()),
            Some(st) => {
                let mut marks: Vec<u64> = noted_part(e).map(|(n, _)| n).into_iter().collect();
                for b in blocks.iter().flatten() {
                    marks.extend(parse_stamp(&b.stamp).map(|(n, _)| n));
                }
                read_transcript_file_at(path, st.size, Some(&e.session_id), &marks)
                    .map_err(|err| format!("the transcript cannot be read: {err}"))
                    .and_then(|t| plan(e, t, st.stamp.clone(), &records, blocks, &projects))
            }
        };
        match read {
            Err(why) => {
                rewrite.insert(e.session_id.clone(), why.clone());
                report.kept.push((e.session_id.clone(), why));
            }
            Ok(p) if p.report.changes_anything() => {
                if archiving(&cfg, e) {
                    report.archived += 1;
                }
                planned.push(p);
            }
            Ok(_) => {
                report.unchanged += 1;
                if older {
                    rearchive.insert(e.session_id.clone());
                }
            }
        }
    }
    report.moved = planned.iter().map(|p| p.report.clone()).collect();
    report.rearchive = rearchive.len();
    let Some(lock) = lock else {
        return Ok(report);
    };
    let to_rewrite = queue
        .entries
        .iter()
        .any(|e| rewrite.contains_key(&e.session_id) && e.state != State::Rewritten);
    if planned.is_empty() && rearchive.is_empty() && !to_rewrite {
        return Ok(report);
    }
    // In memory first: every id the run moves, and the references to it.
    let ids: BTreeMap<String, String> = planned
        .iter()
        .flat_map(|p| p.records.iter().map(|(o, (n, _))| (o.clone(), n.clone())))
        .collect();
    for r in &mut records {
        if let Some(p) = planned.iter().find(|p| p.report.session == r.session)
            && let Some((id, pos)) = p.records.get(&r.id)
        {
            r.id.clone_from(id);
            r.position = *pos;
        }
    }
    for r in &mut records {
        if let Some(by) = r.superseded_by.as_ref().and_then(|x| ids.get(x)) {
            r.superseded_by = Some(by.clone());
        }
    }
    let mut projects_changed = false;
    for p in &mut projects {
        for ev in &mut p.evidence {
            if let Some(n) = ids.get(ev.trim()) {
                *ev = n.clone();
                projects_changed = true;
            }
        }
        if let Some(o) = p.origin.as_mut()
            && let Some(pos) = planned
                .iter()
                .find(|x| x.report.session == o.session)
                .and_then(|x| x.origins.get(&p.slug))
        {
            o.position = *pos;
            projects_changed = true;
        }
    }
    let stage = |what: &str, e: SessionError| {
        SessionError::refused(format!(
            "renumbering stopped at {what}: {e}; what was written before stays, and running it again finishes the rest"
        ))
    };
    // The archive first (appends by the current rules), then the notes,
    // the projects, the records, the area logs and the queue.
    for p in &planned {
        if let Some(e) = queue
            .entries
            .iter_mut()
            .find(|e| e.session_id == p.report.session)
        {
            let a = read_archive(data, &e.session_id).map_err(|e| stage("the archive", e))?;
            take_in(&lock, e, &p.transcript, &p.stat_stamp, now, a.as_ref())
                .map_err(|e| stage("the archive", e))?;
        }
    }
    for p in &planned {
        if let Some(bs) = &p.blocks
            && p.report.blocks > 0
        {
            let name = format!("{}.md", p.report.session);
            lock.replace_tool_file(
                &[SESSIONS_DIR, NOTES_DIR],
                &name,
                render_note_file(bs).as_bytes(),
            )
            .map_err(|e| stage("the session notes", e.into()))?;
            report
                .written
                .push(format!("_europenny/{SESSIONS_DIR}/{NOTES_DIR}/{name}"));
        }
    }
    if projects_changed {
        lock.replace_tool_file(&[], PROJECTS_NAME, render_projects(&projects).as_bytes())
            .map_err(|e| stage("the projects", e.into()))?;
        report
            .written
            .push(crate::project::PROJECTS_FILE.to_string());
    }
    if !ids.is_empty() {
        lock.replace_tool_file(&[], DECISIONS_NAME, render(&records).as_bytes())
            .map_err(|e| stage("the decision records", e.into()))?;
        report
            .written
            .push(crate::record::DECISIONS_FILE.to_string());
    }
    // Every area log is generated again from all notes, whatever this run
    // wrote: a run after one that stopped before the logs finishes them.
    let (notes, unreadable) = read_notes(data);
    let areas: BTreeSet<String> = notes.iter().flat_map(SessionNote::areas).collect();
    if !planned.is_empty() {
        for a in &areas {
            let name = log_file_name(a);
            lock.replace_tool_file(
                &[SESSIONS_DIR, LOGS_DIR],
                &name,
                render_area_log(a, &notes, unreadable).as_bytes(),
            )
            .map_err(|e| stage("the area logs", e.into()))?;
            report
                .written
                .push(format!("_europenny/{SESSIONS_DIR}/{LOGS_DIR}/{name}"));
        }
    }
    for e in &mut queue.entries {
        if let Some(p) = planned.iter().find(|p| p.report.session == e.session_id)
            && let Some(rp) = p.read_position
        {
            e.read_position = Some(rp);
        }
        // Every other session whose archive was cut by older rules is
        // archived again by the sweep, a new stretch by the current rules.
        if rearchive.contains(&e.session_id) {
            e.archived = None;
        }
        if let Some(why) = rewrite.get(&e.session_id) {
            e.state = State::Rewritten;
            e.reason = Some(format!(
                "the renumbering left it as it is ({}); an attended re-read (reread: true) numbers it afresh",
                europenny_facts::one_line(why)
            ));
        }
    }
    store_queue(&lock, &queue).map_err(|e| stage("the queue", e))?;
    report.written.push(crate::queue::QUEUE_FILE.to_string());
    for m in &report.moved {
        // The line names the session and the records' new ids: the intake
        // digest counts them as logged (they were, under their earlier ids).
        let mut entry = JournalEntry::new("session_renumber", "renumbered").id(m.session.clone());
        for (_, new, _, _) in &m.records {
            entry = entry.id(new.clone());
        }
        report.warnings.extend(
            lock.note(
                &entry
                    .detail(format!(
                        "{} typed while the assistant worked (inside a noted part: {}); {} records, {} note blocks, read mark {}",
                        m.queued,
                        joined(&m.inside_noted),
                        m.records.len(),
                        m.blocks,
                        m.read_position
                            .map(|(a, b)| format!("{a} -> {b}"))
                            .unwrap_or_else(|| "unchanged".into())
                    )),
            ),
        );
    }
    Ok(report)
}
