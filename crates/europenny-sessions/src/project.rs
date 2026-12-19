//! Projects: what the person works on for a while (a purchase, a move, a
//! job change, something they build), beside the standing roles. Thin: a
//! registry `_europenny/projects.md`, and `projects/<slug>` as an area for
//! decisions and session logs. No tasks, no due dates, no reading of the
//! project's files: `where` is compared as a string, never opened.
//!
//! The registry is one block per project: a `## <slug>` heading, then one
//! `- key: value` line per field, each value a JSON value, in a fixed
//! order; parsed strictly, like `decisions.md`. Candidates (projects an
//! unattended run held back) live beside it in
//! `_europenny/project-candidates.md`, in the same form.

use std::fmt::Write as _;
use std::path::Path;

use europenny_intake::{JournalEntry, JournalLock};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::error::SessionError;
use crate::note::{By, list_decisions, read_notes};
use crate::queue::read_own_file;
use crate::record::Record;

/// The registry, relative to the data folder.
pub const PROJECTS_FILE: &str = "_europenny/projects.md";
const PROJECTS_NAME: &str = "projects.md";
/// The candidates an unattended run held back, beside the registry.
pub const CANDIDATES_FILE: &str = "_europenny/project-candidates.md";
const CANDIDATES_NAME: &str = "project-candidates.md";
/// The area of a project is this prefix and its slug.
pub const PROJECT_AREA_PREFIX: &str = "projects/";
/// The area for what belongs to no role and no project: the tool itself,
/// the person's way of working.
pub const GENERAL_AREA: &str = "general";
/// The most paths a project names.
pub const MAX_WHERE: usize = 10;
/// Projects set up by unattended runs that the person has not seen yet in a
/// read digest: while this many wait, an unattended run sets up no further
/// one; it records a candidate instead.
pub const UNATTENDED_UNSEEN_MAX: usize = 5;
/// The reason that marks a project the person closed as unwanted.
pub const NOT_A_PROJECT: &str = "not a project";
const MAX_SLUG: usize = 60;
const MAX_TITLE: usize = 120;
const MAX_GOAL: usize = 300;
const MAX_PATH: usize = 400;
const MAX_QUOTE: usize = 500;

/// Where a project stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectState {
    Active,
    Parked,
    Done,
}

impl ProjectState {
    pub fn parse(s: &str) -> Option<ProjectState> {
        match s.trim() {
            "active" => Some(ProjectState::Active),
            "parked" => Some(ProjectState::Parked),
            "done" => Some(ProjectState::Done),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ProjectState::Active => "active",
            ProjectState::Parked => "parked",
            ProjectState::Done => "done",
        }
    }
}

/// An attended run's statement that a project is a different undertaking
/// from one it resembles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DistinctFrom {
    pub slug: String,
    /// The profile of the run that stated it: always `full`.
    pub by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    pub at: String,
}

/// One change of a project's field, kept in its history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldChange {
    pub at: String,
    /// `full` or `unattended`.
    pub by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// `title`, `goal`, `where`, `state` or `end_reason`.
    pub field: String,
    /// The values as text: `where` joined by ", "; empty for none.
    pub old: String,
    pub new: String,
}

impl FieldChange {
    /// `field "old" -> "new"`.
    pub fn line(&self) -> String {
        format!(
            "{} \"{}\" -> \"{}\"",
            self.field,
            europenny_facts::one_line(&self.old),
            europenny_facts::one_line(&self.new)
        )
    }
}

/// One project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    #[serde(skip_deserializing)]
    pub slug: String,
    pub title: String,
    /// One line: what the project is for.
    pub goal: String,
    pub state: ProjectState,
    /// When it was created.
    pub since: String,
    /// When it was last parked or done; empty while active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<String>,
    /// Where its files live: folders inside the data folder (relative) or
    /// absolute paths elsewhere. Compared as strings only, never read.
    #[serde(default, rename = "where", skip_serializing_if = "Vec::is_empty")]
    pub where_: Vec<String>,
    /// Who created it: `full` (a run with the person) or `unattended`.
    /// `since` is when.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
    /// The session that created it, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// Why the person ended it, for example "not a project".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_reason: Option<String>,
    /// Projects it resembles and is still different from, with who said so.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub distinct_from: Vec<DistinctFrom>,
    /// Every change of a field after its creation, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<FieldChange>,
}

const ORDER: [&str; 11] = [
    "title",
    "goal",
    "state",
    "since",
    "ended",
    "where",
    "created_by",
    "session",
    "end_reason",
    "distinct_from",
    "history",
];

impl Project {
    /// The area of this project.
    pub fn area(&self) -> String {
        format!("{PROJECT_AREA_PREFIX}{}", self.slug)
    }

    /// True when the person closed it as unwanted ("not a project").
    pub fn closed_as_not_a_project(&self) -> bool {
        self.state != ProjectState::Active
            && self
                .end_reason
                .as_deref()
                .is_some_and(|r| r.trim().to_lowercase().starts_with(NOT_A_PROJECT))
    }
}

/// Where a candidate stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateState {
    /// Waiting for the person or an attended session.
    Open,
    /// An attended session set it up as a project.
    Accepted,
    /// The person dismissed it; it stays in the file.
    Dismissed,
}

impl CandidateState {
    pub fn as_str(self) -> &'static str {
        match self {
            CandidateState::Open => "open",
            CandidateState::Accepted => "accepted",
            CandidateState::Dismissed => "dismissed",
        }
    }
}

/// A project an unattended run did not set up: it resembled an existing
/// one, or too many of its projects were not yet seen by the person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    #[serde(skip_deserializing)]
    pub slug: String,
    pub title: String,
    pub goal: String,
    #[serde(default, rename = "where", skip_serializing_if = "Vec::is_empty")]
    pub where_: Vec<String>,
    pub state: CandidateState,
    /// Why it was held back.
    pub why: String,
    /// The profile of the run that proposed it.
    pub by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The person's words, or the log line, that prompted it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
    pub recorded: String,
    /// When it was accepted or dismissed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<String>,
    /// Why the person dismissed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

const CANDIDATE_ORDER: [&str; 11] = [
    "title", "goal", "where", "state", "why", "by", "session", "quote", "recorded", "ended",
    "reason",
];

/// Why `slug` is not a project slug (kebab-case: lowercase letters and
/// digits in parts joined by single hyphens), or `None`. A pure decision.
pub fn slug_problem(slug: &str) -> Option<String> {
    let ok = !slug.is_empty()
        && slug.len() <= MAX_SLUG
        && slug.split('-').all(|p| {
            !p.is_empty()
                && p.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        });
    (!ok).then(|| {
        format!(
            "`{}` is not a project slug: lowercase letters and digits joined by hyphens, at most {MAX_SLUG}",
            europenny_facts::one_line(slug).chars().take(80).collect::<String>()
        )
    })
}

/// The parts of a normalised absolute path after its root, lowercase, and
/// what kind of root it has: `unix` (`/`), `drive` (`c:`) or `network`
/// (`//host`).
fn path_parts(normal: &str) -> (&'static str, Vec<String>) {
    let lower = normal.to_lowercase();
    let (kind, rest) = if let Some(r) = lower.strip_prefix("//") {
        ("network", r.to_string())
    } else if lower.get(1..2) == Some(":") {
        ("drive", lower.get(2..).unwrap_or_default().to_string())
    } else {
        ("unix", lower)
    };
    let parts = rest
        .split('/')
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect();
    (kind, parts)
}

/// Why a `where` path cannot be kept, or `None`: empty, too long, with
/// control characters or a `.` or `..` part, a `~` path; a drive or
/// filesystem root or a network share; a user's home folder or the folder
/// that holds the homes; the data folder or a folder above it. A project
/// names its own folder, never one that holds everything else. A pure
/// decision on the strings; no path is looked at.
pub fn where_problem(p: &str, data_dir: &str) -> Option<String> {
    let shown: String = europenny_facts::one_line(p).chars().take(80).collect();
    if p.trim().is_empty() {
        return Some("an empty path".into());
    }
    if p.len() > MAX_PATH || p.chars().any(char::is_control) {
        return Some(format!("`{shown}` is too long or holds control characters"));
    }
    if p.split(['/', '\\']).any(|c| c == "." || c == "..") {
        return Some(format!("`{shown}` has a . or .. part"));
    }
    if p.trim().starts_with('~') {
        return Some(format!(
            "`{shown}` starts with ~, which is not expanded: give the full path"
        ));
    }
    let n = normalised(p, data_dir);
    let (kind, parts) = path_parts(&n);
    let too_wide = |what: &str| {
        Some(format!(
            "`{shown}` is {what}: a project names its own folder, never one that holds everything else"
        ))
    };
    match (kind, parts.len()) {
        (_, 0) => return too_wide("a drive or filesystem root"),
        ("network", 1 | 2) => return too_wide("a network share or its root"),
        _ => {}
    }
    let first = parts.first().map(String::as_str).unwrap_or_default();
    let homes = match kind {
        "unix" => ["home", "users"].contains(&first) || (first == "root" && parts.len() == 1),
        "drive" => ["users", "documents and settings"].contains(&first),
        _ => false,
    };
    if homes && parts.len() <= 2 {
        return too_wide("a user's home folder or the folder that holds the homes");
    }
    let data = normalised(data_dir, data_dir);
    if !data.is_empty() && (n == data || data.starts_with(&format!("{n}/"))) {
        return too_wide("the data folder or a folder above it");
    }
    None
}

/// Every area of a data folder: `general` first, then the roles (vaults and
/// index roots), then `projects/<slug>` for every project in any state.
pub fn all_areas(cfg: &europenny_intake::IntakeConfig, projects: &[Project]) -> Vec<String> {
    let mut out = vec![GENERAL_AREA.to_string()];
    out.extend(
        crate::names::areas(cfg)
            .into_iter()
            .filter(|a| a != GENERAL_AREA && a != "projects"),
    );
    out.extend(projects.iter().map(Project::area));
    out
}

/// The log file name of an area: a project's `projects/<slug>` becomes
/// `projects__<slug>.md`, so no file name holds a path separator.
pub fn log_file_name(area: &str) -> String {
    format!("{}.md", area.replace('/', "__"))
}

/// A path as compared: forward slashes, no trailing slash, relative ones
/// below the data folder, without case on Windows.
pub fn normalised(path: &str, data_dir: &str) -> String {
    let p = path.trim().replace('\\', "/");
    let abs = p.starts_with('/') || p.get(1..2) == Some(":");
    let full = if abs {
        p
    } else {
        format!("{}/{p}", data_dir.replace('\\', "/").trim_end_matches('/'))
    };
    let mut out = full.trim_end_matches('/').to_string();
    while out.contains("//") && !out.starts_with("//") {
        out = out.replace("//", "/");
    }
    if cfg!(windows) {
        out = out.to_lowercase();
    }
    out
}

/// How deep `inner` lies in `outer`: `Some(0)` for the same path, the
/// number of parts below it when inside, `None` otherwise.
fn depth_inside(inner: &str, outer: &str) -> Option<usize> {
    if outer.is_empty() || inner.is_empty() {
        return None;
    }
    if inner == outer {
        return Some(0);
    }
    inner
        .strip_prefix(&format!("{outer}/"))
        .map(|rest| rest.split('/').count())
}

/// The project whose `where` holds `cwd` most closely: of all projects with
/// a path that is `cwd` or above it, the ones with the deepest such path
/// (more than one only on a tie). Compared as normalised path strings only.
/// A hint for the reading session, never an assignment.
pub fn cwd_projects(projects: &[Project], cwd: &str, data_dir: &str) -> Vec<String> {
    let c = normalised(cwd, data_dir);
    let reach: Vec<(usize, &Project)> = projects
        .iter()
        .filter_map(|p| {
            p.where_
                .iter()
                .map(|w| normalised(w, data_dir))
                .filter(|w| depth_inside(&c, w).is_some())
                .map(|w| w.len())
                .max()
                .map(|n| (n, p))
        })
        .collect();
    let deepest = reach.iter().map(|(n, _)| *n).max().unwrap_or(0);
    reach
        .into_iter()
        .filter(|(n, _)| *n == deepest)
        .map(|(_, p)| p.slug.clone())
        .collect()
}

fn path_of(data: &Path) -> std::path::PathBuf {
    data.join("_europenny").join(PROJECTS_NAME)
}

fn candidates_path(data: &Path) -> std::path::PathBuf {
    data.join("_europenny").join(CANDIDATES_NAME)
}

/// Blocks of `- key: <json>` lines under `## <slug>` headings, in `order`.
fn render_blocks<'a, T: Serialize + 'a>(
    head: &str,
    items: impl Iterator<Item = (&'a str, &'a T)>,
    order: &[&str],
) -> String {
    let mut s = String::from(head);
    for (slug, item) in items {
        let _ = write!(s, "\n## {slug}\n");
        let v = serde_json::to_value(item).unwrap_or_default();
        for k in order {
            if let Some(x) = v.get(*k) {
                let _ = writeln!(s, "- {k}: {x}");
            }
        }
    }
    s
}

type OpenBlock = (String, serde_json::Map<String, serde_json::Value>, usize);

/// Parse blocks strictly: the line and reason of the first line that does
/// not fit; each heading a slug, each once.
fn parse_blocks<T: DeserializeOwned>(
    text: &str,
    order: &[&str],
    what: &str,
) -> Result<Vec<(String, T)>, String> {
    let mut out: Vec<(String, T)> = Vec::new();
    let mut cur: Option<OpenBlock> = None;
    let finish = |c: OpenBlock, out: &mut Vec<(String, T)>| -> Result<(), String> {
        let (slug, map, line) = c;
        let item: T = serde_json::from_value(serde_json::Value::Object(map))
            .map_err(|e| format!("line {line}: the {what} {slug} is not complete: {e}"))?;
        if out.iter().any(|(s, _)| *s == slug) {
            return Err(format!("line {line}: the {what} {slug} appears twice"));
        }
        out.push((slug, item));
        Ok(())
    };
    for (i, line) in text.lines().enumerate() {
        let n = i + 1;
        if let Some(slug) = line.strip_prefix("## ") {
            if let Some(c) = cur.take() {
                finish(c, &mut out)?;
            }
            let slug = slug.trim();
            if let Some(e) = slug_problem(slug) {
                return Err(format!("line {n}: {e}"));
            }
            cur = Some((slug.to_string(), serde_json::Map::new(), n));
            continue;
        }
        let Some((_, map, _)) = cur.as_mut() else {
            continue;
        };
        if line.trim().is_empty() {
            continue;
        }
        let Some((k, v)) = line.strip_prefix("- ").and_then(|l| l.split_once(": ")) else {
            return Err(format!("line {n}: not a `- key: value` line"));
        };
        if !order.contains(&k) {
            return Err(format!("line {n}: unknown field `{k}`"));
        }
        let v: serde_json::Value = serde_json::from_str(v)
            .map_err(|e| format!("line {n}: the value of {k} is not JSON: {e}"))?;
        if map.insert(k.to_string(), v).is_some() {
            return Err(format!("line {n}: {k} appears twice"));
        }
    }
    if let Some(c) = cur.take() {
        finish(c, &mut out)?;
    }
    Ok(out)
}

/// The file's text.
pub fn render_projects(projects: &[Project]) -> String {
    render_blocks(
        "# Projects\n\nGenerated by europenny (project_set); do not edit by hand. One block per project, each value in JSON. `where` is compared as a path string only; europenny never reads it.\n",
        projects.iter().map(|p| (p.slug.as_str(), p)),
        &ORDER,
    )
}

/// Parse the registry strictly: the line and reason of the first line that
/// does not fit.
pub fn parse_projects(text: &str) -> Result<Vec<Project>, String> {
    Ok(parse_blocks::<Project>(text, &ORDER, "project")?
        .into_iter()
        .map(|(slug, mut p)| {
            p.slug = slug;
            p
        })
        .collect())
}

/// The candidates file's text.
pub fn render_candidates(cs: &[Candidate]) -> String {
    render_blocks(
        "# Project candidates\n\nGenerated by europenny: projects an unattended run held back instead of setting them up. An attended session sets one up (project_set, action create, naming its slug); the person may dismiss one. Nothing here is deleted.\n",
        cs.iter().map(|c| (c.slug.as_str(), c)),
        &CANDIDATE_ORDER,
    )
}

/// Parse the candidates file strictly.
pub fn parse_candidates(text: &str) -> Result<Vec<Candidate>, String> {
    Ok(
        parse_blocks::<Candidate>(text, &CANDIDATE_ORDER, "candidate")?
            .into_iter()
            .map(|(slug, mut c)| {
                c.slug = slug;
                c
            })
            .collect(),
    )
}

/// The projects of a data folder; a missing registry is empty, one that
/// does not parse an error.
pub fn read_projects(data: &Path) -> Result<Vec<Project>, SessionError> {
    match read_own_file(&path_of(data))? {
        None => Ok(Vec::new()),
        Some(t) => parse_projects(&t).map_err(|e| {
            SessionError::refused(format!(
                "{PROJECTS_FILE} does not have the shape europenny writes ({e}); undo the hand edit or move the file away"
            ))
        }),
    }
}

/// The candidates of a data folder; a missing file is empty.
pub fn read_candidates(data: &Path) -> Result<Vec<Candidate>, SessionError> {
    match read_own_file(&candidates_path(data))? {
        None => Ok(Vec::new()),
        Some(t) => parse_candidates(&t).map_err(|e| {
            SessionError::refused(format!(
                "{CANDIDATES_FILE} does not have the shape europenny writes ({e}); undo the hand edit or move the file away"
            ))
        }),
    }
}

/// What `project_set` is asked to do: set up a project, change one that
/// exists, or dismiss a candidate (the person only).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetAction {
    #[default]
    Create,
    Change,
    Dismiss,
}

impl SetAction {
    pub fn parse(s: &str) -> Option<SetAction> {
        match s.trim() {
            "create" => Some(SetAction::Create),
            "change" => Some(SetAction::Change),
            "dismiss" => Some(SetAction::Dismiss),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            SetAction::Create => "create",
            SetAction::Change => "change",
            SetAction::Dismiss => "dismiss",
        }
    }
}

/// What `project_set` does; `None` leaves a field as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectSet {
    /// Required: create, change or dismiss (a candidate).
    pub action: SetAction,
    pub slug: String,
    pub title: Option<String>,
    pub goal: Option<String>,
    pub state: Option<String>,
    /// Replaces the paths when given; an empty list clears them.
    #[serde(rename = "where")]
    pub where_: Option<Vec<String>>,
    /// With `parked` or `done`, or with `dismiss`: why, for example "not a
    /// project".
    #[serde(default)]
    pub reason: Option<String>,
    /// Existing projects a new one resembles and is still different from.
    /// Taken from an attended run only.
    #[serde(default)]
    pub distinct_from: Vec<String>,
    /// The session that sets it, when known.
    #[serde(default)]
    pub session: Option<String>,
    /// The person's words that prompted a new project, shown in the digest.
    #[serde(default)]
    pub quote: Option<String>,
}

/// A project a note declares, to note into it in the same call.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewProject {
    pub slug: String,
    pub title: String,
    pub goal: String,
    #[serde(default, rename = "where")]
    pub where_: Vec<String>,
    #[serde(default)]
    pub distinct_from: Vec<String>,
}

impl NewProject {
    /// The same as a `project_set` that creates it.
    pub fn as_set(&self, session: Option<&str>, quote: Option<&str>) -> ProjectSet {
        ProjectSet {
            action: SetAction::Create,
            slug: self.slug.clone(),
            title: Some(self.title.clone()),
            goal: Some(self.goal.clone()),
            state: None,
            where_: Some(self.where_.clone()),
            reason: None,
            distinct_from: self.distinct_from.clone(),
            session: session.map(str::to_string),
            quote: quote.map(str::to_string),
        }
    }
}

/// What `project_set` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectOutcome {
    /// `created`, `changed`, `unchanged`, `candidate` (held back, not set
    /// up) or `dismissed` (a candidate).
    pub what: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<Project>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidate: Option<Candidate>,
    /// The fields a change changed, with old and new.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<FieldChange>,
    /// Facts to pass on: a sibling with another number, a path inside
    /// another project's folder, a `distinct_from` not taken.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    pub warnings: Vec<String>,
}

/// The line a session passes on when it set up a project.
pub fn tell_line(p: &Project) -> String {
    format!(
        "Tell the person in one line: set up project {} ({}).",
        europenny_facts::one_line(&p.title),
        p.slug
    )
}

/// The line a session passes on when it changed a project.
pub fn tell_changed_line(p: &Project, changes: &[FieldChange]) -> String {
    format!(
        "Tell the person in one line: changed project {} ({}): {}.",
        europenny_facts::one_line(&p.title),
        p.slug,
        changes
            .iter()
            .map(FieldChange::line)
            .collect::<Vec<_>>()
            .join("; ")
    )
}

impl ProjectOutcome {
    pub fn render_text(&self) -> String {
        let mut s = String::new();
        match (self.what.as_str(), &self.project, &self.candidate) {
            ("candidate", _, Some(c)) => {
                let _ = writeln!(
                    s,
                    "held back: {} ({}) is recorded as a project candidate, not set up: {}. The person sees it in the digest; an attended session sets it up with project_set (action create, slug {}), or the person dismisses it",
                    europenny_facts::one_line(&c.title),
                    c.slug,
                    europenny_facts::one_line(&c.why),
                    c.slug
                );
            }
            ("dismissed", _, Some(c)) => {
                let _ = writeln!(
                    s,
                    "dismissed candidate {}{}; it stays in {CANDIDATES_FILE}",
                    c.slug,
                    c.reason
                        .as_deref()
                        .map(|r| format!(" ({})", europenny_facts::one_line(r)))
                        .unwrap_or_default()
                );
            }
            (what, Some(p), _) => {
                let _ = writeln!(
                    s,
                    "{} project {}",
                    if what == "unchanged" {
                        "nothing changed in"
                    } else {
                        what
                    },
                    p.slug
                );
                s.push_str(&project_line(p));
                s.push('\n');
                for c in &self.changes {
                    let _ = writeln!(s, "  {}", c.line());
                }
            }
            (what, None, _) => {
                let _ = writeln!(s, "{what}");
            }
        }
        for n in &self.notes {
            let _ = writeln!(s, "note: {}", europenny_facts::one_line(n));
        }
        for w in &self.warnings {
            let _ = writeln!(s, "warning: {}", europenny_facts::one_line(w));
        }
        match (self.what.as_str(), &self.project) {
            ("created", Some(p)) => {
                let _ = writeln!(s, "{}", tell_line(p));
            }
            ("changed", Some(p)) => {
                let _ = writeln!(s, "{}", tell_changed_line(p, &self.changes));
            }
            _ => {}
        }
        s
    }
}

fn text_problem(what: &str, t: &str, max: usize) -> Option<String> {
    if t.trim().is_empty() {
        Some(format!("{what} is empty"))
    } else if t.chars().count() > max {
        Some(format!("{what} is longer than {max} characters"))
    } else {
        None
    }
}

/// A name split for likeness: its lowercase letters (case, hyphens,
/// spaces, punctuation and digits dropped) and its numbers, in order.
fn likeness_parts(s: &str) -> (String, Vec<String>) {
    let mut letters = String::new();
    let mut numbers: Vec<String> = Vec::new();
    let mut in_number = false;
    for c in s.chars() {
        if c.is_ascii_digit() {
            if in_number {
                if let Some(n) = numbers.last_mut() {
                    n.push(c);
                }
            } else {
                numbers.push(c.to_string());
            }
            in_number = true;
        } else {
            in_number = false;
            if c.is_alphanumeric() {
                letters.extend(c.to_lowercase());
            }
        }
    }
    (letters, numbers)
}

/// Edits (insert, delete, replace one character) from `a` to `b`.
fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cur = row[j + 1];
            row[j + 1] = (prev + usize::from(ca != *cb)).min(row[j] + 1).min(cur + 1);
            prev = cur;
        }
    }
    row[b.len()]
}

/// How two names compare.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Likeness {
    /// The same undertaking by name: refused without `distinct_from`.
    Alike,
    /// The same words, both with numbers, and the numbers differ ("Steuer
    /// 2026", "Steuer 2027"): different undertakings, allowed, with a note.
    Sibling,
    Different,
}

/// Compare two names (slugs or titles). The rule: drop case, hyphens,
/// spaces and punctuation, and take the digits apart. When the letters are
/// equal: both carry numbers and the numbers differ, a sibling; otherwise
/// (only one carries a number, or the numbers are equal, or neither has
/// one) alike. When the letters differ: alike when they are a small edit
/// apart (one edit for up to 8 letters, two beyond). Names of digits only
/// are alike when equal. Synonyms and another language are not caught. A
/// pure decision on the strings.
pub fn likeness(a: &str, b: &str) -> Likeness {
    let (la, na) = likeness_parts(a);
    let (lb, nb) = likeness_parts(b);
    if la.is_empty() || lb.is_empty() {
        return if la == lb && !na.is_empty() && na == nb {
            Likeness::Alike
        } else {
            Likeness::Different
        };
    }
    if la == lb {
        return if !na.is_empty() && !nb.is_empty() && na != nb {
            Likeness::Sibling
        } else {
            Likeness::Alike
        };
    }
    let shorter = la.chars().count().min(lb.chars().count());
    let allowed = if shorter <= 8 { 1 } else { 2 };
    if edit_distance(&la, &lb) <= allowed {
        Likeness::Alike
    } else {
        Likeness::Different
    }
}

/// True when two names are [`Likeness::Alike`].
pub fn alike(a: &str, b: &str) -> bool {
    likeness(a, b) == Likeness::Alike
}

/// What a new project resembles: the projects that refuse it, each with
/// why, and the notes to pass on (siblings, nested paths).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Resemblance {
    pub blocking: Vec<(String, String)>,
    pub notes: Vec<String>,
}

/// The existing projects (any state) a new one resembles: a slug or title
/// alike ([`likeness`], slugs and titles also crossed) or a `where` path
/// equal to one of theirs refuses; a sibling by number or a path inside or
/// around one of theirs is a note. A match with a project the person closed
/// as "not a project" says so. A pure decision on strings; no path is
/// looked at.
pub fn resembling(
    slug: &str,
    title: &str,
    where_: &[String],
    existing: &[Project],
    data_dir: &str,
) -> Resemblance {
    let mut out = Resemblance::default();
    let mine: Vec<String> = where_.iter().map(|w| normalised(w, data_dir)).collect();
    for p in existing.iter().filter(|p| p.slug != slug) {
        let mut why = Vec::new();
        let pairs = [
            (slug, p.slug.as_str(), "the slug"),
            (slug, p.title.as_str(), "the slug"),
            (title, p.title.as_str(), "the title"),
            (title, p.slug.as_str(), "the title"),
        ];
        let mut sibling = false;
        for (a, b, what) in pairs {
            match likeness(a, b) {
                Likeness::Alike => {
                    let w = format!("{what} is alike");
                    if !why.contains(&w) {
                        why.push(w);
                    }
                }
                Likeness::Sibling => sibling = true,
                Likeness::Different => {}
            }
        }
        if sibling && why.is_empty() {
            out.notes.push(format!(
                "{} ({}) has the same name with another number: set up beside it as a different undertaking",
                p.slug,
                europenny_facts::one_line(&p.title)
            ));
        }
        for w in p.where_.iter().map(|w| normalised(w, data_dir)) {
            for (m, given) in mine.iter().zip(where_) {
                let given = europenny_facts::one_line(given);
                if depth_inside(m, &w) == Some(0) {
                    why.push(format!("the where path {given} is theirs too"));
                } else if depth_inside(m, &w).is_some() {
                    out.notes
                        .push(format!("{given} lies inside the folder of {}", p.slug));
                } else if depth_inside(&w, m).is_some() {
                    out.notes
                        .push(format!("{given} holds the folder of {}", p.slug));
                }
            }
        }
        if !why.is_empty() {
            if p.closed_as_not_a_project() {
                why.push(format!(
                    "the person closed it as {}",
                    europenny_facts::one_line(p.end_reason.as_deref().unwrap_or(NOT_A_PROJECT))
                ));
            }
            out.blocking.push((p.slug.clone(), why.join(", ")));
        }
    }
    out
}

/// The checks of a `project_set` that need no file. A pure decision.
fn set_problems(set: &ProjectSet, data_dir: &str) -> Vec<String> {
    let slug = set.slug.trim();
    let mut problems: Vec<String> = slug_problem(slug).into_iter().collect();
    for (what, t, max) in [
        ("title", &set.title, MAX_TITLE),
        ("goal", &set.goal, MAX_GOAL),
        ("reason", &set.reason, MAX_GOAL),
        ("quote", &set.quote, MAX_QUOTE),
    ] {
        if let Some(t) = t {
            problems.extend(text_problem(what, t, max));
        }
    }
    if let Some(s) = set.state.as_deref()
        && ProjectState::parse(s).is_none()
    {
        problems.push(format!(
            "state `{}` is not active, parked or done",
            europenny_facts::one_line(s)
        ));
    }
    match set.action {
        SetAction::Dismiss => {
            if set.title.is_some()
                || set.goal.is_some()
                || set.state.is_some()
                || set.where_.is_some()
                || !set.distinct_from.is_empty()
            {
                problems.push("action dismiss takes the candidate's slug and a reason only".into());
            }
        }
        SetAction::Change => {
            if !set.distinct_from.is_empty() {
                problems.push("distinct_from goes with action create".into());
            }
            if set.title.is_none()
                && set.goal.is_none()
                && set.state.is_none()
                && set.where_.is_none()
                && set.reason.is_none()
            {
                problems.push(
                    "action change names at least one of title, goal, state, reason, where".into(),
                );
            }
        }
        SetAction::Create => {}
    }
    if set.reason.is_some()
        && set.action != SetAction::Dismiss
        && !matches!(set.state.as_deref().map(str::trim), Some("parked" | "done"))
    {
        problems.push("a reason goes with state parked or done, or with action dismiss".into());
    }
    if let Some(w) = &set.where_ {
        if w.len() > MAX_WHERE {
            problems.push(format!("at most {MAX_WHERE} paths in where"));
        }
        problems.extend(
            w.iter()
                .filter_map(|p| where_problem(p, data_dir))
                .map(|e| format!("where: {e}")),
        );
    }
    if let Some(s) = &set.session {
        problems.extend(crate::names::session_id_problem(s).map(|e| format!("session: {e}")));
    }
    problems
}

/// The projects and candidates in memory, with what the person has seen.
#[derive(Debug, Clone)]
pub(crate) struct Registry {
    pub projects: Vec<Project>,
    pub candidates: Vec<Candidate>,
    /// Slugs of projects not yet in a digest the person marked read; `None`
    /// when no digest was ever marked read (nothing is seen).
    pub unseen: Option<Vec<String>>,
    pub data_dir: String,
    pub projects_changed: bool,
    pub candidates_changed: bool,
}

impl Registry {
    /// Read the registry and the candidates; what the person has seen comes
    /// from the run log and the digest marker.
    pub(crate) fn load(data: &Path) -> Result<Registry, SessionError> {
        Ok(Registry {
            projects: read_projects(data)?,
            candidates: read_candidates(data)?,
            unseen: europenny_intake::digest_unseen(data, "new"),
            data_dir: data.to_string_lossy().into_owned(),
            projects_changed: false,
            candidates_changed: false,
        })
    }

    pub(crate) fn is_unseen(&self, slug: &str) -> bool {
        self.unseen
            .as_ref()
            .is_none_or(|v| v.iter().any(|s| s == slug))
    }

    /// Projects set up by unattended runs the person has not seen yet.
    pub(crate) fn unseen_unattended(&self) -> usize {
        self.projects
            .iter()
            .filter(|p| p.created_by.as_deref() == Some("unattended") && self.is_unseen(&p.slug))
            .count()
    }

    /// Write what changed, under the held lock: the candidates first, so a
    /// failure in between leaves no project without its candidate's end.
    pub(crate) fn store(&self, lock: &JournalLock) -> Result<(), SessionError> {
        if self.candidates_changed {
            lock.replace_tool_file(
                &[],
                CANDIDATES_NAME,
                render_candidates(&self.candidates).as_bytes(),
            )?;
        }
        if self.projects_changed {
            lock.replace_tool_file(
                &[],
                PROJECTS_NAME,
                render_projects(&self.projects).as_bytes(),
            )?;
        }
        Ok(())
    }

    pub(crate) fn project(&self, slug: &str) -> Option<&Project> {
        self.projects.iter().find(|p| p.slug == slug)
    }

    pub(crate) fn candidate(&self, slug: &str) -> Option<&Candidate> {
        self.candidates.iter().find(|c| c.slug == slug)
    }
}

/// What one `project_set` did in memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Applied {
    Created {
        notes: Vec<String>,
    },
    /// A change; empty when every value was the same already.
    Changed {
        changes: Vec<FieldChange>,
    },
    /// Held back as a candidate: recorded now, or recorded before.
    Candidate {
        recorded: bool,
        notes: Vec<String>,
    },
    Dismissed,
}

fn closing_refused() -> String {
    "parking, finishing or reopening a project is the person's call: only an attended run (full profile) changes its state".to_string()
}

fn joined(w: &[String]) -> String {
    w.join(", ")
}

fn slugs_of(ps: &[Project]) -> String {
    if ps.is_empty() {
        "none".to_string()
    } else {
        ps.iter()
            .map(|p| p.slug.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Apply one `project_set` to the registry in memory: what it did, or every
/// reason it cannot. Creating: an attended run sets up anything that does
/// not resemble an existing project (or that `distinct_from` names); an
/// unattended run sets up what resembles nothing while fewer than
/// [`UNATTENDED_UNSEEN_MAX`] of its projects are unseen, and records a
/// candidate otherwise. Changing: see [`apply_change`]. Dismissing a
/// candidate: the person only.
pub(crate) fn apply_set(
    reg: &mut Registry,
    set: &ProjectSet,
    now: &str,
    by: By,
) -> Result<Applied, Vec<String>> {
    let problems = set_problems(set, &reg.data_dir);
    if !problems.is_empty() {
        return Err(problems);
    }
    let slug = set.slug.trim().to_string();
    match set.action {
        SetAction::Dismiss => dismiss(reg, set, &slug, now, by),
        SetAction::Change => apply_change(reg, set, &slug, now, by),
        SetAction::Create => apply_create(reg, set, &slug, now, by),
    }
}

fn one(t: &Option<String>) -> Option<String> {
    t.as_ref().map(|x| europenny_facts::one_line(x.trim()))
}

fn dismiss(
    reg: &mut Registry,
    set: &ProjectSet,
    slug: &str,
    now: &str,
    by: By,
) -> Result<Applied, Vec<String>> {
    if by == By::Unattended {
        return Err(vec![
            "dismissing a candidate is the person's call: only an attended run (full profile) does it".into(),
        ]);
    }
    let open = open_candidates(&reg.candidates);
    let Some(c) = reg
        .candidates
        .iter_mut()
        .find(|c| c.slug == slug && c.state == CandidateState::Open)
    else {
        return Err(vec![format!(
            "there is no open project candidate {slug}; open ones: {open}"
        )]);
    };
    c.state = CandidateState::Dismissed;
    c.ended = Some(now.to_string());
    c.reason = one(&set.reason);
    reg.candidates_changed = true;
    Ok(Applied::Dismissed)
}

fn apply_create(
    reg: &mut Registry,
    set: &ProjectSet,
    slug: &str,
    now: &str,
    by: By,
) -> Result<Applied, Vec<String>> {
    if let Some(p) = reg.project(slug) {
        return Err(vec![format!(
            "the project {slug} exists already: {}. To change it, send action change; to note into it, use the area projects/{slug}",
            project_line(p)
        )]);
    }
    let session = set.session.as_ref().map(|x| x.trim().to_string());
    // An open candidate of that slug: an attended run sets it up, its
    // fields filling what the call leaves out.
    let cand = reg
        .candidate(slug)
        .filter(|c| c.state == CandidateState::Open)
        .cloned();
    let title = one(&set.title).or_else(|| cand.as_ref().map(|c| c.title.clone()));
    let goal = one(&set.goal).or_else(|| cand.as_ref().map(|c| c.goal.clone()));
    let (Some(title), Some(goal)) = (title, goal) else {
        return Err(vec![format!(
            "a new project needs a title and a goal (there is no project {slug} yet)"
        )]);
    };
    let s = set
        .state
        .as_deref()
        .and_then(ProjectState::parse)
        .unwrap_or(ProjectState::Active);
    if s != ProjectState::Active && by == By::Unattended {
        return Err(vec![closing_refused()]);
    }
    let where_: Vec<String> = match &set.where_ {
        Some(w) => w.iter().map(|x| x.trim().to_string()).collect(),
        None => cand.as_ref().map(|c| c.where_.clone()).unwrap_or_default(),
    };
    let quote = one(&set.quote).or_else(|| cand.as_ref().and_then(|c| c.quote.clone()));
    let r = resembling(slug, &title, &where_, &reg.projects, &reg.data_dir);
    let mut notes = r.notes;
    if by == By::Unattended {
        if !set.distinct_from.is_empty() {
            notes.push(
                "distinct_from is not taken from an unattended run: whether two undertakings differ is the person's call".into(),
            );
        }
        let why = if !r.blocking.is_empty() {
            Some(format!(
                "it resembles {}",
                r.blocking
                    .iter()
                    .map(|(c, why)| format!("{c} ({why})"))
                    .collect::<Vec<_>>()
                    .join("; ")
            ))
        } else if reg.unseen_unattended() >= UNATTENDED_UNSEEN_MAX {
            Some(format!(
                "{UNATTENDED_UNSEEN_MAX} projects set up by unattended runs are not yet seen by the person"
            ))
        } else {
            None
        };
        if let Some(why) = why {
            let c = Candidate {
                slug: slug.to_string(),
                title,
                goal,
                where_,
                state: CandidateState::Open,
                why,
                by: by.as_str().to_string(),
                session,
                quote,
                recorded: now.to_string(),
                ended: None,
                reason: None,
            };
            return Ok(hold_back(reg, c, notes));
        }
    } else {
        let mut problems = Vec::new();
        for d in &set.distinct_from {
            if reg.project(d.trim()).is_none() {
                problems.push(format!(
                    "distinct_from names `{}`, which is not a project",
                    europenny_facts::one_line(d)
                ));
            }
        }
        let left: Vec<&(String, String)> = r
            .blocking
            .iter()
            .filter(|(c, _)| !set.distinct_from.iter().any(|d| d.trim() == c))
            .collect();
        if !left.is_empty() {
            problems.push(format!(
                "nothing was created: `{slug}` resembles {}. Note into the existing project (area projects/<slug>), or, when the person's words make it a different undertaking, send it again with distinct_from = [{}]",
                left.iter()
                    .map(|(c, why)| format!("{c} ({why})"))
                    .collect::<Vec<_>>()
                    .join("; "),
                left.iter()
                    .map(|(c, _)| format!("\"{c}\""))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if !problems.is_empty() {
            return Err(problems);
        }
    }
    let distinct_from = if by == By::Full {
        set.distinct_from
            .iter()
            .map(|d| DistinctFrom {
                slug: d.trim().to_string(),
                by: by.as_str().to_string(),
                session: session.clone(),
                at: now.to_string(),
            })
            .collect()
    } else {
        Vec::new()
    };
    reg.projects.push(Project {
        slug: slug.to_string(),
        title,
        goal,
        state: s,
        since: now.to_string(),
        ended: (s != ProjectState::Active).then(|| now.to_string()),
        where_,
        created_by: Some(by.as_str().to_string()),
        session,
        end_reason: None,
        distinct_from,
        history: Vec::new(),
    });
    reg.projects.sort_by(|a, b| a.slug.cmp(&b.slug));
    reg.projects_changed = true;
    if let Some(u) = reg.unseen.as_mut() {
        u.push(slug.to_string());
    }
    if let Some(c) = reg
        .candidates
        .iter_mut()
        .find(|c| c.slug == slug && c.state == CandidateState::Open)
    {
        c.state = CandidateState::Accepted;
        c.ended = Some(now.to_string());
        reg.candidates_changed = true;
    }
    if let Some(q) = quote {
        notes.push(format!("prompted by: \"{q}\""));
    }
    Ok(Applied::Created { notes })
}

/// Record a candidate; an open one of the same slug stays as it was, and a
/// dismissed or accepted one is not recorded again.
fn hold_back(reg: &mut Registry, c: Candidate, mut notes: Vec<String>) -> Applied {
    match reg.candidates.iter().find(|x| x.slug == c.slug) {
        Some(x) => {
            if x.state == CandidateState::Dismissed {
                notes.push(format!(
                    "the person dismissed the candidate {} before{}; it is not recorded again",
                    x.slug,
                    x.reason
                        .as_deref()
                        .map(|r| format!(" ({})", europenny_facts::one_line(r)))
                        .unwrap_or_default()
                ));
            }
            Applied::Candidate {
                recorded: false,
                notes,
            }
        }
        None => {
            reg.candidates.push(c);
            reg.candidates.sort_by(|a, b| a.slug.cmp(&b.slug));
            reg.candidates_changed = true;
            Applied::Candidate {
                recorded: true,
                notes,
            }
        }
    }
}

fn open_candidates(cs: &[Candidate]) -> String {
    let open: Vec<&str> = cs
        .iter()
        .filter(|c| c.state == CandidateState::Open)
        .map(|c| c.slug.as_str())
        .collect();
    if open.is_empty() {
        "none".into()
    } else {
        open.join(", ")
    }
}

/// A change of an existing project: an attended run may replace any field;
/// an unattended run may fill an empty one and replaces nothing, and never
/// parks, finishes or reopens. A `where` path equal to another project's
/// refuses. Every change goes into the project's history with old and new.
fn apply_change(
    reg: &mut Registry,
    set: &ProjectSet,
    slug: &str,
    now: &str,
    by: By,
) -> Result<Applied, Vec<String>> {
    let Some(p) = reg.project(slug).cloned() else {
        return Err(vec![format!(
            "there is no project {slug} to change; to set it up, send action create. Projects: {}",
            slugs_of(&reg.projects)
        )]);
    };
    let session = set.session.as_ref().map(|x| x.trim().to_string());
    let state = set.state.as_deref().and_then(ProjectState::parse);
    let mut problems = Vec::new();
    if by == By::Unattended && (state.is_some_and(|s| s != p.state) || set.reason.is_some()) {
        problems.push(closing_refused());
    }
    let replaced = |field: &str| {
        format!(
            "the {field} of {slug} has a value: an unattended run fills an empty field and replaces nothing; what the person stated wins, so replacing it is an attended session's"
        )
    };
    let mut fields: Vec<(&str, String, String)> = Vec::new();
    for (field, given, old) in [
        ("title", one(&set.title), p.title.clone()),
        ("goal", one(&set.goal), p.goal.clone()),
    ] {
        if let Some(new) = given
            && new != old
        {
            if by == By::Unattended && !old.trim().is_empty() {
                problems.push(replaced(field));
            } else {
                fields.push((field, old, new));
            }
        }
    }
    let new_where: Option<Vec<String>> = set
        .where_
        .as_ref()
        .map(|w| w.iter().map(|x| x.trim().to_string()).collect());
    if let Some(new) = &new_where
        && *new != p.where_
    {
        if by == By::Unattended && !p.where_.is_empty() {
            problems.push(replaced("where"));
        } else {
            let others: Vec<Project> = reg
                .projects
                .iter()
                .filter(|o| o.slug != slug)
                .cloned()
                .collect();
            for o in &others {
                for w in new {
                    let n = normalised(w, &reg.data_dir);
                    if o.where_.iter().any(|x| normalised(x, &reg.data_dir) == n) {
                        problems.push(format!(
                            "where: the path {} is the where of {} too",
                            europenny_facts::one_line(w),
                            o.slug
                        ));
                    }
                }
            }
            fields.push(("where", joined(&p.where_), joined(new)));
        }
    }
    if let Some(s) = state
        && s != p.state
    {
        fields.push(("state", p.state.as_str().into(), s.as_str().into()));
        if s == ProjectState::Active
            && let Some(r) = &p.end_reason
        {
            fields.push(("end_reason", r.clone(), String::new()));
        }
    }
    if let Some(r) = one(&set.reason)
        && p.end_reason.as_deref() != Some(r.as_str())
    {
        fields.push(("end_reason", p.end_reason.clone().unwrap_or_default(), r));
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    let changes: Vec<FieldChange> = fields
        .into_iter()
        .map(|(field, old, new)| FieldChange {
            at: now.to_string(),
            by: by.as_str().to_string(),
            session: session.clone(),
            field: field.to_string(),
            old,
            new,
        })
        .collect();
    if let Some(q) = reg.projects.iter_mut().find(|q| q.slug == slug) {
        for c in &changes {
            match c.field.as_str() {
                "title" => q.title = c.new.clone(),
                "goal" => q.goal = c.new.clone(),
                "where" => q.where_ = new_where.clone().unwrap_or_default(),
                "state" => {
                    let s = ProjectState::parse(&c.new).unwrap_or(q.state);
                    q.state = s;
                    q.ended = (s != ProjectState::Active).then(|| now.to_string());
                }
                "end_reason" => q.end_reason = (!c.new.is_empty()).then(|| c.new.clone()),
                _ => {}
            }
        }
        q.history.extend(changes.iter().cloned());
    }
    if !changes.is_empty() {
        reg.projects_changed = true;
    }
    Ok(Applied::Changed { changes })
}

fn who(by: &str) -> &'static str {
    if by == "unattended" {
        "an unattended run"
    } else {
        "an attended run"
    }
}

fn session_part(s: Option<&str>) -> String {
    s.map(|s| format!(", session {s}")).unwrap_or_default()
}

/// The run log line of a project that was set up, changed, or held back,
/// or of a dismissed candidate: the digest lists it with title, goal, who,
/// the session and the quote, or with each field's old and new value.
pub(crate) fn journal_applied(
    lock: &JournalLock,
    reg: &Registry,
    set: &ProjectSet,
    applied: &Applied,
    by: By,
) -> Option<String> {
    let slug = set.slug.trim();
    let quote = |q: Option<&str>| {
        q.map(|q| format!("; quote \"{}\"", europenny_facts::one_line(q)))
            .unwrap_or_default()
    };
    let (op, what, detail) = match applied {
        Applied::Created { .. } => {
            let p = reg.project(slug)?;
            let distinct = match p.distinct_from.first() {
                None => String::new(),
                Some(d) => format!(
                    "; distinct from {} (stated by {})",
                    p.distinct_from
                        .iter()
                        .map(|d| d.slug.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                    who(&d.by)
                ),
            };
            (
                "project_set",
                "created",
                format!(
                    "{} ({}): {} - set up by {}{}{}{distinct}",
                    europenny_facts::one_line(&p.title),
                    p.slug,
                    europenny_facts::one_line(&p.goal),
                    who(by.as_str()),
                    session_part(p.session.as_deref()),
                    quote(
                        set.quote
                            .as_deref()
                            .or(reg.candidate(slug).and_then(|c| c.quote.as_deref()))
                    )
                ),
            )
        }
        Applied::Changed { changes } => {
            let p = reg.project(slug)?;
            if changes.is_empty() {
                return None;
            }
            (
                "project_set",
                "changed",
                format!(
                    "{} ({}): {} - changed by {}{}",
                    europenny_facts::one_line(&p.title),
                    p.slug,
                    changes
                        .iter()
                        .map(FieldChange::line)
                        .collect::<Vec<_>>()
                        .join("; "),
                    who(by.as_str()),
                    session_part(set.session.as_deref().map(str::trim))
                ),
            )
        }
        Applied::Candidate { recorded, .. } => {
            let c = reg.candidate(slug)?;
            if !recorded {
                return None;
            }
            (
                "project_candidate",
                "recorded",
                format!(
                    "{} ({}): {} - held back from {}{}: {}{}",
                    europenny_facts::one_line(&c.title),
                    c.slug,
                    europenny_facts::one_line(&c.goal),
                    who(&c.by),
                    session_part(c.session.as_deref()),
                    europenny_facts::one_line(&c.why),
                    quote(c.quote.as_deref())
                ),
            )
        }
        Applied::Dismissed => {
            let c = reg.candidate(slug)?;
            (
                "project_candidate",
                "dismissed",
                format!(
                    "{} ({}) dismissed by the person{}",
                    europenny_facts::one_line(&c.title),
                    c.slug,
                    c.reason
                        .as_deref()
                        .map(|r| format!(": {}", europenny_facts::one_line(r)))
                        .unwrap_or_default()
                ),
            )
        }
    };
    lock.note(
        &JournalEntry::new(op, what)
            .id(slug.to_string())
            .detail(detail),
    )
}

/// The outcome of an applied `project_set`, from the registry in memory.
pub(crate) fn outcome_of(
    reg: &Registry,
    slug: &str,
    applied: Applied,
    warnings: Vec<String>,
) -> ProjectOutcome {
    let project = reg.project(slug).cloned();
    let candidate = reg.candidate(slug).cloned();
    let (what, project, candidate, changes, notes) = match applied {
        Applied::Created { notes } => ("created", project, None, Vec::new(), notes),
        Applied::Changed { changes } => (
            if changes.is_empty() {
                "unchanged"
            } else {
                "changed"
            },
            project,
            None,
            changes,
            Vec::new(),
        ),
        Applied::Candidate { notes, .. } => ("candidate", None, candidate, Vec::new(), notes),
        Applied::Dismissed => ("dismissed", None, candidate, Vec::new(), Vec::new()),
    };
    ProjectOutcome {
        what: what.into(),
        project,
        candidate,
        changes,
        notes,
        warnings,
    }
}

/// Create a project, change one, or dismiss a candidate (see
/// [`apply_set`]), under the lock, each file a new file renamed into place,
/// with a run log line. Nothing is ever deleted.
pub fn set_project(
    data: &Path,
    set: &ProjectSet,
    now: &str,
    by: By,
) -> Result<ProjectOutcome, SessionError> {
    if !data.is_dir() {
        return Err(SessionError::DataNotFound(europenny_intake::shown(data)));
    }
    let problems = set_problems(set, &data.to_string_lossy());
    if !problems.is_empty() {
        return Err(SessionError::Refused(problems));
    }
    let lock = JournalLock::acquire(data)?;
    let mut reg = Registry::load(data)?;
    let applied = apply_set(&mut reg, set, now, by).map_err(SessionError::Refused)?;
    reg.store(&lock)?;
    let warnings: Vec<String> = journal_applied(&lock, &reg, set, &applied, by)
        .into_iter()
        .collect();
    Ok(outcome_of(&reg, set.slug.trim(), applied, warnings))
}

fn project_line(p: &Project) -> String {
    let mut s = format!(
        "{} [{}] {}: {}",
        p.slug,
        p.state.as_str(),
        europenny_facts::one_line(&p.title),
        europenny_facts::one_line(&p.goal)
    );
    if let Some(e) = &p.ended {
        let _ = write!(s, " (since {}, ended {}", day(&p.since), day(e));
        if let Some(r) = &p.end_reason {
            let _ = write!(s, ": {}", europenny_facts::one_line(r));
        }
        s.push(')');
    } else {
        let _ = write!(s, " (since {})", day(&p.since));
    }
    if p.created_by.as_deref() == Some("unattended") {
        s.push_str(" [set up by an unattended run]");
    }
    if let Some(d) = p.distinct_from.first() {
        let _ = write!(
            s,
            " [distinct from {}, stated by {}]",
            p.distinct_from
                .iter()
                .map(|d| d.slug.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            who(&d.by)
        );
    }
    s
}

fn day(t: &str) -> &str {
    t.get(..10).unwrap_or(t)
}

/// The projects to list: active ones, and with `all` also parked and done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectList {
    pub projects: Vec<Project>,
    /// Parked and done ones not listed.
    pub hidden: usize,
    /// The listed ones nobody has seen in a digest yet: not in a digest the
    /// person marked read (a digest that cut its list leaves the rest new).
    pub new: Vec<String>,
    /// Candidates waiting for an attended session or the person; with
    /// `all` also the accepted and dismissed ones.
    pub candidates: Vec<Candidate>,
}

impl ProjectList {
    pub fn render_text(&self) -> String {
        let mut s = String::new();
        if self.projects.is_empty() {
            s.push_str("no active project; a session sets one up (project_set, or new_projects in session_note) when the person takes on something new\n");
        }
        for p in &self.projects {
            let new = if self.new.contains(&p.slug) {
                " [new: not yet in a digest the person read]"
            } else {
                ""
            };
            let _ = writeln!(s, "{}{new}", project_line(p));
        }
        if self.hidden > 0 {
            let _ = writeln!(s, "{} parked or done; all: true lists them", self.hidden);
        }
        if !self.candidates.is_empty() {
            let _ = writeln!(
                s,
                "candidates held back by unattended runs ({}): an attended session sets one up with project_set (action create, its slug); the person may dismiss one (action dismiss)",
                self.candidates.len()
            );
            for c in &self.candidates {
                let _ = writeln!(
                    s,
                    "  {} [{}] {}: {} ({}{}): {}{}",
                    c.slug,
                    c.state.as_str(),
                    europenny_facts::one_line(&c.title),
                    europenny_facts::one_line(&c.goal),
                    day(&c.recorded),
                    session_part(c.session.as_deref()),
                    europenny_facts::one_line(&c.why),
                    c.quote
                        .as_deref()
                        .map(|q| format!("; quote \"{}\"", europenny_facts::one_line(q)))
                        .unwrap_or_default()
                );
            }
        }
        s
    }
}

/// The active projects, and with `all` the parked and done ones too.
pub fn list_projects(data: &Path, all: bool) -> Result<ProjectList, SessionError> {
    let reg = Registry::load(data)?;
    let total = reg.projects.len();
    let new = reg
        .projects
        .iter()
        .filter(|p| (all || p.state == ProjectState::Active) && reg.is_unseen(&p.slug))
        .map(|p| p.slug.clone())
        .collect();
    let candidates = reg
        .candidates
        .iter()
        .filter(|c| all || c.state == CandidateState::Open)
        .cloned()
        .collect();
    let projects: Vec<Project> = reg
        .projects
        .into_iter()
        .filter(|p| all || p.state == ProjectState::Active)
        .collect();
    Ok(ProjectList {
        hidden: total - projects.len(),
        projects,
        new,
        candidates,
    })
}

/// The overview's line: the active projects by name; `None` when there are
/// none. Nothing else of a project is in the overview, but a registry that
/// does not parse is said in one line.
pub fn overview_line(data: &Path) -> Option<String> {
    let ps = match read_projects(data) {
        Ok(ps) => ps,
        Err(_) => {
            return Some(format!(
                "projects: {PROJECTS_FILE} does not parse; projects and project notes are refused until it is fixed (projects says why)"
            ));
        }
    };
    let active: Vec<&str> = ps
        .iter()
        .filter(|p| p.state == ProjectState::Active)
        .map(|p| p.slug.as_str())
        .collect();
    (!active.is_empty())
        .then(|| format!("projects: {} active: {}", active.len(), active.join(", ")))
}

/// One block of a project's session log, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LogBlock {
    pub ended: String,
    pub session: String,
    pub done: Vec<String>,
    pub open: Vec<String>,
}

/// How many log blocks the card shows.
pub const CARD_LOG_BLOCKS: usize = 3;

/// The card of one project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectCard {
    pub project: Project,
    pub current: Vec<Record>,
    pub proposed: Vec<Record>,
    /// The newest [`CARD_LOG_BLOCKS`] blocks of its session log.
    pub log: Vec<LogBlock>,
}

/// The card of `slug`: its fields, current decisions with quotes,
/// proposals, the newest log blocks and their open lines.
pub fn project_card(data: &Path, slug: &str) -> Result<ProjectCard, SessionError> {
    let slug = slug.trim().trim_start_matches(PROJECT_AREA_PREFIX);
    let ps = read_projects(data)?;
    let Some(project) = ps.iter().find(|p| p.slug == slug).cloned() else {
        return Err(SessionError::refused(unknown_project(slug, &ps)));
    };
    let area = project.area();
    let d = list_decisions(data, Some(&area), false)?;
    let (notes, _) = read_notes(data);
    let mut mine: Vec<_> = notes
        .iter()
        .filter(|n| n.log.iter().any(|l| l.area == area))
        .collect();
    mine.sort_by(|a, b| {
        (b.ended.as_str(), b.session.as_str(), b.after_position).cmp(&(
            a.ended.as_str(),
            a.session.as_str(),
            a.after_position,
        ))
    });
    let log = mine
        .into_iter()
        .take(CARD_LOG_BLOCKS)
        .map(|n| {
            let ls: Vec<_> = n.log.iter().filter(|l| l.area == area).collect();
            LogBlock {
                ended: n.ended.clone(),
                session: n.session.clone(),
                done: ls.iter().map(|l| l.done.clone()).collect(),
                open: ls.iter().filter_map(|l| l.open.clone()).collect(),
            }
        })
        .collect();
    Ok(ProjectCard {
        project,
        current: d.current,
        proposed: d.proposed,
        log,
    })
}

/// The refusal for a project that does not exist: the list, and that the
/// person creates one.
pub fn unknown_project(slug: &str, ps: &[Project]) -> String {
    format!(
        "there is no project `{}`; projects: {}. To open it, declare it in the note's new_projects (slug, title, goal, where) or create it with project_set (action create)",
        europenny_facts::one_line(slug)
            .chars()
            .take(80)
            .collect::<String>(),
        if ps.is_empty() {
            "none".to_string()
        } else {
            ps.iter()
                .map(|p| p.slug.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        }
    )
}

impl ProjectCard {
    pub fn render_text(&self) -> String {
        let p = &self.project;
        let mut s = format!(
            "project {}: {}\n",
            p.slug,
            europenny_facts::one_line(&p.title)
        );
        let _ = writeln!(s, "goal: {}", europenny_facts::one_line(&p.goal));
        let _ = writeln!(
            s,
            "state: {}, since {}{}",
            p.state.as_str(),
            day(&p.since),
            p.ended
                .as_deref()
                .map(|e| format!(", ended {}", day(e)))
                .unwrap_or_default()
        );
        if !p.where_.is_empty() {
            let _ = writeln!(
                s,
                "where: {}",
                europenny_facts::one_line(&p.where_.join(", "))
            );
        }
        for d in &p.distinct_from {
            let _ = writeln!(
                s,
                "distinct from {}: stated by {} on {}{}",
                d.slug,
                who(&d.by),
                day(&d.at),
                session_part(d.session.as_deref())
            );
        }
        if p.created_by.is_some() {
            let _ = writeln!(
                s,
                "set up by {}{}",
                who(p.created_by.as_deref().unwrap_or_default()),
                session_part(p.session.as_deref())
            );
        }
        for c in &p.history {
            let _ = writeln!(
                s,
                "changed {}: {} by {}{}",
                day(&c.at),
                c.line(),
                who(&c.by),
                session_part(c.session.as_deref())
            );
        }
        let _ = writeln!(s, "area for notes and decisions: {}", p.area());
        if self.current.is_empty() {
            s.push_str("decisions: none current\n");
        } else {
            let _ = writeln!(
                s,
                "decisions ({} current; the quote is what counts):",
                self.current.len()
            );
        }
        for r in &self.current {
            let _ = writeln!(
                s,
                "  {} {}: \"{}\" ({}, session {})",
                r.id,
                r.topic,
                europenny_facts::one_line(&r.quote),
                r.stated.as_deref().map_or("no time", day),
                r.session
            );
        }
        if !self.proposed.is_empty() {
            let _ = writeln!(
                s,
                "proposals waiting for the person ({}):",
                self.proposed.len()
            );
            for r in &self.proposed {
                let _ = writeln!(
                    s,
                    "  {} {}: \"{}\"",
                    r.id,
                    r.topic,
                    europenny_facts::one_line(&r.quote)
                );
            }
        }
        if self.log.is_empty() {
            s.push_str("log: no session has noted anything for this project\n");
        }
        for b in &self.log {
            let _ = writeln!(s, "log {} session {}:", day(&b.ended), b.session);
            for d in &b.done {
                let _ = writeln!(s, "  done: {}", europenny_facts::one_line(d));
            }
            for o in &b.open {
                let _ = writeln!(s, "  open: {}", europenny_facts::one_line(o));
            }
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_paths_and_log_names_are_decisions_on_strings() {
        for ok in ["car-purchase", "move-2027", "x"] {
            assert!(slug_problem(ok).is_none(), "{ok}");
        }
        for bad in [
            "", "Car", "a--b", "-a", "a-", "a/b", "..", "a_b", "a b", "\u{e4}",
        ] {
            assert!(slug_problem(bad).is_some(), "{bad:?}");
        }
        assert!(slug_problem(&"a".repeat(61)).is_some());
        assert_eq!(
            log_file_name("projects/car-purchase"),
            "projects__car-purchase.md"
        );
        assert_eq!(log_file_name("general"), "general.md");
        assert!(!log_file_name("projects/x").contains(['/', '\\']));
        let data = "/srv/data";
        for ok in [
            "projekte/auto",
            "C:/code/europenny",
            "/home/x/repo",
            "C:\\Users\\Anna\\Projekte\\umzug",
            "/srv/data/auto/next",
            "/srv/other",
            "//nas/share/projekte",
        ] {
            assert!(where_problem(ok, data).is_none(), "{ok}");
        }
        for (bad, why) in [
            ("", "empty"),
            ("  ", "empty"),
            ("a/../b", ".."),
            ("./a", ".."),
            ("a\nb", "control"),
            ("~/projekte", "~"),
            ("/", "root"),
            ("C:", "root"),
            ("C:\\", "root"),
            ("d:/", "root"),
            ("//nas", "network share"),
            ("\\\\nas\\share", "network share"),
            ("/home/anna", "home folder"),
            ("/home", "home folder"),
            ("/Users/anna/", "home folder"),
            ("/root", "home folder"),
            ("C:/Users/Anna", "home folder"),
            ("c:\\users", "home folder"),
            ("C:/Documents and Settings/anna", "home folder"),
            ("/srv/data", "data folder"),
            ("/srv/data/", "data folder"),
            ("/srv", "data folder"),
        ] {
            let e = where_problem(bad, data).unwrap_or_default();
            assert!(e.contains(why), "{bad:?}: {e}");
        }
        // Relative paths lie inside the data folder: never above it.
        assert!(where_problem("x", data).is_none());
        let p = |slug: &str, w: &[&str]| Project {
            slug: slug.into(),
            title: "T".into(),
            goal: "G".into(),
            state: ProjectState::Active,
            since: "2026-12-19T00:00:00Z".into(),
            ended: None,
            where_: w.iter().map(|x| x.to_string()).collect(),
            created_by: None,
            session: None,
            end_reason: None,
            distinct_from: Vec::new(),
            history: Vec::new(),
        };
        let ps = [
            p("repo", &["C:/code/europenny/"]),
            p("move", &["wohnen/umzug"]),
            p("none", &[]),
        ];
        let data = "C:/data";
        assert_eq!(
            cwd_projects(&ps, "C:\\code\\europenny\\crates", data),
            ["repo"]
        );
        assert_eq!(cwd_projects(&ps, "C:/code/europenny", data), ["repo"]);
        assert!(cwd_projects(&ps, "C:/code/europenny-old", data).is_empty());
        assert_eq!(
            cwd_projects(&ps, "C:/data/wohnen/umzug/fotos", data),
            ["move"]
        );
        assert!(cwd_projects(&ps, "C:/data/wohnen", data).is_empty());
        assert_eq!(normalised("a//b/", "/d"), "/d/a/b");
    }

    #[test]
    fn the_registry_round_trips_and_is_strict() {
        let p = Project {
            slug: "car-purchase".into(),
            title: "Next car".into(),
            goal: "Find the next car before the lease ends.".into(),
            state: ProjectState::Parked,
            since: "2026-12-01T00:00:00Z".into(),
            ended: Some("2026-12-19T00:00:00Z".into()),
            where_: vec!["auto/next".into(), "C:/code/x".into()],
            created_by: Some("unattended".into()),
            session: Some("s-1".into()),
            end_reason: Some("not a project".into()),
            distinct_from: vec![DistinctFrom {
                slug: "boat".into(),
                by: "full".into(),
                session: None,
                at: "2026-12-02T00:00:00Z".into(),
            }],
            history: vec![FieldChange {
                at: "2026-12-03T00:00:00Z".into(),
                by: "unattended".into(),
                session: Some("s-2".into()),
                field: "where".into(),
                old: String::new(),
                new: "auto/next".into(),
            }],
        };
        let text = render_projects(std::slice::from_ref(&p));
        assert!(
            text.contains("- where: [\"auto/next\",\"C:/code/x\"]"),
            "{text}"
        );
        assert_eq!(parse_projects(&text).unwrap(), [p]);
        for (bad, why) in [
            (
                text.replace("## car-purchase", "## Car"),
                "not a project slug",
            ),
            (text.replace("- goal:", "- aim:"), "unknown field"),
            (
                format!("{text}\n## car-purchase\n- title: \"x\"\n"),
                "not complete",
            ),
            (
                text.replace("- state: \"parked\"", "- state: \"sleeping\""),
                "not complete",
            ),
        ] {
            let e = parse_projects(&bad).unwrap_err();
            assert!(e.contains(why), "{why}: {e}");
        }
        assert_eq!(ProjectState::parse("done"), Some(ProjectState::Done));
        assert_eq!(ProjectState::Active.as_str(), "active");
    }

    #[test]
    fn names_compare_by_letters_then_numbers() {
        // The year rule, both ways.
        assert_eq!(likeness("Steuer 2026", "Steuer 2027"), Likeness::Sibling);
        assert_eq!(likeness("steuer-2026", "steuer-2027"), Likeness::Sibling);
        assert_eq!(likeness("hochzeit", "hochzeit-2027"), Likeness::Alike);
        assert_eq!(likeness("Steuer 2026", "steuer-2026"), Likeness::Alike);
        assert_eq!(likeness("q1-2027", "q2-2027"), Likeness::Sibling);
        // Letters a small edit apart stay alike, numbers or not.
        assert_eq!(
            likeness("Move to Stuttgart", "move-to-stutgart"),
            Likeness::Alike
        );
        assert_eq!(likeness("steuern 2027", "steuer 2026"), Likeness::Alike);
        assert_eq!(likeness("car", "boat"), Likeness::Different);
        assert_eq!(likeness("2026", "2026"), Likeness::Alike);
        assert_eq!(likeness("2026", "2027"), Likeness::Different);
        // Known misses: synonyms and another language.
        assert_eq!(likeness("Umzug", "Move"), Likeness::Different);
        assert_eq!(likeness("Hochzeit", "Wedding"), Likeness::Different);
        assert!(alike("hochzeit", "Hochzeit") && !alike("Steuer 2026", "Steuer 2027"));
        let p = |slug: &str, title: &str, w: &[&str]| Project {
            slug: slug.into(),
            title: title.into(),
            goal: "G".into(),
            state: ProjectState::Active,
            since: "2026-12-19T00:00:00Z".into(),
            ended: None,
            where_: w.iter().map(|x| x.to_string()).collect(),
            created_by: None,
            session: None,
            end_reason: None,
            distinct_from: Vec::new(),
            history: Vec::new(),
        };
        let ps = [
            p("steuer-2026", "Steuer 2026", &["steuer/2026"]),
            p("umzug", "Umzug", &["wohnen/umzug"]),
        ];
        let r = resembling("steuer-2027", "Steuer 2027", &[], &ps, "/d");
        assert!(r.blocking.is_empty(), "{r:?}");
        assert!(r.notes[0].contains("steuer-2026") && r.notes[0].contains("another number"));
        let r = resembling(
            "kartons",
            "Kartons",
            &["wohnen/umzug/kartons".into()],
            &ps,
            "/d",
        );
        assert!(r.blocking.is_empty(), "{r:?}");
        assert!(
            r.notes[0].contains("lies inside the folder of umzug"),
            "{r:?}"
        );
        let r = resembling("x", "X", &["/d/wohnen/umzug/".into()], &ps, "/d");
        assert!(r.blocking[0].1.contains("is theirs too"), "{r:?}");
        // The working-folder hint picks the deepest project.
        let nested = [
            p("umzug", "Umzug", &["wohnen/umzug"]),
            p("kartons", "Kartons", &["wohnen/umzug/kartons"]),
        ];
        assert_eq!(
            cwd_projects(&nested, "/d/wohnen/umzug/kartons/a", "/d"),
            ["kartons"]
        );
        assert_eq!(cwd_projects(&nested, "/d/wohnen/umzug/b", "/d"), ["umzug"]);
    }

    #[test]
    fn candidates_round_trip_and_the_small_parts() {
        let c = Candidate {
            slug: "shed".into(),
            title: "Garden shed".into(),
            goal: "Build it.".into(),
            where_: vec!["haus/garten".into()],
            state: CandidateState::Open,
            why: "5 projects set up by unattended runs are not yet seen".into(),
            by: "unattended".into(),
            session: Some("s-1".into()),
            quote: Some("Wir bauen ein Gartenhaus.".into()),
            recorded: "2026-12-19T00:00:00Z".into(),
            ended: None,
            reason: None,
        };
        let text = render_candidates(std::slice::from_ref(&c));
        assert!(text.contains("## shed\n- title: \"Garden shed\""), "{text}");
        assert_eq!(parse_candidates(&text).unwrap(), std::slice::from_ref(&c));
        assert!(parse_candidates("## x\n- nonsense\n").is_err());
        let tmp = tempfile::tempdir().unwrap();
        assert!(read_candidates(tmp.path()).unwrap().is_empty());
        std::fs::create_dir_all(tmp.path().join("_europenny")).unwrap();
        std::fs::write(tmp.path().join(CANDIDATES_FILE), &text).unwrap();
        assert_eq!(read_candidates(tmp.path()).unwrap()[0].slug, "shed");
        assert_eq!(CandidateState::Dismissed.as_str(), "dismissed");
        for a in [SetAction::Create, SetAction::Change, SetAction::Dismiss] {
            assert_eq!(SetAction::parse(a.as_str()), Some(a));
        }
        assert_eq!(SetAction::parse("delete"), None);
        let ch = FieldChange {
            at: "t".into(),
            by: "full".into(),
            session: None,
            field: "goal".into(),
            old: "A".into(),
            new: "B".into(),
        };
        assert_eq!(ch.line(), "goal \"A\" -> \"B\"");
        let p = Project {
            slug: "shed".into(),
            title: "Garden shed".into(),
            goal: "B".into(),
            state: ProjectState::Active,
            since: "t".into(),
            ended: None,
            where_: Vec::new(),
            created_by: None,
            session: None,
            end_reason: Some(NOT_A_PROJECT.into()),
            distinct_from: Vec::new(),
            history: vec![ch.clone()],
        };
        assert_eq!(
            tell_changed_line(&p, &[ch]),
            "Tell the person in one line: changed project Garden shed (shed): goal \"A\" -> \"B\"."
        );
        assert!(!p.closed_as_not_a_project(), "active");
        assert_eq!(
            crate::candidate_topic("shed", "build-year"),
            "shed-build-year"
        );
        let long = crate::candidate_topic(&"a".repeat(50), "the-topic-of-the-matter");
        assert!(
            long.len() <= crate::names::MAX_TOPIC_CHARS && !long.ends_with('-'),
            "{long}"
        );
    }
}
