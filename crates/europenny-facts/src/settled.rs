//! What the person said is paid, cancelled or done closes the deadline it
//! names, wherever it is read. See "Deadline" in docs/SCHEMA.md.
//!
//! Derived on every read: no sheet and no index entry is rewritten, so what
//! no longer stands (a later statement) opens the deadline again.

use std::collections::BTreeSet;
use std::sync::Arc;

use chrono::NaiveDate;
use serde::Serialize;

use crate::due::{Matter, same, words};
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
    /// The person's words with date and chat.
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

impl Stated {
    fn matter(&self) -> Matter<'_> {
        Matter {
            date: self.at.date,
            subject: self.subject.as_deref(),
            what: &self.at.what,
            action: self.action.as_deref(),
            place: &self.at.place,
            per_document: self.per_document,
        }
    }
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

/// The open deadline `given` names: `<sheet or file>` where the paper has
/// only one, else with ` | <date>`, and with ` | <words of it>` where it has
/// several on that date. Refused, with the ones that come closest, when it
/// names none or several. A pure decision on the strings.
pub fn named_deadline(open: &[DeadlineRef], given: &str) -> Result<DeadlineRef, String> {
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
    let mut on = paper.clone();
    if let Some(date) = date {
        let Some(date) = parse_iso_date(date) else {
            return Err(refuse("the date is not YYYY-MM-DD", &paper));
        };
        on.retain(|o| o.date == date);
    }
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
    let matters: BTreeSet<_> = hit.iter().map(|o| (o.date, words(&o.what))).collect();
    match (hit.first(), matters.len()) {
        (Some(o), 1) => Ok((*o).clone()),
        (None, _) => Err(refuse("no open deadline with those words there", &on)),
        _ => Err(refuse(
            "more than one deadline fits: add its date and words",
            &on,
        )),
    }
}

/// Every open deadline that one of `said` settles, by paper, date and words,
/// and the same deadline where another paper states it ([`same`]). A line
/// that fits several papers which are not one matter (two invoices due on
/// one day) stays open unless it is named itself. A file that became a sheet
/// since is found by its hash.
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
        for (o, by) in all.iter().zip(&mut by) {
            if o.at.date == r.date
                && words(&o.at.what) == words(&r.what)
                && (o.at.place == r.place || filed(&o.at.place))
            {
                by.get_or_insert(how);
            }
        }
    }
    // One matter: every paper that fits either of the two fits all others.
    let twins = |n: usize, t: usize| {
        let fits = |i: usize| same(&all[n].matter(), &all[i].matter()) || i == n;
        let either = |i: &usize| fits(*i) || *i == t || same(&all[t].matter(), &all[*i].matter());
        let papers: Vec<usize> = (0..all.len()).filter(either).collect();
        let one = |a: usize, b: usize| a == b || same(&all[a].matter(), &all[b].matter());
        papers.iter().all(|a| papers.iter().all(|b| one(*a, *b)))
    };
    let named: Vec<(usize, &str)> = (0..all.len()).filter_map(|i| Some((i, by[i]?))).collect();
    let how = |i: usize| {
        by[i].or_else(|| {
            let mut of = named
                .iter()
                .filter(|(n, _)| all[*n].at.date == all[i].at.date);
            of.find(|(n, _)| twins(*n, i)).map(|(_, how)| *how)
        })
    };
    (0..all.len())
        .filter(|i| !all[*i].done)
        .filter_map(|i| {
            Some(Closed {
                deadline: all[i].at.clone(),
                by: how(i)?.to_string(),
            })
        })
        .collect()
}

impl Closed {
    fn is(&self, place: &str, d: &crate::Deadline) -> bool {
        self.deadline.place == place && self.deadline.date == d.date && self.deadline.what == d.what
    }
}

impl FactBase {
    /// The base with every deadline that `said` settles read as done, on
    /// sheets here and in the index with [`IndexBase::with_closed`]. `said`
    /// is each deadline with the words that settle it.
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
    fn a_reference_names_one_deadline() {
        let open: Vec<DeadlineRef> = [
            "bill-1 | 2027-01-15 | Invoice 11 due",
            "bill-2 | 2027-01-15 | Invoice 12 due",
            "bill-2 | 2027-01-15 | Last day to object",
            "bill-2 | 2027-02-01 | Reminder fee",
            "auto/ledger.md | 2027-01-15 | Lease rate",
        ]
        .map(r)
        .to_vec();
        let named = |g: &str| named_deadline(&open, g).map(|d| d.what);
        assert_eq!(named("bill-1").unwrap(), "Invoice 11 due");
        assert_eq!(named("auto\\ledger.md | 2027-01-15").unwrap(), "Lease rate");
        assert_eq!(named("bill-2 | 2027-02-01").unwrap(), "Reminder fee");
        let object = "Last day to object";
        assert_eq!(named("bill-2 | 2027-01-15 | object").unwrap(), object);
        let whole = "bill-2 | 2027-01-15 | Invoice 12 due";
        assert_eq!(named(whole).unwrap(), "Invoice 12 due");
        // Neither guessed nor widened: refused, with what is open.
        let no = |g: &str| named(g).unwrap_err();
        assert!(no("bill-2").contains("more than one") && no("bill-2").contains("Reminder fee"));
        assert!(no("bill-2 | 2027-01-15").contains("more than one"));
        assert!(no("bill-2 | 2027-01-15").contains("`bill-2 | 2027-01-15 | Last day to object`"));
        assert!(!no("bill-2 | 2027-01-15").contains("bill-1"));
        assert!(no("bill-1 | 2027-01-16").contains("no open deadline on that date"));
        assert!(no("bill-1 | tomorrow").contains("YYYY-MM-DD"));
        assert!(no("bill-1 | 2027-01-15 | rent").contains("those words"));
        assert!(no("bill").contains("such a sheet"));
        assert!(no("").contains("such a sheet"));
        assert!(
            named_deadline(&[], "x")
                .unwrap_err()
                .ends_with("open deadlines: none")
        );
        let many = vec![r("a | 2027-01-15 | b"); 12];
        assert!(
            named_deadline(&many, "x")
                .unwrap_err()
                .contains("... 4 more")
        );
    }
}
