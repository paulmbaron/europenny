//! What the person said is paid, cancelled or done closes the deadline it
//! names, wherever it is read. See "Deadline" in docs/SCHEMA.md.
//!
//! Derived on every read: no sheet and no index entry is rewritten, so what
//! no longer stands (a later statement) opens the deadline again.

use std::collections::BTreeSet;
use std::sync::Arc;

use chrono::NaiveDate;
use serde::Serialize;

use crate::due::{Matter, same_deadlines, words};
use crate::{FactBase, IndexBase, one_line, parse_iso_date};

/// Which deadline: the sheet id or indexed file that states it, its date
/// and its words. Written `<sheet or file> | <date> | <what>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeadlineRef {
    pub place: String,
    pub date: NaiveDate,
    pub what: String,
}

impl std::fmt::Display for DeadlineRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} | {} | {}",
            self.place,
            self.date,
            one_line(&self.what)
        )
    }
}

impl DeadlineRef {
    /// Read what [`DeadlineRef`] writes; `None` for anything else.
    pub fn parse(s: &str) -> Option<DeadlineRef> {
        let mut p = s.splitn(3, " | ");
        Some(DeadlineRef {
            place: p.next()?.trim().to_string(),
            date: parse_iso_date(p.next()?.trim())?,
            what: p.next()?.trim().to_string(),
        })
    }
}

/// A deadline that its paper states as open and that is settled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Closed {
    #[serde(flatten)]
    pub deadline: DeadlineRef,
    /// The person's words with date and chat, or the booking.
    pub by: String,
}

/// A deadline of a paper, with what decides which are one.
struct Stated {
    at: DeadlineRef,
    subject: Option<String>,
    action: Option<String>,
    per_document: bool,
    /// The paper itself states it as done.
    done: bool,
}

fn stated(fb: &FactBase, index: &IndexBase) -> Vec<Stated> {
    let kind = |t: Option<&str>| fb.vocabulary().per_document_type(t).is_some();
    let of = |place: &str, d: &crate::Deadline, subject: Option<&str>, per_document| Stated {
        at: DeadlineRef {
            place: place.to_string(),
            date: d.date,
            what: d.what.clone(),
        },
        subject: subject.map(str::to_string),
        action: d.action.clone(),
        per_document,
        done: d.done,
    };
    let sheets = fb.sheets().iter().flat_map(|s| {
        let per = kind(s.doc_type.as_deref());
        let own = s.deadlines.iter();
        own.map(move |d| of(&s.id, d, Some(&s.subject), per))
    });
    let entries = index.entries().iter().flat_map(|e| {
        let per = kind(Some(&e.kind));
        let own = e.deadlines.iter();
        own.map(move |d| of(&e.path, &d.deadline, d.subject.as_deref(), per))
    });
    sheets.chain(entries).collect()
}

/// Every deadline its paper states as open, whether settled or not.
pub fn open_deadlines(fb: &FactBase, index: &IndexBase) -> Vec<DeadlineRef> {
    let all = stated(fb, index).into_iter();
    all.filter(|o| !o.done).map(|o| o.at).collect()
}

/// Most deadlines a refusal lists.
const MAX_CANDIDATES: usize = 8;

/// The open deadlines `given` names: `<sheet or file>` for all of a paper,
/// `<sheet or file> | <date>`, and ` | <words of it>` where the paper has
/// several on that date. Refused, with the ones that come closest, when it
/// names none, or several on one date. A pure decision on the strings.
pub fn named_deadlines(open: &[DeadlineRef], given: &str) -> Result<Vec<DeadlineRef>, String> {
    let given = given.trim();
    let mut p = given.splitn(3, " | ").map(str::trim);
    let place = p.next().unwrap_or_default().replace('\\', "/");
    let (date, what) = (p.next(), p.next().map(words));
    let refuse = |why: &str, of: &[&DeadlineRef]| {
        let wanted = words(given);
        let mut near: Vec<&DeadlineRef> = of.to_vec();
        near.sort_by_key(|o| {
            std::cmp::Reverse(words(&o.to_string()).intersection(&wanted).count())
        });
        let more = near.len().saturating_sub(MAX_CANDIDATES);
        let mut s = format!("settles `{}`: {why}; open deadlines: ", one_line(given));
        let shown: Vec<String> = near
            .iter()
            .take(MAX_CANDIDATES)
            .map(|o| format!("`{o}`"))
            .collect();
        s.push_str(if shown.is_empty() { "none" } else { "" });
        s.push_str(&shown.join(", "));
        if more > 0 {
            s.push_str(&format!(", ... {more} more (deadlines lists them)"));
        }
        s
    };
    let paper: Vec<&DeadlineRef> = open.iter().filter(|o| o.place == place).collect();
    if paper.is_empty() {
        let all: Vec<&DeadlineRef> = open.iter().collect();
        return Err(refuse("no open deadline of such a sheet or file", &all));
    }
    let Some(date) = date else {
        return Ok(paper.into_iter().cloned().collect());
    };
    let Some(date) = parse_iso_date(date) else {
        return Err(refuse("the date is not YYYY-MM-DD", &paper));
    };
    let on: Vec<&DeadlineRef> = paper.iter().filter(|o| o.date == date).copied().collect();
    if on.is_empty() {
        return Err(refuse("no open deadline on that date there", &paper));
    }
    let what = what.unwrap_or_default();
    let mut hit: Vec<&DeadlineRef> = on
        .iter()
        .filter(|o| words(&o.what) == what)
        .copied()
        .collect();
    if hit.is_empty() {
        hit = on
            .iter()
            .filter(|o| what.is_subset(&words(&o.what)))
            .copied()
            .collect();
    }
    let matters: BTreeSet<_> = hit.iter().map(|o| words(&o.what)).collect();
    match matters.len() {
        1 => Ok(hit.into_iter().cloned().collect()),
        0 => Err(refuse("no open deadline with those words there", &on)),
        _ => Err(refuse("more than one deadline fits: add its words", &on)),
    }
}

/// Every open deadline that one of `said` settles, and the same deadline
/// where another paper states it ([`same_deadlines`]). One whose paper gives
/// it other words by now is found by paper and date, when it is the only one
/// there; one on a file that became a sheet since, by the file's hash.
fn closed(fb: &FactBase, index: &IndexBase, said: &[(DeadlineRef, String)]) -> Vec<Closed> {
    let all = stated(fb, index);
    let mut by: Vec<Option<&str>> = vec![None; all.len()];
    for (r, how) in said {
        let hash = index.get(&r.place).and_then(|e| e.sha256.as_deref());
        let filed = |id: &str| {
            fb.sheets()
                .iter()
                .any(|s| s.id == id && s.originals.iter().any(|o| Some(o.sha256.as_str()) == hash))
        };
        let on: Vec<usize> = (0..all.len())
            .filter(|i| {
                let at = &all[*i].at;
                at.date == r.date && (at.place == r.place || filed(&at.place))
            })
            .collect();
        for i in &on {
            if on.len() == 1 || words(&all[*i].at.what) == words(&r.what) {
                by[*i].get_or_insert(how);
            }
        }
    }
    let open = all.iter().zip(by).filter(|(o, _)| !o.done).collect();
    let groups = same_deadlines(open, |(o, _)| Matter {
        date: o.at.date,
        subject: o.subject.as_deref(),
        what: &o.at.what,
        action: o.action.as_deref(),
        place: &o.at.place,
        per_document: o.per_document,
    });
    let mut out = Vec::new();
    for g in groups {
        if let Some(by) = g.iter().find_map(|(_, by)| *by) {
            out.extend(g.iter().map(|(o, _)| Closed {
                deadline: o.at.clone(),
                by: by.to_string(),
            }));
        }
    }
    out
}

impl Closed {
    fn is(&self, place: &str, d: &crate::Deadline) -> bool {
        self.deadline.place == place && self.deadline.date == d.date && self.deadline.what == d.what
    }
}

impl FactBase {
    /// The base with every deadline that `said` settles read as done, on
    /// sheets here and in the index with [`IndexBase::with_closed`]. `said`
    /// is each deadline with the words or the booking that settle it.
    pub fn with_settled(mut self, index: Arc<IndexBase>, said: &[(DeadlineRef, String)]) -> Self {
        if said.is_empty() {
            return self;
        }
        let closed = closed(&self, &index.with_filed(&self), said);
        for s in &mut self.sheets {
            for d in s.deadlines.iter_mut() {
                d.done = d.done || closed.iter().any(|c| c.is(&s.id, d));
            }
        }
        self.closed = closed;
        self
    }

    /// The deadlines [`FactBase::with_settled`] closed, on sheets and entries.
    pub fn closed(&self) -> &[Closed] {
        &self.closed
    }
}

impl IndexBase {
    /// The index with the deadlines of `closed` read as done.
    pub fn with_closed(self: Arc<Self>, closed: &[Closed]) -> Arc<Self> {
        if !closed.iter().any(|c| self.get(&c.deadline.place).is_some()) {
            return self;
        }
        let mut base = Self::clone(&self);
        for e in &mut base.entries {
            for d in &mut e.deadlines {
                d.deadline.done |= closed.iter().any(|c| c.is(&e.path, &d.deadline));
            }
        }
        Arc::new(base)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(s: &str) -> DeadlineRef {
        DeadlineRef::parse(s).unwrap()
    }

    #[test]
    fn a_reference_is_written_and_read_back() {
        let x = r("a/b c.pdf | 2027-01-15 | Invoice due | second");
        assert_eq!(x.place, "a/b c.pdf");
        assert_eq!(x.what, "Invoice due | second");
        assert_eq!(r(&x.to_string()), x);
        for bad in ["a", "a | 2027-01-15", "a | soon | b"] {
            assert_eq!(DeadlineRef::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_reference_names_one_deadline_or_a_whole_paper() {
        let open: Vec<DeadlineRef> = [
            "bill-1 | 2027-01-15 | Invoice 11 due",
            "bill-2 | 2027-01-15 | Invoice 12 due",
            "bill-2 | 2027-01-15 | Last day to object",
            "bill-2 | 2027-02-01 | Reminder fee",
            "auto/ledger.md | 2027-01-15 | Lease rate",
        ]
        .map(r)
        .to_vec();
        let named = |g: &str| named_deadlines(&open, g).map(|v| v.len());
        assert_eq!(named("bill-1"), Ok(1));
        assert_eq!(named("bill-2"), Ok(3));
        assert_eq!(named("auto\\ledger.md | 2027-01-15"), Ok(1));
        assert_eq!(named("bill-2 | 2027-01-15 | object"), Ok(1));
        assert_eq!(named("bill-2 | 2027-01-15 | Invoice 12 due"), Ok(1));
        // Neither guessed nor widened: refused, with what is open.
        let no = |g: &str| named(g).unwrap_err();
        assert!(no("bill-2 | 2027-01-15").contains("more than one"));
        assert!(no("bill-2 | 2027-01-15").contains("`bill-2 | 2027-01-15 | Last day to object`"));
        assert!(!no("bill-2 | 2027-01-15").contains("bill-1"));
        assert!(no("bill-1 | 2027-01-16").contains("no open deadline on that date"));
        assert!(no("bill-1 | tomorrow").contains("YYYY-MM-DD"));
        assert!(no("bill-1 | 2027-01-15 | rent").contains("those words"));
        assert!(no("bill").contains("such a sheet"));
        assert!(no("").contains("such a sheet"));
        assert!(
            named_deadlines(&[], "x")
                .unwrap_err()
                .ends_with("open deadlines: none")
        );
        let many = vec![r("a | 2027-01-15 | b"); 12];
        assert!(
            named_deadlines(&many, "x")
                .unwrap_err()
                .contains("... 4 more")
        );
    }
}
