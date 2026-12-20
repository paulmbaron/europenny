//! Parsing of one fact sheet: frontmatter split, YAML, typed model, structure issues.
//!
//! Loading is lenient: whenever the YAML parses and `subject` is readable the sheet
//! stays in the model. Every problem becomes an issue; nothing disappears silently.

use std::collections::{BTreeMap, HashSet};

use chrono::NaiveDate;

use crate::model::{Config, Deadline, Fact, Level, Reviewed, Scope, Sheet, Status, Value};
use crate::report::{Finding, Severity};
use crate::yaml::{Node, Resolved, duplicate_keys, parse_yaml};

const HEADER_FIELDS: &[&str] = &[
    "id",
    "title",
    "vault",
    "type",
    "subject",
    "subject_type",
    "counterparty",
    "doc_date",
    "received",
    "source",
    "originals",
    "pages_seen",
    "read",
    "refs",
    "status",
    "supersedes",
    "reviewed",
    "generated_by",
    "tax",
    "facts",
    "deadlines",
];
pub(crate) const FACT_FIELDS: &[&str] = &["key", "value", "unit", "level", "note", "scope"];
pub(crate) const DEADLINE_FIELDS: &[&str] = &["date", "what", "action", "done"];
const ORIGINAL_FIELDS: &[&str] = &["file", "sha256"];

pub(crate) fn get<'a>(map: &'a [(String, Node)], key: &str) -> Option<&'a Node> {
    map.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// Where a sheet file sits, for the id and vault checks.
#[derive(Debug, Clone, Copy)]
pub struct Location<'a> {
    pub vault: &'a str,
    pub file_stem: &'a str,
    /// Path relative to the data folder, forward slashes.
    pub rel_path: &'a str,
}

/// Result of parsing one file. `sheet` is `None` only when the YAML is unreadable
/// or `subject` is missing.
#[derive(Debug)]
pub struct Parsed {
    pub sheet: Option<Sheet>,
    pub issues: Vec<Finding>,
    /// Reasons why deadlines of this sheet may be missing or wrong. Empty when none.
    /// A sheet that did not load always has at least one.
    pub deadline_risks: Vec<String>,
}

pub(crate) struct Ctx<'a> {
    pub(crate) sheet: String,
    pub(crate) path: &'a str,
    pub(crate) subject: Option<String>,
    pub(crate) issues: Vec<Finding>,
    pub(crate) risks: Vec<String>,
}

impl Ctx<'_> {
    /// Note that deadlines of this sheet may be missing or wrong.
    pub(crate) fn risk(&mut self, reason: impl Into<String>) {
        let r = reason.into();
        if !self.risks.contains(&r) {
            self.risks.push(r);
        }
    }

    fn done(self, sheet: Option<Sheet>) -> Parsed {
        let mut risks = self.risks;
        if sheet.is_none() && risks.is_empty() {
            risks.push("sheet did not load".to_string());
        }
        Parsed {
            sheet,
            issues: self.issues,
            deadline_risks: risks,
        }
    }

    /// Report duplicate keys of a map. For single-valued fields only the first is used;
    /// the list fields `facts` and `deadlines` are read from every occurrence.
    pub(crate) fn duplicates(&mut self, map: &[(String, Node)], what: &str) {
        for k in duplicate_keys(map) {
            let effect = if matches!(k.as_str(), "facts" | "deadlines") {
                "all occurrences are read"
            } else {
                "only the first is used"
            };
            self.err(Some(&k), format!("duplicate key `{k}` in {what}; {effect}"));
            self.risk(format!("duplicate key `{k}` in {what}"));
        }
    }

    /// Warn where YAML cut a plain scalar at ` #` (a likely drafting slip).
    pub(crate) fn comment_warnings(&mut self, front: &str) {
        let mut block_indent: Option<usize> = None;
        let mut fact_key: Option<String> = None;
        for (n, raw) in front.lines().enumerate() {
            let line = raw.trim_end();
            let t = line.trim_start();
            let indent = line.len() - t.len();
            if let Some(bi) = block_indent {
                if t.is_empty() || indent > bi {
                    continue;
                }
                block_indent = None;
            }
            if t.is_empty() || t.starts_with('#') {
                continue;
            }
            if indent == 0 && !t.starts_with('-') {
                fact_key = None;
            }
            if let Some(k) = field_value(t, "key") {
                fact_key = Some(k);
            }
            if matches!(
                t.rsplit(' ').next(),
                Some("|" | "|-" | "|+" | ">" | ">-" | ">+")
            ) {
                block_indent = Some(indent);
            }
            let Some(cut) = comment_start(line) else {
                continue;
            };
            let before = line[..cut].trim_end();
            let closed = before.ends_with(['}', ']', '"', '\'']);
            let Some((field, value)) = split_field(before) else {
                continue;
            };
            if value.is_empty() || closed || value.starts_with(['|', '>', '&', '*', '!']) {
                continue;
            }
            let key = fact_key.clone();
            self.warn(
                key.as_deref(),
                format!(
                    "frontmatter line {}: the text after `#` in `{field}` was treated as a comment; quote the value if the `#` belongs to it",
                    n + 1
                ),
            );
        }
    }

    fn push(&mut self, sev: Severity, key: Option<&str>, msg: impl Into<String>) {
        self.issues.push(Finding::structure(
            sev,
            &self.sheet,
            self.path,
            self.subject.as_deref(),
            key,
            msg.into(),
        ));
    }
    pub(crate) fn err(&mut self, key: Option<&str>, msg: impl Into<String>) {
        self.push(Severity::Error, key, msg);
    }
    pub(crate) fn warn(&mut self, key: Option<&str>, msg: impl Into<String>) {
        self.push(Severity::Warning, key, msg);
    }

    /// Warn about field names that are not in the schema, with a hint when close.
    pub(crate) fn unknown_fields(
        &mut self,
        map: &[(String, Node)],
        known: &[&str],
        what: &str,
        risky: bool,
    ) {
        for (name, _) in map {
            if known.contains(&name.as_str()) {
                continue;
            }
            let hint = closest(name, known)
                .map(|k| format!(" (did you mean `{k}`?)"))
                .unwrap_or_default();
            self.warn(
                None,
                format!("unknown field `{name}` in {what}; it is ignored{hint}"),
            );
            if risky {
                self.risk(format!("unknown field `{name}` in {what}"));
            }
        }
    }
}

/// Byte offset of a ` #` comment start outside quotes, if any. A quote only opens a
/// quoted scalar at the start of a value, so an apostrophe inside a word is ignored.
fn comment_start(line: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut prev: Option<char> = None; // previous character
    let mut last_sig: Option<char> = None; // previous non-blank character
    for (i, c) in line.char_indices() {
        match quote {
            Some(q) => {
                if q == '"' && c == '\\' && !escaped {
                    escaped = true;
                } else {
                    if c == q && !escaped {
                        quote = None;
                    }
                    escaped = false;
                }
            }
            None => {
                let opens = matches!(last_sig, None | Some(':' | ',' | '[' | '{' | '-'));
                if (c == '"' || c == '\'') && opens {
                    quote = Some(c);
                } else if c == '#' && prev.is_some_and(char::is_whitespace) {
                    return Some(i);
                }
            }
        }
        prev = Some(c);
        if !c.is_whitespace() {
            last_sig = Some(c);
        }
    }
    None
}

/// Split `- field: value` or `field: value` at the first `: `. The value may be empty.
fn split_field(s: &str) -> Option<(&str, &str)> {
    let s = s.trim_start().trim_start_matches("- ").trim_start();
    let s = s.trim_start_matches('{').trim_start();
    let p = s.find(": ").or_else(|| s.strip_suffix(':').map(str::len))?;
    let field = s[..p].trim();
    let value = s[p + 1..].trim();
    (!field.is_empty()).then_some((field, value))
}

/// The value of `name:` on a block or flow line, up to `,`, `}` or the end.
fn field_value(t: &str, name: &str) -> Option<String> {
    let t = t
        .trim_start_matches("- ")
        .trim_start()
        .trim_start_matches('{');
    let rest = t.trim_start().strip_prefix(name)?.strip_prefix(':')?;
    let v = rest
        .split([',', '}'])
        .next()?
        .trim()
        .trim_matches(['"', '\'']);
    (!v.is_empty()).then(|| v.to_string())
}

fn levenshtein(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != *cb);
            cur.push((prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

/// The known name closest to `name`, if close enough to be a likely misspelling.
fn closest<'a>(name: &str, known: &[&'a str]) -> Option<&'a str> {
    let lower = name.to_ascii_lowercase();
    known
        .iter()
        .map(|k| (levenshtein(&lower, k), *k))
        .filter(|(d, k)| *d <= 2.min(k.len() / 2))
        .min_by_key(|(d, _)| *d)
        .map(|(_, k)| k)
}

/// Split `---` delimited frontmatter from the body. Accepts a BOM and CRLF.
pub fn split_frontmatter(text: &str) -> Option<(&str, &str)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.split_inclusive('\n');
    let first = lines.next()?;
    if first.trim_end() != "---" {
        return None;
    }
    let mut offset = first.len();
    for line in lines {
        if line.trim_end() == "---" {
            let front = &text[first.len()..offset];
            let body = &text[offset + line.len()..];
            return Some((front, body));
        }
        offset += line.len();
    }
    None
}

/// Parse an ISO `YYYY-MM-DD` date, strictly (ten characters).
pub fn parse_iso_date(s: &str) -> Option<NaiveDate> {
    let s = s.trim();
    if s.len() != 10 {
        return None;
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

/// Fact keys and subjects: lowercase letters (Unicode allowed, so `miete-müller` is
/// fine), ASCII digits, `_`, `-`, `.`. Upper case and spaces are not allowed.
pub fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-' | '.'))
}

fn parse_level(s: &str, cfg: &Config) -> Option<Level> {
    let t = s.trim();
    match t.to_ascii_lowercase().as_str() {
        "document" => Some(Level::Document),
        "user" => Some(Level::User),
        "estimate" => Some(Level::Estimate),
        _ => cfg
            .user_aliases()
            .iter()
            .any(|a| a.trim().eq_ignore_ascii_case(t))
            .then_some(Level::User),
    }
}

fn is_currency(unit: &str) -> bool {
    unit.len() == 3 && unit.chars().all(|c| c.is_ascii_uppercase())
}

/// Best effort: find `subject:` in YAML that does not parse, so the problem can be
/// attributed to its subject.
fn guess_subject(front: &str) -> Option<String> {
    front.lines().find_map(|l| {
        let v = l.strip_prefix("subject:")?;
        let v = v.trim().trim_matches(['"', '\'']).to_string();
        valid_key(&v).then_some(v)
    })
}

/// Text of a non-null scalar.
pub(crate) fn text_of(n: &Node) -> Option<String> {
    match n.resolve()? {
        Resolved::Null => None,
        _ => n.raw_nonempty(),
    }
}

pub(crate) fn req_text(cx: &mut Ctx<'_>, map: &[(String, Node)], name: &str) -> String {
    match get(map, name) {
        None => {
            cx.err(None, format!("missing required field `{name}`"));
            String::new()
        }
        Some(n) => match text_of(n) {
            Some(s) => s,
            None => {
                cx.err(
                    None,
                    format!(
                        "field `{name}` must be a non-empty string, found {}",
                        describe(n)
                    ),
                );
                String::new()
            }
        },
    }
}

pub(crate) fn describe(n: &Node) -> &'static str {
    match n.resolve() {
        Some(Resolved::Null) => "empty",
        _ => n.kind(),
    }
}

pub(crate) fn date_of(n: &Node) -> Option<NaiveDate> {
    match n.resolve()? {
        Resolved::Date(d) => Some(d),
        _ => None,
    }
}

pub(crate) fn opt_string(map: &[(String, Node)], name: &str) -> Option<String> {
    get(map, name).and_then(text_of)
}

/// True when `s` holds a line break, tab or other control character, or a
/// Unicode line or paragraph separator: text that must not reach a one-line
/// field, because a renderer would print it as a forged line.
pub fn has_control_chars(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{85}'))
}

/// An error when the one-line field `what` holds a control character.
pub(crate) fn one_line_field(cx: &mut Ctx<'_>, key: Option<&str>, what: &str, value: &str) {
    if has_control_chars(value) {
        cx.err(
            key,
            format!("{what} contains a line break, tab or control character; write it on one line"),
        );
    }
}

/// Parse the text of one sheet file.
pub fn parse_sheet(text: &str, loc: &Location<'_>, cfg: &Config) -> Parsed {
    let mut cx = Ctx {
        sheet: loc.file_stem.to_string(),
        path: loc.rel_path,
        subject: None,
        issues: Vec::new(),
        risks: Vec::new(),
    };
    let Some((front, body)) = split_frontmatter(text) else {
        cx.err(None, "no YAML frontmatter between `---` lines");
        return cx.done(None);
    };
    let doc = match parse_yaml(front) {
        Ok(d) => d,
        Err(e) => {
            cx.subject = guess_subject(front);
            cx.err(None, format!("frontmatter is not valid YAML: {e}"));
            return cx.done(None);
        }
    };
    if doc.trailing {
        cx.err(
            None,
            "content after the end of the first YAML document in the frontmatter (`...` or a second `---`) is ignored",
        );
        cx.risk("content after the first YAML document is ignored");
    }
    let Node::Map(map) = doc.root else {
        cx.err(None, "frontmatter is not a map");
        return cx.done(None);
    };

    // Subject first: without it the sheet cannot be placed anywhere.
    let subject = match get(&map, "subject").and_then(text_of) {
        Some(s) => s,
        None => {
            cx.err(
                None,
                "missing required field `subject`; the sheet cannot be placed and is not loaded",
            );
            return cx.done(None);
        }
    };
    cx.subject = Some(subject.clone());
    if !valid_key(&subject) {
        cx.err(
            None,
            "subject must use lowercase letters, digits, `_`, `-` and `.` only",
        );
    }

    let id = match get(&map, "id").and_then(text_of) {
        Some(id) => id,
        None => {
            cx.err(None, "missing required field `id`; the file name is used");
            loc.file_stem.to_string()
        }
    };
    cx.sheet = id.clone();
    if id != loc.file_stem {
        cx.err(
            None,
            format!("id `{id}` does not match file name `{}`", loc.file_stem),
        );
    }

    cx.duplicates(&map, "the header");
    cx.unknown_fields(&map, HEADER_FIELDS, "the header", true);
    cx.comment_warnings(front);

    let title = req_text(&mut cx, &map, "title");
    let vault = match get(&map, "vault").and_then(text_of) {
        Some(v) => v,
        None => {
            cx.err(
                None,
                "missing required field `vault`; the folder name is used",
            );
            loc.vault.to_string()
        }
    };
    if vault != loc.vault {
        cx.err(
            None,
            format!("vault `{vault}` does not match folder `{}`", loc.vault),
        );
    }
    let counterparty = req_text(&mut cx, &map, "counterparty");

    let type_s = req_text(&mut cx, &map, "type");
    let doc_type = Some(type_s.trim().to_lowercase()).filter(|t| !t.is_empty());
    let subject_type = match get(&map, "subject_type") {
        None => None,
        Some(n) => match text_of(n) {
            Some(s) => Some(s.trim().to_lowercase()).filter(|t| !t.is_empty()),
            None => {
                cx.warn(
                    None,
                    format!(
                        "field `subject_type` must be a string, found {}; ignored",
                        describe(n)
                    ),
                );
                None
            }
        },
    };
    let status_s = req_text(&mut cx, &map, "status");
    let status = Status::parse(&status_s);
    if status.is_none() && !status_s.is_empty() {
        cx.err(None, format!("unknown status `{status_s}`"));
    }

    let doc_date = match get(&map, "doc_date") {
        None => {
            cx.err(None, "missing required field `doc_date`");
            None
        }
        Some(n) => {
            let d = date_of(n);
            if d.is_none() {
                cx.err(None, "field `doc_date` is not an ISO date (YYYY-MM-DD)");
            }
            d
        }
    };
    let received = match get(&map, "received") {
        None => None,
        Some(n) if matches!(n.resolve(), Some(Resolved::Null)) => None,
        Some(n) => {
            let d = date_of(n);
            if d.is_none() {
                cx.err(None, "field `received` is not an ISO date (YYYY-MM-DD)");
            }
            d
        }
    };

    let source: Vec<String> = match get(&map, "source") {
        None => Vec::new(),
        Some(Node::Seq(items)) => items.iter().filter_map(text_of).collect(),
        Some(n) => text_of(n).into_iter().collect(),
    };
    if source.is_empty() {
        cx.err(
            None,
            "missing required field `source` (a path or mail reference)",
        );
    }

    let originals = parse_originals(&mut cx, &map);
    let read = crate::coverage::parse_read(&mut cx, &map);

    let reviewed = match get(&map, "reviewed").and_then(Node::resolve) {
        Some(Resolved::Bool(false)) => Reviewed::Draft(false),
        Some(Resolved::Date(d)) => Reviewed::On(d),
        None => {
            cx.err(
                None,
                "missing required field `reviewed` (`false` or a date)",
            );
            Reviewed::Draft(false)
        }
        Some(_) => {
            cx.err(
                None,
                "field `reviewed` must be `false` or an ISO date; treated as unreviewed",
            );
            Reviewed::Draft(false)
        }
    };

    let supersedes: Vec<String> = match get(&map, "supersedes") {
        None => Vec::new(),
        Some(Node::Seq(items)) => items.iter().filter_map(text_of).collect(),
        Some(n) => match text_of(n) {
            Some(s) => vec![s],
            None => {
                if !matches!(n.resolve(), Some(Resolved::Null)) {
                    cx.err(None, "field `supersedes` must be a list of ids");
                }
                Vec::new()
            }
        },
    };

    let mut refs = BTreeMap::new();
    match get(&map, "refs") {
        None => {}
        Some(Node::Map(m)) => {
            cx.duplicates(m, "refs");
            for (k, v) in m {
                match v.raw() {
                    Some(t) if !t.is_empty() => {
                        refs.insert(k.clone(), t.to_string());
                    }
                    Some(_) => {}
                    None => cx.warn(None, format!("refs.{k} is not a scalar; ignored")),
                }
            }
        }
        Some(n) if matches!(n.resolve(), Some(Resolved::Null)) => {}
        Some(_) => cx.err(None, "field `refs` must be a map"),
    }

    // List fields: every occurrence of a repeated field is read, so nothing is lost.
    let fact_items = list_items(&mut cx, &map, "facts", false);
    if fact_items.is_none() {
        cx.err(
            None,
            "missing required field `facts` (use `facts: []` for none)",
        );
    }
    let facts = parse_facts(&fact_items.unwrap_or_default(), &mut cx, cfg);
    let deadlines: Vec<Deadline> = list_items(&mut cx, &map, "deadlines", true)
        .unwrap_or_default()
        .iter()
        .enumerate()
        .filter_map(|(i, n)| parse_deadline(n, i, &mut cx, DEADLINE_FIELDS))
        .collect();

    for (what, value) in [
        ("field `id`", id.as_str()),
        ("field `title`", title.as_str()),
        ("field `vault`", vault.as_str()),
        ("field `type`", type_s.as_str()),
        ("field `subject`", subject.as_str()),
        ("field `counterparty`", counterparty.as_str()),
        (
            "field `subject_type`",
            subject_type.as_deref().unwrap_or_default(),
        ),
    ] {
        one_line_field(&mut cx, None, what, value);
    }
    for (k, v) in &refs {
        one_line_field(
            &mut cx,
            None,
            &format!("refs name `{}`", k.escape_debug()),
            k,
        );
        one_line_field(&mut cx, None, &format!("refs.{}", k.escape_debug()), v);
    }

    let sheet = Sheet {
        id,
        title,
        vault,
        doc_type,
        subject_type,
        subject,
        counterparty,
        doc_date,
        received,
        source,
        originals,
        pages_seen: opt_string(&map, "pages_seen"),
        read,
        refs,
        status,
        supersedes,
        reviewed,
        generated_by: opt_string(&map, "generated_by"),
        tax: opt_string(&map, "tax"),
        facts,
        deadlines,
        body: body.trim().to_string(),
        path: loc.rel_path.to_string(),
    };
    cx.done(Some(sheet))
}

/// True for a path that stays inside the folder it is relative to: not empty,
/// no root, drive letter or UNC prefix, no `..` or `.` segment, no backslash, no
/// empty segment. Forward slashes separate folders.
pub fn is_relative_inside(path: &str) -> bool {
    let p = path.trim();
    !p.is_empty()
        && !p.contains('\\')
        && !p.contains(':')
        && !p.starts_with('/')
        && p.split('/')
            .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

/// True for 64 hex digits (either case).
pub(crate) fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The optional `originals` list: `{file, sha256}` entries. A bad entry is an
/// error and left out; nothing else of the sheet is affected.
fn parse_originals(cx: &mut Ctx<'_>, map: &[(String, Node)]) -> Vec<crate::model::Original> {
    let items = match get(map, "originals") {
        None => return Vec::new(),
        Some(Node::Seq(items)) => items.clone(),
        Some(n) if matches!(n.resolve(), Some(Resolved::Null)) => return Vec::new(),
        Some(_) => {
            cx.err(
                None,
                "field `originals` must be a list of `{file: .., sha256: ..}`",
            );
            return Vec::new();
        }
    };
    let mut out = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let Node::Map(m) = item else {
            cx.err(
                None,
                format!("originals[{i}] is not a map; use `{{file: .., sha256: ..}}`"),
            );
            continue;
        };
        cx.unknown_fields(m, ORIGINAL_FIELDS, &format!("originals[{i}]"), false);
        cx.duplicates(m, &format!("originals[{i}]"));
        let file = get(m, "file").and_then(text_of);
        let sha = get(m, "sha256").and_then(text_of);
        match (file, sha) {
            (Some(f), Some(h)) if is_relative_inside(&f) && is_sha256(&h) => {
                out.push(crate::model::Original {
                    file: f,
                    sha256: h.to_ascii_lowercase(),
                });
            }
            (Some(f), _) if !is_relative_inside(&f) => cx.err(
                None,
                format!(
                    "originals[{i}].file must be a path inside the data folder with forward slashes, got `{f}`"
                ),
            ),
            (Some(_), Some(_)) => cx.err(
                None,
                format!("originals[{i}].sha256 must be 64 hex digits"),
            ),
            _ => cx.err(
                None,
                format!("originals[{i}] needs `file` and `sha256`; the entry is ignored"),
            ),
        }
    }
    out
}

/// The entries of every occurrence of a list field. `None` when the field is absent.
/// A malformed field is an error (and a deadline risk when `risky`).
pub(crate) fn list_items(
    cx: &mut Ctx<'_>,
    map: &[(String, Node)],
    name: &str,
    risky: bool,
) -> Option<Vec<Node>> {
    let mut found = false;
    let mut items: Vec<Node> = Vec::new();
    for (k, v) in map.iter().filter(|(k, _)| k == name) {
        found = true;
        match v {
            Node::Seq(list) => items.extend(list.iter().cloned()),
            n if matches!(n.resolve(), Some(Resolved::Null)) => {}
            _ => {
                cx.err(Some(k), format!("field `{name}` must be a list"));
                if risky {
                    cx.risk(format!("field `{name}` is malformed"));
                }
            }
        }
    }
    found.then_some(items)
}

fn parse_facts(items: &[Node], cx: &mut Ctx<'_>, cfg: &Config) -> Vec<Fact> {
    let mut seen = HashSet::new();
    let mut facts = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let Some(f) = parse_fact(item, i, cx, cfg, FACT_FIELDS) else {
            continue;
        };
        if seen.insert(f.key.clone()) {
            facts.push(f);
        } else {
            let key = f.key.clone();
            cx.err(
                Some(&key),
                "duplicate key within sheet; the later entry is ignored",
            );
        }
    }
    facts
}

pub(crate) fn parse_fact(
    item: &Node,
    idx: usize,
    cx: &mut Ctx<'_>,
    cfg: &Config,
    known: &[&str],
) -> Option<Fact> {
    let Node::Map(m) = item else {
        cx.err(
            None,
            format!("facts[{idx}] is not a map; use `{{key: .., value: .., level: ..}}`"),
        );
        return None;
    };
    cx.unknown_fields(m, known, &format!("facts[{idx}]"), false);
    cx.duplicates(m, &format!("facts[{idx}]"));
    let Some(key) = get(m, "key").and_then(text_of) else {
        cx.err(
            None,
            format!("facts[{idx}] has no `key`; the entry is ignored"),
        );
        return None;
    };
    let k = Some(key.as_str());
    if !valid_key(&key) {
        cx.err(
            k,
            "key must use lowercase letters, digits, `_`, `-` and `.` only",
        );
    }
    let unit = opt_string(m, "unit");
    let value = match get(m, "value").and_then(Node::resolve) {
        None => {
            let found = get(m, "value").map(describe).unwrap_or("nothing");
            cx.err(
                k,
                format!("fact has no scalar `value` (found {found}); the entry is ignored"),
            );
            return None;
        }
        Some(Resolved::Null) => {
            cx.err(k, "fact has an empty `value`; the entry is ignored");
            return None;
        }
        Some(Resolved::Text(s)) if s.is_empty() => {
            cx.err(k, "fact has an empty `value`; the entry is ignored");
            return None;
        }
        Some(Resolved::Num(mut d)) => {
            if unit.as_deref().is_some_and(is_currency) && d.scale() < 2 {
                d.rescale(2);
            }
            Value::Number(d)
        }
        Some(Resolved::Bool(b)) => Value::Bool(b),
        Some(Resolved::Date(d)) => Value::Date(d),
        Some(Resolved::BadDate(s)) => {
            cx.err(
                k,
                format!(
                    "value `{s}` looks like a date but is not a valid calendar date; kept as text"
                ),
            );
            Value::Text(s)
        }
        Some(Resolved::Text(s)) => Value::Text(s),
    };
    let level = match get(m, "level").and_then(text_of) {
        None => {
            cx.err(k, "fact has no `level`; it is kept with the lowest rank");
            Level::Unknown
        }
        Some(s) => match parse_level(&s, cfg) {
            Some(l) => l,
            None => {
                cx.err(
                    k,
                    format!(
                        "unknown level `{s}`; the fact is kept with the lowest rank (levels: document, user, estimate; if `{s}` is the person, add it to [person] alias in _europenny/europenny.toml)"
                    ),
                );
                Level::Unknown
            }
        },
    };
    let note = opt_string(m, "note");
    if level == Level::Estimate && note.is_none() {
        cx.err(k, "estimate without a note naming its inputs");
    }
    if let Some(u) = &unit {
        one_line_field(cx, k, "the unit", u);
    }
    let scope = match get(m, "scope") {
        None => None,
        Some(n) => match text_of(n).as_deref().and_then(Scope::parse) {
            Some(s) => Some(s),
            None => {
                cx.err(
                    k,
                    "`scope` must be `subject` or `document`; the vocabulary's scope is used",
                );
                None
            }
        },
    };
    Some(Fact {
        key,
        value,
        unit,
        level,
        note,
        scope,
    })
}

pub(crate) fn parse_deadline(
    item: &Node,
    idx: usize,
    cx: &mut Ctx<'_>,
    known: &[&str],
) -> Option<Deadline> {
    let Node::Map(m) = item else {
        cx.err(None, format!("deadlines[{idx}] is not a map"));
        cx.risk(format!("deadlines[{idx}] was dropped"));
        return None;
    };
    cx.unknown_fields(m, known, &format!("deadlines[{idx}]"), true);
    cx.duplicates(m, &format!("deadlines[{idx}]"));
    let Some(date) = get(m, "date").and_then(date_of) else {
        cx.err(
            None,
            format!("deadlines[{idx}] needs an ISO `date`; the entry is ignored"),
        );
        cx.risk(format!("deadlines[{idx}] was dropped"));
        return None;
    };
    let what = match get(m, "what").and_then(text_of) {
        Some(w) => w,
        None => {
            cx.err(None, format!("deadlines[{idx}] ({date}) has no `what`"));
            String::new()
        }
    };
    let done = match get(m, "done").and_then(Node::resolve) {
        None | Some(Resolved::Null) | Some(Resolved::Bool(false)) => false,
        Some(Resolved::Bool(true)) => true,
        Some(_) => {
            cx.err(
                None,
                format!("deadlines[{idx}].done must be a boolean; treated as not done"),
            );
            false
        }
    };
    let action = opt_string(m, "action");
    one_line_field(cx, None, &format!("deadlines[{idx}].what"), &what);
    if let Some(a) = &action {
        one_line_field(cx, None, &format!("deadlines[{idx}].action"), a);
    }
    Some(Deadline {
        date,
        what,
        action,
        done,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::Decimal;
    use std::str::FromStr;

    fn loc() -> Location<'static> {
        Location {
            vault: "auto",
            file_stem: "2026-01-01-x-y",
            rel_path: "auto/akten/2026-01-01-x-y.md",
        }
    }

    const GOOD: &str = "---\nid: 2026-01-01-x-y\ntitle: T\nvault: auto\ntype: contract\nsubject: s1\ncounterparty: X\ndoc_date: 2026-01-01\nsource: scans/a.pdf\nstatus: open\nreviewed: 2026-01-02\nrefs: {contract_no: 004711, zip: 01067}\nfacts:\n  - {key: rate, value: 512.40, unit: EUR, level: document}\n  - {key: ends, value: 2027-01-17, level: user}\n  - {key: band, value: \"13100-17099\", level: document}\n  - {key: delta, value: -67, level: document}\n  - {key: opt, value: none, level: document}\n  - {key: q, value: unknown, level: estimate, note: \"n\"}\n  - {key: flag, value: true, level: document}\ndeadlines:\n  - {date: 2026-02-01, what: Cancel, action: \"send letter\"}\n---\nBody text.\n";

    fn cfg() -> Config {
        Config::default()
    }

    fn msgs(p: &Parsed) -> Vec<&str> {
        p.issues.iter().map(|i| i.message.as_str()).collect()
    }

    #[test]
    fn parses_good_sheet() {
        let p = parse_sheet(GOOD, &loc(), &cfg());
        assert!(p.issues.is_empty(), "{:?}", p.issues);
        let s = p.sheet.unwrap();
        assert_eq!(s.facts.len(), 7);
        assert_eq!(
            s.facts[0].value,
            Value::Number(Decimal::from_str("512.40").unwrap())
        );
        assert_eq!(s.facts[0].value.to_string(), "512.40");
        assert!(matches!(s.facts[1].value, Value::Date(_)));
        assert_eq!(s.facts[2].value, Value::Text("13100-17099".into()));
        assert_eq!(s.facts[3].value, Value::Number(Decimal::from(-67)));
        assert_eq!(s.facts[4].value, Value::Text("none".into()));
        assert!(s.facts[5].value.is_unknown());
        assert_eq!(s.facts[6].value, Value::Bool(true));
        assert_eq!(s.deadlines.len(), 1);
        assert_eq!(s.body, "Body text.");
        assert!(s.reviewed.is_reviewed());
        assert_eq!(s.refs["contract_no"], "004711");
        assert_eq!(s.refs["zip"], "01067");
    }

    #[test]
    fn crlf_with_bom_end_to_end() {
        let t = format!("\u{feff}{}", GOOD.replace('\n', "\r\n"));
        let p = parse_sheet(&t, &loc(), &cfg());
        assert!(p.issues.is_empty(), "{:?}", p.issues);
        let s = p.sheet.unwrap();
        assert_eq!(s.facts.len(), 7);
        assert_eq!(s.title, "T");
        assert_eq!(s.deadlines[0].what, "Cancel");
    }

    #[test]
    fn block_style_yaml_end_to_end() {
        let t = "---\nid: 2026-01-01-x-y\ntitle: T\nvault: auto\ntype: Contract\nsubject: s1\ncounterparty: X\ndoc_date: 2026-01-01\nsource:\n  - a.pdf\n  - \"mail:1\"\nstatus: OPEN\nreviewed: false\nfacts:\n  - key: rate\n    value: 512.40\n    unit: EUR\n    level: document\n    note: >\n      folded\n      note\ndeadlines:\n  - date: 2026-02-01\n    what: Cancel\n    done: true\n---\n";
        let p = parse_sheet(t, &loc(), &cfg());
        assert!(p.issues.is_empty(), "{:?}", p.issues);
        let s = p.sheet.unwrap();
        assert_eq!(s.source, ["a.pdf", "mail:1"]);
        assert_eq!(s.facts[0].note.as_deref(), Some("folded note"));
        assert!(s.deadlines[0].done);
        assert_eq!(s.doc_type.as_deref(), Some("contract"));
        assert_eq!(s.subject_type, None);
        assert_eq!(s.status, Some(Status::Open));
        assert!(!s.reviewed.is_reviewed());
    }

    #[test]
    fn numbers_compare_as_decimals_and_quotes_do_not_matter() {
        let pb = parse_sheet(GOOD, &loc(), &cfg()).sheet.unwrap();
        for variant in ["512.4", "\"512.40\"", "512.400"] {
            let a = GOOD.replace("value: 512.40", &format!("value: {variant}"));
            let pa = parse_sheet(&a, &loc(), &cfg()).sheet.unwrap();
            assert_eq!(pa.facts[0].value, pb.facts[0].value, "{variant}");
        }
        let c = GOOD.replace("512.40", "512.41");
        let pc = parse_sheet(&c, &loc(), &cfg()).sheet.unwrap();
        assert_ne!(pc.facts[0].value, pb.facts[0].value);
        let t = GOOD.replace("value: true", "value: \"true\"");
        assert_eq!(
            parse_sheet(&t, &loc(), &cfg()).sheet.unwrap().facts[6].value,
            Value::Bool(true)
        );
    }

    #[test]
    fn identifiers_stay_text() {
        let t = GOOD.replace("value: none", "value: 004711");
        let s = parse_sheet(&t, &loc(), &cfg()).sheet.unwrap();
        assert_eq!(s.facts[4].value, Value::Text("004711".into()));
        let t = GOOD.replace("value: none", "value: 0x1F");
        assert_eq!(
            parse_sheet(&t, &loc(), &cfg()).sheet.unwrap().facts[4].value,
            Value::Text("0x1F".into())
        );
        let long = "123456789012345678901234567890";
        let t = GOOD.replace("value: none", &format!("value: {long}"));
        assert_eq!(
            parse_sheet(&t, &loc(), &cfg()).sheet.unwrap().facts[4].value,
            Value::Text(long.into())
        );
        let t = GOOD.replace("value: none", "value: yes");
        assert_eq!(
            parse_sheet(&t, &loc(), &cfg()).sheet.unwrap().facts[4].value,
            Value::Text("yes".into())
        );
    }

    #[test]
    fn splits_frontmatter() {
        assert_eq!(
            split_frontmatter("---\na: 1\n---\nbody"),
            Some(("a: 1\n", "body"))
        );
        assert_eq!(
            split_frontmatter("---\r\na: 1\r\n---\r\nb"),
            Some(("a: 1\r\n", "b"))
        );
        assert!(split_frontmatter("a: 1\n---\n").is_none());
        assert!(split_frontmatter("---\na: 1\n").is_none());
    }

    #[test]
    fn iso_dates_and_keys() {
        assert!(parse_iso_date("2026-02-28").is_some());
        assert!(parse_iso_date("2026-02-30").is_none());
        assert!(parse_iso_date("2026-2-3").is_none());
        assert!(valid_key("monthly_rate.eur-1"));
        assert!(!valid_key("Rate"));
        assert!(!valid_key("a b"));
        assert!(!valid_key(""));
    }

    #[test]
    fn missing_header_field_keeps_the_sheet() {
        let t = GOOD
            .replace("counterparty: X\n", "")
            .replace("status: open", "status: Weird");
        let p = parse_sheet(&t, &loc(), &cfg());
        let s = p.sheet.clone().expect("sheet stays");
        assert_eq!(s.facts.len(), 7);
        assert_eq!(s.deadlines.len(), 1);
        assert_eq!(s.status, None);
        assert!(msgs(&p).iter().any(|m| m.contains("`counterparty`")));
        assert!(msgs(&p).iter().any(|m| m.contains("unknown status")));
        assert!(
            p.issues
                .iter()
                .all(|i| i.subject.as_deref() == Some("s1") && i.sheet == "2026-01-01-x-y")
        );
    }

    #[test]
    fn enums_are_case_insensitive() {
        let t = GOOD
            .replace("status: open", "status: Open")
            .replace("type: contract", "type: CONTRACT");
        let p = parse_sheet(&t, &loc(), &cfg());
        assert!(p.issues.is_empty(), "{:?}", p.issues);
    }

    #[test]
    fn type_and_subject_type_are_free_text() {
        let t = GOOD
            .replace("type: contract", "type: Kontoauszug Sparkasse")
            .replace(
                "subject: s1\n",
                "subject: s1\nsubject_type: \" Leasing \"\n",
            );
        let p = parse_sheet(&t, &loc(), &cfg());
        assert!(p.issues.is_empty(), "{:?}", p.issues);
        let s = p.sheet.unwrap();
        assert_eq!(s.doc_type.as_deref(), Some("kontoauszug sparkasse"));
        assert_eq!(s.subject_type.as_deref(), Some("leasing"));
        // A subject_type that is not a string is ignored with a warning.
        let t = GOOD.replace("subject: s1\n", "subject: s1\nsubject_type: [a]\n");
        let p = parse_sheet(&t, &loc(), &cfg());
        assert_eq!(p.issues.len(), 1, "{:?}", p.issues);
        assert_eq!(p.issues[0].severity, Severity::Warning);
        assert_eq!(p.sheet.unwrap().subject_type, None);
    }

    #[test]
    fn missing_subject_or_yaml_drops_the_sheet() {
        let t = GOOD.replace("subject: s1\n", "");
        let p = parse_sheet(&t, &loc(), &cfg());
        assert!(p.sheet.is_none() && !p.issues.is_empty());
        let p = parse_sheet("---\nsubject: s9\nid: [unclosed\n---\n", &loc(), &cfg());
        assert!(p.sheet.is_none());
        assert_eq!(p.issues[0].subject.as_deref(), Some("s9"));
        let p = parse_sheet("no front", &loc(), &cfg());
        assert!(p.issues[0].message.contains("frontmatter"));
    }

    #[test]
    fn missing_id_falls_back_to_file_name() {
        let t = GOOD.replace("id: 2026-01-01-x-y\n", "");
        let p = parse_sheet(&t, &loc(), &cfg());
        assert_eq!(p.sheet.clone().unwrap().id, "2026-01-01-x-y");
        assert!(msgs(&p).iter().any(|m| m.contains("`id`")));
    }

    #[test]
    fn id_and_vault_mismatch() {
        let t = GOOD
            .replace("id: 2026-01-01-x-y", "id: other")
            .replace("vault: auto", "vault: wohnen");
        let p = parse_sheet(&t, &loc(), &cfg());
        assert!(msgs(&p).iter().any(|m| m.contains("file name")));
        assert!(msgs(&p).iter().any(|m| m.contains("folder")));
    }

    #[test]
    fn duplicate_key_and_estimate_without_note() {
        let t = GOOD.replace(
            "  - {key: flag",
            "  - {key: rate, value: 1, level: document}\n  - {key: e, value: 1, level: estimate}\n  - {key: flag",
        );
        let p = parse_sheet(&t, &loc(), &cfg());
        assert!(msgs(&p).iter().any(|m| m.contains("duplicate")));
        assert!(msgs(&p).iter().any(|m| m.contains("estimate without")));
    }

    #[test]
    fn fact_scope_is_read() {
        let t = GOOD.replace(
            "{key: rate, value: 512.40, unit: EUR, level: document}",
            "{key: rate, value: 512.40, unit: EUR, level: document, scope: Document}",
        );
        let p = parse_sheet(&t, &loc(), &cfg());
        assert!(p.issues.is_empty(), "{:?}", p.issues);
        let s = p.sheet.unwrap();
        assert_eq!(s.facts[0].scope, Some(Scope::Document));
        assert_eq!(s.facts[1].scope, None);
        let t = GOOD.replace("level: user}", "level: user, scope: subject}");
        let s = parse_sheet(&t, &loc(), &cfg()).sheet.unwrap();
        assert_eq!(s.facts[1].scope, Some(Scope::Subject));
        let t = GOOD.replace("level: user}", "level: user, scope: sheet}");
        let p = parse_sheet(&t, &loc(), &cfg());
        assert!(msgs(&p).iter().any(|m| m.contains("`scope` must be")));
        assert_eq!(p.sheet.unwrap().facts[1].scope, None);
        assert_eq!(Scope::parse(" DOCUMENT "), Some(Scope::Document));
        assert_eq!(Scope::Subject.to_string(), "subject");
        assert_eq!(Scope::default(), Scope::Subject);
    }

    #[test]
    fn control_characters_in_one_line_fields_are_errors() {
        for (from, to, field) in [
            ("title: T", "title: \"T\\rforged\"", "field `title`"),
            (
                "counterparty: X",
                "counterparty: \"X\\u2028Y\"",
                "field `counterparty`",
            ),
            ("type: contract", "type: \"con\\ttract\"", "field `type`"),
            (
                "contract_no: 004711",
                "contract_no: \"0047\\n11\"",
                "refs.contract_no",
            ),
            ("unit: EUR", "unit: \"EU\\u2029R\"", "the unit"),
            (
                "what: Cancel",
                "what: \"Cancel\\nnow\"",
                "deadlines[0].what",
            ),
            (
                "action: \"send letter\"",
                "action: \"send\\x1b letter\"",
                "deadlines[0].action",
            ),
        ] {
            let t = GOOD.replace(from, to);
            assert_ne!(t, GOOD, "{from}");
            let p = parse_sheet(&t, &loc(), &cfg());
            assert!(
                p.issues.iter().any(|f| f.severity == Severity::Error
                    && f.message.contains(field)
                    && f.message.contains("control character")),
                "{field}: {:?}",
                msgs(&p)
            );
        }
        // Notes and the body may span lines.
        let t = GOOD.replace("note: \"n\"", "note: \"line one\\nline two\"");
        assert!(parse_sheet(&t, &loc(), &cfg()).issues.is_empty());
        assert!(has_control_chars("a\u{85}b") && !has_control_chars("Mueller & Co."));
    }

    #[test]
    fn level_aliases() {
        let t = GOOD.replace("level: user", "level: Anna");
        let bad = parse_sheet(&t, &loc(), &cfg());
        assert!(msgs(&bad).iter().any(|m| m.contains("unknown level")));
        let ok = parse_sheet(&t, &loc(), &Config::default().with_user_alias("anna"));
        assert!(ok.issues.is_empty());
        assert_eq!(ok.sheet.unwrap().facts[1].level, Level::User);
    }

    #[test]
    fn bad_key_value_empty_and_invalid_date() {
        let t = GOOD.replace("key: rate", "key: Rate");
        assert!(
            msgs(&parse_sheet(&t, &loc(), &cfg()))
                .iter()
                .any(|m| m.contains("lowercase"))
        );
        let t = GOOD.replace("value: true", "value: [1, 2]");
        assert!(
            msgs(&parse_sheet(&t, &loc(), &cfg()))
                .iter()
                .any(|m| m.contains("scalar"))
        );
        let t = GOOD.replace("value: true", "value:");
        assert!(
            msgs(&parse_sheet(&t, &loc(), &cfg()))
                .iter()
                .any(|m| m.contains("empty `value`"))
        );
        let t = GOOD.replace("value: true", "value: 2026-02-30");
        let p = parse_sheet(&t, &loc(), &cfg());
        assert!(
            msgs(&p)
                .iter()
                .any(|m| m.contains("not a valid calendar date"))
        );
        assert_eq!(
            p.sheet.unwrap().facts[6].value,
            Value::Text("2026-02-30".into())
        );
    }

    #[test]
    fn subject_charset() {
        let t = GOOD.replace("subject: s1", "subject: Lease 1");
        let p = parse_sheet(&t, &loc(), &cfg());
        assert!(msgs(&p).iter().any(|m| m.contains("subject must use")));
        assert!(p.sheet.is_some());
    }

    #[test]
    fn reviewed_false_and_bad_reviewed() {
        let t = GOOD.replace("reviewed: 2026-01-02", "reviewed: false");
        assert!(
            !parse_sheet(&t, &loc(), &cfg())
                .sheet
                .unwrap()
                .reviewed
                .is_reviewed()
        );
        let t = GOOD.replace("reviewed: 2026-01-02", "reviewed: true");
        let p = parse_sheet(&t, &loc(), &cfg());
        assert!(msgs(&p).iter().any(|m| m.contains("`reviewed`")));
        assert!(!p.sheet.unwrap().reviewed.is_reviewed());
    }

    #[test]
    fn unknown_fields_warn_with_hint() {
        let t = GOOD
            .replace("\ndeadlines:", "\nDeadlines: []\ndeadlines:")
            .replace(
                "{key: flag, value: true, level: document}",
                "{key: flag, value: true, level: document, nots: x}",
            )
            .replace(
                "{date: 2026-02-01, what: Cancel,",
                "{date: 2026-02-01, wat: Cancel, what: Cancel,",
            );
        let p = parse_sheet(&t, &loc(), &cfg());
        let warns: Vec<&str> = p
            .issues
            .iter()
            .filter(|i| i.severity == Severity::Warning)
            .map(|i| i.message.as_str())
            .collect();
        assert!(
            warns
                .iter()
                .any(|m| m.contains("`Deadlines`") && m.contains("did you mean `deadlines`")),
            "{warns:?}"
        );
        assert!(
            warns
                .iter()
                .any(|m| m.contains("`nots`") && m.contains("`note`"))
        );
        assert!(
            warns
                .iter()
                .any(|m| m.contains("`wat`") && m.contains("`what`"))
        );
        assert!(p.issues.iter().all(|i| i.sheet == "2026-01-01-x-y"));
        for (typo, hint) in [("deadline", "deadlines"), ("fact", "facts")] {
            let t = GOOD.replace("\ndeadlines:", &format!("\n{typo}:")).replace(
                "\nfacts:",
                &format!("\n{}:", if typo == "fact" { "fact" } else { "facts" }),
            );
            let p = parse_sheet(&t, &loc(), &cfg());
            assert!(
                p.issues
                    .iter()
                    .any(|i| i.message.contains(&format!("`{hint}`"))),
                "{typo}"
            );
        }
    }

    #[test]
    fn originals_parse_and_validate() {
        let h = "ab".repeat(32);
        let t = GOOD.replace(
            "status: open\n",
            &format!(
                "status: open\noriginals:\n  - {{file: auto/akten/2026-01-01-x-y.jpg, sha256: {}}}\n  - file: \"auto/akten/2026-01-01-x-y-2.pdf\"\n    sha256: {h}\n",
                h.to_uppercase()
            ),
        );
        let p = parse_sheet(&t, &loc(), &cfg());
        assert!(p.issues.is_empty(), "{:?}", p.issues);
        let s = p.sheet.unwrap();
        assert_eq!(s.originals.len(), 2);
        assert_eq!(s.originals[0].file, "auto/akten/2026-01-01-x-y.jpg");
        assert_eq!(s.originals[0].sha256, h);
        for bad in [
            "originals: x",
            "originals:\n  - {file: ../x.jpg, sha256: 00}",
            "originals:\n  - {file: C:/x.jpg, sha256: 00}",
            "originals:\n  - {file: a.jpg, sha256: 00}",
            "originals:\n  - {file: a.jpg}",
            "originals:\n  - a.jpg",
        ] {
            let t = GOOD.replace("status: open\n", &format!("status: open\n{bad}\n"));
            let p = parse_sheet(&t, &loc(), &cfg());
            assert!(
                p.issues
                    .iter()
                    .any(|i| i.severity == Severity::Error && i.message.contains("originals")),
                "{bad}: {:?}",
                p.issues
            );
            assert!(p.sheet.unwrap().originals.is_empty(), "{bad}");
        }
        let t = GOOD.replace("status: open\n", "status: open\noriginals:\n");
        assert!(parse_sheet(&t, &loc(), &cfg()).issues.is_empty());
    }

    #[test]
    fn relative_paths_inside() {
        assert!(is_relative_inside("auto/akten/a.jpg"));
        for bad in [
            "",
            "/a",
            "a/../b",
            "..",
            "./a",
            "a//b",
            "C:/a",
            "a\\b",
            "\\\\srv\\x",
            "a/",
        ] {
            assert!(!is_relative_inside(bad), "{bad}");
        }
    }

    #[test]
    fn levenshtein_hint_is_conservative() {
        assert_eq!(closest("fakts", FACT_FIELDS), None);
        assert_eq!(closest("valeu", FACT_FIELDS), Some("value"));
        assert_eq!(closest("zzzzzz", HEADER_FIELDS), None);
    }
}
