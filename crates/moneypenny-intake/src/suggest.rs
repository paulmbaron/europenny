//! Which existing subject a new document probably belongs to, and which
//! recurring bank series are booked with its sender.
//!
//! The matching is the careful one of `moneypenny_facts::matching`: an equal name
//! ignores case, umlauts, punctuation and a missing legal form, but digit
//! tokens and differing legal forms count; a "similar name" needs most name
//! words in common and is never called equal; a reference matches only as a
//! whole and only when it has five letters or digits including a digit.

use std::collections::BTreeMap;

use moneypenny_bank::{Series, Transaction};
use moneypenny_facts::matching::{
    edit_distance, ref_in_text, ref_tokens, same_party, similar_party, tokens,
};
use moneypenny_facts::{FactBase, Status};
use serde::Serialize;

/// How much a suggestion can be trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum Strength {
    /// Equal name or an equal reference: very likely the same matter.
    Strong,
    /// Similar name or a similar key: a lead to check.
    Possible,
}

/// An existing subject that may be the one a document belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SubjectMatch {
    pub subject: String,
    pub counterparties: Vec<String>,
    pub strength: Strength,
    /// Why: `equal name (Beispiel Fitness GmbH)`, `similar name (...)`,
    /// `ref contract_no = BL-4711`, `same key`, `similar key`.
    pub reasons: Vec<String>,
    pub sheets: usize,
    /// Every sheet of the subject that is not superseded is closed.
    pub closed: bool,
}

/// Up to this many suggestions are returned.
pub const MAX_SUGGESTIONS: usize = 5;

/// Subjects that probably match a counterparty name, reference numbers
/// and, optionally, a subject key the session has in mind. Strong matches
/// first, then by the number of reasons and the key.
pub fn suggest_subjects(
    base: &FactBase,
    counterparty: &str,
    refs: &[String],
    key_hint: Option<&str>,
) -> Vec<SubjectMatch> {
    struct Acc {
        counterparties: Vec<String>,
        refs: Vec<(String, String)>,
        sheets: usize,
        live: usize,
        closed: usize,
    }
    let mut subjects: BTreeMap<&str, Acc> = BTreeMap::new();
    for s in base.sheets() {
        let a = subjects.entry(s.subject.as_str()).or_insert(Acc {
            counterparties: Vec::new(),
            refs: Vec::new(),
            sheets: 0,
            live: 0,
            closed: 0,
        });
        a.sheets += 1;
        if !s.counterparty.trim().is_empty() && !a.counterparties.contains(&s.counterparty) {
            a.counterparties.push(s.counterparty.clone());
        }
        for (k, v) in &s.refs {
            if !a.refs.iter().any(|(_, x)| x == v) {
                a.refs.push((k.clone(), v.clone()));
            }
        }
        if s.status != Some(Status::Superseded) {
            a.live += 1;
            if s.status == Some(Status::Closed) {
                a.closed += 1;
            }
        }
    }
    let cp = counterparty.trim();
    let wanted: Vec<(String, Vec<String>)> = refs
        .iter()
        .filter_map(|r| ref_tokens(r).map(|t| (r.trim().to_string(), t)))
        .collect();
    let hint = key_hint.map(str::trim).filter(|h| !h.is_empty());
    let mut out: Vec<SubjectMatch> = Vec::new();
    for (key, a) in subjects {
        let mut strong = Vec::new();
        let mut weak = Vec::new();
        if !cp.is_empty() {
            for c in &a.counterparties {
                if same_party(cp, c) {
                    strong.push(format!("equal name ({c})"));
                } else if similar_party(cp, c) {
                    weak.push(format!("similar name ({c})"));
                }
            }
        }
        for (k, v) in &a.refs {
            let tv = tokens(v);
            if wanted.iter().any(|(_, t)| *t == tv) {
                strong.push(format!("ref {k} = {v}"));
            }
        }
        if let Some(h) = hint {
            if h == key {
                strong.push("same key".to_string());
            } else if h.chars().count() >= 5 && edit_distance(h, key) <= 2 {
                weak.push("similar key".to_string());
            }
        }
        if strong.is_empty() && weak.is_empty() {
            continue;
        }
        let strength = if strong.is_empty() {
            Strength::Possible
        } else {
            Strength::Strong
        };
        strong.extend(weak);
        out.push(SubjectMatch {
            subject: key.to_string(),
            counterparties: a.counterparties,
            strength,
            reasons: strong,
            sheets: a.sheets,
            closed: a.live > 0 && a.live == a.closed,
        });
    }
    out.sort_by(|x, y| {
        (x.strength, std::cmp::Reverse(x.reasons.len()), &x.subject).cmp(&(
            y.strength,
            std::cmp::Reverse(y.reasons.len()),
            &y.subject,
        ))
    });
    out.truncate(MAX_SUGGESTIONS);
    out
}

/// A recurring bank series booked with the document's sender.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PayeeSeries {
    pub series_id: String,
    pub counterparty: String,
    /// `name`, `ref <value> in purpose` or `similar name`.
    pub matched_by: String,
    pub strength: Strength,
}

/// Series whose payee names the same party as `counterparty` (strong), whose
/// latest booking purpose carries one of `refs` as a whole (possible: a debt
/// collector quotes the same number), or whose payee name is similar
/// (possible). In the order of `series`.
pub fn payee_series(
    series: &[Series],
    txns: &[Transaction],
    counterparty: &str,
    refs: &[String],
) -> Vec<PayeeSeries> {
    let cp = counterparty.trim();
    let wanted: Vec<(String, Vec<String>)> = refs
        .iter()
        .filter_map(|r| ref_tokens(r).map(|t| (r.trim().to_string(), t)))
        .collect();
    let purpose_of = |s: &Series| -> String {
        let last = s.primaries().last().map(|o| o.transaction_id.clone());
        last.and_then(|id| txns.iter().find(|t| t.id == id))
            .and_then(|t| t.purpose.clone())
            .unwrap_or_default()
    };
    let mut out = Vec::new();
    for s in series {
        let (how, strength) = if !cp.is_empty() && same_party(cp, &s.counterparty) {
            ("name".to_string(), Strength::Strong)
        } else if let Some((r, _)) = {
            let p = purpose_of(s);
            wanted.iter().find(|(_, t)| ref_in_text(&p, t)).cloned()
        } {
            (format!("ref {r} in purpose"), Strength::Possible)
        } else if !cp.is_empty() && similar_party(cp, &s.counterparty) {
            ("similar name".to_string(), Strength::Possible)
        } else {
            continue;
        };
        out.push(PayeeSeries {
            series_id: s.id.clone(),
            counterparty: s.counterparty.clone(),
            matched_by: how,
            strength,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use moneypenny_facts::{Config, Location, parse_sheet};

    fn sheet(id: &str, subject: &str, cp: &str, extra: &str) -> moneypenny_facts::Sheet {
        let text = format!(
            "---\nid: {id}\ntitle: T\nvault: v\ntype: letter\nsubject: {subject}\ncounterparty: {cp}\ndoc_date: 2026-01-01\nsource: x\nstatus: open\nreviewed: false\n{extra}facts: []\n---\n"
        );
        let rel = format!("v/akten/{id}.md");
        let loc = Location {
            vault: "v",
            file_stem: id,
            rel_path: &rel,
        };
        parse_sheet(&text, &loc, &Config::default()).sheet.unwrap()
    }

    fn base() -> FactBase {
        let mut closed = sheet("2026-01-03-c", "parkhaus-1", "Parkhaus 1 Beispielstadt", "");
        closed.status = Some(Status::Closed);
        FactBase::from_sheets(
            vec![
                sheet(
                    "2026-01-01-a",
                    "lease-4711",
                    "Beispiel Leasing GmbH",
                    "refs: {contract_no: BL-4711}\n",
                ),
                sheet("2026-01-02-b", "gym", "Beispiel Fitness GmbH", ""),
                closed,
                sheet("2026-01-04-d", "sport", "Beispiel Sport AG", ""),
            ],
            vec![],
        )
    }

    #[test]
    fn equal_name_and_ref_are_strong() {
        let b = base();
        let m = suggest_subjects(&b, "BEISPIEL FITNESS", &[], None);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].subject, "gym");
        assert_eq!(m[0].strength, Strength::Strong);
        assert_eq!(m[0].reasons, ["equal name (Beispiel Fitness GmbH)"]);
        let m = suggest_subjects(&b, "Inkasso Nord GmbH", &["bl 4711".into()], None);
        assert_eq!(m[0].subject, "lease-4711");
        assert_eq!(m[0].reasons, ["ref contract_no = BL-4711"]);
    }

    #[test]
    fn no_claims_on_partial_names_digits_or_legal_forms() {
        let b = base();
        // Shares only "Beispiel": nothing.
        assert!(suggest_subjects(&b, "Beispiel Versicherung AG", &[], None).is_empty());
        // Another legal form is another party; another number too.
        let m = suggest_subjects(&b, "Beispiel Sport GmbH", &[], None);
        assert!(m.iter().all(|x| x.strength == Strength::Possible), "{m:?}");
        let m = suggest_subjects(&b, "Parkhaus 2 Beispielstadt", &[], None);
        assert_eq!(m[0].reasons, ["similar name (Parkhaus 1 Beispielstadt)"]);
        assert_eq!(m[0].strength, Strength::Possible);
        assert!(m[0].closed);
        // Short refs never match.
        assert!(suggest_subjects(&b, "", &["4711".into()], None).is_empty());
    }

    #[test]
    fn key_hints() {
        let b = base();
        let m = suggest_subjects(&b, "", &[], Some("lease-4712"));
        assert_eq!(m[0].reasons, ["similar key"]);
        let m = suggest_subjects(&b, "", &[], Some("lease-4711"));
        assert_eq!(m[0].reasons, ["same key"]);
        assert!(suggest_subjects(&b, "", &[], Some("gymx")).is_empty());
    }

    #[test]
    fn payee_series_by_name_ref_and_similarity() {
        let txns = crate::testutil::fixture_bookings();
        let det = moneypenny_bank::detect_series(&txns);
        let by_name = payee_series(&det.series, &txns, "BEISPIEL FITNESS", &[]);
        assert_eq!(by_name.len(), 1, "{by_name:?}");
        assert_eq!(by_name[0].counterparty, "Beispiel Fitness GmbH");
        assert_eq!(by_name[0].matched_by, "name");
        assert_eq!(by_name[0].strength, Strength::Strong);
        let by_ref = payee_series(
            &det.series,
            &txns,
            "Somebody Else",
            &["LV-4711/0815".into()],
        );
        assert_eq!(by_ref.len(), 1, "{by_ref:?}");
        assert_eq!(by_ref[0].matched_by, "ref LV-4711/0815 in purpose");
        assert_eq!(by_ref[0].strength, Strength::Possible);
        let similar = payee_series(&det.series, &txns, "Beispiel Leasing GmbH", &[]);
        assert!(
            similar.iter().any(|p| p.matched_by == "similar name"),
            "{similar:?}"
        );
        assert!(payee_series(&det.series, &txns, "Nobody", &[]).is_empty());
    }
}
