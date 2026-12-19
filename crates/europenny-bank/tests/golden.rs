//! Golden output of series detection and findings.
//!
//! Serialises every series and candidate, and every finding (historic ones
//! included) at several "as of" dates, for the Musterbank West fixtures and for a larger
//! synthetic history with messy cases, and compares a SHA-256 digest of that
//! text with the stored one. Any change in output fails this test, which is
//! the point: speed work on detection must not change a single byte.
//!
//! The full text of each run is written to `CARGO_TARGET_TMPDIR` for diffing.
//! After an intended change of output, run with `EUROPENNY_GOLDEN_WRITE=1` to
//! store the new digests, and say in the commit why the output changed.

#[path = "support/synth.rs"]
mod synth;

use std::path::PathBuf;

use europenny_bank::{
    Date, FindingsConfig, ParsedRow, Profile, Store, Transaction, detect_series, findings,
    findings_with, parse_csv,
};
use sha2::{Digest, Sha256};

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

/// Every series and candidate, then every finding per date, one JSON value
/// per line.
fn golden_text(txns: &[Transaction], dates: &[&str]) -> String {
    let mut out = String::new();
    let detection = detect_series(txns);
    for s in &detection.series {
        out.push_str(&serde_json::to_string(s).unwrap());
        out.push('\n');
    }
    for c in &detection.candidates {
        out.push_str(&serde_json::to_string(c).unwrap());
        out.push('\n');
    }
    for d in dates {
        out.push_str(&format!("as of {d}\n"));
        let as_of = Date::parse_iso(d).unwrap();
        let list = findings(txns, as_of, &FindingsConfig::default());
        // Reusing the detection of all bookings gives the same findings.
        assert!(
            findings_with(
                txns,
                &detection,
                as_of,
                &FindingsConfig::default(),
                &[],
                &[]
            ) == list,
            "findings_with differs as of {d}"
        );
        for f in list {
            out.push_str(&serde_json::to_string(&f).unwrap());
            out.push('\n');
        }
    }
    out
}

fn check(name: &str, text: &str) {
    let digest: String = Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let actual = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("golden-{name}.txt"));
    std::fs::write(&actual, text).unwrap();
    let stored = manifest()
        .join("tests/golden")
        .join(format!("{name}.sha256"));
    if std::env::var_os("EUROPENNY_GOLDEN_WRITE").is_some() {
        std::fs::create_dir_all(stored.parent().unwrap()).unwrap();
        std::fs::write(&stored, format!("{digest}\n")).unwrap();
        return;
    }
    let expected =
        std::fs::read_to_string(&stored).unwrap_or_else(|e| panic!("{}: {e}", stored.display()));
    assert_eq!(
        expected.trim(),
        digest,
        "golden output of {name} changed; full text in {}",
        actual.display()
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
    let series = text.lines().filter(|l| l.starts_with("{\"id\"")).count();
    assert!(series >= 30, "{series} series");
    check("synthetic", &text);
}
