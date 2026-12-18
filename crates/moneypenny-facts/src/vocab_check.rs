//! The vocabulary rules of the check: subject type agreement, type names,
//! aliases, unknown keys, kind mismatches and possible duplicates under two
//! names. See "Vocabulary" in docs/SCHEMA.md.

use std::collections::{BTreeMap, HashMap};

use rust_decimal::Decimal;

use crate::check::{Candidate, KeyNames, Supersession, agree, group_by_key, resolve_scoped, side};
use crate::model::{Fact, Scope, Sheet, Value};
use crate::report::{Finding, FindingKind, Severity};
use crate::vocab::{KeyKind, KeyReading, TypeReading, Vocabulary};

/// How many nearest names a suggestion lists.
const SUGGESTIONS: usize = 3;

/// The subject type of one subject: the latest standard type any of its
/// sheets gives (by document date, then id). A freeform type never overrides
/// a standard one; only when no sheet gives a standard type is the latest
/// freeform type used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SubjectType {
    /// Canonical name for a standard type or alias, the written value for a freeform one.
    pub name: Option<String>,
    /// Each sheet that gives a type, with the name it reads as and whether
    /// that is a standard type, oldest first.
    pub given: Vec<(String, String, bool)>,
}

impl SubjectType {
    pub(crate) fn of(sheets: &[&Sheet], vocab: &Vocabulary) -> Self {
        let mut dated: Vec<&&Sheet> = sheets.iter().filter(|s| s.subject_type.is_some()).collect();
        dated.sort_by(|a, b| (a.doc_date, &a.id).cmp(&(b.doc_date, &b.id)));
        let given: Vec<(String, String, bool)> = dated
            .iter()
            .filter_map(|s| {
                let w = s.subject_type.as_deref()?;
                let name = vocab.read_subject_type(w).name(w);
                let standard = vocab.is_subject_type(&name);
                Some((s.id.clone(), name, standard))
            })
            .collect();
        let name = given
            .iter()
            .rev()
            .find(|g| g.2)
            .or_else(|| given.last())
            .map(|g| g.1.clone());
        SubjectType { name, given }
    }

    /// True when the sheets give different standard types, or, with no
    /// standard type at all, different freeform ones.
    fn disagree(&self) -> bool {
        let any_standard = self.given.iter().any(|g| g.2);
        self.given
            .iter()
            .filter(|g| g.2 == any_standard)
            .any(|g| Some(&g.1) != self.name.as_ref())
    }

    /// True when the subject reads as a standard type.
    fn is_standard(&self) -> bool {
        self.given.iter().any(|g| g.2)
    }
}

/// The subject type and the key names of one subject's sheets.
pub(crate) fn key_names(sheets: &[&Sheet], vocab: &Vocabulary) -> (SubjectType, KeyNames) {
    let st = SubjectType::of(sheets, vocab);
    let names = KeyNames::new(sheets, vocab, st.name.as_deref());
    (st, names)
}

fn finding(
    severity: Severity,
    kind: FindingKind,
    s: &Sheet,
    key: Option<&str>,
    message: String,
) -> Finding {
    Finding {
        severity,
        kind,
        sheet: s.id.clone(),
        path: Some(s.path.clone()),
        subject: Some(s.subject.clone()),
        key: key.map(str::to_string),
        a: None,
        b: None,
        message,
    }
}

fn nearest(list: &[String]) -> String {
    if list.is_empty() {
        String::new()
    } else {
        format!(" (nearest: {})", list.join(", "))
    }
}

/// True for a unit that names a currency: an ISO code (`EUR`, `eur`), `€`,
/// or cents, optionally per something (`EUR/kWh`, `ct/kWh`).
pub(crate) fn is_currency_unit(unit: &str) -> bool {
    let first = unit
        .trim()
        .split(['/', ' '])
        .next()
        .unwrap_or_default()
        .trim();
    let lower = first.to_ascii_lowercase();
    first == "€"
        || matches!(lower.as_str(), "ct" | "cent" | "cents")
        || (first.len() == 3
            && first.chars().all(|c| c.is_ascii_alphabetic())
            && (first.chars().all(|c| c.is_ascii_uppercase())
                || matches!(lower.as_str(), "eur" | "chf" | "usd" | "gbp")))
}

/// Text values that are legitimate for a date key: there is no such date
/// (an open-ended contract) or it is not known.
const OPEN_DATE_WORDS: &[&str] = &["", "none", "n/a", "open", "unbefristet", "unknown"];

/// Why `f`'s value does not fit `kind`, if it does not.
pub(crate) fn kind_problem(
    key: &str,
    kind: KeyKind,
    value: &Value,
    unit: Option<&str>,
) -> Option<String> {
    match kind {
        KeyKind::Money => match value {
            Value::Number(_) if !unit.is_some_and(is_currency_unit) => Some(format!(
                "`{key}` is an amount of money; give a currency unit such as EUR{}",
                unit.map(|u| format!(" (unit is `{u}`)"))
                    .unwrap_or_default()
            )),
            Value::Date(_) => Some(format!(
                "`{key}` is an amount of money, but the value is a date"
            )),
            Value::Bool(_) => Some(format!(
                "`{key}` is an amount of money, but the value is true or false"
            )),
            _ => None,
        },
        KeyKind::Date => match value {
            Value::Date(_) => None,
            v if v.is_unknown() => None,
            // An open-ended contract has no end date.
            Value::Text(t) if OPEN_DATE_WORDS.contains(&t.trim().to_lowercase().as_str()) => None,
            v => Some(format!(
                "`{key}` is a date; `{v}` is not an ISO date (YYYY-MM-DD), unknown or none"
            )),
        },
        _ => None,
    }
}

/// Nearest standard keys for a key outside the vocabulary, remembered per
/// key and subject type for one check: the scan over the vocabulary is the
/// costly part, and a grown folder writes the same key on many sheets.
#[derive(Debug, Default)]
pub(crate) struct Suggestions(HashMap<(String, Option<String>), String>);

impl Suggestions {
    fn keys(&mut self, vocab: &Vocabulary, key: &str, stype: Option<&str>) -> String {
        self.0
            .entry((key.to_string(), stype.map(str::to_string)))
            .or_insert_with(|| nearest(&vocab.suggest_keys(key, stype, SUGGESTIONS)))
            .clone()
    }
}

/// The vocabulary findings for the sheets of one subject.
pub(crate) fn vocab_findings(
    sheets: &[&Sheet],
    vocab: &Vocabulary,
    sup: &Supersession<'_>,
    suggestions: &mut Suggestions,
) -> Vec<Finding> {
    let mut out = Vec::new();
    let (st, names) = key_names(sheets, vocab);
    let stype = st.name.as_deref();

    // Subject type: agreement and type names.
    if st.disagree()
        && let Some(name) = &st.name
        && let Some((last_id, _, _)) = st.given.iter().rev().find(|g| &g.1 == name)
        && let Some(s) = sheets.iter().find(|s| &s.id == last_id)
    {
        let standard = st.is_standard();
        let list: Vec<String> = st
            .given
            .iter()
            .filter(|g| g.2 == standard)
            .map(|(id, n, _)| format!("{n} ({id})"))
            .collect();
        let how = if standard {
            format!("keys are read as `{name}`, from the latest sheet")
        } else {
            format!(
                "none is a standard type, so no type-specific aliases are applied, only the generic keys; the subject is shown as `{name}`, from the latest sheet"
            )
        };
        out.push(finding(
            Severity::Warning,
            FindingKind::SubjectType,
            s,
            None,
            format!(
                "the sheets of this subject give different subject types: {}; {how}",
                list.join(", ")
            ),
        ));
    }
    for s in sheets {
        if let Some(w) = &s.subject_type {
            match vocab.read_subject_type(w) {
                TypeReading::Alias { canonical } => out.push(finding(
                    Severity::Info,
                    FindingKind::TypeName,
                    s,
                    None,
                    format!("subject type `{w}` is read as `{canonical}`"),
                )),
                TypeReading::Freeform if st.is_standard() => out.push(finding(
                    Severity::Info,
                    FindingKind::TypeName,
                    s,
                    None,
                    format!(
                        "freeform type `{w}`; the subject is read as {}",
                        stype.unwrap_or_default()
                    ),
                )),
                TypeReading::Freeform => out.push(finding(
                    Severity::Info,
                    FindingKind::TypeName,
                    s,
                    None,
                    format!(
                        "subject type `{w}` is not in the standard list{}; allowed - only the generic keys apply to it",
                        nearest(&vocab.suggest_subject_types(w, SUGGESTIONS))
                    ),
                )),
                _ => {}
            }
        }
        if let Some(w) = &s.doc_type {
            match vocab.read_document_type(w) {
                TypeReading::Alias { canonical } => out.push(finding(
                    Severity::Info,
                    FindingKind::TypeName,
                    s,
                    None,
                    format!("type `{w}` is read as `{canonical}`"),
                )),
                TypeReading::Freeform => out.push(finding(
                    Severity::Info,
                    FindingKind::TypeName,
                    s,
                    None,
                    format!(
                        "type `{w}` is not in the standard list{}; allowed",
                        nearest(&vocab.suggest_document_types(w, SUGGESTIONS))
                    ),
                )),
                _ => {}
            }
        }
    }

    // Keys, sheet by sheet.
    for s in sheets {
        let mut unknown: Vec<String> = Vec::new();
        let mut by_name: BTreeMap<&str, Vec<&Fact>> = BTreeMap::new();
        for f in &s.facts {
            let canonical = names.canonical(&f.key);
            by_name.entry(canonical).or_default().push(f);
            match vocab.read_key(&f.key, stype) {
                KeyReading::Alias { canonical } => out.push(finding(
                    Severity::Warning,
                    FindingKind::Alias,
                    s,
                    Some(&canonical),
                    format!("`{}` is read as `{canonical}`; write `{canonical}`", f.key),
                )),
                KeyReading::Ambiguous { candidates } => unknown.push(format!(
                    "{} (could be {}; set subject_type)",
                    f.key,
                    candidates.join(" or ")
                )),
                KeyReading::Unknown => unknown.push(format!(
                    "{}{}",
                    f.key,
                    suggestions.keys(vocab, &f.key, stype)
                )),
                _ => {}
            }
            if let Some(def) = vocab.key(canonical)
                && let Some(why) = kind_problem(canonical, def.kind, &f.value, f.unit.as_deref())
            {
                out.push(finding(
                    Severity::Warning,
                    FindingKind::KindMismatch,
                    s,
                    Some(canonical),
                    why,
                ));
            }
        }
        for (canonical, written) in &by_name {
            if written.len() < 2 {
                continue;
            }
            let first = written[0];
            let differ = written.iter().any(|f| {
                f.value != first.value
                    || matches!((&f.unit, &first.unit), (Some(a), Some(b)) if a != b)
            });
            if differ {
                // Two names for one key with different values: a conflict like
                // any other, inside one sheet.
                let quoted: Vec<String> = written
                    .iter()
                    .map(|f| {
                        let unit = f
                            .unit
                            .as_deref()
                            .map(|u| format!(" {u}"))
                            .unwrap_or_default();
                        format!("`{}` ({}{unit})", f.key, f.value)
                    })
                    .collect();
                out.push(Finding {
                    severity: Severity::Error,
                    kind: FindingKind::Conflict,
                    sheet: s.id.clone(),
                    path: Some(s.path.clone()),
                    subject: Some(s.subject.clone()),
                    key: Some(canonical.to_string()),
                    a: Some(side(&(*s, written[0]))),
                    b: Some(side(&(*s, written[1]))),
                    message: format!(
                        "`{canonical}` is given twice on this sheet with different values, as {}; needs a decision",
                        quoted.join(" and ")
                    ),
                });
            } else {
                let quoted: Vec<String> = written.iter().map(|f| format!("`{}`", f.key)).collect();
                out.push(finding(
                    Severity::Warning,
                    FindingKind::Alias,
                    s,
                    Some(canonical),
                    format!(
                        "`{canonical}` is given twice on this sheet, as {}; keep one",
                        quoted.join(" and ")
                    ),
                ));
            }
        }
        if !unknown.is_empty() {
            out.push(finding(
                Severity::Info,
                FindingKind::UnknownKey,
                s,
                None,
                format!(
                    "keys outside the vocabulary: {}; fine when nothing fits, but reuse a key this subject already has",
                    unknown.join(", ")
                ),
            ));
        }
    }

    let groups = group_by_key(sheets, &names);
    out.extend(scope_notes(sheets, vocab, &names, &groups, sup));
    out.extend(possible_duplicates(&groups, vocab, &names, sup, sheets));
    out
}

/// At most this many scope notes are listed per sheet, then a count.
const MAX_SCOPE_NOTES: usize = 5;

fn scope_words(s: Scope) -> &'static str {
    match s {
        Scope::Document => "per-document",
        Scope::Subject => "as a standing term",
    }
}

fn value_text(f: &Fact) -> String {
    let unit = f
        .unit
        .as_deref()
        .map(|u| format!(" {u}"))
        .unwrap_or_default();
    format!("{}{unit}", f.value)
}

/// Where a scope could hide something, as info notes: a per-fact `scope`
/// against the vocabulary; a key outside the vocabulary taken as
/// per-document from the document type while another sheet of the subject
/// gives it as a standing term with another value; documents of the same
/// date giving different values for a per-document key.
fn scope_notes(
    sheets: &[&Sheet],
    vocab: &Vocabulary,
    names: &KeyNames,
    groups: &BTreeMap<String, Vec<Candidate<'_>>>,
    sup: &Supersession<'_>,
) -> Vec<Finding> {
    let mut out = Vec::new();
    for s in sheets {
        let mut notes: Vec<Finding> = Vec::new();
        for f in &s.facts {
            let canonical = names.canonical(&f.key);
            let def = vocab.key(canonical);
            if let Some(given) = f.scope {
                if let Some(d) = def
                    && d.scope != given
                {
                    notes.push(finding(
                        Severity::Info,
                        FindingKind::Scope,
                        s,
                        Some(canonical),
                        format!(
                            "`{canonical}` is marked {} here; the vocabulary treats it {}",
                            scope_words(given),
                            scope_words(d.scope)
                        ),
                    ));
                }
                continue;
            }
            if def.is_some() {
                continue;
            }
            let Some(dt) = vocab.per_document_type(s.doc_type.as_deref()) else {
                continue;
            };
            // The newest other sheet that gives the key as a standing term
            // with another value: the card shows that one, not this.
            let other = groups.get(canonical).and_then(|cands| {
                cands
                    .iter()
                    .filter(|c| !std::ptr::eq(c.0, *s) && !names.is_document(c) && !agree(c.1, f))
                    .max_by(|a, b| (a.0.doc_date, &a.0.id).cmp(&(b.0.doc_date, &b.0.id)))
            });
            if let Some(o) = other {
                let article = if dt.starts_with(['a', 'e', 'i', 'o', 'u']) {
                    "an"
                } else {
                    "a"
                };
                let mut n = finding(
                    Severity::Info,
                    FindingKind::Scope,
                    s,
                    Some(canonical),
                    format!(
                        "`{canonical}` differs from {} in {}; treated as per-document because this is {article} {dt}; if it is a standing term, set scope: subject",
                        value_text(o.1),
                        o.0.id
                    ),
                );
                n.a = Some(side(&(*s, f)));
                n.b = Some(side(o));
                notes.push(n);
            }
        }
        let more = notes.len().saturating_sub(MAX_SCOPE_NOTES);
        out.extend(notes.into_iter().take(MAX_SCOPE_NOTES));
        if more > 0 {
            out.push(finding(
                Severity::Info,
                FindingKind::Scope,
                s,
                None,
                format!("{more} more scope notes on this sheet are not listed"),
            ));
        }
    }
    for (key, cands) in groups {
        let res = resolve_scoped(cands, sup, names);
        let Some(w) = res.winner else {
            continue;
        };
        for c in &res.same_date {
            let date = w.0.doc_date.map(|d| d.to_string()).unwrap_or_default();
            let mut n = finding(
                Severity::Info,
                FindingKind::Scope,
                w.0,
                Some(key),
                format!(
                    "`{key}` is {} in {} and {} in {}, both dated {date}; both are shown - if one replaces the other, set supersedes",
                    value_text(w.1),
                    w.0.id,
                    value_text(c.1),
                    c.0.id
                ),
            );
            n.a = Some(side(&w));
            n.b = Some(side(c));
            out.push(n);
        }
    }
    out
}

/// True when the vocabulary knows `a` and `b` to be different things.
fn known_different(vocab: &Vocabulary, a: &str, b: &str, value: &Value) -> bool {
    let (Some(da), Some(db)) = (vocab.key(a), vocab.key(b)) else {
        return false;
    };
    let net_gross = |x: &str, y: &str| x.ends_with("_net") && y.ends_with("_gross");
    da.kind != db.kind
        || matches!((da.cadence, db.cadence), (Some(x), Some(y)) if x != y)
        || net_gross(a, b)
        || net_gross(b, a)
        // Two known date keys often fall on the same day (start and handover).
        || matches!(value, Value::Date(_))
}

/// Not zero, and equal, or apart by at most 0.02 in the unit (rounding of
/// cents), or by at most 0.01 percent of the larger.
fn close(a: &Decimal, b: &Decimal) -> bool {
    if a.is_zero() || b.is_zero() {
        return false;
    }
    let diff = (a - b).abs();
    diff <= Decimal::new(2, 2) || diff * Decimal::from(10_000) <= a.abs().max(b.abs())
}

/// Current facts of one subject under different names that may be one fact.
fn possible_duplicates<'a>(
    groups: &BTreeMap<String, Vec<Candidate<'a>>>,
    vocab: &Vocabulary,
    names: &KeyNames,
    sup: &Supersession<'_>,
    sheets: &[&Sheet],
) -> Vec<Finding> {
    let current: Vec<(String, Candidate<'a>)> = groups
        .iter()
        .filter_map(|(key, cands)| {
            let w = resolve_scoped(cands, sup, names).winner?;
            (!w.1.value.is_unknown()).then_some((key.clone(), w))
        })
        .collect();
    // Union-find over the pairs that may be one fact: one line per group.
    let mut parent: Vec<usize> = (0..current.len()).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    for i in 0..current.len() {
        for j in (i + 1)..current.len() {
            let ((ka, a), (kb, b)) = (&current[i], &current[j]);
            if a.1.unit != b.1.unit {
                continue;
            }
            let same = match (&a.1.value, &b.1.value) {
                (Value::Number(x), Value::Number(y)) => close(x, y),
                (Value::Date(x), Value::Date(y)) => x == y,
                _ => false,
            };
            if !same || known_different(vocab, ka, kb, &a.1.value) {
                continue;
            }
            let (ri, rj) = (root(&mut parent, i), root(&mut parent, j));
            if ri != rj {
                parent[rj] = ri;
            }
        }
    }
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in 0..current.len() {
        let r = root(&mut parent, i);
        groups.entry(r).or_default().push(i);
    }
    let mut out = Vec::new();
    let mut per_sheet: BTreeMap<String, usize> = BTreeMap::new();
    for members in groups.values().filter(|m| m.len() > 1) {
        let (_, first) = &current[members[0]];
        let (_, second) = &current[members[1]];
        let shown = per_sheet.entry(first.0.id.clone()).or_default();
        *shown += 1;
        if *shown > MAX_DUPLICATE_GROUPS {
            continue;
        }
        let mut list: Vec<String> = members
            .iter()
            .take(MAX_DUPLICATE_NAMES)
            .map(|&i| format!("`{}`", current[i].0))
            .collect();
        if members.len() > MAX_DUPLICATE_NAMES {
            list.push(format!("{} more", members.len() - MAX_DUPLICATE_NAMES));
        }
        let names_text = match list.split_last() {
            Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
            _ => list.join(""),
        };
        out.push(Finding {
            severity: Severity::Info,
            kind: FindingKind::PossibleDuplicate,
            sheet: first.0.id.clone(),
            path: Some(first.0.path.clone()),
            subject: Some(first.0.subject.clone()),
            key: None,
            a: Some(side(first)),
            b: Some(side(second)),
            message: format!(
                "possibly the same fact under {} names: {names_text} (about {}); if so, keep one key",
                members.len(),
                first.1.value
            ),
        });
    }
    for (id, n) in per_sheet {
        if n <= MAX_DUPLICATE_GROUPS {
            continue;
        }
        if let Some(s) = sheets.iter().find(|s| s.id == id) {
            out.push(finding(
                Severity::Info,
                FindingKind::PossibleDuplicate,
                s,
                None,
                format!(
                    "{} more groups of possibly duplicated keys on this sheet are not listed",
                    n - MAX_DUPLICATE_GROUPS
                ),
            ));
        }
    }
    out
}

/// At most this many groups of possible duplicates are listed per sheet.
const MAX_DUPLICATE_GROUPS: usize = 5;
/// At most this many key names are listed per group.
const MAX_DUPLICATE_NAMES: usize = 5;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::subject_findings;
    use crate::model::{Config, Scope};
    use crate::parse::{Location, parse_sheet};

    fn sheet(id: &str, extra: &str, facts: &[&str]) -> Sheet {
        let text = format!(
            "---\nid: {id}\ntitle: T\nvault: v\ntype: letter\nsubject: s\n{extra}counterparty: C\ndoc_date: {}\nsource: x\nstatus: open\nreviewed: 2026-01-01\nfacts:{}\n---\n",
            &id[..10],
            facts
                .iter()
                .map(|f| format!("\n  - {f}"))
                .collect::<String>()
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

    fn all(sheets: &[Sheet]) -> Vec<Finding> {
        let v = Vocabulary::standard().unwrap();
        let sup = Supersession::new(sheets);
        let refs: Vec<&Sheet> = sheets.iter().collect();
        let (_, names) = key_names(&refs, &v);
        let mut f = subject_findings("s", &refs, &sup, &names);
        f.extend(vocab_findings(&refs, &v, &sup, &mut Suggestions::default()));
        f
    }

    fn of_kind(f: &[Finding], k: FindingKind) -> Vec<&Finding> {
        f.iter().filter(|x| x.kind == k).collect()
    }

    const A: &str = "2026-01-01-a-x";
    const B: &str = "2026-02-01-b-x";

    #[test]
    fn alias_conflict_is_found() {
        let s = [
            sheet(
                A,
                "",
                &["{key: leasingrate, value: 635.11, unit: EUR, level: document}"],
            ),
            sheet(
                B,
                "",
                &["{key: monthly_rate, value: 635.10, unit: EUR, level: document}"],
            ),
        ];
        let f = all(&s);
        let c = of_kind(&f, FindingKind::Conflict);
        assert_eq!(c.len(), 1, "{f:?}");
        assert_eq!(c[0].key.as_deref(), Some("monthly_rate"));
        assert_eq!(c[0].severity, Severity::Error);
        assert!(
            c[0].message
                .ends_with("written as `leasingrate` and `monthly_rate`"),
            "{}",
            c[0].message
        );
        let a = of_kind(&f, FindingKind::Alias);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].severity, Severity::Warning);
        assert_eq!(a[0].sheet, A);
        assert_eq!(
            a[0].message,
            "`leasingrate` is read as `monthly_rate`; write `monthly_rate`"
        );
        // Without the vocabulary the two keys would not meet.
        let refs: Vec<&Sheet> = s.iter().collect();
        let plain = subject_findings("s", &refs, &Supersession::new(&s), &KeyNames::default());
        assert!(plain.is_empty());
    }

    #[test]
    fn type_dependent_alias_follows_subject_type() {
        let ins = [
            sheet(
                A,
                "subject_type: insurance\n",
                &["{key: monatsbeitrag, value: 12.90, unit: EUR, level: document}"],
            ),
            sheet(
                B,
                "",
                &["{key: monthly_premium, value: 12.99, unit: EUR, level: document}"],
            ),
        ];
        let f = all(&ins);
        assert_eq!(
            of_kind(&f, FindingKind::Conflict)[0].key.as_deref(),
            Some("monthly_premium")
        );
        let mem = [
            sheet(
                A,
                "subject_type: Mitgliedschaft\n",
                &["{key: monatsbeitrag, value: 44.90, unit: EUR, level: document}"],
            ),
            sheet(
                B,
                "",
                &["{key: monthly_fee, value: 49.90, unit: EUR, level: document}"],
            ),
        ];
        let f = all(&mem);
        assert_eq!(
            of_kind(&f, FindingKind::Conflict)[0].key.as_deref(),
            Some("monthly_fee")
        );
        let t = of_kind(&f, FindingKind::TypeName);
        assert_eq!(
            t[0].message,
            "subject type `mitgliedschaft` is read as `membership`"
        );
        assert_eq!(t[0].severity, Severity::Info);
        // No subject type: ambiguous, so not merged, and named in the summary.
        let none = [
            sheet(
                A,
                "",
                &["{key: monatsbeitrag, value: 44.90, unit: EUR, level: document}"],
            ),
            sheet(
                B,
                "",
                &["{key: monthly_fee, value: 49.90, unit: EUR, level: document}"],
            ),
        ];
        let f = all(&none);
        assert!(of_kind(&f, FindingKind::Conflict).is_empty());
        let u = of_kind(&f, FindingKind::UnknownKey);
        assert_eq!(u.len(), 1);
        assert!(
            u[0].message.contains(
                "monatsbeitrag (could be monthly_fee or monthly_premium; set subject_type)"
            ),
            "{}",
            u[0].message
        );
    }

    #[test]
    fn unknown_keys_are_one_info_line_per_sheet() {
        let s = [sheet(
            A,
            "subject_type: lease\n",
            &[
                "{key: monthly_rate_brutto, value: 635.10, unit: EUR, level: document}",
                "{key: wants_to_cancel, value: true, level: user}",
                "{key: end_date, value: 2029-04-17, level: document}",
            ],
        )];
        let f = all(&s);
        let u = of_kind(&f, FindingKind::UnknownKey);
        assert_eq!(u.len(), 1, "{f:?}");
        assert_eq!(u[0].severity, Severity::Info);
        assert!(
            u[0].message.starts_with(
                "keys outside the vocabulary: monthly_rate_brutto (nearest: monthly_rate_gross"
            ),
            "{}",
            u[0].message
        );
        assert!(
            u[0].message.contains(", wants_to_cancel"),
            "{}",
            u[0].message
        );
        assert!(f.iter().all(|x| x.severity == Severity::Info), "{f:?}");
    }

    #[test]
    fn duplicates_under_two_names() {
        // Equal amounts under an unknown and a known key: info.
        let s = [sheet(
            A,
            "subject_type: lease\n",
            &[
                "{key: monthly_rate, value: 635.10, unit: EUR, level: document}",
                "{key: contract_rate_eur, value: 635.10, unit: EUR, level: document}",
            ],
        )];
        let f = all(&s);
        let d = of_kind(&f, FindingKind::PossibleDuplicate);
        assert_eq!(d.len(), 1, "{f:?}");
        assert_eq!(d[0].severity, Severity::Info);
        assert_eq!(
            d[0].message,
            "possibly the same fact under 2 names: `contract_rate_eur` and `monthly_rate` (about 635.10); if so, keep one key"
        );
        // A rounding cent apart, across sheets.
        let s = [
            sheet(
                A,
                "",
                &["{key: rate_eur, value: 100.00, unit: EUR, level: document}"],
            ),
            sheet(
                B,
                "",
                &["{key: payment_x, value: 100.02, unit: EUR, level: document}"],
            ),
        ];
        assert_eq!(of_kind(&all(&s), FindingKind::PossibleDuplicate).len(), 1);
        // Further apart (1,487.33 against 1,500.00 was flagged before),
        // another unit, or zero: quiet.
        for (x, y) in [
            ("1487.33, unit: EUR", "1500.00, unit: EUR"),
            ("100.00, unit: EUR", "100.90, unit: EUR"),
            ("100, unit: EUR", "100, unit: CHF"),
            ("0, unit: EUR", "0, unit: EUR"),
        ] {
            let s = [sheet(
                A,
                "",
                &[
                    &format!("{{key: p_one, value: {x}, level: document}}"),
                    &format!("{{key: p_two, value: {y}, level: document}}"),
                ],
            )];
            assert!(
                of_kind(&all(&s), FindingKind::PossibleDuplicate).is_empty(),
                "{x} {y}"
            );
        }
        // Net against gross, monthly against yearly, two known dates: the vocabulary knows they differ.
        let s = [sheet(
            A,
            "subject_type: lease\n",
            &[
                "{key: monthly_rate_net, value: 500, unit: EUR, level: document}",
                "{key: monthly_rate_gross, value: 500, unit: EUR, level: document}",
                "{key: monthly_cost, value: 1200, unit: EUR, level: document}",
                "{key: yearly_cost, value: 1200, unit: EUR, level: document}",
                "{key: start_date, value: 2026-01-01, level: document}",
                "{key: delivery_date, value: 2026-01-01, level: document}",
            ],
        )];
        let f = all(&s);
        assert!(
            of_kind(&f, FindingKind::PossibleDuplicate).is_empty(),
            "{f:?}"
        );
        // The same pair without the exemption: an unknown key against a known one.
        let s = [sheet(
            A,
            "subject_type: lease\n",
            &[
                "{key: monthly_rate_net, value: 500, unit: EUR, level: document}",
                "{key: rate_without_vat, value: 500, unit: EUR, level: document}",
                "{key: start_date, value: 2026-01-01, level: document}",
                "{key: begin_of_use, value: 2026-01-01, level: document}",
            ],
        )];
        assert_eq!(of_kind(&all(&s), FindingKind::PossibleDuplicate).len(), 2);
    }

    #[test]
    fn kind_mismatch_on_known_keys() {
        let s = [sheet(
            A,
            "subject_type: lease\n",
            &[
                "{key: monthly_rate, value: 635.10, level: document}",
                "{key: residual_value, value: 14250, unit: km, level: document}",
                "{key: down_payment, value: 2026-01-01, level: document}",
                "{key: end_date, value: soon, level: document}",
                "{key: start_date, value: unknown, level: document}",
                "{key: deposit, value: none, level: document}",
                "{key: transfer_fee, value: 890, unit: ct, level: document}",
            ],
        )];
        let f = all(&s);
        let k = of_kind(&f, FindingKind::KindMismatch);
        let msgs: Vec<&str> = k.iter().map(|x| x.message.as_str()).collect();
        assert_eq!(
            msgs,
            [
                "`monthly_rate` is an amount of money; give a currency unit such as EUR",
                "`residual_value` is an amount of money; give a currency unit such as EUR (unit is `km`)",
                "`down_payment` is an amount of money, but the value is a date",
                "`end_date` is a date; `soon` is not an ISO date (YYYY-MM-DD), unknown or none",
            ]
        );
        assert!(k.iter().all(|x| x.severity == Severity::Warning));
        // An open-ended contract: no end date is legitimate for a date key.
        assert_eq!(
            kind_problem("end_date", KeyKind::Date, &Value::Text(" ".into()), None),
            None
        );
        for word in ["none", "n/a", "open", "Unbefristet", "unknown"] {
            let s = [sheet(
                A,
                "subject_type: lease\n",
                &[&format!(
                    "{{key: end_date, value: {word}, level: document}}"
                )],
            )];
            let f = all(&s);
            assert!(
                of_kind(&f, FindingKind::KindMismatch).is_empty(),
                "{word}: {f:?}"
            );
        }
        // Alias keys are checked under their canonical kind.
        let s = [sheet(
            A,
            "subject_type: lease\n",
            &["{key: leasingrate, value: 635.10, level: document}"],
        )];
        assert_eq!(
            of_kind(&all(&s), FindingKind::KindMismatch)[0]
                .key
                .as_deref(),
            Some("monthly_rate")
        );
        for u in ["EUR", "eur", "€", "EUR/kWh", "ct/kWh", "cent", "CHF"] {
            assert!(is_currency_unit(u), "{u}");
        }
        for u in ["kWh", "km", "months", "", "EURO"] {
            assert!(!is_currency_unit(u), "{u}");
        }
    }

    #[test]
    fn same_key_twice_under_two_names() {
        let s = [sheet(
            A,
            "subject_type: lease\n",
            &[
                "{key: leasingrate, value: 635.10, unit: EUR, level: document}",
                "{key: monthly_rate, value: 635.10, unit: EUR, level: document}",
            ],
        )];
        let f = all(&s);
        let a = of_kind(&f, FindingKind::Alias);
        assert_eq!(a.len(), 2, "{f:?}");
        assert!(a.iter().any(|x| x.message == "`monthly_rate` is given twice on this sheet, as `leasingrate` and `monthly_rate`; keep one"));
        assert!(of_kind(&f, FindingKind::Conflict).is_empty());
        // Different values under the two names: an error, like any conflict.
        let s = [sheet(
            A,
            "subject_type: lease\n",
            &[
                "{key: leasingrate, value: 635.10, unit: EUR, level: document}",
                "{key: monthly_rate, value: 599.00, unit: EUR, level: document}",
            ],
        )];
        let f = all(&s);
        let c = of_kind(&f, FindingKind::Conflict);
        assert_eq!(c.len(), 1, "{f:?}");
        assert_eq!(c[0].severity, Severity::Error);
        assert_eq!(c[0].key.as_deref(), Some("monthly_rate"));
        assert_eq!(
            c[0].message,
            "`monthly_rate` is given twice on this sheet with different values, as `leasingrate` (635.10 EUR) and `monthly_rate` (599.00 EUR); needs a decision"
        );
        assert!(c[0].a.is_some() && c[0].b.is_some());
        assert!(
            !of_kind(&f, FindingKind::Alias)
                .iter()
                .any(|x| x.message.contains("given twice"))
        );
    }

    #[test]
    fn freeform_type_never_overrides_a_standard_one() {
        let s = [
            sheet(
                A,
                "subject_type: lease\n",
                &["{key: monthly_rate, value: 635.10, unit: EUR, level: document}"],
            ),
            sheet(B, "subject_type: leasing\n", &[]),
            sheet(
                "2026-03-01-c-x",
                "subject_type: car-lease\n",
                &["{key: leasingrate, value: 599.00, unit: EUR, level: document}"],
            ),
        ];
        let refs: Vec<&Sheet> = s.iter().collect();
        let v = Vocabulary::standard().unwrap();
        assert_eq!(SubjectType::of(&refs, &v).name.as_deref(), Some("lease"));
        let f = all(&s);
        let c = of_kind(&f, FindingKind::Conflict);
        assert_eq!(c.len(), 1, "{f:?}");
        assert_eq!(c[0].key.as_deref(), Some("monthly_rate"));
        assert!(of_kind(&f, FindingKind::SubjectType).is_empty(), "{f:?}");
        let t: Vec<&str> = of_kind(&f, FindingKind::TypeName)
            .iter()
            .map(|x| x.message.as_str())
            .collect();
        assert!(
            t.contains(&"freeform type `car-lease`; the subject is read as lease"),
            "{t:?}"
        );
        // Only freeform types: the latest one is used; two different ones warn.
        let s = [
            sheet(A, "subject_type: pension\n", &[]),
            sheet(B, "subject_type: annuity\n", &[]),
        ];
        let refs: Vec<&Sheet> = s.iter().collect();
        assert_eq!(SubjectType::of(&refs, &v).name.as_deref(), Some("annuity"));
        assert_eq!(of_kind(&all(&s), FindingKind::SubjectType).len(), 1);
    }

    #[test]
    fn duplicates_are_grouped_and_capped() {
        // Seven unknown keys with one value: one line, five names and "2 more".
        let facts: Vec<String> = (1..=7)
            .map(|i| format!("{{key: amount_{i}, value: 42.00, unit: EUR, level: document}}"))
            .collect();
        let refs: Vec<&str> = facts.iter().map(String::as_str).collect();
        let s = [sheet(A, "", &refs)];
        let d: Vec<String> = of_kind(&all(&s), FindingKind::PossibleDuplicate)
            .iter()
            .map(|x| x.message.clone())
            .collect();
        assert_eq!(
            d,
            [
                "possibly the same fact under 7 names: `amount_1`, `amount_2`, `amount_3`, `amount_4`, `amount_5` and 2 more (about 42.00); if so, keep one key"
            ]
        );
        // Seven groups of two on one sheet: five listed, then a count.
        let facts: Vec<String> = (1..=7)
            .flat_map(|i| {
                [
                    format!("{{key: g{i}_a, value: {i}00, unit: EUR, level: document}}"),
                    format!("{{key: g{i}_b, value: {i}00, unit: EUR, level: document}}"),
                ]
            })
            .collect();
        let refs: Vec<&str> = facts.iter().map(String::as_str).collect();
        let s = [sheet(A, "", &refs)];
        let f = all(&s);
        let d = of_kind(&f, FindingKind::PossibleDuplicate);
        assert_eq!(d.len(), 6, "{f:?}");
        assert_eq!(
            d[5].message,
            "2 more groups of possibly duplicated keys on this sheet are not listed"
        );
    }

    fn typed(id: &str, doc_type: &str, facts: &[&str]) -> Sheet {
        let mut s = sheet(id, "subject_type: utility\n", facts);
        s.doc_type = Some(doc_type.into());
        s
    }

    #[test]
    fn document_scoped_facts_never_conflict_across_sheets() {
        // Twelve monthly invoices with different totals: no conflict.
        let s: Vec<Sheet> = (1..=12)
            .map(|m| {
                typed(
                    &format!("2026-{m:02}-01-inv-x"),
                    "invoice",
                    &[&format!(
                        "{{key: invoice_total, value: {}.50, unit: EUR, level: document}}",
                        40 + m
                    )],
                )
            })
            .collect();
        let f = all(&s);
        assert!(of_kind(&f, FindingKind::Conflict).is_empty(), "{f:?}");
        assert!(f.iter().all(|x| x.severity == Severity::Info), "{f:?}");
        // A standing key still conflicts.
        let s = [
            typed(
                A,
                "contract",
                &["{key: monthly_advance, value: 80, unit: EUR, level: document}"],
            ),
            typed(
                B,
                "contract",
                &["{key: monthly_advance, value: 85, unit: EUR, level: document}"],
            ),
        ];
        assert_eq!(of_kind(&all(&s), FindingKind::Conflict).len(), 1);
        // Within one sheet, duplicates of a document-scoped key are still checked.
        let s = [typed(
            A,
            "invoice",
            &[
                "{key: invoice_total, value: 40, unit: EUR, level: document}",
                "{key: rechnungsbetrag, value: 41, unit: EUR, level: document}",
            ],
        )];
        assert_eq!(of_kind(&all(&s), FindingKind::Conflict).len(), 1);
    }

    #[test]
    fn scope_override_and_unknown_key_default() {
        // A fact says `document`: the standing key no longer conflicts.
        let s = [
            typed(
                A,
                "contract",
                &["{key: monthly_advance, value: 80, unit: EUR, level: document, scope: document}"],
            ),
            typed(
                B,
                "contract",
                &["{key: monthly_advance, value: 85, unit: EUR, level: document, scope: document}"],
            ),
        ];
        assert!(of_kind(&all(&s), FindingKind::Conflict).is_empty());
        // A fact says `subject`: the document-scoped key conflicts again.
        let s = [
            typed(
                A,
                "invoice",
                &["{key: invoice_total, value: 40, unit: EUR, level: document, scope: subject}"],
            ),
            typed(
                B,
                "invoice",
                &["{key: invoice_total, value: 41, unit: EUR, level: document, scope: subject}"],
            ),
        ];
        assert_eq!(of_kind(&all(&s), FindingKind::Conflict).len(), 1);
        // An unknown key: document on an invoice (also via an alias such as
        // `rechnung`), subject on a letter.
        for (t, conflicts) in [
            ("invoice", 0),
            ("Rechnung", 0),
            ("payslip", 0),
            ("statement", 0),
            ("settlement", 0),
            ("letter", 1),
            ("contract", 1),
        ] {
            let s = [
                typed(
                    A,
                    t,
                    &["{key: zwischensumme, value: 40, unit: EUR, level: document}"],
                ),
                typed(
                    B,
                    t,
                    &["{key: zwischensumme, value: 41, unit: EUR, level: document}"],
                ),
            ];
            assert_eq!(
                of_kind(&all(&s), FindingKind::Conflict).len(),
                conflicts,
                "{t}"
            );
        }
        let v = Vocabulary::standard().unwrap();
        assert_eq!(
            v.scope_of("invoice_total", None, Some("letter")),
            Scope::Document
        );
        assert_eq!(
            v.scope_of("monthly_rate", None, Some("invoice")),
            Scope::Subject
        );
        assert_eq!(v.scope_of("x_y", None, Some("Rechnung")), Scope::Document);
        assert_eq!(v.scope_of("x_y", None, None), Scope::Subject);
        assert_eq!(
            v.scope_of("invoice_total", Some(Scope::Subject), None),
            Scope::Subject
        );
        assert_eq!(
            v.per_document_type(Some(" Rechnung ")).as_deref(),
            Some("invoice")
        );
        assert_eq!(v.per_document_type(Some("letter")), None);
        assert_eq!(v.per_document_type(None), None);
    }

    #[test]
    fn subject_types_agree_or_warn() {
        let s = [
            sheet(
                A,
                "subject_type: lease\n",
                &["{key: rate, value: 1, unit: EUR, level: document}"],
            ),
            sheet(B, "subject_type: Kredit\n", &[]),
        ];
        let refs: Vec<&Sheet> = s.iter().collect();
        let v = Vocabulary::standard().unwrap();
        let st = SubjectType::of(&refs, &v);
        assert_eq!(st.name.as_deref(), Some("loan"));
        let f = all(&s);
        let w = of_kind(&f, FindingKind::SubjectType);
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].severity, Severity::Warning);
        assert_eq!(w[0].sheet, B);
        assert_eq!(
            w[0].message,
            format!(
                "the sheets of this subject give different subject types: lease ({A}), loan ({B}); keys are read as `loan`, from the latest sheet"
            )
        );
        // Agreement (alias and canonical) and a missing type on one sheet: no warning.
        let s = [
            sheet(A, "subject_type: leasing\n", &[]),
            sheet(B, "subject_type: lease\n", &[]),
            sheet("2026-03-01-c-x", "", &[]),
        ];
        assert!(of_kind(&all(&s), FindingKind::SubjectType).is_empty());
    }

    #[test]
    fn freeform_types_are_information() {
        let mut s = [sheet(
            A,
            "subject_type: pension\n",
            &[
                "{key: payout_age, value: 67, level: document}",
                "{key: kuendigungsfrist, value: 3, unit: months, level: document}",
            ],
        )];
        s[0].doc_type = Some("renteninformation".into());
        let f = all(&s);
        assert!(f.iter().all(|x| x.severity != Severity::Error), "{f:?}");
        let t: Vec<&str> = of_kind(&f, FindingKind::TypeName)
            .iter()
            .map(|x| x.message.as_str())
            .collect();
        assert!(
            t.iter().any(
                |m| m.starts_with("subject type `pension` is not in the standard list")
                    && m.ends_with("; allowed - only the generic keys apply to it")
            ),
            "{t:?}"
        );
        assert!(
            t.iter()
                .any(|m| m.starts_with("type `renteninformation` is not in the standard list")),
            "{t:?}"
        );
        // Generic aliases still apply under a freeform type.
        assert_eq!(
            of_kind(&f, FindingKind::Alias)[0].key.as_deref(),
            Some("notice_period")
        );
    }

    #[test]
    fn scope_defaults_and_overrides_are_said() {
        // A key outside the vocabulary: per-document on the invoice by its
        // type, a standing term on the contract with another value.
        let mut inv = sheet(
            B,
            "",
            &[
                "{key: grundgebuehr_x, value: 12.00, unit: EUR, level: document}",
                "{key: tarif_x, value: basis, level: document}",
            ],
        );
        inv.doc_type = Some("Rechnung".into());
        let contract = sheet(
            A,
            "",
            &[
                "{key: grundgebuehr_x, value: 9.90, unit: EUR, level: document}",
                "{key: tarif_x, value: basis, level: document}",
            ],
        );
        let s = [contract, inv];
        let f = all(&s);
        let n: Vec<&str> = of_kind(&f, FindingKind::Scope)
            .iter()
            .map(|x| x.message.as_str())
            .collect();
        assert_eq!(
            n,
            [format!(
                "`grundgebuehr_x` differs from 9.90 EUR in {A}; treated as per-document because this is an invoice; if it is a standing term, set scope: subject"
            )],
            "{f:?}"
        );
        let note = of_kind(&f, FindingKind::Scope)[0];
        assert_eq!((note.sheet.as_str(), note.severity), (B, Severity::Info));
        // Two invoices of recurring paperwork: no note.
        let mut a = s[1].clone();
        a.id = A.into();
        a.doc_date = s[0].doc_date;
        a.facts[0].value = Value::Number(Decimal::new(1300, 2));
        let s2 = [a, s[1].clone()];
        assert!(of_kind(&all(&s2), FindingKind::Scope).is_empty());
        // A per-fact scope against the vocabulary, both ways.
        let s = [sheet(
            A,
            "subject_type: lease\n",
            &[
                "{key: monthly_rate, value: 1, unit: EUR, level: document, scope: document}",
                "{key: invoice_total, value: 2, unit: EUR, level: document, scope: subject}",
                "{key: monthly_rate_2, value: 3, unit: EUR, level: document, scope: document}",
            ],
        )];
        let n: Vec<String> = of_kind(&all(&s), FindingKind::Scope)
            .iter()
            .map(|x| x.message.clone())
            .collect();
        assert_eq!(
            n,
            [
                "`monthly_rate` is marked per-document here; the vocabulary treats it as a standing term",
                "`invoice_total` is marked as a standing term here; the vocabulary treats it per-document",
            ]
        );
        // More than five on one sheet: five and a count.
        let facts: Vec<String> = (0..7)
            .map(|k| format!("{{key: monthly_rate_{k}x, value: {k}, unit: EUR, level: document}}"))
            .collect();
        let mut inv = sheet(B, "", &facts.iter().map(String::as_str).collect::<Vec<_>>());
        inv.doc_type = Some("invoice".into());
        let standing: Vec<String> = (0..7)
            .map(|k| format!("{{key: monthly_rate_{k}x, value: 9{k}, unit: EUR, level: document}}"))
            .collect();
        let contract = sheet(
            A,
            "",
            &standing.iter().map(String::as_str).collect::<Vec<_>>(),
        );
        let f = all(&[contract, inv]);
        let n = of_kind(&f, FindingKind::Scope);
        assert_eq!(n.len(), 6, "{n:?}");
        assert_eq!(
            n[5].message,
            "2 more scope notes on this sheet are not listed"
        );
    }

    #[test]
    fn freeform_types_that_differ_say_aliases_are_not_applied() {
        let s = [
            sheet(A, "subject_type: Rentenkram\n", &[]),
            sheet(B, "subject_type: Altersvorsorge-Sonstiges\n", &[]),
        ];
        let f = all(&s);
        let w = of_kind(&f, FindingKind::SubjectType);
        assert_eq!(w.len(), 1, "{f:?}");
        assert!(
            w[0].message.contains(
                "none is a standard type, so no type-specific aliases are applied, only the generic keys"
            ),
            "{}",
            w[0].message
        );
    }

    #[test]
    fn helpers() {
        // Equal, 0.02 apart in the unit, or 0.01 percent of the larger.
        assert!(close(&Decimal::from(100), &Decimal::from(100)));
        assert!(close(&Decimal::from(100), &Decimal::new(10002, 2)));
        assert!(!close(&Decimal::from(100), &Decimal::new(10003, 2)));
        assert!(close(&Decimal::from(100_000), &Decimal::from(100_010)));
        assert!(!close(&Decimal::from(100_000), &Decimal::from(100_011)));
        assert!(!close(&Decimal::from(100), &Decimal::from(101)));
        // The reviewer's case.
        assert!(!close(&Decimal::new(148_733, 2), &Decimal::new(150_000, 2)));
        assert!(!close(&Decimal::ZERO, &Decimal::ZERO));
        assert_eq!(nearest(&[]), "");
        assert_eq!(nearest(&["a".into(), "b".into()]), " (nearest: a, b)");
    }
}
