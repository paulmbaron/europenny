//! Integrity check across the sheets of one subject. See "Integrity rules" in docs/SCHEMA.md.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::model::{Fact, Sheet};
use crate::report::{Finding, FindingKind, Severity, Side};

/// Transitive supersession over sheet ids.
pub(crate) struct Supersession<'a> {
    direct: HashMap<&'a str, Vec<&'a str>>,
}

impl<'a> Supersession<'a> {
    pub(crate) fn new(sheets: &'a [Sheet]) -> Self {
        let mut direct: HashMap<&str, Vec<&str>> = HashMap::new();
        for s in sheets {
            direct
                .entry(s.id.as_str())
                .or_default()
                .extend(s.supersedes.iter().map(String::as_str));
        }
        Supersession { direct }
    }

    /// True if sheet `a` replaces sheet `b`, directly or through a chain.
    pub(crate) fn supersedes(&self, a: &str, b: &str) -> bool {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut stack = vec![a];
        while let Some(cur) = stack.pop() {
            if !seen.insert(cur) {
                continue;
            }
            if let Some(next) = self.direct.get(cur) {
                for n in next {
                    if *n == b {
                        return true;
                    }
                    stack.push(n);
                }
            }
        }
        false
    }
}

pub(crate) type Candidate<'a> = (&'a Sheet, &'a Fact);

/// All facts of the given sheets grouped by key.
pub(crate) fn group_by_key<'a>(sheets: &[&'a Sheet]) -> BTreeMap<&'a str, Vec<Candidate<'a>>> {
    let mut by_key: BTreeMap<&str, Vec<Candidate<'_>>> = BTreeMap::new();
    for s in sheets {
        for f in &s.facts {
            by_key.entry(f.key.as_str()).or_default().push((s, f));
        }
    }
    by_key
}

fn side(c: &Candidate<'_>) -> Side {
    Side {
        sheet: c.0.id.clone(),
        value: c.1.value.clone(),
        unit: c.1.unit.clone(),
        level: c.1.level,
    }
}

/// Conflict and level findings for the sheets of one subject.
pub(crate) fn subject_findings(
    subject: &str,
    sheets: &[&Sheet],
    sup: &Supersession<'_>,
) -> Vec<Finding> {
    let mut out = Vec::new();
    for (key, cands) in group_by_key(sheets) {
        for i in 0..cands.len() {
            for j in (i + 1)..cands.len() {
                let (x, y) = (&cands[i], &cands[j]);
                if std::ptr::eq(x.0, y.0) || x.1.value == y.1.value {
                    continue;
                }
                if x.1.value.is_unknown() || y.1.value.is_unknown() {
                    continue;
                }
                if sup.supersedes(&x.0.id, &y.0.id) || sup.supersedes(&y.0.id, &x.0.id) {
                    continue;
                }
                let (rx, ry) = (x.1.level.rank(), y.1.level.rank());
                if rx == ry {
                    let (a, b) = if x.0.id <= y.0.id { (x, y) } else { (y, x) };
                    out.push(Finding {
                        severity: Severity::Error,
                        kind: FindingKind::Conflict,
                        sheet: a.0.id.clone(),
                        subject: Some(subject.to_string()),
                        key: Some(key.to_string()),
                        a: Some(side(a)),
                        b: Some(side(b)),
                        message: format!(
                            "same level ({}), no supersession; needs a decision",
                            a.1.level
                        ),
                    });
                } else {
                    let (w, l) = if rx > ry { (x, y) } else { (y, x) };
                    out.push(Finding {
                        severity: Severity::Warning,
                        kind: FindingKind::LevelResolved,
                        sheet: w.0.id.clone(),
                        subject: Some(subject.to_string()),
                        key: Some(key.to_string()),
                        a: Some(side(w)),
                        b: Some(side(l)),
                        message: format!(
                            "resolved in favour of the {} fact over the {} fact",
                            w.1.level, l.1.level
                        ),
                    });
                }
            }
        }
    }
    out
}

/// The winning fact for one key: drop facts from superseded sheets, ignore
/// `unknown` while a known value exists, then highest level, then latest document date.
pub(crate) fn winner<'a>(cands: &[Candidate<'a>], sup: &Supersession<'_>) -> Option<Candidate<'a>> {
    let alive: Vec<Candidate<'a>> = cands
        .iter()
        .filter(|c| {
            !cands
                .iter()
                .any(|o| !std::ptr::eq(o.0, c.0) && sup.supersedes(&o.0.id, &c.0.id))
        })
        .copied()
        .collect();
    let pool: Vec<Candidate<'a>> = if alive.iter().any(|c| !c.1.value.is_unknown()) {
        alive
            .into_iter()
            .filter(|c| !c.1.value.is_unknown())
            .collect()
    } else {
        alive
    };
    pool.into_iter().max_by(|a, b| {
        (a.1.level.rank(), a.0.doc_date, &a.0.id).cmp(&(b.1.level.rank(), b.0.doc_date, &b.0.id))
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::model::Config;
    use crate::parse::{Location, parse_sheet};

    pub(crate) fn sheet(id: &str, supersedes: &[&str], facts: &[&str]) -> Sheet {
        let sup = if supersedes.is_empty() {
            String::new()
        } else {
            format!("supersedes: [{}]\n", supersedes.join(", "))
        };
        let text = format!(
            "---\nid: {id}\ntitle: T\nvault: v\ntype: letter\nsubject: s\ncounterparty: C\ndoc_date: {}\nsource: x\nstatus: open\nreviewed: 2026-01-01\n{sup}facts:{}\n---\n",
            &id[..10],
            if facts.is_empty() {
                " []".to_string()
            } else {
                facts
                    .iter()
                    .map(|f| format!("\n  - {f}"))
                    .collect::<Vec<_>>()
                    .join("")
            }
        );
        let loc = Location {
            vault: "v",
            file_stem: id,
            rel_path: "v/akten/x.md",
        };
        let p = parse_sheet(&text, &loc, &Config::default());
        assert!(p.issues.is_empty(), "{:?}", p.issues);
        p.sheet.unwrap()
    }

    fn run(sheets: &[Sheet]) -> Vec<Finding> {
        let sup = Supersession::new(sheets);
        let refs: Vec<&Sheet> = sheets.iter().collect();
        subject_findings("s", &refs, &sup)
    }

    const A: &str = "2026-01-01-a-x";
    const B: &str = "2026-02-01-b-x";
    const C: &str = "2026-03-01-c-x";

    #[test]
    fn equal_levels_conflict_is_error() {
        let s = [
            sheet(
                A,
                &[],
                &["{key: rate, value: 635.11, unit: EUR, level: document}"],
            ),
            sheet(
                B,
                &[],
                &["{key: rate, value: 635.10, unit: EUR, level: document}"],
            ),
        ];
        let f = run(&s);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].severity, Severity::Error);
        assert_eq!(f[0].kind, FindingKind::Conflict);
        assert_eq!(f[0].key.as_deref(), Some("rate"));
        assert_eq!(f[0].a.as_ref().unwrap().sheet, A);
        assert_eq!(f[0].b.as_ref().unwrap().sheet, B);
    }

    #[test]
    fn numeric_equality_is_no_conflict() {
        let s = [
            sheet(
                A,
                &[],
                &["{key: rate, value: 635.1, unit: EUR, level: document}"],
            ),
            sheet(
                B,
                &[],
                &["{key: rate, value: 635.10, unit: EUR, level: document}"],
            ),
        ];
        assert!(run(&s).is_empty());
    }

    #[test]
    fn different_levels_warn_for_higher() {
        let s = [
            sheet(A, &[], &["{key: ends, value: 2027-01-16, level: user}"]),
            sheet(B, &[], &["{key: ends, value: 2027-01-17, level: document}"]),
        ];
        let f = run(&s);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].severity, Severity::Warning);
        assert_eq!(f[0].kind, FindingKind::LevelResolved);
        assert_eq!(f[0].a.as_ref().unwrap().sheet, B);
        assert_eq!(
            f[0].a.as_ref().unwrap().level,
            crate::model::Level::Document
        );
    }

    #[test]
    fn supersession_is_silent_and_transitive() {
        let facts = |v: &str| [format!("{{key: rate, value: {v}, level: document}}")];
        let f1 = facts("1");
        let f2 = facts("2");
        let f3 = facts("3");
        let direct = [sheet(A, &[], &[&f1[0]]), sheet(B, &[A], &[&f2[0]])];
        assert!(run(&direct).is_empty());
        let chain = [
            sheet(A, &[], &[&f1[0]]),
            sheet(B, &[A], &["{key: other, value: 1, level: document}"]),
            sheet(C, &[B], &[&f3[0]]),
        ];
        assert!(run(&chain).is_empty());
        let sup = Supersession::new(&chain);
        assert!(sup.supersedes(C, A));
        assert!(!sup.supersedes(A, C));
    }

    #[test]
    fn unknown_never_conflicts() {
        let s = [
            sheet(A, &[], &["{key: k, value: unknown, level: document}"]),
            sheet(B, &[], &["{key: k, value: 5, level: document}"]),
        ];
        assert!(run(&s).is_empty());
    }

    #[test]
    fn supersession_cycle_terminates() {
        let s = [sheet(A, &[B], &[]), sheet(B, &[A], &[])];
        let sup = Supersession::new(&s);
        assert!(sup.supersedes(A, B));
        assert!(!sup.supersedes(A, C));
    }

    #[test]
    fn winner_rules() {
        let s = [
            sheet(A, &[], &["{key: k, value: 1, level: estimate, note: n}"]),
            sheet(B, &[], &["{key: k, value: 2, level: document}"]),
            sheet(C, &[], &["{key: k, value: unknown, level: document}"]),
        ];
        let sup = Supersession::new(&s);
        let refs: Vec<&Sheet> = s.iter().collect();
        let g = group_by_key(&refs);
        let w = winner(&g["k"], &sup).unwrap();
        assert_eq!(w.0.id, B);
        // Superseding sheet wins even at a lower level.
        let s2 = [
            sheet(A, &[], &["{key: k, value: 1, level: document}"]),
            sheet(B, &[A], &["{key: k, value: 2, level: user}"]),
        ];
        let sup = Supersession::new(&s2);
        let refs: Vec<&Sheet> = s2.iter().collect();
        let g = group_by_key(&refs);
        assert_eq!(winner(&g["k"], &sup).unwrap().0.id, B);
    }
}
