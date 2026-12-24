//! The note of one session (`_europenny/sessions/notes/<id>.md`) and the
//! running log of an area (`_europenny/sessions/logs/<area>.md`).
//!
//! The note file of a session holds one block per note, in the order they
//! were stored; a later note appends its block and never changes an earlier
//! one. A block is markdown with a strict shape: a `# Session note <id>`
//! title, header fields as `- key: value` lines (among them the range of
//! typed messages it covers), then one `## resolution <id>` block per
//! resolution and one `## log <area>` block per area, every value a JSON
//! value. The area logs are generated from all blocks, newest first, and
//! only read by people and sessions, never parsed back.

use crate::strand::{DueIs, due_word};
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The note of one session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionNote {
    pub session: String,
    pub transcript: String,
    pub stamp: String,
    pub format: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started: Option<String>,
    /// When the session ended, as far as the transcript says.
    pub ended: String,
    pub noted: String,
    pub nothing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reader_session: Option<String>,
    /// The range of typed messages this note covers: after `after_position`
    /// up to `to_position` (a note of the earlier form has neither).
    #[serde(default)]
    pub after_position: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_position: Option<usize>,
    /// A re-read from the start: it covers what earlier blocks covered.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reread: bool,
    /// Earlier messages (at or before `after_position`) this block adds a
    /// record for: they had none. Written by the tool, never by a session.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub adds_earlier: Vec<usize>,
    #[serde(skip)]
    pub resolutions: Vec<NoteResolution>,
    #[serde(skip)]
    pub log: Vec<NoteLog>,
}

/// A resolution as the note keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoteResolution {
    #[serde(skip)]
    pub id: String,
    pub area: String,
    pub kind: String,
    pub topic: String,
    pub text: String,
    pub quote: String,
    pub position: usize,
    /// The record's state when the note was stored.
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal_reason: Option<String>,
}

/// What the session did in one area.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoteLog {
    pub area: String,
    pub done: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// The strand of the project the line belongs to ([`crate::strand`]).
    /// A version before 0.1.3 knows neither this nor the fields below and
    /// says that the file was written by a newer one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strand: Option<String>,
    /// Whose turn it is; here and in `due` and `to` an empty value clears.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waits_for: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<String>,
    /// Whether that day binds, and the filed paper that states it.
    #[serde(default, skip_serializing_if = "DueIs::is_unsaid")]
    pub due_is: DueIs,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// True ends the strand; false says that its end was wrong.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<bool>,
    /// What unattended runs had noted as open before this message was typed
    /// is settled.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hint_settled: bool,
    /// The person's words that ended it, or that the day rests on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
    /// The typed message a strand's line rests on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<usize>,
    /// Written by the tool on a strand's line: the time of that message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    /// Written by the tool on a strand's line: an unattended run noted it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unattended: bool,
}

const HEADER: [&str; 13] = [
    "session",
    "transcript",
    "stamp",
    "format",
    "started",
    "ended",
    "noted",
    "nothing",
    "reader_session",
    "after_position",
    "to_position",
    "reread",
    "adds_earlier",
];
const RESOLUTION: [&str; 12] = [
    "area",
    "kind",
    "topic",
    "text",
    "quote",
    "position",
    "state",
    "subject",
    "key",
    "value",
    "unit",
    "proposal_reason",
];
const LOG: [&str; 16] = [
    "area",
    "done",
    "open",
    "files",
    "strand",
    "waits_for",
    "due",
    "due_is",
    "source",
    "to",
    "ended",
    "hint_settled",
    "quote",
    "position",
    "at",
    "unattended",
];

fn fields(s: &mut String, v: &impl Serialize, order: &[&str]) {
    let v = serde_json::to_value(v).unwrap_or_default();
    for k in order {
        if let Some(x) = v.get(*k) {
            let _ = writeln!(s, "- {k}: {x}");
        }
    }
}

impl SessionNote {
    /// The note's text.
    pub fn render(&self) -> String {
        let range = self.range();
        let mut s = format!(
            "{BLOCK_TITLE}{}{}\n\nGenerated by europenny (session_note); do not edit by hand. Each value in JSON.\n\n",
            self.session,
            if range.is_empty() {
                String::new()
            } else {
                format!(", {range}")
            }
        );
        fields(&mut s, self, &HEADER);
        for r in &self.resolutions {
            let _ = write!(s, "\n## resolution {}\n", r.id);
            fields(&mut s, r, &RESOLUTION);
        }
        for l in &self.log {
            let _ = write!(s, "\n## log {}\n", europenny_facts::one_line(&l.area));
            fields(&mut s, l, &LOG);
        }
        s
    }

    /// Parse a note strictly; the line and reason of the first problem.
    pub fn parse(text: &str) -> Result<SessionNote, String> {
        let (head, blocks) = blocks(text)?;
        let mut note: SessionNote = serde_json::from_value(Value::Object(head))
            .map_err(|e| format!("the note's header is not complete: {e}"))?;
        for (heading, map, line) in blocks {
            if let Some(id) = heading.strip_prefix("resolution ") {
                let mut r: NoteResolution = serde_json::from_value(Value::Object(map))
                    .map_err(|e| format!("line {line}: the resolution is not complete: {e}"))?;
                r.id = id.trim().to_string();
                note.resolutions.push(r);
            } else if heading.starts_with("log ") {
                let l: NoteLog = serde_json::from_value(Value::Object(map))
                    .map_err(|e| format!("line {line}: the log is not complete: {e}"))?;
                note.log.push(l);
            } else {
                return Err(format!("line {line}: unknown block `{heading}`"));
            }
        }
        Ok(note)
    }

    /// The areas this note writes to: its log and its resolutions.
    pub fn areas(&self) -> Vec<String> {
        let mut a: Vec<String> = self
            .log
            .iter()
            .map(|l| l.area.clone())
            .chain(self.resolutions.iter().map(|r| r.area.clone()))
            .collect();
        a.sort();
        a.dedup();
        a
    }
}

/// The title line that starts each block of a note file.
const BLOCK_TITLE: &str = "# Session note ";

/// Parse a note file: its blocks in order. The first problem is named with
/// the block it is in.
pub fn parse_note_file(text: &str) -> Result<Vec<SessionNote>, String> {
    let mut chunks: Vec<String> = Vec::new();
    for line in text.lines() {
        if line.starts_with(BLOCK_TITLE) || chunks.is_empty() {
            chunks.push(String::new());
        }
        if let Some(c) = chunks.last_mut() {
            c.push_str(line);
            c.push('\n');
        }
    }
    chunks
        .iter()
        .enumerate()
        .map(|(i, c)| SessionNote::parse(c).map_err(|e| format!("block {}: {e}", i + 1)))
        .collect()
}

/// A note file of `blocks`, in order.
pub fn render_note_file(blocks: &[SessionNote]) -> String {
    blocks
        .iter()
        .map(SessionNote::render)
        .collect::<Vec<_>>()
        .join("\n")
}

/// The blocks that still speak: a block is left out of the logs when a
/// later re-read of the same session covers its range. The file keeps it.
pub fn current_blocks(blocks: Vec<SessionNote>) -> Vec<SessionNote> {
    let covered = |i: usize, b: &SessionNote| {
        blocks[i + 1..].iter().any(|c| {
            c.session == b.session
                && c.reread
                && c.to_position.unwrap_or(usize::MAX) >= b.to_position.unwrap_or(usize::MAX)
        })
    };
    let keep: Vec<bool> = blocks
        .iter()
        .enumerate()
        .map(|(i, b)| !covered(i, b))
        .collect();
    blocks
        .into_iter()
        .zip(keep)
        .filter_map(|(b, k)| k.then_some(b))
        .collect()
}

impl SessionNote {
    /// The range in words: "messages 3 to 5", or "" for a note of the
    /// earlier form; with the earlier messages it adds a record for
    /// ("no new message, adds earlier message 2").
    pub fn range(&self) -> String {
        let range = match self.to_position {
            Some(to) if to > self.after_position => {
                format!("messages {} to {to}", self.after_position + 1)
            }
            Some(_) => "no new message".to_string(),
            None => String::new(),
        };
        if self.adds_earlier.is_empty() {
            return range;
        }
        let list = self
            .adds_earlier
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        let adds = format!(
            "adds earlier message{} {list}",
            if self.adds_earlier.len() == 1 {
                ""
            } else {
                "s"
            }
        );
        if range.is_empty() {
            adds
        } else {
            format!("{range}, {adds}")
        }
    }
}

type Block = (String, Map<String, Value>, usize);

/// The header fields and the `## ` blocks of a text with `- key: json`
/// lines. Every non-empty line after the first field must be one of them.
fn blocks(text: &str) -> Result<(Map<String, Value>, Vec<Block>), String> {
    let mut head = Map::new();
    let mut out: Vec<Block> = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let n = i + 1;
        if let Some(h) = line.strip_prefix("## ") {
            out.push((h.trim().to_string(), Map::new(), n));
            continue;
        }
        if line.trim().is_empty() || line.starts_with("# ") {
            continue;
        }
        let target = match out.last_mut() {
            Some((_, m, _)) => m,
            None => &mut head,
        };
        let Some((k, v)) = line.strip_prefix("- ").and_then(|l| l.split_once(": ")) else {
            if out.is_empty() && head.is_empty() {
                // The note line under the title.
                continue;
            }
            return Err(format!("line {n}: not a `- key: value` line"));
        };
        let v: Value = serde_json::from_str(v)
            .map_err(|e| format!("line {n}: the value of {k} is not JSON: {e}"))?;
        if target.insert(k.to_string(), v).is_some() {
            return Err(format!("line {n}: {k} appears twice"));
        }
    }
    Ok((head, out))
}

/// The running log of `area` from the notes, newest session first.
/// `unreadable` notes are counted in a line.
pub fn render_area_log(area: &str, notes: &[SessionNote], unreadable: usize) -> String {
    let mut s = format!(
        "# Session log: {}\n\nGenerated by europenny from the session notes, newest session first; not edited by hand.\n",
        europenny_facts::one_line(area)
    );
    if unreadable > 0 {
        let _ = writeln!(
            s,
            "\nwarning: {unreadable} session notes could not be read and are not in this log."
        );
    }
    let mut mine: Vec<&SessionNote> = notes
        .iter()
        .filter(|n| n.areas().iter().any(|a| a == area))
        .collect();
    mine.sort_by(|a, b| {
        (b.ended.as_str(), b.session.as_str(), b.after_position).cmp(&(
            a.ended.as_str(),
            a.session.as_str(),
            a.after_position,
        ))
    });
    if mine.is_empty() {
        s.push_str("\nNo session has noted anything for this area.\n");
    }
    for n in mine {
        let range = n.range();
        let _ = write!(
            s,
            "\n## {} session {}{}\n",
            n.ended.get(..10).unwrap_or(&n.ended),
            n.session,
            if range.is_empty() {
                String::new()
            } else {
                format!(", {range}")
            }
        );
        for l in n.log.iter().filter(|l| l.area == area) {
            let strand = l
                .strand
                .as_ref()
                .map_or(String::new(), |x| match l.unattended {
                    true => format!(" ({x}, unattended run)"),
                    false => format!(" ({x})"),
                });
            let _ = writeln!(s, "- done{strand}: {}", europenny_facts::one_line(&l.done));
            if let Some(o) = &l.open {
                let _ = writeln!(s, "- open{strand}: {}", europenny_facts::one_line(o));
            }
            for (what, v) in [
                ("waits for", &l.waits_for),
                (due_word(l.due_is), &l.due),
                ("the day is on", &l.source),
                ("for", &l.to),
                (
                    if l.ended == Some(true) {
                        "ended by the person's words"
                    } else {
                        "the day by the person's words"
                    },
                    &l.quote,
                ),
            ] {
                if let Some(v) = v {
                    let v = if v.is_empty() { "(cleared)" } else { v };
                    let _ = writeln!(s, "- {what}{strand}: {}", europenny_facts::one_line(v));
                }
            }
            if l.hint_settled {
                let _ = writeln!(s, "- hint settled{strand}");
            }
            if !l.files.is_empty() {
                let _ = writeln!(
                    s,
                    "- files: {}",
                    europenny_facts::one_line(&l.files.join(", "))
                );
            }
        }
        for r in n.resolutions.iter().filter(|r| r.area == area) {
            let _ = writeln!(
                s,
                "- {} ({}, {}, {}): {}",
                r.kind,
                r.topic,
                r.state,
                r.id,
                europenny_facts::one_line(&r.text)
            );
        }
    }
    s
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn note(session: &str, ended: &str, area: &str) -> SessionNote {
        SessionNote {
            session: session.into(),
            transcript: "C:/model/t/s.jsonl".into(),
            stamp: "10-1.000000000".into(),
            format: "origin".into(),
            started: Some("2026-12-10T09:00:00.000Z".into()),
            ended: ended.into(),
            noted: "2026-12-18T10:00:00.000Z".into(),
            nothing: false,
            reader_session: None,
            after_position: 0,
            to_position: Some(2),
            reread: false,
            adds_earlier: Vec::new(),
            resolutions: vec![NoteResolution {
                id: "d-0123456789".into(),
                area: area.into(),
                kind: "decision".into(),
                topic: "rent".into(),
                text: "The person keeps the flat.".into(),
                quote: "Wir \"bleiben\"\nhier".into(),
                position: 2,
                state: "current".into(),
                subject: None,
                key: None,
                value: None,
                unit: None,
                proposal_reason: None,
            }],
            log: vec![NoteLog {
                area: area.into(),
                done: "Read the lease.".into(),
                open: Some("Ask about the deposit.".into()),
                files: vec!["wohnen/notes.md".into()],
                ..NoteLog::default()
            }],
        }
    }

    #[test]
    fn a_note_round_trips_and_is_parsed_strictly() {
        let n = note("s1", "2026-12-10T10:00:00.000Z", "wohnen");
        let text = n.render();
        assert_eq!(SessionNote::parse(&text).unwrap(), n);
        assert_eq!(n.areas(), ["wohnen"]);
        // Without a strand the block is what 0.1.1 writes and reads; with
        // one it holds only fields that version does not know, so it says
        // "newer" and leaves the file alone.
        let log = text.split("## log wohnen\n").nth(1).unwrap();
        assert_eq!(log.lines().count(), 4, "{log}");
        let mut s = n.clone();
        s.log[0].strand = Some("deposit".into());
        s.log[0].waits_for = Some(String::new());
        s.log[0].at = Some("2026-12-10T10:00:00.000Z".into());
        let with = s.render();
        assert_eq!(SessionNote::parse(&with).unwrap(), s);
        assert!(with.starts_with(&text), "{with}");
        for (bad, why) in [
            (text.replace("- done: ", "done: "), "not a `- key"),
            (text.replace("## log", "## other"), "unknown block"),
            (text.replace("- ended: ", "- ended2: "), "header"),
            (text.replace("- position: 2", "- position: two"), "not JSON"),
            (
                text.replace("- quote: ", "- bogus: "),
                "resolution is not complete",
            ),
        ] {
            let e = SessionNote::parse(&bad).unwrap_err();
            assert!(e.contains(why), "{why}: {e}");
        }
        let mut nothing = n.clone();
        nothing.nothing = true;
        nothing.resolutions.clear();
        nothing.log.clear();
        nothing.reader_session = Some("r1".into());
        assert_eq!(SessionNote::parse(&nothing.render()).unwrap(), nothing);
    }

    #[test]
    fn the_area_log_is_newest_first() {
        let a = note("s-old", "2026-12-01T10:00:00.000Z", "wohnen");
        let b = note("s-new", "2026-12-09T10:00:00.000Z", "wohnen");
        let c = note("s-car", "2026-12-12T10:00:00.000Z", "auto");
        let log = render_area_log("wohnen", &[a, b, c], 1);
        let new_at = log.find("session s-new").unwrap();
        let old_at = log.find("session s-old").unwrap();
        assert!(new_at < old_at, "{log}");
        assert!(!log.contains("s-car"));
        assert!(log.contains("- open: Ask about the deposit."));
        assert!(log.contains("1 session notes could not be read"));
        assert!(render_area_log("leer", &[], 0).contains("No session"));
    }
    #[test]
    fn a_note_file_keeps_one_block_per_note_and_a_reread_covers_earlier_ones() {
        let a = note("s1", "2026-12-10T10:00:00.000Z", "wohnen");
        let mut b = note("s1", "2026-12-11T10:00:00.000Z", "auto");
        b.after_position = 2;
        b.to_position = Some(4);
        b.resolutions[0].position = 3;
        let text = render_note_file(&[a.clone(), b.clone()]);
        assert!(
            text.contains("# Session note s1, messages 1 to 2\n"),
            "{text}"
        );
        assert!(
            text.contains("# Session note s1, messages 3 to 4\n"),
            "{text}"
        );
        let blocks = parse_note_file(&text).unwrap();
        assert_eq!(blocks, [a.clone(), b.clone()]);
        let bad = text.replace("- after_position: 2", "- after_position: x");
        assert!(parse_note_file(&bad).unwrap_err().starts_with("block 2:"));
        // Both blocks speak; the log shows each with its range.
        assert_eq!(current_blocks(blocks.clone()).len(), 2);
        let log = render_area_log("auto", &blocks, 0);
        assert!(log.contains("session s1, messages 3 to 4"), "{log}");
        // A re-read from the start covers both; the file keeps them.
        let mut c = note("s1", "2026-12-12T10:00:00.000Z", "wohnen");
        c.reread = true;
        c.to_position = Some(4);
        let all = vec![a, b, c.clone()];
        assert_eq!(current_blocks(all.clone()), [c.clone()]);
        assert_eq!(parse_note_file(&render_note_file(&all)).unwrap().len(), 3);
        let mut empty = c;
        empty.after_position = 4;
        assert_eq!(empty.range(), "no new message");
        // A block that adds records for earlier messages says so, and keeps
        // it through the file.
        let mut adds = empty.clone();
        adds.reread = false;
        adds.adds_earlier = vec![2];
        assert_eq!(adds.range(), "no new message, adds earlier message 2");
        let text = render_note_file(std::slice::from_ref(&adds));
        assert!(text.contains("- adds_earlier: [2]\n"), "{text}");
        assert_eq!(parse_note_file(&text).unwrap(), [adds.clone()]);
        adds.to_position = Some(6);
        adds.adds_earlier = vec![1, 3];
        assert_eq!(adds.range(), "messages 5 to 6, adds earlier messages 1, 3");
    }
}
