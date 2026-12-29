//! Projects: what the person works on across sessions (a move, a job
//! change, a renovation, something they build), beside the standing
//! roles. Thin: a
//! registry `_europenny/projects.md`, and `projects/<slug>` as an area for
//! decisions and session logs. No tasks, no due dates, no reading of the
//! project's files: `where` is compared as a string, never opened.
//!
//! The registry is one block per project: a `## <slug>` heading, then one
//! `- key: value` line per field, each value a JSON value, in a fixed
//! order; parsed strictly, like `decisions.md`.
//!
//! A project is set up only with evidence the tool can check: decision
//! records showing the matter came up in two sessions (they stay where
//! they are; the project keeps their ids), or, in an attended run, the person's own words that it is
//! one. Without it nothing is set up, and what the note says stays in the
//! area it names.

use std::fmt::Write as _;
use std::path::Path;

use europenny_intake::{JournalEntry, JournalLock};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::error::SessionError;
use crate::note::taken_back_in;
use crate::note::{By, read_notes, read_records};
use crate::notefile::SessionNote;
use crate::proof::{ViewCache, records_for_view};
use crate::queue::read_own_file;
use crate::record::{Record, RecordState};
use crate::strand::{Now, Strand, now_view, strands_without};

/// The registry, relative to the data folder.
pub const PROJECTS_FILE: &str = "_europenny/projects.md";
pub(crate) const PROJECTS_NAME: &str = "projects.md";
/// The area of a project is this prefix and its slug.
pub const PROJECT_AREA_PREFIX: &str = "projects/";
/// The area for what belongs to no role and no project: the tool itself,
/// the person's way of working.
pub const GENERAL_AREA: &str = "general";
/// The most paths a project names.
pub const MAX_WHERE: usize = 10;
/// The most evidence ids a creation names.
pub const MAX_EVIDENCE: usize = 20;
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
    /// When it was registered here: not when the undertaking began.
    pub since: String,
    /// When it was last parked or done here; empty while active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<String>,
    /// When the undertaking began, as the person said (`YYYY-MM-DD` or
    /// `YYYY-MM`); set by an attended run only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub began: Option<String>,
    /// When the undertaking ended, as the person said; set by an attended
    /// run only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished: Option<String>,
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
    /// The ids of the decision records it was set up from; they stay in
    /// their areas.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<String>,
    /// The person's words that it is a project, when it was set up from them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
}

/// The typed message in which the person said it is a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Origin {
    pub session: String,
    pub position: usize,
    pub quote: String,
}

const ORDER: [&str; 15] = [
    "title",
    "goal",
    "state",
    "since",
    "ended",
    "began",
    "finished",
    "where",
    "created_by",
    "session",
    "end_reason",
    "distinct_from",
    "history",
    "evidence",
    "origin",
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

/// The projects of a data folder; a missing registry is empty, one that
/// does not parse an error.
pub fn read_projects(data: &Path) -> Result<Vec<Project>, SessionError> {
    match read_own_file(&path_of(data))? {
        None => Ok(Vec::new()),
        Some(t) => parse_projects(&t).map_err(|e| {
            SessionError::not_parsed(PROJECTS_FILE, &e, format!(
                "{PROJECTS_FILE} does not have the shape europenny writes ({e}); undo the hand edit or move the file away"
            ))
        }),
    }
}

/// What `project_set` is asked to do: set up a project, or change one that
/// exists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetAction {
    #[default]
    Create,
    Change,
}

impl SetAction {
    pub fn parse(s: &str) -> Option<SetAction> {
        match s.trim() {
            "create" => Some(SetAction::Create),
            "change" => Some(SetAction::Change),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            SetAction::Create => "create",
            SetAction::Change => "change",
        }
    }
}

/// What `project_set` does; `None` leaves a field as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectSet {
    /// Required: create or change.
    pub action: SetAction,
    pub slug: String,
    pub title: Option<String>,
    pub goal: Option<String>,
    pub state: Option<String>,
    /// Replaces the paths when given; an empty list clears them.
    #[serde(rename = "where")]
    pub where_: Option<Vec<String>>,
    /// With `parked` or `done`: why, for example "not a project".
    #[serde(default)]
    pub reason: Option<String>,
    /// Existing projects a new one resembles and is still different from.
    /// Taken from an attended run only.
    #[serde(default)]
    pub distinct_from: Vec<String>,
    /// The session that sets it, when known.
    #[serde(default)]
    pub session: Option<String>,
    /// Creating: ids of decision records of two sessions that the matter
    /// came up in. They stay where they are.
    #[serde(default)]
    pub evidence: Vec<String>,
    /// Creating, attended runs only: the person's words that it is a
    /// project, with the position of their typed message in `session`.
    #[serde(default)]
    pub quote: Option<String>,
    #[serde(default)]
    pub position: Option<usize>,
    /// When the undertaking began and ended, as the person said
    /// (`YYYY-MM-DD` or `YYYY-MM`; in a change an empty value clears).
    /// Attended runs only.
    #[serde(default)]
    pub began: Option<String>,
    #[serde(default)]
    pub finished: Option<String>,
    /// Set by the tool, never by the caller: what the tool checked.
    #[serde(skip)]
    pub checked: Checked,
}

/// Why `d` is not a date as the person may state it for a project: a day
/// `YYYY-MM-DD` that exists, or a month `YYYY-MM`. A pure decision on the
/// string.
pub fn stated_date_problem(d: &str) -> Option<String> {
    let t = d.trim();
    let month =
        t.len() == 7 && chrono::NaiveDate::parse_from_str(&format!("{t}-01"), "%Y-%m-%d").is_ok();
    let day = t.len() == 10 && chrono::NaiveDate::parse_from_str(t, "%Y-%m-%d").is_ok();
    (!(month || day)).then(|| {
        format!(
            "`{}` is not a date: give a day YYYY-MM-DD or a month YYYY-MM, as the person said it",
            europenny_facts::one_line(t)
                .chars()
                .take(40)
                .collect::<String>()
        )
    })
}

/// True when the stated end lies before the stated beginning, compared at
/// the precision both have (a month holds its days). A pure decision.
fn ends_before_it_began(began: &str, finished: &str) -> bool {
    let n = began.len().min(finished.len());
    finished.get(..n) < began.get(..n)
}

/// The dates of a project in words: the stated beginning, else the
/// registration date labelled as such; the stated end, else when it was
/// parked or marked done here.
pub fn project_dates(p: &Project) -> String {
    let mut parts = vec![match &p.began {
        Some(b) => format!("began {b}"),
        None => format!("registered {}", day(&p.since)),
    }];
    match (&p.finished, &p.ended) {
        (Some(f), _) => parts.push(format!("ended {f}")),
        (None, Some(e)) => parts.push(format!("set to {} {}", p.state.as_str(), day(e))),
        (None, None) => {}
    }
    parts.join(", ")
}

/// What the tool checked of a creation's evidence before it is applied: a
/// pure result of [`evidence_problem`] and of the quote rules.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Checked {
    /// Why the evidence ids do not hold; `None` when they do or none came.
    pub evidence: Option<String>,
    /// The quote: `Some(Ok(()))` when it holds as the person's typed
    /// words, `Some(Err(why))` when not, `None` when none came.
    pub quote: Option<Result<(), String>>,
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
    /// Ids of decision records of another session that the
    /// matter came up in.
    #[serde(default)]
    pub evidence: Vec<String>,
    /// The person's words that it is a project (full profile), with the
    /// position of the typed message.
    #[serde(default)]
    pub quote: Option<String>,
    #[serde(default)]
    pub position: Option<usize>,
    /// The role's area what the note says about it goes to when it is not
    /// set up; `general` when it names none.
    #[serde(default)]
    pub area: Option<String>,
}

impl NewProject {
    /// The same as a `project_set` that creates it.
    pub fn as_set(&self, session: Option<&str>) -> ProjectSet {
        ProjectSet {
            action: SetAction::Create,
            slug: self.slug.clone(),
            title: Some(self.title.clone()),
            goal: Some(self.goal.clone()),
            where_: Some(self.where_.clone()),
            distinct_from: self.distinct_from.clone(),
            session: session.map(str::to_string),
            evidence: self.evidence.clone(),
            quote: self.quote.clone(),
            position: self.position,
            ..ProjectSet::default()
        }
    }
}

/// What `project_set` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectOutcome {
    /// `created`, `changed`, `unchanged` or `not_created` (no evidence).
    pub what: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<Project>,
    /// Why nothing was set up (`not_created`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// The fields a change changed, with old and new.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<FieldChange>,
    /// Facts to pass on: a sibling with another number, a path inside
    /// another project's folder, a `distinct_from` not taken, the records
    /// it was set up from.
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

/// The one line of a would-be project that was not set up: where what was
/// noted went, and when it becomes a project.
pub fn not_created_line(slug: &str, area: Option<&str>, why: &str) -> String {
    format!(
        "{slug} is not set up ({}): {}; it becomes a project when it comes up in another session",
        europenny_facts::one_line(why),
        match area {
            Some(a) => format!("noted in {a}"),
            None => "nothing was noted".to_string(),
        }
    )
}

impl ProjectOutcome {
    pub fn render_text(&self) -> String {
        let mut s = String::new();
        match (self.what.as_str(), &self.project) {
            ("not_created", _) => {
                let _ = writeln!(s, "{}", self.why.as_deref().unwrap_or("not set up"));
            }
            (what, Some(p)) => {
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
            (what, None) => {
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
        SetAction::Change => {
            if !set.evidence.is_empty() || set.quote.is_some() || set.position.is_some() {
                problems.push("evidence, quote and position go with action create".into());
            }
            if !set.distinct_from.is_empty() {
                problems.push("distinct_from goes with action create".into());
            }
            if set.title.is_none()
                && set.goal.is_none()
                && set.state.is_none()
                && set.where_.is_none()
                && set.reason.is_none()
                && set.began.is_none()
                && set.finished.is_none()
            {
                problems.push(
                    "action change names at least one of title, goal, state, reason, where, began, finished".into(),
                );
            }
        }
        SetAction::Create => {
            if set.evidence.len() > MAX_EVIDENCE {
                problems.push(format!("at most {MAX_EVIDENCE} evidence ids"));
            }
            if set.quote.is_some() != set.position.is_some() {
                problems.push(
                    "quote and position go together: the person's words and the position of their typed message".into(),
                );
            }
        }
    }
    for (what, d) in [("began", &set.began), ("finished", &set.finished)] {
        let Some(d) = d else { continue };
        if d.trim().is_empty() {
            if set.action == SetAction::Create {
                problems.push(format!(
                    "{what} is empty: leave it out when the person named no date"
                ));
            }
        } else if let Some(e) = stated_date_problem(d) {
            problems.push(format!("{what}: {e}"));
        }
    }
    if let (Some(b), Some(f)) = (&set.began, &set.finished)
        && stated_date_problem(b).is_none()
        && stated_date_problem(f).is_none()
        && ends_before_it_began(b.trim(), f.trim())
    {
        problems.push(format!(
            "finished {} lies before began {}",
            f.trim(),
            b.trim()
        ));
    }
    if set.reason.is_some()
        && !matches!(set.state.as_deref().map(str::trim), Some("parked" | "done"))
    {
        problems.push("a reason goes with state parked or done".into());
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

/// The projects in memory, with what the person has seen.
#[derive(Debug, Clone)]
pub(crate) struct Registry {
    pub projects: Vec<Project>,
    /// Slugs of projects not yet in a digest the person marked read; `None`
    /// when no digest was ever marked read (nothing is seen).
    pub unseen: Option<Vec<String>>,
    pub data_dir: String,
    pub projects_changed: bool,
}

impl Registry {
    /// Read the registry; what the person has seen comes from the run log
    /// and the digest marker.
    pub(crate) fn load(data: &Path) -> Result<Registry, SessionError> {
        Ok(Registry {
            projects: read_projects(data)?,
            unseen: europenny_intake::digest_unseen(data, "new"),
            data_dir: data.to_string_lossy().into_owned(),
            projects_changed: false,
        })
    }

    pub(crate) fn is_unseen(&self, slug: &str) -> bool {
        self.unseen
            .as_ref()
            .is_none_or(|v| v.iter().any(|s| s == slug))
    }

    /// Write what changed, under the held lock.
    pub(crate) fn store(&self, lock: &JournalLock) -> Result<(), SessionError> {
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
    /// The same creation again, from the same evidence: done already.
    Already,
    /// Nothing was set up: no evidence the tool could check, or (an
    /// unattended run) it resembles an existing project. Not an error.
    NotCreated {
        why: String,
    },
}

fn closing_refused() -> String {
    "parking, finishing or reopening a project is the person's call: only an attended run (full profile) changes its state".to_string()
}

/// Why a stated end is refused on a project that stays active: its card
/// would read "active ... ended". A pure decision on the date.
fn finished_while_active(f: &str) -> String {
    format!(
        "finished {f} goes with a project that has ended: send state done or parked in the same call (or leave finished out; an empty finished clears it)"
    )
}

fn dates_refused() -> String {
    "when an undertaking began and ended is the person's word: only an attended run (full profile) sets began and finished".to_string()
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
/// reason it cannot. Creating: see [`apply_create`]. Changing: see
/// [`apply_change`].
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
        SetAction::Change => apply_change(reg, set, &slug, now, by),
        SetAction::Create => apply_create(reg, set, &slug, now, by),
    }
}

fn one(t: &Option<String>) -> Option<String> {
    t.as_ref().map(|x| europenny_facts::one_line(x.trim()))
}

/// Why the decision records `ids` do not show that a matter came up in two
/// sessions, or `None` when they do. Only the session the tool stamped on
/// each record counts, never one the caller names; a forked transcript
/// (`also_in`) is the same session as the one it was forked from. Each
/// record must be current or proposed (that a matter came up is what counts,
/// not that it was decided) and lie in a role's area or `general`, not in a
/// project. A note (`own`, the note's stamped session)
/// needs one record of another session, its own records being the second
/// sighting; a direct call (`None`) needs records of two sessions. A pure
/// decision.
pub fn evidence_problem(ids: &[String], own: Option<&str>, records: &[Record]) -> Option<String> {
    use crate::record::RecordState;
    let mut why = Vec::new();
    // The cited records' sessions, those joined by a fork merged.
    let mut groups: Vec<std::collections::BTreeSet<String>> = Vec::new();
    for id in ids {
        let id = id.trim();
        let shown = europenny_facts::one_line(id)
            .chars()
            .take(40)
            .collect::<String>();
        let Some(r) = records.iter().find(|r| r.id == id) else {
            why.push(format!("{shown} is no decision record"));
            continue;
        };
        if r.session.trim().is_empty() {
            why.push(format!("{id} has no session stamped by the tool"));
        } else if let Some(p) = r.area.strip_prefix(PROJECT_AREA_PREFIX) {
            why.push(format!("{id} belongs to the project {p} already"));
        } else if !matches!(r.state, RecordState::Current | RecordState::Proposed) {
            why.push(format!("{id} is {}", r.state.as_str()));
        } else {
            let mut set: std::collections::BTreeSet<String> = std::iter::once(r.session.clone())
                .chain(r.also_in.iter().cloned())
                .collect();
            groups.retain(|g| {
                let joined = !g.is_disjoint(&set);
                if joined {
                    set.extend(g.iter().cloned());
                }
                !joined
            });
            groups.push(set);
        }
    }
    if !why.is_empty() {
        return Some(format!(
            "{}: evidence is a current or proposed decision record of a role's area or general",
            why.join("; ")
        ));
    }
    let enough = match own {
        Some(s) => groups.iter().any(|g| !g.contains(s)),
        None => groups.len() >= 2,
    };
    (!enough).then(|| match own {
        Some(_) => "the records cited are of this same session: a project needs the matter in another session too".to_string(),
        None => "the records cited are of one session only: a project needs the matter in two sessions".to_string(),
    })
}

/// Creating a project. It is set up only with evidence the tool checked
/// ([`Checked`], [`evidence_problem`]): ids of decision records of two
/// sessions (any profile that may create), or the person's own words that it is one
/// (attended runs only). Without it, or when an unattended run's project
/// resembles an existing one, nothing is set up and the answer says why:
/// not an error. An attended run's project that resembles an existing one
/// is refused unless `distinct_from` names it.
fn apply_create(
    reg: &mut Registry,
    set: &ProjectSet,
    slug: &str,
    now: &str,
    by: By,
) -> Result<Applied, Vec<String>> {
    // Sent again (an interrupted call, a note sent again): the same slug
    // from the same evidence is done already.
    if let Some(p) = reg.project(slug) {
        let sorted = |v: &[String]| {
            let mut v: Vec<String> = v.iter().map(|x| x.trim().to_string()).collect();
            v.sort();
            v
        };
        let same_ids = !set.evidence.is_empty() && sorted(&set.evidence) == sorted(&p.evidence);
        let same_words = p.origin.as_ref().is_some_and(|o| {
            Some(o.position) == set.position && one(&set.quote).as_deref() == Some(o.quote.as_str())
        });
        if same_ids || same_words {
            return Ok(Applied::Already);
        }
    }
    if let Some(p) = reg.project(slug) {
        return Err(vec![format!(
            "the project {slug} exists already: {}. To change it, send action change; to note into it, use the area projects/{slug}",
            project_line(p)
        )]);
    }
    let session = set.session.as_ref().map(|x| x.trim().to_string());
    let (Some(title), Some(goal)) = (one(&set.title), one(&set.goal)) else {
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
    if by == By::Unattended && (set.began.is_some() || set.finished.is_some()) {
        return Err(vec![dates_refused()]);
    }
    if let Some(f) = set.finished.as_deref().map(str::trim)
        && !f.is_empty()
        && s == ProjectState::Active
    {
        return Err(vec![finished_while_active(f)]);
    }
    let where_: Vec<String> = set
        .where_
        .as_ref()
        .map(|w| w.iter().map(|x| x.trim().to_string()).collect())
        .unwrap_or_default();
    let r = resembling(slug, &title, &where_, &reg.projects, &reg.data_dir);
    let mut notes = r.notes;
    let note_into = |left: &[&(String, String)]| {
        left.iter()
            .map(|(c, _)| format!("projects/{c}"))
            .collect::<Vec<_>>()
            .join(" or ")
    };
    let resembles = |left: &[&(String, String)]| {
        left.iter()
            .map(|(c, why)| format!("{c} ({why})"))
            .collect::<Vec<_>>()
            .join("; ")
    };
    if by == By::Unattended {
        if !set.distinct_from.is_empty() {
            notes.push(
                "distinct_from is not taken from an unattended run: whether two undertakings differ is the person's call".into(),
            );
        }
        let left: Vec<&(String, String)> = r.blocking.iter().collect();
        if !left.is_empty() {
            return Ok(Applied::NotCreated {
                why: format!(
                    "it resembles {}: note into {}",
                    resembles(&left),
                    note_into(&left)
                ),
            });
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
                "nothing was created: `{slug}` resembles {}. Note into {}; or, when the person's words make it a different undertaking, send it again with distinct_from = [{}]",
                resembles(&left),
                note_into(&left),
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
    // The evidence: ids of decision records of two sessions, or the
    // person's words in an attended run.
    let by_ids = !set.evidence.is_empty() && set.checked.evidence.is_none();
    let quote_ok = set.checked.quote == Some(Ok(()));
    let by_quote = quote_ok && by == By::Full;
    if set.quote.is_some() && by == By::Unattended {
        notes.push(
            "a quote counts as evidence only in an attended run (full profile); an unattended run needs records of another session".into(),
        );
    }
    if !by_ids && !by_quote {
        let mut why = Vec::new();
        if let Some(e) = &set.checked.evidence {
            why.push(e.clone());
        }
        if let Some(Err(e)) = &set.checked.quote {
            why.push(format!("the quote does not hold: {e}"));
        }
        if set.quote.is_some() && by == By::Unattended {
            why.push("a quote counts only in an attended run".to_string());
        }
        if why.is_empty() {
            why.push(
                "no evidence: it came up in this session only, and the person did not say it is a project".to_string(),
            );
        }
        return Ok(Applied::NotCreated {
            why: why.join("; "),
        });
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
    let origin = match (by_quote, &set.quote, set.position, &session) {
        (true, Some(q), Some(position), Some(s)) => Some(Origin {
            session: s.clone(),
            position,
            quote: europenny_facts::one_line(q.trim()),
        }),
        _ => None,
    };
    let evidence: Vec<String> = if by_ids {
        set.evidence.iter().map(|e| e.trim().to_string()).collect()
    } else {
        Vec::new()
    };
    if !evidence.is_empty() {
        notes.push(format!(
            "set up from {}, which came up before; they stay where they are",
            evidence.join(", ")
        ));
    }
    reg.projects.push(Project {
        slug: slug.to_string(),
        title,
        goal,
        state: s,
        since: now.to_string(),
        ended: (s != ProjectState::Active).then(|| now.to_string()),
        began: set.began.as_ref().map(|d| d.trim().to_string()),
        finished: set.finished.as_ref().map(|d| d.trim().to_string()),
        where_,
        created_by: Some(by.as_str().to_string()),
        session,
        end_reason: None,
        distinct_from,
        history: Vec::new(),
        evidence,
        origin,
    });
    reg.projects.sort_by(|a, b| a.slug.cmp(&b.slug));
    reg.projects_changed = true;
    if let Some(u) = reg.unseen.as_mut() {
        u.push(slug.to_string());
    }
    Ok(Applied::Created { notes })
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
    // The stated dates: the person's word, an attended run's only. An
    // empty value clears one.
    if by == By::Unattended && (set.began.is_some() || set.finished.is_some()) {
        problems.push(dates_refused());
    }
    let mut dates = (p.began.clone(), p.finished.clone());
    for (field, given, old) in [
        ("began", &set.began, &p.began),
        ("finished", &set.finished, &p.finished),
    ] {
        let Some(new) = given.as_ref().map(|d| d.trim().to_string()) else {
            continue;
        };
        if new != old.clone().unwrap_or_default() {
            fields.push((field, old.clone().unwrap_or_default(), new.clone()));
            let v = (!new.is_empty()).then_some(new);
            if field == "began" {
                dates.0 = v;
            } else {
                dates.1 = v;
            }
        }
    }
    if let (Some(b), Some(f)) = &dates
        && ends_before_it_began(b, f)
    {
        problems.push(format!("finished {f} would lie before began {b}"));
    }
    if let Some(f) = &dates.1
        && state.unwrap_or(p.state) == ProjectState::Active
        && (set.finished.is_some() || state.is_some())
    {
        problems.push(finished_while_active(f));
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
                "began" => q.began = (!c.new.is_empty()).then(|| c.new.clone()),
                "finished" => q.finished = (!c.new.is_empty()).then(|| c.new.clone()),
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

/// The run log line of a project that was set up or changed: the digest
/// lists it under new or changed projects, with the line the session tells
/// the person, the goal, who, the session and the evidence; or with each
/// field's old and new value.
pub(crate) fn journal_applied(
    lock: &JournalLock,
    reg: &Registry,
    set: &ProjectSet,
    applied: &Applied,
    by: By,
) -> Option<String> {
    let slug = set.slug.trim();
    let (what, detail) = match applied {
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
                "created",
                format!(
                    "set up project {} ({}): {} - by {}{}{}{distinct}",
                    europenny_facts::one_line(&p.title),
                    p.slug,
                    europenny_facts::one_line(&p.goal),
                    who(by.as_str()),
                    session_part(p.session.as_deref()),
                    basis(p)
                ),
            )
        }
        Applied::Changed { changes } => {
            let p = reg.project(slug)?;
            if changes.is_empty() {
                return None;
            }
            (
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
        Applied::NotCreated { .. } | Applied::Already => return None,
    };
    lock.note(
        &JournalEntry::new("project_set", what)
            .id(slug.to_string())
            .detail(detail),
    )
}

/// What a project was set up from: `; from d-..., d-...` or `; the person
/// said "..."`; empty for a project of the earlier form.
fn basis(p: &Project) -> String {
    match (&p.origin, p.evidence.is_empty()) {
        (Some(o), _) => format!(
            "; the person said \"{}\" (message {} of session {})",
            europenny_facts::one_line(&o.quote),
            o.position,
            o.session
        ),
        (None, false) => format!("; from {} of earlier sessions", p.evidence.join(", ")),
        (None, true) => String::new(),
    }
}

/// The outcome of an applied `project_set`, from the registry in memory.
pub(crate) fn outcome_of(
    reg: &Registry,
    slug: &str,
    applied: Applied,
    warnings: Vec<String>,
) -> ProjectOutcome {
    let project = reg.project(slug).cloned();
    let (what, project, why, changes, notes) = match applied {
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
        Applied::Already => (
            "unchanged",
            project,
            None,
            Vec::new(),
            vec!["set up already from the same evidence: nothing to do".to_string()],
        ),
        Applied::NotCreated { why } => (
            "not_created",
            None,
            Some(not_created_line(slug, None, &why)),
            Vec::new(),
            Vec::new(),
        ),
    };
    ProjectOutcome {
        what: what.into(),
        project,
        why,
        changes,
        notes,
        warnings,
    }
}

/// Create or change a project (see [`apply_set`]), under the lock, each
/// file a new file renamed into place, with a run log line. The records a
/// project is set up from stay where they are. Nothing is ever deleted.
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
    let mut set = set.clone();
    if set.action == SetAction::Create {
        // A direct call names records of two sessions: the session it
        // names counts for nothing here.
        if !set.evidence.is_empty() {
            let records = crate::note::read_records(data)?;
            set.checked.evidence = evidence_problem(&set.evidence, None, &records);
        }
        if let (Some(q), Some(pos)) = (&set.quote, set.position) {
            set.checked.quote = Some(crate::note::check_statement(
                data,
                set.session.as_deref().map(str::trim),
                pos,
                q,
                (now, by),
            ));
        }
    }
    let applied = apply_set(&mut reg, &set, now, by).map_err(SessionError::Refused)?;
    reg.store(&lock)?;
    let mut warnings: Vec<String> = journal_applied(&lock, &reg, &set, &applied, by)
        .into_iter()
        .collect();
    // A project that is not active falls silent, so what is still open in it
    // is said now, for a parked one what someone waits for or a day binds;
    // it stays as it is.
    let slug = set.slug.trim();
    let became = |state: ProjectState| {
        matches!(&applied, Applied::Changed { changes }
            if changes.iter().any(|c| c.field == "state" && c.new == state.as_str()))
    };
    let (finished, parked) = (became(ProjectState::Done), became(ProjectState::Parked));
    let mut live = Vec::new();
    if finished || parked {
        match read_notes(data) {
            Ok((notes, _)) => live.extend(
                strands_without(&notes, &taken_back_in(data, &notes))
                    .iter()
                    .filter(|s| s.project == slug && s.is_live())
                    .filter(|s| finished || s.to.is_some() || s.due_is.is_firm())
                    .map(|s| {
                        format!(
                            "still open in {slug}, which is silent from now on: {}",
                            s.line()
                        )
                    }),
            ),
            Err(e) => warnings.push(format!("its strands could not be read: {e}")),
        }
    }
    let mut out = outcome_of(&reg, slug, applied, warnings);
    out.notes.extend(live);
    Ok(out)
}

fn project_line(p: &Project) -> String {
    let mut s = format!(
        "{} [{}] {}: {}",
        p.slug,
        p.state.as_str(),
        europenny_facts::one_line(&p.title),
        europenny_facts::one_line(&p.goal)
    );
    let _ = write!(s, " ({}", project_dates(p));
    if let (Some(_), Some(r)) = (&p.ended, &p.end_reason) {
        let _ = write!(s, ": {}", europenny_facts::one_line(r));
    }
    s.push(')');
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
}

impl ProjectList {
    pub fn render_text(&self) -> String {
        let mut s = String::new();
        if self.projects.is_empty() {
            s.push_str("no active project; a session sets one up (project_set, or new_projects in session_note) when a matter comes back in another session or the person says it is one\n");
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
    let projects: Vec<Project> = reg
        .projects
        .into_iter()
        .filter(|p| all || p.state == ProjectState::Active)
        .collect();
    Ok(ProjectList {
        hidden: total - projects.len(),
        projects,
        new,
    })
}

/// What `projects` answers: [`list_projects`], and before it what matters
/// now over all active projects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectsView {
    /// `None` when no active project has a live strand.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub now: Option<Now>,
    /// What is missing in `now` because it could not be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub now_missing: Option<String>,
    #[serde(flatten)]
    pub list: ProjectList,
}

impl ProjectsView {
    pub fn render_text(&self) -> String {
        let mut s = self.now.as_ref().map_or(String::new(), Now::render_text);
        if let Some(m) = &self.now_missing {
            let _ = writeln!(s, "warning: {}", europenny_facts::one_line(m));
        }
        if !s.is_empty() {
            s.push_str("projects:\n");
        }
        s + &self.list.render_text()
    }
}

/// The projects with what matters now in them on `today`.
pub fn projects_view(
    data: &Path,
    all: bool,
    today: chrono::NaiveDate,
) -> Result<ProjectsView, SessionError> {
    let list = list_projects(data, all)?;
    let active: Vec<&str> = list
        .projects
        .iter()
        .filter(|p| p.state == ProjectState::Active)
        .map(|p| p.slug.as_str())
        .collect();
    let (now, now_missing) = match read_notes(data) {
        Ok((notes, bad)) => (
            now_view(
                &strands_without(&notes, &taken_back_in(data, &notes)),
                &active,
                today,
            )
            .map(|now| Now {
                without_strand: active
                    .iter()
                    .map(|p| format!("{PROJECT_AREA_PREFIX}{p}"))
                    .map(|a| loose_open(&newest_first(&notes, &a), &a).0.len())
                    .sum(),
                ..now
            }),
            (bad > 0).then(|| {
                format!("{bad} session notes could not be read; strands they hold are missing here")
            }),
        ),
        Err(e) => (None, Some(format!("what is open now is not known: {e}"))),
    };
    Ok(ProjectsView {
        now,
        now_missing,
        list,
    })
}

/// The overview's line: the active projects by name; `None` when there are
/// none. Nothing else of a project is in the overview, but a registry that
/// does not parse is said in one line.
pub fn overview_line(data: &Path) -> Option<String> {
    let ps = match read_projects(data) {
        Ok(ps) => ps,
        Err(e) if e.to_string().contains(europenny_facts::NEWER_VERSION) => {
            return Some(format!("projects: {e}"));
        }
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

/// How many log blocks the card carries as JSON; its text shows the newest.
pub const CARD_LOG_BLOCKS: usize = 3;
/// Of how many of the newest log blocks the card shows the open lines.
pub const CARD_OPEN_BLOCKS: usize = 10;
/// How many of the newest decisions the card shows with their quotes.
pub const CARD_DECISIONS: usize = 5;
/// The length the card's text aims at, in characters: the names of the
/// other decisions make room, what is open never does.
const CARD_CHARS: usize = 2_500;
/// The names of the other decisions keep at least this much.
const CARD_NAMES: usize = 300;
/// So long an ended promise stays on the card.
const ENDED_DAYS: i64 = 14;
/// The longest quote and the longest `done` on the card.
const CARD_QUOTE: usize = 160;

/// What a log block says is open, in the session's words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpenLine {
    /// The day of the newest block that says it.
    pub day: String,
    pub text: String,
}

/// The card of one project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectCard {
    pub project: Project,
    /// Its live strands: those with an agreed day first, by that day, then
    /// the ones touched last.
    pub strands: Vec<Strand>,
    /// Its ended strands, the last one first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ended_strands: Vec<Strand>,
    /// How many of them, from the first, were owed to someone or had a day
    /// and ended in the last [`ENDED_DAYS`] days: shown with the words that
    /// ended them, so that a wrong end is seen.
    #[serde(skip)]
    pub ended_lately: usize,
    /// The open lines without a strand of the newest [`CARD_OPEN_BLOCKS`]
    /// blocks, newest first, each text once.
    pub open: Vec<OpenLine>,
    /// How many open lines older blocks hold.
    pub older_open: usize,
    /// Session notes that could not be read: what they hold is missing here.
    #[serde(skip_serializing_if = "is_zero")]
    pub unreadable_notes: usize,
    /// The current decisions, newest first.
    pub current: Vec<Record>,
    pub proposed: Vec<Record>,
    /// The newest [`CARD_LOG_BLOCKS`] blocks of its session log.
    pub log: Vec<LogBlock>,
    /// The records it was set up from, read where they are (in their own
    /// areas); an id no longer found is left out.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub came_up_before: Vec<Record>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// The note blocks with a line in `area`, newest first.
fn newest_first<'a>(notes: &'a [SessionNote], area: &str) -> Vec<&'a SessionNote> {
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
    mine
}

/// The open lines without a strand in `mine`, the note blocks of `area`,
/// newest first: those of the newest [`CARD_OPEN_BLOCKS`], and how many
/// others older ones hold.
fn loose_open(mine: &[&SessionNote], area: &str) -> (Vec<OpenLine>, usize) {
    let (mut open, mut older) = (Vec::<OpenLine>::new(), Vec::<&str>::new());
    for (i, n) in mine.iter().enumerate() {
        for text in n
            .log
            .iter()
            .filter(|l| l.area == area && l.strand.is_none())
        {
            let Some(text) = text.open.as_deref() else {
                continue;
            };
            if open.iter().any(|o| o.text == text) || older.contains(&text) {
                continue;
            }
            if i < CARD_OPEN_BLOCKS {
                open.push(OpenLine {
                    day: day(&n.ended).to_string(),
                    text: text.to_string(),
                });
            } else {
                older.push(text);
            }
        }
    }
    let older = older.len();
    (open, older)
}

/// The card of `slug`: its fields, what is open, current decisions with
/// quotes, proposals and the newest log blocks.
pub fn project_card(data: &Path, slug: &str) -> Result<ProjectCard, SessionError> {
    project_card_cached(data, slug, None, &mut ViewCache::default())
}

/// [`project_card`] on `today`, which lets promises that ended long ago go,
/// with what a server run keeps ([`ViewCache`]).
pub fn project_card_cached(
    data: &Path,
    slug: &str,
    today: Option<chrono::NaiveDate>,
    cache: &mut ViewCache,
) -> Result<ProjectCard, SessionError> {
    let slug = slug.trim().trim_start_matches(PROJECT_AREA_PREFIX);
    let ps = read_projects(data)?;
    let Some(project) = ps.iter().find(|p| p.slug == slug).cloned() else {
        return Err(SessionError::refused(unknown_project(slug, &ps)));
    };
    let area = project.area();
    // Its own decisions and the records it was set up from, in one pass.
    let mut records = read_records(data)?;
    records.retain(|r| {
        project.evidence.contains(&r.id)
            || (r.area == area && matches!(r.state, RecordState::Current | RecordState::Proposed))
    });
    let records = records_for_view(data, records, cache);
    let pick = |f: &dyn Fn(&Record) -> bool| -> Vec<Record> {
        records.iter().filter(|r| f(r)).cloned().collect()
    };
    let (notes, unreadable_notes) = read_notes(data)?;
    let mine = newest_first(&notes, &area);
    let (open, older_open) = loose_open(&mine, &area);
    let (mut live, mut ended): (Vec<Strand>, Vec<Strand>) =
        strands_without(&notes, &taken_back_in(data, &notes))
            .into_iter()
            .filter(|s| s.project == slug)
            .partition(Strand::is_live);
    live.sort_by(|a, b| {
        let day = |s: &Strand| {
            let firm = s.due.clone().filter(|_| s.due_is.is_firm());
            firm.unwrap_or_else(|| "~".into())
        };
        day(a).cmp(&day(b)).then_with(|| b.last.cmp(&a.last))
    });
    let lately = |s: &Strand| {
        let on = s
            .ended_on
            .as_deref()
            .and_then(europenny_facts::parse_iso_date);
        let near = today.is_none_or(|t| on.is_some_and(|d| (t - d).num_days() <= ENDED_DAYS));
        near && (s.to.is_some() || s.due_is.is_firm())
    };
    ended.sort_by_key(|s| (!lately(s), std::cmp::Reverse(s.ended_on.clone())));
    let ended_lately = ended.iter().filter(|s| lately(s)).count();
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
    let mut current = pick(&|r| r.area == area && r.state == RecordState::Current);
    current.sort_by(|a, b| crate::record::later(b, a));
    Ok(ProjectCard {
        strands: live,
        ended_strands: ended,
        ended_lately,
        open,
        older_open,
        unreadable_notes,
        current,
        proposed: pick(&|r| r.area == area && r.state == RecordState::Proposed),
        log,
        came_up_before: pick(&|r| project.evidence.contains(&r.id)),
        project,
    })
}

/// The refusal for a project that does not exist: the list, and that the
/// person creates one.
pub fn unknown_project(slug: &str, ps: &[Project]) -> String {
    format!(
        "there is no project `{}`; projects: {}. Note into the role's area, or general; a project is set up (new_projects in the note, or project_set) only when decisions or search shows records of an earlier session to cite as evidence, or the person says it is one",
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

/// What to ask the person before relying on `r`, under its line.
fn review_line(s: &mut String, r: &Record) {
    if let Some(x) = &r.review {
        let _ = writeln!(s, "    {x}");
    }
}

/// `text` on one line, cut at `max` characters.
pub(crate) fn cut(text: &str, max: usize) -> String {
    let t = europenny_facts::one_line(text);
    match t.char_indices().nth(max) {
        Some((i, _)) => format!("{}...", t[..i].trim_end()),
        None => t,
    }
}

/// `names` joined within `max` characters, the rest counted; the first is
/// always there. A pure decision.
fn names_within(names: &[String], max: usize) -> String {
    let mut s = String::new();
    for (i, n) in names.iter().enumerate() {
        if i > 0 && s.chars().count() + n.chars().count() + 2 > max {
            let _ = write!(s, ", ... {} more", names.len() - i);
            break;
        }
        if i > 0 {
            s.push_str(", ");
        }
        s.push_str(n);
    }
    s
}

/// For a quote of one or two words, which says nothing by itself: the
/// summary beside it, as the session's.
fn bare_answer(r: &Record) -> String {
    if r.quote.split_whitespace().count() > 2 {
        return String::new();
    }
    format!(" (the session's summary: {})", cut(&r.text, CARD_QUOTE))
}

impl ProjectCard {
    /// What a chat needs to go on: what is open first, then what was decided
    /// last, the names of the rest. How the entry came to be and changed is
    /// in the JSON only.
    pub fn render_text(&self) -> String {
        let p = &self.project;
        let mut s = format!(
            "project {}: {}\n",
            p.slug,
            europenny_facts::one_line(&p.title)
        );
        let _ = writeln!(s, "goal: {}", europenny_facts::one_line(&p.goal));
        let _ = write!(s, "state: {}, {}", p.state.as_str(), project_dates(p));
        if let (Some(_), Some(r)) = (&p.ended, &p.end_reason) {
            let _ = write!(s, ": {}", europenny_facts::one_line(r));
        }
        s.push('\n');
        if !p.where_.is_empty() {
            let _ = writeln!(
                s,
                "where: {}",
                europenny_facts::one_line(&p.where_.join(", "))
            );
        }
        if self.unreadable_notes > 0 {
            let _ = writeln!(
                s,
                "warning: {} session notes could not be read; what they say is missing here",
                self.unreadable_notes
            );
        }
        self.open_text(&mut s);
        let mark = |r: &Record| match &r.review {
            Some(_) => format!("{} [ask first]", r.topic),
            None => r.topic.clone(),
        };
        let shown = self.current.len().min(CARD_DECISIONS);
        if self.current.is_empty() {
            s.push_str("decisions: none current\n");
        } else {
            let _ = writeln!(
                s,
                "newest decisions ({shown} of {}; the quote counts):",
                self.current.len()
            );
        }
        for r in &self.current[..shown] {
            let _ = writeln!(
                s,
                "  {} {}, {}: \"{}\"{}",
                r.id,
                r.topic,
                r.stated.as_deref().map_or("no time", day),
                cut(&r.quote, CARD_QUOTE),
                bare_answer(r)
            );
            review_line(&mut s, r);
        }
        // Everything below the names, so that they know their room.
        let mut end = String::new();
        if !self.came_up_before.is_empty() {
            let from: Vec<String> = self
                .came_up_before
                .iter()
                .map(|r| format!("{} [{}] {}", r.id, r.area, mark(r)))
                .collect();
            let _ = writeln!(
                end,
                "set up from (in their own areas): {}",
                names_within(&from, CARD_NAMES)
            );
        }
        if !self.proposed.is_empty() {
            let _ = writeln!(
                end,
                "proposals waiting for the person ({}):",
                self.proposed.len()
            );
            for r in &self.proposed {
                let _ = writeln!(
                    end,
                    "  {} {}: \"{}\"{}",
                    r.id,
                    r.topic,
                    cut(&r.quote, CARD_QUOTE),
                    bare_answer(r)
                );
                review_line(&mut end, r);
            }
        }
        match self.log.first() {
            None => end.push_str("log: no session has noted anything for this project\n"),
            Some(b) => {
                let _ = writeln!(end, "last log {}, session {}:", day(&b.ended), b.session);
                for d in b.done.iter().take(CARD_LOG_BLOCKS) {
                    let _ = writeln!(end, "  done: {}", cut(d, CARD_QUOTE));
                }
                if b.done.len() > CARD_LOG_BLOCKS {
                    let _ = writeln!(end, "  ... {} more", b.done.len() - CARD_LOG_BLOCKS);
                }
            }
        }
        let rest: Vec<String> = self.current[shown..].iter().map(mark).collect();
        if !rest.is_empty() {
            let head = format!("also decided ({}; decisions of {}): ", rest.len(), p.area());
            let used: usize = [&s, &end, &head].map(|x| x.chars().count()).iter().sum();
            // 20: the "... N more" at the end of the names.
            let room = CARD_CHARS.saturating_sub(used + 20).max(CARD_NAMES);
            let _ = writeln!(s, "{head}{}", names_within(&rest, room));
        }
        s + &end
    }

    /// What is open, whole: this part is never cut.
    fn open_text(&self, s: &mut String) {
        if !self.strands.is_empty() {
            let _ = writeln!(
                s,
                "open strands ({}; the sessions' words):",
                self.strands.len()
            );
        }
        for x in &self.strands {
            let _ = writeln!(s, "  {}", x.line());
        }
        for x in self.strands.iter().chain(&self.ended_strands) {
            for hint in x.hint_lines() {
                let _ = writeln!(s, "  {hint}");
            }
        }
        let (lately, before) = self
            .ended_strands
            .split_at(self.ended_lately.min(self.ended_strands.len()));
        for x in lately {
            let _ = writeln!(
                s,
                "  {} ended {} by \"{}\": {}{}",
                x.name,
                x.ended_on.as_deref().unwrap_or_default(),
                x.ended.as_deref().unwrap_or_default(),
                x.open.as_deref().unwrap_or("not stated"),
                x.tag()
            );
        }
        if !before.is_empty() {
            let ended: Vec<String> = before
                .iter()
                .map(|x| format!("{} {}", x.name, x.ended_on.as_deref().unwrap_or_default()))
                .collect();
            let _ = writeln!(s, "ended strands: {}", names_within(&ended, CARD_QUOTE));
        }
        if self.open.is_empty() && self.older_open == 0 {
            if !self.log.is_empty() && self.strands.is_empty() {
                s.push_str("open: nothing in the session log\n");
            }
            return;
        }
        if !self.open.is_empty() {
            let what = if self.strands.is_empty() && self.ended_strands.is_empty() {
                "open"
            } else {
                "open without a strand"
            };
            let _ = writeln!(s, "{what} ({}; the sessions' words):", self.open.len());
        }
        for o in &self.open {
            let _ = writeln!(s, "  {}: {}", o.day, europenny_facts::one_line(&o.text));
        }
        if self.older_open > 0 {
            let _ = writeln!(
                s,
                "  {} more open lines in blocks before the newest {CARD_OPEN_BLOCKS}, not known to be done (_europenny/sessions/logs/{})",
                self.older_open,
                log_file_name(&self.project.area())
            );
        }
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
            began: None,
            finished: None,
            where_: w.iter().map(|x| x.to_string()).collect(),
            created_by: None,
            session: None,
            end_reason: None,
            distinct_from: Vec::new(),
            history: Vec::new(),
            evidence: Vec::new(),
            origin: None,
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
            began: Some("2026-09".into()),
            finished: Some("2026-11-30".into()),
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
            evidence: vec!["l-0123456789".into()],
            origin: Some(Origin {
                session: "s-1".into(),
                position: 3,
                quote: "Das wird ein Projekt.".into(),
            }),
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
        assert!(text.contains("- began: \"2026-09\"\n- finished: \"2026-11-30\""));
    }

    /// The dates a project shows are the ones the person stated; where none
    /// is stated, the registration date says what it is. Only an attended
    /// run states them.
    #[test]
    fn a_project_shows_the_dates_the_person_stated() {
        for ok in ["2026-09", "2026-09-14", " 2024-02-29 "] {
            assert!(stated_date_problem(ok).is_none(), "{ok}");
        }
        for bad in ["2026-13", "2026-02-30", "Sept 2026", "2026", "26-09", ""] {
            assert!(stated_date_problem(bad).is_some(), "{bad}");
        }
        assert!(ends_before_it_began("2026-09", "2026-08-31"));
        assert!(!ends_before_it_began("2026-09-14", "2026-09"));
        assert!(!ends_before_it_began("2026-09", "2026-12"));
        let mut reg = Registry {
            projects: Vec::new(),
            unseen: None,
            data_dir: "/srv/data".into(),
            projects_changed: false,
        };
        let create = |began: Option<&str>, finished: Option<&str>| ProjectSet {
            action: SetAction::Create,
            slug: "kitchen".into(),
            title: Some("Kitchen".into()),
            goal: Some("A new kitchen.".into()),
            quote: Some("Die Kueche ist ein Projekt.".into()),
            position: Some(1),
            session: Some("s-1".into()),
            began: began.map(str::to_string),
            finished: finished.map(str::to_string),
            checked: Checked {
                evidence: None,
                quote: Some(Ok(())),
            },
            ..ProjectSet::default()
        };
        let now = "2026-12-20T10:00:00.000Z";
        // Registered today for an undertaking of the autumn: no date stated,
        // the line says registered, never since.
        apply_set(&mut reg, &create(None, None), now, By::Full).unwrap();
        let line = project_line(&reg.projects[0]);
        assert!(line.contains("(registered 2026-12-20)"), "{line}");
        assert!(!line.contains("since"), "{line}");
        // An unattended run cannot state them, creating or changing.
        reg.projects.clear();
        let e = apply_set(
            &mut reg,
            &create(Some("2026-09"), None),
            now,
            By::Unattended,
        );
        assert!(e.unwrap_err()[0].contains("attended run"));
        let e = apply_set(
            &mut reg,
            &create(Some("2026-12"), Some("2026-09")),
            now,
            By::Full,
        );
        assert!(e.unwrap_err()[0].contains("lies before began"));
        apply_set(&mut reg, &create(Some("2026-09"), None), now, By::Full).unwrap();
        let change =
            |began: Option<&str>, finished: Option<&str>, state: Option<&str>| ProjectSet {
                action: SetAction::Change,
                slug: "kitchen".into(),
                began: began.map(str::to_string),
                finished: finished.map(str::to_string),
                state: state.map(str::to_string),
                ..ProjectSet::default()
            };
        let e = apply_set(
            &mut reg,
            &change(None, Some("2026-12-05"), None),
            now,
            By::Unattended,
        );
        assert!(e.unwrap_err()[0].contains("attended run"));
        let e = apply_set(
            &mut reg,
            &change(None, Some("2026-08"), None),
            now,
            By::Full,
        );
        assert!(e.unwrap_err()[0].contains("would lie before began 2026-09"));
        // An end goes with a closed project, never with an active one.
        let e = apply_set(
            &mut reg,
            &change(None, Some("2026-12-05"), None),
            now,
            By::Full,
        );
        assert_eq!(e.unwrap_err(), [finished_while_active("2026-12-05")]);
        assert!(finished_while_active("x").contains("send state done or parked"));
        let mut active_end = create(None, Some("2026-12-05"));
        active_end.slug = "garden".into();
        let e = apply_set(&mut reg, &active_end, now, By::Full);
        assert!(e.unwrap_err()[0].contains("goes with a project that has ended"));
        let later = "2026-12-21T10:00:00.000Z";
        let Ok(Applied::Changed { changes }) = apply_set(
            &mut reg,
            &change(None, Some("2026-12-05"), Some("done")),
            later,
            By::Full,
        ) else {
            panic!("not changed");
        };
        assert!(
            changes
                .iter()
                .any(|c| c.line() == "finished \"\" -> \"2026-12-05\"")
        );
        let p = reg.projects[0].clone();
        let line = project_line(&p);
        assert!(line.contains("(began 2026-09, ended 2026-12-05)"), "{line}");
        let card = ProjectCard {
            project: p.clone(),
            strands: Vec::new(),
            ended_strands: Vec::new(),
            ended_lately: 0,
            open: Vec::new(),
            older_open: 0,
            unreadable_notes: 0,
            current: Vec::new(),
            proposed: Vec::new(),
            log: Vec::new(),
            came_up_before: Vec::new(),
        }
        .render_text();
        assert!(
            card.contains("state: done, began 2026-09, ended 2026-12-05\n"),
            "{card}"
        );
        // Reopened with its end still stated: refused the same way.
        let e = apply_set(
            &mut reg,
            &change(None, None, Some("active")),
            later,
            By::Full,
        );
        assert_eq!(e.unwrap_err(), [finished_while_active("2026-12-05")]);
        // An empty value clears a stated date; the registry's date then
        // shows, labelled.
        apply_set(&mut reg, &change(Some(""), Some(""), None), later, By::Full).unwrap();
        let p = &reg.projects[0];
        assert_eq!((p.began.as_deref(), p.finished.as_deref()), (None, None));
        assert_eq!(
            project_dates(p),
            "registered 2026-12-20, set to done 2026-12-21"
        );
        let e = apply_set(
            &mut reg,
            &change(Some("Herbst"), None, None),
            later,
            By::Full,
        );
        assert!(e.unwrap_err()[0].contains("not a date"));
        let mut empty = create(Some(""), None);
        empty.slug = "other".into();
        assert!(apply_set(&mut reg, &empty, now, By::Full).unwrap_err()[0].contains("is empty"));
    }

    #[test]
    fn names_compare_by_letters_then_numbers() {
        // The year rule, both ways.
        assert_eq!(likeness("Steuer 2026", "Steuer 2027"), Likeness::Sibling);
        assert_eq!(likeness("steuer-2026", "steuer-2027"), Likeness::Sibling);
        assert_eq!(likeness("gartenhaus", "gartenhaus-2027"), Likeness::Alike);
        assert_eq!(likeness("Steuer 2026", "steuer-2026"), Likeness::Alike);
        assert_eq!(likeness("q1-2027", "q2-2027"), Likeness::Sibling);
        // Letters a small edit apart stay alike, numbers or not.
        assert_eq!(
            likeness("Move to Musterhausen", "move-to-musterhasen"),
            Likeness::Alike
        );
        assert_eq!(likeness("steuern 2027", "steuer 2026"), Likeness::Alike);
        assert_eq!(likeness("car", "boat"), Likeness::Different);
        assert_eq!(likeness("2026", "2026"), Likeness::Alike);
        assert_eq!(likeness("2026", "2027"), Likeness::Different);
        // Known misses: synonyms and another language.
        assert_eq!(likeness("Umzug", "Move"), Likeness::Different);
        assert_eq!(likeness("Gartenhaus", "Garden house"), Likeness::Different);
        assert!(alike("gartenhaus", "Gartenhaus") && !alike("Steuer 2026", "Steuer 2027"));
        let p = |slug: &str, title: &str, w: &[&str]| Project {
            slug: slug.into(),
            title: title.into(),
            goal: "G".into(),
            state: ProjectState::Active,
            since: "2026-12-19T00:00:00Z".into(),
            ended: None,
            began: None,
            finished: None,
            where_: w.iter().map(|x| x.to_string()).collect(),
            created_by: None,
            session: None,
            end_reason: None,
            distinct_from: Vec::new(),
            history: Vec::new(),
            evidence: Vec::new(),
            origin: None,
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
    fn evidence_is_checked_and_the_small_parts() {
        use crate::record::RecordState as S;
        let rec = |id: &str, session: &str, area: &str, state: S| {
            let mut r = crate::record::tests::rec(session, "2026-12-01T10:00:00Z", 1, area, "x");
            r.id = id.into();
            r.state = state;
            r
        };
        let mut forked = rec("d-4", "s-c", "wohnen", S::Current);
        forked.also_in = vec!["s-a".into()];
        let rs = [
            rec("d-1", "s-a", "wohnen", S::Current),
            rec("d-2", "s-a", "general", S::Proposed),
            rec("d-3", "s-b", "auto", S::Current),
            forked,
            rec("d-5", "s-b", "projects/boat", S::Current),
            rec("d-6", "s-b", "auto", S::Superseded),
            rec("d-7", "", "auto", S::Current),
            rec("d-8", "s-b", "auto", S::Rejected),
        ];
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // A direct call: two stamped sessions.
        assert_eq!(evidence_problem(&ids(&["d-1", "d-3"]), None, &rs), None);
        let e = evidence_problem(&ids(&["d-1", "d-2"]), None, &rs).unwrap();
        assert!(e.contains("of one session only"), "{e}");
        // A forked transcript is the same session as the one it came from.
        let e = evidence_problem(&ids(&["d-1", "d-4"]), None, &rs).unwrap();
        assert!(e.contains("of one session only"), "{e}");
        // A note: one record of another session; its own do not count.
        assert_eq!(evidence_problem(&ids(&["d-3"]), Some("s-a"), &rs), None);
        let e = evidence_problem(&ids(&["d-1", "d-4"]), Some("s-a"), &rs).unwrap();
        assert!(e.contains("of this same session"), "{e}");
        for (id, why) in [
            ("d-5", "belongs to the project boat already"),
            ("d-6", "is superseded"),
            ("d-7", "has no session stamped by the tool"),
            ("d-8", "is rejected"),
            ("d-9", "is no decision record"),
        ] {
            let e = evidence_problem(&ids(&[id, "d-1"]), Some("s-z"), &rs).unwrap();
            assert!(e.contains(&format!("{id} {why}")), "{id}: {e}");
        }
        assert_eq!(
            not_created_line("shed", Some("haus"), "no evidence"),
            "shed is not set up (no evidence): noted in haus; it becomes a project when it comes up in another session"
        );
        assert!(not_created_line("shed", None, "x").contains("nothing was noted"));
        for a in [SetAction::Create, SetAction::Change] {
            assert_eq!(SetAction::parse(a.as_str()), Some(a));
        }
        assert_eq!(SetAction::parse("delete"), None);
        assert_eq!(SetAction::parse("dismiss"), None);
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
            began: None,
            finished: None,
            where_: Vec::new(),
            created_by: None,
            session: None,
            end_reason: Some(NOT_A_PROJECT.into()),
            distinct_from: Vec::new(),
            history: vec![ch.clone()],
            evidence: Vec::new(),
            origin: None,
        };
        assert_eq!(
            tell_changed_line(&p, &[ch]),
            "Tell the person in one line: changed project Garden shed (shed): goal \"A\" -> \"B\"."
        );
        assert!(!p.closed_as_not_a_project(), "active");
        assert_eq!(crate::matter_topic("shed", "build-year"), "shed-build-year");
        let long = crate::matter_topic(&"a".repeat(50), "the-topic-of-the-matter");
        assert!(
            long.len() <= crate::names::MAX_TOPIC_CHARS && !long.ends_with('-'),
            "{long}"
        );
    }
}
