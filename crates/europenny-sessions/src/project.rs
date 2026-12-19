//! Projects: what the person works on for a while (a purchase, a move, a
//! job change, something they build), beside the standing roles. Thin: a
//! registry `_europenny/projects.md`, and `projects/<slug>` as an area for
//! decisions and session logs. No tasks, no due dates, no reading of the
//! project's files: `where` is compared as a string, never opened.
//!
//! The registry is one block per project: a `## <slug>` heading, then one
//! `- key: value` line per field, each value a JSON value, in a fixed
//! order; parsed strictly, like `decisions.md`.

use std::fmt::Write as _;
use std::path::Path;

use europenny_intake::{JournalEntry, JournalLock};
use serde::{Deserialize, Serialize};

use crate::error::SessionError;
use crate::note::{By, list_decisions, read_notes};
use crate::queue::read_own_file;
use crate::record::Record;

/// The registry, relative to the data folder.
pub const PROJECTS_FILE: &str = "_europenny/projects.md";
const PROJECTS_NAME: &str = "projects.md";
/// The area of a project is this prefix and its slug.
pub const PROJECT_AREA_PREFIX: &str = "projects/";
/// The area for what belongs to no role and no project: the tool itself,
/// the person's way of working.
pub const GENERAL_AREA: &str = "general";
/// The most paths a project names.
pub const MAX_WHERE: usize = 10;
const MAX_SLUG: usize = 60;
const MAX_TITLE: usize = 120;
const MAX_GOAL: usize = 300;
const MAX_PATH: usize = 400;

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
}

const ORDER: [&str; 9] = [
    "title",
    "goal",
    "state",
    "since",
    "ended",
    "where",
    "created_by",
    "session",
    "end_reason",
];

impl Project {
    /// The area of this project.
    pub fn area(&self) -> String {
        format!("{PROJECT_AREA_PREFIX}{}", self.slug)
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

/// Why a `where` path cannot be kept, or `None`: empty, too long, with
/// control characters or with a `.` or `..` part. A pure decision on the
/// string; the path is never looked at.
pub fn where_problem(p: &str) -> Option<String> {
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

/// The projects whose `where` holds `cwd`, by comparing normalised path
/// strings only. A hint for the reading session, never an assignment.
pub fn cwd_projects(projects: &[Project], cwd: &str, data_dir: &str) -> Vec<String> {
    let c = normalised(cwd, data_dir);
    projects
        .iter()
        .filter(|p| {
            p.where_.iter().any(|w| {
                let w = normalised(w, data_dir);
                !w.is_empty() && (c == w || c.starts_with(&format!("{w}/")))
            })
        })
        .map(|p| p.slug.clone())
        .collect()
}

fn path_of(data: &Path) -> std::path::PathBuf {
    data.join("_europenny").join(PROJECTS_NAME)
}

/// The file's text.
pub fn render_projects(projects: &[Project]) -> String {
    let mut s = String::from(
        "# Projects\n\nGenerated by europenny (project_set); do not edit by hand. One block per project, each value in JSON. `where` is compared as a path string only; europenny never reads it.\n",
    );
    for p in projects {
        let _ = write!(s, "\n## {}\n", p.slug);
        let v = serde_json::to_value(p).unwrap_or_default();
        for k in ORDER {
            if let Some(x) = v.get(k) {
                let _ = writeln!(s, "- {k}: {x}");
            }
        }
    }
    s
}

/// Parse the registry strictly: the line and reason of the first line that
/// does not fit.
pub fn parse_projects(text: &str) -> Result<Vec<Project>, String> {
    let mut out: Vec<Project> = Vec::new();
    let mut cur: Option<(String, serde_json::Map<String, serde_json::Value>, usize)> = None;
    let finish = |c: (String, serde_json::Map<String, serde_json::Value>, usize),
                  out: &mut Vec<Project>|
     -> Result<(), String> {
        let (slug, map, line) = c;
        let mut p: Project = serde_json::from_value(serde_json::Value::Object(map))
            .map_err(|e| format!("line {line}: the project {slug} is not complete: {e}"))?;
        p.slug = slug;
        if out.iter().any(|o| o.slug == p.slug) {
            return Err(format!("line {line}: the project {} appears twice", p.slug));
        }
        out.push(p);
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
        if !ORDER.contains(&k) {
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

/// What `project_set` changes; `None` leaves a field as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectSet {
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
    #[serde(default)]
    pub distinct_from: Vec<String>,
    /// The session that creates it, when known.
    #[serde(default)]
    pub session: Option<String>,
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
    pub fn as_set(&self, session: Option<&str>) -> ProjectSet {
        ProjectSet {
            slug: self.slug.clone(),
            title: Some(self.title.clone()),
            goal: Some(self.goal.clone()),
            state: None,
            where_: Some(self.where_.clone()),
            reason: None,
            distinct_from: self.distinct_from.clone(),
            session: session.map(str::to_string),
        }
    }
}

/// What `project_set` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectOutcome {
    /// `created` or `changed`.
    pub what: String,
    pub project: Project,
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

impl ProjectOutcome {
    pub fn render_text(&self) -> String {
        let mut s = format!("{} project {}\n", self.what, self.project.slug);
        s.push_str(&project_line(&self.project));
        s.push('\n');
        for w in &self.warnings {
            let _ = writeln!(s, "warning: {}", europenny_facts::one_line(w));
        }
        if self.what == "created" {
            let _ = writeln!(s, "{}", tell_line(&self.project));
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

/// A name as compared for likeness: its lowercase letters and digits only,
/// so case, hyphens, spaces and punctuation do not count.
fn likeness_key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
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

/// Two names are alike when their keys ([`likeness_key`]) are equal or a
/// small edit apart: one edit for keys of up to 8 characters, two beyond.
/// A pure decision on the strings.
pub fn alike(a: &str, b: &str) -> bool {
    let (a, b) = (likeness_key(a), likeness_key(b));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let shorter = a.chars().count().min(b.chars().count());
    let allowed = if shorter <= 8 { 1 } else { 2 };
    a == b || edit_distance(&a, &b) <= allowed
}

/// The existing projects (any state) a new one resembles, each with why:
/// a slug or title alike ([`alike`], slugs and titles also crossed), or a
/// `where` path equal to, inside or containing one of theirs. A pure
/// decision on strings; no path is looked at.
pub fn resembling(
    slug: &str,
    title: &str,
    where_: &[String],
    existing: &[Project],
    data_dir: &str,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mine: Vec<String> = where_.iter().map(|w| normalised(w, data_dir)).collect();
    for p in existing.iter().filter(|p| p.slug != slug) {
        let mut why = Vec::new();
        if alike(slug, &p.slug) || alike(slug, &p.title) {
            why.push("the slug is alike");
        }
        if alike(title, &p.title) || alike(title, &p.slug) {
            why.push("the title is alike");
        }
        let overlap = p.where_.iter().map(|w| normalised(w, data_dir)).any(|w| {
            mine.iter().any(|m| {
                !w.is_empty()
                    && !m.is_empty()
                    && (*m == w
                        || m.starts_with(&format!("{w}/"))
                        || w.starts_with(&format!("{m}/")))
            })
        });
        if overlap {
            why.push("a where path is the same, inside or around");
        }
        if !why.is_empty() {
            out.push((p.slug.clone(), why.join(", ")));
        }
    }
    out
}

/// The checks of a `project_set` that need no file. A pure decision.
fn set_problems(set: &ProjectSet) -> Vec<String> {
    let slug = set.slug.trim();
    let mut problems: Vec<String> = slug_problem(slug).into_iter().collect();
    for (what, t, max) in [
        ("title", &set.title, MAX_TITLE),
        ("goal", &set.goal, MAX_GOAL),
        ("reason", &set.reason, MAX_GOAL),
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
                .filter_map(|p| where_problem(p))
                .map(|e| format!("where: {e}")),
        );
    }
    if let Some(s) = &set.session {
        problems.extend(crate::names::session_id_problem(s).map(|e| format!("session: {e}")));
    }
    problems
}

/// Apply one `project_set` to the projects in memory: what it did, or every
/// reason it cannot. Who may do what: creating, and changing title, goal
/// and where, in both profiles; parking, finishing and reopening only in
/// the full profile. A new project needs a title and a goal and must not
/// resemble an existing one unless `distinct_from` names each of those.
pub(crate) fn apply_set(
    all: &mut Vec<Project>,
    set: &ProjectSet,
    now: &str,
    by: By,
    data_dir: &str,
) -> Result<&'static str, Vec<String>> {
    let problems = set_problems(set);
    if !problems.is_empty() {
        return Err(problems);
    }
    let slug = set.slug.trim();
    let one = |t: &Option<String>| t.as_ref().map(|x| europenny_facts::one_line(x.trim()));
    let state = set.state.as_deref().and_then(ProjectState::parse);
    let closing_refused = || {
        "parking, finishing or reopening a project is the person's call: only a run of the full profile changes its state".to_string()
    };
    if let Some(p) = all.iter_mut().find(|p| p.slug == slug) {
        let changes_state = state.is_some_and(|s| s != p.state);
        if (changes_state || set.reason.is_some()) && by == By::Unattended {
            return Err(vec![closing_refused()]);
        }
        if let Some(t) = one(&set.title) {
            p.title = t;
        }
        if let Some(g) = one(&set.goal) {
            p.goal = g;
        }
        if let Some(s) = state
            && s != p.state
        {
            p.state = s;
            p.ended = (s != ProjectState::Active).then(|| now.to_string());
            if s == ProjectState::Active {
                p.end_reason = None;
            }
        }
        if let Some(r) = one(&set.reason) {
            p.end_reason = Some(r);
        }
        if let Some(w) = &set.where_ {
            p.where_ = w.iter().map(|x| x.trim().to_string()).collect();
        }
        return Ok("changed");
    }
    let (Some(title), Some(goal)) = (one(&set.title), one(&set.goal)) else {
        return Err(vec![format!(
            "there is no project `{slug}` yet: a new project needs a title and a goal"
        )]);
    };
    let s = state.unwrap_or(ProjectState::Active);
    if s != ProjectState::Active && by == By::Unattended {
        return Err(vec![closing_refused()]);
    }
    let where_: Vec<String> = set
        .where_
        .iter()
        .flatten()
        .map(|x| x.trim().to_string())
        .collect();
    let mut problems = Vec::new();
    for d in &set.distinct_from {
        if !all.iter().any(|p| p.slug == d.trim()) {
            problems.push(format!(
                "distinct_from names `{}`, which is not a project",
                europenny_facts::one_line(d)
            ));
        }
    }
    let alike: Vec<(String, String)> = resembling(slug, &title, &where_, all, data_dir)
        .into_iter()
        .filter(|(c, _)| !set.distinct_from.iter().any(|d| d.trim() == c))
        .collect();
    if !alike.is_empty() {
        problems.push(format!(
            "nothing was created: `{slug}` resembles {}. Note into the existing project (area projects/<slug>), or send it again with distinct_from = [{}] to state that it is a different undertaking",
            alike
                .iter()
                .map(|(c, why)| format!("{c} ({why})"))
                .collect::<Vec<_>>()
                .join("; "),
            alike
                .iter()
                .map(|(c, _)| format!("\"{c}\""))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    all.push(Project {
        slug: slug.to_string(),
        title,
        goal,
        state: s,
        since: now.to_string(),
        ended: (s != ProjectState::Active).then(|| now.to_string()),
        where_,
        created_by: Some(by.as_str().to_string()),
        session: set.session.as_ref().map(|x| x.trim().to_string()),
        end_reason: None,
    });
    all.sort_by(|a, b| a.slug.cmp(&b.slug));
    Ok("created")
}

/// The run log line of a project that was set: a created one with title,
/// goal and who created it, which the digest lists under "new projects".
pub(crate) fn journal_project(lock: &JournalLock, what: &str, p: &Project) -> Option<String> {
    let detail = if what == "created" {
        format!(
            "{} ({}): {} - created by {}{}",
            europenny_facts::one_line(&p.title),
            p.slug,
            europenny_facts::one_line(&p.goal),
            if p.created_by.as_deref() == Some("unattended") {
                "an unattended run"
            } else {
                "an attended run"
            },
            p.session
                .as_deref()
                .map(|s| format!(", session {s}"))
                .unwrap_or_default()
        )
    } else {
        format!(
            "{} ({}){}",
            europenny_facts::one_line(&p.title),
            p.state.as_str(),
            p.end_reason
                .as_deref()
                .map(|r| format!(": {}", europenny_facts::one_line(r)))
                .unwrap_or_default()
        )
    };
    lock.note(
        &JournalEntry::new("project_set", what)
            .id(p.slug.clone())
            .detail(detail),
    )
}

/// Write the registry under the held lock.
pub(crate) fn store_projects(lock: &JournalLock, all: &[Project]) -> Result<(), SessionError> {
    lock.replace_tool_file(&[], PROJECTS_NAME, render_projects(all).as_bytes())?;
    Ok(())
}

/// Create a project or change its fields (see [`apply_set`]), under the
/// lock, as a new file renamed into place, with a run log line. Parking or
/// finishing sets `ended`; making it active again clears it. Nothing is
/// ever deleted.
pub fn set_project(
    data: &Path,
    set: &ProjectSet,
    now: &str,
    by: By,
) -> Result<ProjectOutcome, SessionError> {
    if !data.is_dir() {
        return Err(SessionError::DataNotFound(europenny_intake::shown(data)));
    }
    let problems = set_problems(set);
    if !problems.is_empty() {
        return Err(SessionError::Refused(problems));
    }
    let lock = JournalLock::acquire(data)?;
    let mut all = read_projects(data)?;
    let what = apply_set(&mut all, set, now, by, &data.to_string_lossy())
        .map_err(SessionError::Refused)?;
    store_projects(&lock, &all)?;
    let slug = set.slug.trim();
    let project = all
        .into_iter()
        .find(|p| p.slug == slug)
        .ok_or_else(|| SessionError::refused("the project was not stored"))?;
    let warnings: Vec<String> = journal_project(&lock, what, &project).into_iter().collect();
    Ok(ProjectOutcome {
        what: what.into(),
        project,
        warnings,
    })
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
    /// The listed ones nobody has seen in a digest yet: created after the
    /// digest the person last marked read.
    pub new: Vec<String>,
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
        s
    }
}

/// The active projects, and with `all` the parked and done ones too.
pub fn list_projects(data: &Path, all: bool) -> Result<ProjectList, SessionError> {
    let ps = read_projects(data)?;
    let total = ps.len();
    let projects: Vec<Project> = ps
        .into_iter()
        .filter(|p| all || p.state == ProjectState::Active)
        .collect();
    let seen = europenny_intake::digest_read_until(data);
    let new = projects
        .iter()
        .filter(|p| seen.as_deref().is_none_or(|t| p.since.as_str() > t))
        .map(|p| p.slug.clone())
        .collect();
    Ok(ProjectList {
        hidden: total - projects.len(),
        projects,
        new,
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
        "there is no project `{}`; projects: {}. To open it, declare it in the note's new_projects (slug, title, goal, where) or create it with project_set",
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
        for ok in ["projekte/auto", "C:/code/europenny", "/home/x/repo"] {
            assert!(where_problem(ok).is_none(), "{ok}");
        }
        for bad in ["", "  ", "a/../b", "./a", "a\nb"] {
            assert!(where_problem(bad).is_some(), "{bad:?}");
        }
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
}
