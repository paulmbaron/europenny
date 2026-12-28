//! What the index says about one subject, read under the rule "checked
//! beats indexed" (docs/INDEX.md): the facts that only entries carry, the
//! entry values that differ from a checked sheet fact, the deadlines entries
//! state, and the files that belong to the subject.
//!
//! The rules:
//! - A key that a sheet fact carries shows the sheet's value. An entry value
//!   for the same key (after aliases) appears only when it disagrees, as an
//!   [`IndexDiffers`]; for a key that is true per document (an invoice total)
//!   a different value is no disagreement and is marked `per_document`.
//! - Among entry facts for a key no sheet carries, the higher level wins,
//!   then the newer `doc_date`, then the newer `indexed` time; the other
//!   entries that give another value are named with the winner.
//! - A sheet value `unknown` hides no entry value: the entries' winner is
//!   shown as an indexed fact, naming the sheet that says unknown.
//! - An entry that could not be compared with its file is `unchecked`, with
//!   the reason; its facts are given, so marked.
//! - An entry whose file changed since it was written is stale: its facts
//!   and deadlines are still given, marked stale. An entry whose file is
//!   gone gives no facts and no deadlines; it is listed among the files as
//!   gone, with the number of facts it held. A file outside the data folder
//!   that is gone still gives them, marked gone ([`Entry::withheld`]).
//!
//! Whether an entry is current, stale or gone is decided by the caller (the
//! check reads the file, which this crate does not do for entries); the
//! caller passes it as an [`EntryMark`] per entry.

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;

use crate::base::SubjectCard;
use crate::compare::{Agreement, compare};
use crate::index::{Entry, IndexBase};
use crate::model::{Fact, Level, Scope, Value};
use crate::report::Side;
use crate::vocab::Vocabulary;

/// How an entry compares with its file, as the reader of a card needs it.
/// In JSON a plain string: `current`, `stale`, `gone`, `out_of_scope` or
/// `unchecked (<reason>)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum EntryMark {
    /// The file is as the entry says.
    Current,
    /// The file changed since the entry was written.
    Stale,
    /// The file is gone.
    Gone,
    /// The file exists but is no longer in the index scope.
    OutOfScope,
    /// The file could not be compared with the entry: neither current nor
    /// changed is known.
    Unchecked(Unchecked),
}

/// Why an entry could not be compared with its file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Unchecked {
    /// The file, or a folder on its path, is a link or junction; links are
    /// not followed, as in the walk.
    BehindLink,
    /// The file or a folder on its path could not be read.
    Unreadable,
    /// A file entry whose path is now a folder or something else.
    NotAFile,
    /// A folder entry whose path is now a file or something else.
    NotAFolder,
    /// A name on the way to the file that is no longer a folder (a file
    /// stands where a folder was): the file cannot be reached, which is
    /// not the same as gone.
    PathNotFolder,
    /// The index settings (`europenny.toml`) could not be read, so no file
    /// is checked.
    NoSettings,
    /// The drive of a file outside the data folder is not there now: the
    /// file is not known to be gone.
    NoDrive,
}

impl EntryMark {
    pub fn as_str(self) -> &'static str {
        match self {
            EntryMark::Current => "current",
            EntryMark::Stale => "stale",
            EntryMark::Gone => "gone",
            EntryMark::OutOfScope => "out of scope",
            EntryMark::Unchecked(why) => match why {
                Unchecked::BehindLink => "unchecked (behind a link)",
                Unchecked::Unreadable => "unchecked (cannot be read)",
                Unchecked::NotAFile => "unchecked (not a file)",
                Unchecked::NotAFolder => "unchecked (not a folder)",
                Unchecked::PathNotFolder => "unchecked (a folder on its path is not a folder)",
                Unchecked::NoSettings => "unchecked (index settings cannot be read)",
                Unchecked::NoDrive => "unchecked (its drive is not there now)",
            },
        }
    }

    /// Anything but `current`: the entry's values need a caveat.
    pub fn is_current(self) -> bool {
        self == EntryMark::Current
    }
}

impl Serialize for EntryMark {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(match self {
            EntryMark::OutOfScope => "out_of_scope",
            other => other.as_str(),
        })
    }
}

/// A value an entry states, with where it comes from.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IndexedSide {
    /// The described file (a folder ends with `/`).
    pub file: String,
    #[serde(flatten)]
    pub value: Value,
    pub unit: Option<String>,
    pub level: Level,
    /// Where in the file it stands.
    #[serde(rename = "where")]
    pub location: Option<String>,
    pub mark: EntryMark,
}

/// A fact only entries carry for the subject: the winner among them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IndexedFact {
    /// The key it is read under: the vocabulary key for an alias.
    pub key: String,
    /// The key as written, when it is an alias of `key`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub written_as: Option<String>,
    #[serde(flatten)]
    pub side: IndexedSide,
    pub note: Option<String>,
    pub scope: Scope,
    /// The entry's `doc_date`.
    pub doc_date: Option<NaiveDate>,
    /// When the entry was written.
    pub indexed: Option<DateTime<Utc>>,
    /// Other entries that give another value for the key, by rank.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub others: Vec<IndexedSide>,
    /// The sheet whose checked value for the key is `unknown`: the card
    /// shows both.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sheet_unknown: Option<String>,
}

/// An entry value that differs from the checked sheet value of the same key.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IndexDiffers {
    pub key: String,
    /// The checked value, which stands.
    pub checked: Side,
    /// The entry's value.
    pub indexed: IndexedSide,
    /// True when the key is true per document (an invoice total): another
    /// document's value is no disagreement. The text card leaves these out.
    pub per_document: bool,
    /// True when it is a text in other words, no contradiction: the card
    /// marks the fact instead of listing the value.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub wording: bool,
}

impl IndexDiffers {
    /// A disagreement someone has to look at.
    pub fn disagrees(&self) -> bool {
        !self.per_document && !self.wording
    }
}

/// An open deadline an entry states for the subject.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IndexDeadline {
    pub date: NaiveDate,
    pub what: String,
    pub action: Option<String>,
    /// The described file.
    pub file: String,
    /// The entry's kind, such as `ledger` or `invoice`.
    pub kind: String,
    pub mark: EntryMark,
}

/// A file that belongs to the subject: an entry that names it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IndexFile {
    pub path: String,
    pub kind: String,
    pub title: String,
    /// The first line of the summary.
    pub summary: String,
    pub doc_date: Option<NaiveDate>,
    pub indexed: Option<DateTime<Utc>>,
    pub mark: EntryMark,
    /// Why the entry says the file is not worth reading again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skip: Option<String>,
    /// Facts the entry states for the subject.
    pub facts: usize,
}

/// What the index holds for one subject.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct IndexPicture {
    /// Facts only entries carry, best ranked first.
    pub facts: Vec<IndexedFact>,
    /// Entry values that disagree with a checked fact.
    pub differs: Vec<IndexDiffers>,
    /// Open deadlines from entries that are not gone, by date.
    pub deadlines: Vec<IndexDeadline>,
    /// The entries that name the subject, newest first.
    pub files: Vec<IndexFile>,
}

impl IndexPicture {
    /// True when no entry names the subject.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}

/// An open deadline from an entry, relative to a date.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IndexDue {
    pub date: NaiveDate,
    pub what: String,
    pub action: Option<String>,
    /// The subject it belongs to; `None` when the entry names several
    /// subjects and the deadline none.
    pub subject: Option<String>,
    /// The described file.
    pub file: String,
    /// The area of the entry.
    pub area: String,
    /// The entry's kind, such as `ledger` or `invoice`.
    pub kind: String,
    pub overdue: bool,
    /// Days from `as_of` to the date; negative when overdue.
    pub days_until: i64,
}

/// The rank of an entry fact: level, then the entry's date, then when the
/// entry was written. Higher is better.
type Rank = (u8, Option<NaiveDate>, Option<DateTime<Utc>>);

/// An entry fact for one key: the entry, the fact, its `where`, the mark.
type Candidate<'a> = (&'a Entry, &'a Fact, Option<&'a str>, EntryMark);

fn rank(e: &Entry, f: &Fact) -> Rank {
    (f.level.rank(), e.doc_date, e.indexed)
}

/// The first line of a text, trimmed.
fn first_line(s: &str) -> String {
    s.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default()
        .to_string()
}

impl IndexBase {
    /// What the index holds for `subject`, read against the subject's card
    /// (`None` for a subject no sheet names) under the rules of the module
    /// docs. `mark` says for one entry whether its file is current, stale or
    /// gone; it is asked once per entry that names the subject.
    pub fn picture(
        &self,
        subject: &str,
        card: Option<&SubjectCard>,
        vocab: &Vocabulary,
        mark: impl Fn(&Entry) -> EntryMark,
    ) -> IndexPicture {
        let entries = self.for_subject(subject);
        let stype = card.and_then(|c| c.subject_type.as_deref());
        let mut out = IndexPicture::default();
        // Candidates per canonical key: entry, fact, mark.
        let mut by_key: BTreeMap<String, Vec<Candidate<'_>>> = BTreeMap::new();
        for e in &entries {
            let m = mark(e);
            let mine: Vec<_> = e
                .facts
                .iter()
                .filter(|f| f.subject.as_deref() == Some(subject))
                .collect();
            // The original of a sheet on this card is on the card already,
            // unless its entry still says more than the sheet.
            let on_card = |id: &String| card.is_some_and(|c| c.sheets.iter().any(|s| s.id == *id));
            let told = mine.is_empty() && e.deadlines.is_empty();
            if !(told && e.filed_as.as_ref().is_some_and(on_card)) {
                out.files.push(IndexFile {
                    path: e.path.clone(),
                    kind: e.kind.clone(),
                    title: e.title.clone(),
                    summary: first_line(&e.summary),
                    doc_date: e.doc_date,
                    indexed: e.indexed,
                    mark: m,
                    skip: e.skip.clone(),
                    facts: mine.len(),
                });
            }
            if e.withheld(m) {
                continue;
            }
            for f in mine {
                let canonical = vocab.canonical_key(&f.fact.key, stype);
                by_key
                    .entry(canonical)
                    .or_default()
                    .push((e, &f.fact, f.location.as_deref(), m));
            }
            for d in e
                .deadlines
                .iter()
                .filter(|d| !d.deadline.done && d.subject.as_deref() == Some(subject))
            {
                out.deadlines.push(IndexDeadline {
                    date: d.deadline.date,
                    what: d.deadline.what.clone(),
                    action: d.deadline.action.clone(),
                    file: e.path.clone(),
                    kind: e.kind.clone(),
                    mark: m,
                });
            }
        }
        out.deadlines
            .sort_by(|a, b| (a.date, &a.file, &a.what).cmp(&(b.date, &b.file, &b.what)));
        let side = |e: &Entry, f: &Fact, loc: Option<&str>, m: EntryMark| IndexedSide {
            file: e.path.clone(),
            value: f.value.clone(),
            unit: f.unit.clone(),
            level: f.level,
            location: loc.map(str::to_string),
            mark: m,
        };
        for (key, mut cands) in by_key {
            let def = vocab.key(&key);
            let compared = |f: &Fact, v: &Value, unit: Option<&str>| {
                compare(def, &f.value, f.unit.as_deref(), v, unit)
            };
            let checked = card.and_then(|c| c.facts.iter().find(|cf| cf.key == key));
            // A sheet that says `unknown` does not hide a value an entry
            // knows: that value is shown as indexed, next to the unknown.
            let mut sheet_unknown = None;
            if let Some(cf) = checked.filter(|cf| cf.value.is_unknown()) {
                cands.retain(|(_, f, _, _)| !f.value.is_unknown());
                sheet_unknown = Some(cf.sheet.clone());
            }
            if let Some(cf) = checked.filter(|cf| !cf.value.is_unknown()) {
                for (e, f, loc, m) in cands {
                    let how = compared(f, &cf.value, cf.unit.as_deref());
                    let wording = how == Agreement::Wording;
                    if f.value.is_unknown() || (how.agrees() && !wording) {
                        continue;
                    }
                    let per_document = cf.scope == Scope::Document
                        || vocab.scope_of(&key, f.scope, None) == Scope::Document;
                    out.differs.push(IndexDiffers {
                        key: key.clone(),
                        checked: Side {
                            sheet: cf.sheet.clone(),
                            value: cf.value.clone(),
                            unit: cf.unit.clone(),
                            level: cf.level,
                        },
                        indexed: side(e, f, loc, m),
                        per_document,
                        wording,
                    });
                }
                continue;
            }
            // Best first: rank, then path for a stable order.
            cands.sort_by(|a, b| {
                rank(b.0, b.1)
                    .cmp(&rank(a.0, a.1))
                    .then_with(|| a.0.path.cmp(&b.0.path))
            });
            let Some(&(e, f, loc, m)) = cands.first() else {
                continue;
            };
            let others = cands
                .iter()
                .skip(1)
                .filter(|(_, o, _, _)| {
                    let how = compared(o, &f.value, f.unit.as_deref());
                    !o.value.is_unknown() && !how.same_value()
                })
                .map(|(oe, of, ol, om)| side(oe, of, *ol, *om))
                .collect();
            out.facts.push(IndexedFact {
                written_as: (f.key != key).then(|| f.key.clone()),
                key: key.clone(),
                side: side(e, f, loc, m),
                note: f.note.clone(),
                scope: vocab.scope_of(&key, f.scope, None),
                doc_date: e.doc_date,
                indexed: e.indexed,
                others,
                sheet_unknown,
            });
        }
        // Best ranked first: level, newer date, then key.
        out.facts.sort_by(|a, b| {
            (b.side.level.rank(), b.doc_date)
                .cmp(&(a.side.level.rank(), a.doc_date))
                .then_with(|| a.key.cmp(&b.key))
        });
        out
    }

    /// Open deadlines of every entry that are overdue or due within
    /// `within_days` of `as_of`, by date. Entries are not checked against
    /// their files here; the caller marks stale or gone ones.
    pub fn due_deadlines(&self, as_of: NaiveDate, within_days: i64) -> Vec<IndexDue> {
        let mut out: Vec<IndexDue> = self
            .entries()
            .iter()
            .flat_map(|e| {
                e.deadlines.iter().filter(|d| !d.deadline.done).map(|d| {
                    let days_until = (d.deadline.date - as_of).num_days();
                    IndexDue {
                        date: d.deadline.date,
                        what: d.deadline.what.clone(),
                        action: d.deadline.action.clone(),
                        subject: d.subject.clone(),
                        file: e.path.clone(),
                        area: e.root().to_string(),
                        kind: e.kind.clone(),
                        overdue: days_until < 0,
                        days_until,
                    }
                })
            })
            .filter(|d| d.days_until <= within_days)
            .collect();
        out.sort_by(|a, b| (a.date, &a.file, &a.what).cmp(&(b.date, &b.file, &b.what)));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::parse_entry;
    use crate::model::Config;
    use crate::{FactBase, parse_sheet};

    fn entry(text: &str, indexed: &str) -> Entry {
        let mut e = parse_entry(text, None, &Config::default()).entry.unwrap();
        e.indexed = DateTime::parse_from_rfc3339(indexed)
            .ok()
            .map(|d| d.with_timezone(&Utc));
        e
    }

    const LEDGER: &str = "---\npath: auto/CAR-LEDGER.md\nkind: ledger\ntitle: Car ledger\nsummary: |\n  Lease payments and mileage.\n  Second line.\nsubjects: [lease-4711]\ndoc_date: 2026-11-30\nfacts:\n  - {key: monthly_rate, value: 640.00, unit: EUR, level: user, where: Rates}\n  - {key: odometer, value: 23400, unit: km, level: user, where: Mileage}\n  - {key: leasingrate, value: 1, unit: EUR, level: user}\n  - {key: invoice_total, value: 80.00, unit: EUR, level: user}\ndeadlines:\n  - {date: 2027-03-01, what: Service due, action: Book the workshop}\n  - {date: 2026-01-01, what: Done long ago, done: true}\n---\n";
    const NOTE: &str = "---\npath: notes/car.md\nkind: note\ntitle: Car note\nsummary: Odometer noted.\nsubjects: [lease-4711]\ndoc_date: 2026-12-10\nfacts:\n  - {key: odometer, value: 24000, unit: km, level: estimate, note: guess}\n  - {key: tyres, value: winter, level: user}\n---\n";
    const GONE: &str = "---\npath: old/gone.md\nkind: note\ntitle: Gone\nsummary: Was here.\nsubjects: [lease-4711]\nfacts:\n  - {key: colour, value: red, level: user}\ndeadlines:\n  - {date: 2027-01-01, what: Never shown}\n---\n";

    fn sheet() -> FactBase {
        let text = "---\nid: 2026-03-20-beispiel-leasing-bestaetigung\ntitle: Lease\nvault: auto\ntype: contract\nsubject: lease-4711\nsubject_type: lease\ncounterparty: Beispiel Leasing GmbH\ndoc_date: 2026-03-20\nsource: mail:x\nstatus: open\nreviewed: 2026-03-21\nfacts:\n  - {key: monthly_rate, value: 512.40, unit: EUR, level: document}\n  - {key: invoice_total, value: 75.00, unit: EUR, level: document}\n---\n";
        let loc = crate::Location {
            vault: "auto",
            file_stem: "2026-03-20-beispiel-leasing-bestaetigung",
            rel_path: "auto/akten/2026-03-20-beispiel-leasing-bestaetigung.md",
        };
        let p = parse_sheet(text, &loc, &Config::default());
        FactBase::from_sheets(p.sheet.into_iter().collect(), vec![])
    }

    fn index() -> IndexBase {
        IndexBase::from_entries(vec![
            entry(LEDGER, "2026-12-01T10:00:00Z"),
            entry(NOTE, "2026-12-11T10:00:00Z"),
            entry(GONE, "2026-01-01T10:00:00Z"),
        ])
    }

    fn mark(e: &Entry) -> EntryMark {
        match e.path.as_str() {
            "old/gone.md" => EntryMark::Gone,
            "notes/car.md" => EntryMark::Stale,
            _ => EntryMark::Current,
        }
    }

    #[test]
    fn checked_beats_indexed_and_differs_is_named() {
        let fb = sheet();
        let card = fb.card("lease-4711").unwrap();
        let p = index().picture("lease-4711", Some(&card), fb.vocabulary(), mark);
        // monthly_rate has a sheet value: never an indexed fact, one differs.
        assert!(p.facts.iter().all(|f| f.key != "monthly_rate"), "{p:?}");
        let standing: Vec<&IndexDiffers> = p.differs.iter().filter(|d| !d.per_document).collect();
        assert_eq!(standing.len(), 2, "{:?}", p.differs);
        assert_eq!(standing[0].key, "monthly_rate");
        assert_eq!(standing[0].indexed.file, "auto/CAR-LEDGER.md");
        assert_eq!(standing[0].indexed.location.as_deref(), Some("Rates"));
        assert_eq!(standing[0].checked.value.to_string(), "512.40");
        // The alias `leasingrate` is read as monthly_rate under the lease type.
        assert!(
            standing
                .iter()
                .any(|d| d.indexed.value == Value::Number(1.into())),
            "{standing:?}"
        );
        // A per-document key: marked as such.
        let doc: Vec<&IndexDiffers> = p.differs.iter().filter(|d| d.per_document).collect();
        assert_eq!(doc.len(), 1);
        assert_eq!(doc[0].key, "invoice_total");
    }

    #[test]
    fn index_winner_by_level_then_date_and_others_named() {
        let fb = sheet();
        let card = fb.card("lease-4711").unwrap();
        let p = index().picture("lease-4711", Some(&card), fb.vocabulary(), mark);
        let odo = p.facts.iter().find(|f| f.key == "odometer").unwrap();
        // user beats estimate although the estimate is newer.
        assert_eq!(odo.side.file, "auto/CAR-LEDGER.md");
        assert_eq!(odo.side.mark, EntryMark::Current);
        assert_eq!(odo.others.len(), 1);
        assert_eq!(odo.others[0].file, "notes/car.md");
        assert_eq!(odo.others[0].mark, EntryMark::Stale);
        let tyres = p.facts.iter().find(|f| f.key == "tyres").unwrap();
        assert_eq!(tyres.side.mark, EntryMark::Stale);
        // The gone entry gives no facts and no deadlines, but is listed.
        assert!(p.facts.iter().all(|f| f.key != "colour"));
        assert!(p.deadlines.iter().all(|d| d.file != "old/gone.md"));
        let gone = p.files.iter().find(|f| f.path == "old/gone.md").unwrap();
        assert_eq!((gone.mark, gone.facts), (EntryMark::Gone, 1));
        // Files newest first, summary's first line.
        assert_eq!(p.files[0].path, "notes/car.md");
        assert_eq!(p.files[1].summary, "Lease payments and mileage.");
        // Only open deadlines.
        assert_eq!(p.deadlines.len(), 1);
        assert_eq!(p.deadlines[0].what, "Service due");
        assert!(!p.is_empty());
        // Same level: the newer document wins.
        let mut a = entry(NOTE, "2026-12-11T10:00:00Z");
        a.facts[0].fact.level = Level::User;
        let p = IndexBase::from_entries(vec![entry(LEDGER, "2026-12-01T10:00:00Z"), a]).picture(
            "lease-4711",
            Some(&card),
            fb.vocabulary(),
            |_| EntryMark::Current,
        );
        let odo = p.facts.iter().find(|f| f.key == "odometer").unwrap();
        assert_eq!(odo.side.file, "notes/car.md");
        let json = serde_json::to_value(odo).unwrap();
        assert_eq!(json["value"], "24000");
        assert_eq!(json["file"], "notes/car.md");
        assert_eq!(json["mark"], "current");
    }

    #[test]
    fn a_subject_only_the_index_knows() {
        let fb = FactBase::from_sheets(vec![], vec![]);
        let p = index().picture("lease-4711", None, fb.vocabulary(), |_| EntryMark::Current);
        assert!(p.differs.is_empty());
        // Without a sheet every key is an indexed fact, aliases as written.
        assert!(p.facts.iter().any(|f| f.key == "monthly_rate"));
        assert!(p.facts.iter().any(|f| f.key == "colour"));
        assert_eq!(p.deadlines.len(), 2);
        let none = index().picture("other", None, fb.vocabulary(), |_| EntryMark::Current);
        assert!(none.is_empty() && none.facts.is_empty());
        assert_eq!(EntryMark::OutOfScope.as_str(), "out of scope");
        assert_eq!(first_line("\n  a\nb"), "a");
    }

    #[test]
    fn a_sheet_unknown_does_not_hide_an_indexed_value() {
        let text = "---\nid: 2026-03-20-beispiel-leasing-bestaetigung\ntitle: Lease\nvault: auto\ntype: contract\nsubject: lease-4711\nsubject_type: lease\ncounterparty: Beispiel Leasing GmbH\ndoc_date: 2026-03-20\nsource: mail:x\nstatus: open\nreviewed: 2026-03-21\nfacts:\n  - {key: odometer, value: unknown, unit: km, level: document}\n---\n";
        let loc = crate::Location {
            vault: "auto",
            file_stem: "2026-03-20-beispiel-leasing-bestaetigung",
            rel_path: "auto/akten/2026-03-20-beispiel-leasing-bestaetigung.md",
        };
        let p = parse_sheet(text, &loc, &Config::default());
        let fb = FactBase::from_sheets(p.sheet.into_iter().collect(), vec![]);
        let card = fb.card("lease-4711").unwrap();
        assert!(
            card.facts
                .iter()
                .any(|f| f.key == "odometer" && f.value.is_unknown())
        );
        let p = index().picture("lease-4711", Some(&card), fb.vocabulary(), mark);
        let odo = p.facts.iter().find(|f| f.key == "odometer").unwrap();
        // The ledger's user value (current) beats the note's estimate (stale).
        assert_eq!(odo.side.file, "auto/CAR-LEDGER.md");
        assert_eq!(
            odo.sheet_unknown.as_deref(),
            Some("2026-03-20-beispiel-leasing-bestaetigung")
        );
        assert!(p.differs.iter().all(|d| d.key != "odometer"));
    }

    #[test]
    fn marks_read_and_serialise_as_one_word_or_a_reason() {
        let json = |m: EntryMark| serde_json::to_string(&m).unwrap();
        assert_eq!(json(EntryMark::Current), "\"current\"");
        assert_eq!(json(EntryMark::OutOfScope), "\"out_of_scope\"");
        assert_eq!(
            json(EntryMark::Unchecked(Unchecked::BehindLink)),
            "\"unchecked (behind a link)\""
        );
        assert_eq!(
            EntryMark::Unchecked(Unchecked::NoSettings).as_str(),
            "unchecked (index settings cannot be read)"
        );
        assert!(EntryMark::Current.is_current() && !EntryMark::Stale.is_current());
    }

    /// An entry of a sheet's original leaves to the sheet what the sheet
    /// gives, by its hash, as far as the sheet was read; what the sheet
    /// lacks stays.
    #[test]
    fn a_filed_entry_leaves_to_its_sheet_what_that_gives() {
        use std::sync::Arc;
        let hash = "ab".repeat(32);
        let e = || entry(LEDGER, "2026-12-01T10:00:00Z");
        let own = |s: &Option<String>| s.as_deref() == Some("lease-4711");
        let facts: Vec<Fact> = e()
            .facts
            .into_iter()
            .filter(|f| own(&f.subject))
            .map(|f| f.fact)
            .collect();
        let days: Vec<crate::Deadline> = e()
            .deadlines
            .into_iter()
            .filter(|d| own(&d.subject))
            .map(|d| d.deadline)
            .collect();
        let others = (
            e().facts.len() - facts.len(),
            e().deadlines.len() - days.len(),
        );
        assert!(facts.len() > 1 && !days.is_empty());
        let filed = |read: &str, sha: &str, facts: &[Fact], days: &[crate::Deadline]| {
            let text = format!(
                "---\nid: 2026-12-01-x-ledger\ntitle: L\nvault: auto\ntype: letter\nsubject: lease-4711\ncounterparty: C\ndoc_date: 2026-12-01\nsource: x\nstatus: open\nreviewed: false\noriginals:\n  - {{file: auto/akten/2026-12-01-x-ledger.md.pdf, sha256: {hash}}}\n{read}---\n"
            );
            let loc = crate::Location {
                vault: "auto",
                file_stem: "2026-12-01-x-ledger",
                rel_path: "auto/akten/2026-12-01-x-ledger.md",
            };
            let mut s = parse_sheet(&text, &loc, &Config::default()).sheet.unwrap();
            s.facts = facts.to_vec();
            s.deadlines = days.to_vec();
            let fb = FactBase::from_sheets(vec![s], vec![]);
            let mut e = e();
            e.sha256 = Some(sha.into());
            let idx = Arc::new(IndexBase::from_entries(vec![e])).with_filed(&fb);
            let left = &idx.entries()[0];
            (
                left.facts.len() - others.0,
                left.deadlines.len() - others.1,
                left.filed_as.is_some(),
                left.names_subject("lease-4711"),
            )
        };
        let full = "read: {extent: full, deadlines: checked}\n";
        let (nf, nd) = (facts.len(), days.len());
        assert_eq!(filed(full, &hash, &facts, &days), (0, 0, true, true));
        // Another deadline of the same day stays.
        let mut worded = days.clone();
        worded[0].what = "quite other words".into();
        assert_eq!(filed(full, &hash, &facts, &worded).1, 1);
        // What the sheet lacks stays: a fact, a deadline, all of them.
        assert_eq!(filed(full, &hash, &facts[1..], &days), (1, 0, true, true));
        assert_eq!(filed(full, &hash, &facts, &days[1..]), (0, 1, true, true));
        assert_eq!(filed(full, &hash, &[], &[]), (nf, nd, false, true));
        // Another value on the sheet: both are shown.
        let mut other = facts.clone();
        other[0].value = Value::Number("1.5".parse().unwrap());
        assert_eq!(filed(full, &hash, &other, &days), (1, 0, true, true));
        // Another file, a sheet read in part or without a record: all stays.
        for (read, sha) in [
            (full, "cd".repeat(32)),
            (
                "read: {extent: partial, parts: \"page 1 of 3\", deadlines: checked}\n",
                hash.clone(),
            ),
            ("", hash.clone()),
        ] {
            assert_eq!(filed(read, &sha, &facts, &days), (nf, nd, false, true));
        }
        // Not read for deadlines: the entry's deadlines stay.
        let unread = "read: {extent: full, deadlines: not_checked}\n";
        assert_eq!(filed(unread, &hash, &facts, &days), (0, nd, true, true));
    }

    #[test]
    fn due_deadlines_by_date_and_window() {
        let idx = index();
        let d = |s: &str| crate::parse_iso_date(s).unwrap();
        let due = idx.due_deadlines(d("2026-12-04"), 20);
        assert!(due.is_empty(), "{due:?}");
        let due = idx.due_deadlines(d("2026-12-20"), 30);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].file, "old/gone.md");
        assert_eq!(due[0].days_until, 12);
        let due = idx.due_deadlines(d("2027-03-05"), 0);
        assert_eq!(due.len(), 2);
        assert!(due.iter().all(|x| x.overdue));
        assert_eq!(due[0].date, d("2027-01-01"));
        assert_eq!(due[1].subject.as_deref(), Some("lease-4711"));
    }
}
