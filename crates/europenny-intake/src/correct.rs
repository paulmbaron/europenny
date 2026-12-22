//! Correct a sheet the person has not reviewed yet.
//!
//! A mistake seen a minute after filing needs no second sheet that
//! supersedes the first: what the correction leaves out (a wrong deadline)
//! would live on in the old one. Writing the same id again, with no
//! originals and the same `source` (or none), replaces the sheet file. The
//! originals and the source are carried over, never touched; the earlier
//! version is kept in `_europenny/replaced/`. Only with the person present
//! ([`IntakeConfig::outside_originals`]), and never for a reviewed sheet:
//! that one is replaced by a new sheet with `supersedes`.

use std::path::{Path, PathBuf};

use europenny_facts::edit::{append_header_lines, header_has, set_header_value, yaml_quote};
use europenny_facts::{FactBase, Location, Reviewed, Sheet, parse_sheet};
use serde::Serialize;

use crate::config::IntakeConfig;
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
    /// SHA-256 of the version the plan read.
    #[serde(skip)]
    old_sha256: String,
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
    if !cfg.outside_originals || !req.originals.is_empty() {
        return None;
    }
    let mut same = base.sheets().iter().filter(|s| s.id == id);
    let old = same.next()?;
    let rel = format!("{vault}/{}/{id}.md", cfg.facts.sheets_dir());
    if same.next().is_some() || old.path != rel || old.reviewed != Reviewed::Draft(false) {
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

/// Plan the replacement of `sheet` (absolute): a real file inside the data
/// folder. Reads only.
pub(crate) fn plan(root_canon: &Path, id: &str, sheet: &Path) -> Result<Correction, String> {
    if is_link(sheet) {
        return Err(format!(
            "the sheet `{id}` is a link; europenny edits only real files"
        ));
    }
    canonical_inside(root_canon, sheet)?;
    let old = std::fs::read(sheet).map_err(|e| format!("cannot read `{id}`: {e}"))?;
    let old_sha256 = europenny_facts::sha256_hex(&old);
    // Shorter than an id may be, so that the hash fits.
    let start: String = id.chars().take(100).collect();
    let kept = format!(
        "_europenny/{KEPT_DIR}/{start}-{}.md",
        old_sha256.get(..12).unwrap_or(&old_sha256)
    );
    Ok(Correction { kept, old_sha256 })
}

/// Keep the earlier version, then replace the sheet in one step.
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
    let dir = tool_subdir(&cfg.data_dir, &[KEPT_DIR])?;
    let name = c.kept.rsplit('/').next().unwrap_or_default();
    let kept = replace_tool_file(&dir, name, &old)?;
    if let Some(l) = lock {
        l.verify("commit")?;
    }
    replace_with_new_file(sheet, text.as_bytes(), || crate::write::fault("correct"))
        .map_err(|e| e.to_string())?;
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{data_copy, draft, tree_digest};
    use crate::write::{WriteError, WriteOutcome, plan_write, write_sheet};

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
        let cfg = IntakeConfig::new(tmp.path()).with_outside_originals(true);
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
        let alone = cfg.clone().with_outside_originals(false);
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
        let c = plan(&canon, ID, &path).unwrap();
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
        assert!(plan(&canon, "x", &f).is_err());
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
