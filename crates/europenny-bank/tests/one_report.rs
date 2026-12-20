//! Item 7: one import report for every source. The same invented account
//! (Musterbank Nord, synthetic) and the same month, October, are brought
//! in once from a CSV export and once from the booking list of the
//! statement, each into an empty store: both reports have the same fields
//! in the same order with the same wording, a field that does not apply
//! says "not applicable", and a dry run gives the same report as the real
//! run but for its heading and its outcome.

use std::path::PathBuf;

use europenny_bank::{
    Date, Profile, ReadCounts, ReadImport, SourceReport, Store, csv_dry_run, csv_report,
    import_log_detail, parse_csv_lenient, parse_statement_draft, render_report, statement_dry_run,
    statement_report,
};
use sha2::{Digest, Sha256};

const NOW: &str = "2026-12-18T08:00:00Z";

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn today() -> Option<Date> {
    Some(Date::parse_iso("2026-12-18").unwrap())
}

/// Top-level field names of a report's text, in order ("account" for
/// each account line).
fn labels(text: &str) -> Vec<String> {
    text.lines()
        .skip(1)
        .filter(|l| !l.starts_with("  "))
        .map(|l| {
            let head = l.split(':').next().unwrap_or("");
            if head.starts_with("account ") {
                "account".to_string()
            } else {
                head.to_string()
            }
        })
        .collect()
}

/// The CSV export of October, dry run then real import.
fn csv_reports(store: &mut Store) -> (SourceReport, SourceReport, String) {
    let profile = Profile::load(&fixtures().join("bank/profiles/musterbank-nord.toml")).unwrap();
    let file = "musterbank-nord-giro-2026-10.csv";
    let bytes = std::fs::read(fixtures().join("bank").join(file)).unwrap();
    let dry = csv_dry_run(&bytes, &profile, Some(store), file, NOW, today(), false)
        .unwrap()
        .report
        .unwrap();
    let read = parse_csv_lenient(&bytes, &profile).unwrap();
    let hash = sha(&bytes);
    let r = store
        .import_read(&ReadImport {
            read: &read,
            file,
            sha256: &hash,
            profile: &profile,
            now: NOW,
            today: today(),
            accept_mismatch: false,
        })
        .unwrap();
    let real = csv_report(&r, ReadCounts::of(&read), &hash, &profile.name, false);
    (dry, real, import_log_detail(&r))
}

/// The October statement's booking list, dry run then real write.
fn statement_reports(store: &mut Store) -> (SourceReport, SourceReport) {
    let text = std::fs::read_to_string(fixtures().join("statements/musterbank-nord-2026-10.toml"))
        .unwrap();
    let draft = parse_statement_draft(&text).unwrap();
    let hash = sha(b"the statement file");
    let dry = statement_dry_run(&draft, Some(store), &draft.source, Some(&hash), NOW, false)
        .unwrap()
        .report;
    let w = store.write_statement(&draft, Some(&hash), NOW).unwrap();
    let real = statement_report(&w, &draft.source, Some(&hash), false);
    (dry, real)
}

const CSV_REPORT: &str = "import: written to the store
source: csv musterbank-nord-giro-2026-10.csv, sha256 0d491178d588, profile musterbank-nord
account ending 7766: read 5, refused 0, pending not stored 0, already stored 0, stored under another form 0, stored from a statement 0, new 5, held 0, late bookings 0
date range: 2026-10-01 to 2026-10-20
overlap:
  account ending 7766: nothing stored yet for this account
file lacks: nothing
possible twins: none
firmness:
  exported, account ending 7766, 2026-10-01 to 2026-10-19
  not counted, account ending 7766, 2026-10-20: the file's last day may be partial; it counts once a later source covers it
notes: none
outcome: stored
";

const STATEMENT_REPORT: &str = "import: written to the store
source: statement finanzen/akten/musterbank-nord-auszug-2026-10.pdf, sha256 3644aaac8442, statement 2026-10-01 to 2026-10-31
account ending 7766: read 5, refused not applicable, pending not stored not applicable, already stored 0, stored under another form not applicable, stored from a statement not applicable, new 5, held not applicable, late bookings not applicable
date range: 2026-10-01 to 2026-10-31
overlap: not applicable
file lacks: nothing
possible twins: not applicable
firmness:
  proven, account ending 7766, 2026-10-01 to 2026-10-31
notes:
  account: a new account (no booking of it is stored yet)
outcome: stored
";

#[test]
fn both_sources_give_the_same_report() {
    // One account, one month, each source into an empty store.
    let (csv_dry, csv, log) = csv_reports(&mut Store::open_in_memory().unwrap());
    let (st_dry, st) = statement_reports(&mut Store::open_in_memory().unwrap());
    assert_eq!(log, "5 rows read, 5 new, 0 already there");
    let texts = [
        render_report(&csv_dry),
        render_report(&csv),
        render_report(&st_dry),
        render_report(&st),
    ];
    let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("one_report.txt");
    std::fs::write(&out, texts.join("----\n")).unwrap();
    // A dry run is the real run but for its heading and its outcome.
    for (dry, real) in [(&texts[0], &texts[1]), (&texts[2], &texts[3])] {
        assert!(dry.starts_with("dry run: nothing was written\n"), "{dry}");
        assert!(dry.ends_with("\noutcome: would be stored\n"), "{dry}");
        assert!(real.starts_with("import: written to the store\n"), "{real}");
        assert!(real.ends_with("\noutcome: stored\n"), "{real}");
        let body = |t: &str| -> Vec<String> {
            let lines: Vec<&str> = t.lines().collect();
            lines[1..lines.len() - 1]
                .iter()
                .map(|l| l.to_string())
                .collect()
        };
        assert_eq!(body(dry), body(real));
    }
    // The same fields in the same order, for both sources.
    assert_eq!(labels(&texts[1]), labels(&texts[3]));
    assert_eq!(
        labels(&texts[1]),
        [
            "source",
            "account",
            "date range",
            "overlap",
            "file lacks",
            "possible twins",
            "firmness",
            "notes",
            "outcome"
        ]
    );
    // The same JSON fields in the same order; what does not apply says so.
    let order = |r: &SourceReport, keys: &[&str]| -> Vec<String> {
        // Serialised straight from the struct: its field order.
        let text = serde_json::to_string(r).unwrap();
        let mut seen: Vec<(usize, String)> = keys
            .iter()
            .map(|k| (text.find(&format!("\"{k}\":")).unwrap(), k.to_string()))
            .collect();
        seen.sort();
        seen.into_iter().map(|(_, k)| k).collect()
    };
    let top = [
        "dry_run",
        "source",
        "accounts",
        "date_range",
        "overlap",
        "file_lacks",
        "possible_twins",
        "firmness",
        "notes",
        "outcome",
    ];
    assert_eq!(order(&csv, &top), top);
    assert_eq!(order(&st, &top), top);
    let account = [
        "read",
        "refused",
        "pending_not_stored",
        "already_stored",
        "stored_under_another_form",
        "stored_from_a_statement",
        "new",
        "held",
        "late_bookings",
    ];
    assert_eq!(order(&csv, &account), account);
    assert_eq!(order(&st, &account), account);
    for field in [
        "\"account\"",
        "\"read\"",
        "\"refused\"",
        "\"pending_not_stored\"",
        "\"already_stored\"",
        "\"stored_under_another_form\"",
        "\"stored_from_a_statement\"",
        "\"new\"",
        "\"held\"",
        "\"late_bookings\"",
    ] {
        let has = |r: &SourceReport| {
            serde_json::to_string(&serde_json::to_value(r).unwrap()["accounts"][0])
                .unwrap()
                .contains(field)
        };
        assert!(has(&csv) && has(&st), "{field}");
    }
    let st_json = serde_json::to_value(&st).unwrap();
    assert_eq!(st_json["overlap"], "not applicable");
    assert_eq!(st_json["possible_twins"], "not applicable");
    assert_eq!(st_json["accounts"][0]["held"], "not applicable");
    let csv_json = serde_json::to_value(&csv).unwrap();
    assert_eq!(csv_json["accounts"][0]["refused"], 0);
    // One account and one month: both sources read and store the same
    // five bookings.
    let counts = |r: &SourceReport| {
        (
            r.accounts[0].account.clone(),
            r.accounts[0].read,
            r.accounts[0].new,
        )
    };
    assert_eq!(counts(&csv), counts(&st));
    assert_eq!(
        csv.date_range.map(|d| d.from),
        st.date_range.map(|d| d.from)
    );
    // Golden: the whole text of both real runs.
    assert_eq!(texts[1], CSV_REPORT, "{}", out.display());
    assert_eq!(texts[3], STATEMENT_REPORT, "{}", out.display());
}
