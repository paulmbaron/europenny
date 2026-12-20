//! Golden output of series detection and findings.
//!
//! Serialises every series and candidate, and every finding (historic ones
//! included) at several "as of" dates, for the Musterbank West fixtures and for a larger
//! synthetic history with messy cases, as readable text (`tests/golden/*.txt`:
//! one line per object's plain fields, nested ones indented), and compares it
//! with the stored text. Any change in output fails this test, naming the
//! first changed line, which is the point: speed work on detection must not
//! change a single byte, and a diff of the stored file shows what changed.
//!
//! The full text of each run is written to `CARGO_TARGET_TMPDIR`. After an
//! intended change of output, run with `EUROPENNY_GOLDEN_WRITE=1` to store
//! the new text, and say in the commit why the output changed.

#[path = "support/synth.rs"]
mod synth;

use std::path::PathBuf;

use europenny_bank::{
    Date, FindingsConfig, ParsedRow, Profile, Store, Transaction, assess, detect_series, findings,
    parse_csv,
};
use serde_json::Value;

fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn store_of(batches: &[(&str, Vec<ParsedRow>)]) -> Vec<Transaction> {
    let mut store = Store::open_in_memory().unwrap();
    for (name, rows) in batches {
        store.import(rows, name, "2026-12-04T08:00:00Z").unwrap();
    }
    store.transactions(None, None).unwrap()
}

fn fixture_txns() -> Vec<Transaction> {
    let profile =
        Profile::load(&manifest().join("../../fixtures/bank/profiles/musterbank-west.toml"))
            .unwrap();
    let batches: Vec<(&str, Vec<ParsedRow>)> = [
        "musterbank-west-2025-10-to-2026-08.csv",
        "musterbank-west-2026-07-to-2026-11.csv",
    ]
    .into_iter()
    .map(|name| {
        let bytes = std::fs::read(manifest().join("../../fixtures/bank").join(name))
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        (name, parse_csv(&bytes, &profile).unwrap())
    })
    .collect();
    store_of(&batches)
}

/// Every series and candidate, then every finding per date, readable.
fn golden_text(txns: &[Transaction], dates: &[&str]) -> String {
    let mut out = String::new();
    let detection = detect_series(txns);
    for s in &detection.series {
        readable(&serde_json::to_value(s).unwrap(), 0, &mut out);
    }
    for c in &detection.candidates {
        readable(&serde_json::to_value(c).unwrap(), 0, &mut out);
    }
    for d in dates {
        out.push_str(&format!("as of {d}\n"));
        let as_of = Date::parse_iso(d).unwrap();
        let list = findings(txns, as_of, &FindingsConfig::default());
        // Reusing the detection of all bookings gives the same findings.
        assert!(
            assess(
                txns,
                &detection,
                as_of,
                &FindingsConfig::default(),
                None,
                &[]
            )
            .findings
                == list,
            "assess differs as of {d}"
        );
        for f in list {
            readable(&serde_json::to_value(&f).unwrap(), 0, &mut out);
        }
    }
    out
}

/// `v` as readable lines: an object's scalar fields on one line
/// (`key=value`, values as JSON), a `message` on its own line, and each
/// nested object or array element on its own line, indented. A changed
/// field shows as a changed line in a diff.
fn readable(v: &Value, indent: usize, out: &mut String) {
    let pad = " ".repeat(indent);
    match v {
        Value::Object(map) => {
            let scalars: Vec<String> = map
                .iter()
                .filter(|(k, v)| *k != "message" && !v.is_object() && !is_nested_array(v))
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            out.push_str(&format!("{pad}{}\n", scalars.join(" ")));
            if let Some(m) = map.get("message").and_then(Value::as_str) {
                out.push_str(&format!("{pad}  message: {m}\n"));
            }
            for (k, v) in map
                .iter()
                .filter(|(_, v)| v.is_object() || is_nested_array(v))
            {
                out.push_str(&format!("{pad}  {k}:\n"));
                match v {
                    Value::Array(items) => {
                        for item in items {
                            readable(item, indent + 4, out);
                        }
                    }
                    other => readable(other, indent + 4, out),
                }
            }
        }
        other => out.push_str(&format!("{pad}{other}\n")),
    }
}

/// An array holding an object.
fn is_nested_array(v: &Value) -> bool {
    v.as_array()
        .is_some_and(|a| a.iter().any(|x| x.is_object() || x.is_array()))
}

fn check(name: &str, text: &str) {
    let stored = manifest().join("tests/golden").join(format!("{name}.txt"));
    if std::env::var_os("EUROPENNY_GOLDEN_WRITE").is_some() {
        std::fs::create_dir_all(stored.parent().unwrap()).unwrap();
        std::fs::write(&stored, text).unwrap();
        return;
    }
    let actual = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("golden-{name}.txt"));
    std::fs::write(&actual, text).unwrap();
    let expected = std::fs::read_to_string(&stored)
        .unwrap_or_else(|e| panic!("{}: {e}", stored.display()))
        .replace("\r\n", "\n");
    if expected == text {
        return;
    }
    let first = expected
        .lines()
        .zip(text.lines())
        .position(|(a, b)| a != b)
        .unwrap_or_else(|| expected.lines().count().min(text.lines().count()));
    panic!(
        "golden output of {name} changed from line {}:\n  stored: {}\n  now:    {}\nfull text in {}; diff it against {}",
        first + 1,
        expected.lines().nth(first).unwrap_or("(end)"),
        text.lines().nth(first).unwrap_or("(end)"),
        actual.display(),
        stored.display()
    );
}

#[test]
fn fixture_detection_and_findings_are_unchanged() {
    let txns = fixture_txns();
    let text = golden_text(
        &txns,
        &[
            "2025-12-31",
            "2026-03-15",
            "2026-06-01",
            "2026-08-31",
            "2026-11-05",
            "2026-12-04",
            "2027-03-01",
        ],
    );
    assert!(text.lines().count() > 20, "{text}");
    check("fixtures", &text);
}

#[test]
fn synthetic_detection_and_findings_are_unchanged() {
    let rows = synth::history();
    assert!((2_000..2_600).contains(&rows.len()), "{}", rows.len());
    let txns = store_of(&[("synthetic.csv", rows)]);
    let text = golden_text(
        &txns,
        &[
            "2024-09-30",
            "2025-06-30",
            "2026-01-15",
            "2026-06-03",
            "2026-09-10",
            "2026-12-04",
            "2027-02-20",
        ],
    );
    let series = text
        .lines()
        .filter(|l| !l.starts_with(' ') && l.split(' ').any(|p| p.starts_with("id=")))
        .count();
    assert!(series >= 30, "{series} series");
    check("synthetic", &text);
}
