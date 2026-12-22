//! Keyword search across fact sheets, bank bookings (payee, purpose,
//! category) and index entries (path, title, summary, subjects, fact keys
//! and values, deadlines). Each hit names its origin: `sheet` (checked),
//! `index` (read by a session, not checked) or `bank`.
//!
//! An index hit (`index <path> [subjects]: snippet`) whose best line is a
//! fact reads it against the subject's checked card: `(same value as
//! <sheet>)`, `(other words than in <sheet>)` or `(differs from the checked <value> in <sheet>)`, which is
//! not current. A stale, gone or out-of-scope entry says so and is not
//! current. On a full tie index hits rank after sheets and payees.
//!
//! Case-insensitive, with umlauts folded both ways (`ä` and `ae`, `ö` and
//! `oe`, `ü` and `ue`, `ß` and `ss` match each other). Every query word must
//! occur somewhere in one item (a sheet, or on the bank side one booking:
//! its payee, purpose, category and subcategory together); that decides
//! what is a hit. The score only orders the hits: BM25 over the items of
//! one group ([`crate::rank`]; sheets, payees with their bookings, index
//! entries). Bookings are grouped by
//! payee. A payee whose name holds every word is an exact payee hit; other
//! payees with matching bookings give one purpose hit (`N bookings match via
//! purpose (latest "sample"), range, sum`; `debits ..., credits ...` when both
//! occur). An exact payee hit ranks ahead of a purpose hit whatever the
//! score.
//!
//! A sheet hit shows its best line. When that line is a fact, it says
//! whether the value is current, in the card's notation: the level when it
//! is not `document` (`[user]`, `[est]`), `DISPUTED`, or why it is not the
//! current value (`[superseded]`, `(beaten by document 195.00 EUR)`,
//! `DISPUTED (the card shows <sheet>)`, `(replaced by <newer sheet>)`,
//! `(the card keeps the value from <sheet>)` for an `unknown` that does not
//! erase a known value). A value equal to the card's says
//! `(same value as <sheet>)` and counts as current. Hits on values that are
//! not current, and hits
//! on superseded sheets, rank below all others; then by score, recency (the
//! sheet's document date, the payee's latest booking) and name. There is
//! no stored index: every search reads the items it ranks.

use std::collections::{BTreeMap, HashMap};

use europenny_bank::Transaction;
use europenny_facts::{
    CardFact, Entry, EntryMark, FactBase, FindingKind, IndexBase, Sheet, Status, SubjectCard,
    compare,
};
use serde::Serialize;

use crate::card::{level_note_tag, value_with_unit};
use crate::rank::{Corpus, query_terms, shown_score, tokens};
use crate::text::{fold, money, one_line, short};

/// Longest snippet.
const SNIPPET_CHARS: usize = 120;
/// Longest `where` of an entry fact in a snippet.
const WHERE_CHARS: usize = 40;

/// Longest purpose or category sample in a bank hit.
const SAMPLE_CHARS: usize = 50;

/// One search hit.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Hit {
    /// The group it is ranked in: `sheets`, `bank` or `index`.
    pub group: &'static str,
    /// Its BM25 score within the group (three decimals shown).
    #[serde(serialize_with = "score3")]
    pub score: f64,
    /// `sheet`, `payee` or `file` (an index entry).
    pub kind: &'static str,
    /// Where the hit comes from: `sheet` (checked), `index` (read by a
    /// session, not checked) or `bank`.
    pub origin: &'static str,
    /// The subject (sheets), the payee name or the described file's path.
    pub name: String,
    /// The subjects an index entry names (index hits only).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub subjects: Vec<String>,
    /// The sheet id (sheets only).
    pub sheet: Option<String>,
    /// Document date or latest booking date.
    pub date: Option<String>,
    pub hits: usize,
    pub snippet: String,
    /// False when the snippet shows a value that is not current or the
    /// sheet is superseded.
    pub current: bool,
    /// True when the snippet shows a fact stored as `unknown`: someone
    /// looked and could not tell.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unknown: bool,
    /// A payee hit on the payee name itself; ranks above a purpose-only hit.
    #[serde(skip)]
    pub exact: bool,
}

/// Most wordings of one question.
pub(crate) const MAX_WORDINGS: usize = 4;

/// The `queries` argument.
pub(crate) fn queries_schema() -> serde_json::Value {
    serde_json::json!({"type": "array", "maxItems": MAX_WORDINGS,
        "items": {"type": "string", "maxLength": crate::tools::MAX_ARG_CHARS},
        "description": "One to four wordings of the same question in one call: the person's word, the word a document would use, and the other language (German and English)."})
}

/// The wordings of a question, from `query` and `queries`, each once.
pub(crate) fn wordings(query: &str, queries: &[String]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for q in std::iter::once(query).chain(queries.iter().map(String::as_str)) {
        let q = q.trim();
        if !q.is_empty() && !out.iter().any(|x| x == q) {
            out.push(q.to_string());
        }
    }
    if out.len() > MAX_WORDINGS {
        return Err(format!(
            "at most {MAX_WORDINGS} wordings, got {}",
            out.len()
        ));
    }
    Ok(out)
}

/// Split a query into folded words.
pub(crate) fn query_words(query: &str) -> Vec<String> {
    query.split_whitespace().map(fold).collect()
}

fn count(hay: &str, word: &str) -> usize {
    hay.matches(word).count()
}

/// Whether a fact on a sheet is the value the subject's card shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FactState {
    current: bool,
    /// Appended to the fact line, for example ` [user]` or ` (beaten by ...)`.
    tag: String,
}

/// Per `(sheet, key)`.
pub(crate) type FactStates = HashMap<(String, String), FactState>;

/// The state of every `(sheet, key)` fact, from the subjects' cards.
pub(crate) fn fact_states(fb: &FactBase) -> FactStates {
    let mut states: HashMap<(String, String), FactState> = HashMap::new();
    // The current fact per (subject, key): its sheet.
    // The current fact per (subject, key): its sheet and its value text.
    let mut current: HashMap<(String, String), (String, String)> = HashMap::new();
    for summary in fb.subjects() {
        let Ok(card) = fb.card(&summary.subject) else {
            continue;
        };
        for f in &card.facts {
            let mut tag = level_note_tag(f.level, None);
            if f.disputed {
                tag.push_str(" DISPUTED");
                // The competing values are open too, not replaced.
                for c in &f.competing {
                    states
                        .entry((c.sheet.clone(), f.key.clone()))
                        .or_insert(FactState {
                            current: false,
                            tag: format!(" DISPUTED (the card shows {})", f.sheet),
                        });
                }
            }
            states.insert(
                (f.sheet.clone(), f.key.clone()),
                FactState { current: true, tag },
            );
            current.insert(
                (card.subject.clone(), f.key.clone()),
                (
                    f.sheet.clone(),
                    value_with_unit(&f.value, f.unit.as_deref()),
                ),
            );
        }
    }
    // Values a higher level beat: the loser in `b`, the winner in `a`.
    for f in fb.check().findings {
        if f.kind != FindingKind::LevelResolved {
            continue;
        }
        let (Some(key), Some(a), Some(b)) = (f.key, f.a, f.b) else {
            continue;
        };
        states.entry((b.sheet, key)).or_insert(FactState {
            current: false,
            tag: format!(
                "{} (beaten by {} {})",
                level_note_tag(b.level, None),
                a.level,
                value_with_unit(&a.value, a.unit.as_deref())
            ),
        });
    }
    // Sheets in time order: document date, then id.
    let order: HashMap<&str, (Option<chrono::NaiveDate>, &str)> = fb
        .sheets()
        .iter()
        .map(|s| (s.id.as_str(), (s.doc_date, s.id.as_str())))
        .collect();
    // Cards and findings name a fact by its canonical key; a sheet may write
    // an alias. The result is keyed by the key as written.
    let mut types: HashMap<&str, Option<String>> = HashMap::new();
    for s in fb.sheets() {
        types
            .entry(s.subject.as_str())
            .or_insert_with(|| fb.subject_type(&s.subject));
    }
    let mut out: HashMap<(String, String), FactState> = HashMap::new();
    for s in fb.sheets() {
        let stype = types.get(s.subject.as_str()).cloned().flatten();
        for f in &s.facts {
            let canonical = fb.vocabulary().canonical_key(&f.key, stype.as_deref());
            let k = (s.id.clone(), canonical.clone());
            if let Some(st) = states.get(&k) {
                out.insert((s.id.clone(), f.key.clone()), st.clone());
                continue;
            }
            let mut now = false;
            let tag = if s.status == Some(Status::Superseded) {
                " [superseded]".to_string()
            } else {
                match current.get(&(s.subject.clone(), canonical)) {
                    Some((other, _)) if other == &s.id => " (not current)".to_string(),
                    // The same value on another sheet: still the value.
                    Some((other, value))
                        if *value == value_with_unit(&f.value, f.unit.as_deref()) =>
                    {
                        now = true;
                        format!(" (same value as {other})")
                    }
                    // Only a newer sheet replaces a value.
                    Some((other, _)) if order.get(other.as_str()) > order.get(s.id.as_str()) => {
                        format!(" (replaced by {other})")
                    }
                    // A newer `unknown` does not erase an older known value.
                    Some((other, _)) if f.value.is_unknown() => {
                        format!(" (the card keeps the value from {other})")
                    }
                    Some((other, _)) => format!(" (not current; the card shows {other})"),
                    None => " (not current)".to_string(),
                }
            };
            let state = FactState { current: now, tag };
            states.insert(k, state.clone());
            out.insert((s.id.clone(), f.key.clone()), state);
        }
    }
    out
}

/// One searchable line of a sheet.
struct Line {
    searched: String,
    shown: String,
    current: bool,
    /// A fact whose value is `unknown`.
    unknown: bool,
}

/// The lines of a sheet, most specific first: facts, refs, deadlines,
/// `title (counterparty)`, body lines. The subject key is searched with the
/// title line but not shown: the hit line names it already.
fn sheet_lines(s: &Sheet, states: &HashMap<(String, String), FactState>) -> Vec<Line> {
    let superseded = s.status == Some(Status::Superseded);
    let mut lines = Vec::new();
    for f in &s.facts {
        let unit = f
            .unit
            .as_deref()
            .map(|u| format!(" {u}"))
            .unwrap_or_default();
        let note = f
            .note
            .as_deref()
            .map(|n| format!(" ({n})"))
            .unwrap_or_default();
        let text = format!("{} = {}{unit}{note}", f.key, f.value);
        let state = states.get(&(s.id.clone(), f.key.clone()));
        let tag = state.map(|st| st.tag.as_str()).unwrap_or_default();
        lines.push(Line {
            shown: format!("{}{tag}", short(&text, SNIPPET_CHARS)),
            searched: text,
            current: state.is_some_and(|st| st.current) && !superseded,
            unknown: f.value.is_unknown(),
        });
    }
    let plain = |text: String| Line {
        shown: short(&text, SNIPPET_CHARS),
        searched: text,
        current: !superseded,
        unknown: false,
    };
    for (k, v) in &s.refs {
        lines.push(plain(format!("{k} = {v}")));
    }
    for d in &s.deadlines {
        let action = d
            .action
            .as_deref()
            .map(|a| format!(" - {a}"))
            .unwrap_or_default();
        lines.push(plain(format!("{} {}{action}", d.date, d.what)));
    }
    let title = format!("{} ({})", s.title, s.counterparty);
    lines.push(Line {
        searched: format!("{title} {}", s.subject),
        shown: short(&title, SNIPPET_CHARS),
        current: !superseded,
        unknown: false,
    });
    for part in s.body.split(['\n', '\r']).filter(|l| !l.trim().is_empty()) {
        lines.push(plain(part.trim().to_string()));
    }
    lines
}

fn sheet_hit(
    s: &Sheet,
    states: &HashMap<(String, String), FactState>,
    words: &[String],
) -> Option<Hit> {
    let lines = sheet_lines(s, states);
    let folded: Vec<String> = lines.iter().map(|l| fold(&l.searched)).collect();
    let all = folded.join("\n");
    if !words.iter().all(|w| all.contains(w.as_str())) {
        return None;
    }
    let hits = words.iter().map(|w| count(&all, w)).sum();
    // The line that holds the most query words; a current one, then the
    // earliest, on a tie.
    let best = folded
        .iter()
        .enumerate()
        .max_by_key(|(i, l)| {
            (
                words.iter().filter(|w| l.contains(w.as_str())).count(),
                lines.get(*i).is_some_and(|x| x.current),
                std::cmp::Reverse(*i),
            )
        })
        .map_or(0, |(i, _)| i);
    let (shown, current) = lines
        .get(best)
        .map_or((short(&s.title, SNIPPET_CHARS), true), |l| {
            (l.shown.clone(), l.current)
        });
    let mut snippet = shown;
    if !s.reviewed.is_reviewed() {
        snippet.push_str(" [UNREVIEWED]");
    }
    Some(Hit {
        group: "sheets",
        score: 0.0,
        kind: "sheet",
        origin: "sheet",
        name: s.subject.clone(),
        subjects: Vec::new(),
        sheet: Some(s.id.clone()),
        date: s.doc_date.map(|d| d.to_string()),
        hits,
        snippet,
        current,
        unknown: lines.get(best).is_some_and(|l| l.unknown),
        exact: false,
    })
}

/// Bookings grouped by payee name as exported.
///
/// "One item" on the bank side is one booking: all query words must occur in
/// the booking's payee, purpose, category and subcategory taken together, so
/// "mueller miete" finds the rent booked to Mueller. A single booking, not
/// the whole payee group, because a group of years of bookings would match
/// almost any pair of words spread over unrelated bookings. Matching
/// bookings are then grouped by payee to keep the answer compact.
///
/// A payee whose name alone holds every word is an exact payee hit over all
/// its bookings. Any other payee with matching bookings (also bookings
/// without a payee, shown as `(no payee)`) is a purpose hit over the
/// matching ones: it names the field that matched, the latest matching text,
/// the count, the date range and the sum. The score is BM25 over the payees
/// with their bookings; an exact payee hit ranks ahead of a purpose hit
/// whatever the score ([`rank_group`]).
fn payee_hits(txns: &[Transaction], words: &[String], terms: &[String]) -> Vec<Hit> {
    let mut by_payee: BTreeMap<&str, Vec<&Transaction>> = BTreeMap::new();
    for t in txns {
        by_payee.entry(t.payee.as_str()).or_default().push(t);
    }
    // Every payee with its bookings is a document of the bank group.
    let corpus = Corpus::new(
        by_payee
            .iter()
            .map(|(p, list)| tokens(&payee_text(p, list)))
            .collect(),
        terms,
    );
    by_payee
        .into_iter()
        .enumerate()
        .filter_map(|(k, (payee, list))| {
            payee_hit(payee, &list, words).map(|mut h| {
                h.score = corpus.score(k);
                h
            })
        })
        .collect()
}

/// The hit of one payee and its bookings, when any matches.
fn payee_hit(payee: &str, list: &[&Transaction], words: &[String]) -> Option<Hit> {
    let folded = fold(payee);
    let nameless = payee.trim().is_empty();
    if !nameless && words.iter().all(|w| folded.contains(w.as_str())) {
        let last = list
            .iter()
            .max_by_key(|t| (t.booking_date, t.id.as_str()))?;
        return Some(Hit {
            group: "bank",
            score: 0.0,
            kind: "payee",
            origin: "bank",
            name: one_line(payee),
            subjects: Vec::new(),
            sheet: None,
            date: Some(last.booking_date.to_string()),
            hits: words.len(),
            snippet: format!(
                "{} bookings, last {} {} {}",
                list.len(),
                last.booking_date,
                money(last.amount_minor),
                last.currency
            ),
            current: true,
            unknown: false,
            exact: true,
        });
    }
    let name = if nameless {
        "(no payee)".to_string()
    } else {
        one_line(payee)
    };
    purpose_hit(name, &folded, list, words)
}

/// A booking that matched, and through which fields.
struct Matched<'a> {
    t: &'a Transaction,
    purpose: bool,
    category: bool,
}

/// The booking's matching state, or `None` when a query word occurs in none
/// of its fields. A word has no whitespace, so it cannot span two fields:
/// each field is checked on its own.
fn match_booking<'a>(t: &'a Transaction, payee: &str, words: &[String]) -> Option<Matched<'a>> {
    let purpose = t.purpose.as_deref().map(fold).unwrap_or_default();
    let category = match (t.category.as_deref(), t.subcategory.as_deref()) {
        (None, None) => String::new(),
        (c, s) => fold(&format!(
            "{} {}",
            c.unwrap_or_default(),
            s.unwrap_or_default()
        )),
    };
    let mut in_purpose = false;
    let mut in_category = false;
    for w in words {
        let w = w.as_str();
        if payee.contains(w) {
            continue;
        }
        if purpose.contains(w) {
            in_purpose = true;
        } else if category.contains(w) {
            in_category = true;
        } else {
            return None;
        }
    }
    // A word found in the payee as well as in a side field still counts as
    // a match through that field.
    in_purpose |= words.iter().any(|w| purpose.contains(w.as_str()));
    in_category |= words.iter().any(|w| category.contains(w.as_str()));
    Some(Matched {
        t,
        purpose: in_purpose,
        category: in_category,
    })
}

/// A payee group matched through its bookings' purpose or category.
fn purpose_hit(
    name: String,
    folded_payee: &str,
    list: &[&Transaction],
    words: &[String],
) -> Option<Hit> {
    let mut matching: Vec<Matched<'_>> = list
        .iter()
        .filter_map(|t| match_booking(t, folded_payee, words))
        .collect();
    matching.sort_by(|a, b| (b.t.booking_date, &b.t.id).cmp(&(a.t.booking_date, &a.t.id)));
    let newest = matching.first()?.t;
    let oldest = matching
        .last()
        .map_or(newest.booking_date, |m| m.t.booking_date);
    let by_purpose = matching.iter().find(|m| m.purpose);
    let by_category = matching.iter().any(|m| m.category);
    let (field, sample) = match (by_purpose, by_category) {
        (Some(m), true) => ("purpose and category", m.t.purpose.clone()),
        (Some(m), false) => ("purpose", m.t.purpose.clone()),
        (None, _) => (
            "category",
            Some(
                [newest.category.as_deref(), newest.subcategory.as_deref()]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" / "),
            ),
        ),
    };
    let sample = sample
        .map(|s| short(&s, SAMPLE_CHARS))
        .filter(|s| !s.is_empty())
        .map(|s| format!(" (latest {s:?})"))
        .unwrap_or_default();
    // Debits and credits are never netted: both are shown when both occur.
    let mut sums: BTreeMap<&str, (i64, i64)> = BTreeMap::new();
    for m in &matching {
        let e = sums.entry(m.t.currency.as_str()).or_default();
        if m.t.amount_minor < 0 {
            e.0 += m.t.amount_minor;
        } else {
            e.1 += m.t.amount_minor;
        }
    }
    let both = sums.values().any(|(d, c)| *d != 0 && *c != 0);
    let sum = sums
        .iter()
        .map(|(cur, (d, c))| {
            if both {
                format!("debits {} {cur}, credits {} {cur}", money(*d), money(*c))
            } else {
                format!("{} {cur}", money(d + c))
            }
        })
        .collect::<Vec<_>>()
        .join("; ");
    let range = if oldest == newest.booking_date {
        oldest.to_string()
    } else {
        format!("{oldest} to {}", newest.booking_date)
    };
    Some(Hit {
        group: "bank",
        score: 0.0,
        kind: "payee",
        origin: "bank",
        name,
        subjects: Vec::new(),
        sheet: None,
        date: Some(newest.booking_date.to_string()),
        hits: words.len(),
        snippet: format!(
            "{} via {field}{sample}, {range}, sum {sum}",
            plural_bookings(matching.len())
        ),
        current: true,
        unknown: false,
        exact: false,
    })
}

fn plural_bookings(n: usize) -> String {
    if n == 1 {
        "1 booking matches".to_string()
    } else {
        format!("{n} bookings match")
    }
}

/// The index side of a search: the entries and how each compares with its
/// file (asked only for entries that match).
pub(crate) struct IndexInput<'a> {
    pub index: &'a IndexBase,
    pub mark: &'a dyn Fn(&Entry) -> EntryMark,
}

/// The checked value of `(subject, key)` on the subject's card, the key
/// read through the vocabulary's aliases; `None` when no sheet gives it.
struct CheckedValues<'a> {
    fb: &'a FactBase,
    cards: HashMap<String, Option<SubjectCard>>,
}

impl CheckedValues<'_> {
    fn get(&mut self, subject: &str, key: &str) -> Option<&CardFact> {
        let fb = self.fb;
        let card = self
            .cards
            .entry(subject.to_string())
            .or_insert_with(|| fb.card(subject).ok().filter(|c| !c.sheets.is_empty()))
            .as_ref()?;
        let canonical = fb
            .vocabulary()
            .canonical_key(key, card.subject_type.as_deref());
        card.facts.iter().find(|f| f.key == canonical)
    }
}

/// The lines of an index entry, most specific first: facts (each read
/// against the checked card: `(same value as <sheet>)`, or `(differs from
/// the checked <value> in <sheet>)` and not current), deadlines, `title
/// (kind)` searched with the path and the subjects, the summary and body
/// lines. A stale, gone or out-of-scope entry has no current line.
fn entry_lines(e: &Entry, mark: EntryMark, checked: &mut CheckedValues<'_>) -> Vec<Line> {
    let fresh = mark == EntryMark::Current;
    let mut lines = Vec::new();
    let vocab = checked.fb.vocabulary();
    for f in &e.facts {
        let fact = &f.fact;
        let unit = fact
            .unit
            .as_deref()
            .map(|u| format!(" {u}"))
            .unwrap_or_default();
        let at = f
            .location
            .as_deref()
            .map(|w| format!(" (where: {})", short(w, WHERE_CHARS)))
            .unwrap_or_default();
        let text = format!("{} = {}{unit}", fact.key, fact.value);
        let mut current = fresh;
        let tag = match f.subject.as_deref().and_then(|s| checked.get(s, &fact.key)) {
            Some(c) if fact.value.is_unknown() || c.value.is_unknown() => String::new(),
            Some(c) => {
                let how = compare(
                    vocab.key(&c.key),
                    &fact.value,
                    fact.unit.as_deref(),
                    &c.value,
                    c.unit.as_deref(),
                );
                if how.same_value() {
                    format!(" (same value as {})", c.sheet)
                } else if how.agrees() {
                    format!(" (other words than in {})", c.sheet)
                } else {
                    current = false;
                    format!(
                        " (differs from the checked {} in {})",
                        value_with_unit(&c.value, c.unit.as_deref()),
                        c.sheet
                    )
                }
            }
            None => String::new(),
        };
        let level = level_note_tag(fact.level, None);
        lines.push(Line {
            shown: format!("{}{level}{at}{tag}", short(&text, SNIPPET_CHARS)),
            searched: format!(
                "{text} {} {}",
                fact.note.as_deref().unwrap_or_default(),
                f.location.as_deref().unwrap_or_default()
            ),
            current,
            unknown: fact.value.is_unknown(),
        });
    }
    let plain = |text: String| Line {
        shown: short(&text, SNIPPET_CHARS),
        searched: text,
        current: fresh,
        unknown: false,
    };
    for d in &e.deadlines {
        let action = d
            .deadline
            .action
            .as_deref()
            .map(|a| format!(" - {a}"))
            .unwrap_or_default();
        lines.push(plain(format!(
            "{} {}{action}",
            d.deadline.date, d.deadline.what
        )));
    }
    let subjects: Vec<&str> = e.all_subjects().into_iter().collect();
    lines.push(Line {
        searched: format!("{} {} {} {}", e.title, e.kind, e.path, subjects.join(" ")),
        shown: short(&format!("{} ({})", e.title, e.kind), SNIPPET_CHARS),
        current: fresh,
        unknown: false,
    });
    for part in e
        .summary
        .split(['\n', '\r'])
        .chain(e.body.split(['\n', '\r']))
        .filter(|l| !l.trim().is_empty())
    {
        lines.push(plain(part.trim().to_string()));
    }
    lines
}

fn entry_hit(
    e: &Entry,
    mark: &dyn Fn(&Entry) -> EntryMark,
    checked: &mut CheckedValues<'_>,
    words: &[String],
) -> Option<Hit> {
    // A cheap test first: the marks read the file system.
    if !holds_all(&fold(&entry_text(e)), words) {
        return None;
    }
    entry_hit_checked(e, mark, checked, words)
}

/// True when the folded text holds every query word ([`query_words`]): how
/// every group decides what matches (a folded substring, so a word inside
/// a compound or an account number typed without spaces is found). The
/// tokens of [`crate::rank`] only order. A pure decision.
pub(crate) fn holds_all(folded: &str, words: &[String]) -> bool {
    !words.is_empty() && words.iter().all(|w| folded.contains(w.as_str()))
}

/// Every searched field of an index entry, as one text.
fn entry_text(e: &Entry) -> String {
    format!(
        "{} {} {} {} {} {} {}",
        e.path,
        e.title,
        e.kind,
        e.summary,
        e.body,
        e.all_subjects().into_iter().collect::<Vec<_>>().join(" "),
        e.facts
            .iter()
            .map(|f| format!(
                "{} {} {} {} {}",
                f.fact.key,
                f.fact.value,
                f.fact.unit.as_deref().unwrap_or_default(),
                f.fact.note.as_deref().unwrap_or_default(),
                f.location.as_deref().unwrap_or_default()
            ))
            .chain(e.deadlines.iter().map(|d| format!(
                "{} {} {}",
                d.deadline.date,
                d.deadline.what,
                d.deadline.action.as_deref().unwrap_or_default()
            )))
            .collect::<Vec<_>>()
            .join(" ")
    )
}

/// [`entry_hit`] after the cheap test.
fn entry_hit_checked(
    e: &Entry,
    mark: &dyn Fn(&Entry) -> EntryMark,
    checked: &mut CheckedValues<'_>,
    words: &[String],
) -> Option<Hit> {
    let m = mark(e);
    let lines = entry_lines(e, m, checked);
    let folded: Vec<String> = lines.iter().map(|l| fold(&l.searched)).collect();
    let all = folded.join("\n");
    if !words.iter().all(|w| all.contains(w.as_str())) {
        return None;
    }
    let hits = words.iter().map(|w| count(&all, w)).sum();
    let best = folded
        .iter()
        .enumerate()
        .max_by_key(|(i, l)| {
            (
                words.iter().filter(|w| l.contains(w.as_str())).count(),
                lines.get(*i).is_some_and(|x| x.current),
                std::cmp::Reverse(*i),
            )
        })
        .map_or(0, |(i, _)| i);
    let (shown, current) = lines.get(best).map_or(
        (short(&e.title, SNIPPET_CHARS), m == EntryMark::Current),
        |l| (l.shown.clone(), l.current),
    );
    let mut snippet = shown;
    if m != EntryMark::Current {
        let _ = std::fmt::Write::write_fmt(&mut snippet, format_args!(" [{}]", m.as_str()));
    }
    Some(Hit {
        group: "index",
        score: 0.0,
        kind: "file",
        origin: "index",
        name: e.path.clone(),
        subjects: e.all_subjects().into_iter().map(str::to_string).collect(),
        sheet: None,
        date: e.doc_date.map(|d| d.to_string()),
        hits,
        snippet,
        current,
        unknown: lines.get(best).is_some_and(|l| l.unknown),
        exact: false,
    })
}

/// Ranked hits over sheets and bookings, at most `limit`, and the total
/// number of matching items.
#[cfg(test)]
pub(crate) fn search(
    fb: &FactBase,
    txns: &[Transaction],
    words: &[String],
    limit: usize,
) -> (Vec<Hit>, usize) {
    search_all(fb, txns, None, words, limit)
}

/// Ranked hits over sheets, bookings and index entries (`index`), at most
/// `limit`, and the total number of matching items. Index hits rank with
/// the others; on a full tie they come after sheets and payees.
#[cfg(test)]
pub(crate) fn search_all(
    fb: &FactBase,
    txns: &[Transaction],
    index: Option<IndexInput<'_>>,
    words: &[String],
    limit: usize,
) -> (Vec<Hit>, usize) {
    let groups = search_groups(fb, &fact_states(fb), txns, index.as_ref(), words);
    let total = groups.iter().map(Vec::len).sum();
    (take_in_turn(groups, limit), total)
}

/// Every hit for one wording: sheets, payees and index entries, each group
/// ranked. `states` ([`fact_states`]) serves all wordings of a question.
pub(crate) fn search_groups(
    fb: &FactBase,
    states: &FactStates,
    txns: &[Transaction],
    index: Option<&IndexInput<'_>>,
    words: &[String],
) -> [Vec<Hit>; 3] {
    if words.is_empty() {
        return [Vec::new(), Vec::new(), Vec::new()];
    }
    let terms = query_terms(&words.join(" "));
    // Sheets: every sheet is a document of the group; what matches is
    // decided as before, the score only orders.
    let sheets = fb.sheets();
    let corpus = Corpus::new(
        sheets
            .iter()
            .map(|s| tokens(&sheet_text(s, states)))
            .collect(),
        &terms,
    );
    let mut sheet_hits: Vec<Hit> = Vec::new();
    for (i, s) in sheets.iter().enumerate() {
        if let Some(mut h) = sheet_hit(s, states, words) {
            h.score = corpus.score(i);
            sheet_hits.push(h);
        }
    }
    let mut bank_hits = payee_hits(txns, words, &terms);
    let mut index_hits: Vec<Hit> = Vec::new();
    if let Some(i) = index {
        let mut checked = CheckedValues {
            fb,
            cards: HashMap::new(),
        };
        let entries = i.index.entries();
        let corpus = Corpus::new(
            entries.iter().map(|e| tokens(&entry_text(e))).collect(),
            &terms,
        );
        for (k, e) in entries.iter().enumerate() {
            if let Some(mut h) = entry_hit(e, i.mark, &mut checked, words) {
                h.score = corpus.score(k);
                index_hits.push(h);
            }
        }
    }
    for g in [&mut sheet_hits, &mut bank_hits, &mut index_hits] {
        rank_group(g);
    }
    [sheet_hits, bank_hits, index_hits]
}

/// What several wordings found, as one list: the first of each, then the
/// second of each, and what `key` says is the same once.
pub(crate) fn fuse<T>(lists: Vec<Vec<T>>, key: impl Fn(&T) -> String) -> Vec<T> {
    let mut seen = std::collections::HashSet::new();
    let mut lists: Vec<_> = lists.into_iter().map(Vec::into_iter).collect();
    let mut out = Vec::new();
    loop {
        let row: Vec<T> = lists.iter_mut().filter_map(Iterator::next).collect();
        if row.is_empty() {
            return out;
        }
        out.extend(row.into_iter().filter(|x| seen.insert(key(x))));
    }
}

/// Order one group: current hits first (a value that is not current, a
/// superseded sheet, a stale entry last), an exact payee hit ahead of a
/// purpose hit, then the BM25 score, then the date (newest first), then the
/// name and the sheet id.
fn rank_group(hits: &mut [Hit]) {
    hits.sort_by(|a, b| {
        b.current
            .cmp(&a.current)
            .then_with(|| b.exact.cmp(&a.exact))
            .then_with(|| b.score.total_cmp(&a.score))
            .then_with(|| b.date.cmp(&a.date))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.sheet.cmp(&b.sheet))
    });
}

/// At most `limit` hits, taken from the groups in turn (the best of each,
/// then the second of each, ...), shown group by group in the order given:
/// a large group never hides the best hit of another. A pure decision.
pub(crate) fn take_in_turn<const N: usize>(groups: [Vec<Hit>; N], limit: usize) -> Vec<Hit> {
    let mut take = [0usize; N];
    let mut left = limit;
    while left > 0 {
        let mut any = false;
        for (g, n) in groups.iter().zip(take.iter_mut()) {
            if left > 0 && *n < g.len() {
                *n += 1;
                left -= 1;
                any = true;
            }
        }
        if !any {
            break;
        }
    }
    groups
        .into_iter()
        .zip(take)
        .flat_map(|(g, n)| g.into_iter().take(n))
        .collect()
}

/// Every searched line of a sheet, as one text.
fn sheet_text(s: &Sheet, states: &HashMap<(String, String), FactState>) -> String {
    sheet_lines(s, states)
        .into_iter()
        .map(|l| l.searched)
        .collect::<Vec<_>>()
        .join("\n")
}

/// The searched fields of a payee's bookings, as one text: the name, then
/// each booking's purpose, category and subcategory.
fn payee_text(payee: &str, list: &[&Transaction]) -> String {
    let mut s = payee.to_string();
    for t in list {
        for f in [
            t.purpose.as_deref(),
            t.category.as_deref(),
            t.subcategory.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            s.push(' ');
            s.push_str(f);
        }
    }
    s
}

/// A score as JSON: three decimals.
fn score3<S: serde::Serializer>(s: &f64, ser: S) -> Result<S::Ok, S::Error> {
    ser.serialize_f64(shown_score(*s))
}

/// The longest quote or message text shown in a hit line.
const CHAT_CHARS: usize = 160;

/// A recorded decision that matches: current, or a proposal waiting for the
/// person.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct DecisionHit {
    pub group: &'static str,
    pub id: String,
    pub area: String,
    pub topic: String,
    pub kind: String,
    /// `current` or `proposed`.
    pub state: String,
    /// The day of the statement (else of the record).
    pub date: Option<String>,
    pub quote: String,
    /// The reading session's summary.
    pub text: String,
    pub session: String,
    pub position: usize,
    /// What to ask the person before relying on it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<String>,
    #[serde(serialize_with = "score3")]
    pub score: f64,
}

impl DecisionHit {
    /// `decision <id> [area] topic, date: "quote" (session s, message n)`, a
    /// proposal marked. The id is what a project is set up from.
    pub(crate) fn render_line(&self) -> String {
        format!(
            "decision {} [{}] {}, {}: \"{}\" (session {}, message {}){}{}",
            one_line(&self.id),
            one_line(&self.area),
            one_line(&self.topic),
            self.date.as_deref().unwrap_or("undated"),
            short(&self.quote, CHAT_CHARS),
            one_line(&self.session),
            self.position,
            if self.state == "proposed" {
                " [proposal, waiting for the person]"
            } else {
                ""
            },
            self.review
                .as_ref()
                .map_or(String::new(), |r| format!(" [{r}]"))
        )
    }
}

/// The current and proposed records whose area, topic, summary or quote
/// hold every query word ([`holds_all`], as every group matches), ranked by
/// BM25 over those records: current first, then score, date (newest
/// first), id.
pub(crate) fn decision_hits(
    records: &[europenny_sessions::Record],
    words: &[String],
) -> Vec<DecisionHit> {
    let terms = query_terms(&words.join(" "));
    let text =
        |r: &europenny_sessions::Record| format!("{} {} {} {}", r.area, r.topic, r.text, r.quote);
    use europenny_sessions::RecordState;
    let live: Vec<&europenny_sessions::Record> = records
        .iter()
        .filter(|r| matches!(r.state, RecordState::Current | RecordState::Proposed))
        .collect();
    let corpus = Corpus::new(live.iter().map(|r| tokens(&text(r))).collect(), &terms);
    let mut out: Vec<DecisionHit> = live
        .iter()
        .enumerate()
        .filter(|(_, r)| holds_all(&fold(&text(r)), words))
        .map(|(i, r)| DecisionHit {
            group: "decisions",
            id: r.id.clone(),
            area: r.area.clone(),
            topic: r.topic.clone(),
            kind: r.kind.as_str().to_string(),
            state: r.state.as_str().to_string(),
            date: r
                .stated
                .as_deref()
                .unwrap_or(&r.recorded)
                .get(..10)
                .map(str::to_string),
            quote: r.quote.clone(),
            text: r.text.clone(),
            session: r.session.clone(),
            position: r.position,
            review: r.review.clone(),
            score: corpus.score(i),
        })
        .collect();
    out.sort_by(|a, b| {
        (a.state != "current")
            .cmp(&(b.state != "current"))
            .then_with(|| b.score.total_cmp(&a.score))
            .then_with(|| b.date.cmp(&a.date))
            .then_with(|| a.id.cmp(&b.id))
    });
    out
}

/// A typed message of the person from the tool's archive that matches.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct ChatHit {
    pub group: &'static str,
    pub session: String,
    pub position: usize,
    pub date: Option<String>,
    /// The words around the first match, shortened.
    pub snippet: String,
    #[serde(serialize_with = "score3")]
    pub score: f64,
}

impl ChatHit {
    /// `chat <session> message <n>, <date>: <snippet>`.
    pub(crate) fn render_line(&self) -> String {
        format!(
            "chat {} message {}, {}: {}",
            one_line(&self.session),
            self.position,
            self.date.as_deref().unwrap_or("undated"),
            self.snippet
        )
    }
}

/// The words of `text` from a little before the first word that holds a
/// query word, shortened.
fn around(text: &str, query: &[String]) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let first = words
        .iter()
        .position(|w| {
            let f = fold(w);
            query.iter().any(|q| f.contains(q.as_str()))
        })
        .unwrap_or(0);
    let from = first.saturating_sub(6);
    let body = words[from..].join(" ");
    let s = short(&body, CHAT_CHARS);
    if from > 0 { format!("...{s}") } else { s }
}

/// The person's archived typed messages that hold every query word
/// ([`holds_all`], as every group matches), ranked by BM25 over all
/// archived messages: score, then date (newest first), then session and
/// position.
pub(crate) fn chat_hits<'a>(
    chats: impl IntoIterator<Item = &'a europenny_sessions::ChatMessage>,
    words: &[String],
) -> Vec<ChatHit> {
    let terms = query_terms(&words.join(" "));
    // A message without own words (an image) is kept for its files only.
    let chats: Vec<&europenny_sessions::ChatMessage> =
        chats.into_iter().filter(|m| !m.text.is_empty()).collect();
    let corpus = Corpus::new(chats.iter().map(|m| tokens(&m.text)).collect(), &terms);
    let mut out: Vec<ChatHit> = chats
        .iter()
        .enumerate()
        .filter(|(_, m)| holds_all(&fold(&m.text), words))
        .map(|(i, m)| ChatHit {
            group: "chats",
            session: m.session.clone(),
            position: m.position,
            date: m
                .time
                .as_deref()
                .and_then(|t| t.get(..10))
                .map(str::to_string),
            snippet: around(&m.text, words),
            score: corpus.score(i),
        })
        .collect();
    out.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| b.date.cmp(&a.date))
            .then_with(|| a.session.cmp(&b.session))
            .then_with(|| a.position.cmp(&b.position))
    });
    out
}

impl Hit {
    /// One line: `sheet [subject] id: snippet`, `payee Name: snippet` or
    /// `index <path> [subjects]: snippet`.
    pub(crate) fn render_line(&self) -> String {
        match (&self.sheet, self.kind) {
            (Some(id), _) => format!("sheet [{}] {id}: {}", self.name, self.snippet),
            (None, "file") => {
                let subjects = if self.subjects.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", self.subjects.join(", "))
                };
                format!("index {}{subjects}: {}", self.name, self.snippet)
            }
            (None, _) => format!("payee {}: {}", self.name, self.snippet),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::BankState;
    use crate::context::testutil::*;

    fn data() -> (std::sync::Arc<crate::context::Facts>, Vec<Transaction>) {
        let env = env();
        let ctx = env.ctx();
        let fb = ctx.facts().unwrap();
        let BankState::Open(bank) = ctx.bank().unwrap() else {
            panic!("store expected");
        };
        (fb, bank.txns().to_vec())
    }

    #[test]
    fn all_words_must_match_in_one_item() {
        let (fb, txns) = data();
        let (hits, total) = search(&fb, &txns, &query_words("Leasing RATE"), 8);
        assert!(total >= 2);
        // A payee shows up only through bookings that hold both words.
        let payees: Vec<String> = hits
            .iter()
            .filter(|h| h.kind == "payee")
            .map(Hit::render_line)
            .collect();
        assert_eq!(
            payees,
            [
                "payee Beispiel Auto Leasing GmbH: 13 bookings match via purpose and category (latest \"Leasingrate Vertrag LV-4711/0815 11/2026\"), 2025-10-15 to 2026-11-16, sum -4061.85 EUR"
            ],
            "{hits:?}"
        );
        assert!(hits[0].snippet.starts_with("monthly_rate = "), "{hits:?}");
        let (hits, _) = search(&fb, &txns, &query_words("leasing nothinglikethis"), 8);
        assert!(hits.is_empty());
    }

    #[test]
    fn payees_are_found_with_counts() {
        let (fb, txns) = data();
        let (hits, _) = search(&fb, &txns, &query_words("fitness"), 8);
        let payee = hits.iter().find(|h| h.kind == "payee").unwrap();
        assert_eq!(payee.name, "Beispiel Fitness GmbH");
        assert!(
            payee
                .snippet
                .contains("bookings, last 2026-11-02 -49.90 EUR"),
            "{payee:?}"
        );
        assert!(
            payee
                .render_line()
                .starts_with("payee Beispiel Fitness GmbH: ")
        );
        let sheet = hits.iter().find(|h| h.kind == "sheet").unwrap();
        // The subject key matches, but the snippet shows title and counterparty.
        assert_eq!(sheet.snippet, "Gym membership (Beispiel Fitness GmbH)");
        assert!(sheet.render_line().starts_with(
            "sheet [gym-beispiel-fitness] 2025-09-20-beispiel-fitness-mitgliedschaft: "
        ));
    }

    #[test]
    fn ranking_by_group_then_score_and_limit() {
        let (fb, txns) = data();
        let (hits, total) = search(&fb, &txns, &query_words("beispiel"), 3);
        assert_eq!(hits.len(), 3);
        assert!(total > 3);
        // Shown group by group; within a group current first, then score.
        let order = |g: &str| ["sheets", "bank", "index"].iter().position(|x| *x == g);
        for w in hits.windows(2) {
            assert!(order(w[0].group) <= order(w[1].group), "{hits:?}");
            if w[0].group == w[1].group && w[0].current == w[1].current && w[0].exact == w[1].exact
            {
                assert!(w[0].score >= w[1].score, "{hits:?}");
            }
        }
        // A limit takes from every group in turn: a large group of sheets
        // does not hide the best payee.
        let (all, _) = search(&fb, &txns, &query_words("beispiel"), 100);
        if all.iter().any(|h| h.group == "bank") {
            assert!(hits.iter().any(|h| h.group == "bank"), "{hits:?}");
        }
        let (hits, total) = search(&fb, &txns, &[], 3);
        assert!(hits.is_empty() && total == 0);
    }

    /// Ranking changes the order only: the same query finds the same hits
    /// at any limit, and two runs give the same order.
    #[test]
    fn ranking_never_changes_what_matches() {
        let (fb, txns) = data();
        for q in ["beispiel", "leasing rate", "miete", "EUR"] {
            let (a, total) = search(&fb, &txns, &query_words(q), 1000);
            let (b, _) = search(&fb, &txns, &query_words(q), 1000);
            assert_eq!(a, b, "{q}");
            assert_eq!(a.len(), total, "{q}");
            let mut found: Vec<String> = a.iter().map(Hit::render_line).collect();
            // A smaller limit shows a part of the same hits.
            let (few, _) = search(&fb, &txns, &query_words(q), 2);
            assert!(few.iter().all(|h| a.contains(h)), "{q}");
            found.sort();
            found.dedup();
            assert_eq!(found.len(), a.len(), "{q}");
        }
    }

    fn hit(group: &'static str, name: &str, score: f64, date: &str) -> Hit {
        Hit {
            group,
            score,
            kind: "sheet",
            origin: "sheet",
            name: name.to_string(),
            subjects: Vec::new(),
            sheet: None,
            date: Some(date.to_string()),
            hits: 1,
            snippet: String::new(),
            current: true,
            unknown: false,
            exact: false,
        }
    }

    /// Ties go to the newer date, then to the smaller id; take_in_turn
    /// shares the limit.
    #[test]
    fn ties_break_by_date_then_id() {
        let mut g = vec![
            hit("sheets", "b", 1.0, "2026-01-01"),
            hit("sheets", "a", 1.0, "2026-01-01"),
            hit("sheets", "c", 1.0, "2026-05-01"),
            hit("sheets", "d", 2.0, "2025-01-01"),
        ];
        rank_group(&mut g);
        let names: Vec<&str> = g.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["d", "c", "a", "b"]);
        let bank = vec![hit("bank", "x", 0.5, "2026-01-01")];
        let index = vec![hit("index", "y", 0.1, "2026-01-01")];
        let shown = take_in_turn([g.clone(), bank.clone(), index.clone()], 3);
        let names: Vec<&str> = shown.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["d", "x", "y"]);
        let shown = take_in_turn([g, bank, Vec::new()], 4);
        let names: Vec<&str> = shown.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["d", "c", "a", "x"]);
        assert!(take_in_turn::<2>([Vec::new(), Vec::new()], 3).is_empty());
    }

    #[test]
    fn wordings_are_fused_by_rank_each_item_once() {
        let l = |x: &[&str]| x.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let all = fuse(vec![l(&["a", "b", "c"]), l(&["d", "a"])], String::clone);
        assert_eq!(all, ["a", "d", "b", "c"]);
        assert!(fuse(Vec::<Vec<String>>::new(), String::clone).is_empty());
    }

    /// The score and the group are in the JSON, three decimals.
    #[test]
    fn json_carries_score_and_group() {
        let v = serde_json::to_value(hit("index", "y", 1.23456, "2026-01-01")).unwrap();
        assert_eq!(v["group"], "index");
        assert_eq!(v["score"], 1.235);
    }

    fn record(
        id: &str,
        state: europenny_sessions::RecordState,
        topic: &str,
        quote: &str,
        stated: &str,
    ) -> europenny_sessions::Record {
        let mut r: europenny_sessions::Record = serde_json::from_value(serde_json::json!({
            "area": "wohnen", "topic": topic, "kind": "decision",
            "state": "current", "text": "Synthetic summary.", "quote": quote,
            "session": "s-1", "position": 3, "stated": stated,
            "recorded": "2026-12-01T10:00:00Z", "by": "full", "format": "origin"
        }))
        .unwrap();
        r.id = id.to_string();
        r.state = state;
        r
    }

    #[test]
    fn decisions_rank_current_first_and_mark_proposals() {
        use europenny_sessions::RecordState as S;
        let rs = vec![
            record(
                "d1",
                S::Current,
                "Mietvertrag",
                "Wir verlängern den Mietvertrag.",
                "2026-11-01",
            ),
            record(
                "d2",
                S::Proposed,
                "Kaution",
                "Die Kaution bleibt auf dem Konto.",
                "2026-12-01",
            ),
            record(
                "d3",
                S::Superseded,
                "Mietvertrag",
                "Wir kündigen den Mietvertrag.",
                "2026-10-01",
            ),
            record(
                "d4",
                S::Current,
                "Kautionskonto",
                "Kautionskonto bei der Bank.",
                "2026-09-01",
            ),
        ];
        // Umlauts fold both ways; a five-letter term finds the compound.
        let hits = decision_hits(&rs, &query_words("verlaengern"));
        assert_eq!(hits.len(), 1);
        assert!(hits[0].render_line().starts_with(
            "decision d1 [wohnen] Mietvertrag, 2026-11-01: \"Wir verlängern den Mietvertrag.\" (session s-1, message 3)"
        ), "{}", hits[0].render_line());
        let hits = decision_hits(&rs, &query_words("Kaution"));
        let ids: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(ids, ["d4", "d2"], "current first; superseded never");
        assert!(
            hits[1]
                .render_line()
                .ends_with("[proposal, waiting for the person]")
        );
        // What the person is to be asked first is in the line and in JSON.
        let mut lost = rs[0].clone();
        lost.review = Some(europenny_sessions::MESSAGE_GONE.into());
        let hits = decision_hits(&[lost], &query_words("verlaengern"));
        assert!(hits[0].render_line().contains("ask the person"));
        let json = serde_json::to_string(&hits).unwrap();
        assert!(json.contains("ask the person"), "{json}");
        // A word inside a compound is found, as in every group.
        let ids: Vec<String> = decision_hits(&rs, &query_words("vertrag"))
            .into_iter()
            .map(|h| h.id)
            .collect();
        assert_eq!(ids, ["d1"]);
        assert!(decision_hits(&rs, &query_words("zyxw")).is_empty());
    }

    #[test]
    fn chats_rank_by_score_and_show_the_words_around() {
        let m = |s: &str, p: usize, t: &str, text: &str| europenny_sessions::ChatMessage {
            session: s.to_string(),
            position: p,
            time: Some(t.to_string()),
            text: text.to_string(),
            ..Default::default()
        };
        let chats = vec![
            m(
                "s-a",
                1,
                "2026-11-01T09:00:00Z",
                "eins zwei drei vier fünf sechs sieben acht neun zehn elf Kündigung jetzt",
            ),
            m("s-b", 2, "2026-12-01T09:00:00Z", "Kündigung Kündigung"),
            m("s-c", 3, "2026-12-02T09:00:00Z", "nichts davon"),
        ];
        let hits = chat_hits(&chats, &query_words("kuendigung"));
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].session, "s-b");
        assert_eq!(
            hits[1].render_line(),
            "chat s-a message 1, 2026-11-01: ...sechs sieben acht neun zehn elf Kündigung jetzt"
        );
        assert_eq!(hits[0].group, "chats");
    }

    /// Chats match as the papers do: a folded substring, so a word inside a
    /// compound and a fragment of an account number typed without spaces
    /// are found.
    #[test]
    fn chats_match_inside_compounds_and_numbers() {
        let m = |p: usize, text: &str| europenny_sessions::ChatMessage {
            session: "s-z".to_string(),
            position: p,
            time: None,
            text: text.to_string(),
            ..Default::default()
        };
        let chats = vec![
            m(1, "Die Hausratversicherung kündigen wir."),
            m(2, "Die Kaltmiete steigt."),
            m(3, "Überweisung an DE00123456780000000001."),
        ];
        for (q, p) in [
            ("versicherung", 1),
            ("miete", 2),
            ("12345678", 3),
            ("UEBERWEISUNG", 3),
        ] {
            let hits = chat_hits(&chats, &query_words(q));
            assert_eq!(hits.len(), 1, "{q}");
            assert_eq!(hits[0].position, p, "{q}");
        }
        assert!(chat_hits(&chats, &[]).is_empty());
        assert!(holds_all("abc", &query_words("b")));
        assert!(!holds_all("abc", &[]));
    }

    #[test]
    fn body_text_and_unreviewed_flag() {
        let (fb, txns) = data();
        let (hits, _) = search(&fb, &txns, &query_words("counts in the check"), 8);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].snippet.ends_with("[UNREVIEWED]"), "{hits:?}");
        assert_eq!(hits[0].name, "rent-musterstr-5");
    }

    #[test]
    fn values_that_are_not_current_say_so_and_rank_last() {
        let (fb, txns) = data();
        let (hits, _) = search(&fb, &txns, &query_words("utilities_advance"), 8);
        let lines: Vec<String> = hits.iter().map(Hit::render_line).collect();
        eprintln!("{lines:#?}");
        assert_eq!(hits.len(), 2, "{lines:?}");
        // The current value first, with its sheet still unreviewed.
        assert!(hits[0].current);
        assert_eq!(
            hits[0].snippet, "utilities_advance = 195.00 EUR [UNREVIEWED]",
            "{lines:?}"
        );
        // The person's note that the letter beat: marked and ranked last.
        assert!(!hits[1].current);
        assert_eq!(
            hits[1].snippet,
            "utilities_advance = 180.00 EUR (Remembered from the viewing) [user] (beaten by document 195.00 EUR)",
            "{lines:?}"
        );
        // A superseded sheet.
        let (hits, _) = search(&fb, &txns, &query_words("premium_monthly"), 8);
        let antrag = hits
            .iter()
            .find(|h| h.sheet.as_deref() == Some("2026-01-10-muster-versicherung-antrag"))
            .unwrap();
        assert!(!antrag.current, "{hits:?}");
        assert!(antrag.snippet.contains(" [superseded]"), "{hits:?}");
        assert!(hits.last() == Some(antrag), "{hits:?}");
        // The disputed lease rate carries the tag.
        let (hits, _) = search(&fb, &txns, &query_words("monthly_rate 512"), 8);
        assert!(
            hits.iter().any(|h| h.snippet.contains(" DISPUTED")),
            "{hits:?}"
        );
    }

    fn sheet_with(body: &str, title: &str) -> Sheet {
        let fb = data().0;
        let mut s = fb.sheets()[0].clone();
        s.id = "2026-05-01-x-umlaut".into();
        s.subject = "umlaut".into();
        s.title = title.into();
        s.body = body.into();
        s.facts.clear();
        s
    }

    /// A sheet of subject `water` dated `date` with one fact `fee`.
    fn dated_sheet(date: &str, value: europenny_facts::Value) -> Sheet {
        let mut s = sheet_with("", "Water");
        s.id = format!("{date}-water");
        s.subject = "water".into();
        s.doc_date = europenny_facts::parse_iso_date(date);
        s.status = Some(Status::Open);
        s.facts = vec![europenny_facts::Fact {
            key: "fee".into(),
            unit: (!value.is_unknown()).then(|| "EUR".to_string()),
            value,
            level: europenny_facts::Level::Document,
            note: None,
            scope: None,
        }];
        s
    }

    #[test]
    fn replaced_by_names_the_newer_sheet() {
        use europenny_facts::Value;
        let num = |v: &str| Value::Number(v.parse().unwrap());
        // A newer sheet that supersedes the older one replaces its value:
        // the older hit names the newer sheet.
        let mut newer = dated_sheet("2026-06-10", num("12"));
        newer.supersedes = vec!["2026-01-10-water".into()];
        let fb = FactBase::from_sheets(vec![dated_sheet("2026-01-10", num("10")), newer], vec![]);
        let (hits, _) = search(&fb, &[], &query_words("fee"), 8);
        let lines: Vec<String> = hits.iter().map(Hit::render_line).collect();
        assert_eq!(
            lines,
            [
                "sheet [water] 2026-06-10-water: fee = 12 EUR",
                "sheet [water] 2026-01-10-water: fee = 10 EUR (replaced by 2026-06-10-water)",
            ],
            "{lines:#?}"
        );
        // Without supersession the two values are disputed, not replaced.
        let fb = FactBase::from_sheets(
            vec![
                dated_sheet("2026-01-10", num("10")),
                dated_sheet("2026-06-10", num("12")),
            ],
            vec![],
        );
        let (hits, _) = search(&fb, &[], &query_words("fee"), 8);
        let lines: Vec<String> = hits.iter().map(Hit::render_line).collect();
        assert!(
            lines.contains(&"sheet [water] 2026-01-10-water: fee = 10 EUR DISPUTED (the card shows 2026-06-10-water)".to_string()),
            "{lines:#?}"
        );
        // A newer `unknown` does not replace the older value; the card keeps
        // it, and the newer hit says so instead of claiming a replacement.
        let fb = FactBase::from_sheets(
            vec![
                dated_sheet("2026-01-10", num("10")),
                dated_sheet("2026-06-10", Value::Text("unknown".into())),
            ],
            vec![],
        );
        let (hits, _) = search(&fb, &[], &query_words("fee"), 8);
        let lines: Vec<String> = hits.iter().map(Hit::render_line).collect();
        eprintln!("{lines:#?}");
        assert!(
            lines.iter().any(|l| l.starts_with("sheet [water] 2026-06-10-water: fee = unknown (the card keeps the value from 2026-01-10-water)")),
            "{lines:#?}"
        );
        assert!(
            !lines.iter().any(|l| l.contains("replaced by")),
            "{lines:#?}"
        );
    }

    fn booking_with(
        date: &str,
        amount: i64,
        payee: &str,
        purpose: &str,
        category: Option<(&str, &str)>,
    ) -> Transaction {
        let mut t = crate::card_cases::booking(
            date,
            amount,
            payee,
            None,
            purpose,
            europenny_bank::TxKind::Transfer,
        );
        t.category = category.map(|c| c.0.to_string());
        t.subcategory = category.map(|c| c.1.to_string());
        t
    }

    #[test]
    fn purpose_and_category_match_grouped_by_payee() {
        let txns = vec![
            booking_with(
                "2026-09-01",
                -90000,
                "Erika Mustermann",
                "Miete September",
                None,
            ),
            booking_with(
                "2026-10-01",
                -90000,
                "Erika Mustermann",
                "Miete Oktober",
                None,
            ),
            booking_with(
                "2026-11-01",
                -90000,
                "Erika Mustermann",
                "MIETE November",
                None,
            ),
            booking_with(
                "2026-11-05",
                -1200,
                "Beispiel Bäckerei",
                "Brötchen",
                Some(("Wohnen", "Miete und Nebenkosten")),
            ),
            booking_with("2026-11-07", -3000, "Anna Beispiel", "Geschenk", None),
        ];
        let fb = FactBase::from_sheets(vec![], vec![]);
        let (hits, total) = search(&fb, &txns, &query_words("miete"), 8);
        assert_eq!(total, 2, "{hits:?}");
        let rent = hits.iter().find(|h| h.name == "Erika Mustermann").unwrap();
        assert_eq!(
            rent.render_line(),
            "payee Erika Mustermann: 3 bookings match via purpose (latest \"MIETE November\"), 2026-09-01 to 2026-11-01, sum -2700.00 EUR"
        );
        let cat = hits.iter().find(|h| h.name == "Beispiel Bäckerei").unwrap();
        assert_eq!(
            cat.snippet,
            "1 booking matches via category (latest \"Wohnen / Miete und Nebenkosten\"), 2026-11-05, sum -12.00 EUR"
        );
        // Accents fold; words may be spread over payee and purpose of one booking.
        let (_, total) = search(&fb, &txns, &query_words("BAECKEREI brötchen"), 8);
        assert_eq!(total, 1);
        let (hits, _) = search(&fb, &txns, &query_words("mustermann oktober"), 8);
        assert_eq!(hits.len(), 1);
        assert!(
            hits[0].snippet.starts_with("1 booking matches via purpose"),
            "{hits:?}"
        );
        // The words must meet in one booking, not across two.
        let (hits, _) = search(&fb, &txns, &query_words("september oktober"), 8);
        assert!(hits.is_empty(), "{hits:?}");
    }

    #[test]
    fn bookings_without_a_payee_are_found_by_purpose() {
        let txns = vec![booking_with(
            "2026-11-30",
            -490,
            "",
            "Kontofuehrungsentgelt 11/2026",
            None,
        )];
        let fb = FactBase::from_sheets(vec![], vec![]);
        let (hits, _) = search(&fb, &txns, &query_words("kontofuehrung"), 8);
        assert_eq!(
            hits.iter().map(Hit::render_line).collect::<Vec<_>>(),
            [
                "payee (no payee): 1 booking matches via purpose (latest \"Kontofuehrungsentgelt 11/2026\"), 2026-11-30, sum -4.90 EUR"
            ]
        );
    }

    #[test]
    fn debits_and_credits_are_not_netted_and_currencies_stay_apart() {
        let mut txns = vec![
            booking_with(
                "2026-09-01",
                -20000,
                "Hausverwaltung Beispiel",
                "Vorauszahlung",
                None,
            ),
            booking_with(
                "2026-10-01",
                -20000,
                "Hausverwaltung Beispiel",
                "Vorauszahlung",
                None,
            ),
            booking_with(
                "2026-11-01",
                15000,
                "Hausverwaltung Beispiel",
                "Vorauszahlung Erstattung",
                None,
            ),
        ];
        let fb = FactBase::from_sheets(vec![], vec![]);
        let (hits, _) = search(&fb, &txns, &query_words("vorauszahlung"), 8);
        assert_eq!(
            hits[0].snippet,
            "3 bookings match via purpose (latest \"Vorauszahlung Erstattung\"), 2026-09-01 to 2026-11-01, sum debits -400.00 EUR, credits 150.00 EUR"
        );
        // One direction only: one figure; a second currency is listed apart.
        let mut usd = booking_with(
            "2026-11-02",
            -1000,
            "Hausverwaltung Beispiel",
            "Vorauszahlung",
            None,
        );
        usd.currency = "USD".into();
        txns.remove(2);
        txns.push(usd);
        let (hits, _) = search(&fb, &txns, &query_words("vorauszahlung"), 8);
        assert_eq!(
            hits[0].snippet,
            "3 bookings match via purpose (latest \"Vorauszahlung\"), 2026-09-01 to 2026-11-02, sum -400.00 EUR; -10.00 USD"
        );
    }

    #[test]
    fn sample_comes_from_a_booking_whose_purpose_matched() {
        let txns = vec![
            booking_with(
                "2026-10-01",
                -100,
                "Laden A",
                "Abo Oktober",
                Some(("Freizeit", "Abo")),
            ),
            booking_with("2026-11-01", -100, "Laden A", "", Some(("Freizeit", "Abo"))),
            booking_with(
                "2026-11-02",
                -100,
                "Laden A",
                "Einkauf",
                Some(("Freizeit", "Abo")),
            ),
        ];
        let fb = FactBase::from_sheets(vec![], vec![]);
        let (hits, _) = search(&fb, &txns, &query_words("abo"), 8);
        // Combined label, and the sample is not the newest booking's "Einkauf".
        assert_eq!(
            hits[0].snippet,
            "3 bookings match via purpose and category (latest \"Abo Oktober\"), 2026-10-01 to 2026-11-02, sum -3.00 EUR"
        );
        // Empty purposes: category only.
        let (hits, _) = search(&fb, &txns[1..], &query_words("freizeit"), 8);
        assert_eq!(
            hits[0].snippet,
            "2 bookings match via category (latest \"Freizeit / Abo\"), 2026-11-01 to 2026-11-02, sum -2.00 EUR"
        );
    }

    #[test]
    fn exact_payee_outranks_a_higher_scoring_purpose_match() {
        let txns = vec![
            booking_with(
                "2026-11-01",
                -5000,
                "Zeta Handel",
                "Miete",
                Some(("Wohnen", "Miete")),
            ),
            booking_with("2026-11-01", -6000, "Miete Service GmbH", "Rechnung", None),
        ];
        let fb = FactBase::from_sheets(vec![], vec![]);
        let (hits, _) = search(&fb, &txns, &query_words("miete"), 8);
        assert_eq!(hits[0].name, "Miete Service GmbH", "{hits:?}");
        assert_eq!(hits[0].hits, hits[1].hits);
    }

    #[test]
    fn exact_payee_ranks_ahead_of_a_purpose_match() {
        let txns = vec![
            booking_with("2026-11-01", -5000, "Zeta Handel", "Zahlung Miete", None),
            booking_with("2026-11-01", -6000, "Miete Service GmbH", "Rechnung", None),
        ];
        let fb = FactBase::from_sheets(vec![], vec![]);
        let (hits, _) = search(&fb, &txns, &query_words("miete"), 8);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].name, "Miete Service GmbH", "{hits:?}");
        assert!(hits[0].exact && !hits[1].exact);
        assert!(hits[0].snippet.starts_with("1 bookings, last 2026-11-01"));
    }

    #[test]
    fn umlauts_fold_both_ways() {
        let a = sheet_with("Die Prämie steigt.", "Haftpflicht Müller");
        let b = sheet_with("Die Praemie steigt.", "Haftpflicht Mueller");
        let mut b = b;
        b.id = "2026-05-02-x-umlaut".into();
        let fb = FactBase::from_sheets(vec![a, b], vec![]);
        for q in ["prämie", "praemie", "PRAEMIE", "müller", "mueller"] {
            let (hits, total) = search(&fb, &[], &query_words(q), 8);
            assert_eq!(total, 2, "{q}: {hits:?}");
        }
        let (_, total) = search(&fb, &[], &query_words("Straße strasse"), 8);
        assert_eq!(total, 0);
        assert_eq!(query_words("Größe"), ["groesse"]);
    }

    /// A long value and a long `where` are shortened; the `differs` tag and
    /// the mark after them are always whole.
    #[test]
    fn a_snippet_cuts_the_text_never_the_tag() {
        let (fb, _) = data();
        let long = "x".repeat(300);
        let text = format!(
            "---\npath: auto/LONG.md\nkind: note\ntitle: Long\nsummary: S.\nsubjects: [lease-4711]\nfacts:\n  - {{key: monthly_rate, value: 999.99 {long}, level: user, where: \"{long}\"}}\n---\n"
        );
        let parsed = europenny_facts::parse_entry(&text, None, &europenny_facts::Config::default());
        let e = parsed
            .entry
            .unwrap_or_else(|| panic!("{:?}", parsed.issues));
        let mut checked = CheckedValues {
            fb: &fb,
            cards: HashMap::new(),
        };
        let mark = |_: &Entry| EntryMark::Unchecked(europenny_facts::Unchecked::BehindLink);
        let hit = entry_hit(&e, &mark, &mut checked, &query_words("monthly_rate")).unwrap();
        assert!(
            hit.snippet.contains("(other words than in ")
                && hit.snippet.ends_with(") [unchecked (behind a link)]"),
            "{}",
            hit.snippet
        );
        assert!(hit.snippet.chars().count() < 400, "{}", hit.snippet);
        assert!(!hit.current);
    }
}
