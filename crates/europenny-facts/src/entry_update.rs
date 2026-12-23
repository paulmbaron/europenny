//! An index entry draft for a file that has an entry already changes that
//! entry and does not rewrite it: what the draft does not name stays as it
//! is written, what it replaces or drops is reported with its old value.
//! See docs/INDEX.md, "Writing".
//!
//! Decided on the two texts alone. The result is an ordinary entry; the
//! fields `drop`, `new_document` and `entry_revision` exist in a draft only.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use serde::Serialize;

use crate::due::words;
use crate::edit::{Kind, SNode, header_entry, parse_spans};
use crate::index::{STAMP_FIELDS, over_limits};
use crate::one_line;
use crate::parse::split_frontmatter;

/// The draft field that lists what no longer holds.
const DROP: &str = "drop";
/// The draft field that replaces the whole entry: the file at the path is
/// a different document now.
pub const NEW_DOCUMENT: &str = "new_document";
/// The draft field that names the entry the draft was made from: its
/// [`entry_revision`]. Without it an update could undo another session's.
pub const ENTRY_REVISION: &str = "entry_revision";

/// The revision of an entry by its text: `e1-` and 16 hex digits of the
/// SHA-256 of all but the stamps, which change also when a file was only
/// touched. A pure function.
pub fn entry_revision(text: &str) -> String {
    let text = text.replace("\r\n", "\n");
    let stamp = |l: &&str| {
        l.split_once(':')
            .is_some_and(|(name, _)| STAMP_FIELDS.contains(&name))
    };
    let said = match split_frontmatter(&text) {
        Some((front, body)) => {
            let front: Vec<&str> = front.lines().filter(|l| !stamp(l)).collect();
            format!("{}\n---\n{body}", front.join("\n"))
        }
        None => text,
    };
    let hash = crate::hash::sha256_hex(said.as_bytes());
    format!("e1-{}", hash.get(..16).unwrap_or(&hash))
}

/// The [`ENTRY_REVISION`] a draft gives; empty when the field has no value.
pub fn revision_given(draft: &str) -> Option<String> {
    let draft = draft.replace("\r\n", "\n");
    let parts = Parts::of(&draft).ok()?;
    let field = parts.field(ENTRY_REVISION).ok()??;
    Some(scalar(field).unwrap_or_default().to_string())
}

/// What happened to one fact, deadline or header field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Replaced,
    Dropped,
    New,
}

/// One change to the entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EntryChange {
    pub kind: ChangeKind,
    /// The fact's key, the deadline's date and words, or `the title` for a
    /// header field.
    pub what: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new: Option<String>,
    /// Why it was dropped, in the draft's words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

impl EntryChange {
    /// One line with every value in full.
    pub fn line(&self) -> String {
        let text = |v: &Option<String>| v.clone().filter(|v| !v.is_empty());
        let said = |v| text(v).map(|v| format!(": {v}")).unwrap_or_default();
        let or_nothing = |v| text(v).unwrap_or_else(|| "nothing".into());
        one_line(&match self.kind {
            ChangeKind::Replaced => format!(
                "replaced {}: {} -> {}",
                self.what,
                or_nothing(&self.old),
                or_nothing(&self.new)
            ),
            ChangeKind::Dropped => format!(
                "dropped {}{} - {}",
                self.what,
                said(&self.old),
                self.why.as_deref().unwrap_or_default()
            ),
            ChangeKind::New => format!("new {}{}", self.what, said(&self.new)),
        })
    }
}

/// The entry with the draft's changes in it.
#[derive(Debug, Clone, Serialize)]
pub struct EntryUpdate {
    /// The whole entry, without the stamps.
    #[serde(skip)]
    pub text: String,
    pub kept_facts: usize,
    pub kept_deadlines: usize,
    pub changes: Vec<EntryChange>,
    /// New deadlines on the day of a kept one: perhaps the same in other words.
    pub same_day: Vec<String>,
    /// The facts the draft names, by subject and key.
    #[serde(skip)]
    pub named: BTreeSet<(Option<String>, String)>,
}

impl EntryUpdate {
    /// `kept 14 facts, 3 deadlines`.
    pub fn kept(&self) -> String {
        let count = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
        format!(
            "kept {}, {}",
            count(self.kept_facts, "fact"),
            count(self.kept_deadlines, "deadline")
        )
    }

    /// What was kept, then one line per change. A replaced summary or body
    /// is only named: the session has both.
    pub fn lines(&self) -> Vec<String> {
        let change = |c: &EntryChange| match &*c.what {
            "the summary" | "the body" => format!("replaced {}", c.what),
            _ => c.line(),
        };
        let changes = self.changes.iter().map(change);
        std::iter::once(self.kept()).chain(changes).collect()
    }
}

/// A fact, a deadline or an item of `drop` as one of the two texts has it.
struct Item {
    /// The YAML of the item, to stand after `  - `.
    raw: String,
    /// Its fields as written, but the subject.
    fields: Vec<(String, String)>,
    /// As written, else the only subject of its entry.
    subject: Option<String>,
    /// True when `raw` itself names the subject.
    own_subject: bool,
    /// What makes two items the same one under a subject: the key, read as
    /// its canonical one, or the date and the words of a deadline.
    id: String,
}

impl Item {
    fn get(&self, name: &str) -> Option<&str> {
        let field = self.fields.iter().find(|(n, _)| n == name);
        field.map(|(_, v)| v.as_str())
    }

    fn text(&self, name: &str) -> &str {
        self.get(name).unwrap_or_default()
    }

    fn is(&self, other: &Item) -> bool {
        self.subject == other.subject && self.id == other.id && !self.id.is_empty()
    }

    /// The key, or the date and words; with the subject when `with`.
    fn name(&self, with: bool) -> String {
        let s = match self.get("key") {
            Some(k) => k.to_string(),
            None => format!("{} \"{}\"", self.text("date"), self.text("what")),
        };
        match &self.subject {
            Some(subject) if with => format!("{s} [{subject}]"),
            _ => s,
        }
    }

    /// The value with its unit, then the other fields; beside `other` only
    /// those it does not share.
    fn says(&self, other: Option<&Item>) -> String {
        let value: Vec<&str> = ["value", "unit"]
            .iter()
            .filter_map(|n| self.get(n))
            .collect();
        let rest: Vec<String> = self
            .fields
            .iter()
            .filter(|(n, _)| !matches!(&**n, "key" | "value" | "unit" | "date" | "what"))
            .filter(|(n, v)| other.is_none_or(|o| o.get(n) != Some(v)))
            .map(|(n, v)| format!("{n}: {v}"))
            .collect();
        match (value.join(" "), rest.join(", ")) {
            (v, r) if r.is_empty() => v,
            (v, r) if v.is_empty() => r,
            (v, r) => format!("{v} ({r})"),
        }
    }

    /// The YAML for an entry whose only subject is `only`: an item that
    /// left its subject to the entry names it once that would change it.
    fn raw_under(&self, only: Option<&str>) -> String {
        match &self.subject {
            Some(s) if !self.own_subject && only != Some(s) => match self.raw.strip_prefix('{') {
                Some(rest) => format!("{{subject: {s}, {}", rest.trim_start()),
                None => format!("subject: {s}\n    {}", self.raw),
            },
            _ => self.raw.clone(),
        }
    }
}

fn scalar(node: &SNode) -> Option<&str> {
    node.scalar().map(|(t, _)| t.trim())
}

/// A header field: its name, its value and its lines as written.
struct Field<'a> {
    name: &'a str,
    value: String,
    raw: &'a str,
}

/// One of the two texts, taken apart.
struct Parts<'a> {
    front: &'a str,
    body: &'a str,
    root: SNode,
}

impl<'a> Parts<'a> {
    fn of(text: &'a str) -> Result<Self, String> {
        let (front, body) =
            split_frontmatter(text).ok_or("no YAML frontmatter between `---` lines")?;
        let root = parse_spans(front).map_err(|e| e.to_string())?;
        if root.map().is_none() || front.trim_start().starts_with('{') {
            return Err("the frontmatter is not a map with one field per line".into());
        }
        Ok(Parts { front, body, root })
    }

    fn field<'b>(&'b self, name: &'b str) -> Result<Option<&'b SNode>, String> {
        let entry = header_entry(&self.root, name).map_err(|e| e.to_string())?;
        Ok(entry.map(|(_, v)| v))
    }

    fn header(&self) -> Vec<Field<'_>> {
        let map = self.root.map().unwrap_or_default();
        map.iter()
            .enumerate()
            .filter_map(|(i, (k, v))| {
                let end = map.get(i + 1).map_or(self.front.len(), |(n, _)| n.start);
                let raw = self.front[k.start..end].trim_end();
                let value = scalar(v)
                    .or_else(|| raw.split_once(':').map(|(_, v)| v.trim()))
                    .unwrap_or_default();
                Some(Field {
                    name: scalar(k)?,
                    value: value.to_string(),
                    raw,
                })
            })
            .collect()
    }

    /// The nodes of a list field; an empty or missing one has none.
    fn list<'b>(&'b self, name: &'b str) -> Result<&'b [SNode], String> {
        match self.field(name)? {
            None => Ok(&[]),
            Some(n) => match &n.kind {
                Kind::Seq(items) => Ok(items),
                Kind::Scalar { text, .. } if matches!(text.trim(), "" | "~" | "null") => Ok(&[]),
                _ => Err(format!("`{name}` is not a list")),
            },
        }
    }

    fn subjects(&self) -> Result<Vec<String>, String> {
        let one = self.field("subjects")?.and_then(scalar);
        if let Some(s) = one.filter(|s| !s.is_empty()) {
            return Ok(vec![s.to_string()]);
        }
        let items = self.list("subjects")?.iter().filter_map(scalar);
        Ok(items.map(str::to_string).collect())
    }

    /// The YAML of one list item, its further lines moved to stand under
    /// `  - `.
    fn raw(&self, n: &SNode) -> String {
        let mut end = n.end;
        if self.front[n.start..].starts_with('{') {
            // The end is the closing brace; a comment behind it belongs to it.
            end += 1;
            let line = self.front[end..].split('\n').next().unwrap_or_default();
            if line.trim_start().starts_with('#') {
                end += line.len();
            }
        }
        let mut out = String::new();
        for (i, line) in self.front[n.start..end].trim_end().split('\n').enumerate() {
            if i == 0 {
                out.push_str(line);
                continue;
            }
            let text = line.trim_start_matches(' ');
            out.push('\n');
            if !text.is_empty() {
                let blanks = (line.len() - text.len() + 4).saturating_sub(n.start_col);
                out.push_str(&" ".repeat(blanks));
                out.push_str(text);
            }
        }
        out
    }

    fn items(
        &self,
        name: &str,
        subjects: &[String],
        canonical: &dyn Fn(&str, Option<&str>) -> String,
    ) -> Result<Vec<Item>, String> {
        let item = |n: &SNode| {
            let mut fields: Vec<(String, String)> = n
                .map()
                .unwrap_or_default()
                .iter()
                .filter_map(|(k, v)| {
                    let text = scalar(v).unwrap_or_else(|| self.front[v.start..v.end].trim());
                    (!text.is_empty()).then(|| (scalar(k).unwrap_or("?").into(), text.into()))
                })
                .collect();
            let own = fields.iter().position(|(n, _)| n == "subject");
            let own = own.map(|i| fields.remove(i).1);
            let mut item = Item {
                raw: self.raw(n),
                fields,
                own_subject: own.is_some(),
                subject: own.or_else(|| match subjects {
                    [only] => Some(only.clone()),
                    _ => None,
                }),
                id: String::new(),
            };
            item.id = match (item.get("key"), item.get("date")) {
                (Some(key), _) => canonical(key, item.subject.as_deref()),
                (None, Some(date)) => format!("{date} {:?}", words(item.text("what"))),
                (None, None) => String::new(),
            };
            item
        };
        Ok(self.list(name)?.iter().map(item).collect())
    }
}

/// The entry `old` with the changes of `draft` in it.
///
/// A fact with the key and subject of an old one replaces it, a deadline
/// with its date, words and subject likewise; a header field the draft gives
/// replaces the old one; what `drop` names goes; everything else stays as
/// written. `canonical` reads a fact key under its subject, so an alias
/// names the same fact. With `new_document` nothing of the old entry stays
/// and all of it is listed as dropped. The error lists why the draft cannot
/// be applied.
pub fn update_entry(
    old: &str,
    draft: &str,
    canonical: &dyn Fn(&str, Option<&str>) -> String,
) -> Result<EntryUpdate, Vec<String>> {
    let (old, new) = (old.replace("\r\n", "\n"), draft.replace("\r\n", "\n"));
    let old = Parts::of(&old).map_err(|e| {
        vec![format!(
            "the existing entry cannot be updated: {e}; correct its file by hand"
        )]
    })?;
    let new = Parts::of(&new).map_err(|e| vec![e])?;
    apply(&old, &new, draft.len(), canonical).map_err(|e| match e {
        Refusal::One(e) => vec![e],
        Refusal::All(e) => e,
    })
}

enum Refusal {
    One(String),
    All(Vec<String>),
}

impl From<String> for Refusal {
    fn from(e: String) -> Self {
        Refusal::One(e)
    }
}

fn apply(
    old: &Parts<'_>,
    new: &Parts<'_>,
    bytes: usize,
    canonical: &dyn Fn(&str, Option<&str>) -> String,
) -> Result<EntryUpdate, Refusal> {
    let whole = match new.field(NEW_DOCUMENT)?.map(scalar) {
        None => None,
        Some(Some(why)) if !why.is_empty() => Some(why.to_string()),
        Some(_) => {
            return Err(
                format!("`{NEW_DOCUMENT}` says in a few words what the file is now").into(),
            );
        }
    };
    let old_subjects = old.subjects()?;
    let subjects = if new.field("subjects")?.is_some() || whole.is_some() {
        new.subjects()?
    } else {
        old_subjects.clone()
    };
    let only = match subjects.as_slice() {
        [s] => Some(s.as_str()),
        _ => None,
    };
    let facts = new.items("facts", &subjects, canonical)?;
    let deadlines = new.items("deadlines", &subjects, canonical)?;
    let states_something = !facts.is_empty() || !deadlines.is_empty();
    let mut problems = over_limits(bytes, facts.len(), deadlines.len());

    let mut drops = [Vec::new(), Vec::new()];
    for d in new.items(DROP, &[], canonical)? {
        let usable = d
            .fields
            .iter()
            .all(|(f, _)| matches!(&**f, "key" | "date" | "what" | "why"));
        let deadline = d.get("date").is_some() && d.get("what").is_some();
        if !usable || d.get("why").is_none() || d.get("key").is_some() == deadline {
            problems.push(format!(
                "an item of `drop` is {{key, why}} or, for a deadline, {{date, what, why}}, with `subject` where the entry has several: {}",
                one_line(&d.raw)
            ));
        } else {
            drops[usize::from(deadline)].push(d);
        }
    }

    let mut u = EntryUpdate {
        text: String::new(),
        kept_facts: 0,
        kept_deadlines: 0,
        changes: Vec::new(),
        same_day: Vec::new(),
        named: facts
            .iter()
            .map(|f| (f.subject.clone(), f.text("key").to_string()))
            .collect(),
    };
    let replaced = |what: &str, old: &str, new: Option<&str>| EntryChange {
        kind: ChangeKind::Replaced,
        what: format!("the {what}"),
        old: Some(old.to_string()),
        new: new.map(str::to_string),
        why: None,
    };

    // The header, in the order of the old entry. The reading record and the
    // stamp are the draft's own.
    let own = |f: &str| matches!(f, "source_sha256" | "read");
    let apart = |f: &str| {
        STAMP_FIELDS.contains(&f)
            || matches!(
                f,
                "facts" | "deadlines" | DROP | NEW_DOCUMENT | ENTRY_REVISION
            )
    };
    let given = new.header();
    let mut head: Vec<&str> = Vec::new();
    let before = old.header();
    for f in before.iter().filter(|f| !apart(f.name)) {
        let now = given.iter().find(|n| n.name == f.name);
        // A fact ends a `skip`.
        let gone = own(f.name) || whole.is_some() || (f.name == "skip" && states_something);
        match now {
            Some(n) => {
                if n.value != f.value && !own(f.name) {
                    u.changes.push(replaced(f.name, &f.value, Some(&n.value)));
                }
                head.push(n.raw);
            }
            None if !gone => head.push(f.raw),
            None if own(f.name) => {}
            None => u.changes.push(replaced(f.name, &f.value, None)),
        }
    }
    let added = |f: &&Field<'_>| !apart(f.name) && !before.iter().any(|b| b.name == f.name);
    head.extend(given.iter().filter(added).map(|f| f.raw));

    let mut text = format!("---\n{}\n", head.join("\n"));
    for ((name, items), drops) in [("facts", &facts), ("deadlines", &deadlines)]
        .into_iter()
        .zip(&drops)
    {
        let before = old.items(name, &old_subjects, canonical)?;
        let lines = change_list(
            &before,
            items,
            drops,
            whole.as_deref(),
            only,
            &mut u,
            &mut problems,
        );
        if !lines.is_empty() {
            let _ = writeln!(text, "{name}:\n  - {}", lines.join("\n  - "));
        }
    }
    if !problems.is_empty() {
        return Err(Refusal::All(problems));
    }
    text.push_str("---\n");
    let (before, after) = (old.body.trim(), new.body.trim());
    if whole.is_none() && after.is_empty() {
        text.push_str(old.body);
    } else {
        if !before.is_empty() && before != after {
            let after = Some(after).filter(|a| !a.is_empty());
            u.changes.push(replaced("body", before, after));
        }
        text.push_str(new.body);
    }
    u.text = text;
    Ok(u)
}

/// One list of the entry: the old items with the new ones in their place,
/// without the dropped ones, then the rest of the new ones. Counts and
/// changes go to `u`.
fn change_list(
    old: &[Item],
    new: &[Item],
    drops: &[Item],
    whole: Option<&str>,
    only: Option<&str>,
    u: &mut EntryUpdate,
    problems: &mut Vec<String>,
) -> Vec<String> {
    let several = only.is_none();
    let hits = |d: &Item, i: &Item| d.id == i.id && (d.subject.is_none() || d.subject == i.subject);
    for d in drops {
        let found: Vec<&Item> = old.iter().filter(|i| hits(d, i)).collect();
        if found.is_empty() {
            problems.push(format!(
                "`drop` names {}, which the entry does not hold",
                d.name(true)
            ));
        } else if found.iter().any(|i| i.subject != found[0].subject) {
            let named: Vec<String> = found.iter().map(|i| i.name(true)).collect();
            problems.push(format!(
                "`drop` names {}, which may be {}: give its `subject`",
                d.name(true),
                named.join(" or ")
            ));
        }
        if let Some(n) = new.iter().find(|n| hits(d, n)) {
            problems.push(format!(
                "{} is both given and in `drop`; giving it replaces the old one",
                n.name(several)
            ));
        }
    }
    let mut out: Vec<String> = Vec::new();
    let mut used = vec![false; new.len()];
    let mut kept: Vec<&Item> = Vec::new();
    let mut same = 0;
    for o in old {
        if let Some(i) = new.iter().position(|n| o.is(n)) {
            let n = &new[i];
            if o.fields == n.fields {
                same += 1;
            } else {
                let what = if o.get("key") == n.get("key") {
                    n.name(several)
                } else {
                    format!("{} (was {})", n.name(several), o.name(false))
                };
                u.changes.push(EntryChange {
                    kind: ChangeKind::Replaced,
                    what,
                    old: Some(o.says(Some(n))),
                    new: Some(n.says(Some(o))),
                    why: None,
                });
            }
            if !used[i] {
                out.push(n.raw.clone());
            }
            used[i] = true;
            continue;
        }
        let drop = drops.iter().find(|d| hits(d, o));
        match whole.or_else(|| drop.and_then(|d| d.get("why"))) {
            Some(why) => u.changes.push(EntryChange {
                kind: ChangeKind::Dropped,
                what: o.name(several),
                old: Some(o.says(None)),
                new: None,
                why: Some(why.to_string()),
            }),
            None => {
                kept.push(o);
                out.push(o.raw_under(only));
            }
        }
    }
    for (n, _) in new.iter().zip(used).filter(|(_, used)| !used) {
        u.changes.push(EntryChange {
            kind: ChangeKind::New,
            what: n.name(several),
            old: None,
            new: Some(n.says(None)),
            why: None,
        });
        out.push(n.raw.clone());
        let day = |k: &&&Item| {
            n.get("key").is_none() && k.subject == n.subject && k.get("date") == n.get("date")
        };
        u.same_day.extend(kept.iter().filter(day).map(|k| {
            format!(
                "{} is new beside the kept {}; if they are one deadline, drop the old one",
                n.name(several),
                k.name(several)
            )
        }));
    }
    let count = if old.iter().any(|o| o.get("key").is_some()) {
        &mut u.kept_facts
    } else {
        &mut u.kept_deadlines
    };
    *count += kept.len() + same;
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::parse_entry;
    use crate::model::Config;

    const OLD: &str = "---
path: auto/L.md
source_sha256: aa
read: {extent: full, deadlines: checked}
kind: ledger # by hand
title: Car ledger
summary: >
  Rates and mileage.
  Open it for the history.
subjects: [lease-4711]
facts:
  - {key: monthly_rate, value: 512.40, unit: EUR, level: user, where: \"Rates\"}
  - {key: odometer, value: 23400, unit: km, level: user}  # from the photo
  - key: tyres
    value: \"winter set, to be
      changed in April\"
    level: user
    note: |
      first line
        indented
  - {key: garage, value: Werkstatt Muster, level: user}
deadlines:
- {date: 2027-03-01, what: Service due, action: Book it}
-   date: 2027-04-01
    what: Change the tyres
sha256: 00
size: 3
indexed: 2026-12-01T00:00:00Z
---
A note by hand.
";
    const HEAD: &str =
        "path: auto/L.md\nsource_sha256: bb\nread: {extent: full, deadlines: checked}\n";

    fn draft(rest: &str) -> String {
        format!("---\n{HEAD}{rest}---\n")
    }

    fn canonical(key: &str, _: Option<&str>) -> String {
        if key == "rate" { "monthly_rate" } else { key }.to_string()
    }

    fn up(old: &str, rest: &str) -> EntryUpdate {
        update_entry(old, &draft(rest), &canonical).unwrap()
    }

    fn refused(rest: &str) -> String {
        let e = update_entry(OLD, &draft(rest), &canonical).unwrap_err();
        e.join("\n")
    }

    fn entry(text: &str) -> crate::Entry {
        let p = parse_entry(
            text,
            Some("_europenny/index/auto/L.md.md"),
            &Config::default(),
        );
        let errors: Vec<_> = p
            .issues
            .iter()
            .filter(|i| i.severity == crate::Severity::Error && !i.message.contains("sha256"))
            .collect();
        assert!(errors.is_empty(), "{errors:?}\n{text}");
        p.entry.unwrap()
    }

    /// A draft that names nothing keeps every fact, deadline and field, as
    /// written; only the stamp and the reading record are its own.
    #[test]
    fn what_the_draft_does_not_name_stays_word_for_word() {
        let u = up(OLD, "");
        assert_eq!(u.lines(), ["kept 4 facts, 2 deadlines"]);
        for line in OLD.lines().filter(|l| l.starts_with("  - {")) {
            assert!(u.text.contains(line), "{line}\n{}", u.text);
        }
        assert!(u.text.contains("kind: ledger # by hand\n"));
        assert!(u.text.contains("source_sha256: bb\n") && !u.text.contains("indexed"));
        assert!(u.text.ends_with("---\nA note by hand.\n"));
        let (a, b) = (entry(OLD), entry(&u.text));
        assert_eq!((&a.facts, &a.deadlines), (&b.facts, &b.deadlines));
        assert_eq!(
            (a.title, a.summary, a.subjects),
            (b.title, b.summary, b.subjects)
        );
        // The same from an entry with Windows line ends, and once more.
        assert_eq!(up(&OLD.replace('\n', "\r\n"), "").text, u.text);
        assert_eq!(up(&u.text, "").text, u.text);
    }

    #[test]
    fn a_change_replaces_drops_and_adds_and_says_so() {
        let u = up(
            OLD,
            "title: Car
facts:
  - {key: odometer, value: 31000, unit: km, level: user}
  - {key: rate, value: 512.40, unit: EUR, level: document}
  - {key: fuel_card, value: K-1, level: user}
drop:
  - {key: garage, why: closed}
  - {date: 2027-03-01, what: \"service: due\", why: done}
deadlines:
  - {date: 2027-04-01, what: Change the tyres, action: Call first}
",
        );
        assert_eq!(
            u.lines(),
            [
                "kept 1 fact, 0 deadlines",
                "replaced the title: Car ledger -> Car",
                "replaced rate (was monthly_rate): 512.40 EUR (level: user, where: Rates) -> 512.40 EUR (level: document)",
                "replaced odometer: 23400 km -> 31000 km",
                "dropped garage: Werkstatt Muster (level: user) - closed",
                "new fuel_card: K-1 (level: user)",
                "dropped 2027-03-01 \"Service due\": action: Book it - done",
                "replaced 2027-04-01 \"Change the tyres\": nothing -> action: Call first",
            ]
        );
        let e = entry(&u.text);
        let keys: Vec<&str> = e.facts.iter().map(|f| f.fact.key.as_str()).collect();
        assert_eq!(keys, ["rate", "odometer", "tyres", "fuel_card"]);
        assert_eq!(e.deadlines.len(), 1);
        assert!(!u.text.contains("drop"));
        // Sent again as it stands, a fact counts as kept.
        let same = "facts:\n  - {key: garage, value: \"Werkstatt Muster\", level: user}\n";
        assert_eq!(up(OLD, same).lines(), ["kept 4 facts, 2 deadlines"]);
    }

    /// What cannot be applied as written is refused, never guessed.
    #[test]
    fn a_drop_that_does_not_fit_is_refused() {
        for (rest, why) in [
            ("drop: [{key: garage}]\n", "why"),
            ("drop: [{key: garage, why: }]\n", "why"),
            ("drop: [{why: gone}]\n", "{key, why}"),
            ("drop: [garage]\n", "{key, why}"),
            ("drop: garage\n", "not a list"),
            ("drop: [{key: garage, reason: x, why: y}]\n", "{key, why}"),
            ("drop: [{key: garag, why: x}]\n", "does not hold"),
            ("drop: [{date: 2027-03-01, why: x}]\n", "{date, what, why}"),
            (
                "drop: [{date: 2027-03-01, what: Service, why: x}]\n",
                "does not hold",
            ),
            (
                "facts: [{key: garage, value: x, level: user}]\ndrop: [{key: garage, why: x}]\n",
                "both given",
            ),
            ("new_document:\n", "few words"),
        ] {
            let e = refused(rest);
            assert!(e.contains(why), "{rest}: {e}");
        }
        let e = update_entry("---\n{path: x}\n---\n", &draft(""), &canonical).unwrap_err();
        assert!(e[0].contains("by hand"), "{e:?}");
        assert!(update_entry(OLD, "no draft", &canonical).is_err());
    }

    /// A kept fact stays with its subject when the entry gets a second one;
    /// the same key under two subjects is two facts.
    #[test]
    fn subjects_stay_with_their_facts() {
        let u = up(
            OLD,
            "subjects: [lease-4711, lease-4712]
facts: [{key: odometer, value: 5, unit: km, level: user, subject: lease-4712}]
",
        );
        assert_eq!(u.kept_facts, 4);
        assert_eq!(
            u.changes[1].line(),
            "new odometer [lease-4712]: 5 km (level: user)"
        );
        let e = entry(&u.text);
        let first = |e: &crate::Entry| {
            e.facts
                .iter()
                .filter(|f| f.subject.as_deref() == Some("lease-4711"))
                .count()
        };
        assert_eq!((first(&e), e.facts.len()), (4, 5));
        assert!(
            e.deadlines
                .iter()
                .all(|d| d.subject.as_deref() == Some("lease-4711"))
        );
        let two = "drop: [{key: odometer, why: sold}]\n";
        let e = update_entry(&u.text, &draft(two), &canonical).unwrap_err();
        assert!(e[0].contains("give its `subject`"), "{e:?}");
        let one = "drop: [{key: odometer, subject: lease-4712, why: sold}]\n";
        let v = up(&u.text, one);
        assert_eq!(v.kept_facts, 4);
        assert_eq!(first(&entry(&v.text)), 4);
    }

    #[test]
    fn a_new_deadline_on_the_day_of_a_kept_one_is_named() {
        let new = "deadlines: [{date: 2027-03-01, what: Yearly service}]\n";
        let u = up(OLD, new);
        assert_eq!((u.kept_deadlines, u.same_day.len()), (2, 1));
        assert!(u.same_day[0].contains("\"Service due\""));
        // Not when the old one goes, and not on another day.
        let drop = format!("{new}drop: [{{date: 2027-03-01, what: Service due, why: renamed}}]\n");
        assert!(up(OLD, &drop).same_day.is_empty());
        assert!(up(OLD, &new.replace("03-01", "03-02")).same_day.is_empty());
    }

    #[test]
    fn another_document_replaces_all_of_it_and_lists_what_went() {
        let u = up(
            OLD,
            "new_document: the folder has a new ledger
kind: note
title: Bike
summary: s
subjects: [bike-1]
facts: [{key: colour, value: red, level: user}]
",
        );
        assert_eq!((u.kept_facts, u.kept_deadlines), (0, 0));
        let dropped = |c: &&EntryChange| c.kind == ChangeKind::Dropped;
        assert_eq!(u.changes.iter().filter(dropped).count(), 6);
        assert!(u.lines().contains(&"replaced the body".to_string()));
        let e = entry(&u.text);
        assert_eq!((e.facts.len(), e.body.as_str()), (1, ""));
        assert!(!u.text.contains(NEW_DOCUMENT));
        // Without a title it is not an entry: the check says so.
        let bare = up(OLD, "new_document: x\n");
        assert!(!bare.text.contains("title"));
    }

    /// A fact ends a `skip`; without one the reason stays.
    #[test]
    fn a_skipped_file_that_gets_facts_is_no_longer_skipped() {
        let old =
            "---\npath: auto/L.md\nkind: note\ntitle: t\nsummary: s\nskip: a duplicate\n---\n";
        assert!(up(old, "").text.contains("skip: a duplicate"));
        let u = up(
            old,
            "facts: [{key: a, value: 1, level: user, subject: s}]\n",
        );
        assert_eq!(
            u.changes[0].line(),
            "replaced the skip: a duplicate -> nothing"
        );
        assert_eq!(entry(&u.text).skip, None);
    }

    /// The revision moves with what the entry says, not with its stamps, and
    /// is no part of what is written.
    #[test]
    fn the_revision_is_of_what_the_entry_says() {
        let r = entry_revision(OLD);
        assert!(r.len() == 19 && r.starts_with("e1-"), "{r}");
        assert_eq!(entry_revision(&OLD.replace("size: 3", "size: 4")), r);
        assert_eq!(entry_revision(&OLD.replace('\n', "\r\n")), r);
        assert_ne!(entry_revision(&OLD.replace("23400", "23500")), r);
        assert_ne!(entry_revision(&OLD.replace("by hand", "by me")), r);
        let given = format!("entry_revision: {r}\n");
        assert_eq!(revision_given(&draft(&given)), Some(r));
        assert_eq!(
            revision_given(&draft("entry_revision:\n")).as_deref(),
            Some("")
        );
        assert_eq!(revision_given(&draft("")), None);
        assert!(!up(OLD, &given).text.contains(ENTRY_REVISION));
    }

    /// The limits are the draft's: an entry grows past them and still loads.
    #[test]
    fn no_fact_goes_to_make_room() {
        let facts = |from: usize, n: usize| {
            let list: String = (from..from + n)
                .map(|i| format!("  - {{key: k{i}, value: {i}, level: user}}\n"))
                .collect();
            format!("facts:\n{list}")
        };
        let u = up(OLD, &facts(0, 60));
        let u = up(&u.text, &facts(60, 60));
        assert_eq!(u.kept_facts, 64);
        assert_eq!(entry(&u.text).facts.len(), 124);
        assert!(refused(&facts(0, 61)).contains("at most 60"));
    }
}
