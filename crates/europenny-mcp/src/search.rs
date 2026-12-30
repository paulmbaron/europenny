//! What a search shows of a sheet, a payee, an index entry, a decision and a
//! chat. What is found, and in which order, [`crate::items`] and
//! [`crate::rank`] decide.
//!
//! A sheet shows its best line. When that line is a fact, it says whether
//! the value is current, in the card's notation: the level when it is not
//! `document` (`[user]`, `[est]`), `DISPUTED`, or why it is not the current
//! value (`[superseded]`, `(beaten by document 195.00 EUR)`, `DISPUTED (the
//! card shows <sheet>)`, `(replaced by <newer sheet>)`, `(the card keeps the
//! value from <sheet>)` for an `unknown` that does not erase a known value).
//! A value equal to the card's says `(same value as <sheet>)` and counts as
//! current.
//!
//! An index entry (`index <path> [subjects]: snippet`) whose best line is a
//! fact reads it against the subject's checked card: `(same value as
//! <sheet>)`, `(other words than in <sheet>)` or `(differs from the checked
//! <value> in <sheet>)`, which is not current. A stale, gone or
//! out-of-scope entry says so and is not current.

use std::collections::{BTreeMap, HashMap};

use europenny_bank::Transaction;
use europenny_facts::{
    CardFact, Entry, EntryMark, FactBase, FindingKind, Sheet, Status, SubjectCard, compare,
};
use serde::Serialize;

use crate::card::{level_note_tag, value_with_unit};
use crate::rank::stands;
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
    /// The subject (sheets), the payee name or the described file's path.
    pub name: String,
    /// The subjects an index entry names (index hits only).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub subjects: Vec<String>,
    #[serde(skip)]
    pub payee: bool,
    /// The sheet id (sheets only).
    pub sheet: Option<String>,
    /// Document date or latest booking date.
    pub date: Option<String>,
    pub snippet: String,
    /// False when the snippet shows a value that is not current or the
    /// sheet is superseded.
    pub current: bool,
    /// True when the snippet shows a fact stored as `unknown`: someone
    /// looked and could not tell.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unknown: bool,
}

/// The `queries` argument.
pub(crate) fn queries_schema() -> serde_json::Value {
    serde_json::json!({"type": "array", "maxItems": crate::rank::MAX_WORDINGS,
        "items": {"type": "string", "maxLength": crate::tools::MAX_ARG_CHARS},
        "description": "One to four wordings of the same question in one call: the person's word, the word a document would use, and the other language (German and English)."})
}

/// Split a query into folded words.
pub(crate) fn query_words(query: &str) -> Vec<String> {
    query.split_whitespace().map(fold).collect()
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

impl Line {
    fn of(text: String, current: bool) -> Line {
        Line {
            shown: short(&text, SNIPPET_CHARS),
            searched: text,
            current,
            unknown: false,
        }
    }

    /// A deadline that is done, by the paper or the person's words, says so.
    fn settled(mut self, done: bool) -> Line {
        if done {
            self.shown.push_str(" [settled]");
        }
        self
    }

    /// The one of `lines` that holds the most of `words`; a current one, the
    /// one that holds them whole, then the earliest, on a tie.
    fn best(lines: Vec<Line>, words: &[String]) -> Option<Line> {
        let holds = |l: &Line| {
            let text = fold(&l.searched);
            let best = words.iter().map(|w| stands(&text, w).best);
            let count = |least: f64| best.clone().filter(|q| *q >= least).count();
            (count(0.1), l.current, count(1.0))
        };
        // Of equal ones `max_by_key` takes the last.
        let from_last = lines.into_iter().rev();
        from_last.max_by_key(holds)
    }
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
    let plain = |text: String| Line::of(text, !superseded);
    for (k, v) in &s.refs {
        lines.push(plain(format!("{k} = {v}")));
    }
    for d in &s.deadlines {
        let action = d
            .action
            .as_deref()
            .map(|a| format!(" - {a}"))
            .unwrap_or_default();
        lines.push(plain(format!("{} {}{action}", d.date, d.what)).settled(d.done));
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

/// The line of a sheet that shows most of `words`.
pub(crate) fn sheet_hit(
    s: &Sheet,
    states: &HashMap<(String, String), FactState>,
    words: &[String],
) -> Hit {
    let best = Line::best(sheet_lines(s, states), words)
        .unwrap_or_else(|| Line::of(s.title.clone(), true));
    let mut snippet = best.shown;
    // Of the whole sheet, whatever line is shown.
    if let Some(status @ (Status::Superseded | Status::Closed)) = s.status {
        let mark = format!(" [{}]", status.as_str());
        if !snippet.contains(&mark) {
            snippet.push_str(&mark);
        }
    }
    if !s.reviewed.is_reviewed() {
        snippet.push_str(" [UNREVIEWED]");
    }
    Hit {
        name: s.subject.clone(),
        subjects: Vec::new(),
        payee: false,
        sheet: Some(s.id.clone()),
        date: s.doc_date.map(|d| d.to_string()),
        snippet,
        current: best.current,
        unknown: best.unknown,
    }
}

/// A payee with the bookings that hold every word its name does not.
///
/// "One item" on the bank side is one booking: a group of years of bookings
/// would match almost any pair of words spread over unrelated ones. A payee
/// whose name alone holds every word stands for all its bookings. Any other
/// (also bookings without a payee, shown as `(no payee)`) names the field
/// that matched, the latest matching text, the count, the date range and
/// the sum.
pub(crate) fn payee_hit(payee: &str, list: &[&Transaction], words: &[String]) -> Option<Hit> {
    let folded = fold(payee);
    let nameless = payee.trim().is_empty();
    if !nameless && words.iter().all(|w| folded.contains(w.as_str())) {
        let last = list
            .iter()
            .max_by_key(|t| (t.booking_date, t.id.as_str()))?;
        return Some(Hit {
            name: one_line(payee),
            subjects: Vec::new(),
            payee: true,
            sheet: None,
            date: Some(last.booking_date.to_string()),
            snippet: format!(
                "{} bookings, last {} {} {}",
                list.len(),
                last.booking_date,
                money(last.amount_minor, &last.currency),
                last.currency
            ),
            current: true,
            unknown: false,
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
                format!(
                    "debits {} {cur}, credits {} {cur}",
                    money(*d, cur),
                    money(*c, cur)
                )
            } else {
                format!("{} {cur}", money(d + c, cur))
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
        name,
        subjects: Vec::new(),
        payee: true,
        sheet: None,
        date: Some(newest.booking_date.to_string()),
        snippet: format!(
            "{} via {field}{sample}, {range}, sum {sum}",
            plural_bookings(matching.len())
        ),
        current: true,
        unknown: false,
    })
}

fn plural_bookings(n: usize) -> String {
    if n == 1 {
        "1 booking matches".to_string()
    } else {
        format!("{n} bookings match")
    }
}

/// The checked value of `(subject, key)` on the subject's card, the key
/// read through the vocabulary's aliases; `None` when no sheet gives it.
pub(crate) struct CheckedValues<'a> {
    fb: &'a FactBase,
    cards: HashMap<String, Option<SubjectCard>>,
}

impl<'a> CheckedValues<'a> {
    pub(crate) fn new(fb: &'a FactBase) -> CheckedValues<'a> {
        CheckedValues {
            fb,
            cards: HashMap::new(),
        }
    }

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
    let plain = |text: String| Line::of(text, fresh);
    for d in &e.deadlines {
        let action = d
            .deadline
            .action
            .as_deref()
            .map(|a| format!(" - {a}"))
            .unwrap_or_default();
        let line = plain(format!("{} {}{action}", d.deadline.date, d.deadline.what));
        lines.push(line.settled(d.deadline.done));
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

/// Everything searched of an index entry, folded, as one text.
pub(crate) fn entry_text(e: &Entry, checked: &mut CheckedValues<'_>) -> String {
    joined(entry_lines(e, EntryMark::Current, checked))
}

/// What is searched of `lines`, folded.
fn joined(lines: Vec<Line>) -> String {
    let folded: Vec<String> = lines.iter().map(|l| fold(&l.searched)).collect();
    folded.join("\n")
}

/// The line of an index entry that shows most of `words`; `m` is how it
/// compares with its file.
pub(crate) fn entry_hit(
    e: &Entry,
    m: EntryMark,
    checked: &mut CheckedValues<'_>,
    words: &[String],
) -> Hit {
    let best = Line::best(entry_lines(e, m, checked), words)
        .unwrap_or_else(|| Line::of(e.title.clone(), m == EntryMark::Current));
    let mut snippet = best.shown;
    if m != EntryMark::Current {
        let _ = std::fmt::Write::write_fmt(&mut snippet, format_args!(" [{}]", m.as_str()));
    }
    Hit {
        name: e.path.clone(),
        subjects: e.all_subjects().into_iter().map(str::to_string).collect(),
        payee: false,
        sheet: None,
        date: e.doc_date.map(|d| d.to_string()),
        snippet,
        current: best.current,
        unknown: best.unknown,
    }
}

/// Every searched line of a sheet, folded, as one text.
pub(crate) fn sheet_text(s: &Sheet, states: &HashMap<(String, String), FactState>) -> String {
    joined(sheet_lines(s, states))
}

/// The longest quote or message text shown in a hit line.
const CHAT_CHARS: usize = 160;

/// A recorded decision that matches: current, or a proposal waiting for the
/// person.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct DecisionHit {
    pub id: String,
    pub area: String,
    pub topic: String,
    /// `decision`, `fact` or `answer`.
    pub record: String,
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

/// A record as a search shows it.
pub(crate) fn decision_hit(r: &europenny_sessions::Record) -> DecisionHit {
    let day = r.stated.as_deref().unwrap_or(&r.recorded).get(..10);
    DecisionHit {
        id: r.id.clone(),
        area: r.area.clone(),
        topic: r.topic.clone(),
        record: r.kind.as_str().to_string(),
        state: r.state.as_str().to_string(),
        date: day.map(str::to_string),
        quote: r.quote.clone(),
        text: r.text.clone(),
        session: r.session.clone(),
        position: r.position,
        review: r.review.clone(),
    }
}

/// A line of a session log that matches.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct LogHit {
    /// The area: a role, `projects/<slug>` or `general`.
    pub area: String,
    pub date: String,
    pub session: String,
    pub done: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open: Option<String>,
    /// The strand it belongs to, and how that stands now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strand: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strand_state: Option<String>,
}

impl LogHit {
    /// `log [area / strand], date, the session's words: done: ...; open: ...
    /// (session s) [strand ended <day>]`, each part around the words asked
    /// for.
    pub(crate) fn render_line(&self, words: &[String]) -> String {
        let open = self.open.as_deref();
        format!(
            "log [{}{}], {}, the session's words: done: {}{} (session {}){}",
            one_line(&self.area),
            self.strand
                .as_ref()
                .map_or(String::new(), |s| format!(" / {}", one_line(s))),
            self.date,
            around(&self.done, words),
            open.map_or(String::new(), |o| format!("; open: {}", around(o, words))),
            one_line(&self.session),
            self.strand_state
                .as_ref()
                .map_or(String::new(), |s| format!(" [strand {s}]"))
        )
    }
}

/// A log line as a search shows it.
pub(crate) fn log_hit(l: &europenny_sessions::LogLine) -> LogHit {
    LogHit {
        area: l.area.clone(),
        date: l.at.get(..10).unwrap_or(&l.at).to_string(),
        session: l.session.clone(),
        done: l.done.clone(),
        open: l.open.clone(),
        strand: l.strand.clone(),
        strand_state: l.strand_state.clone(),
    }
}

/// The words of `text` from a little before the first word that holds a
/// query word, shortened.
pub(crate) fn around(text: &str, query: &[String]) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    // The first whole one, else the first part.
    let at = |least: f64| {
        words.iter().position(|w| {
            let f = fold(w);
            query.iter().any(|q| stands(&f, q).best >= least)
        })
    };
    let first = at(1.0).or_else(|| at(0.1)).unwrap_or(0);
    let from = first.saturating_sub(6);
    let body = words[from..].join(" ");
    let s = short(&body, CHAT_CHARS);
    if from > 0 { format!("...{s}") } else { s }
}

impl Hit {
    /// One line: `sheet [subject] id: snippet`, `payee Name: snippet` or
    /// `index <path> [subjects]: snippet`.
    pub(crate) fn render_line(&self) -> String {
        match (&self.sheet, self.payee) {
            (Some(id), _) => format!("sheet [{}] {id}: {}", self.name, self.snippet),
            (None, false) => {
                let subjects = if self.subjects.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", self.subjects.join(", "))
                };
                format!("index {}{subjects}: {}", self.name, self.snippet)
            }
            (None, true) => format!("payee {}: {}", self.name, self.snippet),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::BankState;
    use crate::context::testutil::*;

    use crate::context::{Facts, ServerRun};
    use crate::items::{Answered, Sources, answer};
    use crate::rank::Asked;
    use std::sync::Arc;

    /// What a question finds in `src`.
    fn ask(src: &Sources<'_>, q: &str, limit: usize) -> Answered {
        let Some(asked) = Asked::of(Some(q), &[]).unwrap() else {
            return Answered::default();
        };
        let mut disk = europenny_sessions::Disk::new(std::time::Duration::from_secs(120));
        answer(src, &asked, limit, &mut disk)
    }

    /// The papers and payees that hold every word, and how many there are.
    fn search(fb: &Facts, txns: &[Transaction], q: &str, limit: usize) -> (Vec<Hit>, usize) {
        let run = ServerRun::new();
        let src = Sources {
            facts: Some(fb),
            txns,
            ..Sources::new(std::path::Path::new("none"), &run)
        };
        let a = ask(&src, q, limit);
        (
            a.hits.into_iter().filter_map(|h| h.paper).collect(),
            a.total,
        )
    }

    fn data() -> (Arc<Facts>, Vec<Transaction>) {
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
        let (hits, total) = search(&fb, &txns, "Leasing RATE", 8);
        assert!(total >= 2);
        // A payee shows up only through bookings that hold both words.
        let payees: Vec<String> = hits
            .iter()
            .filter(|h| h.payee)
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
        let (hits, _) = search(&fb, &txns, "leasing nothinglikethis", 8);
        assert!(hits.is_empty());
    }

    #[test]
    fn payees_are_found_with_counts() {
        let (fb, txns) = data();
        let (hits, _) = search(&fb, &txns, "fitness", 8);
        let payee = hits.iter().find(|h| h.payee).unwrap();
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
        let sheet = hits.iter().find(|h| !h.payee).unwrap();
        // The subject key matches, but the snippet shows title and counterparty.
        assert_eq!(sheet.snippet, "Gym membership (Beispiel Fitness GmbH)");
        assert!(sheet.render_line().starts_with(
            "sheet [gym-beispiel-fitness] 2025-09-20-beispiel-fitness-mitgliedschaft: "
        ));
    }

    /// Ranking changes the order only: the same query finds the same hits
    /// at any limit, and two runs give the same order.
    #[test]
    fn ranking_never_changes_what_matches() {
        let (fb, txns) = data();
        for q in ["beispiel", "leasing rate", "miete", "EUR"] {
            let (a, total) = search(&fb, &txns, q, 1000);
            let (b, _) = search(&fb, &txns, q, 1000);
            assert_eq!(a, b, "{q}");
            assert_eq!(a.len(), total, "{q}");
            let mut found: Vec<String> = a.iter().map(Hit::render_line).collect();
            // A smaller limit shows a part of the same hits.
            let (few, _) = search(&fb, &txns, q, 2);
            assert!(few.iter().all(|h| a.contains(h)), "{q}");
            found.sort();
            found.dedup();
            assert_eq!(found.len(), a.len(), "{q}");
        }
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

    fn lines(a: &Answered) -> Vec<&str> {
        a.hits.iter().map(|h| h.line.as_str()).collect()
    }

    #[test]
    fn decisions_are_found_and_proposals_marked() {
        use europenny_sessions::RecordState as S;
        let of = |id, state, topic, quote| record(id, state, topic, quote, "2026-11-01");
        let mut rs = vec![
            of(
                "d1",
                S::Current,
                "Mietvertrag",
                "Wir verlängern den Mietvertrag.",
            ),
            of(
                "d2",
                S::Proposed,
                "Kaution",
                "Die Kaution bleibt auf dem Konto.",
            ),
            of(
                "d3",
                S::Superseded,
                "Mietvertrag",
                "Wir kündigen den Mietvertrag.",
            ),
        ];
        let run = ServerRun::new();
        let find = |rs: &[europenny_sessions::Record], q: &str| {
            let src = Sources {
                records: rs,
                ..Sources::new(std::path::Path::new("none"), &run)
            };
            ask(&src, q, 8)
        };
        // Umlauts fold both ways, a word inside a compound is found, and
        // what was replaced is not shown.
        for q in ["verlaengern", "vertrag"] {
            let a = find(&rs, q);
            assert_eq!(a.total, 1, "{q}");
            assert!(lines(&a)[0].starts_with(
                "decision d1 [wohnen] Mietvertrag, 2026-11-01: \"Wir verlängern den Mietvertrag.\" (session s-1, message 3)"
            ), "{:?}", lines(&a));
        }
        let a = find(&rs, "Kaution");
        assert!(lines(&a)[0].contains("[proposal, waiting for the person]"));
        // What the person is to be asked first is in the line and in JSON.
        rs[0].review = Some(europenny_sessions::MESSAGE_GONE.into());
        let d = decision_hit(&rs[0]);
        assert!(d.render_line().contains("ask the person"));
        assert!(
            serde_json::to_string(&d)
                .unwrap()
                .contains("ask the person")
        );
    }

    /// The decision comes before the message it quotes; a message whose
    /// decision was replaced says so; neither passes for a checked fact.
    #[test]
    fn a_decision_comes_before_its_message() {
        use europenny_sessions::RecordState as S;
        let message = |p: usize, text: &str| europenny_sessions::ChatMessage {
            session: "s-1".into(),
            position: p,
            time: Some("2026-11-01T09:00:00Z".into()),
            text: text.into(),
            folded: fold(text),
            ..Default::default()
        };
        // The message holds the word more plainly than the long record.
        let long = "Boiler. ".to_string() + &"Und noch viele andere Worte dazu. ".repeat(40);
        let mut records = [record(
            "d1",
            S::Current,
            "heizung",
            &long,
            "2026-11-01T09:00:00Z",
        )];
        let turns = [message(3, "Boiler.")];
        let run = ServerRun::new();
        let find = |records: &[europenny_sessions::Record]| {
            let src = Sources {
                records,
                turns: turns.iter().collect(),
                ..Sources::new(std::path::Path::new("none"), &run)
            };
            ask(&src, "boiler", 8)
        };
        let a = find(&records);
        assert_eq!(a.total, 1, "{:?}", lines(&a));
        assert!(lines(&a)[0].starts_with("decision d1 "), "{:?}", lines(&a));
        assert!(
            a.render()
                .ends_with("\nnot checked facts: the lines from chats and decisions\n")
        );
        records[0].state = S::Superseded;
        assert_eq!(
            lines(&find(&records)),
            [
                "chat s-1 message 3, 2026-11-01, the person's words: Boiler. [replaced since: heizung]"
            ]
        );
    }

    /// The whole sheet is marked, also when its title is what matched.
    #[test]
    fn a_sheet_that_is_closed_or_superseded_says_so() {
        let words = ["lease".to_string()];
        let mut s = sheet_with("", "Lease");
        let hit = |s: &Sheet| sheet_hit(s, &HashMap::new(), &words).render_line();
        assert!(!hit(&s).contains("closed"));
        s.status = Some(Status::Closed);
        assert!(hit(&s).contains(" [closed]"), "{}", hit(&s));
        s.status = Some(Status::Superseded);
        assert_eq!(hit(&s).matches("[superseded]").count(), 1, "{}", hit(&s));
    }

    /// A chat is one hit, with its best message and the words around it; a
    /// word inside a compound and a part of an account number are found.
    #[test]
    fn a_chat_is_one_hit_with_its_best_message() {
        let m = |s: &str, p: usize, t: &str, text: &str| europenny_sessions::ChatMessage {
            session: s.to_string(),
            position: p,
            time: Some(t.to_string()),
            text: text.to_string(),
            folded: fold(text),
            ..Default::default()
        };
        let chats = [
            m(
                "s-a",
                1,
                "2026-11-01T09:00:00Z",
                "eins zwei drei vier fünf sechs sieben acht neun zehn elf Kündigung jetzt",
            ),
            m(
                "s-b",
                1,
                "2026-12-01T09:00:00Z",
                "Die Hausratversicherung prüfen.",
            ),
            m(
                "s-b",
                2,
                "2026-12-01T09:10:00Z",
                "Überweisung an DE00123456780000000001.",
            ),
            m(
                "s-b",
                3,
                "2026-12-01T09:20:00Z",
                "Die Versicherung antwortet.",
            ),
        ];
        let run = ServerRun::new();
        let src = Sources {
            turns: chats.iter().collect(),
            ..Sources::new(std::path::Path::new("none"), &run)
        };
        assert_eq!(
            lines(&ask(&src, "kuendigung", 8)),
            [
                "chat s-a message 1, 2026-11-01, the person's words: ...sechs sieben acht neun zehn elf Kündigung jetzt"
            ]
        );
        assert_eq!(
            lines(&ask(&src, "versicherung", 8)),
            [
                "chat s-b message 3, 2026-12-01, the person's words: Die Versicherung antwortet. (+1 more messages; session_digest)"
            ]
        );
        assert_eq!(ask(&src, "12345678", 8).total, 1);
        assert_eq!(ask(&src, "zyxw", 8).total, 0);
    }

    #[test]
    fn body_text_and_unreviewed_flag() {
        let (fb, txns) = data();
        let (hits, _) = search(&fb, &txns, "counts in the check", 8);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].snippet.ends_with("[UNREVIEWED]"), "{hits:?}");
        assert_eq!(hits[0].name, "rent-musterstr-5");
    }

    #[test]
    fn values_that_are_not_current_say_so_and_rank_last() {
        let (fb, txns) = data();
        let (hits, _) = search(&fb, &txns, "utilities_advance", 8);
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
        let (hits, _) = search(&fb, &txns, "premium_monthly", 8);
        let antrag = hits
            .iter()
            .find(|h| h.sheet.as_deref() == Some("2026-01-10-muster-versicherung-antrag"))
            .unwrap();
        assert!(!antrag.current, "{hits:?}");
        assert!(antrag.snippet.contains(" [superseded]"), "{hits:?}");
        let old = hits.iter().position(|h| !h.current).unwrap();
        assert!(hits[old..].iter().all(|h| !h.current), "{hits:?}");
        // The disputed lease rate carries the tag.
        let (hits, _) = search(&fb, &txns, "monthly_rate 512", 8);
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
        let fb = Facts::of(FactBase::from_sheets(
            vec![dated_sheet("2026-01-10", num("10")), newer],
            vec![],
        ));
        let (hits, _) = search(&fb, &[], "fee", 8);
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
        let fb = Facts::of(FactBase::from_sheets(
            vec![
                dated_sheet("2026-01-10", num("10")),
                dated_sheet("2026-06-10", num("12")),
            ],
            vec![],
        ));
        let (hits, _) = search(&fb, &[], "fee", 8);
        let lines: Vec<String> = hits.iter().map(Hit::render_line).collect();
        assert!(
            lines.contains(&"sheet [water] 2026-01-10-water: fee = 10 EUR DISPUTED (the card shows 2026-06-10-water)".to_string()),
            "{lines:#?}"
        );
        // A newer `unknown` does not replace the older value; the card keeps
        // it, and the newer hit says so instead of claiming a replacement.
        let fb = Facts::of(FactBase::from_sheets(
            vec![
                dated_sheet("2026-01-10", num("10")),
                dated_sheet("2026-06-10", Value::Text("unknown".into())),
            ],
            vec![],
        ));
        let (hits, _) = search(&fb, &[], "fee", 8);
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
        let fb = Facts::of(FactBase::from_sheets(vec![], vec![]));
        let (hits, total) = search(&fb, &txns, "miete", 8);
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
        let (_, total) = search(&fb, &txns, "BAECKEREI brötchen", 8);
        assert_eq!(total, 1);
        let (hits, _) = search(&fb, &txns, "mustermann oktober", 8);
        assert_eq!(hits.len(), 1);
        assert!(
            hits[0].snippet.starts_with("1 booking matches via purpose"),
            "{hits:?}"
        );
        // The words must meet in one booking, not across two.
        let (hits, _) = search(&fb, &txns, "september oktober", 8);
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
        let fb = Facts::of(FactBase::from_sheets(vec![], vec![]));
        let (hits, _) = search(&fb, &txns, "kontofuehrung", 8);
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
        let fb = Facts::of(FactBase::from_sheets(vec![], vec![]));
        let (hits, _) = search(&fb, &txns, "vorauszahlung", 8);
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
        let (hits, _) = search(&fb, &txns, "vorauszahlung", 8);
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
        let fb = Facts::of(FactBase::from_sheets(vec![], vec![]));
        let (hits, _) = search(&fb, &txns, "abo", 8);
        // Combined label, and the sample is not the newest booking's "Einkauf".
        assert_eq!(
            hits[0].snippet,
            "3 bookings match via purpose and category (latest \"Abo Oktober\"), 2026-10-01 to 2026-11-02, sum -3.00 EUR"
        );
        // Empty purposes: category only.
        let (hits, _) = search(&fb, &txns[1..], "freizeit", 8);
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
        let fb = Facts::of(FactBase::from_sheets(vec![], vec![]));
        let (hits, _) = search(&fb, &txns, "miete", 8);
        assert_eq!(hits[0].name, "Miete Service GmbH", "{hits:?}");
    }

    #[test]
    fn exact_payee_ranks_ahead_of_a_purpose_match() {
        let txns = vec![
            booking_with("2026-11-01", -5000, "Zeta Handel", "Zahlung Miete", None),
            booking_with("2026-11-01", -6000, "Miete Service GmbH", "Rechnung", None),
        ];
        let fb = Facts::of(FactBase::from_sheets(vec![], vec![]));
        let (hits, _) = search(&fb, &txns, "miete", 8);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].name, "Miete Service GmbH", "{hits:?}");
        assert!(hits[0].snippet.starts_with("1 bookings, last 2026-11-01"));
    }

    #[test]
    fn umlauts_fold_both_ways() {
        let a = sheet_with("Die Prämie steigt.", "Haftpflicht Müller");
        let b = sheet_with("Die Praemie steigt.", "Haftpflicht Mueller");
        let mut b = b;
        b.id = "2026-05-02-x-umlaut".into();
        let fb = Facts::of(FactBase::from_sheets(vec![a, b], vec![]));
        for q in ["prämie", "praemie", "PRAEMIE", "müller", "mueller"] {
            let (hits, total) = search(&fb, &[], q, 8);
            assert_eq!(total, 2, "{q}: {hits:?}");
        }
        let (_, total) = search(&fb, &[], "Straße strasse", 8);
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
        let mark = EntryMark::Unchecked(europenny_facts::Unchecked::BehindLink);
        let words = query_words("monthly_rate");
        let hit = entry_hit(&e, mark, &mut CheckedValues::new(&fb), &words);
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
