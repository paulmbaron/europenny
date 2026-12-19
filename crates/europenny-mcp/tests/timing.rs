//! Tool timings over a realistic store: about 2,200 synthetic bookings over
//! 34 months with 40 recurring streams. Each bank-backed tool is called
//! once on a fresh server (cold cache) and once more (warm). The bound is
//! generous (15 s) so a slow machine does not fail the suite; the measured
//! times are printed for `--nocapture`.

#[path = "../../europenny-bank/tests/support/synth.rs"]
mod synth;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use europenny_bank::Store;
use europenny_mcp::{EuropennyServer, Settings};
use serde_json::{Map, Value, json};

const BOUND: Duration = Duration::from_secs(15);

fn copy_tree(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let target = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_tree(&e.path(), &target);
        } else {
            std::fs::copy(e.path(), &target).unwrap();
        }
    }
}

fn args(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

fn timed(server: &EuropennyServer, tool: &str, a: &Map<String, Value>) -> (Duration, String) {
    let start = Instant::now();
    let out = server.call_now(tool, Some(a));
    let took = start.elapsed();
    assert!(!out.is_error, "{tool}: {}", out.text);
    (took, out.text)
}

#[test]
fn tools_answer_quickly_on_a_large_store() {
    let tmp = tempfile::tempdir().unwrap();
    // A copy: an acknowledgement writes the data folder's run log and the
    // store, which lies where the server keeps it.
    let data = tmp.path().join("data");
    copy_tree(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/data"),
        &data,
    );
    std::fs::create_dir_all(data.join("_europenny")).unwrap();
    let db = data.join("_europenny").join("europenny.db");
    let rows = synth::history();
    assert!(rows.len() > 2000, "{}", rows.len());
    {
        let mut store = Store::open(&db).unwrap();
        store
            .import(&rows, "synthetic.csv", "2026-12-01T07:00:00Z")
            .unwrap();
    }
    let settings = || {
        let mut s = Settings::new(&data);
        s.db_path = db.clone();
        s
    };
    let calls: Vec<(&str, Value)> = vec![
        ("overview", json!({})),
        ("subject", json!({"subject": "gym-beispiel-fitness"})),
        ("findings", json!({})),
        ("recurring", json!({})),
        ("counterparty", json!({"text": "Beispiel"})),
        ("search", json!({"query": "beispiel"})),
    ];
    eprintln!("{} bookings", rows.len());
    for (tool, a) in &calls {
        let a = args(a.clone());
        let server = EuropennyServer::new(settings());
        let (first, _) = timed(&server, tool, &a);
        let (repeat, _) = timed(&server, tool, &a);
        eprintln!(
            "{tool:<13} first {:>7.3} s, repeat {:>7.3} s",
            first.as_secs_f64(),
            repeat.as_secs_f64()
        );
        assert!(
            first < BOUND && repeat < BOUND,
            "{tool}: {first:?} {repeat:?}"
        );
    }
    // An acknowledgement clears the cache: the next call loads again.
    let server = EuropennyServer::new(settings());
    let (_, list) = timed(&server, "findings", &args(json!({"format": "json"})));
    let list: Value = serde_json::from_str(&list).unwrap();
    if let Some(id) = list["findings"][0]["id"].as_str() {
        let (ack, _) = timed(
            &server,
            "ack_finding",
            &args(json!({"id": id, "note": "synthetic"})),
        );
        let (after, _) = timed(&server, "findings", &args(json!({})));
        let (again, _) = timed(&server, "findings", &args(json!({})));
        eprintln!(
            "ack_finding   {:>7.3} s; findings after it {:>7.3} s, then {:>7.3} s",
            ack.as_secs_f64(),
            after.as_secs_f64(),
            again.as_secs_f64()
        );
        assert!(ack < BOUND && after < BOUND && again < BOUND);
    }
}
