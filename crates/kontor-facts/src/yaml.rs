//! Frontmatter YAML as a small tree that keeps the raw scalar text and its quoting.
//!
//! The event parser of `saphyr-parser` is used directly, so numbers and identifiers
//! never pass through a float: the decimal is built from the text as written.

use chrono::NaiveDate;
use rust_decimal::Decimal;
use saphyr_parser::{Event, Parser, ScalarStyle};

#[derive(Debug, Clone)]
pub(crate) enum Node {
    Scalar {
        text: String,
        plain: bool,
        tagged: bool,
    },
    Seq(Vec<Node>),
    Map(Vec<(String, Node)>),
}

/// A scalar after type resolution.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Resolved {
    Null,
    Bool(bool),
    Num(Decimal),
    Date(NaiveDate),
    /// Looks like an ISO date (`dddd-dd-dd`) but is not a calendar date.
    BadDate(String),
    Text(String),
}

enum Frame {
    Seq(Vec<Node>),
    Map {
        entries: Vec<(String, Node)>,
        key: Option<String>,
    },
}

/// Nesting deeper than this is an error, so hostile input cannot overflow the stack
/// (neither while building the tree nor while dropping it).
pub(crate) const MAX_DEPTH: usize = 64;

/// A parsed document and whether anything followed it.
pub(crate) struct Document {
    pub root: Node,
    /// True when content followed the first document (`...`, a second `---`); it is ignored.
    pub trailing: bool,
}

/// Parse the first YAML document of `src`.
pub(crate) fn parse_yaml(src: &str) -> Result<Document, String> {
    let mut stack: Vec<Frame> = Vec::new();
    let mut root: Option<Node> = None;
    let mut ended = false;
    let mut trailing = false;
    for item in Parser::new_from_str(src) {
        let (event, _) = item.map_err(|e| e.to_string())?;
        if ended {
            if !matches!(event, Event::StreamEnd) {
                trailing = true;
            }
            break;
        }
        let done = match event {
            Event::Scalar(text, style, _, tag) => Some(Node::Scalar {
                text: text.into_owned(),
                plain: style == ScalarStyle::Plain,
                tagged: tag.is_some(),
            }),
            Event::SequenceStart(..) => {
                if stack.len() >= MAX_DEPTH {
                    return Err(format!("nesting deeper than {MAX_DEPTH} levels"));
                }
                stack.push(Frame::Seq(Vec::new()));
                None
            }
            Event::MappingStart(..) => {
                if stack.len() >= MAX_DEPTH {
                    return Err(format!("nesting deeper than {MAX_DEPTH} levels"));
                }
                stack.push(Frame::Map {
                    entries: Vec::new(),
                    key: None,
                });
                None
            }
            Event::SequenceEnd => match stack.pop() {
                Some(Frame::Seq(v)) => Some(Node::Seq(v)),
                _ => return Err("unbalanced sequence".into()),
            },
            Event::MappingEnd => match stack.pop() {
                Some(Frame::Map { entries, key: None }) => Some(Node::Map(entries)),
                _ => return Err("unbalanced mapping".into()),
            },
            Event::Alias(_) => return Err("YAML aliases are not supported".into()),
            Event::DocumentEnd => {
                ended = true;
                None
            }
            _ => None,
        };
        if let Some(node) = done {
            match stack.last_mut() {
                None => {
                    root = Some(node);
                }
                Some(Frame::Seq(v)) => v.push(node),
                Some(Frame::Map { entries, key }) => match key.take() {
                    Some(k) => entries.push((k, node)),
                    None => match node {
                        Node::Scalar { text, .. } => *key = Some(text.trim().to_string()),
                        _ => return Err("a map key must be a plain scalar".into()),
                    },
                },
            }
        }
    }
    let root = root.ok_or_else(|| "empty document".to_string())?;
    Ok(Document { root, trailing })
}

/// Keys that occur more than once in a map, in order of first repetition.
pub(crate) fn duplicate_keys(map: &[(String, Node)]) -> Vec<String> {
    let mut seen: Vec<&str> = Vec::new();
    let mut dups: Vec<String> = Vec::new();
    for (k, _) in map {
        if seen.contains(&k.as_str()) {
            if !dups.contains(k) {
                dups.push(k.clone());
            }
        } else {
            seen.push(k);
        }
    }
    dups
}

impl Node {
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Node::Scalar { .. } => "scalar",
            Node::Seq(_) => "list",
            Node::Map(_) => "map",
        }
    }

    /// Raw scalar text, trimmed. `None` for lists and maps.
    pub(crate) fn raw(&self) -> Option<&str> {
        match self {
            Node::Scalar { text, .. } => Some(text.trim()),
            _ => None,
        }
    }

    /// Raw text of a non-empty scalar.
    pub(crate) fn raw_nonempty(&self) -> Option<String> {
        self.raw().filter(|s| !s.is_empty()).map(str::to_string)
    }

    /// Type resolution. Plain and quoted scalars resolve alike (a quoted `"635.10"`
    /// equals the number 635.10), except that only a plain scalar can be null and a
    /// quoted string that looks like an invalid date stays text.
    pub(crate) fn resolve(&self) -> Option<Resolved> {
        let Node::Scalar {
            text,
            plain,
            tagged,
        } = self
        else {
            return None;
        };
        let t = text.trim();
        if *tagged {
            return Some(Resolved::Text(t.to_string()));
        }
        if *plain && (t.is_empty() || matches!(t, "~" | "null" | "Null" | "NULL")) {
            return Some(Resolved::Null);
        }
        match t {
            "true" | "True" | "TRUE" => return Some(Resolved::Bool(true)),
            "false" | "False" | "FALSE" => return Some(Resolved::Bool(false)),
            _ => {}
        }
        if let Some(d) = plain_decimal(t) {
            return Some(Resolved::Num(d));
        }
        if looks_like_date(t) {
            return Some(match crate::parse::parse_iso_date(t) {
                Some(d) => Resolved::Date(d),
                None if *plain => Resolved::BadDate(t.to_string()),
                None => Resolved::Text(t.to_string()),
            });
        }
        Some(Resolved::Text(t.to_string()))
    }
}

fn looks_like_date(t: &str) -> bool {
    let b = t.as_bytes();
    b.len() == 10
        && b.iter().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                *c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
}

/// Decimal from text, exactly, or `None`: only `[+-]digits[.digits]`, no leading zero
/// before further digits (`004711`, `01067` are identifiers), and no more digits than
/// a decimal holds exactly. Hex, exponents and `.inf` stay text.
pub(crate) fn plain_decimal(t: &str) -> Option<Decimal> {
    let unsigned = t.strip_prefix(['+', '-']).unwrap_or(t);
    let (int, frac) = match unsigned.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (unsigned, None),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    if !digits(int) || frac.is_some_and(|f| !digits(f)) {
        return None;
    }
    if int.len() > 1 && int.starts_with('0') {
        return None;
    }
    Decimal::from_str_exact(t.strip_prefix('+').unwrap_or(t)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn res(src: &str) -> Resolved {
        let doc = parse_yaml(&format!("v: {src}\n")).unwrap();
        let Node::Map(m) = doc.root else {
            panic!("map")
        };
        m[0].1.resolve().unwrap()
    }

    #[test]
    fn scalar_resolution() {
        assert_eq!(res("635.10"), Resolved::Num("635.10".parse().unwrap()));
        assert_eq!(res("\"635.10\""), Resolved::Num("635.10".parse().unwrap()));
        assert_eq!(res("-67"), Resolved::Num(Decimal::from(-67)));
        assert_eq!(res("004711"), Resolved::Text("004711".into()));
        assert_eq!(res("01067"), Resolved::Text("01067".into()));
        assert_eq!(res("0.5"), Resolved::Num("0.5".parse().unwrap()));
        assert_eq!(res("0x1F"), Resolved::Text("0x1F".into()));
        assert_eq!(res("1e3"), Resolved::Text("1e3".into()));
        assert_eq!(
            res("12345678901234567890123456789012345"),
            Resolved::Text("12345678901234567890123456789012345".into())
        );
        assert_eq!(res("yes"), Resolved::Text("yes".into()));
        assert_eq!(res("no"), Resolved::Text("no".into()));
        assert_eq!(res("true"), Resolved::Bool(true));
        assert_eq!(res("\"false\""), Resolved::Bool(false));
        assert_eq!(res("none"), Resolved::Text("none".into()));
        assert_eq!(res("~"), Resolved::Null);
        assert_eq!(res("\"null\""), Resolved::Text("null".into()));
        assert!(matches!(res("2026-02-28"), Resolved::Date(_)));
        assert!(matches!(res("2026-02-30"), Resolved::BadDate(_)));
        assert_eq!(res("\"2026-02-30\""), Resolved::Text("2026-02-30".into()));
        assert_eq!(res("\"13100-17099\""), Resolved::Text("13100-17099".into()));
    }

    #[test]
    fn empty_value_is_null() {
        let Node::Map(m) = parse_yaml("a:\nb: x\n").unwrap().root else {
            panic!()
        };
        assert_eq!(m[0].1.resolve(), Some(Resolved::Null));
    }

    #[test]
    fn tree_shapes_and_errors() {
        let n = parse_yaml("a: [1, 2]\nb: {c: d}\n").unwrap().root;
        let Node::Map(m) = n else { panic!() };
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].1.kind(), "list");
        assert_eq!(m[1].1.kind(), "map");
        assert!(parse_yaml("a: [unclosed\n").is_err());
        assert!(parse_yaml("a: &x 1\nb: *x\n").is_err());
        assert!(parse_yaml("").is_err());
    }

    #[test]
    fn trailing_content_after_first_document_is_flagged() {
        assert!(!parse_yaml("a: 1\n").unwrap().trailing);
        assert!(!parse_yaml("a: 1\n...\n").unwrap().trailing);
        assert!(parse_yaml("a: 1\n...\nb: 2\n").unwrap().trailing);
        assert!(parse_yaml("a: 1\n--- # comment\nb: 2\n").unwrap().trailing);
    }

    #[test]
    fn deep_nesting_is_an_error_not_a_crash() {
        let deep = format!("a: {}{}\n", "[".repeat(100_000), "]".repeat(100_000));
        assert!(parse_yaml(&deep).is_err());
        let deep_map = format!("a: {}1{}\n", "{b: ".repeat(1000), "}".repeat(1000));
        assert!(parse_yaml(&deep_map).is_err());
        let ok = format!("a: {}1{}\n", "[".repeat(10), "]".repeat(10));
        assert!(parse_yaml(&ok).is_ok());
    }

    #[test]
    fn duplicate_keys_are_found() {
        let Node::Map(m) = parse_yaml("a: 1\nb: 2\na: 3\na: 4\n").unwrap().root else {
            panic!()
        };
        assert_eq!(m.len(), 4);
        assert_eq!(duplicate_keys(&m), ["a"]);
    }
}
