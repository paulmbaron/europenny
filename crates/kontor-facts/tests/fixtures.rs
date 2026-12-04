//! Runs the checks over the synthetic data folder in `fixtures/data`.

use std::path::PathBuf;

use kontor_facts::{Config, FactBase, FindingKind, Severity, Value, parse_iso_date};

fn data() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/data")
}

fn load(cfg: &Config) -> FactBase {
    FactBase::load(&data(), cfg).expect("fixtures load")
}

fn d(s: &str) -> chrono::NaiveDate {
    parse_iso_date(s).expect("date")
}

#[test]
fn discovery_ignores_underscore_hidden_and_non_sheets() {
    let fb = load(&Config::default());
    let paths: Vec<&str> = fb.sheets().iter().map(|s| s.path.as_str()).collect();
    assert!(
        paths
            .iter()
            .all(|p| !p.contains("_notes") && !p.contains(".hidden") && !p.contains("scan.txt"))
    );
    assert!(paths.iter().any(|p| p.starts_with("auto/akten/")));
    assert!(paths.iter().any(|p| p.starts_with("versicherung/akten/")));
    assert!(paths.iter().any(|p| p.starts_with("wohnen/akten/")));
    let report = fb.check();
    assert!(
        !report
            .findings
            .iter()
            .any(|f| f.sheet.contains(".hidden") || f.sheet.contains("_notes"))
    );
}

#[test]
fn case3_rate_conflict_without_supersedes_is_error() {
    let report = load(&Config::default()).check();
    let f = report
        .findings
        .iter()
        .find(|f| f.kind == FindingKind::Conflict && f.key.as_deref() == Some("monthly_rate"))
        .expect("rate conflict");
    assert_eq!(f.severity, Severity::Error);
    assert_eq!(f.subject.as_deref(), Some("lease-4711"));
    let (a, b) = (f.a.as_ref().unwrap(), f.b.as_ref().unwrap());
    assert_eq!(a.sheet, "2026-03-02-beispiel-leasing-antrag");
    assert_eq!(b.sheet, "2026-03-20-beispiel-leasing-bestaetigung");
    assert_eq!(a.value.to_string(), "635.11");
    assert_eq!(b.value.to_string(), "635.10");
}

#[test]
fn case3_supersedes_variant_is_silent() {
    let report = load(&Config::default()).check();
    assert!(
        !report
            .findings
            .iter()
            .any(|f| f.subject.as_deref() == Some("liability-88"))
    );
    let card = load(&Config::default()).card("liability-88").unwrap();
    let premium = card
        .facts
        .iter()
        .find(|f| f.key == "premium_monthly")
        .unwrap();
    assert_eq!(premium.sheet, "2026-06-01-muster-versicherung-nachtrag");
    assert_eq!(premium.value.to_string(), "13.40");
    let coverage = card.facts.iter().find(|f| f.key == "coverage").unwrap();
    assert_eq!(
        coverage.sheet,
        "2026-01-25-muster-versicherung-bestaetigung"
    );
}

#[test]
fn case4_document_beats_user_with_warning() {
    let fb = load(&Config::default());
    let report = fb.check();
    let f = report
        .findings
        .iter()
        .find(|f| {
            f.key.as_deref() == Some("end_date") && f.subject.as_deref() == Some("lease-4711")
        })
        .expect("end_date finding");
    assert_eq!(f.severity, Severity::Warning);
    assert_eq!(f.kind, FindingKind::LevelResolved);
    assert_eq!(f.a.as_ref().unwrap().value, Value::Date(d("2029-04-17")));
    let card = fb.card("lease-4711").unwrap();
    let end = card.facts.iter().find(|f| f.key == "end_date").unwrap();
    assert_eq!(end.value, Value::Date(d("2029-04-17")));
    assert_eq!(end.sheet, "2026-03-20-beispiel-leasing-bestaetigung");
    assert_eq!(card.conflicts.len(), 1);
    assert_eq!(card.conflicts[0].key.as_deref(), Some("monthly_rate"));
}

#[test]
fn case6_overdue_and_upcoming_deadlines() {
    let fb = load(&Config::default());
    let list = fb.deadlines(d("2026-12-04"), 14);
    let got: Vec<(String, bool)> = list
        .iter()
        .map(|x| (x.entry.date.to_string(), x.overdue))
        .collect();
    assert_eq!(
        got,
        [
            ("2026-11-20".to_string(), true),
            ("2026-12-08".to_string(), false),
            ("2026-12-10".to_string(), false),
            ("2026-12-15".to_string(), false),
            ("2026-12-18".to_string(), false),
        ]
    );
    assert_eq!(
        list[0].entry.sheet,
        "2026-03-20-beispiel-leasing-bestaetigung"
    );
    assert_eq!(list[0].entry.subject, "lease-4711");
    // Done deadlines never show.
    assert!(
        !fb.deadlines(d("2026-01-01"), 3650)
            .iter()
            .any(|x| x.entry.date == d("2026-06-30"))
    );
}

#[test]
fn unreviewed_sheet_is_listed() {
    let report = load(&Config::default()).check();
    assert!(
        report
            .unreviewed
            .iter()
            .any(|u| u.id == "2026-11-30-beispiel-hausverwaltung-nebenkosten")
    );
    // Counted in the check: its user-vs-document utilities_advance shows as a warning.
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.key.as_deref() == Some("utilities_advance"))
    );
}

#[test]
fn one_sheet_per_structure_error() {
    let report = load(&Config::default()).check();
    let structure = |needle: &str| {
        report.findings.iter().any(|f| {
            f.kind == FindingKind::Structure
                && f.severity == Severity::Error
                && f.message.contains(needle)
                && f.path.as_deref().is_some_and(|p| p.contains("defekt/"))
        })
    };
    assert!(structure("missing required field `counterparty`"));
    assert!(structure("does not match file name"));
    assert!(structure("does not match folder"));
    assert!(structure("does not exist"));
    assert!(structure("duplicate key"));
    assert!(structure("estimate without a note"));
    assert!(structure("unknown level `anna`"));
    assert!(structure("lowercase letters"));
    assert!(structure("no YAML frontmatter"));
    assert_eq!(report.exit_code(), 2);
}

#[test]
fn user_alias_makes_level_valid() {
    let report = load(&Config::default().with_user_alias("Anna")).check();
    assert!(
        !report
            .findings
            .iter()
            .any(|f| f.message.contains("unknown level"))
    );
}

#[test]
fn report_serialises_and_renders() {
    let report = load(&Config::default()).check();
    let json = serde_json::to_value(&report).unwrap();
    assert!(json["findings"].as_array().unwrap().len() > 5);
    assert!(json["unreviewed"].is_array());
    let text = report.render_text();
    assert!(text.contains("error: [lease-4711] monthly_rate:"));
    assert!(text.contains("sheets checked"));
    assert!(!text.contains('\u{2013}') && !text.contains('\u{2014}'));
}

#[test]
fn subjects_listing() {
    let subs = load(&Config::default()).subjects();
    let keys: Vec<&str> = subs.iter().map(|s| s.subject.as_str()).collect();
    assert!(
        keys.contains(&"lease-4711")
            && keys.contains(&"liability-88")
            && keys.contains(&"rent-musterstr-5")
    );
    let lease = subs.iter().find(|s| s.subject == "lease-4711").unwrap();
    assert_eq!(lease.unresolved_conflicts, 1);
    assert_eq!(lease.open_deadlines, 2);
}

#[test]
fn custom_sheets_dir_finds_nothing_here() {
    let fb = load(&Config::default().with_sheets_dir("papiere"));
    assert!(fb.sheets().is_empty());
}
