//! Targeted edits of a sheet's frontmatter that leave every other byte alone.
//!
//! The YAML parser reports the exact position of every scalar, so an edit
//! replaces the characters of one value, appends lines before the closing
//! `---`, or inserts one line into one deadline entry. Comments, quoting,
//! line endings, a byte order mark and the body stay as they are. Each edit
//! checks its own result: the lines it did not mean to touch must be
//! byte-identical, otherwise it fails and returns nothing.
//!
//! [`verify_model_change`] is the second check a caller runs: both texts are
//! parsed, and the sheets must be equal except for the intended change.

use chrono::NaiveDate;
use saphyr_parser::{Event, Parser, ScalarStyle};

use crate::model::{Config, Reviewed, Sheet};
use crate::parse::{Location, parse_iso_date, parse_sheet, split_frontmatter};

/// Why an edit was not made. Nothing was changed in any case.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EditError {
    #[error("the sheet has no YAML frontmatter between `---` lines")]
    NoFrontmatter,
    #[error("the frontmatter is not valid YAML: {0}")]
    Yaml(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Ambiguous(String),
    /// The value is written in a way a one-line edit cannot safely change.
    #[error("{0}")]
    Unsupported(String),
    /// The result did not pass the check that only the intended part changed.
    #[error("the edit could not be verified, so nothing was changed: {0}")]
    Unverified(String),
}

#[derive(Debug, Clone)]
pub(crate) enum Kind {
    Scalar { text: String, style: ScalarStyle },
    Seq(Vec<SNode>),
    Map(Vec<(SNode, SNode)>),
}

/// A YAML node with its position in the frontmatter: byte offsets and the
/// 1-based lines of its first and last character. For maps and sequences
/// `end` is where the parser saw the end (the closing bracket of a flow
/// collection, the next token of a block one).
#[derive(Debug, Clone)]
pub(crate) struct SNode {
    pub(crate) kind: Kind,
    pub(crate) start: usize,
    pub(crate) end: usize,
    start_line: usize,
    end_line: usize,
    pub(crate) start_col: usize,
}

impl SNode {
    pub(crate) fn map(&self) -> Option<&[(SNode, SNode)]> {
        match &self.kind {
            Kind::Map(m) => Some(m),
            _ => None,
        }
    }

    pub(crate) fn scalar(&self) -> Option<(&str, ScalarStyle)> {
        match &self.kind {
            Kind::Scalar { text, style } => Some((text, *style)),
            _ => None,
        }
    }

    /// The entries of a map whose key is `name`.
    fn entries<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a (SNode, SNode)> + 'a {
        self.map()
            .into_iter()
            .flatten()
            .filter(move |(k, _)| k.scalar().is_some_and(|(t, _)| t.trim() == name))
    }

    /// A scalar on one line, not a block scalar: safe to replace in place.
    fn one_line_scalar(&self) -> bool {
        matches!(&self.kind, Kind::Scalar { style, .. }
            if !matches!(style, ScalarStyle::Literal | ScalarStyle::Folded))
            && self.start_line == self.end_line
    }
}

enum Frame {
    Seq(SNode, Vec<SNode>),
    Map(SNode, Vec<(SNode, SNode)>, Option<SNode>),
}

const MAX_DEPTH: usize = 64;

/// Parse the frontmatter into nodes with byte positions.
pub(crate) fn parse_spans(front: &str) -> Result<SNode, EditError> {
    // Character index to byte offset.
    let offsets: Vec<usize> = front
        .char_indices()
        .map(|(b, _)| b)
        .chain(std::iter::once(front.len()))
        .collect();
    let byte = |i: usize| offsets.get(i).copied().unwrap_or(front.len());
    let mut stack: Vec<Frame> = Vec::new();
    let mut root: Option<SNode> = None;
    for item in Parser::new_from_str(front) {
        let (event, span) = item.map_err(|e| EditError::Yaml(e.to_string()))?;
        let at = |kind: Kind| SNode {
            kind,
            start: byte(span.start.index()),
            end: byte(span.end.index()),
            start_line: span.start.line(),
            end_line: span.end.line(),
            start_col: span.start.col(),
        };
        let done = match event {
            Event::Scalar(text, style, _, _) => Some(at(Kind::Scalar {
                text: text.into_owned(),
                style,
            })),
            Event::SequenceStart(..) | Event::MappingStart(..) => {
                if stack.len() >= MAX_DEPTH {
                    return Err(EditError::Yaml(format!(
                        "nesting deeper than {MAX_DEPTH} levels"
                    )));
                }
                let open = at(Kind::Seq(Vec::new()));
                stack.push(if matches!(event, Event::SequenceStart(..)) {
                    Frame::Seq(open, Vec::new())
                } else {
                    Frame::Map(open, Vec::new(), None)
                });
                None
            }
            Event::SequenceEnd => match stack.pop() {
                Some(Frame::Seq(open, items)) => Some(SNode {
                    kind: Kind::Seq(items),
                    end: byte(span.start.index()),
                    end_line: span.start.line(),
                    ..open
                }),
                _ => return Err(EditError::Yaml("unbalanced sequence".into())),
            },
            Event::MappingEnd => match stack.pop() {
                Some(Frame::Map(open, entries, None)) => Some(SNode {
                    kind: Kind::Map(entries),
                    end: byte(span.start.index()),
                    end_line: span.start.line(),
                    ..open
                }),
                _ => return Err(EditError::Yaml("unbalanced mapping".into())),
            },
            Event::Alias(_) => {
                return Err(EditError::Yaml("YAML aliases are not supported".into()));
            }
            Event::DocumentEnd => break,
            _ => None,
        };
        if let Some(node) = done {
            match stack.last_mut() {
                None => root = Some(node),
                Some(Frame::Seq(_, items)) => items.push(node),
                Some(Frame::Map(_, entries, key)) => match key.take() {
                    Some(k) => entries.push((k, node)),
                    None => *key = Some(node),
                },
            }
        }
    }
    root.ok_or_else(|| EditError::Yaml("empty document".into()))
}

/// Where the frontmatter sits in the file.
struct Front<'a> {
    text: &'a str,
    /// Byte offset of the frontmatter in the whole text.
    start: usize,
    /// The line ending the file uses.
    eol: &'static str,
}

fn locate(text: &str) -> Result<Front<'_>, EditError> {
    let (front, _) = split_frontmatter(text).ok_or(EditError::NoFrontmatter)?;
    // `front` is a slice of `text`, so its offset is the distance of the pointers.
    let start = (front.as_ptr() as usize).saturating_sub(text.as_ptr() as usize);
    let first_line_end = text.find('\n').unwrap_or(text.len());
    let eol = if text[..first_line_end].ends_with('\r') {
        "\r\n"
    } else {
        "\n"
    };
    Ok(Front {
        text: front,
        start,
        eol,
    })
}

fn root_map(front: &Front<'_>) -> Result<SNode, EditError> {
    let root = parse_spans(front.text)?;
    if root.map().is_none() {
        return Err(EditError::Unsupported(
            "the frontmatter is not a map".into(),
        ));
    }
    Ok(root)
}

/// The single header entry `name`, or why there is none.
pub(crate) fn header_entry<'a>(
    root: &'a SNode,
    name: &'a str,
) -> Result<Option<&'a (SNode, SNode)>, EditError> {
    let mut found = root.entries(name);
    let first = found.next();
    if found.next().is_some() {
        return Err(EditError::Ambiguous(format!(
            "the header has `{name}` more than once"
        )));
    }
    Ok(first)
}

/// True when the header has the field `name` (once or more).
pub fn header_has(text: &str, name: &str) -> Result<bool, EditError> {
    let front = locate(text)?;
    let root = root_map(&front)?;
    Ok(root.entries(name).next().is_some())
}

/// A string as a YAML double-quoted scalar on one line.
pub fn yaml_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The byte range of a one-line scalar as written, quotes included. The
/// parser's end position of a quoted scalar can run past trailing blanks and
/// a comment, so the end is found here: the closing quote, or for a plain
/// scalar the length of its text (a one-line plain scalar is written as it reads).
fn scalar_range(front: &str, node: &SNode) -> Result<(usize, usize), EditError> {
    let Some((text, style)) = node.scalar() else {
        return Err(EditError::Unsupported("not a single value".into()));
    };
    let s = node.start;
    let rest = &front[s..];
    let unsupported = || EditError::Unsupported("cannot find the end of the value".into());
    let end = match style {
        ScalarStyle::Plain => {
            if !rest.starts_with(text) {
                return Err(unsupported());
            }
            s + text.len()
        }
        ScalarStyle::DoubleQuoted => {
            let mut escaped = false;
            let mut close = None;
            for (i, c) in rest.char_indices().skip(1) {
                match c {
                    '\\' if !escaped => escaped = true,
                    '"' if !escaped => {
                        close = Some(i);
                        break;
                    }
                    '\n' => break,
                    _ => escaped = false,
                }
            }
            s + close.ok_or_else(unsupported)? + 1
        }
        ScalarStyle::SingleQuoted => {
            let b = rest.as_bytes();
            let mut i = 1;
            let mut close = None;
            while i < b.len() && b[i] != b'\n' {
                if b[i] == b'\'' {
                    if b.get(i + 1) == Some(&b'\'') {
                        i += 2;
                        continue;
                    }
                    close = Some(i);
                    break;
                }
                i += 1;
            }
            s + close.ok_or_else(unsupported)? + 1
        }
        _ => return Err(unsupported()),
    };
    Ok((s, end))
}

/// Lines with their endings.
fn lines(s: &str) -> Vec<&str> {
    s.split_inclusive('\n').collect()
}

/// Check that `new` differs from `old` only in lines `[from, to)` of `old`
/// (0-based), which became `added` more lines in `new`.
fn only_lines_changed(
    old: &str,
    new: &str,
    from: usize,
    to: usize,
    added: usize,
) -> Result<(), EditError> {
    let (a, b) = (lines(old), lines(new));
    if b.len() != a.len() + added {
        return Err(EditError::Unverified(format!(
            "expected {} lines, found {}",
            a.len() + added,
            b.len()
        )));
    }
    let same_before = a[..from.min(a.len())] == b[..from.min(b.len())];
    let tail = a.len().saturating_sub(to);
    let same_after = a[a.len() - tail..] == b[b.len() - tail..];
    if same_before && same_after {
        Ok(())
    } else {
        Err(EditError::Unverified(
            "a line outside the edited part changed".into(),
        ))
    }
}

/// Replace `[start, end)` of the frontmatter (front-relative byte offsets) in
/// the whole text.
fn splice(text: &str, front: &Front<'_>, start: usize, end: usize, with: &str) -> String {
    let (s, e) = (front.start + start, front.start + end);
    format!("{}{with}{}", &text[..s], &text[e..])
}

/// 0-based line index in the whole text of a 1-based frontmatter line.
fn text_line(text: &str, front: &Front<'_>, front_line: usize) -> usize {
    text[..front.start].matches('\n').count() + front_line.saturating_sub(1)
}

/// Replace the value of a header field that is written on one line with
/// `new_value` (YAML text, one line). The rest of that line (a comment) and
/// every other line stay as they are.
pub fn set_header_value(text: &str, name: &str, new_value: &str) -> Result<String, EditError> {
    if new_value.contains(['\n', '\r']) {
        return Err(EditError::Unsupported(
            "the new value must fit on one line".into(),
        ));
    }
    let front = locate(text)?;
    let root = root_map(&front)?;
    let Some((key, value)) = header_entry(&root, name)? else {
        return Err(EditError::NotFound(format!("the header has no `{name}`")));
    };
    if !value.one_line_scalar() || key.start_line != value.start_line {
        return Err(EditError::Unsupported(format!(
            "`{name}` is not a single value on its own line; change it by hand"
        )));
    }
    let out = if value.start == value.end {
        // An empty value: the parser places it at the colon. Write the value
        // right after the colon that follows the key.
        let colon = front.text[key.end..]
            .find(':')
            .map(|i| key.end + i + 1)
            .ok_or_else(|| EditError::Unsupported(format!("cannot find the colon of `{name}`")))?;
        splice(text, &front, colon, colon, &format!(" {new_value}"))
    } else {
        let (s, e) = scalar_range(front.text, value)?;
        splice(text, &front, s, e, new_value)
    };
    let line = text_line(text, &front, key.start_line);
    only_lines_changed(text, &out, line, line + 1, 0)?;
    Ok(out)
}

/// The text with `reviewed` set to `false` or a date. Only that line changes.
/// A quoted value stays quoted the same way, so a comment after it keeps
/// reading the same.
pub fn set_reviewed(text: &str, value: Reviewed) -> Result<String, EditError> {
    let v = match value {
        Reviewed::On(d) => d.to_string(),
        _ => "false".to_string(),
    };
    let front = locate(text)?;
    let root = root_map(&front)?;
    let quote = match header_entry(&root, "reviewed")? {
        Some((_, value)) => match value.scalar() {
            Some((_, ScalarStyle::SingleQuoted)) => "'",
            Some((_, ScalarStyle::DoubleQuoted)) => "\"",
            _ => "",
        },
        None => "",
    };
    set_header_value(text, "reviewed", &format!("{quote}{v}{quote}"))
}

/// Append header lines (without line endings) just before the closing `---`,
/// in the file's line ending. Nothing else changes.
pub fn append_header_lines(text: &str, new_lines: &[String]) -> Result<String, EditError> {
    if new_lines.iter().any(|l| l.contains(['\n', '\r'])) {
        return Err(EditError::Unsupported(
            "a header line has a line break".into(),
        ));
    }
    let front = locate(text)?;
    let at = front.start + front.text.len();
    let mut add = String::new();
    // A frontmatter that does not end in a line break would glue the first new line on.
    if !front.text.is_empty() && !front.text.ends_with('\n') {
        add.push_str(front.eol);
    }
    for l in new_lines {
        add.push_str(l);
        add.push_str(front.eol);
    }
    let out = format!("{}{add}{}", &text[..at], &text[at..]);
    let line = text[..at].matches('\n').count();
    only_lines_changed(text, &out, line, line, new_lines.len())?;
    Ok(out)
}

/// One deadline entry addressed by its date and a part of its `what`.
fn find_deadline<'a>(root: &'a SNode, date: NaiveDate, what: &str) -> Result<&'a SNode, EditError> {
    let needle = what.trim().to_lowercase();
    if needle.is_empty() {
        return Err(EditError::NotFound(
            "give a part of the deadline's text to address it".into(),
        ));
    }
    let Some((_, list)) = header_entry(root, "deadlines")? else {
        return Err(EditError::NotFound("the sheet has no `deadlines`".into()));
    };
    let Kind::Seq(items) = &list.kind else {
        return Err(EditError::Unsupported("`deadlines` is not a list".into()));
    };
    let field = |item: &SNode, f: &str| -> Option<String> {
        let mut e = item.entries(f);
        let one = e.next()?;
        if e.next().is_some() {
            return None;
        }
        one.1.scalar().map(|(t, _)| t.to_string())
    };
    let on_date: Vec<&SNode> = items
        .iter()
        .filter(|i| field(i, "date").and_then(|d| parse_iso_date(&d)) == Some(date))
        .collect();
    let hits: Vec<&SNode> = on_date
        .iter()
        .copied()
        .filter(|i| field(i, "what").is_some_and(|w| w.to_lowercase().contains(&needle)))
        .collect();
    match hits.as_slice() {
        [one] => Ok(one),
        [] if on_date.is_empty() => Err(EditError::NotFound(format!("no deadline on {date}"))),
        [] => Err(EditError::NotFound(format!(
            "no deadline on {date} has {what:?} in its text"
        ))),
        many => Err(EditError::Ambiguous(format!(
            "{} deadlines on {date} match {what:?}; give more of the text",
            many.len()
        ))),
    }
}

/// Set `done` of one deadline, addressed by its date and a unique part of its
/// `what` (case-insensitive). An existing `done` value is replaced in place; a
/// missing one is added to a flow entry (`{date: .., what: ..}`) before its
/// closing brace, or as a new line at the end of a block entry. Every line
/// outside that entry stays byte-identical.
pub fn set_deadline_done(
    text: &str,
    date: NaiveDate,
    what: &str,
    done: bool,
) -> Result<String, EditError> {
    let front = locate(text)?;
    let root = root_map(&front)?;
    let item = find_deadline(&root, date, what)?;
    let value = if done { "true" } else { "false" };
    let mut existing = item.entries("done");
    if let Some((_, v)) = existing.next() {
        if existing.next().is_some() {
            return Err(EditError::Ambiguous("the deadline has `done` twice".into()));
        }
        if !v.one_line_scalar() {
            return Err(EditError::Unsupported(
                "the deadline's `done` is not a single value; change it by hand".into(),
            ));
        }
        let out = if v.start == v.end {
            let colon = front.text[v.start..]
                .find(':')
                .map(|i| v.start + i + 1)
                .ok_or_else(|| EditError::Unsupported("cannot find the colon of `done`".into()))?;
            splice(text, &front, colon, colon, &format!(" {value}"))
        } else {
            let (s, e) = scalar_range(front.text, v)?;
            splice(text, &front, s, e, value)
        };
        let line = text_line(text, &front, v.start_line);
        only_lines_changed(text, &out, line, line + 1, 0)?;
        return Ok(out);
    }
    if !done {
        // No `done` means not done.
        return Ok(text.to_string());
    }
    let entries = item.map().unwrap_or_default();
    if front.text[item.start..].starts_with('{') {
        // Flow entry: `end` is the closing brace.
        if !front.text[item.end..].starts_with('}') {
            return Err(EditError::Unsupported(
                "cannot find the end of the deadline entry".into(),
            ));
        }
        let sep = if entries.is_empty() { "" } else { ", " };
        let out = splice(
            text,
            &front,
            item.end,
            item.end,
            &format!("{sep}done: true"),
        );
        let first = text_line(text, &front, item.start_line);
        let end_line = text_line(text, &front, item.end_line);
        only_lines_changed(text, &out, first, end_line + 1, 0)?;
        return Ok(out);
    }
    // Block entry: add a line after its last value, which must be on one line.
    let Some((key0, _)) = entries.first() else {
        return Err(EditError::Unsupported("the deadline entry is empty".into()));
    };
    let Some((_, last_value)) = entries.last() else {
        return Err(EditError::Unsupported("the deadline entry is empty".into()));
    };
    if !last_value.one_line_scalar() {
        return Err(EditError::Unsupported(
            "the deadline's last field spans several lines; add `done: true` by hand".into(),
        ));
    }
    let line_end = front.text[last_value.end..]
        .find('\n')
        .map(|i| last_value.end + i + 1)
        .ok_or_else(|| EditError::Unsupported("the deadline entry has no line end".into()))?;
    let indent = " ".repeat(key0.start_col);
    let insert = format!("{indent}done: true{}", front.eol);
    let out = splice(text, &front, line_end, line_end, &insert);
    let value_line = text_line(text, &front, last_value.end_line);
    only_lines_changed(text, &out, value_line + 1, value_line + 1, 1)?;
    Ok(out)
}

/// Parse `old` and `new` at `loc` and check that the sheets are equal once
/// `change` is applied to the old one, and that both produce the same issues.
pub fn verify_model_change(
    old: &str,
    new: &str,
    loc: &Location<'_>,
    cfg: &Config,
    change: impl FnOnce(&mut Sheet),
) -> Result<(), EditError> {
    let a = parse_sheet(old, loc, cfg);
    let b = parse_sheet(new, loc, cfg);
    let (Some(mut sa), Some(sb)) = (a.sheet, b.sheet) else {
        return Err(EditError::Unverified("the sheet does not load".into()));
    };
    change(&mut sa);
    if sa != sb {
        return Err(EditError::Unverified(
            "the parsed sheet changed in more than the intended field".into(),
        ));
    }
    let msgs = |p: &[crate::report::Finding]| -> Vec<String> {
        p.iter().map(|f| f.message.clone()).collect()
    };
    let (ma, mb) = (msgs(&a.issues), msgs(&b.issues));
    if ma != mb {
        let gone: Vec<&String> = ma.iter().filter(|m| !mb.contains(m)).collect();
        let new: Vec<&String> = mb.iter().filter(|m| !ma.contains(m)).collect();
        return Err(EditError::Unverified(format!(
            "the edit changed the sheet's issues (before only: {gone:?}; after only: {new:?})"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        parse_iso_date(s).unwrap()
    }

    const SHEET: &str = "---\nid: 2026-01-01-x-y # the id\ntitle: \"T: x\"\nvault: auto\ntype: letter\nsubject: s1\ncounterparty: X\ndoc_date: 2026-01-01\nsource: a.pdf\nstatus: open\nreviewed: false   # not yet\nfacts: []\ndeadlines:\n  - {date: 2026-02-01, what: Cancel the contract, action: \"send letter\"}\n  - date: 2026-03-01\n    what: Pay the rest\n    action: transfer\n  - {date: 2026-04-01, what: Done before, done: false}\n---\nreviewed: 2020-01-01 in the body\n";

    fn changed_lines(a: &str, b: &str) -> Vec<usize> {
        let (x, y) = (lines(a), lines(b));
        (0..x.len().max(y.len()))
            .filter(|i| x.get(*i) != y.get(*i))
            .collect()
    }

    #[test]
    fn reviewed_changes_one_line_and_keeps_the_comment() {
        let out = set_reviewed(SHEET, Reviewed::On(d("2026-12-04"))).unwrap();
        assert_eq!(changed_lines(SHEET, &out), [10]);
        assert!(out.contains("reviewed: 2026-12-04   # not yet\n"));
        assert!(out.ends_with("reviewed: 2020-01-01 in the body\n"));
        let back = set_reviewed(&out, Reviewed::Draft(false)).unwrap();
        assert_eq!(back, SHEET);
    }

    #[test]
    fn empty_value_and_quoted_value() {
        let t = SHEET.replace("reviewed: false   # not yet", "reviewed:");
        let out = set_reviewed(&t, Reviewed::On(d("2026-12-04"))).unwrap();
        assert!(out.contains("\nreviewed: 2026-12-04\n"), "{out}");
        // A quoted value is replaced whole, quotes included; the comment stays.
        let t = SHEET.replace("reviewed: false", "reviewed: \"2026-01-02\"");
        let out = set_header_value(&t, "reviewed", "false").unwrap();
        assert!(out.contains("\nreviewed: false   # not yet\n"), "{out}");
        let t = SHEET.replace("reviewed: false", "reviewed: 'it''s \"x\"'");
        let out = set_header_value(&t, "reviewed", "false").unwrap();
        assert!(out.contains("\nreviewed: false   # not yet\n"), "{out}");
        let t = SHEET.replace("reviewed: false", "reviewed: \"a \\\" b\"");
        let out = set_header_value(&t, "reviewed", "false").unwrap();
        assert!(out.contains("\nreviewed: false   # not yet\n"), "{out}");
        // set_reviewed keeps the quote style.
        let t = SHEET.replace("reviewed: false", "reviewed: \"2026-01-02\"");
        let out = set_reviewed(&t, Reviewed::Draft(false)).unwrap();
        assert!(out.contains("\nreviewed: \"false\"   # not yet\n"), "{out}");
        let t = SHEET.replace("reviewed: false", "reviewed: 'false'");
        let out = set_reviewed(&t, Reviewed::On(d("2026-12-04"))).unwrap();
        assert!(
            out.contains("\nreviewed: '2026-12-04'   # not yet\n"),
            "{out}"
        );
    }

    #[test]
    fn refusals() {
        assert_eq!(
            set_reviewed("no front", Reviewed::Draft(false)),
            Err(EditError::NoFrontmatter)
        );
        let t = SHEET.replace("reviewed: false   # not yet\n", "");
        assert!(matches!(
            set_reviewed(&t, Reviewed::Draft(false)),
            Err(EditError::NotFound(_))
        ));
        let t = SHEET.replace("facts: []", "facts: []\nreviewed: false");
        assert!(matches!(
            set_reviewed(&t, Reviewed::Draft(false)),
            Err(EditError::Ambiguous(_))
        ));
        let t = SHEET.replace("reviewed: false   # not yet", "reviewed: |\n  2026-01-01");
        assert!(matches!(
            set_reviewed(&t, Reviewed::Draft(false)),
            Err(EditError::Unsupported(_))
        ));
        assert!(set_header_value(SHEET, "title", "a\nb").is_err());
    }

    #[test]
    fn append_lines_before_the_closing_marker() {
        let out = append_header_lines(
            SHEET,
            &["originals:".into(), "  - {file: a, sha256: b}".into()],
        )
        .unwrap();
        assert!(out.contains("done: false}\noriginals:\n  - {file: a, sha256: b}\n---\n"));
        let crlf = SHEET.replace('\n', "\r\n");
        let out = append_header_lines(&crlf, &["x: 1".into()]).unwrap();
        assert!(out.contains("done: false}\r\nx: 1\r\n---\r\n"));
    }

    #[test]
    fn deadline_done_in_flow_block_and_existing_entries() {
        let out = set_deadline_done(SHEET, d("2026-02-01"), "cancel", true).unwrap();
        assert_eq!(changed_lines(SHEET, &out), [13]);
        assert!(out.contains("action: \"send letter\", done: true}\n"));
        let out = set_deadline_done(SHEET, d("2026-03-01"), "PAY", true).unwrap();
        assert!(
            out.contains("    action: transfer\n    done: true\n  - {date: 2026-04-01"),
            "{out}"
        );
        let out = set_deadline_done(SHEET, d("2026-04-01"), "before", true).unwrap();
        assert_eq!(changed_lines(SHEET, &out), [17]);
        assert!(out.contains("done: true}"));
        // Not done where nothing says done: unchanged.
        assert_eq!(
            set_deadline_done(SHEET, d("2026-02-01"), "cancel", false).unwrap(),
            SHEET
        );
        assert!(matches!(
            set_deadline_done(SHEET, d("2026-02-02"), "cancel", true),
            Err(EditError::NotFound(_))
        ));
        assert!(matches!(
            set_deadline_done(SHEET, d("2026-02-01"), "zzz", true),
            Err(EditError::NotFound(_))
        ));
        let two = SHEET.replace("what: Done before", "what: Cancel twice");
        let two = two.replace("2026-04-01", "2026-02-01");
        assert!(matches!(
            set_deadline_done(&two, d("2026-02-01"), "cancel", true),
            Err(EditError::Ambiguous(_))
        ));
    }

    #[test]
    fn deadline_with_multiline_last_field_is_refused() {
        let t = SHEET.replace(
            "    action: transfer\n",
            "    action: >\n      transfer\n      soon\n",
        );
        assert!(matches!(
            set_deadline_done(&t, d("2026-03-01"), "pay", true),
            Err(EditError::Unsupported(_))
        ));
    }

    #[test]
    fn quoting_and_header_has() {
        assert_eq!(yaml_quote("a\"b\\c\nd"), "\"a\\\"b\\\\c\\nd\"");
        assert!(header_has(SHEET, "deadlines").unwrap());
        assert!(!header_has(SHEET, "originals").unwrap());
    }

    #[test]
    fn model_verification() {
        let loc = Location {
            vault: "auto",
            file_stem: "2026-01-01-x-y",
            rel_path: "auto/akten/2026-01-01-x-y.md",
        };
        let cfg = Config::default();
        let out = set_reviewed(SHEET, Reviewed::On(d("2026-12-04"))).unwrap();
        verify_model_change(SHEET, &out, &loc, &cfg, |s| {
            s.reviewed = Reviewed::On(d("2026-12-04"))
        })
        .unwrap();
        let wrong = verify_model_change(SHEET, &out, &loc, &cfg, |_| {});
        assert!(matches!(wrong, Err(EditError::Unverified(_))));
    }
}
