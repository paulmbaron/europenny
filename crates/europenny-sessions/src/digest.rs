//! The compact text of one transcript: the person's typed messages in full,
//! each with its position, the assistant's last text of each turn
//! shortened, the files written; no tool output, no thinking. From the end
//! backwards, in pages of a stated size.

use std::fmt::Write as _;
use std::path::Path;

use serde::Serialize;

use crate::error::SessionError;
use crate::names::transcript_path_problem;
use crate::queue::{State, queue_view, stat};
use crate::transcript::{
    ReadStats, Transcript, TranscriptError, TranscriptFormat, TypedMessage, read_transcript_file,
};

/// The most characters of one page.
pub const PAGE_CHARS: usize = 6_000;
/// The most characters of one typed message in a page.
pub const MESSAGE_CHARS: usize = 2_000;
/// The most characters of an assistant reply in a page.
pub const REPLY_CHARS: usize = 300;

/// One turn as a digest shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DigestTurn {
    pub position: usize,
    pub time: Option<String>,
    /// The message as shown: own words, pasted and injected blocks as notes.
    pub text: String,
    /// Characters of the message not shown; ask with `position`.
    pub more_chars: usize,
    /// The characters skipped before `text` (with `offset`).
    pub offset: usize,
    pub reply: Option<String>,
    pub reply_chars: usize,
    pub files: Vec<String>,
}

/// A digest page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionDigest {
    pub session: String,
    pub state: State,
    pub transcript: String,
    /// What a note must give back: size and time of the transcript read.
    pub stamp: String,
    pub format: TranscriptFormat,
    pub first_time: Option<String>,
    pub last_time: Option<String>,
    pub cwd: Option<String>,
    pub version: Option<String>,
    pub typed: usize,
    pub stats: ReadStats,
    pub page: usize,
    pub pages: usize,
    /// One message asked for with `position`, instead of a page.
    pub position: Option<usize>,
    /// Newest first.
    pub turns: Vec<DigestTurn>,
    pub notes: Vec<String>,
}

/// What to show.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DigestRequest {
    /// Page 1 is the newest.
    pub page: Option<usize>,
    /// One typed message in full instead of a page.
    pub position: Option<usize>,
    /// With `position`: characters to skip.
    pub offset: Option<usize>,
}

fn cut(s: &str, from: usize, max: usize) -> (String, usize) {
    let n = s.chars().count();
    let shown: String = s.chars().skip(from).take(max).collect();
    let more = n.saturating_sub(from + shown.chars().count());
    (shown, more)
}

fn turn(m: &TypedMessage, offset: usize, max: usize) -> DigestTurn {
    let (text, more) = cut(&m.display(), offset, max);
    let reply = m.reply.as_ref().map(|r| cut(r, 0, REPLY_CHARS).0);
    DigestTurn {
        position: m.position,
        time: m.time.clone(),
        text,
        more_chars: more,
        offset,
        reply,
        reply_chars: m.reply_chars,
        files: m.files.clone(),
    }
}

impl DigestTurn {
    fn render(&self) -> String {
        let when = self
            .time
            .as_deref()
            .map(|t| {
                format!(
                    " {} {}",
                    t.get(..10).unwrap_or(t),
                    t.get(11..16).unwrap_or("")
                )
            })
            .unwrap_or_default();
        let mut s = format!("[{}]{when} the person wrote:\n", self.position);
        if self.offset > 0 {
            let _ = writeln!(s, "  (from character {})", self.offset);
        }
        for l in self.text.lines() {
            let _ = writeln!(s, "  {l}");
        }
        if self.more_chars > 0 {
            let _ = writeln!(
                s,
                "  ({} more characters: ask with position {} and offset {})",
                self.more_chars,
                self.position,
                self.offset + self.text.chars().count()
            );
        }
        if let Some(r) = &self.reply {
            let tail = if self.reply_chars > r.chars().count() {
                format!(" ... ({} characters)", self.reply_chars)
            } else {
                String::new()
            };
            let _ = writeln!(
                s,
                "  assistant, last text: {}{tail}",
                europenny_facts::one_line(r)
            );
        }
        if !self.files.is_empty() {
            let _ = writeln!(
                s,
                "  files written: {}",
                europenny_facts::one_line(&self.files.join(", "))
            );
        }
        s
    }
}

/// The pages of a transcript, newest first: the turns of each page.
fn paginate(t: &Transcript) -> Vec<Vec<DigestTurn>> {
    let mut pages: Vec<Vec<DigestTurn>> = Vec::new();
    let mut cur: Vec<DigestTurn> = Vec::new();
    let mut used = 0;
    for m in t.messages.iter().rev() {
        let d = turn(m, 0, MESSAGE_CHARS);
        let n = d.render().chars().count();
        if !cur.is_empty() && used + n > PAGE_CHARS {
            pages.push(std::mem::take(&mut cur));
            used = 0;
        }
        used += n;
        cur.push(d);
    }
    if !cur.is_empty() || pages.is_empty() {
        pages.push(cur);
    }
    pages
}

/// The digest of a queued session's transcript. Reads only: nothing is
/// written, no lock is taken.
pub fn session_digest(
    data_dir: &Path,
    session: &str,
    req: DigestRequest,
) -> Result<SessionDigest, SessionError> {
    let view = queue_view(data_dir)?;
    let Some(e) = view.find(session) else {
        return Err(SessionError::refused(format!(
            "the session `{}` is not in the queue; session_queue lists the registered ones",
            europenny_facts::one_line(session)
        )));
    };
    if e.state == State::Own {
        return Err(SessionError::refused(
            "this is a reading run's own session; it is never read",
        ));
    }
    if e.state == State::Refused {
        return Err(SessionError::refused(format!(
            "this session is refused ({}); its transcript is never read",
            e.reason
                .as_deref()
                .unwrap_or("outside the transcript roots")
        )));
    }
    let (t, stamp) = read_queued(&e.session_id, &e.transcript)?;
    let mut notes = Vec::new();
    if t.format == TranscriptFormat::NoTypedMarker {
        notes.push("older format: no user line carries a typed-message marker, so typed messages are guessed; everything noted from this session is stored as a proposal for the person to confirm".to_string());
    }
    if t.stats.human_unknown_source > 0 {
        notes.push(format!(
            "{} messages marked human have no known prompt source and are not shown as typed",
            t.stats.human_unknown_source
        ));
    }
    if t.stats.foreign_session > 0 {
        notes.push(format!(
            "{} lines belong to another session (their sessionId) and are left out",
            t.stats.foreign_session
        ));
    }
    if t.stats.without_origin > 0 {
        notes.push(format!(
            "{} user lines carry no typed-message marker while others do; they are not shown and cannot be quoted",
            t.stats.without_origin
        ));
    }
    if t.stats.unparsable + t.stats.too_long > 0 {
        notes.push(format!(
            "{} lines could not be read ({} too long); a message in them is not shown",
            t.stats.unparsable + t.stats.too_long,
            t.stats.too_long
        ));
    }
    if let Some(n) = &e.noted {
        notes.push(format!(
            "noted before on {}; a new note adds what is new and keeps every record (one it no longer states is marked, not removed)",
            n.get(..10).unwrap_or(n)
        ));
    }
    let (turns, page, pages, position) = match req.position {
        Some(p) => {
            let m = t.message(p).ok_or_else(|| {
                SessionError::refused(format!(
                    "there is no typed message at position {p}; this transcript has {}",
                    t.messages.len()
                ))
            })?;
            (
                vec![turn(m, req.offset.unwrap_or(0), PAGE_CHARS)],
                1,
                1,
                Some(p),
            )
        }
        None => {
            let mut all = paginate(&t);
            let pages = all.len();
            let page = req.page.unwrap_or(1);
            if page == 0 || page > pages {
                return Err(SessionError::refused(format!(
                    "page {page} does not exist; this digest has {pages} page{}",
                    if pages == 1 { "" } else { "s" }
                )));
            }
            (all.swap_remove(page - 1), page, pages, None)
        }
    };
    Ok(SessionDigest {
        session: e.session_id.clone(),
        state: e.state,
        transcript: e.transcript.clone(),
        stamp,
        format: t.format,
        first_time: t.first_time.clone(),
        last_time: t.last_time.clone(),
        cwd: t.cwd.clone(),
        version: t.version.clone(),
        typed: t.messages.len(),
        stats: t.stats.clone(),
        page,
        pages,
        position,
        turns,
        notes,
    })
}

/// Read the transcript of a queued session as it is now: the transcript
/// and its stamp. Unreadable is an error that names the reason.
pub(crate) fn read_queued(session: &str, path: &str) -> Result<(Transcript, String), SessionError> {
    let unreadable = |reason: String| SessionError::Unreadable {
        session: session.to_string(),
        reason,
    };
    if let Some(p) = transcript_path_problem(path) {
        return Err(unreadable(p));
    }
    let st = stat(Path::new(path))
        .ok_or_else(|| unreadable("the transcript is gone, a link or not a regular file".into()))?;
    match read_transcript_file(Path::new(path), st.size, Some(session)) {
        Ok(t) => Ok((t, st.stamp)),
        Err(TranscriptError::Unreadable(r)) => Err(unreadable(r)),
        Err(TranscriptError::Io(e)) => Err(unreadable(format!("it cannot be read: {e}"))),
    }
}

impl SessionDigest {
    pub fn render_text(&self) -> String {
        let day = |t: &Option<String>| {
            t.as_deref()
                .map(|t| {
                    format!(
                        "{} {}",
                        t.get(..10).unwrap_or(t),
                        t.get(11..16).unwrap_or("")
                    )
                })
                .unwrap_or_else(|| "unknown".into())
        };
        let mut s = format!(
            "session {} ({}), {} to {} UTC\n",
            self.session,
            self.state.as_str(),
            day(&self.first_time),
            day(&self.last_time)
        );
        let _ = writeln!(
            s,
            "cwd: {}; format: {}{}",
            europenny_facts::one_line(self.cwd.as_deref().unwrap_or("unknown")),
            self.format.as_str(),
            self.version
                .as_deref()
                .map(|v| format!(" (client {})", europenny_facts::one_line(v)))
                .unwrap_or_default()
        );
        let _ = writeln!(
            s,
            "typed messages: {}; lines: {} ({} bookkeeping, {} user, {} assistant)",
            self.typed,
            self.stats.lines,
            self.stats.skipped,
            self.stats.user_lines,
            self.stats.assistant_lines
        );
        let _ = writeln!(
            s,
            "stamp: {} (give it back to session_note with this session)",
            self.stamp
        );
        for n in &self.notes {
            let _ = writeln!(s, "note: {n}");
        }
        match self.position {
            Some(p) => {
                let _ = writeln!(s, "message {p} in full:");
            }
            None => {
                let _ = writeln!(
                    s,
                    "page {} of {}, newest first{}",
                    self.page,
                    self.pages,
                    if self.page < self.pages {
                        format!("; page {} goes further back", self.page + 1)
                    } else {
                        "; this is the start of the session".into()
                    }
                );
            }
        }
        if self.turns.is_empty() {
            s.push_str("\nno typed message in this transcript\n");
        }
        for t in &self.turns {
            s.push('\n');
            s.push_str(&t.render());
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::tests::{reply, typed};

    fn setup(lines: &[String]) -> (tempfile::TempDir, std::path::PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        std::fs::create_dir(&data).unwrap();
        std::fs::create_dir_all(data.join("_europenny")).unwrap();
        std::fs::create_dir_all(tmp.path().join("root/p")).unwrap();
        std::fs::write(
            data.join("_europenny/europenny.toml"),
            format!(
                "[sessions]\nroots = [\"{}\"]\n",
                tmp.path().join("root").to_string_lossy().replace('\\', "/")
            ),
        )
        .unwrap();
        let t = tmp.path().join("root/p/s1.jsonl");
        std::fs::write(&t, lines.join("\n")).unwrap();
        let input = serde_json::json!({"session_id": "s1", "transcript_path": t}).to_string();
        crate::queue::mark(&data, input.as_bytes(), "2026-12-10T12:00:00.000Z", false).unwrap();
        (tmp, data)
    }

    #[test]
    fn pages_go_backwards_and_long_messages_say_how_to_read_on() {
        let mut lines = Vec::new();
        for i in 1..=30 {
            lines.push(typed(
                &format!("message {i} {}", "w ".repeat(150)),
                "2026-12-10T09:00:00Z",
            ));
            lines.push(reply(
                &format!("answer {i}"),
                "2026-12-10T09:00:01Z",
                Some("C:/model/f.md"),
            ));
        }
        lines.push(typed(
            &format!("long {}", "x".repeat(2500)),
            "2026-12-10T10:00:00Z",
        ));
        let (_tmp, data) = setup(&lines);
        let d = session_digest(&data, "s1", DigestRequest::default()).unwrap();
        assert_eq!(d.typed, 31);
        assert!(d.pages > 1);
        assert_eq!(d.turns[0].position, 31);
        assert_eq!(d.turns[0].more_chars, 505);
        let text = d.render_text();
        assert!(
            text.chars().count() < PAGE_CHARS + 1200,
            "{}",
            text.chars().count()
        );
        assert!(text.contains("page 1 of"), "{text}");
        assert!(
            text.contains("ask with position 31 and offset 2000"),
            "{text}"
        );
        assert!(text.contains("stamp: "), "{text}");
        assert!(!text.contains("SECRET THINKING"));
        let last = session_digest(
            &data,
            "s1",
            DigestRequest {
                page: Some(d.pages),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(last.turns.last().unwrap().position, 1);
        assert!(last.render_text().contains("start of the session"));
        let rest = session_digest(
            &data,
            "s1",
            DigestRequest {
                position: Some(31),
                offset: Some(2000),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(rest.turns[0].more_chars, 0);
        assert_eq!(rest.turns[0].text.chars().count(), 505);
        assert!(
            session_digest(
                &data,
                "s1",
                DigestRequest {
                    page: Some(99),
                    ..Default::default()
                }
            )
            .is_err()
        );
        assert!(
            session_digest(
                &data,
                "s1",
                DigestRequest {
                    position: Some(99),
                    ..Default::default()
                }
            )
            .is_err()
        );
        let e = session_digest(&data, "nope", DigestRequest::default())
            .unwrap_err()
            .to_string();
        assert!(e.contains("not in the queue"), "{e}");
    }

    #[test]
    fn an_unknown_format_is_reported_not_skipped() {
        let lines = vec![
            serde_json::json!({"type": "brand-new", "x": 1}).to_string(),
            serde_json::json!({"type": "mode"}).to_string(),
        ];
        let (_tmp, data) = setup(&lines);
        let e = session_digest(&data, "s1", DigestRequest::default())
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("cannot be read") && e.contains("no `user` line"),
            "{e}"
        );
        assert!(e.contains("stays in the queue"), "{e}");
    }
}
