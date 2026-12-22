//! What a chat's subagents touched. The client keeps each subagent's
//! transcript as a file of its own, in a folder named after the session
//! beside the chat's transcript. Only the paths written, the folders and
//! the times are taken from it, and given to the turn of the chat they fall
//! into by time: a subagent's words are nobody's typed words.

use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use crate::transcript::{
    LineRead, MAX_LINE_BYTES, Touched, Transcript, Until, agent_line, open_at, read_line_bounded,
};

/// The most bytes of subagent transcripts one read of a chat takes, newest
/// files first.
pub(crate) const AGENT_BYTES: u64 = 64 * 1024 * 1024;
/// How deep below the session's folder they are looked for.
const DEPTH: usize = 3;

/// The time in a stat stamp, `<size>-<seconds>.<nanoseconds>`.
pub(crate) fn stamp_time(stamp: &str) -> Option<SystemTime> {
    let secs = stamp.split_once('-')?.1.split('.').next()?.parse().ok()?;
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(secs))
}

/// The subagent transcripts of a chat (time, size, path), newest first.
/// Links are not followed; a file not stored on this machine is left out.
fn agent_files(transcript: &Path, session: &str) -> Vec<(SystemTime, u64, PathBuf)> {
    let mut out = Vec::new();
    let Some(dir) = transcript.parent().map(|p| p.join(session)) else {
        return out;
    };
    let mut dirs = vec![(dir, 0)];
    while let Some((dir, depth)) = dirs.pop() {
        let plain = std::fs::symlink_metadata(&dir)
            .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink());
        let Some(list) = plain.then(|| std::fs::read_dir(&dir).ok()).flatten() else {
            continue;
        };
        for e in list.filter_map(Result::ok) {
            let path = e.path();
            let Ok(m) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if m.is_dir() && depth < DEPTH {
                dirs.push((path, depth + 1));
            } else if m.is_file()
                && path.extension().is_some_and(|x| x == "jsonl")
                && !europenny_intake::not_local(&m)
                && let Ok(t) = m.modified()
            {
                out.push((t, m.len(), path));
            }
        }
    }
    out.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.2.cmp(&b.2)));
    out
}

/// When a subagent of the chat last wrote.
pub(crate) fn newest_agent(transcript: &Path, session: &str) -> Option<SystemTime> {
    agent_files(transcript, session).first().map(|f| f.0)
}

/// Give each typed message of `t` what the subagents touched in its turn:
/// between its time and the next message's. Files last written before the
/// first message or before `since` are not read; of the others at most
/// `budget` bytes, the end of a file that does not fit. What was not read
/// is counted in `t.agents_unread`. The bytes read.
pub(crate) fn add_agents(
    t: &mut Transcript,
    transcript: &Path,
    session: &str,
    since: Option<SystemTime>,
    budget: u64,
    deadline: Option<Instant>,
) -> u64 {
    t.agents_read = true;
    let Some(first) = t.messages.iter().find_map(|m| m.time.as_deref()) else {
        return 0;
    };
    let first: Option<SystemTime> = chrono::DateTime::parse_from_rfc3339(first)
        .ok()
        .map(Into::into);
    // File times may be coarser than the lines' times.
    let since = since
        .max(first)
        .and_then(|s| s.checked_sub(Duration::from_secs(2)));
    let deadline = deadline.unwrap_or_else(|| Instant::now() + Duration::from_secs(3600));
    let mut found: Vec<Touched> = vec![Touched::default(); t.messages.len()];
    let mut left = budget;
    for (time, size, path) in agent_files(transcript, session) {
        if since.is_some_and(|s| time < s) {
            break;
        }
        if left == 0 || Instant::now() >= deadline {
            t.agents_unread += 1;
            continue;
        }
        let start = size.saturating_sub(left);
        left -= size - start;
        let Ok(inner) = open_at(&path, start) else {
            t.agents_unread += 1;
            continue;
        };
        let mut r = BufReader::with_capacity(64 * 1024, Until { inner, deadline });
        let mut buf = Vec::new();
        loop {
            match read_line_bounded(&mut r, &mut buf, MAX_LINE_BYTES) {
                Ok(LineRead::Line) => {}
                Ok(LineRead::TooLong) => continue,
                Ok(LineRead::Eof) | Err(_) => break,
            }
            let Some(line) = agent_line(&buf) else {
                continue;
            };
            let at = match &line.until {
                None => t.messages.len().checked_sub(1),
                Some(u) => t
                    .messages
                    .iter()
                    .rposition(|m| m.time.as_ref().is_some_and(|x| x <= u)),
            };
            if let Some(f) = at.and_then(|i| found.get_mut(i)) {
                f.merge(line);
            }
        }
        if start > 0 || Instant::now() >= deadline {
            t.agents_unread += 1;
        }
    }
    for (m, f) in t.messages.iter_mut().zip(found) {
        m.touch(f);
    }
    budget - left
}
