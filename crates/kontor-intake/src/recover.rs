//! Repair or explain what an interrupted write left behind, so the next run
//! starts from a clean state without a person having to look.
//!
//! A write (see `write.rs`) moves the inbox files into a hidden staging
//! folder `<inbox>/.kontor-staging-<id>/` first, then copies them through a
//! hidden `.<name>.kontor-tmp` file onto a reserved target in the sheets
//! folder, writes the sheet the same way and finally deletes the staging
//! folder. After a crash, recovery decides per leftover:
//!
//! - **Staging folder, sheet written**: when every staged file has the hash
//!   of an original the sheet lists (and that original is on disk with that
//!   hash), the folder is cleared ("already filed, safe to clear").
//! - **Staging folder, no sheet**: the staged files are moved back into the
//!   inbox under their names, and partial targets of that id (empty
//!   reservations, temporary files, copies with a staged file's hash) are
//!   removed ("not filed, will be moved back").
//! - **Anything else** (a staged file that is not among the sheet's
//!   originals, a name already taken in the inbox, a target with other
//!   content) is left untouched and reported exactly ("needs a look").
//! - **Temporary files** `.<name>.kontor-tmp` in a sheets folder are removed
//!   when they are not the only copy: empty, equal to their target, or with
//!   the hash of a file in the inbox or a staging folder.
//! - **Empty reserved targets** (a zero-byte file named like an original of
//!   an id no sheet has) are removed.
//!
//! Recovery runs at the start of every write and as `kontor intake recover`
//! / the MCP tool `intake_recover`. With nothing to recover it changes nothing.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use kontor_facts::{FactBase, sha256_file};
use serde::Serialize;

use crate::config::IntakeConfig;
use crate::error::IntakeError;
use crate::inbox::STAGING_PREFIX;
use crate::lock::WriteLock;
use crate::safety::{is_link, shown};

/// Suffix of the temporary file a write copies through.
pub(crate) const TMP_SUFFIX: &str = ".kontor-tmp";

/// What a leftover is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum LeftoverState {
    /// A staging folder whose files are all filed with the sheet.
    AlreadyFiled,
    /// A staging folder of an id without a sheet: its files go back to the inbox.
    NotFiled,
    /// A temporary copy that is not the only copy.
    Temporary,
    /// An empty file reserving a target name of an id without a sheet.
    Reserved,
    /// Left untouched; `detail` says exactly what is there.
    NeedsLook,
}

impl LeftoverState {
    /// The state in words, as the inbox listing names it.
    pub fn as_str(self) -> &'static str {
        match self {
            LeftoverState::AlreadyFiled => "already filed, safe to clear",
            LeftoverState::NotFiled => "not filed, will be moved back",
            LeftoverState::Temporary => "temporary copy of an interrupted write, safe to remove",
            LeftoverState::Reserved => {
                "empty reserved name of an interrupted write, safe to remove"
            }
            LeftoverState::NeedsLook => "needs a look",
        }
    }
}

/// One leftover of an interrupted write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Leftover {
    /// Path relative to the data folder, forward slashes.
    pub path: String,
    pub state: LeftoverState,
    /// What is there.
    pub detail: String,
    /// What recovery did, or would do.
    pub action: String,
    /// True when the action was carried out.
    pub done: bool,
}

/// What a recovery found and did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RecoveryReport {
    pub leftovers: Vec<Leftover>,
    /// Every file recovery removes (or would remove), absolute.
    #[serde(skip)]
    pub(crate) cleared: Vec<PathBuf>,
}

impl RecoveryReport {
    /// True when there was nothing to recover.
    pub fn is_clean(&self) -> bool {
        self.leftovers.is_empty()
    }

    /// The leftovers that were left untouched and need a person.
    pub fn needs_look(&self) -> Vec<&Leftover> {
        self.leftovers
            .iter()
            .filter(|l| l.state == LeftoverState::NeedsLook || !l.done)
            .collect()
    }

    /// 0 when everything was repaired or nothing was there, 1 when something
    /// needs a look.
    pub fn exit_code(&self) -> i32 {
        i32::from(!self.needs_look().is_empty())
    }

    /// One line per leftover: path, state, what was done.
    pub fn render_text(&self) -> String {
        use std::fmt::Write as _;
        if self.is_clean() {
            return "nothing to recover: no leftovers of an interrupted write\n".to_string();
        }
        let mut s = String::new();
        for l in &self.leftovers {
            let _ = writeln!(
                s,
                "{}",
                kontor_facts::one_line(&format!(
                    "{}: {} ({}) - {}",
                    l.path,
                    l.state.as_str(),
                    l.detail,
                    l.action
                ))
            );
        }
        s
    }

    /// Short lines for other answers (a write, the inbox listing).
    pub(crate) fn summary_lines(&self) -> Vec<String> {
        self.leftovers
            .iter()
            .map(|l| {
                kontor_facts::one_line(&format!("{}: {}; {}", l.path, l.state.as_str(), l.action))
            })
            .collect()
    }
}

/// Recover the data folder: repair what an interrupted write left behind
/// and report what needs a look. Takes the write lock, so it never touches
/// a write in progress.
pub fn recover(cfg: &IntakeConfig) -> Result<RecoveryReport, IntakeError> {
    cfg.require_data()?;
    let _lock =
        WriteLock::acquire(&cfg.data_dir, None).map_err(|e| IntakeError::Refused(vec![e]))?;
    let base = cfg.load_base()?;
    run(cfg, &base, true)
}

/// The sheets folders of all vaults: real folders directly in the data
/// folder, not hidden, not the inbox.
fn sheets_dirs(cfg: &IntakeConfig) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(&cfg.data_dir) else {
        return out;
    };
    let mut entries: Vec<_> = rd.filter_map(Result::ok).collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with(['.', '_']) || name.eq_ignore_ascii_case(&cfg.inbox_dir) {
            continue;
        }
        let p = e.path();
        if is_link(&p) || !p.is_dir() {
            continue;
        }
        let s = p.join(cfg.facts.sheets_dir());
        if s.is_dir() && !is_link(&s) {
            out.push(s);
        }
    }
    out
}

/// Plain files directly in `dir`, sorted by name.
fn files_in(dir: &Path) -> Vec<(String, PathBuf, u64)> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut v: Vec<(String, PathBuf, u64)> = rd
        .filter_map(Result::ok)
        .filter_map(|e| {
            let m = std::fs::symlink_metadata(e.path()).ok()?;
            m.is_file().then(|| {
                (
                    e.file_name().to_string_lossy().into_owned(),
                    e.path(),
                    m.len(),
                )
            })
        })
        .collect();
    v.sort();
    v
}

/// The original name of a staged file `<n>-<name>`.
fn unstaged_name(staged: &str) -> &str {
    match staged.split_once('-') {
        Some((n, rest))
            if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && !rest.is_empty() =>
        {
            rest
        }
        _ => staged,
    }
}

/// True for a file name a write of `id` creates as an original or the sheet:
/// `<id>.<ext>`, `<id>-<n>.<ext>`, or their temporary file.
fn belongs_to(name: &str, id: &str) -> bool {
    let plain = name
        .strip_prefix('.')
        .and_then(|n| n.strip_suffix(TMP_SUFFIX))
        .unwrap_or(name);
    let Some(rest) = plain.strip_prefix(id) else {
        return false;
    };
    if rest.starts_with('.') {
        return true;
    }
    match rest.strip_prefix('-') {
        Some(r) => {
            let digits = r.bytes().take_while(u8::is_ascii_digit).count();
            digits > 0 && (r.len() == digits || r[digits..].starts_with('.'))
        }
        None => false,
    }
}

fn rel(cfg: &IntakeConfig, p: &Path) -> String {
    shown(p.strip_prefix(&cfg.data_dir).unwrap_or(p))
}

fn short(h: &str) -> &str {
    h.get(..12).unwrap_or(h)
}

/// Hashes of the files in the inbox (one level of subfolders) and in every
/// staging folder, with their sizes, to tell whether a temporary file is the
/// only copy of something.
fn copies_elsewhere(cfg: &IntakeConfig) -> HashSet<(u64, String)> {
    let mut out = HashSet::new();
    let inbox = cfg.inbox_path();
    let mut dirs = vec![inbox.clone()];
    if let Ok(rd) = std::fs::read_dir(&inbox) {
        for e in rd.filter_map(Result::ok) {
            let p = e.path();
            if p.is_dir() && !is_link(&p) {
                dirs.push(p);
            }
        }
    }
    for d in dirs {
        for (_, p, size) in files_in(&d) {
            if let Ok(h) = sha256_file(&p) {
                out.insert((size, h));
            }
        }
    }
    out
}

/// Assess (`act` false) or recover (`act` true) every leftover. The caller
/// holds the write lock when acting.
pub(crate) fn run(
    cfg: &IntakeConfig,
    base: &FactBase,
    act: bool,
) -> Result<RecoveryReport, IntakeError> {
    cfg.require_data()?;
    let dirs = sheets_dirs(cfg);
    let mut report = RecoveryReport::default();
    let mut handled: HashSet<PathBuf> = HashSet::new();
    let inbox = cfg.inbox_path();
    if inbox.is_dir() && !is_link(&inbox) {
        let mut stagings: Vec<(String, PathBuf)> = std::fs::read_dir(&inbox)
            .map(|rd| {
                rd.filter_map(Result::ok)
                    .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
                    .filter(|(n, _)| n.starts_with(STAGING_PREFIX))
                    .collect()
            })
            .unwrap_or_default();
        stagings.sort();
        for (name, path) in stagings {
            let id = name[STAGING_PREFIX.len()..].to_string();
            staging(cfg, base, &dirs, &path, &id, act, &mut report, &mut handled);
        }
    }
    temporaries(cfg, &dirs, act, &mut report, &handled);
    reservations(cfg, base, &dirs, act, &mut report, &handled);
    Ok(report)
}

#[allow(clippy::too_many_arguments)]
fn staging(
    cfg: &IntakeConfig,
    base: &FactBase,
    dirs: &[PathBuf],
    path: &Path,
    id: &str,
    act: bool,
    report: &mut RecoveryReport,
    handled: &mut HashSet<PathBuf>,
) {
    let shown_p = rel(cfg, path);
    if is_link(path) || !path.is_dir() {
        report.leftovers.push(Leftover {
            path: shown_p,
            state: LeftoverState::NeedsLook,
            detail: "named like a staging folder but not a folder".into(),
            action: "left untouched; remove or rename it".into(),
            done: false,
        });
        return;
    }
    let files = files_in(path);
    let odd: Vec<String> = std::fs::read_dir(path)
        .map(|rd| {
            rd.filter_map(Result::ok)
                .filter(|e| std::fs::symlink_metadata(e.path()).is_ok_and(|m| !m.is_file()))
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    let mut staged: Vec<(String, PathBuf, String)> = Vec::new();
    let mut unreadable: Vec<String> = Vec::new();
    for (n, p, _) in &files {
        match sha256_file(p) {
            Ok(h) => staged.push((n.clone(), p.clone(), h)),
            Err(e) => unreadable.push(format!("{n} ({e})")),
        }
    }
    let sheet_file = dirs
        .iter()
        .map(|d| d.join(format!("{id}.md")))
        .find(|p| std::fs::symlink_metadata(p).is_ok());
    if let Some(sheet_path) = sheet_file {
        // The sheet was written: the staged files must all be its originals.
        let mut filed: HashMap<String, String> = HashMap::new();
        if let Some(s) = base.sheets().iter().find(|s| s.id == id) {
            for o in &s.originals {
                let on_disk = sha256_file(&cfg.data_dir.join(&o.file)).ok();
                if on_disk.as_deref() == Some(o.sha256.as_str()) {
                    filed.insert(o.sha256.clone(), o.file.clone());
                }
            }
        }
        let all_filed = odd.is_empty()
            && unreadable.is_empty()
            && staged.iter().all(|(_, _, h)| filed.contains_key(h));
        if all_filed {
            let mut problems = Vec::new();
            if act {
                for (n, p, _) in &staged {
                    if let Err(e) = std::fs::remove_file(p) {
                        problems.push(format!("could not delete {n}: {e}"));
                    }
                }
                if problems.is_empty()
                    && let Err(e) = std::fs::remove_dir(path)
                {
                    problems.push(format!("could not remove the folder: {e}"));
                }
            }
            let names: Vec<&str> = staged.iter().map(|(n, _, _)| n.as_str()).collect();
            report.leftovers.push(Leftover {
                path: shown_p,
                state: LeftoverState::AlreadyFiled,
                detail: if names.is_empty() {
                    format!("empty; sheet {} is written", rel(cfg, &sheet_path))
                } else {
                    format!(
                        "{} filed with sheet {}",
                        names.join(", "),
                        rel(cfg, &sheet_path)
                    )
                },
                action: match (act, problems.is_empty()) {
                    (false, _) => "intake_recover clears it".into(),
                    (true, true) => "cleared".into(),
                    (true, false) => format!("NOT cleared: {}", problems.join("; ")),
                },
                done: act && problems.is_empty(),
            });
        } else {
            let mut parts: Vec<String> = staged
                .iter()
                .map(|(n, _, h)| match filed.get(h) {
                    Some(f) => format!("{n} (sha256 {}, filed as {f})", short(h)),
                    None => format!("{n} (sha256 {}, NOT among the sheet's originals)", short(h)),
                })
                .collect();
            parts.extend(unreadable.iter().map(|u| format!("{u}: unreadable")));
            parts.extend(odd.iter().map(|o| format!("{o}: not a plain file")));
            report.leftovers.push(Leftover {
                path: shown_p,
                state: LeftoverState::NeedsLook,
                detail: format!(
                    "sheet {} exists; in the folder: {}",
                    rel(cfg, &sheet_path),
                    parts.join(", ")
                ),
                action: "left untouched: compare with the sheet's originals, then move each file back into the inbox or delete it".into(),
                done: false,
            });
        }
        return;
    }

    // No sheet: the write did not finish. Partial targets of this id first.
    let staged_hashes: HashSet<&str> = staged.iter().map(|(_, _, h)| h.as_str()).collect();
    let mut removed: Vec<String> = Vec::new();
    let mut kept: Vec<String> = Vec::new();
    for d in dirs {
        for (n, p, size) in files_in(d) {
            if !belongs_to(&n, id) {
                continue;
            }
            let is_tmp = n.starts_with('.') && n.ends_with(TMP_SUFFIX);
            let hash = sha256_file(&p).ok();
            let partial = size == 0
                || (is_tmp && !staged.is_empty())
                || is_tmp && n.ends_with(&format!(".md{TMP_SUFFIX}"))
                || hash.as_deref().is_some_and(|h| staged_hashes.contains(h));
            handled.insert(p.clone());
            if partial {
                report.cleared.push(p.clone());
                if act {
                    match std::fs::remove_file(&p) {
                        Ok(()) => removed.push(rel(cfg, &p)),
                        Err(e) => kept.push(format!("{} (could not remove: {e})", rel(cfg, &p))),
                    }
                } else {
                    removed.push(rel(cfg, &p));
                }
            } else {
                kept.push(format!(
                    "{} (sha256 {}, not a copy of a staged file)",
                    rel(cfg, &p),
                    hash.as_deref().map(short).unwrap_or("unreadable")
                ));
            }
        }
    }
    // Then the staged files go back to the inbox.
    let inbox = cfg.inbox_path();
    let mut moved: Vec<String> = Vec::new();
    for (n, p, h) in &staged {
        let back = inbox.join(unstaged_name(n));
        if std::fs::symlink_metadata(&back).is_ok() {
            kept.push(format!(
                "{n} (sha256 {}): {} already exists in the inbox",
                short(h),
                rel(cfg, &back)
            ));
            continue;
        }
        if act && let Err(e) = std::fs::rename(p, &back) {
            kept.push(format!("{n}: could not move it back ({e})"));
            continue;
        }
        moved.push(rel(cfg, &back));
    }
    kept.extend(unreadable.iter().map(|u| format!("{u}: unreadable")));
    kept.extend(odd.iter().map(|o| format!("{o}: not a plain file")));
    let mut folder_removed = false;
    if act && kept.is_empty() {
        folder_removed = std::fs::remove_dir(path).is_ok();
    }
    let mut detail = format!("no sheet `{id}`");
    if !staged.is_empty() {
        detail.push_str(&format!(
            "; {} staged file(s): {}",
            staged.len(),
            staged
                .iter()
                .map(|(n, _, _)| n.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let mut action = Vec::new();
    let verb = |done: &str, todo: &str| {
        if act {
            done.to_string()
        } else {
            todo.to_string()
        }
    };
    if !moved.is_empty() {
        action.push(format!(
            "{} {}",
            verb("moved back to", "intake_recover moves them back to"),
            moved.join(", ")
        ));
    }
    if !removed.is_empty() {
        action.push(format!(
            "{} {}",
            verb(
                "removed the partial copies",
                "and removes the partial copies"
            ),
            removed.join(", ")
        ));
    }
    if action.is_empty() {
        action.push(verb(
            "removed the empty folder",
            "intake_recover removes the empty folder",
        ));
    }
    let done = act && kept.is_empty() && folder_removed;
    report.leftovers.push(Leftover {
        path: shown_p.clone(),
        state: if kept.is_empty() {
            LeftoverState::NotFiled
        } else {
            LeftoverState::NeedsLook
        },
        detail: if kept.is_empty() {
            detail
        } else {
            format!("{detail}; left untouched: {}", kept.join("; "))
        },
        action: if kept.is_empty() {
            action.join("; ")
        } else {
            format!(
                "{}; the rest needs a person: move or delete it, then run intake_recover again",
                action.join("; ")
            )
        },
        done,
    });
}

/// Temporary files in the sheets folders not handled with a staging folder.
fn temporaries(
    cfg: &IntakeConfig,
    dirs: &[PathBuf],
    act: bool,
    report: &mut RecoveryReport,
    handled: &HashSet<PathBuf>,
) {
    let mut elsewhere: Option<HashSet<(u64, String)>> = None;
    for d in dirs {
        for (n, p, size) in files_in(d) {
            if handled.contains(&p) || !n.starts_with('.') || !n.ends_with(TMP_SUFFIX) {
                continue;
            }
            let target_name = &n[1..n.len() - TMP_SUFFIX.len()];
            let target = d.join(target_name);
            let hash = sha256_file(&p).ok();
            let target_hash = sha256_file(&target).ok();
            let sheet_written =
                target_name.to_ascii_lowercase().ends_with(".md") && target.is_file();
            let copy_elsewhere = hash.as_ref().is_some_and(|h| {
                elsewhere
                    .get_or_insert_with(|| copies_elsewhere(cfg))
                    .contains(&(size, h.clone()))
            });
            let (safe, why) = if size == 0 {
                (true, "empty".to_string())
            } else if hash.is_some() && hash == target_hash {
                (true, format!("equal to {}", rel(cfg, &target)))
            } else if sheet_written {
                (true, format!("the sheet {} is written", rel(cfg, &target)))
            } else if copy_elsewhere {
                (
                    true,
                    "a file with the same content is in the inbox".to_string(),
                )
            } else {
                (false, String::new())
            };
            if safe {
                report.cleared.push(p.clone());
                let res = if act {
                    std::fs::remove_file(&p).map_err(|e| e.to_string())
                } else {
                    Ok(())
                };
                report.leftovers.push(Leftover {
                    path: rel(cfg, &p),
                    state: LeftoverState::Temporary,
                    detail: why,
                    action: match (act, &res) {
                        (false, _) => "intake_recover removes it".into(),
                        (true, Ok(())) => "removed".into(),
                        (true, Err(e)) => format!("NOT removed: {e}"),
                    },
                    done: act && res.is_ok(),
                });
            } else {
                report.leftovers.push(Leftover {
                    path: rel(cfg, &p),
                    state: LeftoverState::NeedsLook,
                    detail: format!(
                        "temporary copy, {} bytes, sha256 {}; no other copy found in the inbox or a staging folder",
                        size,
                        hash.as_deref().map(short).unwrap_or("unreadable")
                    ),
                    action: "kept, it may be the only copy: open it; if it is a document, put it into the inbox, then delete it".into(),
                    done: false,
                });
            }
        }
    }
}

/// Empty files that reserve a target name of an id no sheet has.
fn reservations(
    cfg: &IntakeConfig,
    base: &FactBase,
    dirs: &[PathBuf],
    act: bool,
    report: &mut RecoveryReport,
    handled: &HashSet<PathBuf>,
) {
    let listed: HashSet<&str> = base
        .sheets()
        .iter()
        .flat_map(|s| s.originals.iter().map(|o| o.file.as_str()))
        .collect();
    for d in dirs {
        for (n, p, size) in files_in(d) {
            if size != 0
                || handled.contains(&p)
                || n.starts_with('.')
                || n.to_ascii_lowercase().ends_with(".md")
                || kontor_facts::parse_iso_date(n.get(..10).unwrap_or_default()).is_none()
                || n.as_bytes().get(10) != Some(&b'-')
            {
                continue;
            }
            let r = rel(cfg, &p);
            if listed.contains(r.as_str()) || base.sheets().iter().any(|s| belongs_to(&n, &s.id)) {
                continue;
            }
            report.cleared.push(p.clone());
            let res = if act {
                std::fs::remove_file(&p).map_err(|e| e.to_string())
            } else {
                Ok(())
            };
            report.leftovers.push(Leftover {
                path: r,
                state: LeftoverState::Reserved,
                detail: "empty, and no sheet has this name's id".into(),
                action: match (act, &res) {
                    (false, _) => "intake_recover removes it".into(),
                    (true, Ok(())) => "removed".into(),
                    (true, Err(e)) => format!("NOT removed: {e}"),
                },
                done: act && res.is_ok(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{data_copy, tree_digest};

    const ID: &str = "2026-11-28-beispiel-fitness-beitrag";
    const FILED: &str = "2025-09-20-beispiel-fitness-mitgliedschaft";

    fn staging_dir(root: &Path, id: &str) -> PathBuf {
        let p = root.join("eingang").join(format!("{STAGING_PREFIX}{id}"));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn rec(root: &Path) -> RecoveryReport {
        recover(&IntakeConfig::new(root)).unwrap()
    }

    #[test]
    fn nothing_to_recover_changes_nothing() {
        let tmp = data_copy();
        let before = tree_digest(tmp.path());
        let r = rec(tmp.path());
        assert!(r.is_clean(), "{r:?}");
        assert_eq!(r.exit_code(), 0);
        assert_eq!(
            r.render_text(),
            "nothing to recover: no leftovers of an interrupted write\n"
        );
        assert_eq!(tree_digest(tmp.path()), before);
    }

    #[test]
    fn staging_without_sheet_moves_back_and_removes_partials() {
        let tmp = data_copy();
        let root = tmp.path();
        let akten = root.join("vertraege/akten");
        let page = std::fs::read(root.join("eingang/2026-11-28-fitness-brief.jpg")).unwrap();
        let st = staging_dir(root, ID);
        std::fs::rename(
            root.join("eingang/2026-11-28-fitness-brief.jpg"),
            st.join("1-2026-11-28-fitness-brief.jpg"),
        )
        .unwrap();
        // A finished copy, a reservation, a half-written temporary file and the sheet's temporary file.
        std::fs::write(akten.join(format!("{ID}-1.jpg")), &page).unwrap();
        std::fs::write(akten.join(format!("{ID}-2.jpg")), "").unwrap();
        std::fs::write(akten.join(format!(".{ID}-2.jpg{TMP_SUFFIX}")), "half").unwrap();
        std::fs::write(akten.join(format!(".{ID}.md{TMP_SUFFIX}")), "---\n").unwrap();
        // Assessment first: nothing changes.
        let cfg = IntakeConfig::new(root);
        let before = tree_digest(root);
        let a = run(&cfg, &cfg.load_base().unwrap(), false).unwrap();
        assert_eq!(tree_digest(root), before);
        assert_eq!(a.leftovers.len(), 1, "{a:?}");
        assert_eq!(a.leftovers[0].state, LeftoverState::NotFiled);
        assert!(!a.leftovers[0].done);
        // Recovery.
        let r = rec(root);
        assert_eq!(r.leftovers.len(), 1, "{r:?}");
        let l = &r.leftovers[0];
        assert_eq!(l.state, LeftoverState::NotFiled);
        assert!(l.done, "{l:?}");
        assert!(
            l.action
                .contains("moved back to eingang/2026-11-28-fitness-brief.jpg"),
            "{}",
            l.action
        );
        assert_eq!(
            std::fs::read(root.join("eingang/2026-11-28-fitness-brief.jpg")).unwrap(),
            page
        );
        assert!(!st.exists());
        for n in [
            format!("{ID}-1.jpg"),
            format!("{ID}-2.jpg"),
            format!(".{ID}-2.jpg{TMP_SUFFIX}"),
            format!(".{ID}.md{TMP_SUFFIX}"),
        ] {
            assert!(!akten.join(&n).exists(), "{n}");
        }
        assert_eq!(r.exit_code(), 0);
        assert!(rec(root).is_clean());
    }

    #[test]
    fn staging_with_sheet_is_cleared_when_all_filed() {
        let tmp = data_copy();
        let root = tmp.path();
        let cfg = IntakeConfig::new(root);
        // File a sheet normally, then put a copy of its original back into a staging folder.
        let text = crate::testutil::draft("gym-price-letter.md");
        let o = vec!["eingang/2026-11-28-fitness-brief.jpg".to_string()];
        let page = std::fs::read(root.join(&o[0])).unwrap();
        crate::write::write_sheet(
            &cfg,
            &crate::write::WriteRequest {
                draft: &text,
                vault: None,
                originals: &o,
                create_vault: false,
            },
            kontor_facts::parse_iso_date("2026-12-04").unwrap(),
        )
        .unwrap();
        let st = staging_dir(root, ID);
        std::fs::write(st.join("1-2026-11-28-fitness-brief.jpg"), &page).unwrap();
        let r = rec(root);
        assert_eq!(r.leftovers.len(), 1, "{r:?}");
        assert_eq!(r.leftovers[0].state, LeftoverState::AlreadyFiled);
        assert_eq!(r.leftovers[0].action, "cleared");
        assert!(!st.exists());
        // A staged file that is not among the sheet's originals: untouched and reported.
        let st = staging_dir(root, ID);
        std::fs::write(st.join("1-other.jpg"), "something else").unwrap();
        let before = tree_digest(root);
        let r = rec(root);
        assert_eq!(tree_digest(root), before);
        assert_eq!(r.leftovers[0].state, LeftoverState::NeedsLook);
        assert!(
            r.leftovers[0].detail.contains("1-other.jpg (sha256 "),
            "{:?}",
            r.leftovers
        );
        assert!(
            r.leftovers[0]
                .detail
                .contains("NOT among the sheet's originals")
        );
        assert_eq!(r.exit_code(), 1);
    }

    #[test]
    fn staging_without_sheet_but_taken_name_needs_a_look() {
        let tmp = data_copy();
        let root = tmp.path();
        let st = staging_dir(root, ID);
        // The inbox already has a file of that name: nothing is overwritten.
        std::fs::write(st.join("1-2026-11-28-fitness-brief.jpg"), "staged copy").unwrap();
        let before = tree_digest(root);
        let r = rec(root);
        assert_eq!(tree_digest(root), before);
        assert_eq!(r.leftovers[0].state, LeftoverState::NeedsLook);
        assert!(
            r.leftovers[0]
                .detail
                .contains("already exists in the inbox"),
            "{:?}",
            r.leftovers
        );
        // An empty staging folder of an id without a sheet is removed.
        let st2 = staging_dir(root, "2026-01-01-x-y");
        let r = rec(root);
        assert!(!st2.exists());
        assert!(
            r.leftovers
                .iter()
                .any(|l| l.state == LeftoverState::NotFiled
                    && l.action == "removed the empty folder")
        );
    }

    #[test]
    fn temporaries_and_reservations() {
        let tmp = data_copy();
        let root = tmp.path();
        let akten = root.join("vertraege/akten");
        let inbox_page = std::fs::read(root.join("eingang/2026-11-28-fitness-brief.jpg")).unwrap();
        // A temporary copy of an inbox file: not the only copy.
        let t1 = akten.join(format!(".2026-12-01-a-b.jpg{TMP_SUFFIX}"));
        std::fs::write(&t1, &inbox_page).unwrap();
        // An empty temporary file.
        let t2 = akten.join(format!(".2026-12-01-a-c.pdf{TMP_SUFFIX}"));
        std::fs::write(&t2, "").unwrap();
        // A temporary file that may be the only copy: kept.
        let t3 = akten.join(format!(".2026-12-01-a-d.pdf{TMP_SUFFIX}"));
        std::fs::write(&t3, "only copy").unwrap();
        // An empty reservation of an id without a sheet, and an empty file of a filed sheet.
        let r1 = akten.join("2026-12-01-a-e-1.jpg");
        std::fs::write(&r1, "").unwrap();
        let keep = akten.join(format!("{FILED}-9.jpg"));
        std::fs::write(&keep, "").unwrap();
        let r = rec(root);
        assert!(!t1.exists() && !t2.exists() && !r1.exists());
        assert!(t3.exists() && keep.exists());
        let by_path = |p: &Path| {
            let rp = rel(&IntakeConfig::new(root), p);
            r.leftovers.iter().find(|l| l.path == rp).cloned().unwrap()
        };
        assert_eq!(by_path(&t1).state, LeftoverState::Temporary);
        assert_eq!(by_path(&t2).state, LeftoverState::Temporary);
        assert_eq!(by_path(&t3).state, LeftoverState::NeedsLook);
        assert!(by_path(&t3).action.contains("may be the only copy"));
        assert_eq!(by_path(&r1).state, LeftoverState::Reserved);
        assert_eq!(r.leftovers.len(), 4, "{r:?}");
        assert!(r.render_text().contains("needs a look"));
        assert_eq!(r.summary_lines().len(), 4);
    }

    #[test]
    fn helpers() {
        assert_eq!(unstaged_name("1-brief.jpg"), "brief.jpg");
        assert_eq!(unstaged_name("12-a-b.jpg"), "a-b.jpg");
        assert_eq!(unstaged_name("brief.jpg"), "brief.jpg");
        assert_eq!(unstaged_name("x-1.jpg"), "x-1.jpg");
        assert!(belongs_to("2026-01-01-a.jpg", "2026-01-01-a"));
        assert!(belongs_to("2026-01-01-a-2.jpg", "2026-01-01-a"));
        assert!(belongs_to("2026-01-01-a-1.md.txt", "2026-01-01-a"));
        assert!(belongs_to(".2026-01-01-a-2.jpg.kontor-tmp", "2026-01-01-a"));
        assert!(belongs_to("2026-01-01-a.md", "2026-01-01-a"));
        assert!(!belongs_to("2026-01-01-ab.jpg", "2026-01-01-a"));
        assert!(!belongs_to("2026-01-01-a-b.jpg", "2026-01-01-a"));
        assert_eq!(
            LeftoverState::NotFiled.as_str(),
            "not filed, will be moved back"
        );
    }
}
