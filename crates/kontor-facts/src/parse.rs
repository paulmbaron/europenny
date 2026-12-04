//! Parsing of one fact sheet: frontmatter split, YAML, typed model, structure errors.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::str::FromStr;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};

use crate::model::{Config, Deadline, Fact, Level, Reviewed, Sheet, SheetType, Status, Value};
use crate::report::Finding;

/// Loosely typed YAML tree; the typed model is built from it by hand so that
/// every problem becomes a named structure finding instead of one opaque error.
#[derive(Debug, Clone)]
enum Node {
    Null,
    Bool(bool),
    Num(Decimal),
    Str(String),
    Seq(Vec<Node>),
    Map(Vec<(String, Node)>),
}

struct NodeVisitor;

impl<'de> Visitor<'de> for NodeVisitor {
    type Value = Node;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a YAML value")
    }
    fn visit_bool<E>(self, v: bool) -> Result<Node, E> {
        Ok(Node::Bool(v))
    }
    fn visit_i64<E>(self, v: i64) -> Result<Node, E> {
        Ok(Node::Num(Decimal::from(v)))
    }
    fn visit_u64<E>(self, v: u64) -> Result<Node, E> {
        Ok(Node::Num(Decimal::from(v)))
    }
    fn visit_f64<E>(self, v: f64) -> Result<Node, E> {
        // f64 Display is the shortest round-trip form and never uses an exponent.
        let text = v.to_string();
        Ok(match Decimal::from_str(&text) {
            Ok(d) if v.is_finite() => Node::Num(d),
            _ => Node::Str(text),
        })
    }
    fn visit_str<E>(self, v: &str) -> Result<Node, E> {
        Ok(Node::Str(v.to_string()))
    }
    fn visit_string<E>(self, v: String) -> Result<Node, E> {
        Ok(Node::Str(v))
    }
    fn visit_unit<E>(self) -> Result<Node, E> {
        Ok(Node::Null)
    }
    fn visit_none<E>(self) -> Result<Node, E> {
        Ok(Node::Null)
    }
    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Node, D::Error> {
        Node::deserialize(d)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Node, A::Error> {
        let mut out = Vec::new();
        while let Some(n) = seq.next_element::<Node>()? {
            out.push(n);
        }
        Ok(Node::Seq(out))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Node, A::Error> {
        let mut out = Vec::new();
        while let Some((k, v)) = map.next_entry::<Node, Node>()? {
            let key = match k {
                Node::Str(s) => s,
                Node::Num(n) => n.to_string(),
                Node::Bool(b) => b.to_string(),
                _ => return Err(de::Error::custom("unsupported map key")),
            };
            out.push((key, v));
        }
        Ok(Node::Map(out))
    }
}

impl<'de> Deserialize<'de> for Node {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Node, D::Error> {
        d.deserialize_any(NodeVisitor)
    }
}

impl Node {
    fn kind(&self) -> &'static str {
        match self {
            Node::Null => "empty",
            Node::Bool(_) => "boolean",
            Node::Num(_) => "number",
            Node::Str(_) => "string",
            Node::Seq(_) => "list",
            Node::Map(_) => "map",
        }
    }

    fn as_text(&self) -> Option<String> {
        match self {
            Node::Str(s) => Some(s.trim().to_string()),
            Node::Num(n) => Some(n.to_string()),
            Node::Bool(b) => Some(b.to_string()),
            _ => None,
        }
    }
}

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

/// Result of parsing one file. `sheet` is `None` when the header is unusable.
#[derive(Debug)]
pub struct Parsed {
    pub sheet: Option<Sheet>,
    pub issues: Vec<Finding>,
}

/// Split `---` delimited frontmatter from the body.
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

/// Fact keys: lowercase letters, digits, `_`, `-`, `.`.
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
            .user_aliases
            .iter()
            .any(|a| a.trim().eq_ignore_ascii_case(t))
            .then_some(Level::User),
    }
}

fn is_currency(unit: &str) -> bool {
    unit.len() == 3 && unit.chars().all(|c| c.is_ascii_uppercase())
}

/// Parse the text of one sheet file.
pub fn parse_sheet(text: &str, loc: &Location<'_>, cfg: &Config) -> Parsed {
    let mut issues = Vec::new();
    let path = loc.rel_path;
    let err = |issues: &mut Vec<Finding>, subject: Option<&str>, key: Option<&str>, msg: String| {
        issues.push(Finding::structure(path, subject, key, msg));
    };

    let Some((front, body)) = split_frontmatter(text) else {
        err(
            &mut issues,
            None,
            None,
            "no YAML frontmatter between `---` lines".into(),
        );
        return Parsed {
            sheet: None,
            issues,
        };
    };
    let node: Node = match serde_saphyr::from_str(front) {
        Ok(n) => n,
        Err(e) => {
            err(
                &mut issues,
                None,
                None,
                format!("frontmatter is not valid YAML: {e}"),
            );
            return Parsed {
                sheet: None,
                issues,
            };
        }
    };
    let Node::Map(map) = node else {
        err(&mut issues, None, None, "frontmatter is not a map".into());
        return Parsed {
            sheet: None,
            issues,
        };
    };

    let mut header_ok = true;
    let mut text_field = |issues: &mut Vec<Finding>, name: &str| -> Option<String> {
        match get(&map, name) {
            None | Some(Node::Null) => {
                issues.push(Finding::structure(
                    path,
                    None,
                    None,
                    format!("missing required field `{name}`"),
                ));
                header_ok = false;
                None
            }
            Some(n) => match n.as_text() {
                Some(s) if !s.is_empty() => Some(s),
                _ => {
                    issues.push(Finding::structure(
                        path,
                        None,
                        None,
                        format!(
                            "field `{name}` must be a non-empty string, found {}",
                            n.kind()
                        ),
                    ));
                    header_ok = false;
                    None
                }
            },
        }
    };
    let id = text_field(&mut issues, "id");
    let title = text_field(&mut issues, "title");
    let vault = text_field(&mut issues, "vault");
    let type_s = text_field(&mut issues, "type");
    let subject = text_field(&mut issues, "subject");
    let counterparty = text_field(&mut issues, "counterparty");
    let doc_date_s = text_field(&mut issues, "doc_date");
    let status_s = text_field(&mut issues, "status");

    let subj = subject.clone();
    let subj = subj.as_deref();

    let doc_type = type_s.as_deref().and_then(|s| {
        let t = SheetType::parse(s);
        if t.is_none() {
            issues.push(Finding::structure(
                path,
                subj,
                None,
                format!("unknown type `{s}`"),
            ));
            header_ok = false;
        }
        t
    });
    let status = status_s.as_deref().and_then(|s| {
        let t = Status::parse(s);
        if t.is_none() {
            issues.push(Finding::structure(
                path,
                subj,
                None,
                format!("unknown status `{s}`"),
            ));
            header_ok = false;
        }
        t
    });
    let doc_date = doc_date_s.as_deref().and_then(|s| {
        let d = parse_iso_date(s);
        if d.is_none() {
            issues.push(Finding::structure(
                path,
                subj,
                None,
                format!("doc_date `{s}` is not an ISO date"),
            ));
            header_ok = false;
        }
        d
    });

    let opt_date = |issues: &mut Vec<Finding>, name: &str| -> Option<NaiveDate> {
        match get(&map, name) {
            None | Some(Node::Null) => None,
            Some(n) => {
                let d = n.as_text().and_then(|s| parse_iso_date(&s));
                if d.is_none() {
                    issues.push(Finding::structure(
                        path,
                        subj,
                        None,
                        format!("field `{name}` is not an ISO date"),
                    ));
                }
                d
            }
        }
    };
    let received = opt_date(&mut issues, "received");

    // source: string or list of strings, required.
    let source: Vec<String> = match get(&map, "source") {
        None | Some(Node::Null) => {
            issues.push(Finding::structure(
                path,
                subj,
                None,
                "missing required field `source`".into(),
            ));
            header_ok = false;
            Vec::new()
        }
        Some(Node::Seq(items)) => {
            let v: Vec<String> = items.iter().filter_map(Node::as_text).collect();
            if v.is_empty() {
                issues.push(Finding::structure(
                    path,
                    subj,
                    None,
                    "field `source` is empty".into(),
                ));
                header_ok = false;
            }
            v
        }
        Some(n) => match n.as_text() {
            Some(s) if !s.is_empty() => vec![s],
            _ => {
                issues.push(Finding::structure(
                    path,
                    subj,
                    None,
                    "field `source` must be a string or list".into(),
                ));
                header_ok = false;
                Vec::new()
            }
        },
    };

    // reviewed: false or a date, required.
    let reviewed = match get(&map, "reviewed") {
        None | Some(Node::Null) => {
            issues.push(Finding::structure(
                path,
                subj,
                None,
                "missing required field `reviewed`".into(),
            ));
            header_ok = false;
            None
        }
        Some(Node::Bool(false)) => Some(Reviewed::Draft(false)),
        Some(n) => match n.as_text().and_then(|s| parse_iso_date(&s)) {
            Some(d) => Some(Reviewed::On(d)),
            None => {
                issues.push(Finding::structure(
                    path,
                    subj,
                    None,
                    "field `reviewed` must be `false` or an ISO date".into(),
                ));
                header_ok = false;
                None
            }
        },
    };

    let supersedes: Vec<String> = match get(&map, "supersedes") {
        None | Some(Node::Null) => Vec::new(),
        Some(Node::Seq(items)) => items.iter().filter_map(Node::as_text).collect(),
        Some(n) => match n.as_text() {
            Some(s) => vec![s],
            None => {
                issues.push(Finding::structure(
                    path,
                    subj,
                    None,
                    "field `supersedes` must be a list of ids".into(),
                ));
                Vec::new()
            }
        },
    };

    let mut refs = BTreeMap::new();
    if let Some(Node::Map(m)) = get(&map, "refs") {
        for (k, v) in m {
            if let Some(t) = v.as_text() {
                refs.insert(k.clone(), t);
            }
        }
    }
    let opt_string = |name: &str| {
        get(&map, name)
            .and_then(Node::as_text)
            .filter(|s| !s.is_empty())
    };

    // facts: required list.
    let mut facts = Vec::new();
    match get(&map, "facts") {
        None | Some(Node::Null) => {
            issues.push(Finding::structure(
                path,
                subj,
                None,
                "missing required field `facts`".into(),
            ));
            header_ok = false;
        }
        Some(Node::Seq(items)) => {
            let mut seen = HashSet::new();
            for (i, item) in items.iter().enumerate() {
                if let Some(f) = parse_fact(item, i, path, subj, cfg, &mut issues) {
                    if seen.insert(f.key.clone()) {
                        facts.push(f);
                    } else {
                        issues.push(Finding::structure(
                            path,
                            subj,
                            Some(&f.key),
                            "duplicate key within sheet".into(),
                        ));
                    }
                }
            }
        }
        Some(_) => {
            issues.push(Finding::structure(
                path,
                subj,
                None,
                "field `facts` must be a list".into(),
            ));
            header_ok = false;
        }
    }

    let mut deadlines = Vec::new();
    match get(&map, "deadlines") {
        None | Some(Node::Null) => {}
        Some(Node::Seq(items)) => {
            for (i, item) in items.iter().enumerate() {
                if let Some(d) = parse_deadline(item, i, path, subj, &mut issues) {
                    deadlines.push(d);
                }
            }
        }
        Some(_) => issues.push(Finding::structure(
            path,
            subj,
            None,
            "field `deadlines` must be a list".into(),
        )),
    }

    if let Some(id) = &id
        && id != loc.file_stem
    {
        issues.push(Finding::structure(
            path,
            subj,
            None,
            format!("id `{id}` does not match file name `{}`", loc.file_stem),
        ));
    }
    if let Some(v) = &vault
        && v != loc.vault
    {
        issues.push(Finding::structure(
            path,
            subj,
            None,
            format!("vault `{v}` does not match folder `{}`", loc.vault),
        ));
    }

    let sheet = match (
        header_ok,
        id,
        title,
        vault,
        doc_type,
        subject,
        counterparty,
        doc_date,
        status,
        reviewed,
    ) {
        (
            true,
            Some(id),
            Some(title),
            Some(vault),
            Some(doc_type),
            Some(subject),
            Some(counterparty),
            Some(doc_date),
            Some(status),
            Some(reviewed),
        ) => Some(Sheet {
            id,
            title,
            vault,
            doc_type,
            subject,
            counterparty,
            doc_date,
            received,
            source,
            pages_seen: opt_string("pages_seen"),
            refs,
            status,
            supersedes,
            reviewed,
            generated_by: opt_string("generated_by"),
            tax: opt_string("tax"),
            facts,
            deadlines,
            body: body.trim().to_string(),
            path: path.to_string(),
        }),
        _ => None,
    };
    Parsed { sheet, issues }
}

fn parse_fact(
    item: &Node,
    idx: usize,
    path: &str,
    subject: Option<&str>,
    cfg: &Config,
    issues: &mut Vec<Finding>,
) -> Option<Fact> {
    let Node::Map(m) = item else {
        issues.push(Finding::structure(
            path,
            subject,
            None,
            format!("facts[{idx}] is not a map"),
        ));
        return None;
    };
    let key = match get(m, "key").and_then(Node::as_text) {
        Some(k) if !k.is_empty() => k,
        _ => {
            issues.push(Finding::structure(
                path,
                subject,
                None,
                format!("facts[{idx}] has no `key`"),
            ));
            return None;
        }
    };
    let k = Some(key.as_str());
    if !valid_key(&key) {
        issues.push(Finding::structure(
            path,
            subject,
            k,
            "key must use lowercase letters, digits, `_`, `-` and `.` only".into(),
        ));
        return None;
    }
    let unit = get(m, "unit")
        .and_then(Node::as_text)
        .filter(|s| !s.is_empty());
    let value = match get(m, "value") {
        None | Some(Node::Null) => {
            issues.push(Finding::structure(
                path,
                subject,
                k,
                "fact has no `value`".into(),
            ));
            return None;
        }
        Some(Node::Num(d)) => {
            let mut d = *d;
            if unit.as_deref().is_some_and(is_currency) && d.scale() < 2 {
                d.rescale(2);
            }
            Value::Number(d)
        }
        Some(Node::Bool(b)) => Value::Bool(*b),
        Some(Node::Str(s)) => {
            let t = s.trim();
            match parse_iso_date(t) {
                Some(d) => Value::Date(d),
                None => Value::Text(t.to_string()),
            }
        }
        Some(other) => {
            issues.push(Finding::structure(
                path,
                subject,
                k,
                format!("value must be a scalar, found {}", other.kind()),
            ));
            return None;
        }
    };
    let level = match get(m, "level").and_then(Node::as_text) {
        None => {
            issues.push(Finding::structure(
                path,
                subject,
                k,
                "fact has no `level`".into(),
            ));
            return None;
        }
        Some(s) => match parse_level(&s, cfg) {
            Some(l) => l,
            None => {
                issues.push(Finding::structure(
                    path,
                    subject,
                    k,
                    format!("unknown level `{s}`"),
                ));
                return None;
            }
        },
    };
    let note = get(m, "note")
        .and_then(Node::as_text)
        .filter(|s| !s.is_empty());
    if level == Level::Estimate && note.is_none() {
        issues.push(Finding::structure(
            path,
            subject,
            k,
            "estimate without a note naming its inputs".into(),
        ));
    }
    Some(Fact {
        key,
        value,
        unit,
        level,
        note,
    })
}

fn parse_deadline(
    item: &Node,
    idx: usize,
    path: &str,
    subject: Option<&str>,
    issues: &mut Vec<Finding>,
) -> Option<Deadline> {
    let Node::Map(m) = item else {
        issues.push(Finding::structure(
            path,
            subject,
            None,
            format!("deadlines[{idx}] is not a map"),
        ));
        return None;
    };
    let date = get(m, "date")
        .and_then(Node::as_text)
        .and_then(|s| parse_iso_date(&s));
    let what = get(m, "what")
        .and_then(Node::as_text)
        .filter(|s| !s.is_empty());
    let (Some(date), Some(what)) = (date, what) else {
        issues.push(Finding::structure(
            path,
            subject,
            None,
            format!("deadlines[{idx}] needs an ISO `date` and a `what`"),
        ));
        return None;
    };
    let done = match get(m, "done") {
        None | Some(Node::Null) | Some(Node::Bool(false)) => false,
        Some(Node::Bool(true)) => true,
        Some(_) => {
            issues.push(Finding::structure(
                path,
                subject,
                None,
                format!("deadlines[{idx}].done must be a boolean"),
            ));
            false
        }
    };
    let action = get(m, "action")
        .and_then(Node::as_text)
        .filter(|s| !s.is_empty());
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

    fn loc() -> Location<'static> {
        Location {
            vault: "auto",
            file_stem: "2026-01-01-x-y",
            rel_path: "auto/akten/2026-01-01-x-y.md",
        }
    }

    const GOOD: &str = "---\nid: 2026-01-01-x-y\ntitle: T\nvault: auto\ntype: contract\nsubject: s1\ncounterparty: X\ndoc_date: 2026-01-01\nsource: scans/a.pdf\nstatus: open\nreviewed: 2026-01-02\nfacts:\n  - {key: rate, value: 635.10, unit: EUR, level: document}\n  - {key: ends, value: 2027-01-17, level: user}\n  - {key: band, value: \"13100-17099\", level: document}\n  - {key: delta, value: -67, level: document}\n  - {key: opt, value: none, level: document}\n  - {key: q, value: unknown, level: estimate, note: \"n\"}\n  - {key: flag, value: true, level: document}\ndeadlines:\n  - {date: 2026-02-01, what: Cancel, action: \"send letter\"}\n---\nBody text.\n";

    fn cfg() -> Config {
        Config::default()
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
    }

    #[test]
    fn numbers_compare_as_decimals() {
        let a = GOOD.replace("635.10", "635.1");
        let pa = parse_sheet(&a, &loc(), &cfg()).sheet.unwrap();
        let pb = parse_sheet(GOOD, &loc(), &cfg()).sheet.unwrap();
        assert_eq!(pa.facts[0].value, pb.facts[0].value);
        let c = GOOD.replace("635.10", "635.11");
        let pc = parse_sheet(&c, &loc(), &cfg()).sheet.unwrap();
        assert_ne!(pc.facts[0].value, pb.facts[0].value);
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
    fn missing_field_is_reported() {
        let t = GOOD.replace("counterparty: X\n", "");
        let p = parse_sheet(&t, &loc(), &cfg());
        assert!(p.sheet.is_none());
        assert!(
            p.issues
                .iter()
                .any(|i| i.message.contains("`counterparty`"))
        );
    }

    #[test]
    fn id_and_vault_mismatch() {
        let t = GOOD
            .replace("id: 2026-01-01-x-y", "id: other")
            .replace("vault: auto", "vault: wohnen");
        let p = parse_sheet(&t, &loc(), &cfg());
        assert!(p.issues.iter().any(|i| i.message.contains("file name")));
        assert!(p.issues.iter().any(|i| i.message.contains("folder")));
    }

    #[test]
    fn duplicate_key_and_estimate_without_note() {
        let t = GOOD.replace("  - {key: flag", "  - {key: rate, value: 1, level: document}\n  - {key: e, value: 1, level: estimate}\n  - {key: flag");
        let p = parse_sheet(&t, &loc(), &cfg());
        assert!(p.issues.iter().any(|i| i.message.contains("duplicate")));
        assert!(
            p.issues
                .iter()
                .any(|i| i.message.contains("estimate without"))
        );
    }

    #[test]
    fn level_aliases() {
        let t = GOOD.replace("level: user", "level: Paul");
        let bad = parse_sheet(&t, &loc(), &cfg());
        assert!(
            bad.issues
                .iter()
                .any(|i| i.message.contains("unknown level"))
        );
        let ok = parse_sheet(&t, &loc(), &Config::default().with_user_alias("paul"));
        assert!(ok.issues.is_empty());
        assert_eq!(ok.sheet.unwrap().facts[1].level, Level::User);
    }

    #[test]
    fn bad_key_value_and_yaml() {
        let t = GOOD.replace("key: rate", "key: Rate");
        assert!(
            parse_sheet(&t, &loc(), &cfg())
                .issues
                .iter()
                .any(|i| i.message.contains("lowercase"))
        );
        let t = GOOD.replace("value: true", "value: [1, 2]");
        assert!(
            parse_sheet(&t, &loc(), &cfg())
                .issues
                .iter()
                .any(|i| i.message.contains("scalar"))
        );
        let p = parse_sheet("---\nid: [unclosed\n---\n", &loc(), &cfg());
        assert!(p.sheet.is_none() && !p.issues.is_empty());
        let p = parse_sheet("no front", &loc(), &cfg());
        assert!(p.issues[0].message.contains("frontmatter"));
    }

    #[test]
    fn reviewed_false_and_bad_status() {
        let t = GOOD.replace("reviewed: 2026-01-02", "reviewed: false");
        assert!(
            !parse_sheet(&t, &loc(), &cfg())
                .sheet
                .unwrap()
                .reviewed
                .is_reviewed()
        );
        let t = GOOD.replace("status: open", "status: weird");
        assert!(parse_sheet(&t, &loc(), &cfg()).sheet.is_none());
    }
}
