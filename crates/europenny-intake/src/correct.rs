//! Correct a sheet the person has not reviewed yet.
//!
//! A mistake seen a minute after filing needs no second sheet that
//! supersedes the first: what the correction leaves out (a wrong deadline)
//! would live on in the old one. Writing the same id again, with no
//! originals and the same `source` (or none), replaces the sheet file. The
//! originals and the source are carried over, never touched; the earlier
//! version is kept in `_europenny/replaced/`, as is an index entry that is
//! replaced whole ([`keep`]). Only with the person present
//! ([`IntakeConfig::person_present`]), and never for a reviewed sheet:
//! that one is replaced by a new sheet with `supersedes`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use europenny_facts::edit::{append_header_lines, header_has, set_header_value, yaml_quote};
use europenny_facts::{Deadline, Fact, FactBase, Location, Reviewed, Sheet, one_line, parse_sheet};
use serde::Serialize;

use crate::config::IntakeConfig;
use crate::journal::{JournalEntry, append, read_journal};
use crate::lock::WriteLock;
use crate::safety::{
    canonical_inside, is_link, replace_tool_file, replace_with_new_file, tool_subdir,
};
use crate::write::WriteRequest;

/// The folder below `_europenny` that keeps earlier versions.
const KEPT_DIR: &str = "replaced";

/// What a write of an existing, unreviewed sheet replaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Correction {
    /// Where the earlier version is kept, relative to the data folder.
    pub kept: String,
    /// What the new version changes: old and new.
    pub changes: Vec<String>,
    /// The sheet's path, relative to the data folder.
    #[serde(skip)]
    sheet: String,
    #[serde(skip)]
    id: String,
    /// SHA-256 of the version the plan read.
    #[serde(skip)]
    old_sha256: String,
}

impl Correction {
    /// The sheet and its hash as the plan read it, for the receipt.
    pub(crate) fn replaces(&self) -> (&str, &str) {
        (&self.sheet, &self.old_sha256)
    }

    /// For the run log.
    pub(crate) fn said(&self) -> String {
        let n = self.changes.len();
        format!("; corrected ({n} changes), earlier version {}", self.kept)
    }
}

/// True when the run log has a review of the sheet `id`, also one undone
/// later: the person has seen it, so it is never corrected in place. A run
/// log that cannot be read counts as one.
pub(crate) fn was_reviewed(data_dir: &Path, id: &str) -> bool {
    match read_journal(data_dir) {
        Err(_) => true,
        Ok(j) => j
            .entries
            .iter()
            .any(|e| e.op.starts_with("review") && e.ids.iter().any(|i| i == id)),
    }
}

/// What `new` changes in `old`, each as old and new. An error when it is
/// about another subject: that is another paper, not a correction.
pub(crate) fn changes(old: &Sheet, new: &Sheet) -> Result<Vec<String>, String> {
    if old.subject != new.subject {
        return Err(format!(
            "the sheet `{}` belongs to the subject `{}`, the draft to `{}`: a correction keeps the subject; choose another id, and name this one in `supersedes` when the new sheet replaces it",
            old.id, old.subject, new.subject
        ));
    }
    let day = |d: Option<chrono::NaiveDate>| d.map(|d| d.to_string()).unwrap_or_default();
    let read = |r: &europenny_facts::ReadRecord| {
        let parts = r.parts.as_deref().unwrap_or("all");
        let more = if r.more == Some(true) { ", more" } else { "" };
        format!(
            "{:?} ({parts}{more}), deadlines {:?}",
            r.extent, r.deadlines
        )
    };
    let fields = |s: &Sheet| {
        [
            ("title", s.title.clone()),
            ("subject_type", s.subject_type.clone().unwrap_or_default()),
            ("read", s.read.as_ref().map(read).unwrap_or_default()),
            ("pages_seen", s.pages_seen.clone().unwrap_or_default()),
            ("type", s.doc_type.clone().unwrap_or_default()),
            ("counterparty", s.counterparty.clone()),
            ("doc_date", day(s.doc_date)),
            (
                "status",
                s.status.map(|x| x.to_string()).unwrap_or_default(),
            ),
            ("supersedes", s.supersedes.join(", ")),
            (
                "refs",
                (s.refs.iter().map(|(k, v)| format!("{k}={v}")))
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
        ]
    };
    let mut out = Vec::new();
    let mut say = |what: &str, a: Option<&str>, b: Option<&str>| {
        let shown = |v: Option<&str>| match v {
            None | Some("") => "nothing".to_string(),
            Some(v) => v.to_string(),
        };
        if a != b {
            out.push(one_line(&format!("{what}: {} -> {}", shown(a), shown(b))));
        }
    };
    for ((what, a), (_, b)) in fields(old).iter().zip(fields(new).iter()) {
        say(what, Some(a), Some(b));
    }
    let facts = |s: &Sheet| -> BTreeMap<String, String> {
        let text = |f: &Fact| {
            let unit = f.unit.as_deref().map(|u| format!(" {u}"));
            let scope = f.scope.map(|s| format!(" scope {s:?}"));
            let note = f.note.as_deref().map(|n| format!(" ({n})"));
            format!(
                "{}{} [{}]{}{}",
                f.value,
                unit.unwrap_or_default(),
                f.level,
                scope.unwrap_or_default(),
                note.unwrap_or_default()
            )
        };
        s.facts.iter().map(|f| (f.key.clone(), text(f))).collect()
    };
    let (a, b) = (facts(old), facts(new));
    let keys: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    for k in keys {
        let get = |m: &BTreeMap<String, String>| m.get(k).cloned();
        say(&format!("fact {k}"), get(&a).as_deref(), get(&b).as_deref());
    }
    let deadlines = |s: &Sheet| -> Vec<String> {
        let text = |d: &Deadline| {
            let action = d.action.as_deref().map(|a| format!(" - {a}"));
            let done = if d.done { " (done)" } else { "" };
            format!("{} {}{}{done}", d.date, d.what, action.unwrap_or_default())
        };
        s.deadlines.iter().map(text).collect()
    };
    let (a, b) = (deadlines(old), deadlines(new));
    for d in a.iter().filter(|d| !b.contains(d)) {
        say("deadline", Some(d), None);
    }
    for d in b.iter().filter(|d| !a.contains(d)) {
        say("deadline", None, Some(d));
    }
    if old.body.trim() != new.body.trim() {
        out.push("text below the header changed".to_string());
    }
    Ok(out)
}

/// The sheet `req` corrects; `None` when it is an ordinary write (then a
/// taken id is refused as ever).
pub(crate) fn corrected<'a>(
    cfg: &IntakeConfig,
    base: &'a FactBase,
    req: &WriteRequest<'_>,
    id: Option<&str>,
    vault: Option<&str>,
) -> Option<&'a Sheet> {
    let (id, vault) = (id?, vault?);
    if !cfg.person_present || !req.originals.is_empty() {
        return None;
    }
    let mut same = base.sheets().iter().filter(|s| s.id == id);
    let old = same.next()?;
    let rel = format!("{vault}/{}/{id}.md", cfg.facts.sheets_dir());
    if same.next().is_some()
        || old.path != rel
        || old.reviewed != Reviewed::Draft(false)
        || was_reviewed(&cfg.data_dir, id)
    {
        return None;
    }
    let nowhere = Location {
        vault: "",
        file_stem: "",
        rel_path: "",
    };
    let draft = parse_sheet(req.draft, &nowhere, &cfg.facts).sheet?;
    (draft.source.is_empty() || draft.source == old.source).then_some(old)
}

/// The draft with the source and originals of the sheet it corrects, and
/// what was carried over.
pub(crate) fn carry_over(draft: &str, old: &Sheet) -> Result<(String, Vec<String>), String> {
    let mut text = draft.to_string();
    let mut said = Vec::new();
    let has = |text: &str, field: &str| header_has(text, field).map_err(|e| e.to_string());
    let quoted: Vec<String> = old.source.iter().map(|s| yaml_quote(s)).collect();
    let value = match quoted.as_slice() {
        [] => None,
        [one] => Some(one.clone()),
        many => Some(format!("[{}]", many.join(", "))),
    };
    if let Some(value) = value {
        text = if has(&text, "source")? {
            set_header_value(&text, "source", &value)
        } else {
            append_header_lines(&text, &[format!("source: {value}")])
        }
        .map_err(|e| e.to_string())?;
    }
    if !old.originals.is_empty() && !has(&text, "originals")? {
        let mut lines = vec!["originals:".to_string()];
        for o in &old.originals {
            lines.push(format!(
                "  - {{file: {}, sha256: {}}}",
                yaml_quote(&o.file),
                o.sha256
            ));
        }
        text = append_header_lines(&text, &lines).map_err(|e| e.to_string())?;
        said.push("source and originals: those of the sheet it corrects".to_string());
    }
    Ok((text, said))
}

/// Plan the replacement of `old` at `sheet` (absolute): a real file inside
/// the data folder. Reads only.
pub(crate) fn plan(
    root_canon: &Path,
    old: &Sheet,
    sheet: &Path,
    changes: Vec<String>,
) -> Result<Correction, String> {
    let id = &old.id;
    if is_link(sheet) {
        return Err(format!(
            "the sheet `{id}` is a link; europenny edits only real files"
        ));
    }
    canonical_inside(root_canon, sheet)?;
    let bytes = std::fs::read(sheet).map_err(|e| format!("cannot read `{id}`: {e}"))?;
    let old_sha256 = europenny_facts::sha256_hex(&bytes);
    Ok(Correction {
        kept: kept_as(id, &old_sha256),
        changes,
        sheet: old.path.clone(),
        id: id.clone(),
        old_sha256,
    })
}

/// Where the earlier version of `name` with this SHA-256 is kept, relative
/// to the data folder.
pub(crate) fn kept_as(name: &str, sha256: &str) -> String {
    // Shorter than an id may be, so that the hash fits.
    let start: String = name.chars().take(100).collect();
    let hash = sha256.get(..12).unwrap_or(sha256);
    format!("_europenny/{KEPT_DIR}/{start}-{hash}.md")
}

/// Keep `old` as `kept` ([`kept_as`]).
pub(crate) fn keep(data_dir: &Path, kept: &str, old: &[u8]) -> Result<PathBuf, String> {
    let dir = tool_subdir(data_dir, &[KEPT_DIR])?;
    replace_tool_file(&dir, kept.rsplit('/').next().unwrap_or_default(), old)
}

/// Keep the earlier version, log what follows, then replace the sheet in
/// one step. The log line comes first, with the hash of the new version: a
/// run that dies in between leaves a change the digest shows, never one
/// nobody hears of. Without that line nothing is replaced.
pub(crate) fn replace(
    cfg: &IntakeConfig,
    c: &Correction,
    sheet: &Path,
    text: &str,
    lock: Option<&WriteLock>,
) -> Result<PathBuf, String> {
    let old = std::fs::read(sheet).map_err(|e| e.to_string())?;
    if europenny_facts::sha256_hex(&old) != c.old_sha256 {
        return Err("the sheet changed meanwhile; read it again and check the draft again".into());
    }
    let kept = keep(&cfg.data_dir, &c.kept, &old)?;
    if let Some(l) = lock {
        l.verify("commit")?;
        let entry = JournalEntry::new("sheet_write", "ok_correcting")
            .id(c.id.clone())
            .path(
                c.sheet.clone(),
                europenny_facts::sha256_hex(text.as_bytes()),
            )
            .detail(format!("about to be replaced{}", c.said()));
        append(l, &cfg.data_dir, &entry).map_err(|e| format!("the run log: {e}"))?;
    }
    replace_with_new_file(sheet, text.as_bytes(), || crate::write::fault("correct")).map_err(
        |e| {
            // The log says again what the file holds: the old version.
            if let Some(l) = lock {
                let entry = JournalEntry::new("sheet_write", "ok_not_corrected")
                    .id(c.id.clone())
                    .path(c.sheet.clone(), c.old_sha256.clone())
                    .detail(format!("the earlier version stays: {e}"));
                let _ = crate::journal::note(l, &cfg.data_dir, &entry);
            }
            e.to_string()
        },
    )?;
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{data_copy, draft, tree_digest};
    use crate::write::{WriteError, WriteOutcome, plan_write, write_sheet, write_sheet_checked};

    const ID: &str = "2026-11-28-beispiel-fitness-beitrag";
    const SHEET: &str = "vertraege/akten/2026-11-28-beispiel-fitness-beitrag.md";

    fn day() -> chrono::NaiveDate {
        europenny_facts::parse_iso_date("2026-12-04").unwrap()
    }

    fn write(cfg: &IntakeConfig, text: &str, o: &[String]) -> Result<WriteOutcome, WriteError> {
        write_sheet(cfg, &request(text, o), day())
    }

    fn request<'a>(draft: &'a str, originals: &'a [String]) -> WriteRequest<'a> {
        WriteRequest {
            draft,
            vault: None,
            originals,
            create_vault: false,
        }
    }

    /// A data folder with the gym letter filed, and the settings of a chat
    /// with the person.
    fn filed() -> (tempfile::TempDir, IntakeConfig) {
        let tmp = data_copy();
        let cfg = IntakeConfig::new(tmp.path()).with_person_present(true);
        let o = ["eingang/2026-11-28-fitness-brief.jpg".to_string()];
        write(&cfg, &draft("gym-price-letter.md"), &o).unwrap();
        (tmp, cfg)
    }

    #[test]
    fn an_unreviewed_sheet_is_corrected_and_the_old_version_kept() {
        let (tmp, cfg) = filed();
        let old = std::fs::read_to_string(tmp.path().join(SHEET)).unwrap();
        let fixed = draft("gym-price-letter.md")
            .replace("value: 49.90", "value: 47.90")
            .replace("deadlines:\n  - {date: 2026-12-31, what: \"Special termination right ends\", action: \"Decide whether to cancel\"}\n", "");
        // The check says what the write will do, and changes nothing.
        let before = tree_digest(tmp.path());
        let base = cfg.load_base().unwrap();
        let plan = plan_write(&cfg, &base, &request(&fixed, &[]), day()).unwrap();
        assert!(plan.can_write(), "{:?}", plan.refusals);
        assert!(plan.render_text().contains("corrects the unreviewed sheet"));
        assert_eq!(tree_digest(tmp.path()), before);

        let out = write(&cfg, &fixed, &[]).unwrap();
        let said = out.render_text();
        assert!(said.starts_with(&format!("corrected: {SHEET} ")), "{said}");
        let kept = out.corrects.unwrap().kept;
        assert!(kept.starts_with(&format!("_europenny/replaced/{ID}-")));
        assert_eq!(
            std::fs::read_to_string(tmp.path().join(&kept)).unwrap(),
            old
        );
        let base = cfg.load_base().unwrap();
        let s = base.sheets().iter().find(|s| s.id == ID).unwrap();
        assert_eq!(s.facts[0].value.to_string(), "47.90");
        assert!(s.deadlines.is_empty(), "what was wrong is gone");
        assert_eq!(s.reviewed, Reviewed::Draft(false));
        assert_eq!(s.originals.len(), 1);
        assert_eq!(s.source, [s.originals[0].file.clone()]);
        assert!(tmp.path().join(&s.originals[0].file).is_file());
        // Nothing else changed: the sheet, and the kept version is new.
        let mut after = tree_digest(tmp.path());
        after.retain(|p, _| !p.starts_with("_europenny/replaced/") && p != SHEET);
        let mut same = before;
        same.remove(SHEET);
        assert_eq!(after, same);
        // The run log names the earlier version.
        let log = std::fs::read_to_string(tmp.path().join(crate::journal::JOURNAL_FILE)).unwrap();
        assert!(log.lines().last().unwrap().contains(&kept), "{log}");
    }

    #[test]
    fn everything_else_under_a_taken_id_is_refused() {
        let (tmp, cfg) = filed();
        let text = draft("gym-price-letter.md");
        let refused = |cfg: &IntakeConfig, text: &str, o: &[String]| {
            let before = tree_digest(tmp.path());
            let e = write(cfg, text, o).unwrap_err().render_text();
            assert_eq!(tree_digest(tmp.path()), before);
            e
        };
        // Another paper: it has originals or a source of its own.
        let o = ["eingang/2026-11-28-fitness-brief-2.jpg".to_string()];
        let e = refused(&cfg, &text, &o);
        assert!(e.contains("to correct this unreviewed sheet"), "{e}");
        let mail = text.replace("title:", "source: \"mail:m1\"\ntitle:");
        assert!(refused(&cfg, &mail, &[]).contains("for another paper choose another id"));
        // Without the person nothing is corrected.
        let alone = cfg.clone().with_person_present(false);
        let e = refused(&alone, &text, &[]);
        assert!(e.contains("; choose another id"), "{e}");
        // A draft with an error.
        let bad = text.replace("level: document", "level: guess");
        refused(&cfg, &bad, &[]);
        // Reviewed: the person has seen it.
        crate::review_sheet(&cfg, ID, Some(day()), day()).unwrap();
        let e = refused(&cfg, &text, &[]);
        assert!(
            e.contains("never overwritten") && e.contains("supersedes"),
            "{e}"
        );
    }

    #[test]
    fn a_failed_or_outdated_correction_leaves_the_sheet() {
        let (tmp, cfg) = filed();
        let path = tmp.path().join(SHEET);
        let old = std::fs::read_to_string(&path).unwrap();
        let canon = std::fs::canonicalize(tmp.path()).unwrap();
        let base = cfg.load_base().unwrap();
        let sheet = base.sheets().iter().find(|s| s.id == ID).unwrap();
        let c = plan(&canon, sheet, &path, Vec::new()).unwrap();
        std::fs::write(&path, format!("{old}more\n")).unwrap();
        let e = replace(&cfg, &c, &path, "new", None).unwrap_err();
        assert!(e.contains("changed meanwhile"), "{e}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("{old}more\n")
        );
        assert!(!tmp.path().join("_europenny/replaced").exists());
        // Outside the data folder nothing is planned.
        let other = tempfile::tempdir().unwrap();
        let f = other.path().join("x.md");
        std::fs::write(&f, "x").unwrap();
        assert!(plan(&canon, sheet, &f, Vec::new()).is_err());
    }

    /// A hand edit between check and write is noticed by the receipt.
    #[test]
    fn a_hand_edit_after_the_check_is_not_overwritten() {
        let (tmp, cfg) = filed();
        let path = tmp.path().join(SHEET);
        let fixed = draft("gym-price-letter.md").replace("value: 49.90", "value: 47.90");
        let check = || {
            let base = cfg.load_base().unwrap();
            let plan = plan_write(&cfg, &base, &request(&fixed, &[]), day()).unwrap();
            assert!(plan.can_write(), "{:?}", plan.refusals);
            plan.receipt(&fixed)
        };
        let write = |r: &str| write_sheet_checked(&cfg, &request(&fixed, &[]), day(), Some(r));
        let receipt = check();
        let edited = std::fs::read_to_string(&path)
            .unwrap()
            .replace("title: ", "title: By hand, ");
        std::fs::write(&path, &edited).unwrap();
        let e = write(&receipt).unwrap_err().render_text();
        assert!(e.contains(&format!("{SHEET} changed since")), "{e}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), edited);
        // Checked again, the change shows and the write stands.
        let out = write(&check()).unwrap();
        let said = out.render_text();
        assert!(said.contains("  - title: By hand, "), "{said}");
        assert!(
            said.contains("fact monthly_fee: 49.90 EUR [document] (Page 1: new fee since 2026-09) -> 47.90 EUR"),
            "{said}"
        );
    }

    /// Old and new of everything that matters; another subject is refused.
    #[test]
    fn a_correction_says_what_it_changes() {
        let (tmp, cfg) = filed();
        let text = draft("gym-price-letter.md");
        let base = cfg.load_base().unwrap();
        let plan_of = |t: &str| plan_write(&cfg, &base, &request(t, &[]), day()).unwrap();
        assert_eq!(plan_of(&text).corrects.unwrap().changes, [""; 0]);
        let new = text
            .replace(
                "status: open",
                "status: closed\nsupersedes: 2025-09-20-beispiel-fitness-mitgliedschaft",
            )
            .replace(
                "{key: fee_change_from, value: 2026-09-01",
                "{key: other_date, value: 2026-09-01",
            )
            .replace("date: 2026-12-31", "date: 2027-01-31");
        let p = plan_of(&new);
        let said = p.render_text();
        for line in [
            "status: open -> closed",
            "supersedes: nothing -> 2025-09-20-beispiel-fitness-mitgliedschaft",
            "fact fee_change_from: 2026-09-01 [document] -> nothing",
            "fact other_date: nothing -> 2026-09-01 [document]",
            "deadline: 2026-12-31 Special termination right ends - Decide whether to cancel -> nothing",
            "deadline: nothing -> 2027-01-31 Special termination right ends - Decide whether to cancel",
        ] {
            assert!(said.contains(line), "{line}: {said}");
        }
        // What says how far the paper was read, notes and the text count too.
        let more = text
            .replace("status: open", "status: open\nsubject_type: membership")
            .replace(
                "level: document}",
                "level: document, scope: document, note: \"Page 9\"}",
            )
            + "\nAnother line.\n";
        let said = plan_of(&more).render_text();
        for part in [
            "subject_type: nothing -> membership",
            "scope Document (Page 9)",
            "text below the header changed",
        ] {
            assert!(said.contains(part), "{part}: {said}");
        }
        let other = text.replace("subject: gym-beispiel-fitness", "subject: gym-other");
        let p = plan_of(&other);
        assert!(!p.can_write());
        assert!(
            p.refusals
                .iter()
                .any(|r| r.contains("a correction keeps the subject")),
            "{:?}",
            p.refusals
        );
        drop(tmp);
    }

    /// Reviewed once, also when undone: never corrected in place.
    #[test]
    fn a_sheet_ever_reviewed_is_not_corrected() {
        let (_tmp, cfg) = filed();
        crate::review_sheet(&cfg, ID, Some(day()), day()).unwrap();
        crate::review_sheet(&cfg, ID, None, day()).unwrap();
        let base = cfg.load_base().unwrap();
        let s = base.sheets().iter().find(|s| s.id == ID).unwrap();
        assert_eq!(s.reviewed, Reviewed::Draft(false));
        let e = write(&cfg, &draft("gym-price-letter.md"), &[]).unwrap_err();
        let e = e.render_text();
        assert!(
            e.contains("is or was reviewed") && e.contains("supersedes"),
            "{e}"
        );
    }

    /// The change is in the run log before the sheet is replaced: a failure
    /// in between leaves a line, not a silent change.
    #[test]
    fn the_intent_is_logged_before_the_sheet_is_replaced() {
        let (tmp, cfg) = filed();
        let fixed = draft("gym-price-letter.md").replace("value: 49.90", "value: 47.90");
        write(&cfg, &fixed, &[]).unwrap();
        let log = read_journal(tmp.path()).unwrap().entries;
        let last: Vec<&str> = log
            .iter()
            .rev()
            .take(2)
            .map(|e| e.outcome.as_str())
            .collect();
        assert!(
            last[0].starts_with("ok") && last[1] == "ok_correcting",
            "{last:?}"
        );
        assert_eq!(log[log.len() - 1].hashes, log[log.len() - 2].hashes);
        // The replacement fails: the sheet stands, and the log says both.
        let again = fixed.replace("value: 47.90", "value: 46.90");
        crate::write::faults::set(Some("correct"));
        let r = write(&cfg, &again, &[]);
        crate::write::faults::set(None);
        assert!(r.is_err());
        let sheet = europenny_facts::sha256_file(&tmp.path().join(SHEET)).unwrap();
        let log = read_journal(tmp.path()).unwrap().entries;
        let said: Vec<&crate::journal::JournalEntry> = log
            .iter()
            .rev()
            .filter(|e| e.outcome.starts_with("ok"))
            .take(2)
            .collect();
        assert_eq!(said[0].outcome, "ok_not_corrected");
        assert_eq!(said[0].hashes, [sheet]);
        assert_eq!(said[1].outcome, "ok_correcting");
    }

    /// A sheet in a folder below the sheets folder cannot be corrected in
    /// place, and the refusal does not say it can.
    #[test]
    fn a_sheet_in_a_subfolder_gets_advice_that_works() {
        let (tmp, cfg) = filed();
        let dir = tmp.path().join("vertraege/akten/2026");
        std::fs::create_dir(&dir).unwrap();
        std::fs::rename(tmp.path().join(SHEET), dir.join(format!("{ID}.md"))).unwrap();
        let e = write(&cfg, &draft("gym-price-letter.md"), &[]).unwrap_err();
        let e = e.render_text();
        assert!(!e.contains("write it again with the same id"), "{e}");
        assert!(e.contains("name this one in `supersedes`"), "{e}");
    }

    #[test]
    fn several_sources_are_carried_over_whole() {
        let (_tmp, cfg) = filed();
        let base = cfg.load_base().unwrap();
        let mut old = base.sheets().iter().find(|s| s.id == ID).unwrap().clone();
        old.source = vec!["mail:m1".into(), "mail:m2".into()];
        let (text, said) = carry_over(&draft("gym-price-letter.md"), &old).unwrap();
        assert!(
            text.contains("source: [\"mail:m1\", \"mail:m2\"]\n"),
            "{text}"
        );
        assert!(text.contains("originals:\n") && said.len() == 1);
    }
}
