//! The digest: one short page of what needs the person, what was filed
//! since they last read it, and what is waiting.
//!
//! "Needs you" is the current state (open conflicts, unreviewed sheets with
//! warnings, originals that could not be read or filed, leftovers of an
//! interrupted write or pull, deadlines overdue or due within 14 days, bank
//! findings at warning or alert, and where the bank data ends when expected
//! payments since cannot be checked); it shows until it is settled. "Filed" comes
//! from the run log: the sheets written since the marker, which only
//! [`mark_read`] advances.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;

use chrono::NaiveDate;
use europenny_facts::{FactBase, FindingKind, KeyKind, Severity, Sheet, Status, one_line};
use serde::{Deserialize, Serialize};

use crate::config::IntakeConfig;
use crate::error::{IntakeError, io_err};
use crate::journal::{
    JournalEntry, check_cutoff, cutoff_at, line_start, now_stamp, read_journal_between,
    read_journal_since,
};
use crate::lock::WriteLock;

/// The marker of the last digest read, relative to the data folder.
pub const MARKER_FILE: &str = "_europenny/digest-read.json";
/// The digest aims to stay below this many characters.
pub const DIGEST_TARGET_CHARS: usize = 2_500;
/// Deadlines due within this many days need the person.
pub const DEADLINE_DAYS: i64 = 14;
/// The most lines each list of project events (new, changed)
/// and of rewritten sessions shows; the rest is carried to the next digest.
pub const EVENT_LIST_CAP: usize = 20;

/// One line of a list the person sees in full: a project set up or changed,
/// or a session rewritten since it was noted.
/// `section` is `new`, `changed` or `rewritten`; `id` is the project's
/// slug, or the session id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub section: String,
    pub id: String,
    pub line: String,
}

/// The sections of [`Event`], in the order the digest lists them, with
/// their headings and where the rest is.
const EVENT_SECTIONS: [(&str, &str, &str); 3] = [
    ("new", "new projects", "projects"),
    ("changed", "changed projects", "projects"),
    (
        "rewritten",
        "sessions rewritten since they were noted: an attended session re-reads them (reread: true)",
        "session_queue",
    ),
];

/// The events these run log entries hold, oldest first: `project_set`
/// created or changed, `session_rewritten`.
pub fn events_of(entries: &[JournalEntry], after: impl Fn(&JournalEntry) -> bool) -> Vec<Event> {
    entries
        .iter()
        .filter(|e| after(e))
        .filter_map(|e| {
            let section = match (e.op.as_str(), e.outcome.as_str()) {
                ("project_set", "created") => "new",
                ("project_set", "changed") => "changed",
                ("session_rewritten", _) => "rewritten",
                _ => return None,
            };
            Some(Event {
                section: section.to_string(),
                id: e.ids.first().cloned().unwrap_or_default(),
                line: match &e.detail {
                    Some(d) => one_line(d),
                    None => e.ids.join(" "),
                },
            })
        })
        .collect()
}

/// The events a digest shows (the first [`EVENT_LIST_CAP`] of each section:
/// the carried ones first, then the fresh ones, oldest first) and the rest,
/// which the marker carries to the next digest. A pure decision.
pub fn split_events(carried: &[Event], fresh: Vec<Event>) -> (Vec<Event>, Vec<Event>) {
    let (mut shown, mut rest) = (Vec::new(), Vec::new());
    for (section, _, _) in EVENT_SECTIONS {
        let all = carried
            .iter()
            .cloned()
            .chain(fresh.iter().cloned())
            .filter(|e| e.section == section);
        for (i, e) in all.enumerate() {
            if i < EVENT_LIST_CAP {
                shown.push(e);
            } else {
                rest.push(e);
            }
        }
    }
    (shown, rest)
}

/// Which filed sheets the digest lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Since {
    /// Since the marker [`mark_read`] set (everything when there is none).
    Last,
    /// Written on or after this date (UTC).
    Date(NaiveDate),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigestOptions {
    pub since: Since,
    /// The date deadlines are measured from.
    pub as_of: NaiveDate,
}

/// One part of "needs you": how many there are, the first few lines.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Section {
    pub title: String,
    pub total: usize,
    pub lines: Vec<String>,
}

/// One newly filed sheet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FiledLine {
    pub id: String,
    pub date: Option<NaiveDate>,
    pub counterparty: String,
    pub subject: String,
    pub title: String,
    /// Two or three main facts, amounts and dates first: `key value unit`.
    pub facts: Vec<String>,
}

impl FiledLine {
    fn render(&self) -> String {
        let date = self
            .date
            .map(|d| d.to_string())
            .unwrap_or_else(|| "undated".into());
        let mut s = format!(
            "{date} {} [{}] {}",
            self.counterparty, self.subject, self.title
        );
        if !self.facts.is_empty() {
            let _ = write!(s, ": {}", self.facts.join(", "));
        }
        one_line(&s)
    }
}

/// The digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Digest {
    pub as_of: NaiveDate,
    /// What "filed since" means here: `last read <time>`, `since <date>`,
    /// or `the whole run log`.
    pub since: String,
    /// Conflicts, warnings, unreadable originals, leftovers, deadlines,
    /// bank findings: only the non-empty ones.
    pub needs_you: Vec<Section>,
    pub filed: Vec<FiledLine>,
    /// All sheets filed since; `filed` may be cut ([`Digest::capped`]).
    pub filed_total: usize,
    /// What session notes changed in the decision records since: recorded,
    /// superseded, proposed, confirmed (run log lines of `decision`).
    pub decisions: Vec<String>,
    pub decisions_total: usize,
    /// The same, for changes an unattended run made (run log id
    /// `by:unattended`): listed under their own heading until the person
    /// has read the digest that shows them.
    pub unattended_decisions: Vec<String>,
    pub unattended_decisions_total: usize,
    /// Projects set up, projects changed and sessions
    /// rewritten since the last read digest, each list in full up to
    /// [`EVENT_LIST_CAP`] lines (the rest comes in the next digest): listed
    /// until the person has read the digest that shows them.
    pub events: Vec<Event>,
    /// Per section, how many there are in all (shown and carried).
    pub event_totals: BTreeMap<String, usize>,
    pub inbox_files: usize,
    pub unreviewed: usize,
    /// The cut-off of this digest: where it read the run log to, with a
    /// check, then how many of the sheets it covers it listed and a check
    /// over their content (`18342-3fa9c2d1-3-9b1c0e2a`). [`mark_read`] and
    /// the bulk review take it back and act only on what lies at or before
    /// it; the bulk review only on the sheets listed, as they were shown.
    pub read_until: String,
    /// Sheets filed since the digest was last read, up to the cut-off: what
    /// a bulk review with this cut-off considers.
    pub covers_filed: usize,
    /// The newest run log entry this digest covers.
    pub newest_entry: Option<String>,
    /// Run log lines that could not be read (a torn last line).
    pub journal_unreadable: usize,
    /// What stands behind the deadlines section: the scope line of the
    /// deadline list (docs/COVERAGE.md), when the caller gave it
    /// ([`Digest::set_deadlines`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deadlines_scope: Option<String>,
    /// What the cut-off is made of; not part of the answer.
    #[serde(skip)]
    cut: Option<CutBase>,
}

/// The parts of a cut-off: the run log position with its check, where the
/// digest started reading (the last read digest's end), and the sheets it
/// covers (filed from there up to the position), in run log order, each
/// with its content stamp (`None`: no such sheet now).
#[derive(Debug, Clone, PartialEq, Eq)]
struct CutBase {
    position: String,
    start: u64,
    covered: Vec<(String, Option<String>)>,
}

/// The content stamp of a sheet for a cut-off: the SHA-256 of the sheet as
/// loaded (what the digest renders from, not a second read of the file),
/// with `reviewed` set to false, so a review alone does not change it.
pub(crate) fn sheet_stamp(sheet: &Sheet) -> String {
    let mut s = sheet.clone();
    s.reviewed = europenny_facts::Reviewed::Draft(false);
    europenny_facts::sha256_hex(&serde_json::to_vec(&s).unwrap_or_default())
}

/// The content stamp of a sheet file's `text` at `rel_path`, parsed as the
/// loader parses it; `None` when it does not load as a sheet.
pub(crate) fn text_stamp(
    text: &str,
    rel_path: &str,
    cfg: &europenny_facts::Config,
) -> Option<String> {
    let vault = rel_path.split('/').next().unwrap_or_default();
    let name = rel_path.rsplit('/').next().unwrap_or(rel_path);
    let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
    let loc = europenny_facts::Location {
        vault,
        file_stem: stem,
        rel_path,
    };
    europenny_facts::parse_sheet(text, &loc, cfg)
        .sheet
        .map(|s| sheet_stamp(&s))
}

/// The check over listed sheets: 8 hex digits of the SHA-256 over one
/// `id<TAB>stamp` line per sheet that exists.
pub(crate) fn list_check(listed: &[(String, Option<String>)]) -> String {
    let mut text = String::new();
    for (id, stamp) in listed {
        if let Some(s) = stamp {
            let _ = writeln!(text, "{id}\t{s}");
        }
    }
    let sum = europenny_facts::sha256_hex(text.as_bytes());
    sum.get(..8).unwrap_or(&sum).to_string()
}

/// What a cut-off says the digest listed: where its run log range started,
/// how many of the sheets filed from there it listed (in run log order),
/// and the check over their content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Listed {
    pub start: u64,
    pub count: usize,
    pub check: String,
}

fn digits(s: &str, most: usize) -> bool {
    !s.is_empty() && s.len() <= most && s.bytes().all(|b| b.is_ascii_digit())
}

/// A cut-off (`18342-3fa9c2d1-17920-3-9b1c0e2a`) split into the run log
/// part (`18342-3fa9c2d1`) and, when it has it, what the digest listed.
pub(crate) fn split_cutoff(text: &str) -> (String, Option<Listed>) {
    let t = text.trim();
    let parts: Vec<&str> = t.split('-').collect();
    if let [pos, sum, start, k, h] = parts.as_slice()
        && digits(start, 20)
        && let Ok(start) = start.parse::<u64>()
        && k.len() <= 6
        && k.bytes().all(|b| b.is_ascii_digit())
        && let Ok(k) = k.parse::<usize>()
        && h.len() == 8
        && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return (
            format!("{pos}-{sum}"),
            Some(Listed {
                start,
                count: k,
                check: (*h).to_string(),
            }),
        );
    }
    (t.to_string(), None)
}

/// A note on an inbox file, as the marker carries it over.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct NoteLine {
    pub path: String,
    pub detail: String,
}

/// Inbox notes a marker carries over at most.
const MAX_CARRIED_NOTES: usize = 200;

impl Digest {
    /// The cut-off for the text cut at `cap` lines: the sheets covered up
    /// to the last one the filed list shows (a sheet that no longer exists
    /// does not end the run).
    fn cutoff_for(&self, cap: usize) -> String {
        let Some(c) = &self.cut else {
            return self.read_until.clone();
        };
        let k = self.listed_count(cap);
        format!(
            "{}-{}-{k}-{}",
            c.position,
            c.start,
            list_check(&c.covered[..k])
        )
    }

    /// How many of the covered sheets, in run log order, the filed list
    /// cut at `cap` shows: the longest such run.
    fn listed_count(&self, cap: usize) -> usize {
        let Some(c) = &self.cut else {
            return 0;
        };
        let n = (cap * 2).max(1).min(self.filed.len());
        let shown: HashSet<&str> = self.filed[..n].iter().map(|f| f.id.as_str()).collect();
        let mut k = 0;
        for (i, (id, stamp)) in c.covered.iter().enumerate() {
            if shown.contains(id.as_str()) {
                k = i + 1;
            } else if stamp.is_some() {
                break;
            }
        }
        k
    }

    /// True when nothing needs the person and nothing new was filed.
    pub fn is_quiet(&self) -> bool {
        self.needs_you.is_empty()
            && self.filed.is_empty()
            && self.decisions.is_empty()
            && self.unattended_decisions.is_empty()
            && self.events.is_empty()
    }

    /// The lines per list that keep the text below [`DIGEST_TARGET_CHARS`]
    /// where the lists allow.
    fn cap(&self) -> usize {
        [5, 3, 2, 1, 0]
            .into_iter()
            .find(|c| self.render_with(*c).chars().count() <= DIGEST_TARGET_CHARS)
            .unwrap_or(0)
    }

    /// The text, cut so it stays below [`DIGEST_TARGET_CHARS`] where the
    /// lists allow: fewer lines per list, each with "N more".
    pub fn render_text(&self) -> String {
        self.render_with(self.cap())
    }

    /// Replace the deadlines section with `lines` (every area, overdue or
    /// due within [`DEADLINE_DAYS`] days, from the caller's deadline list)
    /// and record its scope line. The section keeps its place before the
    /// bank section; with no lines it is left out.
    pub fn set_deadlines(&mut self, lines: Vec<String>, scope: String) {
        let at = self
            .needs_you
            .iter()
            .position(|s| s.title == "deadlines" || s.title == "bank")
            .unwrap_or(self.needs_you.len());
        self.needs_you.retain(|s| s.title != "deadlines");
        if let Some(sec) = section("deadlines", lines) {
            self.needs_you.insert(at.min(self.needs_you.len()), sec);
        }
        self.deadlines_scope = Some(scope);
    }

    /// The digest with its lists cut as in the text, for JSON: each section
    /// keeps its `total`, `filed_total` counts every filed sheet.
    pub fn capped(&self) -> Digest {
        let cap = self.cap();
        let mut d = self.clone();
        for s in &mut d.needs_you {
            s.lines.truncate(cap);
        }
        d.filed.truncate((cap * 2).max(1));
        d.decisions.truncate((cap * 2).max(1));
        d.unattended_decisions.truncate((cap * 2).max(1));
        d.read_until = self.cutoff_for(cap);
        d.cut = None;
        d
    }

    fn render_with(&self, cap: usize) -> String {
        let mut s = format!("digest as of {} (filed: {})\n", self.as_of, self.since);
        let total: usize = self.needs_you.iter().map(|x| x.total).sum();
        if total == 0 {
            s.push_str("\nneeds you: nothing\n");
        } else {
            let _ = writeln!(s, "\nneeds you ({total}):");
            for sec in &self.needs_you {
                let _ = writeln!(s, "{} ({}):", sec.title, sec.total);
                for l in sec.lines.iter().take(cap) {
                    let _ = writeln!(s, "  - {l}");
                }
                if sec.total > cap.min(sec.lines.len()) {
                    let _ = writeln!(s, "  ... {} more", sec.total - cap.min(sec.lines.len()));
                }
            }
        }
        if let Some(l) = &self.deadlines_scope {
            let _ = writeln!(s, "deadlines {l}");
        }
        if self.filed_total == 0 {
            s.push_str("\nfiled: nothing new\n");
        } else {
            let _ = writeln!(s, "\nfiled ({}):", self.filed_total);
            let n = (cap * 2).max(1).min(self.filed.len());
            for f in self.filed.iter().take(n) {
                let _ = writeln!(s, "  - {}", f.render());
            }
            if self.filed_total > n {
                let _ = writeln!(s, "  ... {} more", self.filed_total - n);
            }
        }
        for (title, lines, total) in [
            (
                "decisions from sessions",
                &self.decisions,
                self.decisions_total,
            ),
            (
                "decisions written by an unattended run, not yet seen by the person",
                &self.unattended_decisions,
                self.unattended_decisions_total,
            ),
        ] {
            if total == 0 {
                continue;
            }
            let _ = writeln!(s, "\n{title} ({total}):");
            let n = (cap * 2).max(1).min(lines.len());
            for l in lines.iter().take(n) {
                let _ = writeln!(s, "  - {l}");
            }
            if total > n {
                let _ = writeln!(s, "  ... {} more; see decisions", total - n);
            }
        }
        for (section, title, see) in EVENT_SECTIONS {
            let total = self.event_totals.get(section).copied().unwrap_or(0);
            if total == 0 {
                continue;
            }
            let _ = writeln!(s, "\n{title} ({total}):");
            let mut n = 0;
            for e in self.events.iter().filter(|e| e.section == section) {
                let _ = writeln!(s, "  - {}", e.line);
                n += 1;
            }
            if total > n {
                let _ = writeln!(
                    s,
                    "  ... {} more, in the next digest once this one is marked read; see {see}",
                    total - n
                );
            }
        }
        let _ = writeln!(
            s,
            "\nwaiting: {} in the inbox, {} unreviewed",
            plural(self.inbox_files, "file", "files"),
            plural(self.unreviewed, "sheet", "sheets")
        );
        let _ = writeln!(
            s,
            "read_until: {} ({} filed since the last read{}; give it as until to mark this digest read or review the listed clean sheets)",
            self.cutoff_for(cap),
            plural(self.covers_filed, "sheet", "sheets"),
            match self.listed_count(cap) {
                k if k < self.covers_filed => format!(", the first {k} listed"),
                _ => String::new(),
            }
        );
        if self.journal_unreadable > 0 {
            let _ = writeln!(
                s,
                "note: {} unreadable run log line(s) skipped",
                self.journal_unreadable
            );
        }
        s
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The marker file's content.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Marker {
    read_until: String,
    marked_at: String,
    /// Where the run log ended at the digest that was read.
    #[serde(default)]
    offset: u64,
    /// Inbox notes that were open then.
    #[serde(default)]
    notes: Vec<NoteLine>,
    /// Events not shown for the cap: carried to the next digest.
    #[serde(default)]
    events: Vec<Event>,
}

fn marker(data_dir: &Path) -> Option<Marker> {
    let text = std::fs::read_to_string(data_dir.join(MARKER_FILE)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Up to when the person read the digest last (the newest run log time it
/// covered), or `None` when no digest was marked read.
pub fn digest_read_until(data_dir: &Path) -> Option<String> {
    marker(data_dir).map(|m| m.read_until)
}

/// The ids of one section of [`Event`]s the person has not seen: carried
/// by the last read digest, or logged after it. `None` when no digest was
/// ever marked read (or the run log cannot be read): nothing counts as seen.
pub fn digest_unseen(data_dir: &Path, section: &str) -> Option<Vec<String>> {
    let m = marker(data_dir)?;
    let (j, _) = read_journal_since(data_dir, m.offset).ok()?;
    let fresh = events_of(&j.entries, |e| e.time > m.read_until);
    Some(
        m.events
            .iter()
            .chain(fresh.iter())
            .filter(|e| e.section == section)
            .map(|e| e.id.clone())
            .collect(),
    )
}

/// The sheets these run log entries show filed (after the marker's time
/// when one is given), oldest first, each once.
fn filed_ids(entries: &[JournalEntry], after: Option<&str>) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for e in entries.iter().filter(|e| {
        e.op == "sheet_write"
            && e.outcome.starts_with("ok")
            && after.is_none_or(|t| e.time.as_str() > t)
    }) {
        for id in &e.ids {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
    }
    ids
}

/// What a digest's cut-off covers, for the bulk review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Covered {
    /// Sheets filed since the digest was last read, up to the cut-off.
    pub recent: Vec<String>,
    /// Sheets filed after the cut-off: no digest the person saw showed them.
    pub later: Vec<String>,
    /// How the bound reads in an answer.
    pub label: String,
    /// The sheets the digest listed, in run log order, and the check over
    /// their content as it showed them.
    pub listed: Vec<String>,
    pub check: String,
    /// The SHA-256 each path had when the run log last saw it written.
    pub written: BTreeMap<String, String>,
}

fn refused(reason: String) -> IntakeError {
    IntakeError::Refused(vec![reason])
}

/// Check the cut-off `until` (a digest's `read_until`) and list what it
/// covers. Refused when it is malformed, not of this run log, beyond its
/// end or older than the digest last marked read.
pub(crate) fn covered_by(data_dir: &Path, until: &str) -> Result<Covered, IntakeError> {
    let m = marker(data_dir);
    let (position, listed) = split_cutoff(until);
    let (from, end) =
        check_cutoff(data_dir, &position, m.as_ref().map_or(0, |m| m.offset)).map_err(refused)?;
    let Some(listed) = listed else {
        return Err(refused(format!(
            "cut-off {} does not say which sheets the digest listed (a digest of an older europenny); show the digest again and give its read_until line",
            one_line(until.trim())
        )));
    };
    let j = read_journal_between(data_dir, from, end)?;
    let recent = filed_ids(&j.entries, m.as_ref().map(|m| m.read_until.as_str()));
    // The digest's own range, from where it started reading.
    let bad = || {
        refused(format!(
            "cut-off {} does not match the run log (its list part was not printed by a digest of this data folder); show the digest again and give its read_until line",
            one_line(until.trim())
        ))
    };
    if listed.start > end || !line_start(data_dir, listed.start) {
        return Err(bad());
    }
    let range = filed_ids(
        &read_journal_between(data_dir, listed.start, end)?.entries,
        None,
    );
    if listed.count > range.len() {
        return Err(bad());
    }
    let shown = range[..listed.count].to_vec();
    let (after, _) = read_journal_since(data_dir, end)?;
    let later = filed_ids(&after.entries, None);
    // What each sheet was when the run log last saw it written, to name the
    // ones changed since.
    let mut written: BTreeMap<String, String> = BTreeMap::new();
    for e in j
        .entries
        .iter()
        .filter(|e| e.op == "sheet_write" && e.outcome.starts_with("ok"))
    {
        for (p, h) in e.paths.iter().zip(&e.hashes) {
            written.insert(p.clone(), h.clone());
        }
    }
    let label = match &m {
        Some(m) => format!(
            "filed since the digest was last read ({}) up to {}",
            m.read_until.get(..16).unwrap_or(&m.read_until),
            until.trim()
        ),
        None => format!(
            "filed by europenny up to {} (no digest read yet)",
            until.trim()
        ),
    };
    Ok(Covered {
        recent,
        later,
        label,
        listed: shown,
        check: listed.check,
        written,
    })
}

/// The inbox notes still open: the newest note per file still in the
/// inbox, from these run log entries first, then the carried ones.
fn open_notes(root: &Path, entries: &[JournalEntry], carried: Vec<NoteLine>) -> Vec<NoteLine> {
    let mut noted: HashSet<String> = HashSet::new();
    let mut open: Vec<NoteLine> = Vec::new();
    let new_notes = entries
        .iter()
        .rev()
        .filter(|e| e.op == "inbox_note")
        .filter_map(|e| {
            e.paths.first().map(|p| NoteLine {
                path: p.clone(),
                detail: e.detail.clone().unwrap_or_else(|| "noted".into()),
            })
        });
    for n in new_notes.chain(carried) {
        let Ok(segs) = crate::safety::plain_segments(&n.path) else {
            continue;
        };
        let abs = segs.iter().fold(root.to_path_buf(), |a, s| a.join(s));
        if abs.is_file() && noted.insert(n.path.clone()) {
            open.push(n);
        }
    }
    open
}

/// The facts a filed line shows: by the vocabulary's kind, amounts first,
/// then dates, then the rest; `unknown` values never.
fn main_facts(base: &FactBase, sheet: &Sheet) -> Vec<String> {
    let vocab = base.vocabulary();
    let mut ranked: Vec<(u8, usize, String)> = sheet
        .facts
        .iter()
        .enumerate()
        .filter(|(_, f)| !f.value.is_unknown())
        .map(|(i, f)| {
            let canon = vocab.canonical_key(&f.key, sheet.subject_type.as_deref());
            let rank = match vocab.key(&canon).map(|k| k.kind) {
                Some(KeyKind::Money) => 0,
                Some(KeyKind::Date) => 1,
                Some(KeyKind::Identifier) => 4,
                Some(_) => 2,
                None => 3,
            };
            let unit = f
                .unit
                .as_deref()
                .map(|u| format!(" {u}"))
                .unwrap_or_default();
            (rank, i, format!("{} {}{unit}", f.key, f.value))
        })
        .collect();
    ranked.sort();
    ranked
        .into_iter()
        .take(3)
        .map(|(_, _, s)| one_line(&s))
        .collect()
}

fn section(title: &str, lines: Vec<String>) -> Option<Section> {
    (!lines.is_empty()).then(|| Section {
        title: title.to_string(),
        total: lines.len(),
        lines: lines.into_iter().take(10).collect(),
    })
}

/// The records of `_europenny/decisions.md` (format: docs/SCHEMA.md,
/// written by the sessions crate) recorded after the cut-off whose id has
/// no run log line in this digest: (id, line, written by an unattended
/// run). A file that is missing or does not parse gives nothing here; the
/// decisions tool reports it.
fn unlogged_decisions(
    root: &Path,
    after: &dyn Fn(&str) -> bool,
    logged: &HashSet<String>,
) -> Vec<(String, String, bool)> {
    let path = root.join("_europenny").join("decisions.md");
    let ok =
        std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && !m.file_type().is_symlink());
    let Some(text) = ok.then(|| std::fs::read_to_string(&path).ok()).flatten() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut blocks: Vec<(String, BTreeMap<String, serde_json::Value>)> = Vec::new();
    for line in text.lines() {
        if let Some(id) = line.strip_prefix("## ") {
            blocks.push((id.trim().to_string(), BTreeMap::new()));
        } else if let (Some((_, map)), Some((k, v))) = (
            blocks.last_mut(),
            line.strip_prefix("- ").and_then(|l| l.split_once(": ")),
        ) && let Ok(v) = serde_json::from_str(v)
        {
            map.insert(k.to_string(), v);
        }
    }
    for (id, m) in blocks.into_iter().rev() {
        let s = |k: &str| m.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let recorded = s("recorded");
        if recorded.is_empty() || !after(&recorded) || logged.contains(&id) {
            continue;
        }
        let stated = s("stated");
        let mut line = format!(
            "{} {id} {}/{}: \"{}\" ({}, session {})",
            if s("state") == "proposed" {
                "proposed"
            } else {
                "recorded"
            },
            s("area"),
            s("topic"),
            one_line(&s("quote")),
            stated.get(..10).unwrap_or(if stated.is_empty() {
                "no time"
            } else {
                &stated
            }),
            s("session")
        );
        for (k, label) in [
            ("before", "after the sentence"),
            ("after", "before the sentence"),
        ] {
            let v = s(k);
            // Only when the record says from when on it was taken: without
            // that it may be from before the chat's boundary.
            if !v.is_empty() && !s("context_since").is_empty() {
                let _ = write!(line, " {label} \"{}\"", one_line(&v));
            }
        }
        let _ = write!(
            line,
            "; summary by the reading session: {} (listed from the records: its run log line is missing)",
            one_line(&s("text"))
        );
        out.push((id, line, s("by") == "unattended"));
    }
    out
}

/// Make the digest. `bank` is the bank assessment as of `as_of` (`None`
/// when there is no store): its findings at warning or alert that are new
/// (current and not answered, or open again after a change) need the
/// person, and its horizon line (where the data ends and how many expected
/// payments cannot be checked) is shown whenever it has one, answered or
/// not: silence would read as checked.
pub fn digest(
    cfg: &IntakeConfig,
    opts: &DigestOptions,
    bank: Option<&europenny_bank::Assessment>,
) -> Result<Digest, IntakeError> {
    let root = cfg.require_data()?;
    let base = cfg.load_base()?;
    let report = base.check();
    // Since the last read, the run log is read from where that digest
    // ended, so a long log costs nothing; a date reads all of it.
    let m = marker(root);
    let (journal, journal_end, carried) = match (&opts.since, &m) {
        (Since::Last, Some(m)) => {
            let (j, end) = read_journal_since(root, m.offset)?;
            (j, end, m.notes.clone())
        }
        _ => {
            let (j, end) = read_journal_since(root, 0)?;
            (j, end, Vec::new())
        }
    };
    let sheet_of = |id: &str| base.sheets().iter().find(|s| s.id == id);

    // Conflicts: key, both values, both sheets.
    let conflicts: Vec<String> = report
        .findings
        .iter()
        .filter(|f| f.kind == FindingKind::Conflict)
        .map(|f| match (&f.a, &f.b) {
            (Some(a), Some(b)) => {
                let side = |s: &europenny_facts::Side| {
                    let unit = s
                        .unit
                        .as_deref()
                        .map(|u| format!(" {u}"))
                        .unwrap_or_default();
                    format!("{}{unit} in {}", s.value, s.sheet)
                };
                one_line(&format!(
                    "{}{}: {} vs {}",
                    f.key.as_deref().unwrap_or("?"),
                    f.subject
                        .as_deref()
                        .map(|s| format!(" [{s}]"))
                        .unwrap_or_default(),
                    side(a),
                    side(b)
                ))
            }
            _ => f.render(),
        })
        .collect();

    // Unreviewed sheets with warnings or errors (conflicts are above).
    let mut by_sheet: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for s in base.sheets().iter().filter(|s| !s.reviewed.is_reviewed()) {
        for f in report.findings.iter().filter(|f| {
            f.severity != Severity::Info
                && f.kind != FindingKind::Conflict
                && f.kind != FindingKind::Original
                && f.path.as_deref() == Some(s.path.as_str())
        }) {
            let key = f
                .key
                .as_deref()
                .map(|k| format!("{k}: "))
                .unwrap_or_default();
            by_sheet
                .entry(s.id.clone())
                .or_default()
                .push(format!("{key}{}", f.message));
        }
    }
    let warned: Vec<String> = by_sheet
        .into_iter()
        .map(|(id, msgs)| {
            let more = if msgs.len() > 1 {
                format!(" (+{} more)", msgs.len() - 1)
            } else {
                String::new()
            };
            one_line(&format!("{id}: {}{more}", msgs[0]))
        })
        .collect();

    // Originals that could not be read or filed: changed or missing filed
    // originals, and inbox files the session left with a note.
    let mut unread: Vec<String> = report
        .findings
        .iter()
        .filter(|f| f.kind == FindingKind::Original && f.severity != Severity::Info)
        .map(|f| one_line(&format!("{}: {}", f.sheet, f.message)))
        .collect();
    for n in open_notes(root, &journal.entries, carried) {
        unread.push(one_line(&format!("{}: {}", n.path, n.detail)));
    }

    // Leftovers of an interrupted write or pull.
    let leftovers: Vec<String> = crate::recover::run_for_listing(cfg, &base)
        .map(|r| {
            r.leftovers
                .iter()
                .filter(|l| l.state != crate::recover::LeftoverState::WriteRunning)
                .map(|l| one_line(&format!("{}: {}", l.path, l.state.as_str())))
                .collect()
        })
        .unwrap_or_default();

    // Deadlines overdue or due within 14 days, on sheets still in force;
    // one that several sheets state is one line.
    let mut due = base.deadlines(opts.as_of, DEADLINE_DAYS);
    due.retain(|d| {
        !matches!(
            d.entry.sheet_status,
            Some(Status::Superseded | Status::Closed)
        )
    });
    let deadlines: Vec<String> = europenny_facts::same_deadlines(due, |d| d.entry.matter())
        .iter()
        .filter_map(|same| same.first())
        .map(|d| {
            let when = if d.overdue {
                format!("overdue {} days", -d.days_until)
            } else if d.days_until == 0 {
                "today".to_string()
            } else {
                format!("in {} days", d.days_until)
            };
            one_line(&format!(
                "{} ({when}) [{}] {}",
                d.entry.date, d.entry.subject, d.entry.what
            ))
        })
        .collect();

    let mut bank_lines: Vec<String> = bank
        .map(|a| a.findings.as_slice())
        .unwrap_or_default()
        .iter()
        .filter(|f| f.severity >= europenny_bank::Severity::Warning && f.is_new())
        .map(|f| {
            let changed = f
                .changed
                .as_deref()
                .map(|c| format!(" ({c})"))
                .unwrap_or_default();
            one_line(&format!(
                "{} {}: {}{changed}",
                f.severity.as_str(),
                f.id.get(..8).unwrap_or(&f.id),
                f.message
            ))
        })
        .collect();
    if let Some(line) = bank.and_then(|a| a.horizon.line()) {
        bank_lines.insert(0, one_line(&line));
    }

    let needs_you: Vec<Section> = [
        section("conflicts", conflicts),
        section("unreviewed sheets with warnings", warned),
        section("originals not read or filed", unread),
        section("leftovers to recover", leftovers),
        section("deadlines", deadlines),
        section("bank", bank_lines),
    ]
    .into_iter()
    .flatten()
    .collect();

    // Filed since: sheets the run log shows written after the marker.
    // Times sort as text: a date is a lower bound for every time on it, the
    // marker a strict one.
    let (since_label, bound, strict) = match &opts.since {
        Since::Date(d) => (format!("since {d}"), d.to_string(), false),
        Since::Last => match &m {
            Some(m) => (
                format!(
                    "since last read {}",
                    m.read_until.get(..16).unwrap_or(&m.read_until)
                ),
                m.read_until.clone(),
                true,
            ),
            None => (
                "the whole run log, never read".to_string(),
                String::new(),
                false,
            ),
        },
    };
    let after = |e: &JournalEntry| {
        if strict {
            e.time > bound
        } else {
            e.time >= bound
        }
    };
    let mut seen: HashSet<String> = HashSet::new();
    let mut filed = Vec::new();
    for e in journal
        .entries
        .iter()
        .filter(|e| e.op == "sheet_write" && e.outcome.starts_with("ok") && after(e))
    {
        for id in &e.ids {
            if !seen.insert(id.clone()) {
                continue;
            }
            if let Some(s) = sheet_of(id) {
                filed.push(FiledLine {
                    id: s.id.clone(),
                    date: s.doc_date,
                    counterparty: s.counterparty.clone(),
                    subject: s.subject.clone(),
                    title: s.title.clone(),
                    facts: main_facts(&base, s),
                });
            }
        }
    }
    // What session notes changed in the decision records, newest first;
    // what an unattended run changed (the sessions crate marks it with the
    // id `by:unattended`) apart.
    let mut decisions: Vec<String> = Vec::new();
    let mut unattended_decisions: Vec<String> = Vec::new();
    let mut logged: HashSet<String> = HashSet::new();
    for e in journal
        .entries
        .iter()
        .rev()
        .filter(|e| e.op == "decision" && after(e))
    {
        logged.extend(e.ids.iter().cloned());
        let line = match &e.detail {
            Some(d) => one_line(d),
            None => format!("{} {}", e.outcome, e.ids.join(" ")),
        };
        if e.ids.iter().any(|i| i == "by:unattended") {
            unattended_decisions.push(line);
        } else {
            decisions.push(line);
        }
    }
    // A record whose run log line was lost (the log could not be written
    // after the record was) is listed from the records themselves.
    let after_time = |t: &str| {
        if strict {
            t > bound.as_str()
        } else {
            t >= bound.as_str()
        }
    };
    for (_, line, unattended) in unlogged_decisions(root, &after_time, &logged) {
        if unattended {
            unattended_decisions.push(line);
        } else {
            decisions.push(line);
        }
    }
    // Projects set up, changed and held back, and rewritten sessions: in
    // full up to the cap, the ones carried from the last read digest first.
    let carried_events: Vec<Event> = match (&opts.since, &m) {
        (Since::Last, Some(m)) => m.events.clone(),
        _ => Vec::new(),
    };
    let (events, rest) = split_events(&carried_events, events_of(&journal.entries, after));
    let mut event_totals: BTreeMap<String, usize> = BTreeMap::new();
    for e in events.iter().chain(rest.iter()) {
        *event_totals.entry(e.section.clone()).or_default() += 1;
    }
    let inbox_files = crate::inbox::list_inbox(cfg, &base)
        .map(|l| l.total_files)
        .unwrap_or(0);
    let newest_entry = journal
        .entries
        .iter()
        .map(|e| e.time.clone())
        .max()
        .or_else(|| m.as_ref().map(|m| m.read_until.clone()));
    // What the cut-off covers for a bulk review: filed since the last read.
    let covers_filed = match (&opts.since, &m) {
        (Since::Last, _) => filed.len(),
        (Since::Date(_), Some(m)) => {
            let from = if m.offset <= journal_end { m.offset } else { 0 };
            filed_ids(
                &read_journal_between(root, from, journal_end)?.entries,
                Some(&m.read_until),
            )
            .len()
        }
        (Since::Date(_), None) => filed_ids(&journal.entries, None).len(),
    };
    // The sheets the cut-off covers, each with its content now: the bulk
    // review approves only those listed, and only as they were shown.
    // From where the last read digest ended, as the bulk review will read
    // it again.
    let start = m
        .as_ref()
        .map(|m| m.offset)
        .filter(|o| *o <= journal_end && line_start(root, *o))
        .unwrap_or(0);
    let covered = filed_ids(
        &read_journal_between(root, start, journal_end)?.entries,
        None,
    )
    .into_iter()
    .map(|id| {
        let stamp = sheet_of(&id).map(sheet_stamp);
        (id, stamp)
    })
    .collect();
    let position = cutoff_at(root, journal_end)?;
    let mut d = Digest {
        as_of: opts.as_of,
        since: since_label,
        needs_you,
        filed_total: filed.len(),
        filed,
        decisions_total: decisions.len(),
        decisions,
        unattended_decisions_total: unattended_decisions.len(),
        unattended_decisions,
        events,
        event_totals,
        inbox_files,
        unreviewed: base
            .sheets()
            .iter()
            .filter(|s| !s.reviewed.is_reviewed())
            .count(),
        read_until: position.clone(),
        covers_filed,
        newest_entry,
        journal_unreadable: journal.unreadable,
        deadlines_scope: None,
        cut: Some(CutBase {
            position,
            start,
            covered,
        }),
    };
    d.read_until = d.cutoff_for(d.cap());
    Ok(d)
}

/// What [`mark_read`] recorded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MarkRead {
    /// The cut-off that was marked read.
    pub read_until: String,
    /// Sheets filed since the previous read up to it.
    pub filed: usize,
    /// A run log line that was not written; the marker stands.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Mark read the digest whose cut-off is `until` (its `read_until` line):
/// the marker moves to that point of the run log, so the next digest with
/// [`Since::Last`] lists only what was filed after it, even when more was
/// filed between that digest and this call. The inbox notes open at that
/// point are carried over. Refused, with nothing changed, when the cut-off
/// is malformed, not of this run log, beyond its end or older than the
/// digest last marked read.
pub fn mark_read(cfg: &IntakeConfig, until: &str) -> Result<MarkRead, IntakeError> {
    let root = cfg.require_data()?;
    let lock = WriteLock::acquire(root, None).map_err(IntakeError::from_lock)?;
    let old = marker(root);
    // The run log part decides; the list check, when given, is the bulk
    // review's.
    let (position, _) = split_cutoff(until);
    let (from, end) =
        check_cutoff(root, &position, old.as_ref().map_or(0, |m| m.offset)).map_err(refused)?;
    let j = read_journal_between(root, from, end)?;
    let after = old.as_ref().map(|m| m.read_until.clone());
    let filed = filed_ids(&j.entries, after.as_deref()).len();
    let newest = j
        .entries
        .iter()
        .map(|e| e.time.clone())
        .max()
        .or(after)
        .unwrap_or_else(now_stamp);
    // The events the digest at this cut-off showed are seen; the rest is
    // carried, so the "new" mark moves only for what was shown.
    let old_events = old.as_ref().map(|m| m.events.clone()).unwrap_or_default();
    let old_until = old.as_ref().map(|m| m.read_until.clone());
    let (_, events) = split_events(
        &old_events,
        events_of(&j.entries, |e| {
            old_until.as_deref().is_none_or(|t| e.time.as_str() > t)
        }),
    );
    let carried = old.map(|m| m.notes).unwrap_or_default();
    let until = until.trim().to_string();
    let m = Marker {
        read_until: newest,
        marked_at: now_stamp(),
        offset: end,
        notes: open_notes(root, &j.entries, carried)
            .into_iter()
            .take(MAX_CARRIED_NOTES)
            .collect(),
        events,
    };
    let path = root.join(MARKER_FILE);
    crate::safety::tool_dir(root).map_err(io_err(&path))?;
    let text = serde_json::to_string_pretty(&m)
        .map_err(|e| IntakeError::Refused(vec![format!("the marker could not be made: {e}")]))?;
    // A new file renamed into place: never written through the old name.
    crate::safety::replace_with_new_file(&path, text.as_bytes(), || Ok(()))
        .map_err(io_err(&path))?;
    let warnings = crate::journal::note(
        &lock,
        root,
        &JournalEntry::new("digest_mark_read", "ok").detail(format!("read until {until}")),
    )
    .into_iter()
    .collect();
    Ok(MarkRead {
        read_until: until,
        filed,
        warnings,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::pull::tests::{fast, init, put, test_cfg};
    use crate::testutil::{copy_tree, fixtures, tempdir};
    use crate::write::{WriteRequest, write_sheet};

    pub(crate) const TODAY: &str = "2026-12-04";
    pub(crate) const ENERGY: &str = "2026-11-25-beispiel-energie-rechnung";
    pub(crate) const TV: &str = "2026-11-26-beispiel-tv-bestaetigung";
    pub(crate) const GYM: &str = "2026-11-28-beispiel-fitness-beitrag";

    pub(crate) fn d(s: &str) -> NaiveDate {
        europenny_facts::parse_iso_date(s).unwrap()
    }

    /// A bill with a deadline in 10 days and an `unknown` customer number.
    pub(crate) fn energy_draft() -> String {
        format!(
            "---\nid: {ENERGY}\ntitle: Electricity bill November\nvault: vertraege\ntype: invoice\nsubject: strom-beispiel-energie\nsubject_type: utility\ncounterparty: Beispiel Energie AG\ndoc_date: 2026-11-25\nreceived: 2026-11-27\nstatus: open\nread: {{extent: full, deadlines: checked}}\nreviewed: false\ngenerated_by: synthetic draft\nfacts:\n  - {{key: amount_due, value: 86.40, unit: EUR, level: document}}\n  - {{key: due_date, value: 2026-12-14, level: document}}\n  - {{key: customer_number, value: unknown, level: document}}\ndeadlines:\n  - {{date: 2026-12-14, what: \"Pay the electricity bill\", action: \"Transfer 86.40 EUR\"}}\n---\nSynthetic draft.\n"
        )
    }

    /// A clean confirmation.
    pub(crate) fn tv_draft() -> String {
        format!(
            "---\nid: {TV}\ntitle: Streaming subscription confirmation\nvault: vertraege\ntype: confirmation\nsubject: streaming-beispiel-tv\nsubject_type: subscription\ncounterparty: Beispiel TV GmbH\ndoc_date: 2026-11-26\nreceived: 2026-11-27\nstatus: open\nread: {{extent: full, deadlines: checked}}\nreviewed: false\ngenerated_by: synthetic draft\nfacts:\n  - {{key: monthly_cost, value: 12.99, unit: EUR, level: document}}\n  - {{key: start_date, value: 2026-12-01, level: document}}\n  - {{key: notice_period, value: 1, unit: months, level: document}}\n---\nSynthetic draft.\n"
        )
    }

    /// The acceptance scenario up to the three writes: a data folder with
    /// the contracts vault, three files pulled from a drop folder, three
    /// sheets written (one conflicting, one with a deadline in 10 days,
    /// one clean).
    pub(crate) fn scenario() -> (tempfile::TempDir, tempfile::TempDir, IntakeConfig) {
        let data = tempdir();
        let root = data.path();
        copy_tree(
            &fixtures().join("data").join("vertraege"),
            &root.join("vertraege"),
        );
        std::fs::create_dir_all(root.join("eingang")).unwrap();
        let drop = tempdir();
        let cfg = test_cfg(root);
        init(&cfg, drop.path());
        put(
            &drop.path().join("brief-fitness.jpg"),
            b"synthetic gym letter scan",
        );
        put(
            &drop.path().join("rechnung-strom.pdf"),
            b"%PDF synthetic electricity bill",
        );
        put(
            &drop.path().join("bestaetigung-tv.pdf"),
            b"%PDF synthetic tv confirmation",
        );
        let r = crate::pull::pull(&cfg, &fast(drop.path())).unwrap();
        assert_eq!(r.moved.len(), 3, "{r:?}");
        let gym = crate::testutil::draft("gym-price-letter.md");
        let energy = energy_draft();
        let tv = tv_draft();
        for (draft, file) in [
            (&gym, "eingang/2026-11-28-brief-fitness.jpg"),
            (&energy, "eingang/2026-11-28-rechnung-strom.pdf"),
            (&tv, "eingang/2026-11-28-bestaetigung-tv.pdf"),
        ] {
            let o = vec![file.to_string()];
            write_sheet(
                &cfg,
                &WriteRequest {
                    draft,
                    vault: None,
                    originals: &o,
                    create_vault: false,
                },
                d(TODAY),
            )
            .unwrap_or_else(|e| panic!("{file}: {}", e.render_text()));
        }
        (data, drop, cfg)
    }

    /// A deadline two sheets state is one line; another one stays.
    #[test]
    fn one_deadline_on_two_sheets_is_one_line() {
        let tmp = crate::testutil::data_copy();
        let cfg = IntakeConfig::new(tmp.path());
        for (id, what) in [
            ("2026-11-01-x-a", "Notice ends"),
            ("2026-11-02-x-b", "Ends: notice"),
            ("2026-11-03-x-c", "Rent due"),
        ] {
            let text = format!(
                "---\nid: {id}\ntitle: T\nvault: wohnen\ntype: letter\nsubject: flat-x\ncounterparty: C\ndoc_date: {}\nsource: x\nstatus: open\nreviewed: false\ndeadlines:\n  - {{date: 2026-12-08, what: \"{what}\"}}\n---\n",
                &id[..10]
            );
            std::fs::write(tmp.path().join(format!("wohnen/akten/{id}.md")), text).unwrap();
        }
        let digest = digest(&cfg, &opts(), None).unwrap();
        let due = digest
            .needs_you
            .iter()
            .find(|s| s.title == "deadlines")
            .unwrap();
        let mine: Vec<&String> = due
            .lines
            .iter()
            .filter(|l| l.contains("[flat-x]"))
            .collect();
        assert_eq!(mine.len(), 2, "{mine:?}");
    }

    fn opts() -> DigestOptions {
        DigestOptions {
            since: Since::Last,
            as_of: d(TODAY),
        }
    }

    fn sec<'a>(g: &'a Digest, title: &str) -> Option<&'a Section> {
        g.needs_you.iter().find(|s| s.title == title)
    }

    /// The run log position of a cut-off.
    fn position(cutoff: &str) -> usize {
        cutoff.split('-').next().unwrap().parse().unwrap()
    }

    const LATE: &str = "2026-12-01-beispiel-tv-rechnung";

    /// File one more clean sheet after the scenario's three.
    fn file_late(cfg: &IntakeConfig) {
        let root = cfg.require_data().unwrap();
        put(
            &root.join("eingang/2026-12-01-tv-rechnung.pdf"),
            b"%PDF synthetic tv invoice December",
        );
        let draft = tv_draft()
            .replace(TV, LATE)
            .replace("subscription confirmation", "subscription invoice")
            .replace("type: confirmation", "type: invoice")
            .replace("doc_date: 2026-11-26", "doc_date: 2026-12-01");
        let o = vec!["eingang/2026-12-01-tv-rechnung.pdf".to_string()];
        write_sheet(
            cfg,
            &WriteRequest {
                draft: &draft,
                vault: None,
                originals: &o,
                create_vault: false,
            },
            d(TODAY),
        )
        .unwrap_or_else(|e| panic!("{}", e.render_text()));
    }

    /// Round 8, item 1: digest A and B, file C, bulk review and mark read
    /// with the first digest's cut-off: C is never touched and shows in the
    /// next digest. Older, malformed and future cut-offs are refused.
    #[test]
    fn bulk_review_and_mark_read_act_only_up_to_the_digest_seen() {
        let (data, _drop, cfg) = scenario();
        let root = data.path();
        let seen = digest(&cfg, &opts(), None).unwrap();
        let text = seen.render_text();
        assert!(
            text.contains(&format!(
                "read_until: {} (3 sheets filed since the last read",
                seen.read_until
            )),
            "{text}"
        );
        let json = serde_json::to_value(seen.capped()).unwrap();
        assert_eq!(json["read_until"], seen.read_until.as_str());
        assert_eq!(json["covers_filed"], 3);
        file_late(&cfg);
        let newer = digest(&cfg, &opts(), None).unwrap();
        assert_eq!(newer.covers_filed, 4);
        assert!(position(&newer.read_until) > position(&seen.read_until));
        // The bulk review with the first digest's cut-off: TV is reviewed,
        // the late clean sheet is left alone as filed after it.
        let b = crate::review::review_all_clean(&cfg, d(TODAY), &seen.read_until).unwrap();
        assert_eq!(b.reviewed.len(), 1, "{b:?}");
        assert_eq!(b.reviewed[0].0, TV);
        assert_eq!(b.later.len(), 1, "{b:?}");
        assert_eq!(b.later[0].0, LATE);
        assert!(
            b.render_text().contains("filed after the digest's cut-off"),
            "{}",
            b.render_text()
        );
        let base = cfg.load_base().unwrap();
        let late = crate::review::find_sheet(&base, LATE).unwrap();
        assert!(!late.reviewed.is_reviewed());
        assert!(digest_read_until(cfg.require_data().unwrap()).is_none());
        // Marked read up to the first digest: the late sheet is still new.
        let marked = mark_read(&cfg, &seen.read_until).unwrap();
        assert!(digest_read_until(cfg.require_data().unwrap()).is_some());
        assert_eq!(marked.filed, 3);
        let next = digest(&cfg, &opts(), None).unwrap();
        let ids: Vec<&str> = next.filed.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(ids, [LATE], "{}", next.render_text());
        assert_eq!(next.covers_filed, 1);
        // The newer digest is still good; the first is older than the mark
        // once the newer one is marked read.
        let b = crate::review::review_all_clean(&cfg, d(TODAY), &newer.read_until).unwrap();
        assert_eq!(b.reviewed.len(), 1, "{b:?}");
        assert_eq!(b.reviewed[0].0, LATE);
        assert_eq!(mark_read(&cfg, &newer.read_until).unwrap().filed, 1);
        let marker_before = std::fs::read(root.join(MARKER_FILE)).unwrap();
        let journal_before = std::fs::read(root.join(crate::journal::JOURNAL_FILE)).unwrap();
        let older = crate::review::review_all_clean(&cfg, d(TODAY), &seen.read_until)
            .unwrap_err()
            .to_string();
        assert!(
            older.contains("older than the one last marked read"),
            "{older}"
        );
        let older = mark_read(&cfg, &seen.read_until).unwrap_err().to_string();
        assert!(
            older.contains("older than the one last marked read"),
            "{older}"
        );
        // Malformed, future and forged cut-offs.
        let len = journal_before.len();
        let refusals = [
            ("", "is not a cut-off"),
            ("2026-12-04T08:00:00Z", "is not a cut-off"),
            ("12345", "is not a cut-off"),
            ("12-ZZZZZZZZ", "is not a cut-off"),
            (
                &format!("{}-00000000", len + 100),
                "beyond the end of the run log",
            ),
            (&format!("{}-00000000", len), "does not match the run log"),
            (
                &format!(
                    "{}-{}",
                    len - 3,
                    &newer.read_until[newer.read_until.len() - 8..]
                ),
                "does not match the run log",
            ),
        ];
        for (cut, why) in refusals {
            let e = mark_read(&cfg, cut).unwrap_err().to_string();
            assert!(e.contains(why), "{cut}: {e}");
            assert!(e.contains("show the digest again"), "{cut}: {e}");
            let e = crate::review::review_all_clean(&cfg, d(TODAY), cut)
                .unwrap_err()
                .to_string();
            assert!(e.contains(why), "{cut}: {e}");
        }
        // Nothing changed by any refusal.
        assert_eq!(
            std::fs::read(root.join(MARKER_FILE)).unwrap(),
            marker_before
        );
        assert_eq!(
            std::fs::read(root.join(crate::journal::JOURNAL_FILE)).unwrap(),
            journal_before
        );
    }

    #[test]
    fn acceptance_pull_write_digest_review_mark_read() {
        let (data, _drop, cfg) = scenario();
        let root = data.path();
        let g = digest(&cfg, &opts(), None).unwrap();
        let text = g.render_text();
        println!(
            "--- digest ({} characters) ---\n{text}--- end ---",
            text.chars().count()
        );
        assert!(text.chars().count() < DIGEST_TARGET_CHARS, "{text}");
        let conflicts = sec(&g, "conflicts").expect(&text);
        assert!(
            conflicts.lines[0].contains("monthly_fee")
                && conflicts.lines[0].contains("49.90")
                && conflicts.lines[0].contains("44.90")
                && conflicts.lines[0].contains(GYM)
                && conflicts.lines[0].contains("2025-09-20-beispiel-fitness-mitgliedschaft"),
            "{text}"
        );
        let deadlines = sec(&g, "deadlines").expect(&text);
        assert_eq!(deadlines.total, 1, "{text}");
        assert!(
            deadlines.lines[0].contains("2026-12-14 (in 10 days)"),
            "{text}"
        );
        // The caller's deadline list replaces the section in its place,
        // with its scope line; no lines leave the section out.
        let mut h = g.clone();
        let titles = |d: &Digest| {
            d.needs_you
                .iter()
                .map(|s| s.title.clone())
                .collect::<Vec<_>>()
        };
        h.set_deadlines(vec!["a".into(), "b".into()], "scope: all areas: x".into());
        assert_eq!(titles(&h), titles(&g));
        assert_eq!(sec(&h, "deadlines").unwrap().total, 2);
        assert!(
            h.render_text()
                .contains("\ndeadlines scope: all areas: x\n")
        );
        h.set_deadlines(Vec::new(), "scope: y".into());
        assert!(sec(&h, "deadlines").is_none());
        assert_eq!(h.deadlines_scope.as_deref(), Some("scope: y"));
        assert_eq!(g.filed.len(), 3, "{text}");
        let tv = g.filed.iter().find(|f| f.id == TV).unwrap();
        assert_eq!(tv.facts[0], "monthly_cost 12.99 EUR", "{text}");
        assert_eq!(tv.facts[1], "start_date 2026-12-01", "{text}");
        let energy = g.filed.iter().find(|f| f.id == ENERGY).unwrap();
        assert!(
            !energy.facts.iter().any(|f| f.contains("unknown")),
            "{text}"
        );
        assert!(
            text.contains("waiting: 0 files in the inbox, 3 sheets unreviewed"),
            "{text}"
        );
        // The person approved: bulk review takes exactly the clean one.
        let b = crate::review::review_all_clean(&cfg, d(TODAY), &g.read_until).unwrap();
        assert_eq!(
            b.reviewed,
            vec![(TV.to_string(), format!("vertraege/akten/{TV}.md"))]
        );
        let why = |id: &str| {
            b.skipped
                .iter()
                .find(|s| s.id == id)
                .unwrap()
                .reasons
                .join("; ")
        };
        assert!(why(GYM).contains("conflict on monthly_fee"), "{}", why(GYM));
        assert!(
            why(ENERGY).contains("customer_number is unknown"),
            "{}",
            why(ENERGY)
        );
        assert_eq!(b.skipped.len(), 2, "{b:?}");
        let j = crate::journal::read_journal(root).unwrap();
        assert_eq!(
            j.entries
                .iter()
                .filter(|e| e.op == "review_all_clean")
                .count(),
            1
        );
        // Marked read: nothing new is filed; what needs the person stays.
        let marked = mark_read(&cfg, &g.read_until).unwrap();
        assert_eq!(marked.read_until, g.read_until);
        assert_eq!(marked.filed, 3);
        assert!(marked.warnings.is_empty());
        let g2 = digest(&cfg, &opts(), None).unwrap();
        let text2 = g2.render_text();
        println!(
            "--- after mark_read ({} characters) ---\n{text2}--- end ---",
            text2.chars().count()
        );
        assert!(g2.filed.is_empty(), "{text2}");
        assert!(text2.contains("filed: nothing new"), "{text2}");
        assert!(
            sec(&g2, "conflicts").is_some() && sec(&g2, "deadlines").is_some(),
            "{text2}"
        );
        assert!(text2.contains("2 sheets unreviewed"), "{text2}");
        assert!(
            g2.needs_you
                .iter()
                .all(|s| s.title != "unreviewed sheets with warnings"
                    || s.lines.iter().all(|l| !l.starts_with(TV))),
            "{text2}"
        );
        // A date shows the filed ones again.
        let g3 = digest(
            &cfg,
            &DigestOptions {
                since: Since::Date(d("2020-01-01")),
                as_of: d(TODAY),
            },
            None,
        )
        .unwrap();
        assert_eq!(g3.filed.len(), 3);
    }

    #[test]
    fn notes_leftovers_lists_cut_and_size() {
        let (data, _drop, cfg) = scenario();
        let root = data.path();
        // An inbox file the session could not read.
        put(&root.join("eingang/unlesbar.pdf"), b"%PDF smudged");
        crate::journal::note_inbox_file(&cfg, "eingang/unlesbar.pdf", "page 2 is unreadable")
            .unwrap();
        // A leftover of an interrupted pull.
        std::fs::create_dir(root.join("eingang/.europenny-pull-x")).unwrap();
        std::fs::write(root.join("eingang/.europenny-pull-x/odd"), "x").unwrap();
        let g = digest(&cfg, &opts(), None).unwrap();
        let text = g.render_text();
        assert!(
            sec(&g, "originals not read or filed").unwrap().lines[0]
                .contains("eingang/unlesbar.pdf: page 2 is unreadable"),
            "{text}"
        );
        assert!(sec(&g, "leftovers to recover").is_some(), "{text}");
        assert!(text.contains("waiting: 1 file in the inbox"), "{text}");
        // Many items: the lists are cut with "N more" and stay short.
        let mut g = g;
        g.needs_you.push(Section {
            title: "deadlines".into(),
            total: 40,
            lines: (0..10)
                .map(|i| format!("2026-12-{:02} {}", i + 1, "x".repeat(120)))
                .collect(),
        });
        let text = g.render_text();
        assert!(
            text.chars().count() <= DIGEST_TARGET_CHARS,
            "{}",
            text.chars().count()
        );
        assert!(text.contains("more"), "{text}");
        let quiet = Digest {
            needs_you: vec![],
            filed: vec![],
            filed_total: 0,
            ..g
        };
        assert!(quiet.is_quiet());
        assert!(quiet.render_text().contains("needs you: nothing"));
    }

    /// Reviewer findings 3 and 4: the bulk review takes only the sheets of
    /// the last digest and only with their originals unchanged.
    #[test]
    fn bulk_review_takes_the_last_digest_and_checks_originals() {
        let (data, _drop, cfg) = scenario();
        let root = data.path();
        let base = cfg.load_base().unwrap();
        let tv = crate::review::find_sheet(&base, TV).unwrap();
        let original = root.join(&tv.originals[0].file);
        let bytes = std::fs::read(&original).unwrap();
        let g0 = digest(&cfg, &opts(), None).unwrap();
        let review = |until: &str| crate::review::review_all_clean(&cfg, d(TODAY), until).unwrap();
        let why = |b: &crate::review::BulkReview| {
            b.skipped
                .iter()
                .find(|s| s.id == TV)
                .map(|s| s.reasons.join("; "))
                .unwrap_or_default()
        };
        std::fs::write(&original, b"changed after filing").unwrap();
        let b = review(&g0.read_until);
        assert!(b.reviewed.is_empty(), "{b:?}");
        assert!(why(&b).contains("changed after filing"), "{}", why(&b));
        std::fs::remove_file(&original).unwrap();
        let b = review(&g0.read_until);
        assert!(b.reviewed.is_empty(), "{b:?}");
        assert!(why(&b).contains("is missing"), "{}", why(&b));
        std::fs::write(&original, &bytes).unwrap();
        // The digest was read: its sheets are older now and left alone.
        let g = digest(&cfg, &opts(), None).unwrap();
        mark_read(&cfg, &g.read_until).unwrap();
        let b = review(&g.read_until);
        assert!(b.reviewed.is_empty() && b.skipped.is_empty(), "{b:?}");
        assert!(b.older.iter().any(|(id, _)| id == TV), "{b:?}");
        let text = b.render_text();
        assert!(text.contains("review each one by itself"), "{text}");
        assert!(
            text.contains("filed since the digest was last read"),
            "{text}"
        );
        // No flag reviews them in bulk: that list carried no content check.
        assert!(!tv.path.is_empty());
    }

    /// Reviewer finding 7: after a read the run log is read from where that
    /// digest ended; open inbox notes carry over; JSON is cut like the text.
    #[test]
    fn the_log_is_read_from_the_marker_and_json_is_cut() {
        let (data, _drop, cfg) = scenario();
        let root = data.path();
        put(&root.join("eingang/unlesbar.pdf"), b"%PDF smudged");
        crate::journal::note_inbox_file(&cfg, "eingang/unlesbar.pdf", "page 2 is unreadable")
            .unwrap();
        let g = digest(&cfg, &opts(), None).unwrap();
        let end = position(&g.read_until);
        assert!(end > 0);
        mark_read(&cfg, &g.read_until).unwrap();
        // Damage everything before the marker's offset, line by line: a
        // digest since the last read never reads it.
        let p = root.join(crate::journal::JOURNAL_FILE);
        let bytes = std::fs::read(&p).unwrap();
        let mut damaged: Vec<u8> = bytes[..end]
            .iter()
            .map(|b| if *b == b'\n' { b'\n' } else { b'#' })
            .collect();
        damaged.extend_from_slice(&bytes[end..]);
        std::fs::write(&p, damaged).unwrap();
        let g2 = digest(&cfg, &opts(), None).unwrap();
        assert_eq!(g2.journal_unreadable, 0, "{}", g2.render_text());
        assert!(g2.filed.is_empty());
        // The note is still open: the file is still in the inbox.
        assert!(
            sec(&g2, "originals not read or filed").unwrap().lines[0].contains("page 2"),
            "{}",
            g2.render_text()
        );
        // A date reads the whole log, damage included.
        let all = DigestOptions {
            since: Since::Date(d("2020-01-01")),
            as_of: d(TODAY),
        };
        assert!(digest(&cfg, &all, None).unwrap().journal_unreadable > 0);
        // JSON gets the caps of the text.
        let mut big = g2.clone();
        big.needs_you.push(Section {
            title: "deadlines".into(),
            total: 40,
            lines: (0..10)
                .map(|i| format!("{i} {}", "x".repeat(150)))
                .collect(),
        });
        let capped = big.capped();
        let cap = capped.needs_you.last().unwrap().lines.len();
        assert!(cap < 10, "{cap}");
        assert_eq!(capped.needs_you.last().unwrap().total, 40);
        assert_eq!(capped.render_text(), big.render_text());
        assert_eq!(capped.filed_total, big.filed_total);
    }

    /// Every change a session note made to the decision records (recorded,
    /// superseded, proposed) is listed in the next digest, newest first, and
    /// not again once the digest is read.
    #[test]
    fn a_record_whose_log_line_was_lost_is_listed_from_the_records() {
        let (data, _drop, cfg) = scenario();
        let root = data.path();
        let g = digest(&cfg, &opts(), None).unwrap();
        mark_read(&cfg, &g.read_until).unwrap();
        let block = |id: &str, by: &str, recorded: &str| {
            format!(
                "\n## {id}\n- area: \"wohnen\"\n- topic: \"stay\"\n- state: \"current\"\n- text: \"Stays.\"\n- quote: \"Wir bleiben noch ein Jahr hier.\"\n- before: \"Lange ueberlegt.\"\n- session: \"s-x\"\n- stated: \"2026-12-10T09:00:00.000Z\"\n- recorded: \"{recorded}\"\n- by: \"{by}\"\n"
            )
        };
        std::fs::write(
            root.join("_europenny/decisions.md"),
            format!(
                "# Decisions\n{}{}{}",
                block("d-00000000aa", "full", "2999-01-01T00:00:00.000Z")
                    + "- context_since: \"2026-12-01T00:00:00.000Z\"\n",
                block("d-00000000bb", "unattended", "2999-01-01T00:00:00.000Z"),
                block("d-00000000cc", "full", "2000-01-01T00:00:00.000Z"),
            ),
        )
        .unwrap();
        let g2 = digest(&cfg, &opts(), None).unwrap();
        assert_eq!(g2.decisions_total, 1, "{g2:?}");
        assert!(g2.decisions[0].starts_with("recorded d-00000000aa wohnen/stay: \"Wir bleiben noch ein Jahr hier.\" (2026-12-10, session s-x) after the sentence \"Lange ueberlegt.\""), "{g2:?}");
        assert!(g2.decisions[0].contains("its run log line is missing"));
        assert_eq!(g2.unattended_decisions_total, 1);
        // A record without the boundary its context was taken under: the
        // sentences around the quote may be from before it.
        let other = &g2.unattended_decisions[0];
        assert!(!other.contains("Lange ueberlegt"), "{other}");
        // With its run log line, the record is listed once, from the log.
        {
            let lock = crate::journal::JournalLock::acquire(root).unwrap();
            assert!(
                lock.note(
                    &JournalEntry::new("decision", "recorded")
                        .id("d-00000000aa")
                        .detail("recorded d-00000000aa from the log")
                )
                .is_none()
            );
        }
        let g3 = digest(&cfg, &opts(), None).unwrap();
        assert_eq!(g3.decisions, ["recorded d-00000000aa from the log"]);
    }

    /// A run log line of an operation the tool no longer has (the one-time
    /// `session_renumber`) is passed over quietly: no fault, no event, no
    /// decision line, nothing in the text.
    #[test]
    fn a_retired_run_log_line_is_ignored_quietly() {
        let (data, _drop, cfg) = scenario();
        let root = data.path();
        let g = digest(&cfg, &opts(), None).unwrap();
        mark_read(&cfg, &g.read_until).unwrap();
        let before = digest(&cfg, &opts(), None).unwrap();
        {
            let lock = crate::journal::JournalLock::acquire(root).unwrap();
            assert!(
                lock.note(
                    &JournalEntry::new("session_renumber", "renumbered")
                        .id("s-x")
                        .id("d-00000000bb")
                )
                .is_none()
            );
        }
        let after = digest(&cfg, &opts(), None).unwrap();
        assert_eq!(after.journal_unreadable, before.journal_unreadable);
        assert_eq!(after.decisions_total, 0, "{after:?}");
        assert_eq!(after.unattended_decisions_total, 0, "{after:?}");
        assert!(after.events.is_empty(), "{after:?}");
        let text = after.render_text();
        assert!(!text.contains("renumber"), "{text}");
        assert!(!text.contains("s-x"), "{text}");
    }

    #[test]
    fn decision_changes_are_listed_until_read() {
        let (data, _drop, cfg) = scenario();
        let root = data.path();
        let g = digest(&cfg, &opts(), None).unwrap();
        mark_read(&cfg, &g.read_until).unwrap();
        {
            let lock = crate::journal::JournalLock::acquire(root).unwrap();
            for (what, line) in [
                ("recorded", "recorded d-1 wohnen/stay: The person stays."),
                (
                    "superseded",
                    "superseded d-0 wohnen/stay: The person moves. (replaced by d-1)",
                ),
            ] {
                assert!(
                    lock.note(&JournalEntry::new("decision", what).id("d-x").detail(line))
                        .is_none()
                );
            }
            let un = JournalEntry::new("decision", "recorded")
                .id("d-y")
                .id("by:unattended")
                .detail("recorded d-y auto/lease: summary: Keeps the car.");
            assert!(lock.note(&un).is_none());
        }
        let g2 = digest(&cfg, &opts(), None).unwrap();
        assert!(!g2.is_quiet());
        assert_eq!(g2.decisions_total, 2);
        assert!(g2.decisions[0].starts_with("superseded d-0"), "{g2:?}");
        let text = g2.render_text();
        assert!(text.contains("decisions from sessions (2):"), "{text}");
        assert!(text.contains("  - recorded d-1 wohnen/stay"), "{text}");
        assert_eq!(g2.unattended_decisions_total, 1);
        assert!(
            text.contains("decisions written by an unattended run, not yet seen by the person (1):\n  - recorded d-y"),
            "{text}"
        );
        mark_read(&cfg, &g2.read_until).unwrap();
        let g3 = digest(&cfg, &opts(), None).unwrap();
        assert!(g3.decisions.is_empty() && g3.decisions_total == 0);
        assert!(g3.unattended_decisions.is_empty());
        assert!(!g3.render_text().contains("decisions from sessions"));
    }

    #[test]
    fn events_are_listed_twenty_at_a_time_and_carried() {
        let ev = |section: &str, i: usize| Event {
            section: section.into(),
            id: format!("p-{i:02}"),
            line: format!("line {i}"),
        };
        // Pure: the carried ones first, the cap per section.
        let fresh: Vec<Event> = (0..25)
            .map(|i| ev("new", i))
            .chain([ev("changed", 0)])
            .collect();
        let (shown, rest) = split_events(&[ev("new", 99)], fresh);
        assert_eq!(
            shown.iter().filter(|e| e.section == "new").count(),
            EVENT_LIST_CAP
        );
        assert_eq!(shown[0].id, "p-99");
        assert_eq!(rest.len(), 6);
        assert!(shown.iter().any(|e| e.section == "changed"));
        // From the run log: the sections by op and outcome.
        let entries = [
            JournalEntry::new("project_set", "created")
                .id("a")
                .detail("A"),
            JournalEntry::new("project_set", "changed").id("b"),
            JournalEntry::new("session_rewritten", "ok").id("s"),
        ];
        let got: Vec<(String, String)> = events_of(&entries, |_| true)
            .into_iter()
            .map(|e| (e.section, e.line))
            .collect();
        assert_eq!(
            got,
            [
                ("new".to_string(), "A".to_string()),
                ("changed".into(), "b".into()),
                ("rewritten".into(), "s".into())
            ]
        );
        // Through the marker: what a digest did not show stays unseen.
        let (data, _drop, cfg) = scenario();
        let root = data.path();
        assert!(digest_unseen(root, "new").is_none(), "no digest read yet");
        {
            let lock = crate::journal::JournalLock::acquire(root).unwrap();
            for i in 0..22 {
                let e = JournalEntry::new("project_set", "created")
                    .id(format!("p-{i:02}"))
                    .detail(format!("Project {i}"));
                assert!(lock.note(&e).is_none());
            }
        }
        let g = digest(&cfg, &opts(), None).unwrap();
        assert_eq!(g.events.len(), EVENT_LIST_CAP);
        assert_eq!(g.event_totals.get("new"), Some(&22));
        let text = g.render_text();
        assert!(
            text.contains("new projects (22):") && text.contains("  ... 2 more"),
            "{text}"
        );
        mark_read(&cfg, &g.read_until).unwrap();
        assert_eq!(digest_unseen(root, "new").unwrap(), ["p-20", "p-21"]);
        let g2 = digest(&cfg, &opts(), None).unwrap();
        assert!(
            g2.render_text()
                .contains("new projects (2):\n  - Project 20\n  - Project 21")
        );
        mark_read(&cfg, &g2.read_until).unwrap();
        assert!(digest_unseen(root, "new").unwrap().is_empty());
    }
}

/// Reviewer probe: a sheet changed after the digest showed it (12.99 to
/// 92.99 on disk) was marked reviewed by the bulk review. Now no listed
/// sheet is reviewed and the changed one is named; and a sheet the digest
/// did not list (its list cut) is never reviewed.
#[cfg(test)]
#[test]
fn bulk_review_approves_only_what_the_digest_showed() {
    use crate::digest::tests::{ENERGY, GYM, TODAY, TV, d, scenario};
    let (data, _drop, cfg) = scenario();
    let seen = digest(
        &cfg,
        &DigestOptions {
            since: Since::Last,
            as_of: d(TODAY),
        },
        None,
    )
    .unwrap();
    assert_eq!(seen.read_until.split('-').count(), 5, "{}", seen.read_until);
    assert!(seen.render_text().contains("12.99"));
    let tv = data.path().join(format!("vertraege/akten/{TV}.md"));
    let text = std::fs::read_to_string(&tv).unwrap();
    std::fs::write(&tv, text.replace("12.99", "92.99")).unwrap();
    let b = crate::review::review_all_clean(&cfg, d(TODAY), &seen.read_until).unwrap();
    assert!(b.reviewed.is_empty(), "{b:?}");
    assert_eq!(b.changed.len(), 1, "{b:?}");
    assert_eq!(b.changed[0].0, TV);
    assert!(
        b.render_text()
            .contains("changed since the digest showed them")
    );
    assert!(
        std::fs::read_to_string(&tv)
            .unwrap()
            .contains("reviewed: false")
    );

    // Back as shown: the listed sheets are reviewed again.
    std::fs::write(&tv, &text).unwrap();
    let b = crate::review::review_all_clean(&cfg, d(TODAY), &seen.read_until).unwrap();
    assert!(b.changed.is_empty(), "{b:?}");
    assert!(b.reviewed.iter().any(|(id, _)| id == TV), "{b:?}");

    // A cut-off without the list part is refused for a bulk review, and
    // one that claims a sheet the digest did not list leaves it alone.
    let parts: Vec<&str> = seen.read_until.split('-').collect();
    let two = format!("{}-{}", parts[0], parts[1]);
    let e = crate::review::review_all_clean(&cfg, d(TODAY), &two)
        .unwrap_err()
        .to_string();
    assert!(e.contains("which sheets the digest listed"), "{e}");
    assert!(mark_read(&cfg, &two).is_ok());
    let _ = (ENERGY, GYM);
}

/// The list of a digest is cut: only the sheets it shows count as listed.
#[cfg(test)]
#[test]
fn a_cut_list_binds_only_its_shown_sheets() {
    use crate::digest::tests::{TODAY, d, scenario};
    let (_data, _drop, cfg) = scenario();
    let full = digest(
        &cfg,
        &DigestOptions {
            since: Since::Last,
            as_of: d(TODAY),
        },
        None,
    )
    .unwrap();
    assert!(full.covers_filed >= 2, "{}", full.covers_filed);
    // At cap 0 the list shows one line: one sheet listed.
    let one = full.cutoff_for(0);
    let parts: Vec<&str> = one.split('-').collect();
    assert_eq!(parts[3], "1", "{one}");
    assert!(full.render_with(0).contains("the first 1 listed"));
    let b = crate::review::review_all_clean(&cfg, d(TODAY), &one).unwrap();
    assert_eq!(b.unlisted.len(), full.covers_filed - 1, "{b:?}");
    assert!(b.reviewed.len() <= 1, "{b:?}");
    assert!(b.render_text().contains("not listed in the digest"));
}
