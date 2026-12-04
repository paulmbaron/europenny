//! Parsing of one fact sheet: frontmatter split, YAML, typed model, structure issues.
//!
//! Loading is lenient: whenever the YAML parses and `subject` is readable the sheet
//! stays in the model. Every problem becomes an issue; nothing disappears silently.

use std::collections::{BTreeMap, HashSet};

use chrono::NaiveDate;

use crate::model::{Config, Deadline, Fact, Level, Reviewed, Sheet, SheetType, Status, Value};
use crate::report::{Finding, Severity};
use crate::yaml::{Node, Resolved, parse_yaml};

const HEADER_FIELDS: &[&str] = &[
    "id",
    "title",
    "vault",
    "type",
    "subject",
    "counterparty",
    "doc_date",
    "received",
    "source",
    "pages_seen",
    "refs",
    "status",
    "supersedes",
    "reviewed",
    "generated_by",
    "tax",
    "facts",
    "deadlines",
];
const FACT_FIELDS: &[&str] = &["key", "value", "unit", "level", "note"];
const DEADLINE_FIELDS: &[&str] = &["date", "what", "action", "done"];

fn get<'a>(map: &'a [(String, Node)], key: &str) -> Option<&'a Node> {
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
}

struct Ctx<'a> {
    sheet: String,
    path: &'a str,
    subject: Option<String>,
    issues: Vec<Finding>,
}

impl Ctx<'_> {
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
    fn err(&mut self, key: Option<&str>, msg: impl Into<String>) {
        self.push(Severity::Error, key, msg);
    }
    fn warn(&mut self, key: Option<&str>, msg: impl Into<String>) {
        self.push(Severity::Warning, key, msg);
    }

    /// Warn about field names that are not in the schema, with a hint when close.
    fn unknown_fields(
        &mut self,
        map: &[(String, Node)],
        known: &[&str],
        what: &str,
        key: Option<&str>,
    ) {
        for (name, _) in map {
            if known.contains(&name.as_str()) {
                continue;
            }
            let hint = closest(name, known)
                .map(|k| format!(" (did you mean `{k}`?)"))
                .unwrap_or_default();
            self.warn(
                key,
                format!("unknown field `{name}` in {what}; it is ignored{hint}"),
            );
        }
    }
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

/// Fact keys and subjects: lowercase letters, digits, `_`, `-`, `.`.
pub fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-' | '.'))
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
fn text_of(n: &Node) -> Option<String> {
    match n.resolve()? {
        Resolved::Null => None,
        _ => n.raw_nonempty(),
    }
}

fn req_text(cx: &mut Ctx<'_>, map: &[(String, Node)], name: &str) -> String {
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

fn describe(n: &Node) -> &'static str {
    match n.resolve() {
        Some(Resolved::Null) => "empty",
        _ => n.kind(),
    }
}

fn date_of(n: &Node) -> Option<NaiveDate> {
    match n.resolve()? {
        Resolved::Date(d) => Some(d),
        _ => None,
    }
}

fn opt_string(map: &[(String, Node)], name: &str) -> Option<String> {
    get(map, name).and_then(text_of)
}

/// Parse the text of one sheet file.
pub fn parse_sheet(text: &str, loc: &Location<'_>, cfg: &Config) -> Parsed {
    let mut cx = Ctx {
        sheet: loc.file_stem.to_string(),
        path: loc.rel_path,
        subject: None,
        issues: Vec::new(),
    };
    let Some((front, body)) = split_frontmatter(text) else {
        cx.err(None, "no YAML frontmatter between `---` lines");
        return Parsed {
            sheet: None,
            issues: cx.issues,
        };
    };
    let node = match parse_yaml(front) {
        Ok(n) => n,
        Err(e) => {
            cx.subject = guess_subject(front);
            cx.err(None, format!("frontmatter is not valid YAML: {e}"));
            return Parsed {
                sheet: None,
                issues: cx.issues,
            };
        }
    };
    let Node::Map(map) = node else {
        cx.err(None, "frontmatter is not a map");
        return Parsed {
            sheet: None,
            issues: cx.issues,
        };
    };

    // Subject first: without it the sheet cannot be placed anywhere.
    let subject = match get(&map, "subject").and_then(text_of) {
        Some(s) => s,
        None => {
            cx.err(
                None,
                "missing required field `subject`; the sheet cannot be placed and is not loaded",
            );
            return Parsed {
                sheet: None,
                issues: cx.issues,
            };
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

    cx.unknown_fields(&map, HEADER_FIELDS, "the header", None);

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
    let doc_type = SheetType::parse(&type_s);
    if doc_type.is_none() && !type_s.is_empty() {
        cx.err(None, format!("unknown type `{type_s}`"));
    }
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

    let facts = match get(&map, "facts") {
        None => {
            cx.err(
                None,
                "missing required field `facts` (use `facts: []` for none)",
            );
            Vec::new()
        }
        Some(Node::Seq(items)) => parse_facts(items, &mut cx, cfg),
        Some(_) => {
            cx.err(None, "field `facts` must be a list");
            Vec::new()
        }
    };
    let deadlines = match get(&map, "deadlines") {
        None => Vec::new(),
        Some(Node::Seq(items)) => items
            .iter()
            .enumerate()
            .filter_map(|(i, n)| parse_deadline(n, i, &mut cx))
            .collect(),
        Some(n) if matches!(n.resolve(), Some(Resolved::Null)) => Vec::new(),
        Some(_) => {
            cx.err(None, "field `deadlines` must be a list");
            Vec::new()
        }
    };

    let sheet = Sheet {
        id,
        title,
        vault,
        doc_type,
        subject,
        counterparty,
        doc_date,
        received,
        source,
        pages_seen: opt_string(&map, "pages_seen"),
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
    Parsed {
        sheet: Some(sheet),
        issues: cx.issues,
    }
}

fn parse_facts(items: &[Node], cx: &mut Ctx<'_>, cfg: &Config) -> Vec<Fact> {
    let mut seen = HashSet::new();
    let mut facts = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let Some(f) = parse_fact(item, i, cx, cfg) else {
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

fn parse_fact(item: &Node, idx: usize, cx: &mut Ctx<'_>, cfg: &Config) -> Option<Fact> {
    let Node::Map(m) = item else {
        cx.err(
            None,
            format!("facts[{idx}] is not a map; use `{{key: .., value: .., level: ..}}`"),
        );
        return None;
    };
    cx.unknown_fields(m, FACT_FIELDS, &format!("facts[{idx}]"), None);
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
            cx.err(k, "fact has no `level`; the entry is ignored");
            return None;
        }
        Some(s) => match parse_level(&s, cfg) {
            Some(l) => l,
            None => {
                cx.err(k, format!("unknown level `{s}`; the entry is ignored"));
                return None;
            }
        },
    };
    let note = opt_string(m, "note");
    if level == Level::Estimate && note.is_none() {
        cx.err(k, "estimate without a note naming its inputs");
    }
    Some(Fact {
        key,
        value,
        unit,
        level,
        note,
    })
}

fn parse_deadline(item: &Node, idx: usize, cx: &mut Ctx<'_>) -> Option<Deadline> {
    let Node::Map(m) = item else {
        cx.err(None, format!("deadlines[{idx}] is not a map"));
        return None;
    };
    cx.unknown_fields(m, DEADLINE_FIELDS, &format!("deadlines[{idx}]"), None);
    let Some(date) = get(m, "date").and_then(date_of) else {
        cx.err(
            None,
            format!("deadlines[{idx}] needs an ISO `date`; the entry is ignored"),
        );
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

    const GOOD: &str = "---\nid: 2026-01-01-x-y\ntitle: T\nvault: auto\ntype: contract\nsubject: s1\ncounterparty: X\ndoc_date: 2026-01-01\nsource: scans/a.pdf\nstatus: open\nreviewed: 2026-01-02\nrefs: {contract_no: 004711, zip: 01067}\nfacts:\n  - {key: rate, value: 635.10, unit: EUR, level: document}\n  - {key: ends, value: 2027-01-17, level: user}\n  - {key: band, value: \"13100-17099\", level: document}\n  - {key: delta, value: -67, level: document}\n  - {key: opt, value: none, level: document}\n  - {key: q, value: unknown, level: estimate, note: \"n\"}\n  - {key: flag, value: true, level: document}\ndeadlines:\n  - {date: 2026-02-01, what: Cancel, action: \"send letter\"}\n---\nBody text.\n";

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
            Value::Number(Decimal::from_str("635.10").unwrap())
        );
        assert_eq!(s.facts[0].value.to_string(), "635.10");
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
        let t = "---\nid: 2026-01-01-x-y\ntitle: T\nvault: auto\ntype: Contract\nsubject: s1\ncounterparty: X\ndoc_date: 2026-01-01\nsource:\n  - a.pdf\n  - \"mail:1\"\nstatus: OPEN\nreviewed: false\nfacts:\n  - key: rate\n    value: 635.10\n    unit: EUR\n    level: document\n    note: >\n      folded\n      note\ndeadlines:\n  - date: 2026-02-01\n    what: Cancel\n    done: true\n---\n";
        let p = parse_sheet(t, &loc(), &cfg());
        assert!(p.issues.is_empty(), "{:?}", p.issues);
        let s = p.sheet.unwrap();
        assert_eq!(s.source, ["a.pdf", "mail:1"]);
        assert_eq!(s.facts[0].note.as_deref(), Some("folded note"));
        assert!(s.deadlines[0].done);
        assert_eq!(s.doc_type, Some(SheetType::Contract));
        assert_eq!(s.status, Some(Status::Open));
        assert!(!s.reviewed.is_reviewed());
    }

    #[test]
    fn numbers_compare_as_decimals_and_quotes_do_not_matter() {
        let pb = parse_sheet(GOOD, &loc(), &cfg()).sheet.unwrap();
        for variant in ["635.1", "\"635.10\"", "635.100"] {
            let a = GOOD.replace("value: 635.10", &format!("value: {variant}"));
            let pa = parse_sheet(&a, &loc(), &cfg()).sheet.unwrap();
            assert_eq!(pa.facts[0].value, pb.facts[0].value, "{variant}");
        }
        let c = GOOD.replace("635.10", "635.11");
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
    fn level_aliases() {
        let t = GOOD.replace("level: user", "level: Paul");
        let bad = parse_sheet(&t, &loc(), &cfg());
        assert!(msgs(&bad).iter().any(|m| m.contains("unknown level")));
        let ok = parse_sheet(&t, &loc(), &Config::default().with_user_alias("paul"));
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
    fn levenshtein_hint_is_conservative() {
        assert_eq!(closest("fakts", FACT_FIELDS), None);
        assert_eq!(closest("valeu", FACT_FIELDS), Some("value"));
        assert_eq!(closest("zzzzzz", HEADER_FIELDS), None);
    }
}
