//! Strands: the few open lines of work inside a project. A strand is a name
//! on log lines, not a store of its own: its state is folded from the notes
//! on every read, in the order in which the chats said it. Only a line with
//! `ended`, which carries the person's words, ends one; silence never does.
//! The text is the session's word, not the person's.

use std::collections::BTreeSet;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::note::By;
use crate::notefile::{NoteLog, SessionNote};
use crate::project::{Likeness, PROJECT_AREA_PREFIX, likeness};

/// Whose turn it is when it is the person's.
pub const ME: &str = "me";
/// Untouched for so many days, one without a date is only counted.
pub const FADED_DAYS: i64 = 60;
/// The longest name in `waits_for` and `to`.
const MAX_WHO: usize = 80;

/// What a day is. Only the last two bind anyone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DueIs {
    /// Not said: a target, which replaces no day that binds.
    #[default]
    #[serde(skip)]
    Unsaid,
    /// A target or a wish; said outright, it replaces also a day that binds.
    Proposed,
    /// Agreed with someone.
    Agreed,
    /// Set from outside: a deadline, the day of an exam.
    Set,
}

impl DueIs {
    pub fn is_firm(&self) -> bool {
        matches!(self, DueIs::Agreed | DueIs::Set)
    }

    fn is_target(&self) -> bool {
        !self.is_firm()
    }

    pub(crate) fn is_unsaid(&self) -> bool {
        *self == DueIs::Unsaid
    }
}

/// What an unattended run says is open: a hint until an attended line on a
/// message typed after it was noted says that it is settled, or one on the
/// same message or a later one ends the strand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Hint {
    pub open: String,
    /// The time of the message it rests on.
    pub at: String,
    /// When the run noted it: an answer given before is not about it.
    pub noted: String,
}

impl Hint {
    /// `"Send the form." (night run, 2026-12-20; ask the person)`, with
    /// `earlier` hints of its strand counted, its words cut at `chars`.
    fn text(&self, earlier: usize, chars: usize) -> String {
        let more = match earlier {
            0 => String::new(),
            n => format!("; {n} earlier: project"),
        };
        format!(
            "\"{}\" (night run, {}{more}; ask the person)",
            crate::project::cut(&europenny_facts::one_line(&self.open), chars),
            day(&self.at)
        )
    }
}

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
    /// The day of the message at which `waits_for` got its present name:
    /// neither other work nor the same name again moves it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waits_since: Option<String>,
    /// The day named for it, and what kind of day that is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due: Option<String>,
    #[serde(skip_serializing_if = "DueIs::is_target")]
    pub due_is: DueIs,
    /// What an agreed or set day rests on: the person's words, or the filed
    /// paper that states it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due_rests_on: Option<String>,
    /// Who it is for. That someone waits for it is no promise yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// The time of its newest line, that line's `done` and chat.
    pub last: String,
    pub done: String,
    pub session: String,
    /// The person's words that ended it; `None` while it is live.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended: Option<String>,
    /// The day they said so. Without `ended`: the day they turned down the
    /// last suggestion of an unattended run on a strand that had nothing else.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_on: Option<String>,
    /// What is open is the word of an unattended run: no attended line says.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unattended: bool,
    /// What unattended runs noted as open and nothing has settled, the oldest
    /// first. It changes nothing above.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hints: Vec<Hint>,
    /// No attended line is on it.
    #[serde(skip)]
    night_only: bool,
    /// The newest message that settles the hints noted before it.
    #[serde(skip)]
    settled: String,
    /// The end up to which hints are over: one that new work followed, and
    /// the last one, which can be taken back.
    #[serde(skip)]
    closed: String,
    #[serde(skip)]
    ended_at: String,
}

pub(crate) fn day(t: &str) -> &str {
    t.get(..10).unwrap_or(t)
}

fn date(t: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(day(t), "%Y-%m-%d").ok()
}

/// When a log line was said: the time of the typed message it rests on, so
/// that neither a chat noted late nor one that goes on makes it newer.
pub(crate) fn said_at<'a>(n: &'a SessionNote, l: &'a NoteLog) -> &'a str {
    l.at.as_deref().unwrap_or(&n.ended)
}

/// Whether a line opens its strand: it says what is open, or a day that
/// binds, or whom it is for. A target or whose turn it is does not.
fn opens(l: &NoteLog) -> bool {
    let to = l.to.as_ref().is_some_and(|t| !t.is_empty());
    l.open.is_some() || l.due_is.is_firm() || to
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
            due_is: DueIs::Proposed,
            due_rests_on: None,
            to: None,
            last: String::new(),
            done: String::new(),
            session: String::new(),
            ended: None,
            ended_on: None,
            unattended: false,
            hints: Vec::new(),
            night_only: false,
            settled: String::new(),
            closed: String::new(),
            ended_at: String::new(),
            waits_since: None,
        }
    }

    pub fn is_live(&self) -> bool {
        self.ended_on.is_none()
    }

    /// Whether an attended line settles `h`. An answer covers what was noted
    /// when it was given, never what a run reads out of an older chat later;
    /// an end covers all the matter was until then.
    fn settles(&self, h: &Hint) -> bool {
        let over = !self.is_live() && h.at <= self.ended_at;
        h.noted <= self.settled || h.at <= self.closed || over
    }

    /// Whole days since its newest line.
    pub fn untouched(&self, today: NaiveDate) -> i64 {
        date(&self.last).map_or(0, |d| (today - d).num_days())
    }

    /// Whole days since its turn is the one of `waits_for`.
    fn waited(&self, today: NaiveDate) -> i64 {
        let since = self.waits_since.as_deref().and_then(date);
        since.map_or(0, |d| (today - d).num_days())
    }

    /// Days until the day agreed or set; negative when it has passed. A
    /// target is never late.
    pub fn days_left(&self, today: NaiveDate) -> Option<i64> {
        self.due_is.is_firm().then_some(())?;
        Some((date(self.due.as_deref()?)? - today).num_days())
    }

    pub fn waits_for_me(&self) -> bool {
        self.waits_for.as_deref() == Some(ME)
    }

    /// Too long untouched to be shown as more than a count; not when it is
    /// meant for someone or has a day that binds.
    pub fn faded(&self, today: NaiveDate) -> bool {
        !self.is_promise() && self.untouched(today) > FADED_DAYS
    }

    /// The bracket behind its text: ` [due 2027-01-15, for J. Doe, waits for
    /// me]`, or `target 2027-01-15`; empty when nothing of it is known.
    pub fn tag(&self) -> String {
        let waits = self.waits_for.as_ref().map(|who| match &self.waits_since {
            Some(since) if !self.waits_for_me() => format!("{who} since {since}"),
            _ => who.clone(),
        });
        let parts: Vec<String> = [
            (due_word(self.due_is), &self.due),
            ("for", &self.to),
            ("waits for", &waits),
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

    /// Whether hints are all there is.
    pub fn only_night(&self) -> bool {
        self.night_only && !self.hints.is_empty()
    }

    /// Its hints, a line each and whole, for the project card.
    pub(crate) fn hint_lines(&self) -> impl Iterator<Item = String> {
        let line = |h: &Hint| format!("unconfirmed  {}: {}", self.name, h.text(0, usize::MAX));
        self.hints.iter().map(line)
    }

    fn mark(&self) -> &'static str {
        match self.unattended {
            true => " (noted by an unattended run)",
            false => "",
        }
    }

    /// Whether someone counts on it: a day that binds, or a person it is for.
    fn is_promise(&self) -> bool {
        self.due_is.is_firm() || self.to.is_some()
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
            "{}, {since}: {}{}{}{later}",
            self.name,
            europenny_facts::one_line(self.open.as_deref().unwrap_or("not stated")),
            self.mark(),
            self.tag()
        )
    }

    fn set_due(&mut self, due: Option<String>, is: DueIs, rests_on: Option<String>) {
        (self.due, self.due_is, self.due_rests_on) = (due, is, rests_on);
    }

    /// Takes in a later line.
    fn take(&mut self, l: &NoteLog, at: &str, session: &str) {
        // On an ended strand a line that opens nothing adds to its history
        // and does not wake it.
        let opens = opens(l);
        if l.ended == Some(false) {
            // The end was wrong: all stands as before it.
            (self.ended, self.ended_on) = (None, None);
        }
        if self.ended.is_some() && opens {
            // Woken as new work: nothing agreed before the end holds.
            (self.ended, self.ended_on) = (None, None);
            (self.waits_for, self.waits_since, self.to) = (None, None, None);
            self.closed = self.ended_at.clone();
            self.set_due(None, DueIs::Proposed, None);
        }
        if let Some(o) = &l.open {
            self.open = Some(o.clone());
            self.open_since = Some(day(at).to_string());
        }
        // What a line leaves out stands, so that a date is never lost by
        // silence; an empty value clears it.
        let given = |v: &String| (!v.is_empty()).then(|| v.clone());
        if let Some(who) = &l.waits_for {
            if self.waits_for.as_ref().is_none_or(|w| w != who) {
                self.waits_since = given(who).map(|_| day(at).to_string());
            }
            self.waits_for = given(who);
        }
        if let Some(to) = &l.to {
            self.to = given(to);
        }
        if l.hint_settled {
            self.settled = at.to_string();
        }
        match l.due.as_deref() {
            None => {}
            Some("") => self.set_due(None, DueIs::Proposed, None),
            // A target beside a day that binds changes nothing, unless the
            // line says outright that the day is only proposed.
            Some(_) if self.due_is.is_firm() && l.due_is.is_unsaid() => {}
            Some(d) if l.due_is.is_firm() => {
                let on = l.quote.as_ref().or(l.source.as_ref()).cloned();
                self.set_due(Some(d.to_string()), l.due_is, on);
            }
            Some(d) => self.set_due(Some(d.to_string()), DueIs::Proposed, None),
        }
        if l.ended == Some(true) {
            self.ended = Some(l.quote.clone().unwrap_or_default());
            self.ended_on = Some(day(at).to_string());
            self.ended_at = at.to_string();
        }
        self.last = at.to_string();
        self.done = l.done.clone();
        self.session = session.to_string();
    }
}

/// Every strand of every project in `notes`, live and ended, by project and
/// name. The order in which the notes were written does not matter: a line
/// counts from when its chat said it; at one time the chats go by their id, and
/// the lines of one chat by message, then as its file has them. A line of an
/// unattended run is a hint: it says what is open where no attended line does,
/// stands beside the state until one says that it is settled, and changes nothing else.
/// A strand that rests on hints alone is over when all of them are settled.
pub fn strands<'a>(notes: impl IntoIterator<Item = &'a SessionNote>) -> Vec<Strand> {
    strands_without(notes, &TakenBack::new())
}

/// Messages the person took back: session and time.
pub(crate) type TakenBack = BTreeSet<(String, String)>;

/// Whether the message a line rests on was taken back.
pub(crate) fn is_gone(gone: &TakenBack, n: &SessionNote, l: &NoteLog) -> bool {
    let at = |at: &String| gone.contains(&(n.session.clone(), at.clone()));
    !gone.is_empty() && l.at.as_ref().is_some_and(at)
}

/// [`strands`] without the lines that rest on a message in `gone`: each
/// stands as the other lines leave it, and one without another line is none.
pub(crate) fn strands_without<'a>(
    notes: impl IntoIterator<Item = &'a SessionNote>,
    gone: &TakenBack,
) -> Vec<Strand> {
    let mut lines: Vec<Line> = notes
        .into_iter()
        .flat_map(|n| n.log.iter().map(move |l| (n, l)))
        .filter_map(|(n, l)| {
            let project = l.area.strip_prefix(PROJECT_AREA_PREFIX)?;
            Some((n, l, project, l.strand.as_deref()?))
        })
        .filter(|(n, l, ..)| !is_gone(gone, n, l))
        .collect();
    // Never by the time of noting. Stable: the lines on one message keep the
    // order of the file.
    lines.sort_by(|(a, x, ..), (b, y, ..)| {
        (said_at(a, x), &a.session, x.position).cmp(&(said_at(b, y), &b.session, y.position))
    });
    let mut out = fold(lines.iter().filter(|x| !x.1.unattended));
    for hint in fold(lines.iter().filter(|x| x.1.unattended)) {
        let unattended = true;
        let known = out
            .iter_mut()
            .find(|s| s.project == hint.project && s.name == hint.name);
        let hints: Vec<Hint> = lines
            .iter()
            .filter(|(_, l, project, name)| {
                l.unattended && (*project, *name) == (hint.project.as_str(), hint.name.as_str())
            })
            .filter_map(|(n, l, ..)| {
                Some(Hint {
                    open: l.open.clone()?,
                    at: said_at(n, l).to_string(),
                    noted: n.noted.clone(),
                })
            })
            .filter(|h| known.as_ref().is_none_or(|s| !s.settles(h)))
            .collect();
        let Some(s) = known else {
            out.push(Strand {
                unattended,
                hints,
                night_only: true,
                ..hint
            });
            continue;
        };
        if s.open.is_none() && hint.open.is_some() {
            // What the person's lines say beside it (a day, a name, an end)
            // is about what was suggested. Without any, only a suggestion
            // nobody has answered is open.
            let bare = s.is_live() && [&s.waits_for, &s.due, &s.to].iter().all(|x| x.is_none());
            (s.open, s.open_since, s.unattended) = (hint.open, hint.open_since, unattended);
            match hints.last() {
                Some(h) if bare => {
                    (s.open, s.open_since) = (Some(h.open.clone()), Some(day(&h.at).to_string()));
                }
                None if bare => {
                    // Over by an older end, not by an answer: its last line.
                    let on = [&s.settled, &s.last].into_iter().find(|t| !t.is_empty());
                    s.ended_on = on.map(|t| day(t).to_string());
                }
                _ => {}
            }
        }
        s.hints = hints;
    }
    out.sort_by(|a, b| (&a.project, &a.name).cmp(&(&b.project, &b.name)));
    out
}

/// A strand's line with its note, project and name.
type Line<'a> = (&'a SessionNote, &'a NoteLog, &'a str, &'a str);

/// The strands the ordered `lines` leave.
fn fold<'a>(lines: impl Iterator<Item = &'a Line<'a>>) -> Vec<Strand> {
    let mut out: Vec<Strand> = Vec::new();
    for (n, l, project, name) in lines {
        let i = match out
            .iter()
            .position(|s| s.project == *project && s.name == *name)
        {
            Some(i) => i,
            None => {
                out.push(Strand::new(project, name));
                out.len() - 1
            }
        };
        out[i].take(l, said_at(n, l), &n.session);
    }
    out
}

/// How a day is named: only one that binds is due.
pub(crate) fn due_word(is: DueIs) -> &'static str {
    if is.is_firm() { "due" } else { "target" }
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
        "the strand `{name}` resembles `{}` of {project} ({}). Is it the same matter? Then use that name; if not, one that differs in more than a few letters",
        like.name,
        if like.is_live() { "live" } else { "ended" }
    ))
}

/// The strand `name` of `project`.
fn find<'a>(all: &'a [Strand], project: &str, name: &str) -> Option<&'a Strand> {
    all.iter().find(|s| s.project == project && s.name == name)
}

/// What a note's answer says about the strands its lines `noted` belong to:
/// how each stands now, and what it had and has no longer. `before` and
/// `after` are the strands before and after the note, `projects` the
/// registry. When the note opened a strand, one line asks the assistant to
/// look into the other projects. A pure decision.
pub(crate) fn told(
    before: &[Strand],
    after: &[Strand],
    noted: &[NoteLog],
    projects: &[crate::project::Project],
    by: By,
) -> Vec<String> {
    let mut out: Vec<(&str, &str, String)> = Vec::new();
    let mut new: Vec<&str> = Vec::new();
    for l in noted {
        let (Some(project), Some(name)) = (
            l.area.strip_prefix(PROJECT_AREA_PREFIX),
            l.strand.as_deref(),
        ) else {
            continue;
        };
        let Some(now) = find(after, project, name) else {
            continue;
        };
        // Several lines of one strand: said once.
        if out.iter().any(|(p, n, _)| (*p, *n) == (project, name)) {
            continue;
        }
        let was = find(before, project, name);
        if was.is_none() && now.is_live() {
            new.push(name);
        }
        let counts = noted.iter().any(|x| {
            x.strand.as_deref() == Some(name)
                && x.area == l.area
                && x.at.as_deref() == Some(now.last.as_str())
        });
        let state = match (&now.ended, was.and_then(|w| w.ended.as_ref())) {
            (Some(q), _) => format!("{name} ended: \"{q}\""),
            _ if !now.is_live() => format!(
                "{name} closed: nothing is open in it, it rested on a night run's suggestion alone (if there is something to do: a line with open)"
            ),
            (None, Some(q)) => format!("{} (open again; it had ended: \"{q}\")", now.line()),
            (None, None) => now.line(),
        };
        let older = if by == By::Unattended && !now.night_only {
            "; this line is a hint: it changes nothing on a strand the person's chats noted, and what it says is open is shown as unconfirmed until it is settled"
        } else if counts {
            ""
        } else {
            "; this note's line is older than the newest one, which counts"
        };
        let lost: Vec<String> = was
            .iter()
            .flat_map(|w| {
                // The same day, but it does not bind any more.
                let binds = !w.due_is.is_firm() || now.due_is.is_firm();
                [
                    (
                        due_word(w.due_is),
                        &w.due,
                        if binds { &now.due } else { &None },
                    ),
                    ("for", &w.to, &now.to),
                    ("waits for", &w.waits_for, &now.waits_for),
                ]
            })
            .filter(|(_, was, now)| was != now)
            .filter_map(|(what, was, _)| Some(format!("{what} {}", was.as_deref()?)))
            .collect();
        let lost = match lost.is_empty() {
            true => String::new(),
            false => format!(
                "; no longer: {} (give it again if it still holds)",
                lost.join(", ")
            ),
        };
        // What a night run noted stays until a line says that it is settled:
        // so every attended note on the strand is told of it.
        let words = |hints: Vec<&Hint>| {
            let words = hints.iter().map(|h| h.text(0, usize::MAX));
            words.collect::<Vec<_>>().join(", ")
        };
        let gone = |h: &&Hint| !now.hints.contains(h);
        let gone: Vec<&Hint> = was.iter().flat_map(|w| &w.hints).filter(gone).collect();
        let says = noted
            .iter()
            .any(|x| x.strand.as_deref() == Some(name) && x.area == l.area && x.hint_settled);
        let mut hints = match (gone.is_empty(), says) {
            (false, _) => format!("; settles what a night run noted: {}", words(gone)),
            (true, true) => {
                "; hint_settled: no hint was noted before this message, so it settles none".into()
            }
            (true, false) => String::new(),
        };
        if let Some(newest) = now
            .hints
            .iter()
            .max_by_key(|h| &h.noted)
            .filter(|_| by == By::Full)
        {
            hints.push_str(&format!(
                "; not confirmed: {}. Ask, then give a line with hint_settled = true on their answer, a message typed after {}: with the new due, to or open if it holds, with done alone if not",
                words(now.hints.iter().collect()),
                newest.noted
            ));
        }
        // An end is kept also before its opening: the queue gives the newest
        // chat first. The name may be wrong as well.
        let unopened = match was {
            None if !now.is_live() && now.open.is_none() => {
                let of = |s: &&Strand| s.project == project && s.is_live();
                let live: Vec<&str> = after.iter().filter(of).map(|s| s.name.as_str()).collect();
                let live = match live.is_empty() {
                    true => "none".to_string(),
                    false => live.join(", "),
                };
                format!(
                    "; warning: no line opened it so far; live in {project}: {live}. If it is one of these, end that one"
                )
            }
            _ => String::new(),
        };
        // The words beside the day, so that a wrong reading is seen.
        let binds = noted
            .iter()
            .any(|x| x.strand.as_deref() == Some(name) && x.area == l.area && x.due_is.is_firm());
        let rests = match &now.due_rests_on {
            Some(q) if binds && now.is_live() => format!(
                "; the day rests on \"{q}\" (if it was not agreed or set: one line with due_is = \"proposed\" makes it a target, one with due = \"\" takes it back)"
            ),
            _ => String::new(),
        };
        let silent = projects
            .iter()
            .find(|p| p.slug == project && p.state != crate::project::ProjectState::Active)
            .filter(|_| now.is_live())
            .map_or(String::new(), |p| {
                format!(
                    "; {project} is {}: nothing in it shows among what matters now",
                    p.state.as_str()
                )
            });
        out.push((
            project,
            name,
            format!("strand {project} / {state}{older}{lost}{hints}{unopened}{silent}{rests}"),
        ));
    }
    let mut out: Vec<String> = out.into_iter().map(|(_, _, line)| line).collect();
    // The program supplies the moment, the assistant the words: it knows
    // that two names mean one problem, a comparison of words does not.
    if !new.is_empty() && projects.len() > 1 && by == By::Full {
        out.push(format!(
            "new: {}. Search the other projects by problem, technique and product (search, several wordings); tell the person at most one real hit, with its source and what was done, else say nothing",
            new.join(", ")
        ));
    }
    out
}

/// Checks the strand fields of one log line that need no file. A pure
/// decision.
pub(crate) fn line_problems(l: &crate::note::LogDraft) -> Vec<String> {
    let mut p = Vec::new();
    let Some(name) = &l.strand else {
        if l.ended.is_some()
            || l.position.is_some()
            || !l.due_is.is_unsaid()
            || l.hint_settled
            || [&l.waits_for, &l.due, &l.to, &l.source, &l.quote]
                .iter()
                .any(|x| x.is_some())
        {
            p.push(
                "position, waits_for, due, due_is, to, source, ended, hint_settled and quote go with a strand"
                    .into(),
            );
        }
        return p;
    };
    p.extend(crate::names::topic_problem(name).map(|e| e.replace("the topic", "the strand")));
    if !l.area.starts_with(PROJECT_AREA_PREFIX) {
        p.push("a strand belongs to a project (area projects/<slug>)".into());
    }
    if l.position.is_none() {
        p.push("a strand's line needs position: the typed message it rests on, or the one that led to the work".into());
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
            "due is a day YYYY-MM-DD: a target, or with due_is one agreed with someone or set from outside".into(),
        );
    }
    let ends = l.ended == Some(true);
    if ends {
        if l.open.is_some() || l.waits_for.is_some() || l.due.is_some() || l.to.is_some() {
            p.push("ended goes without open, waits_for, due and to".into());
        }
        if l.quote.is_none() {
            p.push("ended needs quote: the person's typed words that it is done or dropped".into());
        }
    }
    let firm = l.due_is.is_firm();
    if !l.due_is.is_unsaid() && l.due.as_deref().is_none_or(|d| d.trim().is_empty()) {
        p.push("due_is goes with due".into());
    }
    if firm && l.quote.is_none() && l.source.is_none() {
        p.push("due_is agreed or set needs quote, the person's words at position that say so, or source, the filed paper that states the day; without either it is a target: leave due_is out".into());
    }
    if l.quote.is_some() && !ends && !firm {
        p.push("quote goes with ended, or with due_is agreed or set".into());
    }
    if l.source.is_some() && !firm {
        p.push("source goes with due_is agreed or set".into());
    }
    p
}

/// Why the typed message `position` cannot carry a strand's line: `m` is that
/// message of the part read, `after` the last one the earlier notes cover; a
/// run of the full profile may give a line for an earlier one, which counts
/// as old as it is. The time of the message when it can. A pure decision.
pub(crate) fn line_time(
    m: Option<&crate::transcript::TypedMessage>,
    position: usize,
    after: usize,
    by: By,
) -> Result<String, String> {
    let m = m.ok_or_else(|| {
        format!("there is no typed message at position {position} in the part read")
    })?;
    if m.taken_back {
        return Err(format!(
            "message {position} was taken back by the person: nothing rests on it"
        ));
    }
    if position <= after && by == By::Unattended {
        return Err(format!(
            "message {position} was noted before (up to message {after}): a line rests on a message after it"
        ));
    }
    m.time.clone().ok_or_else(|| {
        format!("message {position} has no time, so the line cannot be ordered: note it without a strand")
    })
}

/// Why a re-read, which replaces the lines of `session`, may not leave out
/// the strands they are on: those would be gone without a word. A pure
/// decision.
pub(crate) fn left_out(
    notes: &[SessionNote],
    session: &str,
    gone: &TakenBack,
    logs: &[crate::note::LogDraft],
) -> Option<String> {
    let mut names: BTreeSet<(&str, &str)> = notes
        .iter()
        .filter(|n| n.session == session)
        .flat_map(|n| n.log.iter().filter(|l| !is_gone(gone, n, l)))
        .filter_map(|l| Some((l.area.as_str(), l.strand.as_deref()?)))
        .collect();
    for l in logs {
        names.remove(&(l.area.as_str(), l.strand.as_deref().unwrap_or("")));
    }
    let names: Vec<String> = names.iter().map(|(a, s)| format!("{s} ({a})")).collect();
    (!names.is_empty()).then(|| {
        format!(
            "reread replaces this session's lines, and the note leaves out the strands {}: they would be lost. Give a line for each, as it stands: position, done and open, or ended with quote",
            names.join(", ")
        )
    })
}

/// Whether an attended line of `notes` opens the strand `name` of `area` at
/// the very time `at`: words of that time cannot be told to end it. A pure
/// decision.
pub(crate) fn opened_at<'a>(
    notes: impl IntoIterator<Item = &'a SessionNote>,
    gone: &TakenBack,
    (area, name): (&str, &str),
    at: &str,
) -> bool {
    notes.into_iter().any(|n| {
        n.log.iter().any(|l| {
            l.area == area
                && l.strand.as_deref() == Some(name)
                && l.at.as_deref() == Some(at)
                && opens(l)
                && !l.unattended
                && !is_gone(gone, n, l)
        })
    })
}

/// How to note a message that ends a piece of work and names the next.
pub(crate) const END_AND_OPEN: &str = "when one message ends a piece of work and names the next, give one line without ended: open = the new work, due = \"\" and to = \"\" (or the new ones), so that the old day and person do not stand";

/// The word in a quote that says that something is not over, or that the
/// person is not sure of it, as it is written folded. Not "not" or "today": plain ends hold them as often. A
/// pure decision.
pub(crate) fn part_word(quote: &str) -> Option<&'static str> {
    const WORDS: [&str; 13] = [
        "yet",
        "still",
        "partly",
        "almost",
        "noch",
        "fast",
        "teilweise",
        "maybe",
        "probably",
        "perhaps",
        "vielleicht",
        "wahrscheinlich",
        "vermutlich",
    ];
    const PAIRS: [&str; 11] = [
        "for today",
        "fuer heute",
        "i think",
        "i guess",
        "i believe",
        "ich glaube",
        "glaube ich",
        "glaub ich",
        "ich glaub",
        "ich denke",
        "denke ich",
    ];
    let folded = europenny_facts::matching::fold(quote);
    let words: Vec<&str> = folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let text = format!(" {} ", words.join(" "));
    let found = |w: &&str| text.contains(&format!(" {w} "));
    WORDS.into_iter().chain(PAIRS).find(found)
}

/// What an unattended run may not give a strand: the fields to leave out. A
/// pure decision.
pub(crate) fn unattended_problem(l: &crate::note::LogDraft) -> Option<String> {
    let given: Vec<&str> = [
        ("waits_for", l.waits_for.is_some()),
        ("due", l.due.is_some()),
        ("due_is", !l.due_is.is_unsaid()),
        ("source", l.source.is_some()),
        ("to", l.to.is_some()),
        ("ended", l.ended.is_some()),
        ("hint_settled", l.hint_settled),
        ("quote", l.quote.is_some()),
    ]
    .into_iter()
    .filter_map(|(f, given)| given.then_some(f))
    .collect();
    (!given.is_empty()).then(|| {
        format!(
            "an unattended run gives a strand only position, done and open: leave out {}; a day, a name or an end goes as words into open",
            given.join(", ")
        )
    })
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
            if l.open.is_none() && l.ended != Some(true) {
                out.push(format!("{at}: a new strand says in open what is open"));
            }
            known.push(Strand::new(project, name));
        }
    }
    out
}

/// An agreed day this near is due now.
const DUE_DAYS: i64 = 7;
/// Someone else is asked again after so many days.
const CHASE_DAYS: i64 = 14;
/// Most lines of the view over all projects, and of one project in it. What
/// is overdue is always shown.
const NOW_LINES: usize = 7;
const NOW_PER_PROJECT: usize = 3;
/// The longest text of a line in that view.
const NOW_CHARS: usize = 110;

/// Why a strand matters now, in the fixed order of the view, then the kinds
/// that are only counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Matters {
    /// The agreed day has passed.
    Overdue,
    /// Agreed for one of the next [`DUE_DAYS`] days.
    Due,
    /// Meant for someone and nobody else's turn, without a day that binds.
    Awaited,
    /// Noted by an unattended run only: a [`Hint`], beside its strand's own
    /// kind.
    Unconfirmed,
    /// The person's turn, whatever else.
    Yours,
    /// Someone else's turn for more than [`CHASE_DAYS`] days, whatever was
    /// done meanwhile.
    Chase,
    /// Agreed for a later day and not the person's turn.
    Later,
    /// Someone else's turn, asked not long ago.
    Waiting,
    /// Without a day and untouched for more than [`FADED_DAYS`] days.
    Faded,
    /// Everything else.
    Moving,
}

impl Matters {
    /// The kind of a live strand on `today`. A pure decision.
    pub fn of(s: &Strand, today: NaiveDate) -> Matters {
        let left = s.days_left(today);
        let other = s.waits_for.is_some() && !s.waits_for_me();
        match left {
            Some(d) if d < 0 => Matters::Overdue,
            Some(d) if d <= DUE_DAYS => Matters::Due,
            None if s.to.is_some() && !other => Matters::Awaited,
            None if s.faded(today) => Matters::Faded,
            _ if s.waits_for_me() => Matters::Yours,
            _ if other && s.waited(today) > CHASE_DAYS => Matters::Chase,
            Some(_) => Matters::Later,
            None if other => Matters::Waiting,
            None => Matters::Moving,
        }
    }

    /// How the ones not shown are counted.
    fn counted(self) -> String {
        match self {
            Matters::Overdue => "overdue".into(),
            Matters::Due => format!("due within {DUE_DAYS} days"),
            Matters::Awaited => "meant for someone, no day agreed".into(),
            Matters::Unconfirmed => "noted by a night run, unconfirmed".into(),
            Matters::Chase => format!("waiting for others over {CHASE_DAYS} days"),
            Matters::Yours => "waiting for the person".into(),
            Matters::Later => "due later".into(),
            Matters::Waiting => format!("waiting for others up to {CHASE_DAYS} days"),
            Matters::Faded => format!("untouched over {FADED_DAYS} days"),
            Matters::Moving => "moving".into(),
        }
    }
}

/// One line of [`Now`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NowLine {
    pub why: Matters,
    /// Days overdue, until the day, since it is open, or untouched.
    pub days: i64,
    #[serde(flatten)]
    pub strand: Strand,
}

impl NowLine {
    /// `overdue 3 days  birch / audit-export: Send the spec, for Jo [me]`.
    pub fn line(&self) -> String {
        let s = &self.strand;
        let n = self.days;
        if let (Matters::Unconfirmed, Some(h)) = (self.why, s.hints.last()) {
            let text = h.text(s.hints.len() - 1, NOW_CHARS);
            return format!("unconfirmed  {} / {}: {text}", s.project, s.name);
        }
        let days = if n == 1 { "day" } else { "days" };
        let why = match self.why {
            Matters::Overdue => format!("overdue {n} {days}"),
            Matters::Due => format!("due {}", s.due.as_deref().unwrap_or_default()),
            Matters::Awaited => "awaited".into(),
            Matters::Chase => "chase".into(),
            _ => "yours".into(),
        };
        let mut turn: Vec<String> = Vec::new();
        match s.waits_for.as_deref() {
            Some(ME) => turn.push(ME.into()),
            Some(who) => turn.push(format!("waits for {who}")),
            None => {}
        }
        match self.why {
            Matters::Overdue | Matters::Due => {}
            Matters::Awaited => turn.push(format!(
                "since {}",
                s.open_since.as_deref().unwrap_or(day(&s.last))
            )),
            _ => turn.push(format!("{n} {days}")),
        }
        if matches!(self.why, Matters::Yours | Matters::Chase)
            && let Some(d) = s.due.as_ref().filter(|_| s.due_is.is_firm())
        {
            turn.push(format!("due {d}"));
        }
        format!(
            "{why}  {} / {}: {}{}{}{}",
            s.project,
            s.name,
            crate::project::cut(s.open.as_deref().unwrap_or("not stated"), NOW_CHARS),
            s.mark(),
            s.to.as_ref()
                .map_or(String::new(), |t| format!(", for {t}")),
            if turn.is_empty() {
                String::new()
            } else {
                format!(" [{}]", turn.join(", "))
            }
        )
    }
}

/// What matters now over all active projects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Now {
    pub live: usize,
    pub lines: Vec<NowLine>,
    /// The live strands not shown, counted by kind.
    pub not_shown: Vec<(Matters, usize)>,
    /// Open lines without a strand on the cards of the same projects.
    pub without_strand: usize,
}

/// The view over the live strands of `projects` on `today`: in the fixed
/// order of [`Matters`], but a promise before what is only the person's turn,
/// within a kind the longest first; at most
/// [`NOW_LINES`] and [`NOW_PER_PROJECT`] a project, what is overdue always.
/// `None` without a live strand or a hint. A pure decision: nothing is weighed, and
/// nothing is closed.
pub fn now_view(all: &[Strand], projects: &[&str], today: NaiveDate) -> Option<Now> {
    let mut lines: Vec<NowLine> = all
        .iter()
        .filter(|s| s.is_live() && !s.only_night() && projects.contains(&s.project.as_str()))
        .map(|s| {
            let why = Matters::of(s, today);
            let days = match why {
                Matters::Overdue => -s.days_left(today).unwrap_or(0),
                Matters::Due | Matters::Later => s.days_left(today).unwrap_or(0),
                Matters::Awaited => s
                    .open_since
                    .as_deref()
                    .and_then(date)
                    .map_or(0, |d| (today - d).num_days()),
                Matters::Chase => s.waited(today),
                _ => s.untouched(today),
            };
            NowLine {
                why,
                days,
                strand: s.clone(),
            }
        })
        .collect();
    let mut live = lines.len();
    for s in all
        .iter()
        .filter(|s| projects.contains(&s.project.as_str()))
    {
        let Some(h) = s.hints.last() else { continue };
        live += usize::from(s.only_night());
        lines.push(NowLine {
            why: Matters::Unconfirmed,
            days: date(&h.at).map_or(0, |d| (today - d).num_days()),
            strand: s.clone(),
        });
    }
    if lines.is_empty() {
        return None;
    }
    // An agreed day: the nearest first. Anything else: the longest first.
    lines.sort_by_key(|l| {
        let first = match l.why {
            Matters::Due | Matters::Later => l.days,
            _ => -l.days,
        };
        let promise = l.why <= Matters::Unconfirmed || l.strand.is_promise();
        (l.why > Matters::Chase, !promise, l.why, first)
    });
    let mut shown: Vec<NowLine> = Vec::new();
    let mut not_shown: Vec<(Matters, usize)> = Vec::new();
    for l in lines {
        let of_project = shown
            .iter()
            .filter(|x| x.strand.project == l.strand.project);
        let room = shown.len() < NOW_LINES && of_project.count() < NOW_PER_PROJECT;
        if l.why == Matters::Overdue || (l.why <= Matters::Chase && room) {
            shown.push(l);
        } else if let Some(n) = not_shown.iter_mut().find(|n| n.0 == l.why) {
            n.1 += 1;
        } else {
            not_shown.push((l.why, 1));
        }
    }
    not_shown.sort();
    Some(Now {
        live,
        lines: shown,
        not_shown,
        without_strand: 0,
    })
}

impl Now {
    pub fn render_text(&self) -> String {
        // A strand may have two lines, its own and a hint; an ended one a hint.
        let live = self.lines.iter().map(|l| &l.strand);
        let live = live.filter(|s| s.is_live());
        let shown: BTreeSet<(&str, &str)> = live
            .map(|s| (s.project.as_str(), s.name.as_str()))
            .collect();
        let mut s = format!(
            "now ({} of {} live strands; the sessions' words):\n",
            shown.len(),
            self.live
        );
        for l in &self.lines {
            s.push_str(&format!("  {}\n", l.line()));
        }
        let mut rest: Vec<String> = self
            .not_shown
            .iter()
            .map(|(why, n)| format!("{n} {}", why.counted()))
            .collect();
        if self.without_strand > 0 {
            rest.push(format!(
                "{} open lines without a strand (project)",
                self.without_strand
            ));
        }
        if !rest.is_empty() {
            s.push_str(&format!("not shown: {}\n", rest.join(", ")));
        }
        s.push_str("dates on papers are not in it: deadlines\n");
        s
    }
}
