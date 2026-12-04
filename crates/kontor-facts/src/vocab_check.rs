//! The vocabulary rules of the check: subject type agreement, type names,
//! aliases, unknown keys, kind mismatches and possible duplicates under two
//! names. See "Vocabulary" in docs/SCHEMA.md.

use std::collections::BTreeMap;

use rust_decimal::Decimal;

use crate::check::{Candidate, KeyNames, Supersession, group_by_key, resolve_key, side};
use crate::model::{Sheet, Value};
use crate::report::{Finding, FindingKind, Severity};
use crate::vocab::{KeyKind, KeyReading, TypeReading, Vocabulary};

/// How many nearest names a suggestion lists.
const SUGGESTIONS: usize = 3;

/// The subject type of one subject: the one its sheets agree on, else the one
/// of the latest sheet that gives one (by document date, then id).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SubjectType {
    /// Canonical name for a standard type or alias, the written value for a freeform one.
    pub name: Option<String>,
    /// Each sheet that gives a type, with the name it reads as, oldest first.
    pub given: Vec<(String, String)>,
}

impl SubjectType {
    pub(crate) fn of(sheets: &[&Sheet], vocab: &Vocabulary) -> Self {
        let mut dated: Vec<&&Sheet> = sheets.iter().filter(|s| s.subject_type.is_some()).collect();
        dated.sort_by(|a, b| (a.doc_date, &a.id).cmp(&(b.doc_date, &b.id)));
        let given: Vec<(String, String)> = dated
            .iter()
            .filter_map(|s| {
                let w = s.subject_type.as_deref()?;
                Some((s.id.clone(), vocab.read_subject_type(w).name(w)))
            })
            .collect();
        SubjectType {
            name: given.last().map(|(_, n)| n.clone()),
            given,
        }
    }

    fn disagree(&self) -> bool {
        self.given
            .iter()
            .any(|(_, n)| Some(n) != self.name.as_ref())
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

/// Why `f`'s value does not fit `kind`, if it does not.
fn kind_problem(key: &str, kind: KeyKind, value: &Value, unit: Option<&str>) -> Option<String> {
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
            v => Some(format!(
                "`{key}` is a date; `{v}` is not an ISO date (YYYY-MM-DD) or unknown"
            )),
        },
        _ => None,
    }
}

/// The vocabulary findings for the sheets of one subject.
pub(crate) fn vocab_findings(
    sheets: &[&Sheet],
    vocab: &Vocabulary,
    sup: &Supersession<'_>,
) -> Vec<Finding> {
    let mut out = Vec::new();
    let (st, names) = key_names(sheets, vocab);
    let stype = st.name.as_deref();

    // Subject type: agreement and type names.
    if st.disagree()
        && let Some((last_id, last)) = st.given.last()
        && let Some(s) = sheets.iter().find(|s| &s.id == last_id)
    {
        let list: Vec<String> = st
            .given
            .iter()
            .map(|(id, n)| format!("{n} ({id})"))
            .collect();
        out.push(finding(
            Severity::Warning,
            FindingKind::SubjectType,
            s,
            None,
            format!(
                "the sheets of this subject give different subject types: {}; keys are read as `{last}`, from the latest sheet",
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
        let mut by_name: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for f in &s.facts {
            let canonical = names.canonical(&f.key);
            by_name.entry(canonical).or_default().push(&f.key);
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
                    nearest(&vocab.suggest_keys(&f.key, stype, SUGGESTIONS))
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
            if written.len() > 1 {
                let quoted: Vec<String> = written.iter().map(|w| format!("`{w}`")).collect();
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

    out.extend(possible_duplicates(sheets, vocab, &names, sup));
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

/// Within 1 percent of the larger, and not zero.
fn close(a: &Decimal, b: &Decimal) -> bool {
    if a.is_zero() || b.is_zero() {
        return false;
    }
    let (x, y) = (a.abs(), b.abs());
    let diff = (a - b).abs() * Decimal::from(100);
    diff <= x.max(y)
}

/// Current facts of one subject under different names that may be one fact.
fn possible_duplicates(
    sheets: &[&Sheet],
    vocab: &Vocabulary,
    names: &KeyNames,
    sup: &Supersession<'_>,
) -> Vec<Finding> {
    let current: Vec<(String, Candidate<'_>)> = group_by_key(sheets, names)
        .into_iter()
        .filter_map(|(key, cands)| {
            let w = resolve_key(&cands, sup).winner?;
            (!w.1.value.is_unknown()).then_some((key, w))
        })
        .collect();
    let mut out = Vec::new();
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
            out.push(Finding {
                severity: Severity::Info,
                kind: FindingKind::PossibleDuplicate,
                sheet: a.0.id.clone(),
                path: Some(a.0.path.clone()),
                subject: Some(a.0.subject.clone()),
                key: None,
                a: Some(side(a)),
                b: Some(side(b)),
                message: format!(
                    "possibly the same fact under two names: `{ka}` and `{kb}`; if so, keep one key"
                ),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::subject_findings;
    use crate::model::Config;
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
        f.extend(vocab_findings(&refs, &v, &sup));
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
            "possibly the same fact under two names: `contract_rate_eur` and `monthly_rate`; if so, keep one key"
        );
        // Within 1 percent, across sheets.
        let s = [
            sheet(
                A,
                "",
                &["{key: rate_eur, value: 100.00, unit: EUR, level: document}"],
            ),
            sheet(
                B,
                "",
                &["{key: payment_x, value: 100.90, unit: EUR, level: document}"],
            ),
        ];
        assert_eq!(of_kind(&all(&s), FindingKind::PossibleDuplicate).len(), 1);
        // More than 1 percent apart, another unit, or zero: quiet.
        for (x, y) in [
            ("100.00, unit: EUR", "101.10, unit: EUR"),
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
                "`end_date` is a date; `soon` is not an ISO date (YYYY-MM-DD) or unknown",
            ]
        );
        assert!(k.iter().all(|x| x.severity == Severity::Warning));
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
    fn helpers() {
        assert!(close(&Decimal::from(100), &Decimal::from(101)));
        assert!(!close(&Decimal::from(100), &Decimal::new(10102, 2)));
        assert!(!close(&Decimal::ZERO, &Decimal::ZERO));
        assert_eq!(nearest(&[]), "");
        assert_eq!(nearest(&["a".into(), "b".into()]), " (nearest: a, b)");
    }
}
