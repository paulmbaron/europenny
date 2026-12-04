//! The loaded data folder: discovery, check, subjects, cards and deadlines.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use chrono::{Duration, NaiveDate};
use serde::Serialize;

use crate::check::{Supersession, group_by_key, subject_findings, winner};
use crate::model::{Config, Level, Sheet, SheetType, Status, Value};
use crate::parse::{Location, parse_sheet};
use crate::report::{Finding, FindingKind, Report, Severity, UnreviewedSheet};

#[derive(Debug, thiserror::Error)]
pub enum FactsError {
    #[error("cannot read {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("data folder not found: {0}")]
    NotFound(PathBuf),
    #[error("unknown subject `{0}`")]
    UnknownSubject(String),
}

fn io_err(path: &Path) -> impl FnOnce(std::io::Error) -> FactsError {
    let path = path.to_path_buf();
    move |source| FactsError::Io { path, source }
}

/// A winning fact on a subject card.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CardFact {
    pub key: String,
    #[serde(flatten)]
    pub value: Value,
    pub unit: Option<String>,
    pub level: Level,
    pub sheet: String,
    pub doc_date: NaiveDate,
}

/// An open deadline with its origin.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DeadlineEntry {
    pub date: NaiveDate,
    pub what: String,
    pub action: Option<String>,
    pub sheet: String,
    pub subject: String,
}

/// A deadline relative to an `as_of` date.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DueDeadline {
    #[serde(flatten)]
    pub entry: DeadlineEntry,
    pub overdue: bool,
    /// Days from `as_of` to the due date; negative when overdue.
    pub days_until: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SheetRef {
    pub id: String,
    pub title: String,
    #[serde(rename = "type")]
    pub doc_type: SheetType,
    pub doc_date: NaiveDate,
    pub status: Status,
    pub reviewed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SubjectSummary {
    pub subject: String,
    pub counterparties: Vec<String>,
    pub sheets: usize,
    pub open_deadlines: usize,
    pub unresolved_conflicts: usize,
}

/// What an advising session reads: winning facts, open deadlines, sheets, unresolved conflicts.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SubjectCard {
    pub subject: String,
    pub counterparties: Vec<String>,
    pub facts: Vec<CardFact>,
    /// All open (not done) deadlines of the subject, oldest first.
    pub open_deadlines: Vec<DeadlineEntry>,
    pub sheets: Vec<SheetRef>,
    pub conflicts: Vec<Finding>,
}

impl SubjectCard {
    pub fn render_text(&self) -> String {
        let mut s = String::new();
        let _ = writeln!(s, "{} ({})", self.subject, self.counterparties.join(", "));
        let _ = writeln!(s, "facts:");
        for f in &self.facts {
            let unit = f
                .unit
                .as_deref()
                .map(|u| format!(" {u}"))
                .unwrap_or_default();
            let _ = writeln!(
                s,
                "  {} = {}{} [{}; {}; {}]",
                f.key, f.value, unit, f.level, f.sheet, f.doc_date
            );
        }
        if !self.open_deadlines.is_empty() {
            let _ = writeln!(s, "open deadlines:");
            for d in &self.open_deadlines {
                let _ = writeln!(s, "  {}", d.render_line(false));
            }
        }
        if !self.conflicts.is_empty() {
            let _ = writeln!(s, "unresolved conflicts:");
            for c in &self.conflicts {
                let _ = writeln!(s, "  {}", c.render());
            }
        }
        let _ = writeln!(s, "sheets:");
        for r in &self.sheets {
            let rev = if r.reviewed { "" } else { " (unreviewed)" };
            let _ = writeln!(s, "  {} - {}{}", r.id, r.title, rev);
        }
        s
    }
}

impl DeadlineEntry {
    /// One line of plain text without timing.
    pub fn render_line(&self, with_subject: bool) -> String {
        self.line(None, with_subject)
    }

    fn line(&self, when: Option<String>, with_subject: bool) -> String {
        let when = when.map(|w| format!(" ({w})")).unwrap_or_default();
        let subj = if with_subject {
            format!("[{}] ", self.subject)
        } else {
            String::new()
        };
        let action = self
            .action
            .as_deref()
            .map(|a| format!(" - {a}"))
            .unwrap_or_default();
        format!(
            "{}{when} {subj}{}{action} ({})",
            self.date, self.what, self.sheet
        )
    }
}

impl DueDeadline {
    /// One line of plain text, with the subject in brackets and the timing.
    pub fn render_line(&self) -> String {
        let when = if self.overdue {
            format!("OVERDUE by {} days", -self.days_until)
        } else if self.days_until == 0 {
            "due today".to_string()
        } else {
            format!("in {} days", self.days_until)
        };
        self.entry.line(Some(when), true)
    }
}

/// All parsed sheets of a data folder plus the problems found while loading.
#[derive(Debug, Clone)]
pub struct FactBase {
    sheets: Vec<Sheet>,
    load_issues: Vec<Finding>,
}

impl FactBase {
    /// Walk `<data>/<vault>/<sheets_dir>/*.md`. Folders starting with `_` or `.` and
    /// files that are not `.md` (or start with `_` or `.`) are ignored.
    pub fn load(data_dir: &Path, cfg: &Config) -> Result<Self, FactsError> {
        if !data_dir.is_dir() {
            return Err(FactsError::NotFound(data_dir.to_path_buf()));
        }
        let mut sheets = Vec::new();
        let mut issues = Vec::new();
        for vault_dir in sorted_entries(data_dir)? {
            let vault = file_name(&vault_dir);
            if !vault_dir.is_dir() || vault.starts_with('_') || vault.starts_with('.') {
                continue;
            }
            let sheets_path = vault_dir.join(&cfg.sheets_dir);
            if !sheets_path.is_dir() {
                continue;
            }
            for file in sorted_entries(&sheets_path)? {
                let name = file_name(&file);
                if !file.is_file() || name.starts_with('_') || name.starts_with('.') {
                    continue;
                }
                let Some(stem) = name.strip_suffix(".md") else {
                    continue;
                };
                let rel = format!("{vault}/{}/{name}", cfg.sheets_dir);
                let loc = Location {
                    vault: &vault,
                    file_stem: stem,
                    rel_path: &rel,
                };
                match std::fs::read_to_string(&file) {
                    Ok(text) => {
                        let parsed = parse_sheet(&text, &loc, cfg);
                        issues.extend(parsed.issues);
                        sheets.extend(parsed.sheet);
                    }
                    Err(e) => issues.push(Finding::structure(
                        &rel,
                        None,
                        None,
                        format!("cannot read file: {e}"),
                    )),
                }
            }
        }
        Ok(FactBase {
            sheets,
            load_issues: issues,
        })
    }

    /// Build from already parsed sheets (tests and callers with their own source).
    pub fn from_sheets(sheets: Vec<Sheet>, load_issues: Vec<Finding>) -> Self {
        FactBase {
            sheets,
            load_issues,
        }
    }

    pub fn sheets(&self) -> &[Sheet] {
        &self.sheets
    }

    fn subject_sheets(&self, subject: &str) -> Vec<&Sheet> {
        self.sheets
            .iter()
            .filter(|s| s.subject == subject)
            .collect()
    }

    fn subject_keys(&self) -> BTreeSet<&str> {
        self.sheets.iter().map(|s| s.subject.as_str()).collect()
    }

    /// Run all integrity rules. Findings are sorted for stable output.
    pub fn check(&self) -> Report {
        let mut findings = self.load_issues.clone();
        // Cross-sheet structure: duplicate ids, supersedes targets.
        let mut ids: HashSet<&str> = HashSet::new();
        for s in &self.sheets {
            if !ids.insert(s.id.as_str()) {
                findings.push(Finding::structure(
                    &s.path,
                    Some(&s.subject),
                    None,
                    format!("duplicate sheet id `{}`", s.id),
                ));
            }
        }
        for s in &self.sheets {
            for target in &s.supersedes {
                let msg = if *target == s.id {
                    Some("sheet supersedes itself".to_string())
                } else if !ids.contains(target.as_str()) {
                    Some(format!("supersedes `{target}`, which does not exist"))
                } else {
                    None
                };
                if let Some(m) = msg {
                    findings.push(Finding::structure(&s.path, Some(&s.subject), None, m));
                }
            }
        }
        let sup = Supersession::new(&self.sheets);
        for subject in self.subject_keys() {
            findings.extend(subject_findings(
                subject,
                &self.subject_sheets(subject),
                &sup,
            ));
        }
        findings.sort_by(|a, b| {
            (
                a.severity == Severity::Warning,
                &a.subject,
                &a.key,
                &a.sheet,
            )
                .cmp(&(
                    b.severity == Severity::Warning,
                    &b.subject,
                    &b.key,
                    &b.sheet,
                ))
        });
        let mut unreviewed: Vec<UnreviewedSheet> = self
            .sheets
            .iter()
            .filter(|s| !s.reviewed.is_reviewed())
            .map(|s| UnreviewedSheet {
                id: s.id.clone(),
                subject: s.subject.clone(),
                doc_date: s.doc_date,
            })
            .collect();
        unreviewed.sort_by(|a, b| a.id.cmp(&b.id));
        Report {
            sheets_checked: self.sheets.len(),
            findings,
            unreviewed,
        }
    }

    /// All subjects with counts, sorted by key.
    pub fn subjects(&self) -> Vec<SubjectSummary> {
        let sup = Supersession::new(&self.sheets);
        self.subject_keys()
            .into_iter()
            .map(|subject| {
                let sheets = self.subject_sheets(subject);
                let conflicts = subject_findings(subject, &sheets, &sup)
                    .iter()
                    .filter(|f| f.kind == FindingKind::Conflict)
                    .count();
                SubjectSummary {
                    subject: subject.to_string(),
                    counterparties: counterparties(&sheets),
                    sheets: sheets.len(),
                    open_deadlines: sheets
                        .iter()
                        .flat_map(|s| &s.deadlines)
                        .filter(|d| !d.done)
                        .count(),
                    unresolved_conflicts: conflicts,
                }
            })
            .collect()
    }

    /// The subject card: winning fact per key, open deadlines, sheets, unresolved conflicts.
    pub fn card(&self, subject: &str) -> Result<SubjectCard, FactsError> {
        let sheets = self.subject_sheets(subject);
        if sheets.is_empty() {
            return Err(FactsError::UnknownSubject(subject.to_string()));
        }
        let sup = Supersession::new(&self.sheets);
        let facts = group_by_key(&sheets)
            .into_iter()
            .filter_map(|(key, cands)| {
                let (sheet, fact) = winner(&cands, &sup)?;
                Some(CardFact {
                    key: key.to_string(),
                    value: fact.value.clone(),
                    unit: fact.unit.clone(),
                    level: fact.level,
                    sheet: sheet.id.clone(),
                    doc_date: sheet.doc_date,
                })
            })
            .collect();
        let mut open: Vec<DeadlineEntry> = sheets.iter().copied().flat_map(open_entries).collect();
        open.sort_by(|a, b| (a.date, &a.sheet, &a.what).cmp(&(b.date, &b.sheet, &b.what)));
        let mut refs: Vec<SheetRef> = sheets
            .iter()
            .map(|s| SheetRef {
                id: s.id.clone(),
                title: s.title.clone(),
                doc_type: s.doc_type,
                doc_date: s.doc_date,
                status: s.status,
                reviewed: s.reviewed.is_reviewed(),
            })
            .collect();
        refs.sort_by(|a, b| (a.doc_date, &a.id).cmp(&(b.doc_date, &b.id)));
        let conflicts = subject_findings(subject, &sheets, &sup)
            .into_iter()
            .filter(|f| f.kind == FindingKind::Conflict)
            .collect();
        Ok(SubjectCard {
            subject: subject.to_string(),
            counterparties: counterparties(&sheets),
            facts,
            open_deadlines: open,
            sheets: refs,
            conflicts,
        })
    }

    /// Open deadlines that are overdue or due within `within_days` of `as_of`, soonest first.
    pub fn deadlines(&self, as_of: NaiveDate, within_days: i64) -> Vec<DueDeadline> {
        let limit = as_of + Duration::days(within_days);
        let mut out: Vec<DueDeadline> = self
            .sheets
            .iter()
            .flat_map(open_entries)
            .filter(|d| d.date <= limit)
            .map(|entry| DueDeadline {
                overdue: entry.date < as_of,
                days_until: (entry.date - as_of).num_days(),
                entry,
            })
            .collect();
        out.sort_by(|a, b| {
            (a.entry.date, &a.entry.sheet, &a.entry.what).cmp(&(
                b.entry.date,
                &b.entry.sheet,
                &b.entry.what,
            ))
        });
        out
    }
}

fn open_entries(s: &Sheet) -> Vec<DeadlineEntry> {
    s.deadlines
        .iter()
        .filter(|d| !d.done)
        .map(|d| DeadlineEntry {
            date: d.date,
            what: d.what.clone(),
            action: d.action.clone(),
            sheet: s.id.clone(),
            subject: s.subject.clone(),
        })
        .collect()
}

fn counterparties(sheets: &[&Sheet]) -> Vec<String> {
    let set: BTreeMap<&str, ()> = sheets
        .iter()
        .map(|s| (s.counterparty.as_str(), ()))
        .collect();
    set.into_keys().map(str::to_string).collect()
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn sorted_entries(dir: &Path) -> Result<Vec<PathBuf>, FactsError> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(io_err(dir))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    v.sort();
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::tests::sheet;

    fn d(s: &str) -> NaiveDate {
        crate::parse::parse_iso_date(s).unwrap()
    }

    fn with_deadlines(mut s: Sheet, dl: &[(&str, bool)]) -> Sheet {
        s.deadlines = dl
            .iter()
            .map(|(date, done)| crate::model::Deadline {
                date: d(date),
                what: format!("do {date}"),
                action: None,
                done: *done,
            })
            .collect();
        s
    }

    #[test]
    fn deadlines_window_and_order() {
        let a = with_deadlines(
            sheet("2026-01-01-a-x", &[], &[]),
            &[
                ("2026-12-20", false),
                ("2026-11-01", false),
                ("2026-12-04", false),
                ("2027-03-01", false),
                ("2026-10-01", true),
            ],
        );
        let fb = FactBase::from_sheets(vec![a], vec![]);
        let r = fb.deadlines(d("2026-12-04"), 30);
        let dates: Vec<String> = r.iter().map(|x| x.entry.date.to_string()).collect();
        assert_eq!(dates, ["2026-11-01", "2026-12-04", "2026-12-20"]);
        assert!(r[0].overdue && r[0].days_until == -33);
        assert!(!r[1].overdue && r[1].days_until == 0);
        assert_eq!(r[2].days_until, 16);
        assert_eq!(r[0].entry.sheet, "2026-01-01-a-x");
        assert_eq!(r[0].entry.subject, "s");
        assert!(r[0].render_line().contains("OVERDUE by 33 days"));
        assert!(r[1].render_line().contains("due today"));
        assert!(r[2].entry.render_line(false).starts_with("2026-12-20 do"));
    }

    #[test]
    fn check_rules_and_exit_codes() {
        let a = sheet(
            "2026-01-01-a-x",
            &[],
            &["{key: k, value: 1, level: document}"],
        );
        let b = sheet(
            "2026-02-01-b-x",
            &[],
            &["{key: k, value: 2, level: document}"],
        );
        let r = FactBase::from_sheets(vec![a.clone(), b.clone()], vec![]).check();
        assert_eq!((r.errors(), r.exit_code()), (1, 2));
        let r = FactBase::from_sheets(vec![a.clone()], vec![]).check();
        assert_eq!(r.exit_code(), 0);
        let c = sheet("2026-03-01-c-x", &[], &["{key: k, value: 2, level: user}"]);
        let r = FactBase::from_sheets(vec![a.clone(), c], vec![]).check();
        assert_eq!((r.warnings(), r.exit_code()), (1, 1));
        assert!(r.render_text().contains("warning"));
        // Dangling supersedes and self-supersession.
        let bad = sheet(
            "2026-04-01-d-x",
            &["2020-01-01-none-x", "2026-04-01-d-x"],
            &[],
        );
        let r = FactBase::from_sheets(vec![bad], vec![]).check();
        assert_eq!(r.errors(), 2);
        // Duplicate ids.
        let r = FactBase::from_sheets(vec![a.clone(), a], vec![]).check();
        assert!(
            r.findings
                .iter()
                .any(|f| f.message.contains("duplicate sheet id"))
        );
    }

    #[test]
    fn unreviewed_listed_separately() {
        let mut a = sheet("2026-01-01-a-x", &[], &[]);
        a.reviewed = crate::model::Reviewed::Draft(false);
        let r = FactBase::from_sheets(vec![a], vec![]).check();
        assert_eq!(r.unreviewed.len(), 1);
        assert_eq!(r.exit_code(), 0);
        assert!(r.render_text().contains("unreviewed sheets (1)"));
    }

    #[test]
    fn card_and_subjects() {
        let a = sheet(
            "2026-01-01-a-x",
            &[],
            &[
                "{key: rate, value: 635.11, unit: EUR, level: document}",
                "{key: ends, value: 2027-01-16, level: user}",
            ],
        );
        let b = with_deadlines(
            sheet(
                "2026-02-01-b-x",
                &["2026-01-01-a-x"],
                &[
                    "{key: rate, value: 635.10, unit: EUR, level: document}",
                    "{key: ends, value: 2027-01-17, level: document}",
                ],
            ),
            &[("2026-12-01", false)],
        );
        let fb = FactBase::from_sheets(vec![a, b], vec![]);
        let card = fb.card("s").unwrap();
        assert_eq!(card.facts.len(), 2);
        let rate = card.facts.iter().find(|f| f.key == "rate").unwrap();
        assert_eq!(rate.sheet, "2026-02-01-b-x");
        assert_eq!(rate.value.to_string(), "635.10");
        assert_eq!(card.open_deadlines.len(), 1);
        assert_eq!(card.sheets.len(), 2);
        assert!(card.conflicts.is_empty());
        assert!(card.render_text().contains("rate = 635.10 EUR"));
        let json = serde_json::to_value(&card).unwrap();
        assert_eq!(json["facts"][1]["kind"], "number");
        assert!(matches!(
            fb.card("nope"),
            Err(FactsError::UnknownSubject(_))
        ));
        let subs = fb.subjects();
        assert_eq!(subs.len(), 1);
        assert_eq!(
            (
                subs[0].sheets,
                subs[0].open_deadlines,
                subs[0].unresolved_conflicts
            ),
            (2, 1, 0)
        );
    }

    #[test]
    fn card_lists_unresolved_conflict() {
        let a = sheet(
            "2026-01-01-a-x",
            &[],
            &["{key: k, value: 1, level: document}"],
        );
        let b = sheet(
            "2026-02-01-b-x",
            &[],
            &["{key: k, value: 2, level: document}"],
        );
        let fb = FactBase::from_sheets(vec![a, b], vec![]);
        let card = fb.card("s").unwrap();
        assert_eq!(card.conflicts.len(), 1);
        // Latest document date wins the tie.
        assert_eq!(card.facts[0].sheet, "2026-02-01-b-x");
        assert_eq!(fb.subjects()[0].unresolved_conflicts, 1);
    }

    #[test]
    fn load_missing_folder_errors() {
        let r = FactBase::load(Path::new("definitely/not/here"), &Config::default());
        assert!(matches!(r, Err(FactsError::NotFound(_))));
    }
}
