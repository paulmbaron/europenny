//! A grown data folder (400 sheets, 1,200 inbox files): the outputs stay
//! byte-identical (a digest over `facts check --json` and every card, also
//! for the fixtures) and every tool answers in time. The timing bound is
//! generous so a slow machine does not fail the suite; the measured times
//! are printed for `--nocapture`.

#[path = "support/grown.rs"]
mod grown;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use europenny_facts::{Config, FactBase, sha256_hex};
use europenny_mcp::{EuropennyServer, Settings};
use serde_json::{Map, Value, json};

/// Every call, debug build. The target is 2 s (3 s for a repeated `inbox`).
const BOUND: Duration = Duration::from_secs(10);
/// On a loaded machine the bound grows with it: a call may take this many
/// times a load of the fact base measured right before it (about 0.7 s
/// alone; every tool loads the base, a write about 5 times over), so a
/// busy machine does not fail the test and a real slowdown still does.
const RATIO: u32 = 12;

/// The bound of a call: [`BOUND`], or [`RATIO`] times a load of the fact
/// base timed now, whichever is longer.
fn bound(data: &Path) -> Duration {
    let start = Instant::now();
    let _ = FactBase::load(data, &Config::default()).unwrap();
    BOUND.max(start.elapsed() * RATIO)
}

fn args(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/data")
}

/// `facts check --json`, then each card as JSON and as text, and the MCP
/// `subject` answer, in subject order.
fn outputs(data: &Path) -> String {
    let fb = FactBase::load(data, &Config::default()).unwrap();
    let mut out = serde_json::to_string_pretty(&fb.check()).unwrap();
    out.push_str(&fb.check().render_text());
    let server = EuropennyServer::new(Settings::new(data));
    for s in fb.subjects() {
        out.push_str(&serde_json::to_string(&s).unwrap());
        if let Ok(card) = fb.card(&s.subject) {
            out.push_str(&serde_json::to_string_pretty(&card).unwrap());
            out.push_str(&card.render_text());
        }
        let a = args(json!({"subject": s.subject, "as_of": "2026-12-04"}));
        out.push_str(&server.call_now("subject", Some(&a)).text);
    }
    out
}

fn digest(data: &Path) -> String {
    sha256_hex(outputs(data).as_bytes())
}

#[test]
fn outputs_stay_identical() {
    let tmp = tempfile::tempdir().unwrap();
    grown::build(tmp.path());
    let fx = digest(&fixtures());
    let gr = digest(tmp.path());
    eprintln!("fixtures {fx}\ngrown    {gr}");
    // Set when the outputs were last changed on purpose (round 5, before
    // the speed work; the grown folder again in I2, where a card shows at
    // most 8 deadlines and counts the rest; S1: the unknown-level finding
    // of the fixtures names the [person] alias setting; C1: the subject
    // answer ends with its scope line; C1 review: no reading record counts
    // as not read, gone entries are not looked at, an unknown subject is no
    // such subject; publishing: the fixture amounts were invented anew; round 4
    // of the plugin: a fact line names the values earlier sheets on its
    // chain stated, each with its sheet, `(before: ...)`; quiet: rounding and
    // wording are no conflict, one deadline is one line, a full card names
    // the facts it leaves out; quiet review: the scope line of a card counts
    // sources, the first facts have their room on a full card; no alias
    // note on filed sheets); a change here
    // means an output changed.
    assert_eq!(fx, FIXTURES_DIGEST, "fixtures");
    assert_eq!(gr, GROWN_DIGEST, "grown folder");
}

const FIXTURES_DIGEST: &str = "acdc44cc8277d89f27bb80d84cb1465a336060a63595b0f71617b36d0c58b024";
const GROWN_DIGEST: &str = "affcbea201eabe7c9d396e8593f30849e1df1d378946c618b42a0da293ab2100";

fn timed(server: &EuropennyServer, tool: &str, a: &Map<String, Value>) -> (Duration, String) {
    let start = Instant::now();
    let out = server.call_now(tool, Some(a));
    (start.elapsed(), out.text)
}

#[test]
fn every_tool_answers_in_time_on_a_grown_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    grown::build(data);
    let client = tempfile::tempdir().unwrap();
    grown::chats(data, client.path(), true);
    let subj = grown::subject(1);
    let draft = format!(
        "---\nid: 2026-11-15-{subj}-rechnung\ntitle: Synthetic invoice\nvault: wohnen\ntype: invoice\nsubject: {subj}\nsubject_type: insurance\ncounterparty: Beispiel s01 GmbH\ndoc_date: 2026-11-15\nread: {{extent: full, deadlines: checked}}\nstatus: open\nreviewed: false\nfacts:\n  - {{key: invoice_total, value: 31.00, unit: EUR, level: document}}\n  - {{key: monthly_premium, value: 29.81, unit: EUR, level: document}}\ndeadlines:\n  - {{date: 2026-12-28, what: Pay invoice}}\n---\nSynthetic.\n"
    );
    let original = "eingang/2026-01-01-scan-0000.jpg";
    // The library parts, for the report.
    let start = Instant::now();
    let fb = FactBase::load(data, &Config::default()).unwrap();
    let load = start.elapsed();
    let start = Instant::now();
    let report = fb.check();
    let check = start.elapsed();
    let start = Instant::now();
    let card = fb.card(&grown::subject(grown::BIG)).unwrap();
    let big = start.elapsed();
    eprintln!(
        "library: load {:.3} s, check {:.3} s ({} findings), card of the {}-sheet subject {:.3} s",
        load.as_secs_f64(),
        check.as_secs_f64(),
        report.findings.len(),
        card.sheets.len(),
        big.as_secs_f64()
    );
    let big = grown::subject(grown::BIG);
    let calls: Vec<(&str, Value)> = vec![
        ("overview", json!({"as_of": "2026-12-04"})),
        ("subjects", json!({})),
        ("subject", json!({"subject": subj})),
        ("subject", json!({"subject": big})),
        ("subject", json!({"subject": big, "format": "json"})),
        ("deadlines", json!({"as_of": "2026-12-04"})),
        (
            "deadlines",
            json!({"as_of": "2026-12-04", "all_areas": true}),
        ),
        ("findings", json!({})),
        ("search", json!({"query": "beispiel"})),
        ("search", json!({"query": "grundgebuehr_x"})),
        ("search", json!({"query": "boiler garden"})),
        ("search", json!({"query": "module7"})),
        ("recent_work", json!({})),
        ("recent_work", json!({"query": "module7 boiler"})),
        ("session_digest", json!({"session": "chat-007"})),
        (
            "subject_suggest",
            json!({"counterparty": "Beispiel s01 GmbH"}),
        ),
        ("inbox", json!({})),
        (
            "sheet_check",
            json!({"draft": draft, "originals": [original]}),
        ),
        ("intake_recover", json!({})),
    ];
    let server = EuropennyServer::new(Settings::new(data));
    let mut slow = Vec::new();
    for (tool, a) in &calls {
        let a = args(a.clone());
        let limit = bound(data);
        let (first, text) = timed(&server, tool, &a);
        let (repeat, _) = timed(&server, tool, &a);
        eprintln!(
            "{tool:<16} first {:>7.3} s, repeat {:>7.3} s",
            first.as_secs_f64(),
            repeat.as_secs_f64()
        );
        assert!(!text.is_empty(), "{tool}");
        if first > limit || repeat > limit {
            slow.push(format!("{tool}: {first:?} {repeat:?} (bound {limit:?})"));
        }
    }
    let checked = args(json!({"draft": draft, "originals": [original], "format": "json"}));
    let (_, check) = timed(&server, "sheet_check", &checked);
    let receipt = serde_json::from_str::<serde_json::Value>(&check).unwrap()["receipt"]
        .as_str()
        .unwrap()
        .to_string();
    let a = args(json!({"draft": draft, "originals": [original], "receipt": receipt}));
    let limit = bound(data);
    let (took, text) = timed(&server, "sheet_write", &a);
    eprintln!("sheet_write      {:>7.3} s", took.as_secs_f64());
    assert!(text.contains("written"), "{text}");
    if took > limit {
        slow.push(format!("sheet_write: {took:?} (bound {limit:?})"));
    }
    assert!(slow.is_empty(), "{slow:?}");
}
