//! Strands: the few open lines of work inside a project. A strand is a name
//! on log lines, not a store of its own: its state is folded from the notes
//! on every read, in the order in which the chats said it. Only a line with
//! `ended`, which carries the person's words, ends one; silence never does.
//! The text is the session's word, not the person's.

use chrono::NaiveDate;
use serde::Serialize;

use crate::note::By;
use crate::notefile::{NoteLog, SessionNote};
use crate::project::{Likeness, PROJECT_AREA_PREFIX, likeness};

/// Whose turn it is when it is the person's.
pub const ME: &str = "me";
/// Untouched for so many days, a strand that waits for the person is quiet.
pub const QUIET_DAYS: i64 = 21;
/// Untouched for so many days, one without a date is only counted.
pub const FADED_DAYS: i64 = 60;
/// More live strands than this in one project belong in a task list.
pub const MANY_STRANDS: usize = 7;
/// The longest name in `waits_for` and `to`.
const MAX_WHO: usize = 80;

/// One strand as its lines leave it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Strand {
    /// The project's slug.
    pub project: String,
    pub name: String,
    /// What is open, as last stated; on an ended strand what was open.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open: Option<String>,
    /// The day of the line that states it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_since: Option<String>,
    /// Whose turn it is: [`ME`] for the person, else a name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waits_for: Option<String>,
    /// The day agreed with someone or set from outside.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due: Option<String>,
    /// To whom it is owed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// The time of its newest line, that line's `done` and chat.
    pub last: String,
    pub done: String,
    pub session: String,
    /// The person's words that ended it; `None` while it is live.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended: Option<String>,
}

pub(crate) fn day(t: &str) -> &str {
    t.get(..10).unwrap_or(t)
}

fn date(t: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(day(t), "%Y-%m-%d").ok()
}

/// When a log line was said: the time of the last typed message its note
/// covers, so that a chat noted late does not pass for a new one.
pub(crate) fn said_at<'a>(n: &'a SessionNote, l: &'a NoteLog) -> &'a str {
    l.at.as_deref().unwrap_or(&n.ended)
}

impl Strand {
    /// One without a line yet.
    pub(crate) fn new(project: &str, name: &str) -> Strand {
        Strand {
            project: project.to_string(),
            name: name.to_string(),
            open: None,
            open_since: None,
            waits_for: None,
            due: None,
            to: None,
            last: String::new(),
            done: String::new(),
            session: String::new(),
            ended: None,
        }
    }

    pub fn is_live(&self) -> bool {
        self.ended.is_none()
    }

    /// Whole days since its newest line.
    pub fn untouched(&self, today: NaiveDate) -> i64 {
        date(&self.last).map_or(0, |d| (today - d).num_days())
    }

    /// Days until the agreed day; negative when it has passed.
    pub fn days_left(&self, today: NaiveDate) -> Option<i64> {
        Some((date(self.due.as_deref()?)? - today).num_days())
    }

    pub fn waits_for_me(&self) -> bool {
        self.waits_for.as_deref() == Some(ME)
    }

    /// Too long untouched to be shown as more than a name.
    pub fn faded(&self, today: NaiveDate) -> bool {
        self.due.is_none() && self.untouched(today) > FADED_DAYS
    }

    /// The bracket behind its text: ` [due 2027-01-15, to J. Doe, waits for
    /// me]`; empty when nothing of it is known.
    pub fn tag(&self) -> String {
        let parts: Vec<String> = [
            ("due", &self.due),
            ("to", &self.to),
            ("waits for", &self.waits_for),
        ]
        .into_iter()
        .filter_map(|(what, v)| Some(format!("{what} {}", v.as_deref()?)))
        .collect();
        if parts.is_empty() {
            String::new()
        } else {
            format!(" [{}]", parts.join(", "))
        }
    }

    /// What is open, with the day it was stated, the day of a later line and
    /// the bracket.
    pub fn line(&self) -> String {
        let since = self.open_since.as_deref().unwrap_or(day(&self.last));
        let later = if since == day(&self.last) {
            String::new()
        } else {
            format!(" (last line {})", day(&self.last))
        };
        format!(
            "{}, {since}: {}{}{later}",
            self.name,
            europenny_facts::one_line(self.open.as_deref().unwrap_or("not stated")),
            self.tag()
        )
    }

    /// Takes in a later line.
    fn take(&mut self, l: &NoteLog, at: &str, session: &str) {
        // A line without `open` on an ended strand adds to its history and
        // does not wake it.
        if self.ended.is_some() && l.open.is_some() {
            // Woken: nothing agreed before the end holds.
            self.ended = None;
            (self.waits_for, self.due, self.to) = (None, None, None);
        }
        if let Some(o) = &l.open {
            self.open = Some(o.clone());
            self.open_since = Some(day(at).to_string());
        }
        // What a line leaves out stands, so that a date is never lost by
        // silence; an empty value clears it.
        for (mine, given) in [
            (&mut self.waits_for, &l.waits_for),
            (&mut self.due, &l.due),
            (&mut self.to, &l.to),
        ] {
            if let Some(v) = given {
                *mine = (!v.is_empty()).then(|| v.clone());
            }
        }
        if l.ended {
            self.ended = Some(l.quote.clone().unwrap_or_default());
        }
        self.last = at.to_string();
        self.done = l.done.clone();
        self.session = session.to_string();
    }
}

/// Every strand of every project in `notes`, live and ended, by project and
/// name. The order in which the notes were written does not matter: a line
/// counts from when its chat said it, and at one time the later note wins.
pub fn strands<'a>(notes: impl IntoIterator<Item = &'a SessionNote>) -> Vec<Strand> {
    let mut lines: Vec<(&SessionNote, &NoteLog, &str, &str)> = notes
        .into_iter()
        .flat_map(|n| n.log.iter().map(move |l| (n, l)))
        .filter_map(|(n, l)| {
            let project = l.area.strip_prefix(PROJECT_AREA_PREFIX)?;
            Some((n, l, project, l.strand.as_deref()?))
        })
        .collect();
    // Stable: the blocks of one chat keep the order of its file.
    lines.sort_by(|(a, x, ..), (b, y, ..)| {
        (said_at(a, x), &a.noted, &a.session).cmp(&(said_at(b, y), &b.noted, &b.session))
    });
    let mut out: Vec<Strand> = Vec::new();
    for (n, l, project, name) in lines {
        let i = match out
            .iter()
            .position(|s| s.project == project && s.name == name)
        {
            Some(i) => i,
            None => {
                out.push(Strand::new(project, name));
                out.len() - 1
            }
        };
        out[i].take(l, said_at(n, l), &n.session);
    }
    out.sort_by(|a, b| (&a.project, &a.name).cmp(&(&b.project, &b.name)));
    out
}

/// Whose turn it is, in one spelling when it is the person's.
pub(crate) fn whose_turn(given: &str) -> String {
    let t = europenny_facts::one_line(given.trim());
    match t.to_lowercase().as_str() {
        "me" | "i" | "the person" | "the user" => ME.to_string(),
        _ => t,
    }
}

/// Why `name` cannot be a strand of `project`: a strand there, live or
/// ended, has nearly this name. `None` for a name that is there or that
/// resembles none; names that differ only in a number are two strands. A
/// pure decision.
pub fn name_problem(all: &[Strand], project: &str, name: &str) -> Option<String> {
    let mine = || all.iter().filter(|s| s.project == project);
    if mine().any(|s| s.name == name) {
        return None;
    }
    let like = mine().find(|s| likeness(&s.name, name) == Likeness::Alike)?;
    Some(format!(
        "the strand `{name}` resembles `{}` of {project} ({}): use that name, or one that differs clearly when it is another matter",
        like.name,
        if like.is_live() { "live" } else { "ended" }
    ))
}

/// The strand `name` of `project`.
fn find<'a>(all: &'a [Strand], project: &str, name: &str) -> Option<&'a Strand> {
    all.iter().find(|s| s.project == project && s.name == name)
}

/// What a note's answer says about the strands its lines `noted` belong to:
/// how each stands now, and per project the one that has been quiet longest
/// and that there are many. `before` and `after` are the strands without and
/// with the note, `at` the time its lines were said. A pure decision.
pub(crate) fn told(
    before: &[Strand],
    after: &[Strand],
    noted: &[NoteLog],
    today: Option<NaiveDate>,
    by: By,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut projects: Vec<&str> = Vec::new();
    let mine = |project: &str, name: &str| {
        noted.iter().any(|l| {
            l.strand.as_deref() == Some(name)
                && l.area.strip_prefix(PROJECT_AREA_PREFIX) == Some(project)
        })
    };
    for l in noted {
        let (Some(project), Some(name)) = (
            l.area.strip_prefix(PROJECT_AREA_PREFIX),
            l.strand.as_deref(),
        ) else {
            continue;
        };
        if !projects.contains(&project) {
            projects.push(project);
        }
        let Some(now) = find(after, project, name) else {
            continue;
        };
        let was = find(before, project, name);
        let newer = l.at.as_deref().is_some_and(|at| now.last.as_str() > at);
        let state = match (&now.ended, was.and_then(|w| w.ended.as_ref())) {
            (Some(q), _) => format!("{name} ended: \"{q}\""),
            (None, Some(q)) => format!("{} (open again; it had ended: \"{q}\")", now.line()),
            (None, None) => now.line(),
        };
        out.push(format!(
            "strand {project} / {state}{}",
            if newer {
                "; this note's line is older than the newest one, which counts"
            } else {
                ""
            }
        ));
    }
    for p in projects {
        let live: Vec<&Strand> = after
            .iter()
            .filter(|s| s.project == p && s.is_live())
            .collect();
        if live.len() > MANY_STRANDS {
            out.push(format!(
                "{p} has {} live strands: a strand outlives the week or someone waits for it; smaller steps belong in a task list",
                live.len()
            ));
        }
        let quiet = today.and_then(|t| {
            live.iter()
                .filter(|s| !mine(p, &s.name) && s.untouched(t) >= QUIET_DAYS)
                .max_by_key(|s| s.untouched(t))
                .map(|s| (s, s.untouched(t)))
        });
        if let Some((s, days)) = quiet.filter(|_| by == By::Full) {
            out.push(format!(
                "quiet for {days} days in {p}: {}. If it fits, ask the person once whether it is still open",
                s.line()
            ));
        }
    }
    out
}

/// Checks the strand fields of one log line that need no file. A pure
/// decision.
pub(crate) fn line_problems(l: &crate::note::LogDraft) -> Vec<String> {
    let mut p = Vec::new();
    let Some(name) = &l.strand else {
        if l.ended
            || [&l.waits_for, &l.due, &l.to, &l.quote]
                .iter()
                .any(|x| x.is_some())
        {
            p.push("waits_for, due, to, ended and quote go with a strand".into());
        }
        return p;
    };
    p.extend(crate::names::topic_problem(name).map(|e| e.replace("the topic", "the strand")));
    if !l.area.starts_with(PROJECT_AREA_PREFIX) {
        p.push("a strand belongs to a project (area projects/<slug>)".into());
    }
    for (what, v) in [("waits_for", &l.waits_for), ("to", &l.to)] {
        if v.as_ref().is_some_and(|v| v.chars().count() > MAX_WHO) {
            p.push(format!(
                "{what} is longer than {MAX_WHO} characters: a name"
            ));
        }
    }
    if let Some(d) = l.due.as_deref().map(str::trim)
        && !d.is_empty()
        && (d.len() != 10 || europenny_facts::parse_iso_date(d).is_none())
    {
        p.push(
            "due is a day YYYY-MM-DD agreed with someone or set from outside; leave a wish out"
                .into(),
        );
    }
    if l.ended {
        if l.open.is_some() || l.waits_for.is_some() || l.due.is_some() || l.to.is_some() {
            p.push("ended goes without open, waits_for, due and to".into());
        }
        if l.quote.is_none() {
            p.push("ended needs quote: the person's typed words that it is done or dropped".into());
        }
    } else if l.quote.is_some() {
        p.push("quote goes with ended: true".into());
    }
    p
}

/// The checks of a note's strand lines against the strands there are: names
/// that resemble one, also within the note, and a new strand that does not
/// say what is open. A pure decision.
pub(crate) fn note_problems(before: &[Strand], logs: &[crate::note::LogDraft]) -> Vec<String> {
    let mut known = before.to_vec();
    let mut out = Vec::new();
    for (i, l) in logs.iter().enumerate() {
        let (Some(project), Some(name)) = (
            l.area.strip_prefix(PROJECT_AREA_PREFIX),
            l.strand.as_deref(),
        ) else {
            continue;
        };
        let at = format!("log {} ({name})", i + 1);
        if let Some(e) = name_problem(&known, project, name) {
            out.push(format!("{at}: {e}"));
        } else if find(&known, project, name).is_none() {
            if l.open.is_none() && !l.ended {
                out.push(format!("{at}: a new strand says in open what is open"));
            }
            known.push(Strand::new(project, name));
        }
    }
    out
}
