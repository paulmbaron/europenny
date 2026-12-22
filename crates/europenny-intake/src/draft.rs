//! Check a drafted fact sheet before anything is written: its structure as
//! `europenny facts check` sees it, and what it would do to the existing base.
//!
//! The draft is parsed by the facts crate's parser and added in memory to
//! the base the real loader read; the integrity check then runs on that
//! base. Nothing here re-implements the rules.

use std::fmt::Write as _;
use std::path::Path;

use chrono::NaiveDate;
use europenny_facts::matching::{same_party, similar_party};
use europenny_facts::{
    FactBase, Finding, FindingKind, KeyReading, Location, Reviewed, Severity, Sheet, Side,
    parse_sheet,
};
use serde::Serialize;

use crate::config::IntakeConfig;
use crate::safety::{canonical_inside, check_id, check_vault, plain_segments};
use crate::suggest::{SubjectMatch, suggest_subjects};

/// A problem the intake finds beyond the schema rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub severity: Severity,
    /// Stable name: `no_id`, `bad_id`, `id_exists`, `no_vault`, `bad_vault`,
    /// `new_vault`, `originals_given`, `reviewed_given`, `new_subject_similar`,
    /// `counterparty_differs`, `past_deadline`, `supersedes_other_subject`,
    /// `bad_source`, `read_missing`, `full_not_full`, `pages_differ`,
    /// `pages_unknown`, `pages_missing`, `full_unclear`, `more_missing`,
    /// `more_unverifiable`, `sheet_pointer`.
    pub code: &'static str,
    pub message: String,
}

impl Problem {
    fn error(code: &'static str, message: String) -> Self {
        Problem {
            severity: Severity::Error,
            code,
            message,
        }
    }
    fn warning(code: &'static str, message: String) -> Self {
        Problem {
            severity: Severity::Warning,
            code,
            message,
        }
    }
}

/// The result of checking a draft. Errors (structure errors and problems at
/// error level) make `sheet_write` refuse; everything else is information
/// that must reach the person.
#[derive(Debug, Clone, Serialize)]
pub struct DraftCheck {
    pub id: Option<String>,
    pub subject: Option<String>,
    pub vault: Option<String>,
    /// Where the sheet would be written, relative to the data folder.
    pub path: Option<String>,
    /// Structure errors and warnings exactly as `europenny facts check` gives them.
    pub structure: Vec<Finding>,
    /// Equal-level disagreements with existing facts: the person decides.
    pub conflicts: Vec<Finding>,
    /// Existing lower-level facts this draft overrides.
    pub beats: Vec<Finding>,
    /// Existing higher-level facts that override this draft's.
    pub beaten_by: Vec<Finding>,
    /// Unit warnings and `unknown` replacing a known value.
    pub other_effects: Vec<Finding>,
    /// Texts that read differently from another sheet's: whether they mean
    /// the same is for the session to judge.
    pub reads_differently: Vec<String>,
    /// Existing conflicts that this draft settles (by superseding a sheet).
    pub resolves: Vec<Finding>,
    pub problems: Vec<Problem>,
    /// Vocabulary findings on this draft: aliases and kind mismatches
    /// (warnings), unknown keys, type names and possible duplicates (information).
    pub vocabulary: Vec<Finding>,
    /// Keys of the draft written as an alias, with the key they are read as.
    /// The sheet keeps the key as written.
    pub read_as: Vec<KeyRead>,
    pub subject_is_new: bool,
    /// Existing subjects that may be meant (for a new subject key).
    pub similar_subjects: Vec<SubjectMatch>,
    /// The parsed draft, when its YAML was readable.
    #[serde(skip)]
    pub sheet: Option<Sheet>,
    /// The base with the draft added, for further checks (the bank cross-check).
    #[serde(skip)]
    pub base: FactBase,
}

/// A key written as an alias and the canonical key it is read as.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeyRead {
    pub written: String,
    pub canonical: String,
}

fn is_vocabulary(k: FindingKind) -> bool {
    matches!(
        k,
        FindingKind::Alias
            | FindingKind::UnknownKey
            | FindingKind::PossibleDuplicate
            | FindingKind::KindMismatch
            | FindingKind::SubjectType
            | FindingKind::TypeName
            | FindingKind::Scope
    )
}

fn is_effect(k: FindingKind) -> bool {
    matches!(
        k,
        FindingKind::Conflict
            | FindingKind::LevelResolved
            | FindingKind::UnknownReplaces
            | FindingKind::UnitMissing
    )
}

fn involves(f: &Finding, id: &str) -> bool {
    f.a.as_ref().is_some_and(|s| s.sheet == id) || f.b.as_ref().is_some_and(|s| s.sheet == id)
}

fn same_finding(a: &Finding, b: &Finding) -> bool {
    a.kind == b.kind && a.key == b.key && a.subject == b.subject && a.a == b.a && a.b == b.b
}

/// A `source` entry that is a path must stay inside the data folder. An
/// entry with a scheme (`mail:`, `https:`, ...) or a single word passes;
/// `file:` URLs, absolute paths, drive letters, `..` and links leading out
/// are refused.
pub(crate) fn source_inside(data_dir: &Path, source: &str) -> Result<(), String> {
    let s = source.trim();
    let scheme = s
        .split_once(':')
        .map(|(a, _)| a)
        .filter(|a| {
            a.len() >= 2
                && a.starts_with(|c: char| c.is_ascii_alphabetic())
                && a.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        })
        .map(str::to_ascii_lowercase);
    match scheme.as_deref() {
        Some("file") => {
            return Err(format!(
                "source `{s}` is a file URL; give the path relative to the data folder"
            ));
        }
        Some(_) => return Ok(()),
        None => {}
    }
    if !s.contains(['/', '\\', ':']) && s != ".." && !s.starts_with('~') {
        return Ok(());
    }
    let segs = plain_segments(s).map_err(|e| {
        format!("source `{s}` points outside the data folder ({e}); give a path inside it or a reference such as mail:<id>")
    })?;
    let abs = segs.iter().fold(data_dir.to_path_buf(), |p, x| p.join(x));
    if std::fs::symlink_metadata(&abs).is_ok() {
        let root = std::fs::canonicalize(data_dir).map_err(|e| e.to_string())?;
        canonical_inside(&root, &abs)
            .map_err(|_| format!("source `{s}` leads outside the data folder through a link"))?;
    }
    Ok(())
}

/// The draft's `id` and the vault to write to: the argument when given,
/// else the draft's `vault`. `None` where the draft does not say.
pub(crate) fn draft_id_vault(
    cfg: &IntakeConfig,
    text: &str,
    vault: Option<&str>,
) -> (Option<String>, Option<String>) {
    let probe = parse_sheet(
        text,
        &Location {
            vault: "",
            file_stem: "",
            rel_path: "",
        },
        &cfg.facts,
    );
    let field = |f: fn(&Sheet) -> &String| {
        probe
            .sheet
            .as_ref()
            .map(|s| f(s).trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let id = field(|s| &s.id);
    let vault = vault
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .or_else(|| field(|s| &s.vault));
    (id, vault)
}

/// Check `text` as a draft for `vault` (default: the draft's own `vault`)
/// against `base`. `today` decides which deadlines are already past.
pub fn check_draft(
    cfg: &IntakeConfig,
    base: &FactBase,
    text: &str,
    vault: Option<&str>,
    today: NaiveDate,
) -> DraftCheck {
    check_text(cfg, base, text, vault, today, false)
}

/// The check; `prepared` marks a text whose `originals` europenny filled itself.
pub(crate) fn check_text(
    cfg: &IntakeConfig,
    base: &FactBase,
    text: &str,
    vault: Option<&str>,
    today: NaiveDate,
    prepared: bool,
) -> DraftCheck {
    let (id, vault) = draft_id_vault(cfg, text, vault);
    let stem = id.clone().unwrap_or_else(|| "draft".to_string());
    let vault_name = vault.clone().unwrap_or_default();
    let rel = format!("{vault_name}/{}/{stem}.md", cfg.facts.sheets_dir());
    let loc = Location {
        vault: &vault_name,
        file_stem: &stem,
        rel_path: &rel,
    };
    let parsed = parse_sheet(text, &loc, &cfg.facts);
    let sheet = parsed.sheet.clone();
    let mut check = DraftCheck {
        id: id.clone(),
        subject: sheet.as_ref().map(|s| s.subject.clone()),
        vault: vault.clone(),
        path: Some(rel.clone()),
        structure: Vec::new(),
        conflicts: Vec::new(),
        reads_differently: Vec::new(),
        beats: Vec::new(),
        beaten_by: Vec::new(),
        other_effects: Vec::new(),
        resolves: Vec::new(),
        problems: Vec::new(),
        vocabulary: Vec::new(),
        read_as: Vec::new(),
        subject_is_new: false,
        similar_subjects: Vec::new(),
        sheet: sheet.clone(),
        base: base.clone(),
    };

    // Problems with id, vault and the fields europenny fills itself.
    match &id {
        None => check.problems.push(Problem::error(
            "no_id",
            "the draft has no `id`; use YYYY-MM-DD-<counterparty>-<what>".into(),
        )),
        Some(i) => {
            if let Err(e) = check_id(i) {
                check.problems.push(Problem::error("bad_id", e));
            }
            if let Some(s) = base.sheets().iter().find(|s| &s.id == i) {
                let how = if s.reviewed.is_reviewed()
                    || crate::correct::was_reviewed(&cfg.data_dir, i)
                {
                    "; it is or was reviewed and is never overwritten: choose another id, and name this one in `supersedes` when the new sheet replaces it"
                } else if cfg.outside_originals && s.path == rel {
                    "; for another paper choose another id; to correct this unreviewed sheet write it again with the same id and vault, no originals and no `source`"
                } else if cfg.outside_originals {
                    "; choose another id, and name this one in `supersedes` when the new sheet replaces it (a sheet is corrected in place only as <vault>/<sheets folder>/<id>.md)"
                } else {
                    "; choose another id"
                };
                check.problems.push(Problem::error(
                    "id_exists",
                    format!("the id `{i}` is already used by {}{how}", s.path),
                ));
            } else if base.load_issues().iter().any(|f| &f.sheet == i) {
                check.problems.push(Problem::error(
                    "id_exists",
                    format!("a sheet file named `{i}` exists but does not load; choose another id"),
                ));
            }
        }
    }
    match &vault {
        None => check.problems.push(Problem::error(
            "no_vault",
            "no vault: give `vault` in the draft (a folder of the data folder)".into(),
        )),
        Some(v) => match check_vault(v, &cfg.inbox_dir) {
            Err(e) => check.problems.push(Problem::error("bad_vault", e)),
            Ok(()) => {
                let dir = cfg.data_dir.join(v);
                if dir.exists() && !dir.is_dir() {
                    check.problems.push(Problem::error(
                        "bad_vault",
                        format!("`{v}` in the data folder is a file, not a vault folder"),
                    ));
                } else if !dir.exists() {
                    check.problems.push(Problem::warning(
                        "new_vault",
                        format!("the vault `{v}` does not exist yet; writing creates it only when asked to (new_vault)"),
                    ));
                }
            }
        },
    }
    if let Some(i) = &id
        && !check
            .problems
            .iter()
            .any(|p| p.code == "id_exists" || p.code == "bad_vault" || p.code == "bad_id")
        && vault.is_some()
        && cfg.data_dir.join(&rel).exists()
    {
        check.problems.push(Problem::error(
            "id_exists",
            format!("{rel} already exists; choose another id for `{i}`"),
        ));
    }
    if !prepared && europenny_facts::edit::header_has(text, "originals").unwrap_or(false) {
        check.problems.push(Problem::error(
            "originals_given",
            "remove the `originals` field: europenny fills it when it files the originals".into(),
        ));
    }

    let Some(sheet) = sheet else {
        check.structure = parsed.issues;
        return check;
    };
    if let Reviewed::On(d) = sheet.reviewed {
        check.problems.push(Problem::warning(
            "reviewed_given",
            format!("the draft says reviewed: {d}; writing sets reviewed: false - only the person's ok after writing marks it reviewed"),
        ));
    }
    for s in &sheet.source {
        if let Err(e) = source_inside(&cfg.data_dir, s) {
            check.problems.push(Problem::error("bad_source", e));
        }
    }
    // A new sheet says how much of its document was read; a stored one
    // without `read` is interpreted from `pages_seen`, never refused.
    if sheet.read.is_none() && !europenny_facts::edit::header_has(text, "read").unwrap_or(false) {
        check
            .problems
            .push(crate::read_check::read_missing("document"));
    }
    // A sheet records what was read from its document: a file nobody
    // read for content is an index entry, not a sheet.
    if sheet
        .read
        .as_ref()
        .is_some_and(|r| r.extent == europenny_facts::Extent::Pointer)
    {
        check.problems.push(Problem::error(
            "sheet_pointer",
            "read.extent is pointer, but a sheet records what you read from the document: read it (full or partial with parts), or describe the unread file with index_write instead".to_string(),
        ));
    }

    // The draft in the real base.
    let before = base.check();
    let mut augmented = base.clone();
    augmented.insert_parsed(parsed, &rel);
    let after = augmented.check_with_aliases();
    let me = sheet.id.as_str();
    for f in &after.findings {
        if f.kind == FindingKind::Structure {
            let mine = f.path.as_deref() == Some(rel.as_str())
                || (f.message.contains("supersession loop") && f.message.contains(me));
            // A taken id is said once, by the `id_exists` problem.
            let said = f.message.starts_with("duplicate sheet id")
                && check.problems.iter().any(|p| p.code == "id_exists");
            if mine && !said {
                check.structure.push(f.clone());
            }
        } else if is_vocabulary(f.kind) {
            // The subject type warning sits on the latest sheet; it concerns
            // the draft whenever the draft gives a subject type.
            let concerns = f.sheet == me
                || involves(f, me)
                || (f.kind == FindingKind::SubjectType
                    && sheet.subject_type.is_some()
                    && f.subject.as_deref() == Some(sheet.subject.as_str()));
            if concerns {
                check.vocabulary.push(f.clone());
            }
        } else if is_effect(f.kind) && involves(f, me) {
            match f.kind {
                FindingKind::Conflict => check.conflicts.push(f.clone()),
                FindingKind::LevelResolved => {
                    if f.a.as_ref().is_some_and(|s| s.sheet == me) {
                        check.beats.push(f.clone());
                    } else {
                        check.beaten_by.push(f.clone());
                    }
                }
                _ => check.other_effects.push(f.clone()),
            }
        }
    }
    let stype = augmented.subject_type(&sheet.subject);
    for f in &sheet.facts {
        if let KeyReading::Alias { canonical } =
            augmented.vocabulary().read_key(&f.key, stype.as_deref())
            && !check.read_as.iter().any(|r| r.written == f.key)
        {
            check.read_as.push(KeyRead {
                written: f.key.clone(),
                canonical,
            });
        }
    }
    check.reads_differently = augmented
        .reads_differently(me)
        .into_iter()
        .map(|(key, mine, other)| {
            let short = |s: &Side| cut_text(&side_text(s), TEXT_CHARS);
            europenny_facts::one_line(&format!(
                "{key}: reads differently from {}: \"{}\" here, \"{}\" there - same meaning?",
                other.sheet,
                short(&mine),
                short(&other)
            ))
        })
        .collect();
    check.resolves = before
        .findings
        .iter()
        .filter(|f| f.kind == FindingKind::Conflict && f.subject.as_deref() == Some(&sheet.subject))
        .filter(|f| !after.findings.iter().any(|g| same_finding(f, g)))
        .cloned()
        .collect();

    // Subject: new, similar to an existing one, or with another sender.
    let existing: Vec<&Sheet> = base
        .sheets()
        .iter()
        .filter(|s| s.subject == sheet.subject)
        .collect();
    let refs: Vec<String> = sheet.refs.values().cloned().collect();
    if existing.is_empty() {
        check.subject_is_new = true;
        check.similar_subjects =
            suggest_subjects(base, &sheet.counterparty, &refs, Some(&sheet.subject));
        if !check.similar_subjects.is_empty() {
            let list: Vec<String> = check
                .similar_subjects
                .iter()
                .map(|m| format!("{} ({})", m.subject, m.reasons.join(", ")))
                .collect();
            check.problems.push(Problem::warning(
                "new_subject_similar",
                format!(
                    "the subject `{}` is new, but an existing subject looks like the same matter: {}; reuse that key if it is",
                    sheet.subject,
                    list.join("; ")
                ),
            ));
        }
    } else if !sheet.counterparty.trim().is_empty() {
        let theirs: Vec<&str> = existing
            .iter()
            .map(|s| s.counterparty.as_str())
            .filter(|c| !c.trim().is_empty())
            .collect();
        let fits = theirs
            .iter()
            .any(|c| same_party(c, &sheet.counterparty) || similar_party(c, &sheet.counterparty));
        if !theirs.is_empty() && !fits {
            let mut names: Vec<&str> = theirs.clone();
            names.sort_unstable();
            names.dedup();
            check.problems.push(Problem::warning(
                "counterparty_differs",
                format!(
                    "the other sheets of `{}` name {}, this draft {}; check that the subject is right",
                    sheet.subject,
                    names.join(", "),
                    sheet.counterparty
                ),
            ));
            check.similar_subjects = suggest_subjects(base, &sheet.counterparty, &refs, None)
                .into_iter()
                .filter(|m| m.subject != sheet.subject)
                .collect();
        }
    }
    for t in &sheet.supersedes {
        if let Some(other) = base.sheets().iter().find(|s| &s.id == t)
            && other.subject != sheet.subject
        {
            check.problems.push(Problem::warning(
                "supersedes_other_subject",
                format!(
                    "supersedes `{t}`, which belongs to subject `{}`; supersession settles facts only within one subject",
                    other.subject
                ),
            ));
        }
    }
    for d in sheet.deadlines.iter().filter(|d| !d.done && d.date < today) {
        check.problems.push(Problem::warning(
            "past_deadline",
            format!(
                "deadline {} ({}) is {} days past; it will show as OVERDUE - if it was dealt with, set done: true",
                d.date,
                d.what,
                (today - d.date).num_days()
            ),
        ));
    }
    check.base = augmented;
    check
}

/// `1 conflict`, `2 conflicts`.
fn count(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

/// Most entries one section of a check or write answer lists.
pub(crate) const MAX_SECTION: usize = 15;

/// A section: `head:` and its entries, each on one line, at most
/// [`MAX_SECTION`], then `... N more <what>; format json for all`. Nothing
/// when `items` is empty.
pub(crate) fn section(s: &mut String, head: &str, items: &[String], what: &str) {
    if items.is_empty() {
        return;
    }
    let _ = writeln!(s, "{head}:");
    for i in items.iter().take(MAX_SECTION) {
        let _ = writeln!(s, "  - {}", europenny_facts::one_line(i));
    }
    if items.len() > MAX_SECTION {
        let _ = writeln!(
            s,
            "  ... {} more {what}; format json for all",
            items.len() - MAX_SECTION
        );
    }
}

/// Longest text shown of each side in a wording line.
const TEXT_CHARS: usize = 100;

fn cut_text(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let start: String = s.chars().take(max).collect();
    format!("{start}...")
}

fn side_text(s: &Side) -> String {
    let unit = s
        .unit
        .as_deref()
        .map(|u| format!(" {u}"))
        .unwrap_or_default();
    format!("{}{unit}", s.value)
}

impl DraftCheck {
    /// Why `sheet_write` would refuse this draft; empty when it would not.
    pub fn blocking(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .structure
            .iter()
            .filter(|f| f.severity == Severity::Error)
            .map(|f| match &f.key {
                Some(k) => format!("{k}: {}", f.message),
                None => f.message.clone(),
            })
            .collect();
        out.extend(
            self.problems
                .iter()
                .filter(|p| p.severity == Severity::Error)
                .map(|p| p.message.clone()),
        );
        out
    }

    /// True when the check would let a write go ahead.
    pub fn can_write(&self) -> bool {
        self.blocking().is_empty()
    }

    /// Warnings from the structure check and the intake.
    pub fn warnings(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .structure
            .iter()
            .filter(|f| f.severity == Severity::Warning)
            .map(|f| match &f.key {
                Some(k) => format!("{k}: {}", f.message),
                None => f.message.clone(),
            })
            .collect();
        out.extend(
            self.problems
                .iter()
                .filter(|p| p.severity == Severity::Warning)
                .map(|p| p.message.clone()),
        );
        out.extend(
            self.vocabulary
                .iter()
                .filter(|f| f.severity == Severity::Warning)
                .map(|f| f.message.clone()),
        );
        out
    }

    /// Information from the vocabulary: unknown keys, type names outside the
    /// standard list, possible duplicates; and from the intake, a page count
    /// that could not be determined. Never a reason to refuse or warn.
    pub fn notes(&self) -> Vec<String> {
        self.problems
            .iter()
            .filter(|p| p.severity == Severity::Info)
            .map(|p| p.message.clone())
            .chain(
                self.vocabulary
                    .iter()
                    .filter(|f| f.severity == Severity::Info)
                    .map(|f| f.message.clone()),
            )
            .collect()
    }

    /// 2 when a write would be refused, 1 when something must be put to the
    /// person (warnings, conflicts, overridden facts), 0 when clean.
    pub fn exit_code(&self) -> i32 {
        if !self.can_write() {
            2
        } else if !self.warnings().is_empty()
            || !self.conflicts.is_empty()
            || !self.beaten_by.is_empty()
            || !self.beats.is_empty()
            || !self.other_effects.is_empty()
        {
            1
        } else {
            0
        }
    }

    /// Compact text for a session: verdict, errors, warnings, then the effects.
    pub fn render_text(&self) -> String {
        self.render_with(&self.blocking())
    }

    /// The text with `blocking` as the reasons a write is refused (a write
    /// plan adds its own, for example an original outside the inbox).
    pub(crate) fn render_with(&self, blocking: &[String]) -> String {
        let mut s = String::new();
        let id = self.id.as_deref().unwrap_or("(no id)");
        let head = format!(
            "draft {id}: subject {}, vault {}",
            self.subject.as_deref().unwrap_or("?"),
            self.vault.as_deref().unwrap_or("?")
        );
        let _ = writeln!(s, "{}", europenny_facts::one_line(&head));
        let warnings = self.warnings();
        if blocking.is_empty() {
            let _ = writeln!(
                s,
                "result: can be written; {} to put to the person, {}",
                count(self.conflicts.len(), "conflict"),
                count(warnings.len(), "warning")
            );
        } else {
            let _ = writeln!(
                s,
                "result: NOT writable until fixed ({}, {})",
                count(blocking.len(), "error"),
                count(warnings.len(), "warning")
            );
            section(&mut s, "errors", blocking, "errors");
        }
        if !self.read_as.is_empty() {
            let list: Vec<String> = self
                .read_as
                .iter()
                .map(|r| format!("{} as {}", r.written, r.canonical))
                .collect();
            let more = list.len().saturating_sub(MAX_SECTION);
            let mut line = format!(
                "keys read under their standard name (the sheet keeps them as written): {}",
                list[..list.len().min(MAX_SECTION)].join(", ")
            );
            if more > 0 {
                let _ = write!(line, " ... {more} more");
            }
            let _ = writeln!(s, "{}", europenny_facts::one_line(&line));
        }
        section(&mut s, "warnings", &warnings, "warnings");
        section(&mut s, "notes (information only)", &self.notes(), "notes");
        let me = self.id.as_deref().unwrap_or_default();
        let pair = |f: &Finding| -> (String, String, String) {
            let key = f.key.clone().unwrap_or_default();
            let (mine, other) = match (&f.a, &f.b) {
                (Some(a), Some(b)) if a.sheet == me => (a, b),
                (Some(a), Some(b)) => (b, a),
                _ => return (key, String::new(), f.message.clone()),
            };
            // A level the parser did not know shows as `level?`, not as a value.
            let level = |l: String| {
                if l == "unknown" {
                    "level?".to_string()
                } else {
                    l
                }
            };
            (
                key,
                format!("{} [{}]", side_text(mine), level(mine.level.to_string())),
                format!(
                    "{} [{}] in {}",
                    side_text(other),
                    level(other.level.to_string()),
                    other.sheet
                ),
            )
        };
        let lines = |list: &[Finding], verb: &str| -> Vec<String> {
            list.iter()
                .map(|f| {
                    let (k, mine, other) = pair(f);
                    format!("{k}: here {mine} {verb} {other}")
                })
                .collect()
        };
        section(
            &mut s,
            "conflicts (same level, no supersession; the person decides)",
            &lines(&self.conflicts, "vs"),
            "conflicts",
        );
        section(
            &mut s,
            "other wording (no conflict; judge the meaning, note it on the fact if it matters)",
            &self.reads_differently,
            "texts",
        );
        section(
            &mut s,
            "overrides (higher level wins)",
            &lines(&self.beats, "beats"),
            "overrides",
        );
        section(
            &mut s,
            "overridden (an existing higher-level fact wins)",
            &lines(&self.beaten_by, "loses to"),
            "overridden facts",
        );
        let other: Vec<String> = self
            .other_effects
            .iter()
            .map(|f| format!("{}: {}", pair(f).0, f.message))
            .collect();
        section(&mut s, "other effects", &other, "effects");
        let settles: Vec<String> = self
            .resolves
            .iter()
            .map(|f| f.key.clone().unwrap_or_else(|| "?".into()))
            .collect();
        section(&mut s, "settles existing conflicts", &settles, "conflicts");
        if self.subject_is_new && self.similar_subjects.is_empty() {
            let _ = writeln!(s, "new subject; no existing subject looks similar");
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{data_copy, draft};

    fn d(s: &str) -> NaiveDate {
        europenny_facts::parse_iso_date(s).unwrap()
    }

    /// The gym letter with a source, as a draft for a mail would have.
    fn good() -> String {
        draft("gym-price-letter.md").replace("pages_seen:", "source: mail:synthetic-1\npages_seen:")
    }

    /// Other words are said in one line and never raised as a conflict.
    #[test]
    fn other_words_are_a_line_not_a_conflict() {
        let tmp = data_copy();
        let cfg = IntakeConfig::new(tmp.path());
        let old = tmp
            .path()
            .join("vertraege/akten/2025-09-20-beispiel-fitness-mitgliedschaft.md");
        let with = |text: &str, terms: &str| {
            let line =
                format!("facts:\n  - {{key: exit_terms, value: \"{terms}\", level: document}}\n");
            text.replacen("facts:\n", &line, 1)
        };
        let text = std::fs::read_to_string(&old).unwrap();
        std::fs::write(&old, with(&text, "3 months")).unwrap();
        let base = cfg.load_base().unwrap();
        let check = |terms: &str| {
            let c = check_draft(&cfg, &base, &with(&good(), terms), None, d("2026-12-04"));
            (
                c.reads_differently.clone(),
                c.conflicts.len(),
                c.render_text(),
            )
        };
        let (said, conflicts, text) = check("3 months, but only after the minimum term");
        assert_eq!(conflicts, 1, "the fee only: {text}");
        let line = "exit_terms: reads differently from 2025-09-20-beispiel-fitness-mitgliedschaft: \"3 months, but only after the minimum term\" here, \"3 months\" there - same meaning?";
        assert_eq!(said, [line]);
        assert!(text.contains(line), "{text}");
        assert_eq!(check("3 Months").0, [""; 0]);
        let (said, conflicts, _) = check(&"excluded ".repeat(20));
        assert_eq!((said.len(), conflicts), (1, 1));
        assert!(said[0].contains("...\" here"), "{said:?}");
    }

    #[test]
    fn good_draft_conflicts_with_existing_fact() {
        let tmp = data_copy();
        let cfg = IntakeConfig::new(tmp.path());
        let base = cfg.load_base().unwrap();
        let c = check_draft(&cfg, &base, &good(), None, d("2026-12-04"));
        assert!(c.can_write(), "{:?}", c.blocking());
        assert_eq!(c.vault.as_deref(), Some("vertraege"));
        assert_eq!(c.conflicts.len(), 1, "{}", c.render_text());
        assert_eq!(c.conflicts[0].key.as_deref(), Some("monthly_fee"));
        assert!(!c.subject_is_new);
        let text = c.render_text();
        assert!(
            text.contains("result: can be written; 1 conflict to put"),
            "{text}"
        );
        assert!(
            text.contains("monthly_fee: here 49.90 EUR [document] vs 44.90 EUR [document] in 2025-09-20-beispiel-fitness-mitgliedschaft"),
            "{text}"
        );
        assert_eq!(c.exit_code(), 1);
        // Nothing was written.
        assert!(
            !tmp.path()
                .join("vertraege/akten/2026-11-28-beispiel-fitness-beitrag.md")
                .exists()
        );
        assert!(c.base.sheets().len() == base.sheets().len() + 1);
        let json = serde_json::to_value(&c).unwrap();
        assert_eq!(json["conflicts"][0]["key"], "monthly_fee");
    }

    #[test]
    fn scope_defaults_and_overrides_are_noted() {
        let tmp = data_copy();
        let contract = tmp
            .path()
            .join("vertraege/akten/2025-09-20-beispiel-fitness-mitgliedschaft.md");
        let t = std::fs::read_to_string(&contract).unwrap().replace(
            "  - {key: notice_period",
            "  - {key: kursgebuehr_x, value: 5.00, unit: EUR, level: document}\n  - {key: notice_period",
        );
        std::fs::write(&contract, t).unwrap();
        let cfg = IntakeConfig::new(tmp.path());
        let base = cfg.load_base().unwrap();
        let text = good().replace("type: letter", "type: invoice").replace(
            "  - {key: fee_change_from",
            "  - {key: kursgebuehr_x, value: 7.00, unit: EUR, level: document}\n  - {key: notice_period, value: 1, unit: months, level: document, scope: document}\n  - {key: fee_change_from",
        );
        let c = check_draft(&cfg, &base, &text, None, d("2026-12-04"));
        let notes: Vec<&str> = c
            .vocabulary
            .iter()
            .filter(|f| f.kind == FindingKind::Scope)
            .map(|f| f.message.as_str())
            .collect();
        assert_eq!(
            notes,
            [
                "`kursgebuehr_x` differs from 5.00 EUR in 2025-09-20-beispiel-fitness-mitgliedschaft; treated as per-document because this is an invoice; if it is a standing term, set scope: subject",
                "`notice_period` is marked per-document here; the vocabulary treats it as a standing term",
            ],
            "{}",
            c.render_text()
        );
        assert!(c.render_text().contains("set scope: subject"));
    }

    #[test]
    fn broken_draft_reports_errors_as_facts_check_does() {
        let tmp = data_copy();
        let cfg = IntakeConfig::new(tmp.path());
        let base = cfg.load_base().unwrap();
        let c = check_draft(&cfg, &base, &draft("broken.md"), None, d("2026-12-04"));
        assert!(!c.can_write());
        let b = c.blocking().join("\n");
        assert!(b.contains("estimate without a note"), "{b}");
        assert!(b.contains("unknown level"), "{b}");
        assert!(b.contains("missing required field `source`"), "{b}");
        assert!(
            c.warnings()
                .iter()
                .any(|w| w.contains("did you mean `note`")),
            "{:?}",
            c.warnings()
        );
        assert!(c.render_text().contains("NOT writable"));
        assert_eq!(c.exit_code(), 2);
        // Not YAML at all.
        let c = check_draft(&cfg, &base, "just text", None, d("2026-12-04"));
        assert!(
            c.blocking()
                .iter()
                .any(|b| b.contains("no YAML frontmatter"))
        );
        assert!(c.blocking().iter().any(|b| b.contains("no `id`")));
    }

    #[test]
    fn id_vault_subject_deadline_and_review_problems() {
        let tmp = data_copy();
        let cfg = IntakeConfig::new(tmp.path());
        let base = cfg.load_base().unwrap();
        let good = good();
        let codes =
            |c: &DraftCheck| -> Vec<&'static str> { c.problems.iter().map(|p| p.code).collect() };
        // Existing id.
        let t = good.replace(
            "id: 2026-11-28-beispiel-fitness-beitrag",
            "id: 2025-09-20-beispiel-fitness-mitgliedschaft",
        );
        let c = check_draft(&cfg, &base, &t, None, d("2026-12-04"));
        assert!(codes(&c).contains(&"id_exists"), "{:?}", c.problems);
        // Unsafe vault given as argument; a new vault is a warning.
        let c = check_draft(&cfg, &base, &good, Some("../x"), d("2026-12-04"));
        assert!(codes(&c).contains(&"bad_vault"));
        let t = good.replace("vault: vertraege", "vault: neu");
        let c = check_draft(&cfg, &base, &t, None, d("2026-12-04"));
        assert!(
            codes(&c).contains(&"new_vault") && c.can_write(),
            "{:?}",
            c.problems
        );
        // A vault argument that differs from the draft is a structure error.
        let c = check_draft(&cfg, &base, &good, Some("auto"), d("2026-12-04"));
        assert!(
            c.blocking()
                .iter()
                .any(|b| b.contains("does not match folder"))
        );
        // New subject close to an existing one.
        let t = good.replace(
            "subject: gym-beispiel-fitness",
            "subject: gym-beispiel-fitnes",
        );
        let c = check_draft(&cfg, &base, &t, None, d("2026-12-04"));
        assert!(c.subject_is_new);
        assert_eq!(c.similar_subjects[0].subject, "gym-beispiel-fitness");
        assert!(codes(&c).contains(&"new_subject_similar"));
        // Another sender under an existing subject.
        let t = good.replace(
            "counterparty: Beispiel Fitness GmbH",
            "counterparty: Funknetz Beispiel GmbH",
        );
        let c = check_draft(&cfg, &base, &t, None, d("2026-12-04"));
        assert!(
            codes(&c).contains(&"counterparty_differs"),
            "{:?}",
            c.problems
        );
        // Past deadline, review claimed, originals given.
        let c = check_draft(&cfg, &base, &good, None, d("2027-06-01"));
        assert!(codes(&c).contains(&"past_deadline"));
        let t = good.replace("reviewed: false", "reviewed: 2026-12-01");
        assert!(
            codes(&check_draft(&cfg, &base, &t, None, d("2026-12-04"))).contains(&"reviewed_given")
        );
        let t = good.replace("facts:", "originals: []\nfacts:");
        let c = check_draft(&cfg, &base, &t, None, d("2026-12-04"));
        assert!(codes(&c).contains(&"originals_given") && !c.can_write());
        // Unsafe id.
        let t = good.replace("id: 2026-11-28-beispiel-fitness-beitrag", "id: ../../evil");
        assert!(codes(&check_draft(&cfg, &base, &t, None, d("2026-12-04"))).contains(&"bad_id"));
    }

    #[test]
    fn superseding_settles_a_conflict_and_level_wins_are_listed() {
        let tmp = data_copy();
        let cfg = IntakeConfig::new(tmp.path());
        let base = cfg.load_base().unwrap();
        let t = good().replace(
            "status: open",
            "status: open\nsupersedes: [2025-09-20-beispiel-fitness-mitgliedschaft]",
        );
        let c = check_draft(&cfg, &base, &t, None, d("2026-12-04"));
        assert!(c.conflicts.is_empty(), "{}", c.render_text());
        // A document fact over the person's own statement.
        let t = good().replace(
            "  - {key: fee_change_from",
            "  - {key: start_date, value: 2025-10-02, level: document}\n  - {key: fee_change_from",
        );
        let c = check_draft(&cfg, &base, &t, None, d("2026-12-04"));
        assert_eq!(c.beats.len(), 1, "{}", c.render_text());
        assert!(
            c.render_text()
                .contains("start_date: here 2025-10-02 [document] beats 2025-10-01 [user]"),
            "{}",
            c.render_text()
        );
        let t = good().replace(
            "{key: monthly_fee, value: 49.90, unit: EUR, level: document",
            "{key: monthly_fee, value: 49.90, unit: EUR, level: user",
        );
        let c = check_draft(&cfg, &base, &t, None, d("2026-12-04"));
        assert_eq!(c.beaten_by.len(), 1, "{}", c.render_text());
        assert!(c.render_text().contains("loses to 44.90 EUR [document]"));
        let t = good().replace(
            "status: open",
            "status: open\nsupersedes: [2026-03-02-beispiel-leasing-antrag]",
        );
        let c = check_draft(&cfg, &base, &t, None, d("2026-12-04"));
        assert!(
            c.problems
                .iter()
                .any(|p| p.code == "supersedes_other_subject")
        );
    }

    #[test]
    fn resolving_an_existing_conflict_is_reported() {
        let tmp = data_copy();
        let cfg = IntakeConfig::new(tmp.path());
        let base = cfg.load_base().unwrap();
        // lease-4711 has a disputed monthly_rate between the two leasing sheets.
        let t = "---\nid: 2026-04-01-beispiel-leasing-klaerung\ntitle: Clarification\nvault: auto\ntype: letter\nsubject: lease-4711\ncounterparty: Beispiel Leasing GmbH\ndoc_date: 2026-04-01\nsource: mail:synthetic-1\nstatus: open\nread: {extent: full, deadlines: checked}\nsupersedes: [2026-03-02-beispiel-leasing-antrag]\nreviewed: false\nfacts:\n  - {key: monthly_rate, value: 512.40, unit: EUR, level: document}\n---\n";
        let c = check_draft(&cfg, &base, t, None, d("2026-12-04"));
        assert!(c.can_write(), "{:?}", c.blocking());
        assert!(
            c.resolves
                .iter()
                .any(|f| f.key.as_deref() == Some("monthly_rate")),
            "{}",
            c.render_text()
        );
        assert!(c.render_text().contains("settles existing conflicts"));
    }

    #[test]
    fn each_section_is_capped() {
        let tmp = data_copy();
        let cfg = IntakeConfig::new(tmp.path());
        let base = cfg.load_base().unwrap();
        // 30 facts at an unknown level: 30 structure errors.
        let facts: String = (0..30)
            .map(|i| format!("  - {{key: k_{i:02}, value: {i}, level: wrong}}\n"))
            .collect();
        let t = format!(
            "---\nid: 2026-05-01-beispiel-viele\ntitle: Many\nvault: vertraege\ntype: letter\nsubject: viele\ncounterparty: Beispiel GmbH\ndoc_date: 2026-05-01\nsource: mail:x\nstatus: open\nread: {{extent: full, deadlines: checked}}\nreviewed: false\nfacts:\n{facts}---\n"
        );
        let c = check_draft(&cfg, &base, &t, None, d("2026-12-04"));
        assert!(c.blocking().len() >= 30, "{:?}", c.blocking());
        let text = c.render_text();
        let listed = text
            .lines()
            .filter(|l| l.starts_with("  - k_") && l.contains("unknown level"))
            .count();
        assert_eq!(listed, MAX_SECTION, "{text}");
        assert!(
            text.contains(&format!(
                "  ... {} more errors; format json for all",
                c.blocking().len() - MAX_SECTION
            )),
            "{text}"
        );
        // The JSON keeps every finding.
        let v = serde_json::to_value(&c).unwrap();
        assert!(v["structure"].as_array().unwrap().len() >= 30);
    }

    #[test]
    fn source_paths_stay_inside_the_data_folder() {
        let tmp = data_copy();
        let root = tmp.path();
        for ok in [
            "mail:synthetic-1",
            "https://example.org/x",
            "paper",
            "eingang/brief.jpg",
            "vertraege/akten/2025-09-20-beispiel-fitness-mitgliedschaft.md",
        ] {
            assert_eq!(source_inside(root, ok), Ok(()), "{ok}");
        }
        for bad in [
            "../outside.pdf",
            "C:\\Users\\someone\\scan.pdf",
            "/etc/passwd",
            "\\\\server\\share\\x.pdf",
            "file:///C:/x.pdf",
            "eingang/../../x",
            "..",
        ] {
            let e = source_inside(root, bad).unwrap_err();
            assert!(e.contains(&format!("source `{bad}`")), "{bad}: {e}");
        }
        // Through check_draft: an error, and the write is refused.
        let cfg = IntakeConfig::new(root);
        let base = cfg.load_base().unwrap();
        let t = draft("gym-price-letter.md").replace(
            "pages_seen:",
            "source: ../../elsewhere/scan.pdf\npages_seen:",
        );
        let c = check_draft(&cfg, &base, &t, None, d("2026-12-04"));
        assert!(
            c.problems.iter().any(|p| p.code == "bad_source"),
            "{:?}",
            c.problems
        );
        assert!(!c.can_write());
    }

    /// A link inside the data folder that leads out is refused too.
    #[cfg(windows)]
    #[test]
    fn source_through_a_junction_is_refused() {
        let tmp = data_copy();
        let outside = tempfile::tempdir().unwrap();
        let link = tmp.path().join("eingang").join("weg");
        let out = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(outside.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let e = source_inside(tmp.path(), "eingang/weg").unwrap_err();
        assert!(e.contains("through a link"), "{e}");
    }
}
