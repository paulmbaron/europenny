//! Keyword search across fact sheets and bank payees.
//!
//! Case-insensitive. Every query word must occur somewhere in one item (a
//! sheet or a payee); an item's score is the number of occurrences of all
//! query words in it. Results are ranked by score, then by recency (the
//! sheet's document date, the payee's latest booking), then by name.
//! A later milestone replaces this with an index.

use std::collections::BTreeMap;

use kontor_bank::Transaction;
use kontor_facts::Sheet;
use serde::Serialize;

use crate::text::{money, one_line, short};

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
}

/// Split a query into lowercase words.
pub(crate) fn query_words(query: &str) -> Vec<String> {
    query.split_whitespace().map(str::to_lowercase).collect()
}

fn count(hay: &str, word: &str) -> usize {
    hay.matches(word).count()
}

/// The lines of a sheet as `(searched text, shown text)`, most specific
/// first: facts, refs, deadlines, `title (counterparty)`, body lines. The
/// subject key is searched with the title line but not shown: the hit line
/// names it already.
fn sheet_lines(s: &Sheet) -> Vec<(String, String)> {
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
        lines.push(format!("{} = {}{unit}{note}", f.key, f.value));
    }
    for (k, v) in &s.refs {
        lines.push(format!("{k} = {v}"));
    }
    for d in &s.deadlines {
        let action = d
            .action
            .as_deref()
            .map(|a| format!(" - {a}"))
            .unwrap_or_default();
        lines.push(format!("{} {}{action}", d.date, d.what));
    }
    let mut lines: Vec<(String, String)> = lines.into_iter().map(|l| (l.clone(), l)).collect();
    let title = format!("{} ({})", s.title, s.counterparty);
    lines.push((format!("{title} {}", s.subject), title));
    for part in s.body.split(['\n', '\r']).filter(|l| !l.trim().is_empty()) {
        lines.push((part.trim().to_string(), part.trim().to_string()));
    }
    lines
}

fn sheet_hit(s: &Sheet, words: &[String]) -> Option<Hit> {
    let lines = sheet_lines(s);
    let lower: Vec<String> = lines.iter().map(|(l, _)| l.to_lowercase()).collect();
    let all = lower.join("\n");
    if !words.iter().all(|w| all.contains(w.as_str())) {
        return None;
    }
    let hits = words.iter().map(|w| count(&all, w)).sum();
    // The line that holds the most query words; the earliest on a tie.
    let best = lower
        .iter()
        .enumerate()
        .max_by_key(|(i, l)| {
            (
                words.iter().filter(|w| l.contains(w.as_str())).count(),
                std::cmp::Reverse(*i),
            )
        })
        .map_or(0, |(i, _)| i);
    let shown = lines
        .get(best)
        .map_or(s.title.as_str(), |(_, d)| d.as_str());
    let mut snippet = short(shown, SNIPPET_CHARS);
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
            let lower = payee.to_lowercase();
            if payee.trim().is_empty() || !words.iter().all(|w| lower.contains(w.as_str())) {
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
                hits: words.iter().map(|w| count(&lower, w)).sum(),
                snippet: format!(
                    "{} bookings, last {} {} {}",
                    list.len(),
                    last.booking_date,
                    money(last.amount_minor),
                    last.currency
                ),
            })
        })
        .collect()
}

/// Ranked hits, at most `limit`, and the total number of matching items.
pub(crate) fn search(
    sheets: &[Sheet],
    txns: &[Transaction],
    words: &[String],
    limit: usize,
) -> (Vec<Hit>, usize) {
    if words.is_empty() {
        return (Vec::new(), 0);
    }
    let mut hits: Vec<Hit> = sheets.iter().filter_map(|s| sheet_hit(s, words)).collect();
    hits.extend(payee_hits(txns, words));
    hits.sort_by(|a, b| {
        b.hits
            .cmp(&a.hits)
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

    fn data() -> (Vec<Sheet>, Vec<Transaction>) {
        let env = env();
        let ctx = env.ctx();
        let fb = ctx.facts().unwrap();
        let BankState::Open(bank) = ctx.bank().unwrap() else {
            panic!("store expected");
        };
        (fb.sheets().to_vec(), bank.txns)
    }

    #[test]
    fn all_words_must_match_in_one_item() {
        let (sheets, txns) = data();
        let (hits, total) = search(&sheets, &txns, &query_words("Leasing RATE"), 8);
        assert!(total >= 2);
        assert!(hits.iter().all(|h| h.kind == "sheet"), "{hits:?}");
        assert!(hits[0].snippet.starts_with("monthly_rate = "), "{hits:?}");
        let (hits, _) = search(&sheets, &txns, &query_words("leasing nothinglikethis"), 8);
        assert!(hits.is_empty());
    }

    #[test]
    fn payees_are_found_with_counts() {
        let (sheets, txns) = data();
        let (hits, _) = search(&sheets, &txns, &query_words("fitness"), 8);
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
        let (sheets, txns) = data();
        let (hits, total) = search(&sheets, &txns, &query_words("beispiel"), 3);
        assert_eq!(hits.len(), 3);
        assert!(total > 3);
        assert!(hits[0].hits >= hits[1].hits && hits[1].hits >= hits[2].hits);
        let (hits, total) = search(&sheets, &txns, &[], 3);
        assert!(hits.is_empty() && total == 0);
    }

    #[test]
    fn body_text_and_unreviewed_flag() {
        let (sheets, txns) = data();
        let (hits, _) = search(&sheets, &txns, &query_words("counts in the check"), 8);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].snippet.ends_with("[UNREVIEWED]"), "{hits:?}");
        assert_eq!(hits[0].name, "rent-musterstr-5");
    }
}
