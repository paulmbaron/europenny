//! The loaded data folder: discovery, check, subjects, cards and deadlines.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use chrono::{Duration, NaiveDate};
use serde::Serialize;

use crate::check::{
    Candidate, KeyNames, Supersession, group_by_key, resolve_key, resolve_scoped, side,
    subject_findings,
};
use crate::compare::{Agreement, names_period};
use crate::due::{Matter, same_deadlines};
use crate::model::{Config, Level, Scope, Sheet, Status, Value};
use crate::parse::Parsed;
use crate::parse::{Location, parse_sheet};
use crate::report::{
    Finding, FindingKind, Report, Severity, Side, UnreviewedSheet, one_line, sort_findings,
};
use crate::vocab::{USER_VOCAB_FILE, Vocabulary};
use crate::vocab_check::{Suggestions, key_names, vocab_findings};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum FactsError {
    #[error("cannot read {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("data folder not found: {0}")]
    NotFound(PathBuf),
    /// No sheet and no load problem mentions this subject.
    #[error("unknown subject `{}`", one_line(.0))]
    UnknownSubject(String),
    /// Sheets of this subject exist but none could be loaded; `issues` says why.
    #[error("subject `{}` has no readable sheet ({} load problems)", one_line(.subject), .issues.len())]
    SubjectUnreadable {
        subject: String,
        issues: Vec<Finding>,
    },
}

fn io_err(path: &Path) -> impl FnOnce(std::io::Error) -> FactsError {
    let path = path.to_path_buf();
    move |source| FactsError::Io { path, source }
}

/// A winning fact on a subject card.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CardFact {
    /// The key it is compared under: the canonical key for an alias.
    pub key: String,
    /// The key as written on the winning sheet, when that is an alias of `key`.
    pub written_as: Option<String>,
    #[serde(flatten)]
    pub value: Value,
    pub unit: Option<String>,
    pub level: Level,
    pub note: Option<String>,
    /// Id of the source sheet.
    pub sheet: String,
    pub doc_date: Option<NaiveDate>,
    /// Whether the source sheet has been reviewed by the person.
    pub reviewed: bool,
    pub status: Option<Status>,
    /// True when equal-level sheets disagree and nothing resolves it.
    pub disputed: bool,
    /// The competing values (only when `disputed`), each with its sheet.
    pub competing: Vec<Side>,
    /// Set when a newer sheet says `unknown`: the id of that sheet. The value shown is the last known one.
    pub newer_unknown: Option<String>,
    /// `document` when the value is true only for its own document (an
    /// invoice total, a reading): the card shows the newest document's value.
    pub scope: Scope,
    /// For a document-scoped key: the values of older documents, newest
    /// first. Left out of the text card.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub earlier: Vec<Side>,
    /// For a document-scoped key: documents of the same date as the shown
    /// one that give another value, with no supersession between them. Both
    /// are shown; nothing picks one silently.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub same_date: Vec<Side>,
    /// For a standing (subject-scoped) key: the values earlier sheets on
    /// the winning sheet's own `supersedes` chain stated, newest first, each
    /// with its sheet; a run of equal values once. `supersedes` does not
    /// tell a change from a correction, so these are named as what a sheet
    /// said, never as a time the value applied.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub before: Vec<Side>,
    /// What other sheets give for a standing key without contradicting the
    /// value shown: an amount a cent away, the same thing in other words.
    /// The newest sheet first; not a conflict (see "Comparison" in
    /// docs/SCHEMA.md).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<Side>,
}

impl CardFact {
    /// `before: 12.99 EUR in <sheet>, 12.90 EUR in <sheet>`: the earlier
    /// values on the chain, newest first, the level when it is not
    /// `document`, at most `max` of them (then `... N more`). `None` when
    /// there are none.
    pub fn before_text(&self, max: usize) -> Option<String> {
        if self.before.is_empty() {
            return None;
        }
        let mut parts: Vec<String> = self
            .before
            .iter()
            .take(max)
            .map(|b| {
                let mut p = b.value.to_string();
                if let Some(u) = &b.unit {
                    let _ = write!(p, " {u}");
                }
                if b.level != Level::Document {
                    let _ = write!(p, " [{}]", b.level);
                }
                let _ = write!(p, " in {}", b.sheet);
                p
            })
            .collect();
        if self.before.len() > max {
            parts.push(format!("... {} more", self.before.len() - max));
        }
        Some(one_line(&format!("before: {}", parts.join(", "))))
    }
}

/// An open deadline with its origin.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DeadlineEntry {
    pub date: NaiveDate,
    pub what: String,
    pub action: Option<String>,
    pub sheet: String,
    pub subject: String,
    /// Status of the sheet the deadline sits on; check it for `superseded` or `closed`.
    pub sheet_status: Option<Status>,
    /// The sheet is of a kind that each stand for themselves (an invoice).
    #[serde(skip)]
    pub per_document: bool,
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

/// A sheet whose deadlines may be missing or wrong: it did not load, a deadline entry
/// was dropped, the `deadlines` field is malformed, an unknown field sits in the header
/// or in a deadline entry (maybe a misspelled `deadlines`, `date` or `done`), or a
/// duplicate key was found.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DeadlineRisk {
    pub sheet: String,
    pub path: String,
    pub subject: Option<String>,
    pub reasons: Vec<String>,
}

/// Whether the data folder yielded sheets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum LoadState {
    Ok,
    /// No sheet files were found at all.
    NoneFound,
    /// Sheet files exist but none could be loaded.
    NoneReadable,
}

/// Output of `deadlines`: the list plus the sheets that make it unreliable.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DeadlineReport {
    pub as_of: NaiveDate,
    pub within_days: i64,
    pub load_state: LoadState,
    pub sheets_loaded: usize,
    /// Sheets where deadlines may be missing or wrong. Non-empty means: do not trust the list.
    pub sheets_with_deadline_risk: Vec<DeadlineRisk>,
    pub items: Vec<DueDeadline>,
}

impl DeadlineReport {
    pub fn render_text(&self) -> String {
        let mut s = String::new();
        match self.load_state {
            LoadState::NoneFound => {
                let _ = writeln!(s, "no sheets found; nothing to report");
            }
            LoadState::NoneReadable => {
                let _ = writeln!(
                    s,
                    "sheets were found but none could be read; nothing to report"
                );
            }
            _ => {
                if self.items.is_empty() {
                    let _ = writeln!(
                        s,
                        "nothing overdue or due within {} days of {}",
                        self.within_days, self.as_of
                    );
                }
            }
        }
        for d in &self.items {
            let _ = writeln!(s, "{}", d.render_line());
        }
        if !self.sheets_with_deadline_risk.is_empty() {
            let _ = writeln!(
                s,
                "warning: deadlines may be missing from {} sheet(s); run `europenny facts check`:",
                self.sheets_with_deadline_risk.len()
            );
            for r in &self.sheets_with_deadline_risk {
                let _ = writeln!(
                    s,
                    "{}",
                    one_line(&format!("  {} ({})", r.sheet, r.reasons.join("; ")))
                );
            }
        }
        s
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SheetRef {
    pub id: String,
    pub title: String,
    #[serde(rename = "type")]
    pub doc_type: Option<String>,
    pub doc_date: Option<NaiveDate>,
    pub status: Option<Status>,
    pub reviewed: bool,
}

/// An identifier (contract number, plate) with the sheet it comes from. Always text.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CardRef {
    pub key: String,
    pub value: String,
    pub sheet: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SubjectSummary {
    pub subject: String,
    pub counterparties: Vec<String>,
    pub sheets: usize,
    pub open_deadlines: usize,
    pub unresolved_conflicts: usize,
    /// Structure findings (errors and warnings) that name this subject.
    pub issues: usize,
}

/// What an advising session reads: winning facts, open deadlines, sheets, unresolved
/// conflicts and structure issues.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SubjectCard {
    pub subject: String,
    /// The subject type its sheets give (canonical for a standard type or
    /// alias, as written for a freeform one); `None` when no sheet gives one.
    pub subject_type: Option<String>,
    pub counterparties: Vec<String>,
    pub facts: Vec<CardFact>,
    pub refs: Vec<CardRef>,
    /// All open (not done) deadlines of the subject, oldest first.
    pub open_deadlines: Vec<DeadlineEntry>,
    pub sheets: Vec<SheetRef>,
    pub conflicts: Vec<Finding>,
    /// Load and structure findings that name this subject. Read them before trusting the card.
    pub issues: Vec<Finding>,
}

impl SubjectCard {
    pub fn render_text(&self) -> String {
        let mut s = String::new();
        let stype = self
            .subject_type
            .as_deref()
            .map(|t| format!(" type {t}"))
            .unwrap_or_default();
        let head = format!(
            "{} ({}){stype}",
            self.subject,
            self.counterparties.join(", ")
        );
        let _ = writeln!(s, "{}", one_line(&head));
        let _ = writeln!(s, "facts:");
        for f in &self.facts {
            let unit = f
                .unit
                .as_deref()
                .map(|u| format!(" {u}"))
                .unwrap_or_default();
            let date = f.doc_date.map(|d| d.to_string()).unwrap_or_default();
            let mut flags = String::new();
            if f.disputed {
                flags.push_str("; DISPUTED");
            }
            if !f.reviewed {
                flags.push_str("; unreviewed");
            }
            if let Some(w) = &f.written_as {
                let _ = write!(flags, "; written as {}", one_line(w));
            }
            if !f.earlier.is_empty() {
                let _ = write!(flags, "; latest of {} documents", f.earlier.len() + 1);
            }
            if let Some(b) = f.before_text(3) {
                let _ = write!(flags, "; {b}");
            }
            let _ = writeln!(
                s,
                "  {} = {}{} [{}; {}; {}{flags}]",
                one_line(&f.key),
                one_line(&f.value.to_string()),
                one_line(&unit),
                f.level,
                one_line(&f.sheet),
                date
            );
            for c in &f.competing {
                let cunit = c
                    .unit
                    .as_deref()
                    .map(|u| format!(" {u}"))
                    .unwrap_or_default();
                let line = format!(
                    "      competing: {} = {}{} [{}; {}]",
                    f.key, c.value, cunit, c.level, c.sheet
                );
                let _ = writeln!(s, "{}", one_line(&line));
            }
            for c in &f.also {
                let _ = writeln!(s, "      also: {}", c.render());
            }
            if let Some(u) = &f.newer_unknown {
                let _ = writeln!(
                    s,
                    "      note: newer sheet {} says unknown; last known value shown",
                    one_line(u)
                );
            }
            for c in &f.same_date {
                let cunit = c
                    .unit
                    .as_deref()
                    .map(|u| format!(" {u}"))
                    .unwrap_or_default();
                let line = format!(
                    "      same date: {} = {}{} [{}; {}]",
                    f.key, c.value, cunit, c.level, c.sheet
                );
                let _ = writeln!(s, "{}", one_line(&line));
            }
        }
        if !self.refs.is_empty() {
            let _ = writeln!(s, "refs:");
            for r in &self.refs {
                let _ = writeln!(
                    s,
                    "{}",
                    one_line(&format!("  {} = {} [{}]", r.key, r.value, r.sheet))
                );
            }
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
        if !self.issues.is_empty() {
            let _ = writeln!(s, "issues:");
            for c in &self.issues {
                let _ = writeln!(s, "  {}", c.render());
            }
        }
        let _ = writeln!(s, "sheets:");
        for r in &self.sheets {
            let rev = if r.reviewed { "" } else { " (unreviewed)" };
            let _ = writeln!(
                s,
                "{}",
                one_line(&format!("  {} - {}{}", r.id, r.title, rev))
            );
        }
        s
    }
}

impl DeadlineEntry {
    /// What decides whether another paper states the same deadline.
    pub fn matter(&self) -> Matter<'_> {
        Matter {
            date: self.date,
            subject: Some(&self.subject),
            what: &self.what,
            action: self.action.as_deref(),
            place: &self.sheet,
            per_document: self.per_document,
        }
    }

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
        let status = match self.sheet_status {
            Some(Status::Open) | None => String::new(),
            Some(s) => format!(" [sheet {s}]"),
        };
        one_line(&format!(
            "{}{when} {subj}{}{action} ({}){status}",
            self.date, self.what, self.sheet
        ))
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
    pub(crate) sheets: Vec<Sheet>,
    load_issues: Vec<Finding>,
    deadline_risks: Vec<DeadlineRisk>,
    sheets_dir: String,
    data_dir: Option<PathBuf>,
    vocab: Vocabulary,
    /// Why the data folder's vocabulary file could not be used (an error finding).
    vocab_issue: Option<Finding>,
    /// What `with_settled` closed.
    pub(crate) closed: Vec<crate::Closed>,
    /// What it was given and closes nothing by now.
    pub(crate) lapsed: Vec<crate::Closed>,
}

/// The standard vocabulary, or an empty one if the embedded packs were broken
/// (a test guards against that).
fn standard_vocab() -> Vocabulary {
    Vocabulary::standard().unwrap_or_else(|_| Vocabulary::empty())
}

/// The data folder's vocabulary; on error the standard one and an error finding.
fn load_vocab(data_dir: &Path) -> (Vocabulary, Option<Finding>) {
    match Vocabulary::load(data_dir) {
        Ok(v) => (v, None),
        Err(e) => {
            let f = Finding::structure(
                Severity::Error,
                "",
                USER_VOCAB_FILE,
                None,
                None,
                format!("{e}; the standard vocabulary is used until it is fixed"),
            );
            (standard_vocab(), Some(f))
        }
    }
}

impl FactBase {
    /// Walk `<data>/<vault>/<sheets_dir>/**/*.md`. Folders and files starting with `_`
    /// or `.` and files that are not `.md` (any case) are ignored; sub-folders of the
    /// sheets folder are searched too.
    pub fn load(data_dir: &Path, cfg: &Config) -> Result<Self, FactsError> {
        if !data_dir.is_dir() {
            return Err(FactsError::NotFound(data_dir.to_path_buf()));
        }
        let mut sheets = Vec::new();
        let mut issues = Vec::new();
        let mut risks: Vec<DeadlineRisk> = Vec::new();
        for vault_dir in sorted_entries(data_dir)? {
            let vault = file_name(&vault_dir);
            if !vault_dir.is_dir() || is_hidden(&vault) {
                continue;
            }
            let sheets_path = vault_dir.join(cfg.sheets_dir());
            if !sheets_path.is_dir() {
                continue;
            }
            let mut files = Vec::new();
            collect_md(&sheets_path, &mut files, 0)?;
            for file in files {
                let stem = file
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let rel = rel_path(data_dir, &file);
                let loc = Location {
                    vault: &vault,
                    file_stem: &stem,
                    rel_path: &rel,
                };
                let text = match std::fs::read(&file) {
                    Ok(bytes) => match String::from_utf8(bytes) {
                        Ok(t) => t,
                        Err(e) => {
                            issues.push(Finding::structure(
                                Severity::Error,
                                &stem,
                                &rel,
                                None,
                                None,
                                "file is not valid UTF-8; invalid bytes were replaced".into(),
                            ));
                            String::from_utf8_lossy(e.as_bytes()).into_owned()
                        }
                    },
                    Err(e) => {
                        issues.push(Finding::structure(
                            Severity::Error,
                            &stem,
                            &rel,
                            None,
                            None,
                            format!("cannot read file: {e}"),
                        ));
                        risks.push(DeadlineRisk {
                            sheet: stem.clone(),
                            path: rel.clone(),
                            subject: None,
                            reasons: vec!["sheet did not load".to_string()],
                        });
                        continue;
                    }
                };
                let parsed = parse_sheet(&text, &loc, cfg);
                if !parsed.deadline_risks.is_empty() {
                    let (id, subject) = match &parsed.sheet {
                        Some(s) => (s.id.clone(), Some(s.subject.clone())),
                        None => (
                            stem.clone(),
                            parsed.issues.iter().find_map(|f| f.subject.clone()),
                        ),
                    };
                    risks.push(DeadlineRisk {
                        sheet: id,
                        path: rel.clone(),
                        subject,
                        reasons: parsed.deadline_risks,
                    });
                }
                issues.extend(parsed.issues);
                sheets.extend(parsed.sheet);
            }
        }
        let (vocab, vocab_issue) = load_vocab(data_dir);
        Ok(FactBase {
            sheets,
            load_issues: issues,
            deadline_risks: risks,
            sheets_dir: cfg.sheets_dir().to_string(),
            data_dir: Some(data_dir.to_path_buf()),
            vocab,
            vocab_issue,
            closed: Vec::new(),
            lapsed: Vec::new(),
        })
    }

    /// Build from already parsed sheets (tests and callers with their own source).
    /// The vocabulary is the standard one; see [`FactBase::with_vocabulary`].
    pub fn from_sheets(sheets: Vec<Sheet>, load_issues: Vec<Finding>) -> Self {
        FactBase {
            sheets,
            load_issues,
            deadline_risks: Vec::new(),
            sheets_dir: Config::default().sheets_dir().to_string(),
            data_dir: None,
            vocab: standard_vocab(),
            vocab_issue: None,
            closed: Vec::new(),
            lapsed: Vec::new(),
        }
    }

    /// Use another vocabulary (for example [`Vocabulary::empty`]).
    pub fn with_vocabulary(mut self, vocab: Vocabulary) -> Self {
        self.vocab = vocab;
        self
    }

    /// The vocabulary the check and the cards read keys with.
    pub fn vocabulary(&self) -> &Vocabulary {
        &self.vocab
    }

    /// The subject type of `subject`: the one its sheets agree on, else the
    /// latest sheet's. `None` when no sheet gives one.
    pub fn subject_type(&self, subject: &str) -> Option<String> {
        let sheets = self.subject_sheets(subject);
        key_names(&sheets, &self.vocab).0.name
    }

    /// How `key` reads on a sheet of `subject`: standard, alias, ambiguous or unknown.
    pub fn read_key(&self, subject: &str, key: &str) -> crate::vocab::KeyReading {
        self.vocab
            .read_key(key, self.subject_type(subject).as_deref())
    }

    /// The name `key` on a sheet of `subject` is compared and shown under:
    /// the canonical key for an alias, else `key` itself.
    pub fn canonical_key(&self, subject: &str, key: &str) -> String {
        self.vocab
            .canonical_key(key, self.subject_type(subject).as_deref())
    }

    /// Attach deadline risks to a base built with `from_sheets`.
    pub fn with_deadline_risks(mut self, risks: Vec<DeadlineRisk>) -> Self {
        self.deadline_risks = risks;
        self
    }

    /// Sheets where deadlines may be missing or wrong (see `DeadlineRisk`).
    pub fn deadline_risks(&self) -> &[DeadlineRisk] {
        &self.deadline_risks
    }

    /// Whether sheets were found and loaded.
    pub fn load_state(&self) -> LoadState {
        if !self.sheets.is_empty() {
            LoadState::Ok
        } else if self.load_issues.is_empty() {
            LoadState::NoneFound
        } else {
            LoadState::NoneReadable
        }
    }

    /// A sentence for the empty states, `None` when sheets loaded.
    pub fn load_state_message(&self) -> Option<String> {
        match self.load_state() {
            LoadState::Ok => None,
            LoadState::NoneFound => Some(format!("no sheets found; {}", self.searched())),
            LoadState::NoneReadable => Some(format!(
                "sheets were found but none could be read; {}",
                self.searched()
            )),
        }
    }

    fn searched(&self) -> String {
        let place = self
            .data_dir
            .as_ref()
            .map(|d| d.display().to_string().replace('\\', "/"))
            .unwrap_or_else(|| "<data>".to_string());
        format!(
            "searched {place}/<vault>/{}/**/*.md (any case of .md; folders starting with _ or . are skipped)",
            self.sheets_dir
        )
    }

    pub fn sheets(&self) -> &[Sheet] {
        &self.sheets
    }

    /// Problems found while loading files (unreadable YAML, bad fields, unknown fields).
    pub fn load_issues(&self) -> &[Finding] {
        &self.load_issues
    }

    /// The data folder the base was loaded from; `None` for [`FactBase::from_sheets`].
    pub fn data_dir(&self) -> Option<&Path> {
        self.data_dir.as_deref()
    }

    /// Add one parsed sheet (its issues and deadline risks too) as if it had been
    /// loaded from `rel_path`. The intake uses this to check a draft against the
    /// real base without writing it.
    pub fn insert_parsed(&mut self, parsed: Parsed, rel_path: &str) {
        if !parsed.deadline_risks.is_empty() {
            let (sheet, subject) = match &parsed.sheet {
                Some(s) => (s.id.clone(), Some(s.subject.clone())),
                None => (
                    rel_path.to_string(),
                    parsed.issues.iter().find_map(|f| f.subject.clone()),
                ),
            };
            self.deadline_risks.push(DeadlineRisk {
                sheet,
                path: rel_path.to_string(),
                subject,
                reasons: parsed.deadline_risks,
            });
        }
        self.load_issues.extend(parsed.issues);
        self.sheets.extend(parsed.sheet);
    }

    /// The live texts of `sheet` that read differently from another live
    /// sheet's without contradicting it: key, its own side, the other side.
    /// Whether they mean the same is for the reader to judge.
    pub fn reads_differently(&self, sheet: &str) -> Vec<(String, Side, Side)> {
        let Some(own) = self.sheets.iter().find(|s| s.id == sheet) else {
            return Vec::new();
        };
        let sheets: Vec<&Sheet> = self
            .sheets
            .iter()
            .filter(|s| s.subject == own.subject)
            .collect();
        let sup = Supersession::new(&self.sheets);
        let (_, names) = key_names(&sheets, &self.vocab);
        let mut out = Vec::new();
        for (key, cands) in group_by_key(&sheets, &names) {
            let standing: Vec<Candidate<'_>> = cands
                .into_iter()
                .filter(|c| !names.is_document(c))
                .collect();
            let live = resolve_key(&standing, &sup, &names).alive_known;
            for mine in live.iter().filter(|c| c.0.id == sheet) {
                for o in live.iter().filter(|c| c.0.id != sheet) {
                    if names.compare(mine.1, o.1) == Agreement::Wording {
                        out.push((key.clone(), side(mine), side(o)));
                    }
                }
            }
        }
        out
    }

    /// The base without the sheet at `rel_path`, its issues and its risks: to
    /// check a corrected version of it with [`FactBase::insert_parsed`].
    pub fn without_sheet(&self, rel_path: &str) -> Self {
        let mut base = self.clone();
        base.sheets.retain(|s| s.path != rel_path);
        base.load_issues
            .retain(|f| f.path.as_deref() != Some(rel_path));
        base.deadline_risks.retain(|r| r.path != rel_path);
        base
    }

    /// Warnings for originals listed under `originals`: one when the file is
    /// missing, and with `verify_hashes` one when its SHA-256 differs from the
    /// recorded one ("original changed after filing"). Hashing reads every
    /// original, so it is opt-in. A base without a data folder gives nothing.
    pub fn check_originals(&self, verify_hashes: bool) -> Vec<Finding> {
        let Some(root) = &self.data_dir else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for s in &self.sheets {
            for o in &s.originals {
                if !crate::parse::is_relative_inside(&o.file) {
                    continue;
                }
                let path = o.file.split('/').fold(root.clone(), |p, seg| p.join(seg));
                let message = if !path.is_file() {
                    Some(format!("original `{}` is missing", o.file))
                } else if verify_hashes {
                    match crate::hash::sha256_file(&path) {
                        Ok(h) if h == o.sha256 => None,
                        Ok(_) => Some(format!(
                            "original `{}` changed after filing (SHA-256 differs)",
                            o.file
                        )),
                        Err(e) => Some(format!("cannot read original `{}`: {e}", o.file)),
                    }
                } else {
                    None
                };
                if let Some(message) = message {
                    out.push(Finding {
                        severity: Severity::Warning,
                        kind: FindingKind::Original,
                        sheet: s.id.clone(),
                        path: Some(s.path.clone()),
                        subject: Some(s.subject.clone()),
                        key: None,
                        a: None,
                        b: None,
                        message,
                    });
                }
            }
        }
        out
    }

    fn subject_sheets(&self, subject: &str) -> Vec<&Sheet> {
        self.sheets
            .iter()
            .filter(|s| s.subject == subject)
            .collect()
    }

    fn subject_keys(&self) -> BTreeSet<&str> {
        let mut keys: BTreeSet<&str> = self.sheets.iter().map(|s| s.subject.as_str()).collect();
        keys.extend(self.load_issues.iter().filter_map(|f| f.subject.as_deref()));
        keys
    }

    /// Load issues plus cross-sheet structure problems: duplicate ids, missing
    /// supersedes targets, self-supersession and supersession loops.
    pub fn structure_findings(&self) -> Vec<Finding> {
        let mut findings = self.load_issues.clone();
        findings.extend(self.vocab_issue.clone());
        let mut ids: HashSet<&str> = HashSet::new();
        for s in &self.sheets {
            if !ids.insert(s.id.as_str()) {
                findings.push(Finding::structure(
                    Severity::Error,
                    &s.id,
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
                    findings.push(Finding::structure(
                        Severity::Error,
                        &s.id,
                        &s.path,
                        Some(&s.subject),
                        None,
                        m,
                    ));
                }
            }
        }
        for comp in Supersession::new(&self.sheets).loops() {
            if let Some(first) = self.sheets.iter().find(|s| s.id == comp[0]) {
                findings.push(Finding::structure(
                    Severity::Error,
                    &first.id,
                    &first.path,
                    Some(&first.subject),
                    None,
                    format!(
                        "supersession loop between {}; none of them counts as replaced",
                        comp.join(", ")
                    ),
                ));
            }
        }
        findings
    }

    /// Run all integrity rules. Findings are sorted for stable output.
    ///
    /// Without the notes on aliases: a filed sheet is read rightly, so nobody
    /// has to act, also when a later vocabulary makes a key an alias.
    pub fn check(&self) -> Report {
        let mut report = self.check_with_aliases();
        report.findings.retain(|f| f.kind != FindingKind::Alias);
        report
    }

    /// [`FactBase::check`] with a warning per key written as an alias, for
    /// a new draft.
    pub fn check_with_aliases(&self) -> Report {
        let mut findings = self.structure_findings();
        if let Some(message) = self.load_state_message() {
            findings.push(Finding {
                severity: Severity::Warning,
                kind: FindingKind::Structure,
                sheet: String::new(),
                path: None,
                subject: None,
                key: None,
                a: None,
                b: None,
                message,
            });
        }
        let sup = Supersession::new(&self.sheets);
        // Nearest-name suggestions are the same for every sheet that writes
        // a key: worked out once per key and subject type.
        let mut nearest = Suggestions::default();
        for subject in self.subject_keys() {
            let sheets = self.subject_sheets(subject);
            let (_, names) = key_names(&sheets, &self.vocab);
            findings.extend(subject_findings(subject, &sheets, &sup, &names));
            findings.extend(vocab_findings(&sheets, &self.vocab, &sup, &mut nearest));
        }
        sort_findings(&mut findings);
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

    /// All subjects with counts, sorted by key. A subject whose sheets all failed to
    /// load still appears, with `sheets: 0` and its issue count.
    pub fn subjects(&self) -> Vec<SubjectSummary> {
        let sup = Supersession::new(&self.sheets);
        let structure = self.structure_findings();
        self.subject_keys()
            .into_iter()
            .map(|subject| {
                let sheets = self.subject_sheets(subject);
                let (_, names) = key_names(&sheets, &self.vocab);
                let conflicts = subject_findings(subject, &sheets, &sup, &names)
                    .iter()
                    .filter(|f| f.kind == FindingKind::Conflict)
                    .count();
                SubjectSummary {
                    subject: subject.to_string(),
                    counterparties: counterparties(&sheets),
                    sheets: sheets.len(),
                    open_deadlines: same_deadlines(
                        open_entries(&sheets, &self.vocab),
                        DeadlineEntry::matter,
                    )
                    .len(),
                    unresolved_conflicts: conflicts,
                    issues: structure
                        .iter()
                        .filter(|f| f.subject.as_deref() == Some(subject))
                        .count(),
                }
            })
            .collect()
    }

    /// The subject card: winning fact per key, open deadlines, sheets, unresolved
    /// conflicts and the subject's structure issues.
    pub fn card(&self, subject: &str) -> Result<SubjectCard, FactsError> {
        let sheets = self.subject_sheets(subject);
        let issues: Vec<Finding> = self
            .structure_findings()
            .into_iter()
            .filter(|f| f.subject.as_deref() == Some(subject))
            .collect();
        if sheets.is_empty() {
            return Err(if issues.is_empty() {
                FactsError::UnknownSubject(subject.to_string())
            } else {
                FactsError::SubjectUnreadable {
                    subject: subject.to_string(),
                    issues,
                }
            });
        }
        let sup = Supersession::new(&self.sheets);
        let (stype, names) = key_names(&sheets, &self.vocab);
        let facts = group_by_key(&sheets, &names)
            .into_iter()
            .filter_map(|(key, cands)| {
                let res = resolve_scoped(&cands, &sup, &names);
                let (sheet, fact) = res.winner?;
                let scope = if names.is_document(&(sheet, fact)) {
                    Scope::Document
                } else {
                    Scope::Subject
                };
                let before = match scope {
                    Scope::Subject if res.competing.is_empty() => {
                        replaced_values(&cands, &sup, &names, (sheet, fact))
                    }
                    _ => Vec::new(),
                };
                let also = match scope {
                    Scope::Subject => {
                        let told = |id: &str| {
                            before.iter().any(|b| b.sheet == id)
                                || res.competing.iter().any(|c| c.0.id == id)
                        };
                        also_given(&cands, &names, (sheet, fact), told)
                    }
                    _ => Vec::new(),
                };
                // `90000 EUR/year` says more than `90000 EUR`; a
                // note never adds it to what a paper says.
                let period = |u: &&Option<String>| u.as_deref().is_some_and(names_period);
                let unit = std::iter::once(&fact.unit)
                    .chain(
                        also.iter()
                            .filter(|a| {
                                a.value == fact.value && a.level.rank() >= fact.level.rank()
                            })
                            .map(|a| &a.unit),
                    )
                    .find(period)
                    .unwrap_or(&fact.unit)
                    .clone();
                Some(CardFact {
                    also,
                    before,
                    scope,
                    earlier: res.earlier.iter().map(side).collect(),
                    same_date: res.same_date.iter().map(side).collect(),
                    written_as: (fact.key != key).then(|| fact.key.clone()),
                    key,
                    value: fact.value.clone(),
                    unit,
                    level: fact.level,
                    note: fact.note.clone(),
                    sheet: sheet.id.clone(),
                    doc_date: sheet.doc_date,
                    reviewed: sheet.reviewed.is_reviewed(),
                    status: sheet.status,
                    disputed: !res.competing.is_empty(),
                    competing: res.competing.iter().map(side).collect(),
                    newer_unknown: res.newer_unknown.map(|u| u.0.id.clone()),
                })
            })
            .collect();
        let mut open = open_entries(&sheets, &self.vocab);
        open.sort_by(|a, b| (a.date, &a.sheet, &a.what).cmp(&(b.date, &b.sheet, &b.what)));
        let mut refs: Vec<SheetRef> = sheets
            .iter()
            .map(|s| SheetRef {
                id: s.id.clone(),
                title: s.title.clone(),
                doc_type: s.doc_type.clone(),
                doc_date: s.doc_date,
                status: s.status,
                reviewed: s.reviewed.is_reviewed(),
            })
            .collect();
        refs.sort_by(|a, b| (a.doc_date, &a.id).cmp(&(b.doc_date, &b.id)));
        let conflicts = subject_findings(subject, &sheets, &sup, &names)
            .into_iter()
            .filter(|f| f.kind == FindingKind::Conflict)
            .collect();
        Ok(SubjectCard {
            subject: subject.to_string(),
            subject_type: stype.name,
            counterparties: counterparties(&sheets),
            facts,
            refs: merged_refs(&sheets),
            open_deadlines: open,
            sheets: refs,
            conflicts,
            issues,
        })
    }

    /// Open deadlines that are overdue or due within `within_days` of `as_of`, soonest first.
    pub fn deadlines(&self, as_of: NaiveDate, within_days: i64) -> Vec<DueDeadline> {
        let limit = as_of + Duration::days(within_days);
        let sheets: Vec<&Sheet> = self.sheets.iter().collect();
        let mut out: Vec<DueDeadline> = open_entries(&sheets, &self.vocab)
            .into_iter()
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

    /// `deadlines` wrapped with the window, the load state and the sheets whose
    /// deadlines may be missing.
    pub fn deadline_report(&self, as_of: NaiveDate, within_days: i64) -> DeadlineReport {
        DeadlineReport {
            as_of,
            within_days,
            load_state: self.load_state(),
            sheets_loaded: self.sheets.len(),
            sheets_with_deadline_risk: self.deadline_risks.clone(),
            items: self.deadlines(as_of, within_days),
        }
    }
}

/// The values of `cands` (one key of one subject) on sheets the winning
/// sheet supersedes, directly or through the chain, newest first, each with
/// its sheet: only where the value differs from the next newer one kept (a
/// run of equal values is named once, by its newest sheet). A sheet off the
/// winner's chain is never named, and `unknown` is never a value here. A
/// pure decision on the sheets.
pub(crate) fn replaced_values(
    cands: &[Candidate<'_>],
    sup: &Supersession<'_>,
    names: &KeyNames,
    winner: Candidate<'_>,
) -> Vec<Side> {
    let mut chain: Vec<Candidate<'_>> = cands
        .iter()
        .filter(|c| {
            !std::ptr::eq(c.0, winner.0)
                && !c.1.value.is_unknown()
                && sup.supersedes(&winner.0.id, &c.0.id)
        })
        .copied()
        .collect();
    chain.sort_by(|a, b| (b.0.doc_date, &b.0.id).cmp(&(a.0.doc_date, &a.0.id)));
    let mut out = Vec::new();
    let mut newer = winner.1;
    for c in chain {
        // Other words may well be another term; a cent is not another value.
        if !names.compare(c.1, newer).same_value() {
            out.push(side(&c));
        }
        newer = c.1;
    }
    out
}

/// The values of `cands` that read differently from the winner's without
/// contradicting it, newest sheet first; the sheets `told` elsewhere on the
/// fact are left out.
fn also_given(
    cands: &[Candidate<'_>],
    names: &KeyNames,
    winner: Candidate<'_>,
    told: impl Fn(&str) -> bool,
) -> Vec<Side> {
    let mut found: Vec<&Candidate<'_>> = cands
        .iter()
        .filter(|c| {
            !std::ptr::eq(c.0, winner.0)
                && !c.1.value.is_unknown()
                && !winner.1.value.is_unknown()
                && !names.is_document(c)
                && (c.1.value != winner.1.value || c.1.unit != winner.1.unit)
                && names.agree(c.1, winner.1)
                && !told(&c.0.id)
        })
        .collect();
    found.sort_by(|a, b| (b.0.doc_date, &b.0.id).cmp(&(a.0.doc_date, &a.0.id)));
    found.into_iter().map(side).collect()
}

fn merged_refs(sheets: &[&Sheet]) -> Vec<CardRef> {
    let mut ordered: Vec<&&Sheet> = sheets.iter().collect();
    ordered.sort_by(|a, b| (a.doc_date, &a.id).cmp(&(b.doc_date, &b.id)));
    // Later sheets overwrite earlier ones for the same (key, value).
    let mut map: BTreeMap<(String, String), String> = BTreeMap::new();
    for s in ordered {
        for (k, v) in &s.refs {
            map.insert((k.clone(), v.clone()), s.id.clone());
        }
    }
    map.into_iter()
        .map(|((key, value), sheet)| CardRef { key, value, sheet })
        .collect()
}

/// The open deadlines of `sheets`, each as its sheet states it. Where they
/// are shown or counted, [`same_deadlines`] makes one of those several
/// papers state.
fn open_entries(sheets: &[&Sheet], vocab: &Vocabulary) -> Vec<DeadlineEntry> {
    sheets
        .iter()
        .flat_map(|s| {
            let per_document = vocab.per_document_type(s.doc_type.as_deref()).is_some();
            s.deadlines
                .iter()
                .filter(|d| !d.done)
                .map(move |d| DeadlineEntry {
                    date: d.date,
                    what: d.what.clone(),
                    action: d.action.clone(),
                    sheet: s.id.clone(),
                    subject: s.subject.clone(),
                    sheet_status: s.status,
                    per_document,
                })
        })
        .collect()
}

fn counterparties(sheets: &[&Sheet]) -> Vec<String> {
    let set: BTreeSet<&str> = sheets
        .iter()
        .map(|s| s.counterparty.as_str())
        .filter(|c| !c.is_empty())
        .collect();
    set.into_iter().map(str::to_string).collect()
}

fn is_hidden(name: &str) -> bool {
    name.starts_with('_') || name.starts_with('.')
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn rel_path(base: &Path, p: &Path) -> String {
    let rel = p.strip_prefix(base).unwrap_or(p);
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

fn sorted_entries(dir: &Path) -> Result<Vec<PathBuf>, FactsError> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(io_err(dir))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    v.sort();
    Ok(v)
}

/// All `.md` files (any case) below `dir`, skipping names that start with `_` or `.`.
/// Recursion is capped so a directory loop (symlinks) cannot overflow the stack.
fn collect_md(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) -> Result<(), FactsError> {
    if depth > MAX_FOLDER_DEPTH {
        return Ok(());
    }
    for p in sorted_entries(dir)? {
        let name = file_name(&p);
        if is_hidden(&name) {
            continue;
        }
        if p.is_dir() {
            collect_md(&p, out, depth + 1)?;
        } else if p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("md")) {
            out.push(p);
        }
    }
    Ok(())
}

const MAX_FOLDER_DEPTH: usize = 16;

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

    /// A cent of rounding and other words are settled with the newer
    /// paper's value; the other stays on the full card. A real difference
    /// beside them stays disputed.
    #[test]
    fn rounding_and_wording_are_settled_with_a_trace() {
        let facts = |rate: &str, model: &str, fee: &str| {
            [
                format!("{{key: monthly_rate, value: {rate}, unit: EUR, level: document}}"),
                format!("{{key: vehicle_model, value: \"{model}\", level: document}}"),
                format!("{{key: setup_fee, value: {fee}, unit: EUR, level: document}}"),
            ]
        };
        let make = |id: &str, f: [String; 3]| {
            let f: Vec<&str> = f.iter().map(String::as_str).collect();
            sheet(id, &[], &f)
        };
        let fb = FactBase::from_sheets(
            vec![
                make(
                    "2026-01-01-a-x",
                    facts("271.31", "Q 510 Kombi (used)", "90.00"),
                ),
                make("2026-02-01-b-x", facts("271.30", "Q 510", "95.00")),
            ],
            vec![],
        );
        let conflicts: Vec<_> = fb
            .check()
            .findings
            .into_iter()
            .filter(|f| f.kind == FindingKind::Conflict)
            .collect();
        assert_eq!(conflicts.len(), 1, "{conflicts:?}");
        assert_eq!(conflicts[0].key.as_deref(), Some("setup_fee"));
        assert_eq!(fb.subjects()[0].unresolved_conflicts, 1);
        let card = fb.card("s").unwrap();
        let get = |k: &str| card.facts.iter().find(|f| f.key == k).unwrap();
        for (key, value, also) in [
            ("monthly_rate", "271.30", "271.31"),
            ("vehicle_model", "Q 510", "Q 510 Kombi (used)"),
        ] {
            let f = get(key);
            assert!(!f.disputed && f.competing.is_empty(), "{f:?}");
            assert_eq!(f.value.to_string(), value);
            assert_eq!(f.also.len(), 1);
            assert_eq!(f.also[0].value.to_string(), also);
            assert_eq!(f.also[0].sheet, "2026-01-01-a-x");
        }
        assert!(get("setup_fee").disputed);
        let text = card.render_text();
        assert!(
            text.contains("also: 2026-01-01-a-x (document 271.31 EUR)"),
            "{text}"
        );
    }

    /// The unit that names the period is kept; a chain of cents is disputed
    /// on the card as in the check; other words are marked.
    #[test]
    fn units_chains_and_wording_on_the_card() {
        let one = |fact: &[&str]| {
            let ids = ["2026-01-01-a-x", "2026-02-01-b-x", "2026-03-01-c-x"];
            let sheets = ids.iter().zip(fact).map(|(id, f)| sheet(id, &[], &[f]));
            let fb = FactBase::from_sheets(sheets.collect(), vec![]);
            let conflicts = fb
                .check()
                .findings
                .iter()
                .filter(|f| f.kind == FindingKind::Conflict)
                .count();
            (fb.card("s").unwrap().facts[0].clone(), conflicts, fb)
        };
        let pay = |unit: &str| format!("{{key: pay, value: 90000, unit: {unit}, level: document}}");
        let (f, conflicts, _) = one(&[&pay("EUR/year"), &pay("EUR")]);
        assert_eq!((f.unit.as_deref(), conflicts), (Some("EUR/year"), 0));
        assert_eq!(f.also.len(), 1);
        assert_eq!(f.also[0].unit.as_deref(), Some("EUR/year"));
        // A note never lends its period to what a paper says.
        let user = "{key: pay, value: 90000, unit: EUR/year, level: user}";
        let (f, _, _) = one(&[user, &pay("EUR")]);
        assert_eq!(f.unit.as_deref(), Some("EUR"));
        let rate =
            |v: &str| format!("{{key: monthly_rate, value: {v}, unit: EUR, level: document}}");
        let (f, conflicts, _) = one(&[&rate("271.30"), &rate("271.32"), &rate("271.34")]);
        assert_eq!(conflicts, 1);
        assert!(f.disputed && !f.competing.is_empty(), "{f:?}");
        // The newest agrees with both, which contradict each other.
        let (f, conflicts, _) = one(&[&rate("271.30"), &rate("271.34"), &rate("271.32")]);
        assert_eq!((f.disputed, conflicts, f.competing.len()), (true, 1, 2));
        assert!(f.also.is_empty(), "named once: {f:?}");
        let (f, conflicts, _) = one(&[&rate("271.30"), &rate("271.31"), &rate("271.32")]);
        assert_eq!((f.disputed, conflicts), (false, 0));
        // Two notes that contradict each other below a paper: settled.
        let note = |v: &str| rate(v).replace("level: document", "level: user");
        let (f, _, _) = one(&[&note("250"), &note("260"), &rate("271.30")]);
        assert!(!f.disputed && f.competing.is_empty(), "{f:?}");
        let term = |v: &str| format!("{{key: exit_terms, value: \"{v}\", level: document}}");
        let (f, conflicts, fb) = one(&[&term("possible"), &term("not possible")]);
        assert_eq!((f.disputed, f.also.len(), conflicts), (false, 1, 0));
        let said = fb.reads_differently("2026-02-01-b-x");
        assert_eq!(said.len(), 1);
        assert_eq!(said[0].0, "exit_terms");
        assert_eq!(said[0].2.sheet, "2026-01-01-a-x");
    }

    #[test]
    fn a_base_without_a_sheet_holds_nothing_of_it() {
        let mut a = sheet("2026-01-01-a-x", &[], &[]);
        a.path = "v/akten/a.md".into();
        let mut b = sheet("2026-02-01-b-x", &[], &[]);
        b.path = "v/akten/b.md".into();
        let bad = Finding::structure(
            Severity::Error,
            "2026-01-01-a-x",
            "v/akten/a.md",
            Some("s"),
            None,
            "bad".into(),
        );
        let fb = FactBase::from_sheets(vec![a, b], vec![bad]);
        let without = fb.without_sheet("v/akten/a.md");
        assert_eq!(without.sheets().len(), 1);
        assert!(without.load_issues().is_empty());
        assert_eq!(fb.sheets().len(), 2);
    }

    #[test]
    fn one_deadline_on_two_sheets_counts_once() {
        let on = |id: &str, what: &str, doc_type: &str, status: Status| {
            let mut s = with_deadlines(sheet(id, &[], &[]), &[("2026-12-20", false)]);
            s.deadlines[0].what = what.into();
            s.doc_type = Some(doc_type.into());
            s.status = Some(status);
            s
        };
        let mut b = on(
            "2026-02-01-b-x",
            "Ends: minimum term",
            "letter",
            Status::Open,
        );
        b.deadlines[0].action = Some("Cancel".into());
        let fb = FactBase::from_sheets(
            vec![
                on(
                    "2026-01-01-a-x",
                    "Minimum term ends",
                    "contract",
                    Status::Superseded,
                ),
                b,
                on(
                    "2026-03-01-c-x",
                    "Rechnung fällig",
                    "rechnung",
                    Status::Open,
                ),
                on("2026-03-02-d-x", "Rechnung fällig", "invoice", Status::Open),
            ],
            vec![],
        );
        let report = fb.deadline_report(d("2026-12-04"), 30);
        // The lists hold what each paper states; the count, as every text,
        // makes one of it. Two invoices of one day stay two.
        assert_eq!(report.items.len(), 4, "{:?}", report.items);
        assert_eq!(
            report.items[1].render_line(),
            "2026-12-20 (in 16 days) [s] Ends: minimum term - Cancel (2026-02-01-b-x)"
        );
        assert_eq!(fb.card("s").unwrap().open_deadlines.len(), 4);
        assert_eq!(fb.subjects()[0].open_deadlines, 3);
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
    fn deadline_report_json_and_status() {
        let mut a = with_deadlines(sheet("2026-01-01-a-x", &[], &[]), &[("2026-12-05", false)]);
        a.status = Some(Status::Superseded);
        let bad = Finding::structure(
            Severity::Error,
            "z",
            "v/akten/z.md",
            Some("s"),
            None,
            "bad".into(),
        );
        let risk = DeadlineRisk {
            sheet: "2026-01-01-a-x".into(),
            path: "v/akten/x.md".into(),
            subject: Some("s".into()),
            reasons: vec!["sheet did not load".into()],
        };
        let fb = FactBase::from_sheets(vec![a], vec![bad]).with_deadline_risks(vec![risk]);
        let r = fb.deadline_report(d("2026-12-04"), 30);
        assert_eq!(r.sheets_with_deadline_risk.len(), 1);
        let json = serde_json::to_value(&r).unwrap();
        assert_eq!(json["as_of"], "2026-12-04");
        assert_eq!(json["within_days"], 30);
        assert_eq!(
            json["sheets_with_deadline_risk"][0]["sheet"],
            "2026-01-01-a-x"
        );
        assert_eq!(json["items"][0]["sheet_status"], "superseded");
        assert!(r.items[0].render_line().contains("[sheet superseded]"));
        assert!(
            r.render_text()
                .contains("deadlines may be missing from 1 sheet(s)")
        );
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
        let bad = sheet(
            "2026-04-01-d-x",
            &["2020-01-01-none-x", "2026-04-01-d-x"],
            &[],
        );
        let r = FactBase::from_sheets(vec![bad], vec![]).check();
        assert_eq!(r.errors(), 2);
        let r = FactBase::from_sheets(vec![a.clone(), a], vec![]).check();
        assert!(
            r.findings
                .iter()
                .any(|f| f.message.contains("duplicate sheet id"))
        );
    }

    #[test]
    fn loop_is_a_structure_error_and_visible_on_the_card() {
        let a = sheet(
            "2026-01-01-a-x",
            &["2026-02-01-b-x"],
            &["{key: k, value: 1, level: document}"],
        );
        let b = sheet(
            "2026-02-01-b-x",
            &["2026-01-01-a-x"],
            &["{key: k, value: 2, level: document}"],
        );
        let fb = FactBase::from_sheets(vec![a, b], vec![]);
        let r = fb.check();
        assert_eq!(r.exit_code(), 2);
        assert!(
            r.findings
                .iter()
                .any(|f| f.message.contains("supersession loop")
                    && f.message.contains("2026-01-01-a-x")
                    && f.message.contains("2026-02-01-b-x"))
        );
        assert!(r.findings.iter().any(|f| f.kind == FindingKind::Conflict));
        let card = fb.card("s").unwrap();
        assert_eq!(card.facts.len(), 1);
        assert!(card.facts[0].disputed);
        assert!(card.issues.iter().any(|f| f.message.contains("loop")));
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
    fn zero_sheets_is_a_warning() {
        let r = FactBase::from_sheets(vec![], vec![]).check();
        assert_eq!(r.exit_code(), 1);
        assert!(r.findings[0].message.contains("<vault>/akten/**/*.md"));
    }

    /// What earlier sheets on the winner's chain stated stays on the card:
    /// newest first, each with its sheet, a run of equal values once, an
    /// `unknown` never; a key whose value never changed has none.
    #[test]
    fn replaced_values_are_kept_where_the_value_changed() {
        let a = sheet(
            "2026-01-10-a-x",
            &[],
            &[
                "{key: premium_monthly, value: 12.90, unit: EUR, level: document}",
                "{key: coverage, value: 100, unit: EUR, level: document}",
            ],
        );
        let b = sheet(
            "2026-01-25-b-x",
            &["2026-01-10-a-x"],
            &[
                "{key: premium_monthly, value: 12.99, unit: EUR, level: document}",
                "{key: coverage, value: 100, unit: EUR, level: document}",
            ],
        );
        let c = sheet(
            "2026-03-01-c-x",
            &["2026-01-25-b-x"],
            &[
                "{key: premium_monthly, value: 12.99, unit: EUR, level: document}",
                "{key: coverage, value: unknown, level: document}",
            ],
        );
        let d = sheet(
            "2026-06-01-d-x",
            &["2026-03-01-c-x"],
            &["{key: premium_monthly, value: 13.40, unit: EUR, level: document}"],
        );
        let fb = FactBase::from_sheets(vec![a, b, c, d], vec![]);
        let card = fb.card("s").unwrap();
        let premium = card
            .facts
            .iter()
            .find(|f| f.key == "monthly_premium")
            .unwrap();
        assert_eq!(premium.value.to_string(), "13.40");
        assert_eq!(
            premium.before_text(3).as_deref(),
            Some("before: 12.99 EUR in 2026-03-01-c-x, 12.90 EUR in 2026-01-10-a-x")
        );
        assert_eq!(
            premium.before_text(1).as_deref(),
            Some("before: 12.99 EUR in 2026-03-01-c-x, ... 1 more")
        );
        let json = serde_json::to_value(premium).unwrap();
        assert_eq!(json["before"][0]["value"], "12.99");
        assert_eq!(json["before"][0]["sheet"], "2026-03-01-c-x");
        assert!(json["before"][0].get("until").is_none());
        assert!(
            card.render_text()
                .contains("; before: 12.99 EUR in 2026-03-01-c-x, 12.90 EUR in 2026-01-10-a-x]")
        );
        let coverage = card.facts.iter().find(|f| f.key == "coverage").unwrap();
        assert!(coverage.before.is_empty() && coverage.before_text(3).is_none());
        assert!(
            serde_json::to_value(coverage)
                .unwrap()
                .get("before")
                .is_none()
        );
    }

    /// A sheet off the winner's chain is never named: W stands alone and
    /// wins by level; S1 (user) is superseded by S2 (estimate), not by W.
    #[test]
    fn only_the_winners_chain_is_named() {
        let w = sheet(
            "2026-02-01-w-x",
            &[],
            &["{key: premium_monthly, value: 20.00, unit: EUR, level: document}"],
        );
        let s1 = sheet(
            "2026-01-01-s1-x",
            &[],
            &["{key: premium_monthly, value: 18.00, unit: EUR, level: user}"],
        );
        let s2 = sheet(
            "2026-03-01-s2-x",
            &["2026-01-01-s1-x"],
            &[
                "{key: premium_monthly, value: 19.00, unit: EUR, level: estimate, note: \"from the old rate\"}",
            ],
        );
        let fb = FactBase::from_sheets(vec![w, s1, s2], vec![]);
        let card = fb.card("s").unwrap();
        let f = card
            .facts
            .iter()
            .find(|f| f.key == "monthly_premium")
            .unwrap();
        assert_eq!(f.sheet, "2026-02-01-w-x");
        assert!(f.before.is_empty(), "{:?}", f.before);
        assert!(!card.render_text().contains("before:"));
    }

    #[test]
    fn card_and_subjects() {
        let a = sheet(
            "2026-01-01-a-x",
            &[],
            &[
                "{key: leasingrate, value: 498.00, unit: EUR, level: document}",
                "{key: ends, value: 2027-01-16, level: user}",
            ],
        );
        let b = with_deadlines(
            sheet(
                "2026-02-01-b-x",
                &["2026-01-01-a-x"],
                &[
                    "{key: leasingrate, value: 512.40, unit: EUR, level: document, note: \"page 2\"}",
                    "{key: ends, value: 2027-01-17, level: document}",
                ],
            ),
            &[("2026-12-01", false)],
        );
        let fb = FactBase::from_sheets(vec![a, b], vec![]);
        let card = fb.card("s").unwrap();
        assert_eq!(card.facts.len(), 2);
        let rate = card.facts.iter().find(|f| f.key == "monthly_rate").unwrap();
        assert_eq!(rate.written_as.as_deref(), Some("leasingrate"));
        assert_eq!(rate.sheet, "2026-02-01-b-x");
        assert_eq!(rate.value.to_string(), "512.40");
        assert_eq!(rate.note.as_deref(), Some("page 2"));
        assert!(rate.reviewed && !rate.disputed);
        assert_eq!(rate.status, Some(Status::Open));
        assert_eq!(card.open_deadlines.len(), 1);
        assert_eq!(card.sheets.len(), 2);
        assert!(card.conflicts.is_empty() && card.issues.is_empty());
        assert!(card.render_text().contains("monthly_rate = 512.40 EUR"));
        assert!(
            card.render_text()
                .contains("; written as leasingrate; before: 498.00 EUR in 2026-01-01-a-x]")
        );
        let json = serde_json::to_value(&card).unwrap();
        assert_eq!(json["facts"][1]["kind"], "number");
        assert_eq!(json["facts"][1]["value"], "512.40");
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
                subs[0].unresolved_conflicts,
                subs[0].issues
            ),
            (2, 1, 0, 0)
        );
    }

    #[test]
    fn supersession_beats_date_and_same_dates_show_both() {
        let invoice = |id: &str, sup: &[&str], total: &str| {
            let mut s = sheet(
                id,
                sup,
                &[&format!(
                    "{{key: invoice_total, value: {total}, unit: EUR, level: document}}"
                )],
            );
            s.doc_type = Some("invoice".into());
            s
        };
        // The correction is dated earlier than the invoice it replaces.
        let fb = FactBase::from_sheets(
            vec![
                invoice("2026-03-10-invoice-x", &[], "80.00"),
                invoice(
                    "2026-03-01-correction-x",
                    &["2026-03-10-invoice-x"],
                    "75.00",
                ),
                invoice("2026-02-01-invoice-x", &[], "70.00"),
            ],
            vec![],
        );
        let card = fb.card("s").unwrap();
        let t = &card.facts[0];
        assert_eq!(
            (t.sheet.as_str(), t.value.to_string().as_str()),
            ("2026-03-01-correction-x", "75.00")
        );
        assert!(t.same_date.is_empty());
        let earlier: Vec<&str> = t.earlier.iter().map(|e| e.sheet.as_str()).collect();
        assert_eq!(earlier, ["2026-03-10-invoice-x", "2026-02-01-invoice-x"]);
        // Two documents of one date, different values, no supersession: both shown.
        let fb = FactBase::from_sheets(
            vec![
                invoice("2026-03-10-invoice-a", &[], "80.00"),
                invoice("2026-03-10-invoice-b", &[], "81.00"),
                invoice("2026-03-10-invoice-c", &[], "80.00"),
            ],
            vec![],
        );
        let card = fb.card("s").unwrap();
        let t = &card.facts[0];
        assert_eq!(t.same_date.len(), 1, "{t:?}");
        let other = if t.sheet == "2026-03-10-invoice-b" {
            "80.00"
        } else {
            "81.00"
        };
        assert_eq!(t.same_date[0].value.to_string(), other);
        let text = card.render_text();
        assert!(text.contains("      same date: invoice_total = "), "{text}");
        let json = serde_json::to_value(&card).unwrap();
        assert_eq!(json["facts"][0]["same_date"].as_array().unwrap().len(), 1);
        let r = fb.check();
        let notes: Vec<&Finding> = r
            .findings
            .iter()
            .filter(|f| f.kind == FindingKind::Scope)
            .collect();
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert_eq!(notes[0].severity, Severity::Info);
        assert!(
            notes[0]
                .message
                .contains("both dated 2026-03-10; both are shown"),
            "{}",
            notes[0].message
        );
    }

    #[test]
    fn twelve_invoices_give_one_total_and_no_conflict() {
        let mut sheets = vec![sheet(
            "2026-01-01-contract-x",
            &[],
            &["{key: monthly_cost, value: 49.99, unit: EUR, level: document}"],
        )];
        for m in 1..=12 {
            let mut s = sheet(
                &format!("2026-{m:02}-15-invoice-x"),
                &[],
                &[
                    &format!(
                        "{{key: invoice_total, value: {}.{m:02}, unit: EUR, level: document}}",
                        48 + m % 3
                    ),
                    &format!("{{key: due_date, value: 2026-{m:02}-28, level: document}}"),
                ],
            );
            s.doc_type = Some("invoice".into());
            sheets.push(s);
        }
        let fb = FactBase::from_sheets(sheets, vec![]);
        let r = fb.check();
        assert!(
            r.findings.iter().all(|f| f.kind != FindingKind::Conflict),
            "{:?}",
            r.findings
        );
        assert_eq!(fb.subjects()[0].unresolved_conflicts, 0);
        let card = fb.card("s").unwrap();
        assert!(card.conflicts.is_empty());
        let total = card
            .facts
            .iter()
            .find(|f| f.key == "invoice_total")
            .unwrap();
        assert_eq!(total.sheet, "2026-12-15-invoice-x");
        assert_eq!(total.value.to_string(), "48.12");
        assert_eq!(total.scope, Scope::Document);
        assert!(!total.disputed && total.competing.is_empty());
        assert_eq!(total.earlier.len(), 11);
        assert_eq!(total.earlier[0].sheet, "2026-11-15-invoice-x");
        let text = card.render_text();
        assert_eq!(text.matches("invoice_total = ").count(), 1, "{text}");
        assert!(text.contains("invoice_total = 48.12 EUR"), "{text}");
        assert!(!text.contains("50.11"), "{text}");
        let json = serde_json::to_value(&card).unwrap();
        let jt = json["facts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["key"] == "invoice_total")
            .unwrap();
        assert_eq!(jt["scope"], "document");
        assert_eq!(jt["earlier"].as_array().unwrap().len(), 11);
        assert_eq!(jt["earlier"][0]["value"], "50.11");
        assert_eq!(jt["earlier"][0]["sheet"], "2026-11-15-invoice-x");
        // A standing key keeps its card entry unchanged.
        let cost = card.facts.iter().find(|f| f.key == "monthly_cost").unwrap();
        assert_eq!(cost.scope, Scope::Subject);
        assert!(cost.earlier.is_empty());
        assert!(serde_json::to_value(cost).unwrap().get("earlier").is_none());
        println!("{text}");
    }

    #[test]
    fn card_disputed_fact_carries_competing_values() {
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
        let f = &card.facts[0];
        assert_eq!(f.sheet, "2026-02-01-b-x");
        assert!(f.disputed);
        assert_eq!(f.competing.len(), 1);
        assert_eq!(f.competing[0].sheet, "2026-01-01-a-x");
        let json = serde_json::to_value(&card).unwrap();
        assert_eq!(json["facts"][0]["disputed"], true);
        assert_eq!(json["facts"][0]["competing"][0]["value"], "1");
        assert_eq!(fb.subjects()[0].unresolved_conflicts, 1);
        assert!(card.render_text().contains("DISPUTED"));
    }

    #[test]
    fn card_newer_unknown_and_refs() {
        let mut a = sheet(
            "2026-01-01-a-x",
            &[],
            &["{key: k, value: 5, level: document}"],
        );
        a.refs.insert("contract_no".into(), "004711".into());
        let mut b = sheet(
            "2026-02-01-b-x",
            &["2026-01-01-a-x"],
            &["{key: k, value: unknown, level: document}"],
        );
        b.refs.insert("plate".into(), "XX-AB 1".into());
        let fb = FactBase::from_sheets(vec![a, b], vec![]);
        let card = fb.card("s").unwrap();
        assert_eq!(card.facts[0].value, Value::Number(5.into()));
        assert_eq!(
            card.facts[0].newer_unknown.as_deref(),
            Some("2026-02-01-b-x")
        );
        assert_eq!(card.refs.len(), 2);
        assert_eq!(card.refs[0].key, "contract_no");
        assert_eq!(card.refs[0].value, "004711");
        assert_eq!(card.refs[0].sheet, "2026-01-01-a-x");
        assert!(
            fb.check()
                .findings
                .iter()
                .any(|f| f.kind == FindingKind::UnknownReplaces)
        );
    }

    #[test]
    fn unreadable_subject_is_distinct_from_unknown() {
        let issue = Finding::structure(
            Severity::Error,
            "z",
            "v/akten/z.md",
            Some("lost"),
            None,
            "bad yaml".into(),
        );
        let fb = FactBase::from_sheets(vec![], vec![issue]);
        match fb.card("lost") {
            Err(FactsError::SubjectUnreadable { subject, issues }) => {
                assert_eq!(subject, "lost");
                assert_eq!(issues.len(), 1);
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            fb.card("other"),
            Err(FactsError::UnknownSubject(_))
        ));
        let subs = fb.subjects();
        assert_eq!(
            (subs[0].subject.as_str(), subs[0].sheets, subs[0].issues),
            ("lost", 0, 1)
        );
    }

    #[test]
    fn load_missing_folder_errors() {
        let r = FactBase::load(Path::new("definitely/not/here"), &Config::default());
        assert!(matches!(r, Err(FactsError::NotFound(_))));
    }

    fn write(dir: &Path, rel: &str, text: &str) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    fn sheet_text(id: &str, subject: &str, rate: &str) -> String {
        format!(
            "---\nid: {id}\ntitle: T\nvault: V\ntype: letter\nsubject: {subject}\ncounterparty: C\ndoc_date: {}\nsource: x\nstatus: open\nreviewed: 2026-01-01\nfacts:\n  - {{key: score, value: {rate}, level: document}}\n---\n",
            &id[..10]
        )
    }

    #[test]
    fn custom_sheets_dir_case_insensitive_ext_and_subfolders() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write(
            root,
            "a/papiere/2026-01-01-x-one.MD",
            &sheet_text("2026-01-01-x-one", "s1", "1").replace("vault: V", "vault: a"),
        );
        write(
            root,
            "a/papiere/2026/2026-02-01-x-two.md",
            &sheet_text("2026-02-01-x-two", "s1", "2").replace("vault: V", "vault: a"),
        );
        write(root, "a/papiere/_draft/2026-03-01-x-skip.md", "garbage");
        write(root, "a/papiere/notes.txt", "garbage");
        write(root, "a/akten/2026-04-01-x-wrong.md", "garbage");
        write(root, "_europenny/x.md", "garbage");
        // A second vault with the same subject: one subject over two vaults.
        write(
            root,
            "b/papiere/2026-05-01-x-three.md",
            &sheet_text("2026-05-01-x-three", "s1", "3").replace("vault: V", "vault: b"),
        );
        let cfg = Config::default().with_sheets_dir("papiere");
        let fb = FactBase::load(root, &cfg).unwrap();
        let mut ids: Vec<&str> = fb.sheets().iter().map(|s| s.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(
            ids,
            ["2026-01-01-x-one", "2026-02-01-x-two", "2026-05-01-x-three"]
        );
        assert!(fb.load_issues().is_empty(), "{:?}", fb.load_issues());
        assert!(
            fb.sheets()
                .iter()
                .any(|s| s.path == "a/papiere/2026/2026-02-01-x-two.md")
        );
        let card = fb.card("s1").unwrap();
        assert_eq!(card.sheets.len(), 3);
        assert_eq!(card.conflicts.len(), 3);
        assert_eq!(fb.subjects().len(), 1);
        // Default folder name finds nothing here: warning, not all clear.
        let empty = FactBase::load(root, &Config::default()).unwrap();
        // a/akten holds one garbage file, so there is an error as well; the tree must not claim "clean".
        assert_eq!(empty.check().exit_code(), 2);
        let empty_dir = tempfile::tempdir().unwrap();
        let r = FactBase::load(empty_dir.path(), &Config::default())
            .unwrap()
            .check();
        assert_eq!(r.exit_code(), 1);
        assert!(r.render_text().contains("no sheets found"));
    }

    #[test]
    fn originals_missing_and_changed() {
        let tmp = tempfile::tempdir().unwrap();
        let content = b"synthetic letter";
        write(
            tmp.path(),
            "a/akten/2026-01-01-x-one.jpg",
            "synthetic letter",
        );
        let good = crate::hash::sha256_hex(content);
        let text = sheet_text("2026-01-01-x-one", "s1", "1")
            .replace("vault: V", "vault: a")
            .replace(
                "status: open\n",
                &format!(
                    "status: open\noriginals:\n  - {{file: a/akten/2026-01-01-x-one.jpg, sha256: {good}}}\n  - {{file: a/akten/gone.pdf, sha256: {good}}}\n"
                ),
            );
        write(tmp.path(), "a/akten/2026-01-01-x-one.md", &text);
        let fb = FactBase::load(tmp.path(), &Config::default()).unwrap();
        assert_eq!(fb.data_dir(), Some(tmp.path()));
        let quick = fb.check_originals(false);
        assert_eq!(quick.len(), 1);
        assert!(quick[0].message.contains("`a/akten/gone.pdf` is missing"));
        assert_eq!(quick[0].kind, FindingKind::Original);
        assert!(fb.check_originals(true).len() == 1);
        write(tmp.path(), "a/akten/2026-01-01-x-one.jpg", "changed");
        let full = fb.check_originals(true);
        assert!(
            full.iter()
                .any(|f| f.message.contains("changed after filing")),
            "{full:?}"
        );
        let mut r = fb.check();
        assert_eq!(r.exit_code(), 0);
        r.add_findings(full);
        assert_eq!(r.exit_code(), 1);
        assert!(
            FactBase::from_sheets(vec![], vec![])
                .check_originals(true)
                .is_empty()
        );
    }

    #[test]
    fn insert_parsed_adds_sheet_issues_and_risks() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "a/akten/2026-01-01-x-one.md",
            &sheet_text("2026-01-01-x-one", "s1", "1").replace("vault: V", "vault: a"),
        );
        let mut fb = FactBase::load(tmp.path(), &Config::default()).unwrap();
        let draft = sheet_text("2026-02-01-x-two", "s1", "2")
            .replace("vault: V", "vault: a")
            .replace("facts:", "deadline: x\nfacts:");
        let loc = Location {
            vault: "a",
            file_stem: "2026-02-01-x-two",
            rel_path: "a/akten/2026-02-01-x-two.md",
        };
        fb.insert_parsed(parse_sheet(&draft, &loc, &Config::default()), loc.rel_path);
        assert_eq!(fb.sheets().len(), 2);
        assert_eq!(fb.deadline_risks().len(), 1);
        assert!(
            fb.check()
                .findings
                .iter()
                .any(|f| f.kind == FindingKind::Conflict)
        );
        fb.insert_parsed(
            parse_sheet("garbage", &loc, &Config::default()),
            loc.rel_path,
        );
        assert_eq!(fb.sheets().len(), 2);
        assert_eq!(fb.deadline_risks().len(), 2);
    }

    #[test]
    fn lenient_load_keeps_deadlines_of_a_sheet_with_a_bad_header() {
        let tmp = tempfile::tempdir().unwrap();
        let text = "---\nid: 2026-01-01-x-one\ntitle: T\nvault: a\ntype: letter\nsubject: s1\ncounterparty: C\ndoc_date: 2026-01-01\nsource: x\nstatus: Gone\nreviewed: 2026-01-01\nfacts: []\ndeadlines:\n  - {date: 2026-12-10, what: Pay}\n---\n";
        write(tmp.path(), "a/akten/2026-01-01-x-one.md", text);
        let fb = FactBase::load(tmp.path(), &Config::default()).unwrap();
        let r = fb.deadline_report(d("2026-12-04"), 30);
        assert_eq!(r.items.len(), 1);
        assert!(r.sheets_with_deadline_risk.is_empty());
        let card = fb.card("s1").unwrap();
        assert_eq!(card.issues.len(), 1);
        assert_eq!(fb.subjects()[0].issues, 1);
    }

    #[test]
    fn data_folder_vocabulary_is_used_and_errors_are_findings() {
        use crate::vocab::KeyReading;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let sheet = |id: &str, key: &str, value: &str| {
            format!(
                "---\nid: {id}\ntitle: T\nvault: a\ntype: letter\nsubject: s1\nsubject_type: lease\ncounterparty: C\ndoc_date: {}\nsource: x\nstatus: open\nreviewed: 2026-01-01\nfacts:\n  - {{key: {key}, value: {value}, unit: EUR, level: document}}\n---\n",
                &id[..10]
            )
        };
        write(
            root,
            "a/akten/2026-01-01-x-one.md",
            &sheet("2026-01-01-x-one", "rate_pm", "498.00"),
        );
        write(
            root,
            "a/akten/2026-02-01-x-two.md",
            &sheet("2026-02-01-x-two", "monthly_rate", "512.40"),
        );
        // Standard vocabulary: `rate_pm` is unknown, so nothing conflicts.
        let fb = FactBase::load(root, &Config::default()).unwrap();
        assert_eq!(fb.subject_type("s1").as_deref(), Some("lease"));
        assert_eq!(fb.read_key("s1", "rate_pm"), KeyReading::Unknown);
        assert_eq!(fb.canonical_key("s1", "rate_pm"), "rate_pm");
        assert_eq!(fb.canonical_key("s1", "leasingrate"), "monthly_rate");
        assert_eq!(fb.subject_type("nope"), None);
        assert_eq!(fb.check().exit_code(), 0);
        // The data folder adds the alias: now the two sheets conflict.
        write(
            root,
            "_europenny/vocab.toml",
            "[keys]\nmonthly_rate = { aliases = [\"rate_pm\"] }\n",
        );
        let fb = FactBase::load(root, &Config::default()).unwrap();
        assert!(
            fb.vocabulary()
                .sources()
                .iter()
                .any(|s| s == USER_VOCAB_FILE)
        );
        let r = fb.check();
        assert_eq!(r.exit_code(), 2);
        assert!(
            r.findings.iter().any(
                |f| f.kind == FindingKind::Conflict && f.key.as_deref() == Some("monthly_rate")
            )
        );
        assert_eq!(fb.card("s1").unwrap().facts.len(), 1);
        // With an empty vocabulary nothing is read as an alias.
        let plain = fb.clone().with_vocabulary(Vocabulary::empty());
        assert_eq!(plain.card("s1").unwrap().facts.len(), 2);
        // A malformed file: an error finding naming file and line; the standard set still applies.
        write(
            root,
            "_europenny/vocab.toml",
            "[keys]\nmonthly_rate = { aliases = [\"rate_pm\"\n",
        );
        let fb = FactBase::load(root, &Config::default()).unwrap();
        let r = fb.check();
        let e = r
            .findings
            .iter()
            .find(|f| f.path.as_deref() == Some(USER_VOCAB_FILE))
            .expect("vocab error");
        assert_eq!(e.severity, Severity::Error);
        assert!(
            e.message
                .starts_with("vocabulary file _europenny/vocab.toml, line 2: "),
            "{}",
            e.message
        );
        assert!(
            e.message
                .ends_with("the standard vocabulary is used until it is fixed")
        );
        assert_eq!(
            fb.read_key("s1", "leasingrate"),
            KeyReading::Alias {
                canonical: "monthly_rate".into()
            }
        );
        assert_eq!(fb.load_state(), LoadState::Ok);
    }
}
