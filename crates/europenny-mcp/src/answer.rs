//! Four answers, never one (docs/COVERAGE.md): what an empty or
//! unclear result means, and the count of what stands behind an answer.
//!
//! | Answer | Means |
//! |---|---|
//! | not found | looked everywhere in scope, with full coverage, and it is not there |
//! | not covered | no data for that area or folder: outside the index roots, never indexed |
//! | not read | the source exists and its record says the relevant part was not read |
//! | unknown | stored as `unknown`: someone looked and could not tell |
//!
//! `search`, `deadlines`, the subject card and the overview use the same
//! [`Behind`] counts and the same order ([`empty_answer`]), so the four
//! answers mean the same on every surface.

use std::collections::BTreeSet;

use europenny_facts::{
    ContentGap, DeadlineGap, Entry, FactBase, IndexBase, KeyKind, Sheet, Status,
};
use europenny_intake::IndexTodo;
use serde::{Deserialize, Serialize};

use crate::text::{one_line, short};

/// The answer a result gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Answer {
    /// Something was found.
    Found,
    NotFound,
    NotCovered,
    NotRead,
    Unknown,
    /// The area asked for is no folder of the data folder: no coverage
    /// statement at all.
    NoSuchArea,
    /// No sheet and no index entry names the subject asked for.
    NoSuchSubject,
    /// The subject has no fact of the name asked for, but close ones.
    NoSuchKey,
}

impl Answer {
    /// The answer with what it means, for a text line.
    pub(crate) fn explained(self) -> &'static str {
        match self {
            Answer::Found => "found",
            Answer::NotFound => "not found (all in scope was looked at)",
            Answer::NotCovered => "not covered (no data: not indexed or not observable)",
            Answer::NotRead => "not read (some papers were not read in full yet)",
            Answer::Unknown => "unknown (stored as unknown: looked at, could not tell)",
            Answer::NoSuchArea => "no such area (not a folder of the data folder)",
            Answer::NoSuchSubject => "no such subject (no sheet and no index entry names it)",
            Answer::NoSuchKey => "no fact of that name; close ones on file",
        }
    }
}

/// The answer of an empty result, in this order (docs/COVERAGE.md,
/// "Precedence"): no data at all in scope is `not covered`; a value stored
/// as `unknown` is `unknown`; a source in scope read in part, as a pointer,
/// not for the asked part or with no reading record is `not read`; what
/// the tool cannot vouch for (`uncovered`: files not indexed, stale or
/// gone, not observable, an index or a coverage walk that could not be
/// read; [`crate::index::not_looked_at`]) is `not covered`; else `not
/// found`. `no such area`, `no such subject` and `no fact of that name`
/// come before all four: they are no statement about coverage.
pub(crate) fn empty_answer(
    no_data: bool,
    unknown: bool,
    behind: &Behind,
    uncovered: bool,
) -> Answer {
    if no_data {
        Answer::NotCovered
    } else if unknown {
        Answer::Unknown
    } else if behind.not_read() {
        Answer::NotRead
    } else if uncovered {
        Answer::NotCovered
    } else {
        Answer::NotFound
    }
}

/// What stands behind an answer: the sources in scope and, for those not
/// read in full (for content, or for deadlines), which and why.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Behind {
    /// Sheets in scope.
    pub sheets: usize,
    /// Index entries in scope (their file not gone).
    pub entries: usize,
    /// Sources read in part (or listing less than their file holds), each
    /// `<sheet id or path> (<what was read>)`.
    pub read_in_part: Vec<String>,
    /// File entries not read for content.
    pub pointers: Vec<String>,
    /// Files covered only by a folder entry: their deadlines are never
    /// taken as complete, and a pointer folder's content was not read.
    pub folder_files: usize,
    /// Folder entries whose covered files were not counted (a card).
    pub folders: Vec<String>,
    /// Sources read in full but not for dates and deadlines.
    pub not_checked: Vec<String>,
    /// Sources without a reading record (stored before `read` existed and
    /// without `pages_seen`): named, never counted as read.
    pub not_recorded: Vec<String>,
}

fn named(id: &str, parts: Option<&str>) -> String {
    match parts {
        Some(p) => format!("{id} ({})", short(&one_line(p), 40)),
        None => id.to_string(),
    }
}

impl Behind {
    /// True when a source in scope says part of it was not read, or has no
    /// reading record at all (written before reading was recorded): such a
    /// source is never taken as read.
    pub(crate) fn not_read(&self) -> bool {
        !self.read_in_part.is_empty()
            || !self.pointers.is_empty()
            || self.folder_files > 0
            || !self.folders.is_empty()
            || !self.not_checked.is_empty()
            || !self.not_recorded.is_empty()
    }

    /// Count a sheet, for content (`deadlines` false) or for deadlines.
    pub(crate) fn add_sheet(&mut self, s: &Sheet, deadlines: bool) {
        self.sheets += 1;
        let c = s.coverage();
        let name = named(&s.id, c.parts.as_deref());
        if deadlines {
            match c.deadline_gap(false) {
                None => {}
                Some(DeadlineGap::Partial) => self.read_in_part.push(name),
                Some(DeadlineGap::Pointer) => self.pointers.push(s.id.clone()),
                Some(DeadlineGap::NotChecked) => self.not_checked.push(s.id.clone()),
                Some(_) => self.not_recorded.push(s.id.clone()),
            }
        } else {
            match c.content_gap() {
                None => {}
                Some(ContentGap::Partial) => self.read_in_part.push(name),
                Some(ContentGap::Pointer) => self.pointers.push(s.id.clone()),
                Some(_) => self.not_recorded.push(s.id.clone()),
            }
        }
    }

    /// Count an entry. A folder entry is counted among `folders` unless
    /// `folder_files_counted` (its covered files are then counted apart, in
    /// `folder_files`, from the coverage walk).
    pub(crate) fn add_entry(&mut self, e: &Entry, deadlines: bool, folder_files_counted: bool) {
        self.entries += 1;
        if e.filed_as.is_some() {
            // The sheet that holds the file says how much was read.
            return;
        }
        let c = e.coverage();
        let name = named(&e.path, c.parts.as_deref());
        if e.is_folder() {
            let gap = if deadlines {
                true
            } else {
                c.content_gap().is_some()
            };
            if gap && !folder_files_counted {
                self.folders.push(e.path.clone());
            }
            return;
        }
        if e.skip.is_some() {
            // Declared not worth reading again: nothing in it to find.
            return;
        }
        if deadlines {
            match c.deadline_gap(false) {
                None => {}
                Some(DeadlineGap::Partial) => self.read_in_part.push(name),
                Some(DeadlineGap::Pointer) => self.pointers.push(e.path.clone()),
                Some(DeadlineGap::NotChecked) => self.not_checked.push(e.path.clone()),
                Some(_) => self.not_recorded.push(e.path.clone()),
            }
        } else {
            match c.content_gap() {
                None => {}
                Some(ContentGap::Partial) => self.read_in_part.push(name),
                Some(ContentGap::Pointer) => self.pointers.push(e.path.clone()),
                Some(_) => self.not_recorded.push(e.path.clone()),
            }
        }
    }

    /// The count line, or `None` when every source was read in full:
    /// `2 sources read in part, 14 files indexed as pointers only: their
    /// deadlines are not known`. With `names`, the first sources are named.
    pub(crate) fn line(&self, deadlines: bool, names: bool) -> Option<String> {
        let list = |v: &[String]| -> String {
            if !names || v.is_empty() {
                return String::new();
            }
            let shown: Vec<&str> = v.iter().take(3).map(String::as_str).collect();
            let more = if v.len() > 3 {
                format!(", {} more", v.len() - 3)
            } else {
                String::new()
            };
            format!(" ({}{more})", shown.join(", "))
        };
        let plural =
            |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        let mut parts = Vec::new();
        if !self.read_in_part.is_empty() {
            parts.push(format!(
                "{} read in part{}",
                plural(self.read_in_part.len(), "source", "sources"),
                list(&self.read_in_part)
            ));
        }
        let pointer_files = self.pointers.len() + self.folder_files;
        if pointer_files > 0 {
            let mut v = self.pointers.clone();
            if self.folder_files > 0 && names {
                v.push(format!("{} below folder entries", self.folder_files));
            }
            parts.push(format!(
                "{} indexed as pointers only{}",
                plural(pointer_files, "file", "files"),
                list(&v)
            ));
        }
        if !self.folders.is_empty() {
            parts.push(format!(
                "{} indexed as a whole{}",
                plural(self.folders.len(), "folder", "folders"),
                list(&self.folders)
            ));
        }
        if !self.not_checked.is_empty() {
            parts.push(format!(
                "{} not read for deadlines{}",
                plural(self.not_checked.len(), "source", "sources"),
                list(&self.not_checked)
            ));
        }
        if !self.not_recorded.is_empty() {
            // The reason is spelled out where the sources are named; the
            // overview's short line only counts them.
            let why = if names {
                " (written before reading was recorded)"
            } else {
                ""
            };
            parts.push(format!(
                "{} with no reading record{why}{}",
                plural(self.not_recorded.len(), "source", "sources"),
                list(&self.not_recorded)
            ));
        }
        let mut line = parts.join(", ");
        if !line.is_empty() {
            line.push_str(if deadlines {
                ": their deadlines are not known"
            } else {
                ": what they hold beyond their records is not known"
            });
        }
        (!line.is_empty()).then_some(line)
    }
}

/// Which sources a count covers.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Scope<'a> {
    /// Only this area (top-level folder).
    pub area: Option<&'a str>,
    /// Only sources that name this subject.
    pub subject: Option<&'a str>,
}

impl Scope<'_> {
    fn sheet(&self, s: &Sheet) -> bool {
        self.area.is_none_or(|a| s.area() == a) && self.subject.is_none_or(|x| s.subject == x)
    }

    fn entry(&self, e: &Entry) -> bool {
        self.area.is_none_or(|a| e.root() == a) && self.subject.is_none_or(|x| e.names_subject(x))
    }
}

/// The paths of entries whose file is gone, from the coverage walk.
fn gone(todo: Option<&IndexTodo>) -> BTreeSet<&str> {
    todo.map(|t| t.orphans.iter().map(|o| o.path.as_str()).collect())
        .unwrap_or_default()
}

/// Count what stands behind an answer in `scope`: sheets, entries (not
/// gone) and, with the coverage walk (`todo`) and no subject, the files
/// below folder entries of the scope's roots.
pub(crate) fn behind(
    fb: Option<&FactBase>,
    index: &IndexBase,
    todo: Option<&IndexTodo>,
    scope: Scope<'_>,
    deadlines: bool,
) -> Behind {
    let mut b = Behind::default();
    for s in fb.map(FactBase::sheets).unwrap_or_default() {
        if scope.sheet(s) && !(deadlines && s.status == Some(Status::Superseded)) {
            b.add_sheet(s, deadlines);
        }
    }
    let gone = gone(todo);
    let files_counted = todo.is_some() && scope.subject.is_none();
    for e in index.entries() {
        if scope.entry(e) && !gone.contains(e.path.as_str()) {
            b.add_entry(e, deadlines, files_counted);
        }
    }
    if let (true, Some(t)) = (files_counted, todo) {
        b.folder_files = t
            .per_root
            .iter()
            .filter(|r| scope.area.is_none_or(|a| r.root == a))
            .map(|r| r.counts.covered)
            .sum();
        if !deadlines {
            // For content only pointer folders count: their files were not
            // read. A folder entry that says it read everything does not.
            let pointer_folders = index
                .entries()
                .iter()
                .filter(|e| e.is_folder() && scope.entry(e) && e.coverage().content_gap().is_some())
                .count();
            if pointer_folders == 0 {
                b.folder_files = 0;
            }
        }
    }
    b
}

/// Dates stored as `unknown` in scope: a fact of a date key (by the
/// vocabulary, or a key that names a date) whose value is `unknown`, on a
/// sheet that is not superseded or in an entry, as `subject.key (source)`.
pub(crate) fn unknown_dates(
    fb: Option<&FactBase>,
    index: &IndexBase,
    scope: Scope<'_>,
) -> Vec<String> {
    let mut out = Vec::new();
    let Some(fb) = fb else {
        return out;
    };
    let vocab = fb.vocabulary();
    let is_date = |subject: &str, key: &str| {
        let canonical = fb.canonical_key(subject, key);
        match vocab.key(&canonical) {
            Some(k) => k.kind == KeyKind::Date,
            None => {
                let k = key.to_lowercase();
                k.contains("date") || k.contains("deadline") || k.contains("frist")
            }
        }
    };
    for s in fb.sheets() {
        if !scope.sheet(s) || s.status == Some(Status::Superseded) {
            continue;
        }
        for f in &s.facts {
            if f.value.is_unknown() && is_date(&s.subject, &f.key) {
                out.push(format!("{}.{} ({})", s.subject, f.key, s.id));
            }
        }
    }
    for e in index.entries() {
        if !scope.entry(e) {
            continue;
        }
        for f in &e.facts {
            let subject = f.subject.as_deref().unwrap_or_default();
            if scope.subject.is_some_and(|x| x != subject) {
                continue;
            }
            if f.fact.value.is_unknown() && is_date(subject, &f.fact.key) {
                out.push(format!("{subject}.{} ({})", f.fact.key, e.path));
            }
        }
    }
    out
}

/// The scope line that ends a list or a search: `scope: <label>3 sheets,
/// 2 index entries<extra>`, then what was not looked at (`<tag>: ...`),
/// the sources not read in full and the dates stored as unknown.
pub(crate) struct ScopeLine<'a> {
    pub label: &'a str,
    pub extra: &'a str,
    pub behind: &'a Behind,
    /// True for deadlines, false for content.
    pub deadlines: bool,
    pub tag: &'a str,
    pub missing: &'a [String],
    pub unknown: &'a [String],
}

impl ScopeLine<'_> {
    pub(crate) fn render(&self) -> String {
        self.render_with(true)
    }

    /// One short sentence: what was searched and the first gaps of `gaps`; the
    /// rest is counted and stands whole in the JSON answer.
    pub(crate) fn render_short(&self, gaps: &[String]) -> String {
        let empty = Behind::default();
        let head = ScopeLine {
            missing: &[],
            behind: &Behind {
                sheets: self.behind.sheets,
                entries: self.behind.entries,
                ..empty
            },
            ..*self
        }
        .render_with(false);
        let mut all = gaps.to_vec();
        let read = [
            (&self.behind.read_in_part, "read in part"),
            (&self.behind.pointers, "indexed as pointers only"),
            (&self.behind.not_recorded, "with no reading record"),
        ];
        for (list, what) in read.iter().filter(|(l, _)| !l.is_empty()) {
            all.push(format!("{} sources {what}", list.len()));
        }
        if self.behind.folder_files > 0 {
            all.push(format!(
                "{} files known only through their folder",
                self.behind.folder_files
            ));
        }
        let shown: Vec<String> = all.iter().take(2).map(|g| short(g, 90)).collect();
        match all.len() {
            0 => head,
            n if n > shown.len() => format!(
                "{head}; not complete: {}, {} more (format json)",
                shown.join(", "),
                n - shown.len()
            ),
            _ => format!("{head}; not complete: {}", shown.join(", ")),
        }
    }

    /// The same line with counts only, no source names: for a page with a
    /// length budget (the digest, a card).
    pub(crate) fn render_counts(&self) -> String {
        self.render_with(false)
    }

    fn render_with(&self, names: bool) -> String {
        let b = self.behind;
        let plural =
            |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        let mut s = format!(
            "scope: {}{}, {}{}",
            self.label,
            plural(b.sheets, "sheet", "sheets"),
            plural(b.entries, "index entry", "index entries"),
            self.extra
        );
        if !self.missing.is_empty() {
            s.push_str(&format!("; {}: {}", self.tag, self.missing.join("; ")));
        }
        if let Some(l) = b.line(self.deadlines, names) {
            s.push_str("; ");
            s.push_str(&l);
        }
        if !self.unknown.is_empty() {
            let which = if names {
                format!(" ({})", short(&self.unknown.join(", "), 120))
            } else {
                String::new()
            };
            s.push_str(&format!(
                "; {} stored as unknown{which}",
                plural(self.unknown.len(), "date", "dates")
            ));
        }
        one_line(&s)
    }
}

/// Due deadlines of one area: overdue, and due within the window.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AreaDue {
    pub area: String,
    pub overdue: usize,
    pub due: usize,
}

/// Count `(area, overdue)` items per area, most overdue first, then most
/// due, then by name.
pub(crate) fn by_area<'a>(items: impl Iterator<Item = (&'a str, bool)>) -> Vec<AreaDue> {
    let mut map: std::collections::BTreeMap<&str, AreaDue> = std::collections::BTreeMap::new();
    for (area, overdue) in items {
        let a = map.entry(area).or_insert_with(|| AreaDue {
            area: area.to_string(),
            ..AreaDue::default()
        });
        if overdue {
            a.overdue += 1;
        } else {
            a.due += 1;
        }
    }
    let mut out: Vec<AreaDue> = map.into_values().collect();
    out.sort_by(|a, b| {
        b.overdue
            .cmp(&a.overdue)
            .then(b.due.cmp(&a.due))
            .then(a.area.cmp(&b.area))
    });
    out
}

/// Longest area name in a count line.
const AREA_CHARS: usize = 24;

/// `auto 1 overdue, 2 due; wohnen 1 due; ... 3 more areas`, at most `max`
/// characters: areas are named (cut to [`AREA_CHARS`]) while they fit, the
/// rest counted; an area is never cut off in the middle.
pub(crate) fn area_counts_line(areas: &[AreaDue], max: usize) -> String {
    let part = |a: &AreaDue| {
        let mut counts = Vec::new();
        if a.overdue > 0 {
            counts.push(format!("{} overdue", a.overdue));
        }
        if a.due > 0 || a.overdue == 0 {
            counts.push(format!("{} due", a.due));
        }
        format!(
            "{} {}",
            short(&one_line(&a.area), AREA_CHARS),
            counts.join(", ")
        )
    };
    let more = |n: usize| format!("... {n} more areas");
    let mut line = String::new();
    for (i, a) in areas.iter().enumerate() {
        let p = part(a);
        let rest = areas.len() - i - 1;
        let sep = if line.is_empty() { "" } else { "; " };
        let tail = if rest > 0 {
            format!("; {}", more(rest)).chars().count()
        } else {
            0
        };
        if line.chars().count() + sep.len() + p.chars().count() + tail > max {
            line.push_str(sep);
            line.push_str(&more(areas.len() - i));
            return line;
        }
        line.push_str(sep);
        line.push_str(&p);
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_order_of_the_four_answers() {
        let none = Behind::default();
        let mut part = Behind::default();
        part.read_in_part.push("x (page 1 of 5)".into());
        assert_eq!(empty_answer(true, true, &part, true), Answer::NotCovered);
        assert_eq!(empty_answer(false, true, &part, true), Answer::Unknown);
        assert_eq!(empty_answer(false, false, &part, true), Answer::NotRead);
        assert_eq!(empty_answer(false, false, &none, true), Answer::NotCovered);
        assert_eq!(empty_answer(false, false, &none, false), Answer::NotFound);
        // A source with no reading record is not read, before not covered.
        let old = Behind {
            not_recorded: vec!["x".into()],
            ..Behind::default()
        };
        assert_eq!(empty_answer(false, false, &old, true), Answer::NotRead);
        let all = [
            Answer::Found,
            Answer::NotFound,
            Answer::NotCovered,
            Answer::NotRead,
            Answer::Unknown,
            Answer::NoSuchArea,
            Answer::NoSuchSubject,
        ];
        let texts: BTreeSet<&str> = all.iter().map(|a| a.explained()).collect();
        assert_eq!(texts.len(), all.len());
        for a in all {
            let name = serde_json::to_value(a).unwrap();
            let name = name.as_str().unwrap().replace('_', " ");
            assert!(a.explained().starts_with(&name), "{name}");
        }
        assert_eq!(serde_json::to_value(Answer::NotFound).unwrap(), "not_found");
    }

    #[test]
    fn areas_are_counted_and_capped() {
        let items = [
            ("auto", true),
            ("wohnen", false),
            ("auto", false),
            ("zz", false),
        ];
        let areas = by_area(items.into_iter());
        assert_eq!(areas[0].area, "auto");
        assert_eq!((areas[0].overdue, areas[0].due), (1, 1));
        assert_eq!(
            area_counts_line(&areas, 150),
            "auto 1 overdue, 1 due; wohnen 1 due; zz 1 due"
        );
        let many: Vec<AreaDue> = (0..12)
            .map(|i| AreaDue {
                area: format!("{i}{}", "a".repeat(40)),
                overdue: 0,
                due: 0,
            })
            .collect();
        let line = area_counts_line(&many, 120);
        assert!(
            line.starts_with("0a") && line.ends_with(" more areas"),
            "{line}"
        );
        assert!(line.contains("; 1a") && line.contains(" 0 due; "), "{line}");
        assert!(line.chars().count() <= 120, "{line}");
        assert_eq!(area_counts_line(&many, 10), "... 12 more areas");
    }

    #[test]
    fn the_count_line_names_what_was_not_read() {
        let mut b = Behind {
            read_in_part: vec!["a".into(), "b".into()],
            pointers: vec!["p.pdf".into()],
            folder_files: 13,
            ..Behind::default()
        };
        assert_eq!(
            b.line(true, false).unwrap(),
            "2 sources read in part, 14 files indexed as pointers only: their deadlines are not known"
        );
        b.not_recorded.push("old".into());
        let named = b.line(false, true).unwrap();
        assert!(named.contains("2 sources read in part (a, b)"), "{named}");
        assert!(
            named.contains("(p.pdf, 13 below folder entries)"),
            "{named}"
        );
        assert!(
            named.contains(
                ", 1 source with no reading record (written before reading was recorded) (old): what they hold"
            ),
            "{named}"
        );
        assert_eq!(Behind::default().line(true, true), None);
        let only_old = Behind {
            not_recorded: vec!["x".into()],
            ..Behind::default()
        };
        assert!(only_old.not_read());
        // The scope line names the sources; the counts-only form does not.
        let line = ScopeLine {
            label: "all areas: ",
            extra: "",
            behind: &only_old,
            deadlines: true,
            tag: "not looked at",
            missing: &[],
            unknown: &["s.notice_date (x)".to_string()],
        };
        assert!(
            line.render()
                .contains("record (written before reading was recorded) (x)")
        );
        assert!(
            line.render()
                .ends_with("1 date stored as unknown (s.notice_date (x))")
        );
        assert_eq!(
            line.render_counts(),
            "scope: all areas: 0 sheets, 0 index entries; 1 source with no reading record: their deadlines are not known; 1 date stored as unknown"
        );
        assert_eq!(
            only_old.line(true, false).unwrap(),
            "1 source with no reading record: their deadlines are not known"
        );
    }
}
