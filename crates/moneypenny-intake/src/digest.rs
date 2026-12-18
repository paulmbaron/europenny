//! The digest: one short page of what needs the person, what was filed
//! since they last read it, and what is waiting.
//!
//! "Needs you" is the current state (open conflicts, unreviewed sheets with
//! warnings, originals that could not be read or filed, leftovers of an
//! interrupted write or pull, deadlines overdue or due within 14 days, bank
//! findings at warning or alert); it shows until it is settled. "Filed" comes
//! from the run log: the sheets written since the marker, which only
//! [`mark_read`] advances.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;

use chrono::NaiveDate;
use moneypenny_facts::{FactBase, FindingKind, KeyKind, Severity, Sheet, Status, one_line};
use serde::{Deserialize, Serialize};

use crate::config::IntakeConfig;
use crate::error::{IntakeError, io_err};
use crate::journal::{
    JournalEntry, check_cutoff, cutoff_at, now_stamp, read_journal_between, read_journal_since,
};
use crate::lock::WriteLock;

/// The marker of the last digest read, relative to the data folder.
pub const MARKER_FILE: &str = "_moneypenny/digest-read.json";
/// The digest aims to stay below this many characters.
pub const DIGEST_TARGET_CHARS: usize = 2_500;
/// Deadlines due within this many days need the person.
const DEADLINE_DAYS: i64 = 14;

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
    pub inbox_files: usize,
    pub unreviewed: usize,
    /// The cut-off of this digest: where it read the run log to, with a
    /// check (`18342-3fa9c2d1`). [`mark_read`] and the bulk review take it
    /// back and act only on what lies at or before it.
    pub read_until: String,
    /// Sheets filed since the digest was last read, up to the cut-off: what
    /// a bulk review with this cut-off considers.
    pub covers_filed: usize,
    /// The newest run log entry this digest covers.
    pub newest_entry: Option<String>,
    /// Run log lines that could not be read (a torn last line).
    pub journal_unreadable: usize,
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
    /// True when nothing needs the person and nothing new was filed.
    pub fn is_quiet(&self) -> bool {
        self.needs_you.is_empty() && self.filed.is_empty()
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

    /// The digest with its lists cut as in the text, for JSON: each section
    /// keeps its `total`, `filed_total` counts every filed sheet.
    pub fn capped(&self) -> Digest {
        let cap = self.cap();
        let mut d = self.clone();
        for s in &mut d.needs_you {
            s.lines.truncate(cap);
        }
        d.filed.truncate((cap * 2).max(1));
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
        let _ = writeln!(
            s,
            "\nwaiting: {} in the inbox, {} unreviewed",
            plural(self.inbox_files, "file", "files"),
            plural(self.unreviewed, "sheet", "sheets")
        );
        let _ = writeln!(
            s,
            "read_until: {} ({} filed since the last read; give it as until to mark this digest read or review its clean sheets)",
            self.read_until,
            plural(self.covers_filed, "sheet", "sheets")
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
}

fn marker(data_dir: &Path) -> Option<Marker> {
    let text = std::fs::read_to_string(data_dir.join(MARKER_FILE)).ok()?;
    serde_json::from_str(&text).ok()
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
}

fn refused(reason: String) -> IntakeError {
    IntakeError::Refused(vec![reason])
}

/// Check the cut-off `until` (a digest's `read_until`) and list what it
/// covers. Refused when it is malformed, not of this run log, beyond its
/// end or older than the digest last marked read.
pub(crate) fn covered_by(data_dir: &Path, until: &str) -> Result<Covered, IntakeError> {
    let m = marker(data_dir);
    let (from, end) =
        check_cutoff(data_dir, until, m.as_ref().map_or(0, |m| m.offset)).map_err(refused)?;
    let j = read_journal_between(data_dir, from, end)?;
    let recent = filed_ids(&j.entries, m.as_ref().map(|m| m.read_until.as_str()));
    let (after, _) = read_journal_since(data_dir, end)?;
    let later = filed_ids(&after.entries, None);
    let label = match &m {
        Some(m) => format!(
            "filed since the digest was last read ({}) up to {}",
            m.read_until.get(..16).unwrap_or(&m.read_until),
            until.trim()
        ),
        None => format!(
            "filed by moneypenny up to {} (no digest read yet)",
            until.trim()
        ),
    };
    Ok(Covered {
        recent,
        later,
        label,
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

/// Make the digest. `bank` are the bank findings as of `as_of` (empty when
/// there is no store); those at warning or alert that are neither
/// acknowledged nor historic need the person.
pub fn digest(
    cfg: &IntakeConfig,
    opts: &DigestOptions,
    bank: &[moneypenny_bank::Finding],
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
                let side = |s: &moneypenny_facts::Side| {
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

    // Deadlines overdue or due within 14 days, on sheets still in force.
    let deadlines: Vec<String> = base
        .deadlines(opts.as_of, DEADLINE_DAYS)
        .iter()
        .filter(|d| {
            !matches!(
                d.entry.sheet_status,
                Some(Status::Superseded | Status::Closed)
            )
        })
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

    let bank_lines: Vec<String> = bank
        .iter()
        .filter(|f| {
            f.severity >= moneypenny_bank::Severity::Warning
                && f.acknowledged.is_none()
                && !f.historic
        })
        .map(|f| {
            one_line(&format!(
                "{} {}: {}",
                f.severity.as_str(),
                f.id.get(..8).unwrap_or(&f.id),
                f.message
            ))
        })
        .collect();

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
    Ok(Digest {
        as_of: opts.as_of,
        since: since_label,
        needs_you,
        filed_total: filed.len(),
        filed,
        inbox_files,
        unreviewed: base
            .sheets()
            .iter()
            .filter(|s| !s.reviewed.is_reviewed())
            .count(),
        read_until: cutoff_at(root, journal_end)?,
        covers_filed,
        newest_entry,
        journal_unreadable: journal.unreadable,
    })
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
    let (from, end) =
        check_cutoff(root, until, old.as_ref().map_or(0, |m| m.offset)).map_err(refused)?;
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
    };
    let path = root.join(MARKER_FILE);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(io_err(dir))?;
    }
    let text = serde_json::to_string_pretty(&m)
        .map_err(|e| IntakeError::Refused(vec![format!("the marker could not be made: {e}")]))?;
    let tmp = path.with_file_name(".digest-read.json.moneypenny-tmp");
    std::fs::write(&tmp, text).map_err(io_err(&tmp))?;
    std::fs::rename(&tmp, &path).map_err(io_err(&path))?;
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
    use crate::testutil::{copy_tree, fixtures};
    use crate::write::{WriteRequest, write_sheet};

    pub(crate) const TODAY: &str = "2026-12-04";
    pub(crate) const ENERGY: &str = "2026-11-25-beispiel-energie-rechnung";
    pub(crate) const TV: &str = "2026-11-26-beispiel-tv-bestaetigung";
    pub(crate) const GYM: &str = "2026-11-28-beispiel-fitness-beitrag";

    pub(crate) fn d(s: &str) -> NaiveDate {
        moneypenny_facts::parse_iso_date(s).unwrap()
    }

    /// A bill with a deadline in 10 days and an `unknown` customer number.
    pub(crate) fn energy_draft() -> String {
        format!(
            "---\nid: {ENERGY}\ntitle: Electricity bill November\nvault: vertraege\ntype: invoice\nsubject: strom-beispiel-energie\nsubject_type: utility\ncounterparty: Beispiel Energie AG\ndoc_date: 2026-11-25\nreceived: 2026-11-27\nstatus: open\nreviewed: false\ngenerated_by: synthetic draft\nfacts:\n  - {{key: amount_due, value: 86.40, unit: EUR, level: document}}\n  - {{key: due_date, value: 2026-12-14, level: document}}\n  - {{key: customer_number, value: unknown, level: document}}\ndeadlines:\n  - {{date: 2026-12-14, what: \"Pay the electricity bill\", action: \"Transfer 86.40 EUR\"}}\n---\nSynthetic draft.\n"
        )
    }

    /// A clean confirmation.
    pub(crate) fn tv_draft() -> String {
        format!(
            "---\nid: {TV}\ntitle: Streaming subscription confirmation\nvault: vertraege\ntype: confirmation\nsubject: streaming-beispiel-tv\nsubject_type: subscription\ncounterparty: Beispiel TV GmbH\ndoc_date: 2026-11-26\nreceived: 2026-11-27\nstatus: open\nreviewed: false\ngenerated_by: synthetic draft\nfacts:\n  - {{key: monthly_cost, value: 12.99, unit: EUR, level: document}}\n  - {{key: start_date, value: 2026-12-01, level: document}}\n  - {{key: notice_period, value: 1, unit: months, level: document}}\n---\nSynthetic draft.\n"
        )
    }

    /// The acceptance scenario up to the three writes: a data folder with
    /// the contracts vault, three files pulled from a drop folder, three
    /// sheets written (one conflicting, one with a deadline in 10 days,
    /// one clean).
    pub(crate) fn scenario() -> (tempfile::TempDir, tempfile::TempDir, IntakeConfig) {
        let data = tempfile::tempdir().unwrap();
        let root = data.path();
        copy_tree(
            &fixtures().join("data").join("vertraege"),
            &root.join("vertraege"),
        );
        std::fs::create_dir_all(root.join("eingang")).unwrap();
        let drop = tempfile::tempdir().unwrap();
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
        let seen = digest(&cfg, &opts(), &[]).unwrap();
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
        let newer = digest(&cfg, &opts(), &[]).unwrap();
        assert_eq!(newer.covers_filed, 4);
        assert!(position(&newer.read_until) > position(&seen.read_until));
        // The bulk review with the first digest's cut-off: TV is reviewed,
        // the late clean sheet is left alone as filed after it.
        let b = crate::review::review_all_clean(&cfg, d(TODAY), &seen.read_until, false).unwrap();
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
        // Even with older sheets included the late one stays.
        let b = crate::review::review_all_clean(&cfg, d(TODAY), &seen.read_until, true).unwrap();
        assert!(b.reviewed.is_empty(), "{b:?}");
        assert_eq!(b.later.len(), 1, "{b:?}");
        // Marked read up to the first digest: the late sheet is still new.
        let marked = mark_read(&cfg, &seen.read_until).unwrap();
        assert_eq!(marked.filed, 3);
        let next = digest(&cfg, &opts(), &[]).unwrap();
        let ids: Vec<&str> = next.filed.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(ids, [LATE], "{}", next.render_text());
        assert_eq!(next.covers_filed, 1);
        // The newer digest is still good; the first is older than the mark
        // once the newer one is marked read.
        let b = crate::review::review_all_clean(&cfg, d(TODAY), &newer.read_until, false).unwrap();
        assert_eq!(b.reviewed.len(), 1, "{b:?}");
        assert_eq!(b.reviewed[0].0, LATE);
        assert_eq!(mark_read(&cfg, &newer.read_until).unwrap().filed, 1);
        let marker_before = std::fs::read(root.join(MARKER_FILE)).unwrap();
        let journal_before = std::fs::read(root.join(crate::journal::JOURNAL_FILE)).unwrap();
        let older = crate::review::review_all_clean(&cfg, d(TODAY), &seen.read_until, false)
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
            let e = crate::review::review_all_clean(&cfg, d(TODAY), cut, true)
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
        let g = digest(&cfg, &opts(), &[]).unwrap();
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
        let b = crate::review::review_all_clean(&cfg, d(TODAY), &g.read_until, false).unwrap();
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
        let g2 = digest(&cfg, &opts(), &[]).unwrap();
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
            &[],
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
        std::fs::create_dir(root.join("eingang/.moneypenny-pull-x")).unwrap();
        std::fs::write(root.join("eingang/.moneypenny-pull-x/odd"), "x").unwrap();
        let g = digest(&cfg, &opts(), &[]).unwrap();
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
        let g0 = digest(&cfg, &opts(), &[]).unwrap();
        let review = |until: &str, older: bool| {
            crate::review::review_all_clean(&cfg, d(TODAY), until, older).unwrap()
        };
        let why = |b: &crate::review::BulkReview| {
            b.skipped
                .iter()
                .find(|s| s.id == TV)
                .map(|s| s.reasons.join("; "))
                .unwrap_or_default()
        };
        std::fs::write(&original, b"changed after filing").unwrap();
        let b = review(&g0.read_until, false);
        assert!(b.reviewed.is_empty(), "{b:?}");
        assert!(why(&b).contains("changed after filing"), "{}", why(&b));
        std::fs::remove_file(&original).unwrap();
        let b = review(&g0.read_until, false);
        assert!(b.reviewed.is_empty(), "{b:?}");
        assert!(why(&b).contains("is missing"), "{}", why(&b));
        std::fs::write(&original, &bytes).unwrap();
        // The digest was read: its sheets are older now and left alone.
        let g = digest(&cfg, &opts(), &[]).unwrap();
        mark_read(&cfg, &g.read_until).unwrap();
        let b = review(&g.read_until, false);
        assert!(b.reviewed.is_empty() && b.skipped.is_empty(), "{b:?}");
        assert!(b.older.iter().any(|(id, _)| id == TV), "{b:?}");
        let text = b.render_text();
        assert!(text.contains("--include-older"), "{text}");
        assert!(
            text.contains("filed since the digest was last read"),
            "{text}"
        );
        // Wider on request (command line only).
        let b = review(&g.read_until, true);
        assert_eq!(b.reviewed, vec![(TV.to_string(), tv.path.clone())]);
        assert!(b.older.is_empty());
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
        let g = digest(&cfg, &opts(), &[]).unwrap();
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
        let g2 = digest(&cfg, &opts(), &[]).unwrap();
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
        assert!(digest(&cfg, &all, &[]).unwrap().journal_unreadable > 0);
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
}
