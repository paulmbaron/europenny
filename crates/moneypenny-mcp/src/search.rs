//! Keyword search across fact sheets and bank payees.
//!
//! Case-insensitive, with umlauts folded both ways (`ä` and `ae`, `ö` and
//! `oe`, `ü` and `ue`, `ß` and `ss` match each other). Every query word must
//! occur somewhere in one item (a sheet or a payee); an item's score is the
//! number of occurrences of all query words in it.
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
//! sheet's document date, the payee's latest booking) and name.
//! A later milestone replaces this with an index.

use std::collections::{BTreeMap, HashMap};

use moneypenny_bank::Transaction;
use moneypenny_facts::{FactBase, FindingKind, Sheet, Status};
use serde::Serialize;

use crate::card::{level_note_tag, value_with_unit};
use crate::text::{fold, money, one_line, short};

/// Longest snippet.
const SNIPPET_CHARS: usize = 120;

/// One search hit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Hit {
    /// `sheet` or `payee`.
    pub kind: &'static str,
    /// The subject (sheets) or the payee name.
    pub name: String,
    /// The sheet id (sheets only).
    pub sheet: Option<String>,
    /// Document date or latest booking date.
    pub date: Option<String>,
    pub hits: usize,
    pub snippet: String,
    /// False when the snippet shows a value that is not current or the
    /// sheet is superseded.
    pub current: bool,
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
struct FactState {
    current: bool,
    /// Appended to the fact line, for example ` [user]` or ` (beaten by ...)`.
    tag: String,
}

/// The state of every `(sheet, key)` fact, from the subjects' cards.
fn fact_states(fb: &FactBase) -> HashMap<(String, String), FactState> {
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
        });
    }
    let plain = |text: String| Line {
        shown: text.clone(),
        searched: text,
        current: !superseded,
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
        shown: title,
        current: !superseded,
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
            (short(&l.shown, SNIPPET_CHARS + 60), l.current)
        });
    let mut snippet = shown;
    if !s.reviewed.is_reviewed() {
        snippet.push_str(" [UNREVIEWED]");
    }
    Some(Hit {
        kind: "sheet",
        name: s.subject.clone(),
        sheet: Some(s.id.clone()),
        date: s.doc_date.map(|d| d.to_string()),
        hits,
        snippet,
        current,
    })
}

/// Bookings grouped by payee name as exported.
fn payee_hits(txns: &[Transaction], words: &[String]) -> Vec<Hit> {
    let mut by_payee: BTreeMap<&str, Vec<&Transaction>> = BTreeMap::new();
    for t in txns {
        by_payee.entry(t.payee.as_str()).or_default().push(t);
    }
    by_payee
        .into_iter()
        .filter_map(|(payee, list)| {
            let folded = fold(payee);
            if payee.trim().is_empty() || !words.iter().all(|w| folded.contains(w.as_str())) {
                return None;
            }
            let last = list
                .iter()
                .max_by_key(|t| (t.booking_date, t.id.as_str()))?;
            Some(Hit {
                kind: "payee",
                name: one_line(payee),
                sheet: None,
                date: Some(last.booking_date.to_string()),
                hits: words.iter().map(|w| count(&folded, w)).sum(),
                snippet: format!(
                    "{} bookings, last {} {} {}",
                    list.len(),
                    last.booking_date,
                    money(last.amount_minor),
                    last.currency
                ),
                current: true,
            })
        })
        .collect()
}

/// Ranked hits, at most `limit`, and the total number of matching items.
pub(crate) fn search(
    fb: &FactBase,
    txns: &[Transaction],
    words: &[String],
    limit: usize,
) -> (Vec<Hit>, usize) {
    if words.is_empty() {
        return (Vec::new(), 0);
    }
    let states = fact_states(fb);
    let mut hits: Vec<Hit> = fb
        .sheets()
        .iter()
        .filter_map(|s| sheet_hit(s, &states, words))
        .collect();
    hits.extend(payee_hits(txns, words));
    hits.sort_by(|a, b| {
        b.current
            .cmp(&a.current)
            .then_with(|| b.hits.cmp(&a.hits))
            .then_with(|| b.date.cmp(&a.date))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.sheet.cmp(&b.sheet))
    });
    let total = hits.len();
    hits.truncate(limit);
    (hits, total)
}

impl Hit {
    /// One line: `sheet [subject] id: snippet` or `payee Name: snippet`.
    pub(crate) fn render_line(&self) -> String {
        match &self.sheet {
            Some(id) => format!("sheet [{}] {id}: {}", self.name, self.snippet),
            None => format!("payee {}: {}", self.name, self.snippet),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::BankState;
    use crate::context::testutil::*;

    fn data() -> (FactBase, Vec<Transaction>) {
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
        assert!(hits.iter().all(|h| h.kind == "sheet"), "{hits:?}");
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
    fn ranking_by_hits_then_recency_and_limit() {
        let (fb, txns) = data();
        let (hits, total) = search(&fb, &txns, &query_words("beispiel"), 3);
        assert_eq!(hits.len(), 3);
        assert!(total > 3);
        assert!(hits[0].hits >= hits[1].hits && hits[1].hits >= hits[2].hits);
        let (hits, total) = search(&fb, &txns, &[], 3);
        assert!(hits.is_empty() && total == 0);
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
        let (hits, _) = search(&fb, &txns, &query_words("monthly_rate 635"), 8);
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
    fn dated_sheet(date: &str, value: moneypenny_facts::Value) -> Sheet {
        let mut s = sheet_with("", "Water");
        s.id = format!("{date}-water");
        s.subject = "water".into();
        s.doc_date = moneypenny_facts::parse_iso_date(date);
        s.status = Some(Status::Open);
        s.facts = vec![moneypenny_facts::Fact {
            key: "fee".into(),
            unit: (!value.is_unknown()).then(|| "EUR".to_string()),
            value,
            level: moneypenny_facts::Level::Document,
            note: None,
            scope: None,
        }];
        s
    }

    #[test]
    fn replaced_by_names_the_newer_sheet() {
        use moneypenny_facts::Value;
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
}
