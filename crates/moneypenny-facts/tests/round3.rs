//! Silent-loss and crash cases: odd file names, duplicate keys, deadline risk rules,
//! trailing YAML content, unknown levels, nesting depth, empty folders, comments.

use std::path::Path;

use moneypenny_facts::{
    Config, FactBase, FindingKind, Level, LoadState, Location, Severity, Value, parse_sheet,
    valid_key,
};

const STEM: &str = "2026-01-01-x-one";

fn sheet_text(extra_header: &str, facts: &str, deadlines: &str) -> String {
    format!(
        "---\nid: {STEM}\ntitle: T\nvault: a\ntype: letter\nsubject: s1\ncounterparty: C\ndoc_date: 2026-01-01\nsource: x\nstatus: open\nreviewed: 2026-01-01\n{extra_header}facts:{facts}\n{deadlines}---\n"
    )
}

fn good() -> String {
    sheet_text("", " []", "deadlines:\n  - {date: 2026-12-10, what: Pay}\n")
}

fn parse(text: &str) -> moneypenny_facts::Parsed {
    let loc = Location {
        vault: "a",
        file_stem: STEM,
        rel_path: "a/akten/2026-01-01-x-one.md",
    };
    parse_sheet(text, &loc, &Config::default())
}

fn msgs(p: &moneypenny_facts::Parsed) -> Vec<String> {
    p.issues.iter().map(|i| i.message.clone()).collect()
}

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
    std::fs::write(p, text).expect("write");
}

#[test]
fn odd_file_names_do_not_panic() {
    let tmp = tempfile::tempdir().expect("tmp");
    let r = tmp.path();
    write(r, "a/akten/Notiz Gr\u{fc}\u{df}", "no extension");
    write(r, "a/akten/\u{fc}\u{fc}", "no extension");
    write(r, "a/akten/\u{1F600}.md", "no frontmatter");
    write(r, "a/akten/G\u{fc}\u{df}.MD", "no frontmatter");
    write(r, "a/akten/md", "named md");
    write(r, "a/akten/.md", "hidden");
    let fb = FactBase::load(r, &Config::default()).expect("load");
    // Only the two real .md files are sheets; both fail to load but nothing panics.
    assert_eq!(fb.load_issues().len(), 2);
    let report = fb.check();
    assert_eq!(report.exit_code(), 2);
    let _ = fb.subjects();
    let _ = fb.deadline_report(
        chrono::NaiveDate::from_ymd_opt(2026, 1, 1).expect("date"),
        30,
    );
}

#[test]
fn duplicate_keys_are_errors_and_lists_are_merged() {
    // Two `deadlines:` blocks: both are read.
    let t = sheet_text(
        "",
        " []",
        "deadlines:\n  - {date: 2026-12-10, what: First}\ndeadlines:\n  - {date: 2026-12-11, what: Second}\n",
    );
    let p = parse(&t);
    let s = p.sheet.clone().expect("sheet");
    assert_eq!(s.deadlines.len(), 2);
    assert!(
        msgs(&p)
            .iter()
            .any(|m| m.contains("duplicate key `deadlines`"))
    );
    assert!(p.deadline_risks.iter().any(|r| r.contains("duplicate key")));
    // Two `facts:` blocks: both are read.
    let t = good().replace(
        "facts: []",
        "facts:\n  - {key: a, value: 1, level: document}\nfacts:\n  - {key: b, value: 2, level: document}",
    );
    let p = parse(&t);
    assert_eq!(p.sheet.expect("sheet").facts.len(), 2);
    // A repeated `value:` in one fact and a second `subject:`.
    let t = good().replace(
        "facts: []",
        "facts:\n  - key: a\n    value: 1\n    value: 2\n    level: document",
    );
    let p = parse(&t);
    assert!(msgs(&p).iter().any(|m| m.contains("duplicate key `value`")));
    assert!(p.sheet.is_some());
    let t = good().replace("subject: s1\n", "subject: s1\nsubject: s2\n");
    let p = parse(&t);
    assert!(
        msgs(&p)
            .iter()
            .any(|m| m.contains("duplicate key `subject`"))
    );
    assert_eq!(p.sheet.expect("sheet").subject, "s1");
    assert!(p.issues.iter().all(|i| i.sheet == STEM));
}

#[test]
fn deadline_risk_triggers() {
    // (a) did not load, (b) dropped entry, (c) malformed field, (d) unknown field, (e) duplicate.
    assert!(!parse("no frontmatter").deadline_risks.is_empty());
    let dropped = parse(&good().replace("date: 2026-12-10", "date: 2026-13-40"));
    assert!(dropped.deadline_risks.iter().any(|r| r.contains("dropped")));
    let malformed = parse(&good().replace(
        "deadlines:\n  - {date: 2026-12-10, what: Pay}\n",
        "deadlines: soon\n",
    ));
    assert!(
        malformed
            .deadline_risks
            .iter()
            .any(|r| r.contains("malformed"))
    );
    for typo in ["Deadlines:", "deadline:"] {
        let p = parse(&good().replace("deadlines:", typo));
        assert!(p.sheet.is_some());
        assert!(
            p.deadline_risks.iter().any(|r| r.contains("unknown field")),
            "{typo}"
        );
    }
    let p = parse(&good().replace("what: Pay", "what: Pay, dun: true"));
    assert!(p.deadline_risks.iter().any(|r| r.contains("deadlines[0]")));
    let p = parse(&good().replace(
        "{date: 2026-12-10, what: Pay}",
        "{date: 2026-12-10, what: Pay, don: true}",
    ));
    assert!(p.deadline_risks.iter().any(|r| r.contains("`don`")));
}

#[test]
fn unrelated_issues_are_not_a_deadline_risk() {
    let cases = [
        good().replace(
            "facts: []",
            "facts:\n  - {key: e, value: 1, level: estimate}",
        ),
        good().replace("subject: s1", "subject: Lease 1"),
        good().replace("status: open", "status: Gone"),
        // A freeform type is allowed now (information in the check); a type
        // that is not a string is still an issue.
        good().replace("type: letter", "type: [nonsense]"),
        good().replace(
            "facts: []",
            "facts:\n  - {key: e, value: 1, level: document, nots: x}",
        ),
        good().replace("facts: []", "facts:\n  - {key: e, value: 1, level: bogus}"),
    ];
    for (i, c) in cases.iter().enumerate() {
        let p = parse(c);
        assert!(
            !p.issues.is_empty(),
            "case {i} should still report an issue"
        );
        assert!(
            p.deadline_risks.is_empty(),
            "case {i}: {:?}",
            p.deadline_risks
        );
    }
    assert!(parse(&good()).deadline_risks.is_empty());
}

#[test]
fn trailing_yaml_content_is_reported() {
    for tail in ["...\nextra: 1\n", "--- # comment\nextra: 1\n"] {
        let t = good().replacen("facts: []\n", &format!("facts: []\n{tail}"), 1);
        let p = parse(&t);
        assert!(p.sheet.is_some(), "{tail}");
        assert!(
            msgs(&p)
                .iter()
                .any(|m| m.contains("after the end of the first YAML document")),
            "{tail}"
        );
    }
    assert!(parse(&good()).issues.is_empty());
}

#[test]
fn missing_or_unknown_level_keeps_the_fact() {
    for lvl in ["level: bogus", "level: \"\""] {
        let t = good().replace(
            "facts: []",
            &format!("facts:\n  - {{key: a, value: 1, {lvl}}}"),
        );
        let p = parse(&t);
        let s = p.sheet.clone().expect("sheet");
        assert_eq!(s.facts.len(), 1, "{lvl}");
        assert_eq!(s.facts[0].level, Level::Unknown);
        assert!(
            p.issues
                .iter()
                .any(|i| i.severity == Severity::Error && i.key.as_deref() == Some("a"))
        );
    }
    let t = good().replace("facts: []", "facts:\n  - {key: a, value: 1}");
    assert_eq!(
        parse(&t).sheet.expect("sheet").facts[0].level,
        Level::Unknown
    );
}

#[test]
fn empty_values_are_errors() {
    for v in ["''", "\"\"", "", "~"] {
        let t = good().replace(
            "facts: []",
            &format!("facts:\n  - {{key: a, value: {v}, level: document}}"),
        );
        let p = parse(&t);
        assert!(
            msgs(&p).iter().any(|m| m.contains("empty `value`")),
            "{v:?}"
        );
        assert!(p.sheet.expect("sheet").facts.is_empty());
    }
}

#[test]
fn deep_nesting_is_an_error_not_a_crash() {
    let deep = good().replace(
        "facts: []",
        &format!("facts: {}{}", "[".repeat(200_000), "]".repeat(200_000)),
    );
    let p = parse(&deep);
    assert!(p.sheet.is_none());
    assert!(
        msgs(&p).iter().any(|m| m.contains("not valid YAML")),
        "{:?}",
        msgs(&p)
            .iter()
            .map(|m| m.chars().take(200).collect::<String>())
            .collect::<Vec<_>>()
    );
    let deep_map = good().replace(
        "facts: []",
        &format!("facts: {}1{}", "{a: ".repeat(5000), "}".repeat(5000)),
    );
    assert!(parse(&deep_map).sheet.is_none());
}

#[test]
fn empty_and_unreadable_states() {
    let tmp = tempfile::tempdir().expect("tmp");
    let fb = FactBase::load(tmp.path(), &Config::default()).expect("load");
    assert_eq!(fb.load_state(), LoadState::NoneFound);
    assert!(
        fb.load_state_message()
            .expect("msg")
            .contains("no sheets found")
    );
    let r = fb.deadline_report(
        chrono::NaiveDate::from_ymd_opt(2026, 1, 1).expect("date"),
        30,
    );
    assert_eq!(r.load_state, LoadState::NoneFound);
    assert!(r.render_text().contains("no sheets found"));
    assert_eq!(fb.check().exit_code(), 1);

    write(tmp.path(), "a/akten/2026-01-01-x-one.md", "no frontmatter");
    let fb = FactBase::load(tmp.path(), &Config::default()).expect("load");
    assert_eq!(fb.load_state(), LoadState::NoneReadable);
    assert!(
        fb.load_state_message()
            .expect("msg")
            .contains("none could be read")
    );
    let r = fb.deadline_report(
        chrono::NaiveDate::from_ymd_opt(2026, 1, 1).expect("date"),
        30,
    );
    assert!(r.render_text().contains("none could be read"));
    assert_eq!(r.sheets_with_deadline_risk.len(), 1);
    assert_eq!(fb.check().exit_code(), 2);
}

#[test]
fn unicode_lowercase_keys_and_subjects() {
    assert!(valid_key("miete-m\u{fc}ller"));
    assert!(valid_key("stra\u{df}e.1"));
    assert!(!valid_key("Miete-M\u{fc}ller"));
    assert!(!valid_key("miete m\u{fc}ller"));
    assert!(!valid_key("MIETE"));
    let p = parse(&good().replace("subject: s1", "subject: miete-m\u{fc}ller"));
    assert!(p.issues.is_empty(), "{:?}", p.issues);
    let t = good().replace(
        "facts: []",
        "facts:\n  - {key: gr\u{fc}\u{df}e, value: 1, level: document}",
    );
    assert!(parse(&t).issues.is_empty());
    let p = parse(&good().replace("subject: s1", "subject: M\u{fc}ller"));
    assert!(msgs(&p).iter().any(|m| m.contains("subject must use")));
}

#[test]
fn card_text_shows_units_and_one_line_values() {
    let tmp = tempfile::tempdir().expect("tmp");
    let a = sheet_text(
        "",
        "\n  - {key: k, value: 1, unit: EUR, level: document}\n  - {key: t, value: \"line one\\nline two\", level: document}",
        "",
    );
    let b = sheet_text(
        "",
        "\n  - {key: k, value: 2, unit: CHF, level: document}",
        "",
    )
    .replace(STEM, "2026-02-01-x-two");
    write(tmp.path(), "a/akten/2026-01-01-x-one.md", &a);
    write(
        tmp.path(),
        "a/akten/2026-02-01-x-two.md",
        &b.replace("2026-01-01", "2026-02-01"),
    );
    let fb = FactBase::load(tmp.path(), &Config::default()).expect("load");
    let card = fb.card("s1").expect("card");
    let text = card.render_text();
    assert!(text.contains("competing: k = 1.00 EUR"), "{text}");
    assert!(text.contains("t = line one / line two"), "{text}");
    assert!(!text.contains("line one\nline two"));
    let c = card.facts.iter().find(|f| f.key == "t").expect("t");
    assert_eq!(c.value, Value::Text("line one\nline two".into()));
}

#[test]
fn comment_cut_plain_scalars_warn() {
    let t = good().replace(
        "facts: []",
        "facts:\n  - key: a\n    value: Gold # not a comment\n    level: document\n  - key: b\n    value: \"A # B\"\n    level: document\n  - key: c\n    value: |\n      text # inside block\n    level: document\n  - {key: d, value: 1, level: document} # closed flow, a real comment\n  - key: e\n    value: it's fine\n    level: document",
    );
    let p = parse(&t);
    let warns: Vec<_> = p
        .issues
        .iter()
        .filter(|i| i.message.contains("treated as a comment"))
        .collect();
    assert_eq!(warns.len(), 1, "{:?}", p.issues);
    assert_eq!(warns[0].key.as_deref(), Some("a"));
    assert_eq!(warns[0].severity, Severity::Warning);
    assert_eq!(warns[0].sheet, STEM);
    assert!(warns[0].message.contains("`value`"));
    assert_eq!(p.sheet.expect("sheet").facts.len(), 5);
    // A header field too.
    let p = parse(&good().replace("title: T", "title: Muster # Zwei"));
    assert!(
        msgs(&p)
            .iter()
            .any(|m| m.contains("`title`") && m.contains("comment"))
    );
}

#[test]
fn unit_missing_is_a_warning_end_to_end() {
    let tmp = tempfile::tempdir().expect("tmp");
    let a = sheet_text("", "\n  - {key: k, value: 12, level: document}", "");
    let b = sheet_text(
        "",
        "\n  - {key: k, value: 12, unit: months, level: document}",
        "",
    )
    .replace(STEM, "2026-02-01-x-two");
    write(tmp.path(), "a/akten/2026-01-01-x-one.md", &a);
    write(tmp.path(), "a/akten/2026-02-01-x-two.md", &b);
    let report = FactBase::load(tmp.path(), &Config::default())
        .expect("load")
        .check();
    let f = report
        .findings
        .iter()
        .find(|f| f.kind == FindingKind::UnitMissing)
        .expect("unit finding");
    assert_eq!(f.severity, Severity::Warning);
    assert_eq!(report.exit_code(), 1);
}
