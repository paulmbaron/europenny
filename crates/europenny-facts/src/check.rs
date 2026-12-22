//! Integrity check across the sheets of one subject. See "Integrity rules" in docs/SCHEMA.md.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::compare::{Agreement, compare};
use crate::model::{Fact, Scope, Sheet};
use crate::report::{Finding, FindingKind, Severity, Side};
use crate::vocab::{KeyDef, KeyReading, Vocabulary};

/// Transitive supersession over sheet ids. Sheets that sit in a supersession loop are
/// never counted as replaced: a loop is an error, and nothing disappears because of it.
pub(crate) struct Supersession<'a> {
    direct: HashMap<&'a str, Vec<&'a str>>,
    looped: HashSet<&'a str>,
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
        let mut sup = Supersession {
            direct,
            looped: HashSet::new(),
        };
        let ids: Vec<&str> = sup.direct.keys().copied().collect();
        sup.looped = ids
            .into_iter()
            .filter(|id| sup.reach(id).contains(id))
            .collect();
        sup
    }

    /// Everything reachable from `a` through one or more edges.
    fn reach(&self, a: &'a str) -> HashSet<&'a str> {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut stack: Vec<&str> = self.direct.get(a).cloned().unwrap_or_default();
        while let Some(cur) = stack.pop() {
            if seen.insert(cur)
                && let Some(next) = self.direct.get(cur)
            {
                stack.extend(next.iter().copied());
            }
        }
        seen
    }

    /// The loops (strongly connected sets of two or more sheets), each sorted.
    /// A sheet that supersedes only itself is reported separately.
    pub(crate) fn loops(&self) -> Vec<Vec<String>> {
        let mut out: Vec<Vec<String>> = Vec::new();
        let mut done: HashSet<&str> = HashSet::new();
        let mut ids: Vec<&str> = self.looped.iter().copied().collect();
        ids.sort_unstable();
        for x in ids {
            if done.contains(x) {
                continue;
            }
            let rx = self.reach(x);
            let mut comp: Vec<&str> = rx
                .iter()
                .copied()
                .filter(|y| self.looped.contains(y) && self.reach(y).contains(x))
                .collect();
            if !comp.contains(&x) {
                comp.push(x);
            }
            comp.sort_unstable();
            done.extend(comp.iter().copied());
            if comp.len() > 1 {
                out.push(comp.into_iter().map(str::to_string).collect());
            }
        }
        out
    }

    /// True if sheet `a` replaces sheet `b`, directly or through a chain. The chain
    /// never runs through a sheet that is part of a loop, and a looped sheet is never replaced.
    pub(crate) fn supersedes(&self, a: &str, b: &str) -> bool {
        if self.looped.contains(b) {
            return false;
        }
        let mut seen: HashSet<&str> = HashSet::new();
        let mut stack = vec![a];
        while let Some(cur) = stack.pop() {
            if !seen.insert(cur) {
                continue;
            }
            if let Some(next) = self.direct.get(cur) {
                for n in next {
                    if self.looped.contains(n) {
                        continue;
                    }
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

/// The name each written key of one subject is compared under: the canonical
/// key for an alias of the vocabulary, else the key as written.
/// Also records which facts are document-scoped (see [`Vocabulary::scope_of`]).
#[derive(Debug, Clone, Default)]
pub(crate) struct KeyNames {
    renamed: HashMap<String, String>,
    /// (sheet id, written key) of every document-scoped fact.
    document: HashSet<(String, String)>,
    /// The vocabulary entry of each canonical key: it decides what counts
    /// as a difference.
    defs: HashMap<String, KeyDef>,
}

impl KeyNames {
    /// Read every key of `sheets` with `vocab` for `subject_type`.
    pub(crate) fn new(sheets: &[&Sheet], vocab: &Vocabulary, subject_type: Option<&str>) -> Self {
        let mut renamed = HashMap::new();
        let mut document = HashSet::new();
        let mut defs = HashMap::new();
        for s in sheets {
            for f in &s.facts {
                let canonical = match vocab.read_key(&f.key, subject_type) {
                    KeyReading::Alias { canonical } => {
                        renamed.insert(f.key.clone(), canonical.clone());
                        canonical
                    }
                    _ => f.key.clone(),
                };
                if vocab.scope_of(&canonical, f.scope, s.doc_type.as_deref()) == Scope::Document {
                    document.insert((s.id.clone(), f.key.clone()));
                }
                if let Some(d) = vocab.key(&canonical)
                    && !defs.contains_key(&canonical)
                {
                    defs.insert(canonical, d.clone());
                }
            }
        }
        KeyNames {
            renamed,
            document,
            defs,
        }
    }

    /// How two facts of one key relate (see [`compare`]).
    pub(crate) fn compare(&self, x: &Fact, y: &Fact) -> Agreement {
        compare(
            self.defs.get(self.canonical(&x.key)),
            &x.value,
            x.unit.as_deref(),
            &y.value,
            y.unit.as_deref(),
        )
    }

    /// True unless the two facts contradict each other.
    pub(crate) fn agree(&self, x: &Fact, y: &Fact) -> bool {
        self.compare(x, y).agrees()
    }

    pub(crate) fn canonical<'a>(&'a self, key: &'a str) -> &'a str {
        self.renamed.get(key).map_or(key, String::as_str)
    }

    /// True for a fact that is true only for its own document.
    pub(crate) fn is_document(&self, c: &Candidate<'_>) -> bool {
        !self.document.is_empty() && self.document.contains(&(c.0.id.clone(), c.1.key.clone()))
    }
}

/// All facts of the given sheets grouped by the name they are compared under.
pub(crate) fn group_by_key<'a>(
    sheets: &[&'a Sheet],
    names: &KeyNames,
) -> BTreeMap<String, Vec<Candidate<'a>>> {
    let mut by_key: BTreeMap<String, Vec<Candidate<'_>>> = BTreeMap::new();
    for s in sheets {
        for f in &s.facts {
            by_key
                .entry(names.canonical(&f.key).to_string())
                .or_default()
                .push((s, f));
        }
    }
    by_key
}

/// `; written as `a` and `b`` when the sides used other names than `key`.
fn written_as(key: &str, sides: &[&Candidate<'_>]) -> String {
    let mut names: Vec<&str> = sides.iter().map(|c| c.1.key.as_str()).collect();
    if names.iter().all(|n| *n == key) {
        return String::new();
    }
    names.dedup();
    let quoted: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
    format!("; written as {}", quoted.join(" and "))
}

pub(crate) fn side(c: &Candidate<'_>) -> Side {
    Side {
        sheet: c.0.id.clone(),
        value: c.1.value.clone(),
        unit: c.1.unit.clone(),
        level: c.1.level,
    }
}

type Rank = (u8, Option<chrono::NaiveDate>, String);

fn rank_of(c: &Candidate<'_>) -> Rank {
    (c.1.level.rank(), c.0.doc_date, c.0.id.clone())
}

/// What the rules say about one key of one subject.
pub(crate) struct KeyResolution<'a> {
    /// The winning fact: highest level, then latest document date.
    pub winner: Option<Candidate<'a>>,
    /// Known facts still current for the key (not replaced by another sheet that holds the key).
    pub alive_known: Vec<Candidate<'a>>,
    /// Equal-level facts that disagree with the winner.
    pub competing: Vec<Candidate<'a>>,
    /// Set when only an `unknown` is current and the winner is the last known value.
    pub newer_unknown: Option<Candidate<'a>>,
    /// For a document-scoped key: the values of the other documents
    /// (superseded ones included), newest first.
    pub earlier: Vec<Candidate<'a>>,
    /// For a document-scoped key: documents of the winner's date that give
    /// another value, with no supersession between them. Shown next to the
    /// winner; no tie is broken silently.
    pub same_date: Vec<Candidate<'a>>,
}

/// [`resolve_key`] with scopes: the standing (subject-scoped) facts of a key
/// resolve as always. When the key has only document-scoped facts, a sheet
/// replaced (through `supersedes`) by another sheet carrying the key never
/// supplies the value; among the rest the newest `doc_date` wins and the
/// others are `earlier`, never compared. Documents of that same date with
/// other values are `same_date`.
pub(crate) fn resolve_scoped<'a>(
    cands: &[Candidate<'a>],
    sup: &Supersession<'_>,
    names: &KeyNames,
) -> KeyResolution<'a> {
    let standing: Vec<Candidate<'a>> = cands
        .iter()
        .filter(|c| !names.is_document(c))
        .copied()
        .collect();
    if !standing.is_empty() {
        return resolve_key(&standing, sup, names);
    }
    let replaced = |c: &Candidate<'_>| {
        cands
            .iter()
            .any(|o| !std::ptr::eq(o.0, c.0) && sup.supersedes(&o.0.id, &c.0.id))
    };
    let newest_first = |a: &Candidate<'_>, b: &Candidate<'_>| {
        (b.0.doc_date, &b.0.id).cmp(&(a.0.doc_date, &a.0.id))
    };
    let (mut live, mut gone): (Vec<Candidate<'a>>, Vec<Candidate<'a>>) =
        cands.iter().copied().partition(|c| !replaced(c));
    live.sort_by(newest_first);
    gone.sort_by(newest_first);
    let winner = live.first().copied();
    let mut same_date = Vec::new();
    let mut earlier = Vec::new();
    for c in live.into_iter().skip(1) {
        match winner {
            Some(w) if c.0.doc_date == w.0.doc_date && !names.agree(c.1, w.1) => same_date.push(c),
            _ => earlier.push(c),
        }
    }
    earlier.extend(gone);
    earlier.sort_by(newest_first);
    KeyResolution {
        winner,
        alive_known: winner
            .filter(|w| !w.1.value.is_unknown())
            .into_iter()
            .collect(),
        competing: Vec::new(),
        newer_unknown: None,
        earlier,
        same_date,
    }
}

pub(crate) fn resolve_key<'a>(
    cands: &[Candidate<'a>],
    sup: &Supersession<'_>,
    names: &KeyNames,
) -> KeyResolution<'a> {
    let alive: Vec<Candidate<'a>> = cands
        .iter()
        .filter(|c| {
            !cands
                .iter()
                .any(|o| !std::ptr::eq(o.0, c.0) && sup.supersedes(&o.0.id, &c.0.id))
        })
        .copied()
        .collect();
    let alive_known: Vec<Candidate<'a>> = alive
        .iter()
        .filter(|c| !c.1.value.is_unknown())
        .copied()
        .collect();
    if let Some(w) = alive_known.iter().max_by_key(|c| rank_of(c)).copied() {
        // Any two live values of the winner's level that contradict each
        // other: of three papers a cent apart each, the first and the last
        // may, though the newest agrees with one.
        let conflict = |x: &Candidate<'_>, y: &Candidate<'_>| {
            !std::ptr::eq(x.0, y.0)
                && x.1.level.rank() == w.1.level.rank()
                && y.1.level.rank() == w.1.level.rank()
                && !names.agree(x.1, y.1)
        };
        let competing = alive_known
            .iter()
            .filter(|c| !std::ptr::eq(c.0, w.0) && alive_known.iter().any(|o| conflict(c, o)))
            .copied()
            .collect();
        return KeyResolution {
            winner: Some(w),
            alive_known,
            competing,
            newer_unknown: None,
            earlier: Vec::new(),
            same_date: Vec::new(),
        };
    }
    // Only unknown values are current. For each, walk back along the supersession chain
    // to the nearest known predecessor; never take a value that a later sheet in that
    // chain replaced.
    let mut best: Option<(Candidate<'a>, Candidate<'a>)> = None; // (known, unknown)
    for u in &alive {
        let known_before: Vec<Candidate<'a>> = cands
            .iter()
            .filter(|k| !k.1.value.is_unknown() && sup.supersedes(&u.0.id, &k.0.id))
            .copied()
            .collect();
        for k in &known_before {
            let replaced_in_chain = cands.iter().any(|m| {
                !std::ptr::eq(m.0, k.0)
                    && !std::ptr::eq(m.0, u.0)
                    && sup.supersedes(&m.0.id, &k.0.id)
                    && sup.supersedes(&u.0.id, &m.0.id)
            });
            if replaced_in_chain {
                continue;
            }
            if best.is_none_or(|(b, _)| rank_of(k) > rank_of(&b)) {
                best = Some((*k, *u));
            }
        }
    }
    match best {
        Some((k, u)) => KeyResolution {
            winner: Some(k),
            alive_known,
            competing: Vec::new(),
            newer_unknown: Some(u),
            earlier: Vec::new(),
            same_date: Vec::new(),
        },
        None => KeyResolution {
            winner: alive.iter().max_by_key(|c| rank_of(c)).copied(),
            alive_known,
            competing: Vec::new(),
            newer_unknown: None,
            earlier: Vec::new(),
            same_date: Vec::new(),
        },
    }
}

/// Conflict, level and unknown-replacement findings for the sheets of one subject.
pub(crate) fn subject_findings(
    subject: &str,
    sheets: &[&Sheet],
    sup: &Supersession<'_>,
    names: &KeyNames,
) -> Vec<Finding> {
    let mut out = Vec::new();
    for (key, cands) in group_by_key(sheets, names) {
        let key = key.as_str();
        // Document-scoped facts are true for their own document only: never
        // compared across sheets, never beat or beaten.
        let cands: Vec<Candidate<'_>> = cands
            .into_iter()
            .filter(|c| !names.is_document(c))
            .collect();
        if cands.is_empty() {
            continue;
        }
        let res = resolve_key(&cands, sup, names);
        let alive = &res.alive_known;
        for i in 0..alive.len() {
            for j in (i + 1)..alive.len() {
                let (x, y) = (&alive[i], &alive[j]);
                if std::ptr::eq(x.0, y.0) {
                    continue;
                }
                if x.1.value == y.1.value && x.1.unit.is_some() != y.1.unit.is_some() {
                    let (a, b) = if x.0.id <= y.0.id { (x, y) } else { (y, x) };
                    out.push(Finding {
                        severity: Severity::Warning,
                        kind: FindingKind::UnitMissing,
                        sheet: a.0.id.clone(),
                        path: Some(a.0.path.clone()),
                        subject: Some(subject.to_string()),
                        key: Some(key.to_string()),
                        a: Some(side(a)),
                        b: Some(side(b)),
                        message: format!(
                            "same value, but only one sheet gives a unit{}",
                            written_as(key, &[a, b])
                        ),
                    });
                    continue;
                }
                if names.agree(x.1, y.1) {
                    continue;
                }
                let unit_only = x.1.value == y.1.value;
                let why = if unit_only {
                    "same value, different units"
                } else {
                    "different values"
                };
                let (rx, ry) = (x.1.level.rank(), y.1.level.rank());
                if rx == ry {
                    let (a, b) = if x.0.id <= y.0.id { (x, y) } else { (y, x) };
                    out.push(Finding {
                        severity: Severity::Error,
                        kind: FindingKind::Conflict,
                        sheet: a.0.id.clone(),
                        path: Some(a.0.path.clone()),
                        subject: Some(subject.to_string()),
                        key: Some(key.to_string()),
                        a: Some(side(a)),
                        b: Some(side(b)),
                        message: format!(
                            "{why}; same level ({}), no supersession; needs a decision{}",
                            a.1.level,
                            written_as(key, &[a, b])
                        ),
                    });
                } else {
                    let (w, l) = if rx > ry { (x, y) } else { (y, x) };
                    out.push(Finding {
                        severity: Severity::Warning,
                        kind: FindingKind::LevelResolved,
                        sheet: w.0.id.clone(),
                        path: Some(w.0.path.clone()),
                        subject: Some(subject.to_string()),
                        key: Some(key.to_string()),
                        a: Some(side(w)),
                        b: Some(side(l)),
                        message: format!(
                            "{why}; resolved in favour of the {} fact over the {} fact{}",
                            w.1.level,
                            l.1.level,
                            written_as(key, &[w, l])
                        ),
                    });
                }
            }
        }
        if let (Some(u), Some(k)) = (&res.newer_unknown, &res.winner) {
            out.push(Finding {
                severity: Severity::Warning,
                kind: FindingKind::UnknownReplaces,
                sheet: u.0.id.clone(),
                path: Some(u.0.path.clone()),
                subject: Some(subject.to_string()),
                key: Some(key.to_string()),
                a: Some(side(u)),
                b: Some(side(k)),
                message: format!(
                    "a newer sheet says unknown; the last known value is kept{}",
                    written_as(key, &[u, k])
                ),
            });
        }
    }
    out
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
        subject_findings("s", &refs, &sup, &KeyNames::default())
    }

    const A: &str = "2026-01-01-a-x";
    const B: &str = "2026-02-01-b-x";
    const C: &str = "2026-03-01-c-x";
    const D: &str = "2026-04-01-d-x";

    fn rate(v: &str) -> String {
        format!("{{key: rate, value: {v}, unit: EUR, level: document}}")
    }

    #[test]
    fn equal_levels_conflict_is_error() {
        let s = [
            sheet(A, &[], &[&rate("498.00")]),
            sheet(B, &[], &[&rate("512.40")]),
        ];
        let f = run(&s);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].severity, Severity::Error);
        assert_eq!(f[0].kind, FindingKind::Conflict);
        assert_eq!(f[0].key.as_deref(), Some("rate"));
        assert_eq!(f[0].a.as_ref().unwrap().sheet, A);
        assert_eq!(f[0].b.as_ref().unwrap().sheet, B);
        assert_eq!(f[0].sheet, A);
        assert_eq!(f[0].path.as_deref(), Some("v/akten/x.md"));
    }

    #[test]
    fn numeric_equality_is_no_conflict() {
        let s = [
            sheet(A, &[], &[&rate("512.4")]),
            sheet(B, &[], &[&rate("\"512.40\"")]),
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
        let direct = [sheet(A, &[], &[&rate("1")]), sheet(B, &[A], &[&rate("2")])];
        assert!(run(&direct).is_empty());
        let chain = [
            sheet(A, &[], &[&rate("1")]),
            sheet(B, &[A], &["{key: other, value: 1, level: document}"]),
            sheet(C, &[B], &[&rate("3")]),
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
    fn units_conflict() {
        let s = [
            sheet(
                A,
                &[],
                &["{key: k, value: 100, unit: EUR, level: document}"],
            ),
            sheet(
                B,
                &[],
                &["{key: k, value: 100, unit: CHF, level: document}"],
            ),
        ];
        let f = run(&s);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].kind, FindingKind::Conflict);
        assert!(f[0].message.contains("different units"));
        let s = [
            sheet(
                A,
                &[],
                &["{key: k, value: 12, unit: months, level: document}"],
            ),
            sheet(B, &[], &["{key: k, value: 12, unit: years, level: user}"]),
        ];
        assert_eq!(run(&s)[0].kind, FindingKind::LevelResolved);
        // A missing unit against a unit, same value: a warning, not an error.
        let s = [
            sheet(A, &[], &["{key: k, value: 12, level: document}"]),
            sheet(
                B,
                &[],
                &["{key: k, value: 12, unit: months, level: document}"],
            ),
        ];
        let f = run(&s);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].kind, FindingKind::UnitMissing);
        assert_eq!(f[0].severity, Severity::Warning);
    }

    #[test]
    fn walk_back_takes_nearest_known_predecessor() {
        // A 100 document; B supersedes A with 200 user; C supersedes B with unknown.
        let s = [
            sheet(A, &[], &["{key: rate, value: 100, level: document}"]),
            sheet(B, &[A], &["{key: rate, value: 200, level: user}"]),
            sheet(C, &[B], &["{key: rate, value: unknown, level: document}"]),
        ];
        let sup = Supersession::new(&s);
        let refs: Vec<&Sheet> = s.iter().collect();
        let g = group_by_key(&refs, &KeyNames::default());
        let r = resolve_key(&g["rate"], &sup, &KeyNames::default());
        let w = r.winner.unwrap();
        assert_eq!(w.0.id, B);
        assert_eq!(w.1.value.to_string(), "200");
        assert_eq!(r.newer_unknown.unwrap().0.id, C);
        let f = run(&s);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].kind, FindingKind::UnknownReplaces);
        assert_eq!(f[0].b.as_ref().unwrap().sheet, B);
    }

    #[test]
    fn unknown_level_is_kept_and_still_conflicts() {
        use crate::model::Level;
        let mut a = sheet(A, &[], &["{key: k, value: 1, level: document}"]);
        a.facts[0].level = Level::Unknown;
        let b = sheet(B, &[], &["{key: k, value: 2, level: estimate, note: n}"]);
        let f = run(&[a.clone(), b]);
        // Unknown ranks below estimate: a warning that the estimate wins.
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].kind, FindingKind::LevelResolved);
        assert_eq!(f[0].a.as_ref().unwrap().sheet, B);
        // Two unknown-level facts that disagree are an error.
        let mut c = sheet(C, &[], &["{key: k, value: 3, level: document}"]);
        c.facts[0].level = Level::Unknown;
        let f = run(&[a, c]);
        assert_eq!(f[0].kind, FindingKind::Conflict);
        assert_eq!(Level::Unknown.rank(), 0);
        assert_eq!(serde_json::to_value(Level::Unknown).unwrap(), "unknown");
    }

    #[test]
    fn supersession_loops_are_detected_and_replace_nothing() {
        let s = [sheet(A, &[B], &[&rate("1")]), sheet(B, &[A], &[&rate("2")])];
        let sup = Supersession::new(&s);
        assert!(!sup.supersedes(A, B) && !sup.supersedes(B, A));
        assert_eq!(sup.loops(), vec![vec![A.to_string(), B.to_string()]]);
        // Both values stay current, so the disagreement is reported, not hidden.
        let f = run(&s);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].kind, FindingKind::Conflict);
        let refs: Vec<&Sheet> = s.iter().collect();
        let g = group_by_key(&refs, &KeyNames::default());
        assert_eq!(
            resolve_key(&g["rate"], &sup, &KeyNames::default())
                .alive_known
                .len(),
            2
        );
        // Longer loop plus an outside sheet that replaces one of its members.
        let s = [
            sheet(A, &[C], &[&rate("1")]),
            sheet(B, &[A], &[&rate("2")]),
            sheet(C, &[B], &[&rate("3")]),
            sheet(D, &[A], &[&rate("4")]),
        ];
        let sup = Supersession::new(&s);
        assert_eq!(sup.loops().len(), 1);
        assert_eq!(sup.loops()[0].len(), 3);
        assert!(!sup.supersedes(D, A));
        // A sheet that supersedes only itself is a loop of one: replaces nothing.
        let s = [sheet(A, &[A], &[&rate("1")])];
        let sup = Supersession::new(&s);
        assert!(sup.loops().is_empty());
        assert!(!sup.supersedes(A, A));
    }

    #[test]
    fn replaced_values_are_not_compared() {
        // A and B disagree but C replaces both.
        let s = [
            sheet(A, &[], &[&rate("1")]),
            sheet(B, &[], &[&rate("2")]),
            sheet(C, &[A, B], &[&rate("3")]),
        ];
        assert!(run(&s).is_empty());
        // A replaced value is not reported against a current one.
        let s = [
            sheet(A, &[], &[&rate("1")]),
            sheet(B, &[], &[&rate("3")]),
            sheet(C, &[A], &[&rate("3")]),
        ];
        assert!(run(&s).is_empty());
    }

    #[test]
    fn newer_unknown_keeps_last_known_and_warns() {
        let s = [
            sheet(A, &[], &[&rate("5")]),
            sheet(B, &[A], &["{key: rate, value: unknown, level: document}"]),
        ];
        let f = run(&s);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].kind, FindingKind::UnknownReplaces);
        assert_eq!(f[0].severity, Severity::Warning);
        let sup = Supersession::new(&s);
        let refs: Vec<&Sheet> = s.iter().collect();
        let g = group_by_key(&refs, &KeyNames::default());
        let r = resolve_key(&g["rate"], &sup, &KeyNames::default());
        assert_eq!(r.winner.unwrap().0.id, A);
        assert_eq!(r.newer_unknown.unwrap().0.id, B);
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
        let g = group_by_key(&refs, &KeyNames::default());
        assert_eq!(
            resolve_key(&g["k"], &sup, &KeyNames::default())
                .winner
                .unwrap()
                .0
                .id,
            B
        );
        let s2 = [
            sheet(A, &[], &["{key: k, value: 1, level: document}"]),
            sheet(B, &[A], &["{key: k, value: 2, level: user}"]),
        ];
        let sup = Supersession::new(&s2);
        let refs: Vec<&Sheet> = s2.iter().collect();
        let g = group_by_key(&refs, &KeyNames::default());
        assert_eq!(
            resolve_key(&g["k"], &sup, &KeyNames::default())
                .winner
                .unwrap()
                .0
                .id,
            B
        );
        // Equal-level disagreement: latest wins and the other is competing.
        let s3 = [
            sheet(A, &[], &["{key: k, value: 1, level: document}"]),
            sheet(B, &[], &["{key: k, value: 2, level: document}"]),
        ];
        let sup = Supersession::new(&s3);
        let refs: Vec<&Sheet> = s3.iter().collect();
        let g = group_by_key(&refs, &KeyNames::default());
        let r = resolve_key(&g["k"], &sup, &KeyNames::default());
        assert_eq!(r.winner.unwrap().0.id, B);
        assert_eq!(r.competing.len(), 1);
        assert_eq!(r.competing[0].0.id, A);
    }
}
