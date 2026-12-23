//! What the person said is paid, cancelled or done closes the deadline it
//! names, wherever it is read. See "Deadline" in docs/SCHEMA.md.
//!
//! Derived on every read: no sheet and no index entry is rewritten, so what
//! no longer stands (a later statement) opens the deadline again. A deadline
//! closed wrongly is missed, one left open costs a glance: whatever fits more
//! than one deadline closes none.

use std::sync::Arc;

use chrono::NaiveDate;
use serde::Serialize;

use crate::due::{Matter, same, words};
use crate::{FactBase, IndexBase, Sheet, one_line, parse_iso_date, sha256_hex};

/// Written for a subject or an action the paper does not give.
const NONE: &str = "none";

/// Which deadline: the sheet id or indexed file that states it, its date,
/// words, subject and action, and for a paper that stands for itself which
/// document it was. Kept as `<sheet or file> | <date> | <what> | subject:
/// <subject> | action: <action> | document: <mark>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeadlineRef {
    pub place: String,
    pub date: NaiveDate,
    pub what: String,
    /// `none` when the paper names none; `None` when the reference does not
    /// say (written before it was part of it).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// As `subject`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// The first digits of the hash of the document that stated it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document: Option<String>,
}

/// One part of a reference, on one line and without its separator.
fn part(text: &str) -> String {
    one_line(text).replace('|', "/").trim().to_string()
}

fn part_or_none(text: Option<&str>) -> String {
    let s = text.map(part).unwrap_or_default();
    if s.is_empty() { NONE.to_string() } else { s }
}

/// The form a person reads and gives back, without the document's mark.
impl std::fmt::Display for DeadlineRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} | {} | {}", self.place, self.date, part(&self.what))?;
        for (label, value) in [("subject", &self.subject), ("action", &self.action)] {
            if let Some(v) = value {
                write!(f, " | {label}: {v}")?;
            }
        }
        Ok(())
    }
}

/// Take the labelled parts off the end of `rest`, each label once, down to
/// `keep` parts: subject, action, document.
fn labelled(rest: &mut Vec<&str>, keep: usize) -> [Option<String>; 3] {
    let mut out = [None, None, None];
    while rest.len() > keep {
        let Some(last) = rest.last().map(|p| p.trim()) else {
            break;
        };
        let labels = ["subject: ", "action: ", "document: "];
        let found = labels.iter().zip(&mut out).find_map(|(label, slot)| {
            let value = last.strip_prefix(label).filter(|_| slot.is_none())?;
            Some((slot, value))
        });
        let Some((slot, value)) = found else {
            break;
        };
        *slot = Some(value.trim().to_string());
        rest.pop();
    }
    out
}

impl DeadlineRef {
    /// The reference to `d` as `place` states it under `subject`.
    pub fn of(place: &str, d: &crate::Deadline, subject: Option<&str>) -> DeadlineRef {
        DeadlineRef {
            place: place.to_string(),
            date: d.date,
            what: part(&d.what),
            subject: Some(part_or_none(subject)),
            action: Some(part_or_none(d.action.as_deref())),
            document: None,
        }
    }

    /// The whole reference as a record keeps it.
    pub fn stored(&self) -> String {
        match &self.document {
            Some(d) => format!("{self} | document: {d}"),
            None => self.to_string(),
        }
    }

    /// Read what [`DeadlineRef::stored`] and [`DeadlineRef`] write, also
    /// without the labelled parts; `None` for anything else.
    pub fn parse(s: &str) -> Option<DeadlineRef> {
        let mut p = s.splitn(3, " | ");
        let place = p.next()?.trim().to_string();
        let date = parse_iso_date(p.next()?.trim())?;
        let mut rest: Vec<&str> = p.next()?.split(" | ").collect();
        let [subject, action, document] = labelled(&mut rest, 1);
        Some(DeadlineRef {
            place,
            date,
            what: rest.join(" | ").trim().to_string(),
            subject,
            action,
            document,
        })
    }

    /// Whether both name one deadline of one paper; what one of them does
    /// not say does not count.
    pub fn is_one_with(&self, other: &DeadlineRef) -> bool {
        let one = |a: &Option<String>, b: &Option<String>| match (a, b) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        };
        self.place == other.place
            && self.says(other)
            && other.says(self)
            && one(&self.document, &other.document)
    }

    /// Whether this deadline has the date and words of `r`, and the subject
    /// and action where `r` gives them.
    fn says(&self, r: &DeadlineRef) -> bool {
        self.date == r.date
            && words(&self.what) == words(&r.what)
            && (r.subject.is_none() || self.subject.is_none() || self.subject == r.subject)
            && match (&self.action, &r.action) {
                (Some(a), Some(b)) => words(a) == words(b),
                _ => true,
            }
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
    /// Stands on a sheet, not in an index entry.
    sheet: bool,
    per_document: bool,
    /// The paper stands for itself, so another one in its place is another
    /// matter: a reference must name the document.
    bound: bool,
    /// What the document may be named by ([`mark`]).
    documents: Vec<String>,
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

    fn fits(&self, r: &DeadlineRef) -> bool {
        let document = match &r.document {
            Some(d) => self.documents.contains(d),
            // A reference from before the document was part of it.
            None => !self.bound || r.subject.is_none() || r.action.is_none(),
        };
        self.at.place == r.place && document && self.at.says(r)
    }
}

/// How a reference names a document: enough of its hash to tell two apart.
fn mark(sha256: &str) -> String {
    sha256.get(..16).unwrap_or(sha256).to_string()
}

/// What the document of a sheet may be named by: the files it was read
/// from, and for a paper that stands for itself also its date, references
/// and total, which is all there is of one that came without a file.
fn documents_of(fb: &FactBase, s: &Sheet) -> Vec<String> {
    let mut out: Vec<String> = s.originals.iter().map(|o| mark(&o.sha256)).collect();
    if per_document(fb, s.doc_type.as_deref()) {
        let total = |f: &&crate::Fact| fb.canonical_key(&s.subject, &f.key) == "invoice_total";
        let mut own: Vec<String> = s.doc_date.iter().map(|d| format!("date {d}")).collect();
        own.extend(s.refs.iter().map(|(k, v)| format!("ref {k} {v}")));
        let totals = s.facts.iter().filter(total);
        own.extend(totals.map(|f| match &f.value {
            crate::Value::Number(n) => format!("total {}", n.normalize()),
            other => format!("total {other}"),
        }));
        if !own.is_empty() {
            out.push(mark(&sha256_hex(own.join("\n").as_bytes())));
        }
    }
    out
}

fn per_document(fb: &FactBase, kind: Option<&str>) -> bool {
    fb.vocabulary().per_document_type(kind).is_some()
}

fn stated(fb: &FactBase, index: &IndexBase) -> Vec<Stated> {
    let mut out = Vec::new();
    for s in fb.sheets() {
        let per_document = per_document(fb, s.doc_type.as_deref());
        let documents = documents_of(fb, s);
        out.extend(s.deadlines.iter().map(|d| Stated {
            at: DeadlineRef {
                document: documents.first().cloned(),
                ..DeadlineRef::of(&s.id, d, Some(&s.subject))
            },
            subject: Some(s.subject.clone()),
            action: d.action.clone(),
            sheet: true,
            per_document,
            bound: per_document,
            documents: documents.clone(),
            done: d.done,
        }));
    }
    for e in index.entries() {
        let per_document = per_document(fb, Some(&e.kind));
        // A folder's hash changes with every file in it.
        let bound = per_document && !e.is_folder();
        let documents: Vec<String> = e.sha256.iter().map(|h| mark(h)).collect();
        out.extend(e.deadlines.iter().map(|d| Stated {
            at: DeadlineRef {
                document: documents.first().filter(|_| bound).cloned(),
                ..DeadlineRef::of(&e.path, &d.deadline, d.subject.as_deref())
            },
            subject: d.subject.clone(),
            action: d.deadline.action.clone(),
            sheet: false,
            per_document,
            bound,
            documents: documents.clone(),
            done: d.deadline.done,
        }));
    }
    out
}

/// The one deadline of its paper that `r` names, among all it states, done
/// or not: by date, words, subject and action, and of several that fit the
/// one written exactly so. `None` when none or several fit.
fn pick(all: &[Stated], r: &DeadlineRef) -> Option<usize> {
    let one = |of: &[usize]| (of.len() == 1).then(|| of[0]);
    let fit: Vec<usize> = (0..all.len()).filter(|i| all[*i].fits(r)).collect();
    let written = |i: &usize| {
        let at = &all[*i].at;
        at.what == part(&r.what) && (r.action.is_none() || at.action == r.action)
    };
    one(&fit).or_else(|| one(&fit.iter().copied().filter(written).collect::<Vec<_>>()))
}

/// A deadline its paper states as open.
#[derive(Debug, Clone)]
pub struct OpenDeadline {
    pub at: DeadlineRef,
    /// Why no reference can name it alone, and what to do about it.
    pub unnamed: Option<&'static str>,
}

const ALIKE: &str = "the paper states it twice with the same date, words, subject and action, so nothing tells which one is meant: give each its own words or action in the paper and in its entry or sheet, then name the one";
const NO_HASH: &str = "nothing tells this document from another one filed in its place (the index entry has no hash of the file, or the sheet no original, date, reference or total): write the entry or sheet again, then name it";

/// Every deadline its paper states as open, whether settled or not.
pub fn open_deadlines(fb: &FactBase, index: &IndexBase) -> Vec<OpenDeadline> {
    let all = stated(fb, index);
    let open = (0..all.len()).filter(|i| !all[*i].done);
    open.map(|i| {
        let o = &all[i];
        let kept = DeadlineRef::parse(&o.at.stored());
        let found = kept.and_then(|r| pick(&all, &r)) == Some(i);
        let why = if o.bound && o.at.document.is_none() {
            NO_HASH
        } else {
            ALIKE
        };
        OpenDeadline {
            at: o.at.clone(),
            unnamed: (!found).then_some(why),
        }
    })
    .collect()
}

/// Most deadlines a refusal lists.
const MAX_CANDIDATES: usize = 8;

/// The open deadline `given` names: `<sheet or file>` where the paper has
/// only one, else with ` | <date>`, and with ` | <words of it>`, ` | subject:
/// <subject>` and ` | action: <action>` where it has several on that date.
/// Refused, with the ones that come closest, when it names none or several.
/// A pure decision on the strings.
pub fn named_deadline(open: &[OpenDeadline], given: &str) -> Result<DeadlineRef, String> {
    let given = given.trim();
    let mut p = given.split(" | ").map(str::trim);
    let place = p.next().unwrap_or_default().replace('\\', "/");
    let date = p.next();
    let mut rest: Vec<&str> = p.collect();
    let [subject, action, document] = labelled(&mut rest, 0);
    let what = words(&rest.join(" "));
    let refuse = |why: &str, of: &[&OpenDeadline]| {
        let wanted = words(given);
        let mut near: Vec<String> = of.iter().map(|o| o.at.to_string()).collect();
        near.sort_by_key(|o| std::cmp::Reverse(words(o).intersection(&wanted).count()));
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
    let paper: Vec<&OpenDeadline> = open.iter().filter(|o| o.at.place == place).collect();
    if paper.is_empty() {
        let all: Vec<&OpenDeadline> = open.iter().collect();
        return Err(refuse("no open deadline of such a sheet or file", &all));
    }
    let mut on = paper.clone();
    if let Some(date) = date {
        let Some(date) = parse_iso_date(date) else {
            return Err(refuse("the date is not YYYY-MM-DD", &paper));
        };
        on.retain(|o| o.at.date == date);
    }
    if on.is_empty() {
        return Err(refuse("no open deadline on that date there", &paper));
    }
    let labels = |o: &&&OpenDeadline| {
        let is = |given: &Option<String>, own: &Option<String>| given.is_none() || given == own;
        let done = |a: &String| o.at.action.as_deref().map(words) == Some(words(a));
        is(&subject, &o.at.subject)
            && action.as_ref().is_none_or(done)
            && is(&document, &o.at.document)
    };
    let fit: Vec<&OpenDeadline> = on.iter().filter(labels).copied().collect();
    if fit.is_empty() {
        let why = "no open deadline with that subject, action or document there";
        return Err(refuse(why, &on));
    }
    let having = |f: &dyn Fn(&OpenDeadline) -> bool| -> Vec<&OpenDeadline> {
        fit.iter().filter(|o| f(o)).copied().collect()
    };
    let mut hit = having(&|o| words(&o.at.what) == what);
    if hit.is_empty() {
        hit = having(&|o| what.is_subset(&words(&o.at.what)));
    }
    match hit.as_slice() {
        [] => Err(refuse("no open deadline with those words there", &on)),
        [one] => match one.unnamed {
            None => Ok(one.at.clone()),
            Some(why) => Err(refuse(why, &on)),
        },
        [first, others @ ..] => {
            // Written exactly so, when that leaves one.
            let text = part(&rest.join(" | "));
            let exact = |o: &&&OpenDeadline| {
                o.at.what == text && (action.is_none() || o.at.action == action)
            };
            let exact: Vec<_> = hit.iter().filter(exact).collect();
            if let [one] = exact.as_slice()
                && one.unnamed.is_none()
            {
                return Ok(one.at.clone());
            }
            let alike = |o: &&OpenDeadline| o.at.is_one_with(&first.at);
            Err(match first.unnamed {
                Some(why) if others.iter().all(alike) => refuse(why, &on),
                _ => refuse(
                    "more than one deadline fits: add its date, words, subject and action",
                    &on,
                ),
            })
        }
    }
}

/// What the person's words close, and which of them close nothing by now
/// although their paper has an open deadline on that day.
struct Outcome {
    closed: Vec<Closed>,
    lapsed: Vec<Closed>,
}

/// The sheet that holds the document `r` names, when it was filed since, by
/// hash: the one deadline there that says the same. `raw` is what the papers
/// state, `row` the one of them that `r` names.
fn filed(
    all: &[Stated],
    raw: &[Stated],
    row: Option<usize>,
    index: &IndexBase,
    r: &DeadlineRef,
) -> Option<usize> {
    if row.is_none() && raw.iter().any(|o| o.fits(r)) {
        return None;
    }
    // Two sheets may hold one scan with two papers in it: only a file is
    // looked for on a sheet, never a sheet on another one.
    let entry = index.get(&r.place);
    if entry.is_none() && !r.place.contains('/') {
        return None;
    }
    let entry = entry.and_then(|e| e.sha256.as_deref());
    let hash = r.document.clone().or_else(|| entry.map(mark))?;
    let named = row.map_or(r, |n| &raw[n].at);
    // An action only one of the two gives says nothing against it, unless
    // the file has another row that it could tell apart.
    let any_action = DeadlineRef {
        action: None,
        ..named.clone()
    };
    let rows = raw.iter().filter(|o| o.at.place == r.place);
    let alone = row.is_some() && rows.filter(|o| o.at.says(&any_action)).count() == 1;
    let none = |x: &DeadlineRef| x.action.as_deref() == Some(NONE);
    let fits = |o: &Stated| {
        o.sheet
            && o.at.place != r.place
            && o.documents.contains(&hash)
            && (o.at.says(named) || alone && (none(&o.at) || none(named)) && o.at.says(&any_action))
    };
    let mut found = (0..all.len()).filter(|i| fits(&all[*i]));
    found.next().filter(|_| found.next().is_none())
}

/// Every open deadline that one of `said` settles ([`pick`]), on the sheet
/// when its file was filed since ([`filed`]), and the same deadline where
/// another paper states it ([`same`]). A line that fits several papers which
/// are not one matter (two invoices due on one day) stays open unless it is
/// named itself. `index` is the index as read: an entry's rows that its
/// sheet repeats still count when a reference is matched.
fn closed(fb: &FactBase, index: &Arc<IndexBase>, said: &[(DeadlineRef, String)]) -> Outcome {
    let raw = stated(fb, index);
    let all = stated(fb, &Arc::clone(index).with_filed(fb));
    let mut by: Vec<Option<&str>> = vec![None; all.len()];
    let mut idle = Vec::new();
    for (r, how) in said {
        let row = pick(&raw, r);
        let on_sheet = filed(&all, &raw, row, index, r);
        if row.is_none() && on_sheet.is_none() {
            idle.push((r, how));
        }
        for (i, by) in by.iter_mut().enumerate() {
            if Some(i) == on_sheet || row.is_some_and(|n| all[i].at == raw[n].at) {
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
    let (mut closed, mut open) = (Vec::new(), Vec::new());
    for i in (0..all.len()).filter(|i| !all[*i].done) {
        match how(i) {
            Some(how) => closed.push(Closed {
                deadline: all[i].at.clone(),
                by: how.to_string(),
            }),
            None => open.push(&all[i].at),
        }
    }
    let near = |r: &DeadlineRef| open.iter().any(|o| o.place == r.place && o.date == r.date);
    let lapsed = idle.into_iter().filter(|(r, _)| near(r));
    let lapsed = lapsed.map(|(r, how)| Closed {
        deadline: r.clone(),
        by: how.clone(),
    });
    Outcome {
        lapsed: lapsed.collect(),
        closed,
    }
}

impl Closed {
    /// Whether this is `d` as `place` states it, read from one of `documents`.
    fn is(
        &self,
        place: &str,
        d: &crate::Deadline,
        subject: Option<&str>,
        documents: &[String],
    ) -> bool {
        let document = self.deadline.document.clone();
        document.as_ref().is_none_or(|x| documents.contains(x))
            && self.deadline
                == DeadlineRef {
                    document,
                    ..DeadlineRef::of(place, d, subject)
                }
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
        let Outcome { closed, lapsed } = closed(&self, &index, said);
        let documents: Vec<_> = self.sheets.iter().map(|s| documents_of(&self, s)).collect();
        for (s, documents) in self.sheets.iter_mut().zip(&documents) {
            for d in s.deadlines.iter_mut() {
                d.done |= closed
                    .iter()
                    .any(|c| c.is(&s.id, d, Some(&s.subject), documents));
            }
        }
        self.closed = closed;
        self.lapsed = lapsed;
        self
    }

    /// The deadlines [`FactBase::with_settled`] closed, on sheets and entries.
    pub fn closed(&self) -> &[Closed] {
        &self.closed
    }

    /// What was said to be settled and closes nothing by now, although its
    /// paper has an open deadline on that day: the paper holds another
    /// document, or words the deadline otherwise.
    pub fn lapsed(&self) -> &[Closed] {
        &self.lapsed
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
            let documents: Vec<String> = e.sha256.iter().map(|h| mark(h)).collect();
            for d in &mut e.deadlines {
                let is = |c: &Closed| c.is(&e.path, &d.deadline, d.subject.as_deref(), &documents);
                d.deadline.done |= closed.iter().any(is);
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
        let whole = "a/b c.pdf | 2027-01-15 | Invoice due | subject: praxis | action: Pay 80 EUR";
        let x = r(&format!("{whole} | document: 00ff"));
        assert_eq!(
            (x.place.as_str(), x.what.as_str()),
            ("a/b c.pdf", "Invoice due")
        );
        assert_eq!(x.subject.as_deref(), Some("praxis"));
        assert_eq!(x.action.as_deref(), Some("Pay 80 EUR"));
        assert_eq!(x.document.as_deref(), Some("00ff"));
        assert_eq!(x.to_string(), whole);
        assert_eq!(r(&x.stored()), x);
        // The form before it: the words may hold the separator.
        let old = r("a | 2027-01-15 | Invoice due | second");
        assert_eq!(old.what, "Invoice due | second");
        assert_eq!(
            (&old.subject, &old.action, &old.document),
            (&None, &None, &None)
        );
        assert_eq!(r("a | 2027-01-15 | subject: x").what, "subject: x");
        for bad in ["a", "a | 2027-01-15", "a | soon | b"] {
            assert_eq!(DeadlineRef::parse(bad), None, "{bad}");
        }
        // What a paper says never reads as another subject or line.
        let d = crate::Deadline {
            date: parse_iso_date("2027-01-15").unwrap(),
            what: "Due | subject: other\nx".into(),
            action: Some("Pay | document: 11".into()),
            done: false,
        };
        let x = DeadlineRef::of("a", &d, None);
        assert_eq!(r(&x.stored()), x);
        assert_eq!(x.subject.as_deref(), Some("none"));
        assert_eq!(x.action.as_deref(), Some("Pay / document: 11"));
        assert!(!x.stored().contains('\n'));
        // One deadline, whatever one of the two does not say.
        let named = r("a | 2027-01-15 | due invoice | subject: praxis | action: none");
        assert!(named.is_one_with(&r("a | 2027-01-15 | Invoice due")));
        for other in ["subject: b | action: none", "subject: praxis | action: Pay"] {
            let other = r(&format!("a | 2027-01-15 | Invoice due | {other}"));
            assert!(!named.is_one_with(&other), "{other}");
        }
    }

    fn open(refs: &[&str]) -> Vec<OpenDeadline> {
        let at = refs.iter().map(|s| r(s));
        at.map(|at| OpenDeadline { at, unnamed: None }).collect()
    }

    #[test]
    fn a_reference_names_one_deadline() {
        let open = open(&[
            "bill-1 | 2027-01-15 | Invoice 11 due",
            "bill-2 | 2027-01-15 | Invoice 12 due",
            "bill-2 | 2027-01-15 | Last day to object",
            "bill-2 | 2027-02-01 | Reminder fee",
            "auto/ledger.md | 2027-01-15 | Lease rate",
        ]);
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
        let many = vec![open[0].clone(); 12];
        assert!(
            named_deadline(&many, "x")
                .unwrap_err()
                .contains("... 4 more")
        );
    }

    /// An index entry of `path` with `rows` as its deadlines.
    fn entry(path: &str, kind: &str, sha256: &str, rows: &str) -> crate::Entry {
        let sha256 = match sha256 {
            "" => String::new(),
            x => format!("sha256: {}\n", x.repeat(64)),
        };
        let text = format!(
            "---\npath: {path}\nkind: {kind}\ntitle: T\nsummary: S.\nsubjects: [dentist, insurance]\n{sha256}deadlines:\n{rows}---\n"
        );
        let at = crate::entry_location(path).unwrap();
        let read = crate::parse_entry(&text, Some(&at), &crate::Config::default());
        read.entry.unwrap()
    }

    fn row(subject: &str, more: &str) -> String {
        format!("  - {{date: 2027-03-01, what: Invoice due, subject: {subject}{more}}}\n")
    }

    /// Sheet `id` of the dentist read from a file with hash `sha256`.
    fn sheet(id: &str, kind: &str, sha256: &str, more: &str) -> Sheet {
        let original = match sha256 {
            "" => String::new(),
            x => format!(
                "originals:\n  - {{file: a/akten/{id}.pdf, sha256: {}}}\n",
                x.repeat(64)
            ),
        };
        let text = format!(
            "---\nid: {id}\ntitle: T\nvault: a\ntype: {kind}\nsubject: dentist\ncounterparty: C\ndoc_date: 2027-02-01\nsource: x\nstatus: open\nreviewed: false\n{original}deadlines:\n  - {{date: 2027-03-01, what: Invoice due{more}}}\n---\n"
        );
        let at = crate::Location {
            vault: "a",
            file_stem: id,
            rel_path: &format!("a/akten/{id}.md"),
        };
        crate::parse_sheet(&text, &at, &crate::Config::default())
            .sheet
            .unwrap()
    }

    /// The base with `said` settled: what it closed, as `<place>/<subject>/
    /// <action>`, and how many statements closed nothing by now.
    fn settle(
        sheets: Vec<Sheet>,
        entries: Vec<crate::Entry>,
        said: &[&str],
    ) -> (Vec<String>, usize) {
        let own = entries.iter().flat_map(|e| &e.deadlines);
        let own = own.filter(|d| d.deadline.done).count();
        let index = Arc::new(IndexBase::from_entries(entries));
        let said: Vec<_> = said.iter().map(|s| (r(s), "paid".to_string())).collect();
        let fb = FactBase::from_sheets(sheets, vec![]).with_settled(Arc::clone(&index), &said);
        let of = |place: &str, subject: Option<&str>, d: &crate::Deadline| {
            let or = |x: Option<&str>| x.unwrap_or("none").to_string();
            format!("{place}/{}/{}", or(subject), or(d.action.as_deref()))
        };
        let mut read = Vec::new();
        for s in fb.sheets() {
            let done = s.deadlines.iter().filter(|d| d.done);
            read.extend(done.map(|d| of(&s.id, Some(&s.subject), d)));
        }
        let index = index.with_filed(&fb).with_closed(fb.closed());
        for e in index.entries() {
            let done = e.deadlines.iter().filter(|d| d.deadline.done);
            read.extend(done.map(|d| of(&e.path, d.subject.as_deref(), &d.deadline)));
        }
        assert_eq!(read.len(), fb.closed().len() + own, "{read:?}");
        (read, fb.lapsed().len())
    }

    /// What `given` is kept as.
    fn kept(sheets: &[Sheet], entries: &[crate::Entry], given: &str) -> Result<String, String> {
        let fb = FactBase::from_sheets(sheets.to_vec(), vec![]);
        let index = IndexBase::from_entries(entries.to_vec());
        named_deadline(&open_deadlines(&fb, &index), given).map(|d| d.stored())
    }

    const LEDGER: &str = "a/ledger.md";

    fn ledger(sha256: &str, rows: &str) -> crate::Entry {
        entry(LEDGER, "ledger", sha256, rows)
    }

    /// Two rows of one ledger, the same day and words, two payees; and what
    /// the short form, which was the stored one, closes of them.
    #[test]
    fn a_reference_that_fits_two_rows_closes_neither() {
        let old = "a/ledger.md | 2027-03-01 | Invoice due";
        let one = row("dentist", "");
        let two = one.clone() + &row("insurance", "");
        assert_eq!(settle(vec![], vec![ledger("a", &two)], &[old]), (vec![], 1));
        // Where it fits one it still closes that.
        let (closed, _) = settle(vec![], vec![ledger("a", &one)], &[old]);
        assert_eq!(closed, ["a/ledger.md/dentist/none"]);
    }

    #[test]
    fn subject_and_action_tell_rows_apart_and_an_edit_changes_nothing() {
        let rows = row("dentist", "")
            + &row("insurance", "")
            + &row("insurance", ", action: Object")
            + &row("insurance", ", action: Pay");
        let entries = [ledger("a", &rows)];
        let no = kept(&[], &entries, LEDGER).unwrap_err();
        assert!(no.contains("more than one"), "{no}");
        assert!(no.contains("subject: dentist | action: none`"), "{no}");
        assert!(no.contains("subject: insurance | action: Object`"), "{no}");
        for (labels, want) in [
            ("subject: dentist", "dentist/none"),
            ("subject: insurance | action: none", "insurance/none"),
            ("action: object", "insurance/Object"),
            (
                "Invoice due | action: Pay | subject: insurance",
                "insurance/Pay",
            ),
        ] {
            let k = kept(&[], &entries, &format!("{LEDGER} | 2027-03-01 | {labels}")).unwrap();
            // Edited since: another hash, more rows, another order.
            let more = row("garage", "") + &rows;
            for now in [&rows, &more] {
                let (closed, idle) = settle(vec![], vec![ledger("b", now)], &[&k]);
                assert_eq!(closed, [format!("{LEDGER}/{want}")]);
                assert_eq!(idle, 0);
            }
            // The row is gone: the others are not taken for it.
            let line = |l: &&str| !(l.contains("dentist") && want == "dentist/none");
            let left: String = rows
                .lines()
                .filter(line)
                .map(|l| format!("{l}\n"))
                .collect();
            if left != rows {
                assert_eq!(settle(vec![], vec![ledger("b", &left)], &[&k]), (vec![], 1));
            }
        }
        let no = kept(
            &[],
            &entries,
            &format!("{LEDGER} | 2027-03-01 | subject: rent"),
        );
        assert!(no.unwrap_err().contains("with that subject"));
    }

    #[test]
    fn rows_alike_in_everything_cannot_be_named() {
        for more in ["", ", done: true"] {
            let two = row("dentist", "") + &row("dentist", more);
            let no = kept(&[], &[ledger("a", &two)], LEDGER).unwrap_err();
            assert!(no.contains("give each its own words"), "{no}");
            let whole =
                format!("{LEDGER} | 2027-03-01 | Invoice due | subject: dentist | action: none");
            assert_eq!(
                settle(vec![], vec![ledger("a", &two)], &[&whole]).0.len(),
                usize::from(!more.is_empty())
            );
        }
    }

    #[test]
    fn another_document_in_the_place_inherits_nothing() {
        let bill = |sha: &str| entry("a/bill.pdf", "invoice", sha, &row("dentist", ""));
        let k = kept(&[], &[bill("a")], "a/bill.pdf").unwrap();
        assert!(k.ends_with(" | document: aaaaaaaaaaaaaaaa"), "{k}");
        assert_eq!(settle(vec![], vec![bill("a")], &[&k]).0.len(), 1);
        for now in ["b", ""] {
            assert_eq!(settle(vec![], vec![bill(now)], &[&k]), (vec![], 1), "{now}");
        }
        let no = kept(&[], &[bill("")], "a/bill.pdf").unwrap_err();
        assert!(no.contains("no hash"), "{no}");
        // A ledger's place that holds an invoice now.
        let was = kept(&[], &[ledger("a", &row("dentist", ""))], LEDGER).unwrap();
        let now = entry(LEDGER, "invoice", "b", &row("dentist", ""));
        assert_eq!(settle(vec![], vec![now], &[&was]), (vec![], 1));
        // A sheet, by its original; without one by its date and references.
        for (kind, was, now) in [
            ("invoice", "a", "b"),
            ("letter", "a", "b"),
            ("invoice", "", "b"),
        ] {
            let of = |sha| sheet("bill-1", kind, sha, "");
            let k = kept(&[of(was)], &[], "bill-1").unwrap();
            assert_eq!(settle(vec![of(was)], vec![], &[&k]).0.len(), 1);
            let closes = usize::from(was.is_empty());
            assert_eq!(
                settle(vec![of(now)], vec![], &[&k]).0.len(),
                closes,
                "{kind}"
            );
        }
        let mut other = sheet("bill-1", "invoice", "", "");
        let k = kept(&[other.clone()], &[], "bill-1").unwrap();
        other.refs.insert("invoice_number".into(), "RE-2".into());
        assert_eq!(settle(vec![other], vec![], &[&k]), (vec![], 1));
    }

    #[test]
    fn a_file_filed_since_is_closed_on_its_sheet_only() {
        let bill = |more: &str| entry("a/bill.pdf", "invoice", "a", &row("dentist", more));
        let k = kept(&[], &[bill("")], "a/bill.pdf").unwrap();
        let filed = |id: &str, more: &str| sheet(id, "invoice", "a", more);
        // The entry still there or gone.
        for entries in [vec![bill("")], vec![]] {
            let (closed, _) = settle(vec![filed("bill-1", "")], entries, &[&k]);
            assert!(
                closed.contains(&"bill-1/dentist/none".to_string()),
                "{closed:?}"
            );
        }
        let with = || vec![filed("bill-1", ", action: Pay")];
        assert!(
            settle(with(), vec![bill("")], &[&k])
                .0
                .contains(&"bill-1/dentist/Pay".into())
        );
        assert!(settle(with(), vec![], &[&k]).0.is_empty());
        // One scan, two bills: neither is taken for the other.
        let two = || vec![filed("bill-1", ""), filed("bill-2", "")];
        assert!(settle(two(), vec![], &[&k]).0.is_empty());
        let one = kept(&two(), &[], "bill-1").unwrap();
        assert_eq!(settle(two(), vec![], &[&one]).0, ["bill-1/dentist/none"]);
        // Another file at the path; the paper that was paid lies on a sheet.
        let other = entry("a/bill.pdf", "invoice", "b", &row("dentist", ""));
        let (closed, _) = settle(vec![filed("bill-1", "")], vec![other], &[&k]);
        assert_eq!(closed, ["bill-1/dentist/none"]);
    }

    #[test]
    fn another_paper_closes_with_it_only_for_the_same_subject_and_action() {
        let bill = || sheet("bill-1", "invoice", "a", ", action: Pay 80 EUR");
        let k = kept(&[bill()], &[], "bill-1").unwrap();
        for (rows, twin) in [
            (
                row("dentist", "") + &row("insurance", ""),
                Some("dentist/none"),
            ),
            (
                row("dentist", ", action: Pay 80 EUR"),
                Some("dentist/Pay 80 EUR"),
            ),
            (row("dentist", ", action: Pay 90 EUR"), None),
            (row("insurance", ""), None),
        ] {
            let (closed, _) = settle(vec![bill()], vec![ledger("a", &rows)], &[&k]);
            let mut want = vec!["bill-1/dentist/Pay 80 EUR".to_string()];
            want.extend(twin.map(|t| format!("{LEDGER}/{t}")));
            assert_eq!(closed, want);
        }
        // From the ledger's row to the sheet, never from the other row.
        let entries = || vec![ledger("a", &(row("dentist", "") + &row("insurance", "")))];
        for (subject, n) in [("dentist", 2), ("insurance", 1)] {
            let given = format!("{LEDGER} | 2027-03-01 | subject: {subject}");
            let k = kept(&[bill()], &entries(), &given).unwrap();
            assert_eq!(
                settle(vec![bill()], entries(), &[&k]).0.len(),
                n,
                "{subject}"
            );
        }
    }
}
