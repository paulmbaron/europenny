//! Small, provable edits to a filed sheet: mark it reviewed (or back to
//! draft) and mark one deadline done.
//!
//! Each edit changes one value in the frontmatter text and nothing else:
//! the edit is made on the text (`europenny_facts::edit`), every other line is
//! checked to be byte-identical, and both versions are parsed to check that
//! the sheet differs only in the intended field. The file is then replaced
//! through a temporary file in the same folder.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use chrono::NaiveDate;
use europenny_facts::edit::{set_deadline_done, set_reviewed, verify_model_change};
use europenny_facts::matching::edit_distance;
use europenny_facts::{
    FactBase, Finding, FindingKind, Location, Report, Reviewed, Severity, Sheet,
};
use serde::Serialize;

use crate::config::IntakeConfig;
use crate::error::{IntakeError, io_err};
use crate::journal::JournalEntry;
use crate::lock::WriteLock;
use crate::safety::{canonical_inside, is_link};

/// The result of an edit to a filed sheet.
#[derive(Debug, Clone, Serialize)]
pub struct EditOutcome {
    pub id: String,
    /// The sheet, relative to the data folder.
    pub path: String,
    /// What was set, e.g. `reviewed: 2026-12-04`.
    pub change: String,
    /// False when the sheet already said so; the file was not touched.
    pub changed: bool,
    /// Conflicts that involve this sheet and remain open.
    pub open_conflicts: Vec<Finding>,
    /// A run log line that was not written; the edit stands.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl EditOutcome {
    /// 1 when open conflicts remain, else 0.
    pub fn exit_code(&self) -> i32 {
        i32::from(!self.open_conflicts.is_empty())
    }

    pub fn render_text(&self) -> String {
        let mut s = if self.changed {
            format!("{}: set {}\n", self.path, self.change)
        } else {
            format!("{}: already {}; nothing changed\n", self.path, self.change)
        };
        if self.open_conflicts.is_empty() {
            s.push_str("no open conflicts on this sheet\n");
        } else {
            let _ = writeln!(s, "open conflicts on this sheet (the person decides):");
            for f in &self.open_conflicts {
                let other = [&f.a, &f.b]
                    .into_iter()
                    .flatten()
                    .filter(|x| x.sheet != self.id)
                    .map(|x| format!("{} in {}", x.value, x.sheet))
                    .collect::<Vec<_>>()
                    .join(", ");
                let _ = writeln!(
                    s,
                    "  - {}: {}",
                    f.key.as_deref().unwrap_or("?"),
                    if other.is_empty() {
                        f.message.clone()
                    } else {
                        format!("disagrees with {other}")
                    }
                );
            }
        }
        for w in &self.warnings {
            let _ = writeln!(s, "{}", europenny_facts::one_line(&format!("warning: {w}")));
        }
        s
    }
}

/// Up to three ids close to `id`, for an error message.
fn closest_ids(base: &FactBase, id: &str) -> Vec<String> {
    let q = id.to_lowercase();
    let mut scored: Vec<(usize, &str)> = base
        .sheets()
        .iter()
        .map(|s| {
            let d = if s.id.to_lowercase().contains(&q) && !q.is_empty() {
                0
            } else {
                edit_distance(&q, &s.id.to_lowercase())
            };
            (d, s.id.as_str())
        })
        .filter(|(d, _)| *d <= 4)
        .collect();
    scored.sort();
    scored.dedup_by(|a, b| a.1 == b.1);
    scored
        .into_iter()
        .take(3)
        .map(|(_, i)| i.to_string())
        .collect()
}

/// The one loaded sheet with this id.
pub fn find_sheet<'a>(base: &'a FactBase, id: &str) -> Result<&'a Sheet, IntakeError> {
    let id = id.trim();
    let hits: Vec<&Sheet> = base.sheets().iter().filter(|s| s.id == id).collect();
    match hits.as_slice() {
        [one] => Ok(one),
        [] => Err(IntakeError::UnknownSheet {
            id: id.to_string(),
            closest: closest_ids(base, id),
        }),
        many => Err(IntakeError::DuplicateSheet(many.len(), id.to_string())),
    }
}

/// Replace `path` with `text` through a new temporary file in the same
/// folder, created exclusively and renamed over it (see
/// [`crate::safety::replace_with_new_file`]).
fn replace_file(path: &Path, text: &str) -> Result<(), IntakeError> {
    crate::safety::replace_with_new_file(path, text.as_bytes(), || Ok(())).map_err(io_err(path))
}

/// Edit, verify, write, under a held lock. `edit` changes the text;
/// `change` applies the same change to the parsed sheet for the
/// verification. `base` and `report` are the state the lock holder loaded.
#[allow(clippy::too_many_arguments)]
fn edit_locked(
    cfg: &IntakeConfig,
    lock: &WriteLock,
    base: &FactBase,
    report: &Report,
    id: &str,
    refuse_on_errors: bool,
    label: String,
    edit: impl FnOnce(&str) -> Result<String, IntakeError>,
    change: impl FnOnce(&mut Sheet),
) -> Result<EditOutcome, IntakeError> {
    let root = cfg.require_data()?;
    let sheet = find_sheet(base, id)?;
    if refuse_on_errors {
        let errors: Vec<String> = report
            .findings
            .iter()
            .filter(|f| {
                f.kind == FindingKind::Structure
                    && f.severity == Severity::Error
                    && f.path.as_deref() == Some(sheet.path.as_str())
            })
            .map(|f| match &f.key {
                Some(k) => format!("{k}: {}", f.message),
                None => f.message.clone(),
            })
            .collect();
        if !errors.is_empty() {
            let mut reasons = vec![format!(
                "{} has structure errors; fix them first",
                sheet.path
            )];
            reasons.extend(errors);
            return Err(IntakeError::Refused(reasons));
        }
    }
    let abs: PathBuf = sheet
        .path
        .split('/')
        .fold(root.to_path_buf(), |p, s| p.join(s));
    if is_link(&abs) {
        return Err(IntakeError::Refused(vec![format!(
            "{} is a link; europenny edits only real files",
            sheet.path
        )]));
    }
    let root_canon = std::fs::canonicalize(root).map_err(io_err(root))?;
    canonical_inside(&root_canon, &abs).map_err(|e| IntakeError::Refused(vec![e]))?;
    let old = std::fs::read_to_string(&abs).map_err(io_err(&abs))?;
    let new = edit(&old)?;
    let open_conflicts: Vec<Finding> = report
        .findings
        .iter()
        .filter(|f| {
            f.kind == FindingKind::Conflict
                && (f.a.as_ref().is_some_and(|s| s.sheet == sheet.id)
                    || f.b.as_ref().is_some_and(|s| s.sheet == sheet.id))
        })
        .cloned()
        .collect();
    let outcome = EditOutcome {
        id: sheet.id.clone(),
        path: sheet.path.clone(),
        change: label,
        changed: new != old,
        open_conflicts,
        warnings: Vec::new(),
    };
    if new == old {
        return Ok(outcome);
    }
    let stem = abs
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let loc = Location {
        vault: &sheet.vault,
        file_stem: &stem,
        rel_path: &sheet.path,
    };
    verify_model_change(&old, &new, &loc, &cfg.facts, change)?;
    lock.verify("commit")
        .map_err(|e| IntakeError::Refused(vec![e]))?;
    replace_file(&abs, &new)?;
    Ok(outcome)
}

/// [`edit_locked`] under its own lock, with its journal line.
fn edit_sheet(
    cfg: &IntakeConfig,
    op: &str,
    id: &str,
    refuse_on_errors: bool,
    label: String,
    edit: impl FnOnce(&str) -> Result<String, IntakeError>,
    change: impl FnOnce(&mut Sheet),
) -> Result<EditOutcome, IntakeError> {
    let root = cfg.require_data()?;
    // One writer at a time: two edits of one sheet queue or are refused
    // cleanly instead of reading a half-replaced file.
    let lock = WriteLock::acquire(root, None).map_err(IntakeError::from_lock)?;
    let base = cfg.load_base()?;
    let report = base.check();
    let mut out = edit_locked(
        cfg,
        &lock,
        &base,
        &report,
        id,
        refuse_on_errors,
        label,
        edit,
        change,
    )?;
    out.warnings.extend(journal_edit(&lock, cfg, op, &out));
    Ok(out)
}

/// The journal line of a changed sheet; a warning when it was not written.
fn journal_edit(
    lock: &WriteLock,
    cfg: &IntakeConfig,
    op: &str,
    out: &EditOutcome,
) -> Option<String> {
    if !out.changed {
        return None;
    }
    let abs = out
        .path
        .split('/')
        .fold(cfg.data_dir.clone(), |p, s| p.join(s));
    let sha = europenny_facts::sha256_file(&abs).unwrap_or_default();
    crate::journal::note(
        lock,
        &cfg.data_dir,
        &JournalEntry::new(op, "ok")
            .id(out.id.clone())
            .path(out.path.clone(), sha)
            .detail(out.change.clone()),
    )
}

/// Mark a sheet reviewed on `on` (after the person confirmed its facts), or
/// back to `reviewed: false` with `None`. Only the value of `reviewed`
/// changes. Marking reviewed is refused while the sheet has structure
/// errors, and for a date after `today` or before the sheet's `doc_date`.
pub fn review_sheet(
    cfg: &IntakeConfig,
    id: &str,
    on: Option<NaiveDate>,
    today: NaiveDate,
) -> Result<EditOutcome, IntakeError> {
    if let Some(d) = on {
        if d > today {
            return Err(IntakeError::Refused(vec![format!(
                "the review date {d} is in the future (today is {today}); a review is dated the day the person confirmed"
            )]));
        }
        let base = cfg.load_base()?;
        let sheet = find_sheet(&base, id)?;
        if let Some(doc) = sheet.doc_date
            && d < doc
        {
            return Err(IntakeError::Refused(vec![format!(
                "the review date {d} is before the document date {doc}; a sheet cannot be confirmed before its document exists"
            )]));
        }
    }
    let value = match on {
        Some(d) => Reviewed::On(d),
        None => Reviewed::Draft(false),
    };
    let label = match on {
        Some(d) => format!("reviewed: {d}"),
        None => "reviewed: false".to_string(),
    };
    edit_sheet(
        cfg,
        "review",
        id,
        on.is_some(),
        label,
        |t| Ok(set_reviewed(t, value)?),
        |s| s.reviewed = value,
    )
}

/// Mark one deadline of a sheet done (or not), addressed by its date and a
/// part of its `what` that only it has. Only that entry changes.
pub fn mark_deadline_done(
    cfg: &IntakeConfig,
    id: &str,
    date: NaiveDate,
    what: &str,
    done: bool,
) -> Result<EditOutcome, IntakeError> {
    let needle = what.trim().to_lowercase();
    if needle.is_empty() {
        return Err(IntakeError::Refused(vec![
            "give a part of the deadline's text".into(),
        ]));
    }
    let label = format!("deadline {date} ({what}) done: {done}");
    edit_sheet(
        cfg,
        "deadline_done",
        id,
        false,
        label,
        |t| Ok(set_deadline_done(t, date, what, done)?),
        |s| {
            for d in s
                .deadlines
                .iter_mut()
                .filter(|d| d.date == date && d.what.to_lowercase().contains(&needle))
            {
                d.done = done;
            }
        },
    )
}

/// An unreviewed sheet the bulk review left alone, with why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SkippedSheet {
    pub id: String,
    pub path: String,
    pub reasons: Vec<String>,
}

/// What [`review_all_clean`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct BulkReview {
    /// The review date set.
    pub on: Option<NaiveDate>,
    /// Which sheets were considered: those filed since the digest was last
    /// read, or every unreviewed one.
    pub scope: String,
    /// Sheets marked reviewed: id and path.
    pub reviewed: Vec<(String, String)>,
    /// Sheets in scope left unreviewed, with the reasons.
    pub skipped: Vec<SkippedSheet>,
    /// Unreviewed sheets outside the scope (filed earlier, or not by
    /// europenny), left alone: id and path.
    pub older: Vec<(String, String)>,
    /// Unreviewed sheets filed after the digest's cut-off, left alone: no
    /// digest the person saw showed them. Id and path.
    pub later: Vec<(String, String)>,
    /// Sheets the digest listed that changed since it showed them: not
    /// reviewed, and while one is changed no listed sheet is. Id and path.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<(String, String)>,
    /// Sheets up to the cut-off that the digest did not list (its list was
    /// cut): not reviewed. Id and path.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unlisted: Vec<(String, String)>,
    /// Run log lines that were not written; the reviews stand.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Names listed at most for the sheets outside the scope.
const OLDER_LISTED: usize = 10;

fn list_ids(s: &mut String, ids: &[(String, String)]) {
    for (id, _) in ids.iter().take(OLDER_LISTED) {
        let _ = writeln!(s, "  {id}");
    }
    if ids.len() > OLDER_LISTED {
        let _ = writeln!(s, "  ... {} more", ids.len() - OLDER_LISTED);
    }
}

impl BulkReview {
    pub fn render_text(&self) -> String {
        let mut s = format!(
            "marked reviewed: {}; left unreviewed: {} (of the sheets {})\n",
            self.reviewed.len(),
            self.skipped.len(),
            self.scope
        );
        for (id, _) in &self.reviewed {
            let _ = writeln!(s, "  reviewed {id}");
        }
        for k in &self.skipped {
            let _ = writeln!(
                s,
                "{}",
                europenny_facts::one_line(&format!("  left {}: {}", k.id, k.reasons.join("; ")))
            );
        }
        if !self.older.is_empty() {
            let _ = writeln!(
                s,
                "left alone, filed before the last read digest ({}); review each one by itself (`europenny intake review <id>`) after the person checked it:",
                self.older.len()
            );
            list_ids(&mut s, &self.older);
        }
        if !self.later.is_empty() {
            let _ = writeln!(
                s,
                "left alone, filed after the digest's cut-off ({}); show a new digest to see them:",
                self.later.len()
            );
            list_ids(&mut s, &self.later);
        }
        if !self.changed.is_empty() {
            let _ = writeln!(
                s,
                "not reviewed, changed since the digest showed them ({}); no sheet of that digest is reviewed, show the digest again:",
                self.changed.len()
            );
            list_ids(&mut s, &self.changed);
        }
        if !self.unlisted.is_empty() {
            let _ = writeln!(
                s,
                "not reviewed, not listed in the digest (its list was cut) ({}); show them with a digest first:",
                self.unlisted.len()
            );
            list_ids(&mut s, &self.unlisted);
        }
        for w in &self.warnings {
            let _ = writeln!(s, "{}", europenny_facts::one_line(&format!("warning: {w}")));
        }
        s
    }
}

/// Reviewer finding 3: why the originals of `sheet` do not stand behind a
/// review: one missing, not a plain path in the data folder, unreadable or
/// with another SHA-256 than recorded.
fn original_problems(root: &Path, sheet: &Sheet) -> Vec<String> {
    sheet
        .originals
        .iter()
        .filter_map(|o| {
            let Ok(segs) = crate::safety::plain_segments(&o.file) else {
                return Some(format!(
                    "original `{}` is not a plain path in the data folder",
                    o.file
                ));
            };
            let p = segs.iter().fold(root.to_path_buf(), |a, s| a.join(s));
            if !p.is_file() || crate::safety::is_link(&p) {
                return Some(format!("original `{}` is missing", o.file));
            }
            match europenny_facts::sha256_file(&p) {
                Ok(h) if h.eq_ignore_ascii_case(&o.sha256) => None,
                Ok(_) => Some(format!(
                    "original `{}` changed after filing (SHA-256 differs)",
                    o.file
                )),
                Err(e) => Some(format!("cannot read original `{}`: {e}", o.file)),
            }
        })
        .collect()
}

/// Why `sheet` is not clean enough for a bulk review: structure errors and
/// warnings, conflicts it is part of, `unknown` values, a document date
/// after `today`. Information findings do not count.
fn not_clean(sheet: &Sheet, report: &Report, today: NaiveDate) -> Vec<String> {
    let mut out = Vec::new();
    for f in &report.findings {
        let on_sheet = f.path.as_deref() == Some(sheet.path.as_str())
            || [&f.a, &f.b]
                .into_iter()
                .flatten()
                .any(|side| side.sheet == sheet.id);
        if !on_sheet || f.severity == Severity::Info {
            continue;
        }
        let key = f
            .key
            .as_deref()
            .map(|k| format!("{k}: "))
            .unwrap_or_default();
        out.push(match f.kind {
            FindingKind::Conflict => format!("conflict on {key}{}", f.message),
            _ => format!("{} {key}{}", f.severity.as_str(), f.message),
        });
    }
    for fact in sheet.facts.iter().filter(|f| f.value.is_unknown()) {
        out.push(format!("{} is unknown", fact.key));
    }
    if sheet.doc_date.is_some_and(|d| d > today) {
        out.push("the document date is after today".into());
    }
    out.dedup();
    out
}

/// Mark reviewed, on `today`, the unreviewed sheets of the digest whose
/// cut-off is `until` (its `read_until` line): those filed since the digest
/// was last read up to that cut-off that the digest listed, as it showed
/// them (an older unreviewed sheet is reviewed one by one), that have no error, conflict, warning or
/// `unknown` value and whose originals are all present with their recorded
/// SHA-256; under one lock with one journal line per sheet. A sheet filed
/// after the cut-off is never touched. The answer lists the others with the
/// reason, and the sheets outside the scope. Only after the person approved
/// the digest that lists these sheets; refused, with nothing changed, when
/// the cut-off is malformed, not of this run log, beyond its end or older
/// than the digest last marked read.
pub fn review_all_clean(
    cfg: &IntakeConfig,
    today: NaiveDate,
    until: &str,
) -> Result<BulkReview, IntakeError> {
    let root = cfg.require_data()?;
    let lock = WriteLock::acquire(root, None).map_err(IntakeError::from_lock)?;
    let base = cfg.load_base()?;
    let report = base.check();
    let covered = crate::digest::covered_by(root, until)?;
    // The digest's approval binds to the sheets it listed, as it showed
    // them: checked over their content now, under the lock.
    let listed = &covered.listed;
    let stamps: Vec<(String, Option<String>)> = listed
        .iter()
        .map(|id| {
            let stamp = base
                .sheets()
                .iter()
                .find(|s| s.id == *id)
                .map(crate::digest::sheet_stamp);
            (id.clone(), stamp)
        })
        .collect();
    let same_as_shown = crate::digest::list_check(&stamps) == covered.check;
    let stamp_of: std::collections::HashMap<&str, &str> = stamps
        .iter()
        .filter_map(|(id, s)| s.as_deref().map(|s| (id.as_str(), s)))
        .collect();
    // In scope: filed since the last read digest up to the cut-off, and
    // listed. Filed then but not listed (the list was cut): unlisted.
    let recent: Vec<String> = covered
        .recent
        .iter()
        .filter(|id| listed.contains(id))
        .cloned()
        .collect();
    let unlisted: Vec<String> = covered
        .recent
        .iter()
        .filter(|id| !listed.contains(id))
        .cloned()
        .collect();
    let mut out = BulkReview {
        on: Some(today),
        scope: covered.label,
        ..BulkReview::default()
    };
    let mut unreviewed: Vec<&Sheet> = base
        .sheets()
        .iter()
        .filter(|s| !s.reviewed.is_reviewed())
        .collect();
    unreviewed.sort_by(|a, b| a.id.cmp(&b.id));
    let ids: Vec<&str> = unreviewed.iter().map(|s| s.id.as_str()).collect();
    for sheet in unreviewed {
        // Written (again) after the cut-off: what the digest showed may
        // not be what is there now.
        if covered.later.contains(&sheet.id) {
            out.later.push((sheet.id.clone(), sheet.path.clone()));
            continue;
        }
        // Covered by the cut-off but beyond what the digest listed.
        if unlisted.contains(&sheet.id) && !recent.contains(&sheet.id) {
            out.unlisted.push((sheet.id.clone(), sheet.path.clone()));
            continue;
        }
        if !recent.contains(&sheet.id) {
            out.older.push((sheet.id.clone(), sheet.path.clone()));
            continue;
        }
        // Listed, but the listed sheets are not what the digest showed:
        // none of them is reviewed; those the run log shows written
        // otherwise are named as changed.
        if recent.contains(&sheet.id) && !same_as_shown {
            let now = sheet
                .path
                .split('/')
                .fold(root.to_path_buf(), |p, s| p.join(s));
            let changed = match covered.written.get(&sheet.path) {
                Some(h) => europenny_facts::sha256_file(&now).map_or(true, |n| n != *h),
                None => true,
            };
            if changed {
                out.changed.push((sheet.id.clone(), sheet.path.clone()));
            } else {
                out.skipped.push(SkippedSheet {
                    id: sheet.id.clone(),
                    path: sheet.path.clone(),
                    reasons: vec![
                        "another sheet the digest listed changed since; show the digest again"
                            .into(),
                    ],
                });
            }
            continue;
        }
        let shown = stamp_of.get(sheet.id.as_str()).map(|s| (*s).to_string());
        let mut reasons = not_clean(sheet, &report, today);
        for p in original_problems(root, sheet) {
            if !reasons.iter().any(|r| r.contains(&p)) {
                reasons.push(p);
            }
        }
        if ids.iter().filter(|i| **i == sheet.id).count() > 1 {
            reasons.push("another sheet has the same id".into());
        }
        if !reasons.is_empty() {
            out.skipped.push(SkippedSheet {
                id: sheet.id.clone(),
                path: sheet.path.clone(),
                reasons,
            });
            continue;
        }
        let value = Reviewed::On(today);
        match edit_locked(
            cfg,
            &lock,
            &base,
            &report,
            &sheet.id,
            true,
            format!("reviewed: {today}"),
            |t| {
                // The text being marked is the one the digest showed (for
                // a listed sheet), read again under the lock.
                if let Some(s) = &shown
                    && crate::digest::text_stamp(t, &sheet.path, &cfg.facts).as_ref() != Some(s)
                {
                    return Err(IntakeError::Refused(vec![
                        "it changed since the digest showed it; show the digest again".into(),
                    ]));
                }
                Ok(set_reviewed(t, value)?)
            },
            |s| s.reviewed = value,
        ) {
            Ok(e) => {
                out.warnings
                    .extend(journal_edit(&lock, cfg, "review_all_clean", &e));
                out.reviewed.push((e.id, e.path));
            }
            Err(e) => out.skipped.push(SkippedSheet {
                id: sheet.id.clone(),
                path: sheet.path.clone(),
                reasons: vec![e.to_string()],
            }),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{data_copy, tree_digest};

    fn d(s: &str) -> NaiveDate {
        europenny_facts::parse_iso_date(s).unwrap()
    }

    const GYM: &str = "2025-09-20-beispiel-fitness-mitgliedschaft";
    const LEASE: &str = "2026-03-20-beispiel-leasing-bestaetigung";

    /// Lines of `a` and `b` that differ; panics when the counts differ.
    fn changed_lines(a: &str, b: &str) -> Vec<usize> {
        let la: Vec<&str> = a.split('\n').collect();
        let lb: Vec<&str> = b.split('\n').collect();
        assert_eq!(la.len(), lb.len(), "line count changed:\n{a}\n---\n{b}");
        (0..la.len()).filter(|&i| la[i] != lb[i]).collect()
    }

    #[test]
    fn review_and_back_change_one_line() {
        let tmp = data_copy();
        let cfg = IntakeConfig::new(tmp.path());
        let path = tmp.path().join(format!("vertraege/akten/{GYM}.md"));
        let before = std::fs::read_to_string(&path).unwrap();
        let out = review_sheet(&cfg, GYM, Some(d("2026-12-04")), d("2026-12-04")).unwrap();
        assert!(out.changed);
        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(changed_lines(&before, &after).len(), 1);
        let base = cfg.load_base().unwrap();
        assert_eq!(
            find_sheet(&base, GYM).unwrap().reviewed,
            Reviewed::On(d("2026-12-04"))
        );
        // Again: nothing to do.
        let again = review_sheet(&cfg, GYM, Some(d("2026-12-04")), d("2026-12-04")).unwrap();
        assert!(!again.changed);
        assert!(again.render_text().contains("already"));
        let back = review_sheet(&cfg, GYM, None, d("2026-12-04")).unwrap();
        assert!(back.changed);
        let reverted = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            changed_lines(&before, &reverted).len(),
            usize::from(before != reverted)
        );
        // No leftover temporary file.
        let names: Vec<String> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names.iter().all(|n| !n.contains("europenny-tmp")),
            "{names:?}"
        );
    }

    #[test]
    fn edits_take_the_write_lock() {
        let tmp = data_copy();
        let root = tmp.path();
        let cfg = IntakeConfig::new(root);
        let held = WriteLock::acquire(root, Some("x")).unwrap();
        let before = tree_digest(root);
        // The bulk review too: one lock for all its edits.
        let e = review_all_clean(&cfg, d("2026-12-04"), "0-e3b0c442").unwrap_err();
        assert!(matches!(e, IntakeError::Busy(_)), "{e}");
        assert_eq!(tree_digest(root), before);
        let e = review_sheet(&cfg, GYM, Some(d("2026-12-04")), d("2026-12-04")).unwrap_err();
        assert!(matches!(e, IntakeError::Busy(_)), "{e}");
        assert!(
            e.to_string()
                .starts_with("another europenny write is running"),
            "{e}"
        );
        let e = mark_deadline_done(&cfg, LEASE, d("2026-12-18"), "x", true).unwrap_err();
        assert!(matches!(e, IntakeError::Busy(_)), "{e}");
        assert_eq!(tree_digest(root), before);
        // Two edits at once: the second waits for the first.
        drop(held);
        let c2 = cfg.clone();
        let t = std::thread::spawn(move || {
            review_sheet(&c2, GYM, Some(d("2026-12-04")), d("2026-12-04")).map(|o| o.changed)
        });
        let a = review_sheet(&cfg, LEASE, Some(d("2026-12-04")), d("2026-12-04")).unwrap();
        assert!(a.changed);
        assert!(t.join().unwrap().unwrap());
        // A lock lost before the file is replaced: nothing changes.
        let tmp = data_copy();
        let cfg = IntakeConfig::new(tmp.path());
        let before = tree_digest(tmp.path());
        crate::write::faults::set(Some("lockgone:commit"));
        let e = review_sheet(&cfg, GYM, Some(d("2026-12-04")), d("2026-12-04")).unwrap_err();
        crate::write::faults::set(None);
        assert!(e.to_string().contains("was removed or replaced"), "{e}");
        assert_eq!(tree_digest(tmp.path()), before);
    }

    #[test]
    fn review_reports_open_conflicts() {
        let tmp = data_copy();
        let cfg = IntakeConfig::new(tmp.path());
        let out = review_sheet(&cfg, LEASE, Some(d("2026-12-04")), d("2026-12-04")).unwrap();
        assert!(
            out.open_conflicts
                .iter()
                .any(|f| f.key.as_deref() == Some("monthly_rate"))
        );
        assert_eq!(out.exit_code(), 1);
        assert!(
            out.render_text()
                .contains("monthly_rate: disagrees with 498.00"),
            "{}",
            out.render_text()
        );
    }

    #[test]
    fn refusals_change_nothing() {
        let tmp = data_copy();
        let root = tmp.path();
        let cfg = IntakeConfig::new(root);
        let before = tree_digest(root);
        // Unknown id with suggestions.
        let e = review_sheet(
            &cfg,
            "2025-09-20-beispiel-fitness",
            Some(d("2026-12-04")),
            d("2026-12-04"),
        )
        .unwrap_err();
        assert!(e.to_string().contains(GYM), "{e}");
        // Structure errors refuse the review, not the reverse.
        let e = review_sheet(
            &cfg,
            "2026-02-07-beispiel-unknown-level",
            Some(d("2026-12-04")),
            d("2026-12-04"),
        )
        .unwrap_err();
        assert!(e.to_string().contains("structure errors"), "{e}");
        assert!(e.to_string().contains("unknown level"), "{e}");
        // A future review date, and one before the document date.
        let e = review_sheet(&cfg, GYM, Some(d("2026-12-05")), d("2026-12-04")).unwrap_err();
        assert!(
            e.to_string()
                .contains("in the future (today is 2026-12-04)"),
            "{e}"
        );
        let e = review_sheet(&cfg, GYM, Some(d("2025-09-19")), d("2026-12-04")).unwrap_err();
        assert!(
            e.to_string()
                .contains("before the document date 2025-09-20"),
            "{e}"
        );
        // The document date itself is fine (checked below on a copy).
        assert_eq!(tree_digest(root), before);
        let r = review_sheet(
            &cfg,
            "2026-02-07-beispiel-unknown-level",
            None,
            d("2026-12-04"),
        )
        .unwrap();
        assert!(!r.changed);
        let tmp2 = data_copy();
        let cfg2 = IntakeConfig::new(tmp2.path());
        let ok = review_sheet(&cfg2, GYM, Some(d("2025-09-20")), d("2026-12-04")).unwrap();
        assert!(ok.changed);
        // Deadline: unknown text, ambiguous text, empty text.
        let e =
            mark_deadline_done(&cfg, LEASE, d("2026-12-18"), "nothing like it", true).unwrap_err();
        assert!(e.to_string().contains("no deadline"), "{e}");
        let e = mark_deadline_done(&cfg, LEASE, d("2026-12-18"), " ", true).unwrap_err();
        assert!(matches!(e, IntakeError::Refused(_)));
        assert_eq!(tree_digest(root), before);
        // Missing data folder.
        let e = review_sheet(
            &IntakeConfig::new(root.join("nope")),
            GYM,
            None,
            d("2026-12-04"),
        )
        .unwrap_err();
        assert!(matches!(e, IntakeError::DataNotFound(_)));
    }

    #[test]
    fn deadline_done_edits_only_that_entry() {
        let tmp = data_copy();
        let cfg = IntakeConfig::new(tmp.path());
        let path = tmp.path().join(format!("auto/akten/{LEASE}.md"));
        let before = std::fs::read_to_string(&path).unwrap();
        let out = mark_deadline_done(&cfg, LEASE, d("2026-12-18"), "mileage", true).unwrap();
        assert!(out.changed);
        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(changed_lines(&before, &after).len(), 1);
        assert!(after.contains(
            "what: \"Mileage declaration due\", action: \"Send odometer photo\", done: true}"
        ));
        let out = mark_deadline_done(&cfg, LEASE, d("2026-11-20"), "cancellation", true).unwrap();
        assert!(out.changed);
        let after2 = std::fs::read_to_string(&path).unwrap();
        assert!(
            after2.contains("Decide on early return and write to Beispiel Leasing\", done: true}")
        );
        let base = cfg.load_base().unwrap();
        let s = find_sheet(&base, LEASE).unwrap();
        assert!(s.deadlines.iter().all(|d| d.done));
    }

    #[test]
    fn deadline_done_on_a_crlf_sheet() {
        let tmp = data_copy();
        let cfg = IntakeConfig::new(tmp.path());
        let path = tmp.path().join(format!("auto/akten/{LEASE}.md"));
        let lf = std::fs::read_to_string(&path)
            .unwrap()
            .replace("\r\n", "\n");
        let crlf = lf.replace('\n', "\r\n");
        std::fs::write(&path, &crlf).unwrap();
        let out = mark_deadline_done(&cfg, LEASE, d("2026-12-18"), "mileage", true).unwrap();
        assert!(out.changed);
        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(changed_lines(&crlf, &after).len(), 1);
        // Line endings stay CRLF throughout.
        assert_eq!(after.matches("\r\n").count(), after.matches('\n').count());
        assert!(after.contains("done: true}\r\n"), "{after}");
        let base = cfg.load_base().unwrap();
        let s = find_sheet(&base, LEASE).unwrap();
        assert!(
            s.deadlines
                .iter()
                .any(|x| x.date == d("2026-12-18") && x.done)
        );
        // Block-style entries in a CRLF file: a `done` line is added with CRLF;
        // a last field that spans lines is refused with the reason.
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("v/akten")).unwrap();
        let path = tmp.path().join("v/akten/2026-01-01-crlf.md");
        let text = "---\nid: 2026-01-01-crlf\ntitle: CRLF\nvault: v\ntype: letter\nsubject: crlf\ncounterparty: Beispiel GmbH\ndoc_date: 2026-01-01\nsource: x\nstatus: open\nreviewed: false\nfacts:\n  - {key: a, value: 1, level: document}\ndeadlines:\n  - date: 2026-02-01\n    what: Pay the invoice\n  - date: 2026-03-01\n    what: >\n      Send the form\n      back\n---\nBody.\n"
            .replace('\n', "\r\n");
        std::fs::write(&path, &text).unwrap();
        let cfg = IntakeConfig::new(tmp.path());
        let out =
            mark_deadline_done(&cfg, "2026-01-01-crlf", d("2026-02-01"), "invoice", true).unwrap();
        assert!(out.changed);
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(
            after.contains("    what: Pay the invoice\r\n    done: true\r\n"),
            "{after:?}"
        );
        assert_eq!(after.matches("\r\n").count(), after.matches('\n').count());
        let e =
            mark_deadline_done(&cfg, "2026-01-01-crlf", d("2026-03-01"), "form", true).unwrap_err();
        assert!(
            e.to_string().contains(
                "the deadline's last field spans several lines; add `done: true` by hand"
            ),
            "{e}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), after);
    }

    #[test]
    fn find_sheet_and_closest() {
        let tmp = data_copy();
        let cfg = IntakeConfig::new(tmp.path());
        let base = cfg.load_base().unwrap();
        assert_eq!(find_sheet(&base, GYM).unwrap().id, GYM);
        let Err(IntakeError::UnknownSheet { closest, .. }) =
            find_sheet(&base, "2026-03-20-beispiel-leasing")
        else {
            panic!("expected unknown");
        };
        assert_eq!(closest[0], LEASE);
        let Err(IntakeError::UnknownSheet { closest, .. }) =
            find_sheet(&base, "zzzz-nothing-here-at-all")
        else {
            panic!("expected unknown");
        };
        assert!(closest.is_empty());
    }

    /// Property-style: for every spelling of a sheet, review and its reverse
    /// change exactly the `reviewed` line, and the reverse of the reverse
    /// gives the reviewed text back.
    #[test]
    fn review_changes_exactly_one_line_in_every_spelling() {
        let values = [
            "false",
            "false # not yet",
            "\"false\"",
            "'false'",
            "2026-01-05",
            "\"2026-01-05\"  # by Anna",
            "'2026-01-05'",
            "",
        ];
        let bodies = [
            "Body.\n",
            "Body with a line\nreviewed: 2020-01-01\n  reviewed: false\n",
            "",
        ];
        let mut cases = 0;
        for value in values {
            for body in bodies {
                for (eol, bom) in [
                    ("\n", ""),
                    ("\r\n", ""),
                    ("\n", "\u{feff}"),
                    ("\r\n", "\u{feff}"),
                ] {
                    let head = format!(
                        "---\n# a comment line\nid: 2026-01-01-prop\ntitle: 'Prop: test'\nvault: v\ntype: letter\nsubject: prop\ncounterparty: \"Beispiel GmbH\"\ndoc_date: 2026-01-01\nsource: x # where\nstatus: open\nreviewed: {value}\nfacts:\n  - {{key: a, value: 1, level: document}}\n---\n{body}"
                    );
                    let text = format!("{bom}{}", head.replace('\n', eol));
                    let tmp = tempfile::tempdir().unwrap();
                    std::fs::create_dir_all(tmp.path().join("v/akten")).unwrap();
                    let path = tmp.path().join("v/akten/2026-01-01-prop.md");
                    std::fs::write(&path, &text).unwrap();
                    let cfg = IntakeConfig::new(tmp.path());
                    if value.is_empty() {
                        // An empty `reviewed` is a structure error: refused, untouched.
                        let e = review_sheet(
                            &cfg,
                            "2026-01-01-prop",
                            Some(d("2026-12-04")),
                            d("2026-12-04"),
                        )
                        .unwrap_err();
                        assert!(e.to_string().contains("`reviewed`"), "{e}");
                        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
                        cases += 1;
                        continue;
                    }
                    review_sheet(
                        &cfg,
                        "2026-01-01-prop",
                        Some(d("2026-12-04")),
                        d("2026-12-04"),
                    )
                    .unwrap_or_else(|e| panic!("{value:?} {eol:?} {bom:?}: {e}"));
                    let reviewed = std::fs::read_to_string(&path).unwrap();
                    let lines = changed_lines(&text, &reviewed);
                    assert_eq!(lines.len(), 1, "{value:?} {eol:?}:\n{reviewed}");
                    if let Some(&i) = lines.first() {
                        let line = reviewed.split('\n').nth(i).unwrap();
                        let q = value.chars().next().filter(|c| *c == '"' || *c == '\'');
                        let q = q.map(String::from).unwrap_or_default();
                        assert!(
                            line.starts_with(&format!("reviewed: {q}2026-12-04{q}")),
                            "{line:?}"
                        );
                        if value.contains('#') {
                            assert!(line.contains('#'), "comment lost: {line:?}");
                        }
                    }
                    assert!(reviewed.starts_with(bom));
                    review_sheet(&cfg, "2026-01-01-prop", None, d("2026-12-04")).unwrap();
                    let back = std::fs::read_to_string(&path).unwrap();
                    assert_eq!(
                        changed_lines(&reviewed, &back).len(),
                        1,
                        "{value:?} {eol:?}"
                    );
                    review_sheet(
                        &cfg,
                        "2026-01-01-prop",
                        Some(d("2026-12-04")),
                        d("2026-12-04"),
                    )
                    .unwrap();
                    assert_eq!(
                        std::fs::read_to_string(&path).unwrap(),
                        reviewed,
                        "{value:?} {eol:?}"
                    );
                    let base = cfg.load_base().unwrap();
                    let s = find_sheet(&base, "2026-01-01-prop").unwrap();
                    assert_eq!(s.reviewed, Reviewed::On(d("2026-12-04")));
                    assert_eq!(s.body.replace("\r\n", "\n").trim_end(), body.trim_end());
                    cases += 1;
                }
            }
        }
        assert_eq!(cases, values.len() * bodies.len() * 4);
    }
}
