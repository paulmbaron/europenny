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
use kontor_facts::{FactBase, FindingKind, KeyKind, Severity, Sheet, Status, one_line};
use serde::{Deserialize, Serialize};

use crate::config::IntakeConfig;
use crate::error::{IntakeError, io_err};
use crate::journal::{JournalEntry, now_stamp, read_journal};
use crate::lock::WriteLock;

/// The marker of the last digest read, relative to the data folder.
pub const MARKER_FILE: &str = "_kontor/digest-read.json";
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
    pub inbox_files: usize,
    pub unreviewed: usize,
    /// The newest run log entry this digest covers; [`mark_read`] records it.
    pub read_until: Option<String>,
    /// Run log lines that could not be read (a torn last line).
    pub journal_unreadable: usize,
}

impl Digest {
    /// True when nothing needs the person and nothing new was filed.
    pub fn is_quiet(&self) -> bool {
        self.needs_you.is_empty() && self.filed.is_empty()
    }

    /// The text, cut so it stays below [`DIGEST_TARGET_CHARS`] where the
    /// lists allow: fewer lines per list, each with "N more".
    pub fn render_text(&self) -> String {
        let mut text = String::new();
        for cap in [5, 3, 2, 1, 0] {
            text = self.render_with(cap);
            if text.chars().count() <= DIGEST_TARGET_CHARS {
                break;
            }
        }
        text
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
        if self.filed.is_empty() {
            s.push_str("\nfiled: nothing new\n");
        } else {
            let _ = writeln!(s, "\nfiled ({}):", self.filed.len());
            let n = (cap * 2).max(1);
            for f in self.filed.iter().take(n) {
                let _ = writeln!(s, "  - {}", f.render());
            }
            if self.filed.len() > n {
                let _ = writeln!(s, "  ... {} more", self.filed.len() - n);
            }
        }
        let _ = writeln!(
            s,
            "\nwaiting: {} in the inbox, {} unreviewed",
            plural(self.inbox_files, "file", "files"),
            plural(self.unreviewed, "sheet", "sheets")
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
}

fn marker(data_dir: &Path) -> Option<Marker> {
    let text = std::fs::read_to_string(data_dir.join(MARKER_FILE)).ok()?;
    serde_json::from_str(&text).ok()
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
    bank: &[kontor_bank::Finding],
) -> Result<Digest, IntakeError> {
    let root = cfg.require_data()?;
    let base = cfg.load_base()?;
    let report = base.check();
    let journal = read_journal(root)?;
    let sheet_of = |id: &str| base.sheets().iter().find(|s| s.id == id);

    // Conflicts: key, both values, both sheets.
    let conflicts: Vec<String> = report
        .findings
        .iter()
        .filter(|f| f.kind == FindingKind::Conflict)
        .map(|f| match (&f.a, &f.b) {
            (Some(a), Some(b)) => {
                let side = |s: &kontor_facts::Side| {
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
    let mut noted: HashSet<String> = HashSet::new();
    for e in journal
        .entries
        .iter()
        .rev()
        .filter(|e| e.op == "inbox_note")
    {
        let Some(p) = e.paths.first() else { continue };
        let abs = p.split('/').fold(root.to_path_buf(), |a, s| a.join(s));
        if abs.is_file() && noted.insert(p.clone()) {
            unread.push(one_line(&format!(
                "{p}: {}",
                e.detail.as_deref().unwrap_or("noted")
            )));
        }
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
            f.severity >= kontor_bank::Severity::Warning && f.acknowledged.is_none() && !f.historic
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
        Since::Last => match marker(root) {
            Some(m) => (
                format!(
                    "since last read {}",
                    m.read_until.get(..16).unwrap_or(&m.read_until)
                ),
                m.read_until,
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
    Ok(Digest {
        as_of: opts.as_of,
        since: since_label,
        needs_you,
        filed,
        inbox_files,
        unreviewed: base
            .sheets()
            .iter()
            .filter(|s| !s.reviewed.is_reviewed())
            .count(),
        read_until: journal.entries.iter().map(|e| e.time.clone()).max(),
        journal_unreadable: journal.unreadable,
    })
}

/// Advance the marker to `read_until` (the digest's
/// [`Digest::read_until`]; now when the log was empty): the next digest
/// with [`Since::Last`] lists only what was filed after it.
pub fn mark_read(cfg: &IntakeConfig, read_until: Option<&str>) -> Result<String, IntakeError> {
    let root = cfg.require_data()?;
    let lock = WriteLock::acquire(root, None).map_err(IntakeError::from_lock)?;
    let until = read_until.map_or_else(now_stamp, str::to_string);
    let m = Marker {
        read_until: until.clone(),
        marked_at: now_stamp(),
    };
    let path = root.join(MARKER_FILE);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(io_err(dir))?;
    }
    let text = serde_json::to_string_pretty(&m)
        .map_err(|e| IntakeError::Refused(vec![format!("the marker could not be made: {e}")]))?;
    let tmp = path.with_file_name(".digest-read.json.kontor-tmp");
    std::fs::write(&tmp, text).map_err(io_err(&tmp))?;
    std::fs::rename(&tmp, &path).map_err(io_err(&path))?;
    crate::journal::note(
        &lock,
        root,
        &JournalEntry::new("digest_mark_read", "ok").detail(format!("read until {until}")),
    );
    Ok(until)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::pull::tests::{configure, fast, put};
    use crate::testutil::{copy_tree, fixtures};
    use crate::write::{WriteRequest, write_sheet};

    pub(crate) const TODAY: &str = "2026-12-04";
    pub(crate) const ENERGY: &str = "2026-11-25-beispiel-energie-rechnung";
    pub(crate) const TV: &str = "2026-11-26-beispiel-tv-bestaetigung";
    pub(crate) const GYM: &str = "2026-11-28-beispiel-fitness-beitrag";

    pub(crate) fn d(s: &str) -> NaiveDate {
        kontor_facts::parse_iso_date(s).unwrap()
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
        configure(root, &[drop.path()]);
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
        let cfg = IntakeConfig::new(root);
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
        let b = crate::review::review_all_clean(&cfg, d(TODAY)).unwrap();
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
        mark_read(&cfg, g.read_until.as_deref()).unwrap();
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
        std::fs::create_dir(root.join("eingang/.kontor-pull-x")).unwrap();
        std::fs::write(root.join("eingang/.kontor-pull-x/odd"), "x").unwrap();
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
            ..g
        };
        assert!(quiet.is_quiet());
        assert!(quiet.render_text().contains("needs you: nothing"));
    }
}
