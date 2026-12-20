//! Ranking for `search`: BM25 over words, in-house, no model and no index.
//!
//! A text is cut into tokens: lowercased, umlauts and sharp s folded both
//! ways (`ä` and `ae`, `ß` and `ss` are one token), split at every
//! character that is not a letter or a digit. No stemmer. A query term
//! matches a token equal to it, or a token it begins when the term has at
//! least [`PREFIX_MIN`] characters: German compounds ("kaution" finds
//! "Kautionskonto", "rate" does not find "Ratenzahlung").
//!
//! The score of a document is BM25 (k1 1.2, b 0.75) over the documents of
//! its group, with the inverse document frequency `ln(1 + (N - df + 0.5) /
//! (df + 0.5))`. The ranking is deterministic: the same documents and terms
//! give the same scores; callers break ties by date, then by id.

use crate::text::fold;

/// A query term of this many characters also matches a token it begins.
pub(crate) const PREFIX_MIN: usize = 5;
const K1: f64 = 1.2;
const B: f64 = 0.75;

/// The tokens of a text: folded, split at non-alphanumerics.
pub(crate) fn tokens(text: &str) -> Vec<String> {
    fold(text)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

/// The terms of a query: its tokens, each once, in order.
pub(crate) fn query_terms(query: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in tokens(query) {
        if !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

/// True when `term` matches `token`: equal, or a prefix of at least
/// [`PREFIX_MIN`] characters. A pure decision.
pub(crate) fn term_matches(term: &str, token: &str) -> bool {
    token == term || (term.chars().count() >= PREFIX_MIN && token.starts_with(term))
}

/// The documents of one group scored for one query: the term counts and
/// the document frequencies are counted once, when the corpus is built.
pub(crate) struct Corpus {
    /// Per document: its length and the count of each term.
    docs: Vec<(usize, Vec<usize>)>,
    /// Per term: its inverse document frequency.
    idf: Vec<f64>,
    avg_len: f64,
}

impl Corpus {
    /// The corpus of `docs` (each a token list) for `terms`.
    pub(crate) fn new(docs: Vec<Vec<String>>, terms: &[String]) -> Corpus {
        let total: usize = docs.iter().map(Vec::len).sum();
        let n = docs.len();
        let avg_len = if n == 0 { 0.0 } else { total as f64 / n as f64 };
        let counted: Vec<(usize, Vec<usize>)> = docs
            .iter()
            .map(|d| {
                let tf = terms
                    .iter()
                    .map(|q| d.iter().filter(|t| term_matches(q, t)).count())
                    .collect();
                (d.len(), tf)
            })
            .collect();
        let idf = (0..terms.len())
            .map(|k| {
                let df = counted.iter().filter(|(_, tf)| tf[k] > 0).count() as f64;
                (1.0 + (n as f64 - df + 0.5) / (df + 0.5)).ln()
            })
            .collect();
        Corpus {
            docs: counted,
            idf,
            avg_len,
        }
    }

    /// The BM25 score of document `i`.
    pub(crate) fn score(&self, i: usize) -> f64 {
        let Some((len, tfs)) = self.docs.get(i) else {
            return 0.0;
        };
        let norm = if self.avg_len > 0.0 {
            1.0 - B + B * *len as f64 / self.avg_len
        } else {
            1.0
        };
        tfs.iter()
            .zip(&self.idf)
            .map(|(&tf, idf)| {
                let tf = tf as f64;
                if tf == 0.0 {
                    0.0
                } else {
                    idf * tf * (K1 + 1.0) / (tf + K1 * norm)
                }
            })
            .sum()
    }
}

/// A score as shown: three decimals.
pub(crate) fn shown_score(s: f64) -> f64 {
    (s * 1000.0).round() / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(s: &str) -> Vec<String> {
        tokens(s)
    }

    #[test]
    fn tokens_fold_umlauts_both_ways() {
        assert_eq!(
            tokens("Größe, MÜLLER-Straße 5"),
            ["groesse", "mueller", "strasse", "5"]
        );
        assert_eq!(tokens("Groesse"), tokens("Größe"));
        assert_eq!(query_terms("miete Miete kaution"), ["miete", "kaution"]);
        assert!(tokens(" ,; ").is_empty());
    }

    #[test]
    fn a_term_of_five_matches_a_compound_a_shorter_one_does_not() {
        assert!(term_matches("kaution", "kautionskonto"));
        assert!(!term_matches("miete", "mietvertrag"));
        assert!(term_matches("miete", "mieterhoehung"));
        assert!(term_matches("mietv", "mietvertrag"));
        assert!(!term_matches("rate", "ratenzahlung"));
        assert!(term_matches("rate", "rate"));
        assert!(!term_matches("kautionskonto", "kaution"));
    }

    #[test]
    fn bm25_prefers_the_short_focused_document() {
        let terms = query_terms("rate");
        let docs = vec![
            doc("rate rate"),
            doc("Leasingrate Ratenzahlung separate rate und viele andere Worte hier"),
            doc("nichts davon"),
        ];
        let c = Corpus::new(docs.clone(), &terms);
        assert!(c.score(0) > c.score(1));
        assert_eq!(c.score(2), 0.0);
        assert_eq!(c.score(9), 0.0);
        // The same input, the same score.
        let again = Corpus::new(docs, &terms);
        assert_eq!(c.score(0).to_bits(), again.score(0).to_bits());
        assert_eq!(shown_score(1.23456), 1.235);
        assert_eq!(Corpus::new(vec![], &terms).score(0), 0.0);
        assert_eq!(Corpus::new(vec![doc("rate")], &[]).score(0), 0.0);
    }
}
