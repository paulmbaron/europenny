//! The net under what the person hands over: the documents they gave a chat
//! that are not described or filed, so that none is lost silently. Named with
//! the message that hands them over ([`with_message`]) and in the answers of
//! `session_note` and `session_digest` for that chat, listed by `index_todo`;
//! the overview says how many.
//!
//! The chats keep the list ([`europenny_sessions::handed_waiting`]). Whether
//! europenny has a document already is decided here, after a sweep and a
//! note ([`settle_handed_over`]); every answer only reads the list and looks
//! whether the files are there. A run without the person is told nothing: it
//! cannot take one in.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, Utc};
use europenny_intake::{HeldCheck, IndexTodo, Standing};
use europenny_sessions::{
    Disk, Handed, Waiting, done_since, handed_in_prompt, handed_waiting, normal_path, parent,
    settle_handed, started_by_program, take_off,
};

use crate::context::{Ctx, Settings, ToolProfile};
use crate::sessions::{DISK, skipped};
use crate::text::one_line;

/// The most named where one chat is concerned.
const NAMED: usize = 3;

/// How many of them are open and how many not compared.
fn counts(w: &Waiting) -> (usize, usize) {
    let open = |h: &&Handed| h.standing == Standing::Open;
    let n = w.files.iter().filter(open).count();
    (n, w.files.len() - n)
}

/// `3 handed-over documents not described yet`, with why there may be more;
/// `None` when there is nothing to say.
fn counted(w: &Waiting) -> Option<String> {
    let (n, not_compared) = counts(w);
    let mut why = Vec::new();
    if not_compared > 0 {
        why.push(format!("{not_compared} not compared"));
    }
    if w.chats_left > 0 {
        let s = if w.chats_left == 1 { "" } else { "s" };
        why.push(format!("{} chat{s} not read yet", w.chats_left));
    }
    let s = if n == 1 { "" } else { "s" };
    let open = format!("{n} handed-over document{s} not described yet");
    match (n, why.join(", ")) {
        (0, why) if why.is_empty() => None,
        (0, why) => Some(format!("list of handed-over documents incomplete: {why}")),
        (_, why) if why.is_empty() => Some(open),
        (_, why) => Some(format!("{open}; list incomplete: {why}")),
    }
}

/// At most [`NAMED`] of `paths`, then a count, `more` behind it.
fn named<'a>(paths: impl Iterator<Item = &'a String>, more: &str) -> String {
    let all: Vec<&String> = paths.collect();
    let first: Vec<String> = all.iter().take(NAMED).map(|p| one_line(p)).collect();
    let rest = match all.len() - first.len() {
        0 => String::new(),
        n => format!(" and {n} more{more}"),
    };
    first.join(", ") + &rest
}

/// The line for the chat they were handed over in: a statement.
fn line(w: &Waiting) -> Option<String> {
    let (open, not_compared) = counts(w);
    let mut parts: Vec<String> = Vec::new();
    if open > 0 {
        let files = w.files.iter().filter(|h| h.standing == Standing::Open);
        let files = named(files.map(|h| &h.path), " (index_todo)");
        parts.push(format!("not described yet: {files}"));
    }
    if not_compared > 0 {
        parts.push(format!("{not_compared} not compared (index_todo)"));
    }
    (!parts.is_empty()).then(|| format!("handed over in this chat and {}", parts.join("; ")))
}

/// The list for `index_todo`: at most `most`, each with the day, the chat
/// and, where it is not compared, why; empty when there is nothing to say.
pub fn waiting_text(w: &Waiting, most: usize) -> String {
    let Some(head) = counted(w) else {
        return String::new();
    };
    let mut s = format!("{head}\n");
    for h in w.files.iter().take(most) {
        let _ = writeln!(
            s,
            "  {} ({}, chat {}{})",
            one_line(&h.path),
            h.at.format("%Y-%m-%d"),
            h.session.get(..8).unwrap_or(&h.session),
            h.standing
                .not_compared()
                .map_or_else(String::new, |why| format!("; {why}"))
        );
    }
    let more = w.files.len().saturating_sub(most);
    if more > 0 {
        let _ = writeln!(s, "  ... {more} more");
    }
    s
}

/// The list as it stands, in the chat `session` only when one is given,
/// without the files that are not there now. Nothing in a run without the
/// person.
fn waiting_in(s: &Settings, session: Option<&str>) -> Result<Waiting, String> {
    if s.profile == ToolProfile::Unattended || s.reading_run {
        return Ok(Waiting::default());
    }
    let mut w = handed_waiting(&s.data_dir, session, Utc::now()).map_err(|e| e.to_string())?;
    let mut disk = Disk::new(DISK);
    w.files
        .retain(|h| h.standing == Standing::NoDrive || disk.exists(&h.path) != Some(false));
    Ok(w)
}

/// The list that goes with `todo`: none for one top-level folder, since what
/// comes into chats from anywhere is of no folder. One that cannot be read
/// is a warning of `todo`.
pub fn beside(todo: &mut IndexTodo, s: &Settings) -> Waiting {
    if todo.root.is_some() {
        return Waiting::default();
    }
    waiting_in(s, None).unwrap_or_else(|e| {
        let why = format!("the list of documents handed over cannot be read: {e}");
        todo.warnings.push(why);
        Waiting::default()
    })
}

/// The overview's line about them; `None` when there is nothing to say.
pub(crate) fn overview_line(ctx: &Ctx<'_>) -> Option<String> {
    match waiting_in(ctx.settings, None) {
        Ok(w) => counted(&w).map(|c| format!("chats: {c} (index_todo)")),
        Err(e) => Some(format!(
            "chats: the list of documents handed over cannot be read: {}",
            one_line(&e)
        )),
    }
}

/// What the answer about one chat says of the documents handed over in it:
/// the line and, for JSON, the list. `None` when there is nothing to say.
pub(crate) fn of_chat(ctx: &Ctx<'_>, session: &str) -> Option<(String, Waiting)> {
    let w = waiting_in(ctx.settings, Some(session)).ok()?;
    Some((line(&w)?, Waiting { chats_left: 0, ..w }))
}

/// What the assistant is told with a message in which the person hands over
/// documents without an entry, for the hook that runs when they send it
/// (`input`, its JSON); `None` when there is nothing to say, and in a chat
/// a program runs (by the variables `var`). By the path alone: what is filed
/// from there or described under another one the check finds. Reads only, and
/// tells only paths the person typed in this very message, which is why it
/// may say what to do.
pub fn with_message(
    data: &Path,
    input: &[u8],
    var: impl Fn(&str) -> Option<OsString>,
) -> Option<String> {
    if started_by_program(var) {
        return None;
    }
    let mut paths = handed_in_prompt(data, input)?;
    // Imported, filed or found to need nothing, and not changed since.
    paths.retain(|p| {
        let changed = std::fs::metadata(p).and_then(|m| m.modified());
        let changed = changed.map(DateTime::<Utc>::from).ok();
        !done_since(data, p)
            .zip(changed)
            .is_some_and(|(done, changed)| changed <= done)
    });
    let found = compared(&Settings::new(data), None, &paths, DISK).ok()?;
    let mut found = found.into_iter();
    paths.retain(|_| found.next() == Some(Standing::Open));
    (!paths.is_empty()).then(|| {
        format!(
            "europenny: handed over in this message, with no entry under this path: {}. Once read, it goes in this turn, before you answer, also when the question is about something else: index_guide, a formal paper intake_guide. Not if it is filed already (the check says so) or only input for a job (to convert, say).",
            named(paths.iter(), "")
        )
    })
}

/// `path` (relative to the data folder, or absolute) is described, filed or
/// imported now. When this fails the next [`settle_handed_over`] finds what
/// has an entry; what has none (`always`) is kept in mind ([`take_off`]).
pub fn described(data: &Path, path: &str, always: bool) {
    let whole = if europenny_facts::is_outside(path) {
        path.to_string()
    } else {
        data.join(path).to_string_lossy().into_owned()
    };
    let _ = take_off(data, &whole, always);
}

/// Compare what waits with what europenny has, after a sweep or a note, and
/// store it. Left out for good are temporary folders, the files of a git
/// repository outside the data folder, and what no entry may describe. What
/// a disk did not answer for stays as it was, and the answers say that the
/// list is incomplete. Nothing in a run without the person.
pub fn settle_handed_over(ctx: &Ctx<'_>) -> Result<(), String> {
    settle_within(ctx, DISK)
}

/// [`settle_handed_over`] with this much time for the disk.
pub(crate) fn settle_within(ctx: &Ctx<'_>, time: Duration) -> Result<(), String> {
    let data = &ctx.settings.data_dir;
    if !ctx.settings.intake().person_present {
        return Ok(());
    }
    let now = DateTime::parse_from_rfc3339(&ctx.now).map_or_else(|_| Utc::now(), |t| t.to_utc());
    let mut files = handed_waiting(data, None, now)
        .map_err(|e| e.to_string())?
        .files;
    if files.is_empty() {
        return Ok(());
    }
    let paths: Vec<String> = files.iter().map(|h| h.path.clone()).collect();
    let mut found = compared(ctx.settings, Some(ctx), &paths, time)?.into_iter();
    files.retain_mut(|h| {
        let before = h.standing;
        h.standing = found.next().unwrap_or(before);
        h.standing != before && h.standing != Standing::New
    });
    settle_handed(data, &files).map_err(|e| e.to_string())
}

/// How the documents at `paths` stand, with the record of `ctx` or, without
/// it, by the path alone.
fn compared(
    s: &Settings,
    ctx: Option<&Ctx<'_>>,
    paths: &[String],
    time: Duration,
) -> Result<Vec<Standing>, String> {
    let skip = skipped(&[]);
    let data = normal_path(&s.data_dir.to_string_lossy(), "");
    let ours = |p: &str| {
        data.as_deref().is_some_and(|d| {
            let head = p.get(..d.len());
            head.is_some_and(|h| h.eq_ignore_ascii_case(d)) && p[d.len()..].starts_with('/')
        })
    };
    let mut out = vec![Standing::Done; paths.len()];
    // First what costs nothing: only the rest is looked up and compared.
    let mut left: Vec<usize> = (0..paths.len())
        .filter(|i| !skip.holds(&paths[*i]))
        .collect();
    let mut disk = Disk::new(time);
    left.retain(|&i| {
        let answered = disk.exists(&paths[i]).is_some();
        if !answered && disk.gave_up() {
            out[i] = Standing::New;
        }
        answered
    });
    let outside = left.iter().map(|i| &paths[*i]).filter(|p| !ours(p));
    disk.look_for_repos(outside.filter_map(|p| parent(p)));
    let gave_up = disk.gave_up();
    left.retain(|&i| {
        if ours(&paths[i]) {
            return true;
        }
        if gave_up {
            out[i] = Standing::New;
            return false;
        }
        disk.repo_of(&paths[i]).is_none()
    });
    if left.is_empty() {
        return Ok(out);
    }
    let cfg = s.intake();
    let mut check = HeldCheck::new(&cfg).map_err(|e| e.to_string())?;
    if let Some(ctx) = ctx {
        check = check.with_record(&*ctx.facts()?, &*ctx.index()?);
    }
    for i in left {
        out[i] = check.of(&paths[i]);
    }
    Ok(out)
}
