//! Silent-failure cases over `fixtures/data`: loops, lenient loading, misspelled fields.

use std::path::PathBuf;

use moneypenny_facts::{Config, FactBase, FindingKind, Severity, parse_iso_date};

fn load() -> FactBase {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/data");
    FactBase::load(&dir, &Config::default()).expect("fixtures load")
}

fn d(s: &str) -> chrono::NaiveDate {
    parse_iso_date(s).expect("date")
}

#[test]
fn supersession_loop_is_an_error_and_replaces_nothing() {
    let fb = load();
    let report = fb.check();
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.kind == FindingKind::Structure
                && f.severity == Severity::Error
                && f.message.contains("supersession loop")
                && f.message.contains("2026-02-10-beispiel-loop-a")
                && f.message.contains("2026-02-11-beispiel-loop-b"))
    );
    // Both values stay current, so the card shows the key as disputed.
    let card = fb.card("broken-loop").expect("card");
    assert_eq!(card.facts.len(), 1);
    assert!(card.facts[0].disputed);
    assert!(card.issues.iter().any(|f| f.message.contains("loop")));
}

#[test]
fn misspelled_field_names_warn_with_hint() {
    let report = load().check();
    let sheet = "2026-02-12-beispiel-unknown-field";
    let warn = |needle: &str| {
        report.findings.iter().any(|f| {
            f.severity == Severity::Warning && f.sheet == sheet && f.message.contains(needle)
        })
    };
    assert!(warn("unknown field `Deadlines`") && warn("did you mean `deadlines`"));
    assert!(warn("unknown field `notes`") && warn("did you mean `note`"));
    // Status `Open` is accepted case-insensitively.
    assert!(
        !report
            .findings
            .iter()
            .any(|f| f.sheet == sheet && f.severity == Severity::Error)
    );
}

#[test]
fn bad_header_keeps_sheet_deadline_and_shows_everywhere() {
    let fb = load();
    let report = fb.deadline_report(d("2026-12-04"), 14);
    let risky = |id: &str| {
        report
            .sheets_with_deadline_risk
            .iter()
            .any(|r| r.sheet == id)
    };
    assert!(
        risky("2026-02-12-beispiel-unknown-field"),
        "misspelled Deadlines"
    );
    assert!(risky("2026-02-09-beispiel-no-frontmatter"), "did not load");
    assert!(
        !risky("2026-02-13-beispiel-bad-header"),
        "a bad status is unrelated to deadlines"
    );
    assert!(!risky("2026-02-06-beispiel-estimate-no-note"));
    let item = report
        .items
        .iter()
        .find(|x| x.entry.sheet == "2026-02-13-beispiel-bad-header")
        .expect("deadline on the sheet with the bad header");
    assert_eq!(item.entry.sheet_status, None);
    let card = fb.card("broken-header").expect("card");
    assert_eq!(card.facts.len(), 1);
    assert!(
        card.issues
            .iter()
            .any(|f| f.message.contains("unknown status"))
    );
    let subs = fb.subjects();
    let s = subs
        .iter()
        .find(|s| s.subject == "broken-header")
        .expect("subject");
    assert_eq!(s.issues, 1);
    assert!(
        fb.load_issues()
            .iter()
            .any(|f| f.sheet == "2026-02-13-beispiel-bad-header")
    );
}

#[test]
fn deadline_json_object() {
    let json = serde_json::to_value(load().deadline_report(d("2026-12-04"), 14)).expect("json");
    assert_eq!(json["as_of"], "2026-12-04");
    assert_eq!(json["within_days"], 14);
    assert!(
        json["sheets_with_deadline_risk"]
            .as_array()
            .expect("risks")
            .len()
            >= 2
    );
    assert!(json["items"].as_array().expect("items").len() >= 4);
}

#[test]
fn refs_are_text_on_the_card() {
    let card = load().card("lease-4711").expect("card");
    assert!(
        card.refs
            .iter()
            .any(|r| r.key == "contract_no" && r.value == "BL-4711")
    );
}
