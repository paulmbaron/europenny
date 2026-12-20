//! Three invented banks with different exports, read through profiles, and
//! statement booking lists of one of them, against one store. Synthetic
//! data only.

use std::path::PathBuf;

use europenny_bank::{
    Balance, Date, FindingsConfig, Firmness, Profile, Store, assess, check_profile, detect_series,
    parse_csv, parse_statement_draft, probe,
};

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn profile(name: &str) -> Profile {
    Profile::load(
        &fixtures()
            .join("bank/profiles")
            .join(format!("{name}.toml")),
    )
    .unwrap()
}

fn bytes(file: &str) -> Vec<u8> {
    std::fs::read(fixtures().join("bank").join(file)).unwrap()
}

fn draft(file: &str) -> europenny_bank::StatementDraft {
    let text = std::fs::read_to_string(fixtures().join("statements").join(file)).unwrap();
    parse_statement_draft(&text).unwrap()
}

#[test]
fn each_bank_reads_through_its_profile() {
    // (file, profile, rows, debits, credits, header line, delimiter)
    let cases = [
        (
            "musterbank-nord-giro-2026-10.csv",
            "musterbank-nord",
            4,
            -126_335,
            315_000,
            4,
            ';',
        ),
        (
            "harbour-current-2026-10.csv",
            "harbour",
            3,
            -117_735,
            315_012,
            1,
            ',',
        ),
        (
            "musterbank-sued-2026-10.tsv",
            "musterbank-sued",
            3,
            -117_735,
            315_000,
            1,
            '\t',
        ),
    ];
    for (file, name, debits_n, debits, credits, header, delim) in cases {
        let b = bytes(file);
        let p = probe(&b);
        assert_eq!(p.header_line, Some(header), "{file}: {p:#?}");
        assert_eq!(p.likely_delimiter, Some(delim), "{file}");
        let prof = profile(name);
        let d =
            europenny_bank::csv_dry_run(&b, &prof, None, file, "2026-12-18T08:00:00Z", None, false)
                .unwrap();
        assert!(d.imports_cleanly(), "{file}: {d:#?}");
        let c = check_profile(&b, &prof);
        assert!(c.unmapped_labels.is_empty(), "{file}: {c:#?}");
        assert_eq!(
            (c.debits_minor, c.credits_minor),
            (debits, credits),
            "{file}"
        );
        assert_eq!(c.debits, debits_n, "{file}: {c:#?}");
        assert_eq!(c.first_date, Date::parse_iso("2026-10-01").ok(), "{file}");
    }
    // The Windows-1252 export: the umlaut is read, the IBAN in the preamble
    // is masked.
    let p = probe(&bytes("musterbank-nord-giro-2026-10.csv"));
    assert_eq!(p.encoding, "windows-1252");
    assert!(
        p.columns.iter().any(|c| c == "Auftraggeber/Empfänger"),
        "{p:#?}"
    );
    assert!(p.lines[1].starts_with("Konto;****"), "{p:#?}");
    assert!(!p.lines.join("\n").contains("0099 8877"), "{p:#?}");
    // The Harbour export marks debits positive.
    let rows = parse_csv(&bytes("harbour-current-2026-10.csv"), &profile("harbour")).unwrap();
    assert_eq!(rows[0].amount_minor, -4_990);
    assert_eq!(rows[1].amount_minor, 315_000);
    // A footer line is refused with its line number.
    let mut with_footer = bytes("musterbank-sued-2026-10.tsv");
    with_footer.extend_from_slice(b"Saldo\t\t\t\t1'972.65\t\n");
    let c = check_profile(&with_footer, &profile("musterbank-sued"));
    assert_eq!((c.rows_parsed, c.refused_count), (4, 1));
    assert_eq!(c.refused[0].line, 6);
}

#[test]
fn statements_and_exports_of_one_account_are_one_set_of_bookings() {
    let mut store = Store::open_in_memory().unwrap();
    let nord = profile("musterbank-nord");
    let rows = parse_csv(&bytes("musterbank-nord-giro-2026-10.csv"), &nord).unwrap();
    store
        .import_with_profile(&rows, "musterbank-nord-giro-2026-10.csv", Some(&nord), "t1")
        .unwrap();
    // October by statement: every booking is already there.
    let october = draft("musterbank-nord-2026-10.toml");
    let c = store.check_statement(&october).unwrap();
    assert_eq!(c.balance, Balance::Checked, "{c:#?}");
    assert_eq!((c.already_stored_count, c.new_count), (5, 0), "{c:#?}");
    assert_eq!(c.account_shown, "Girokonto Musterbank Nord (ending 7766)");
    let w = store.write_statement(&october, None, "t2").unwrap();
    assert_eq!(w.imported, 0);
    assert_eq!(store.count().unwrap(), 5);
    // Each booking keeps both sources: the export row and the statement line.
    for t in store.transactions(None, None).unwrap() {
        let origins: Vec<String> = store
            .sources_of(&t.id)
            .unwrap()
            .into_iter()
            .map(|s| s.origin)
            .collect();
        assert_eq!(origins, ["csv", "statement"], "{}", t.payee);
    }
    // November with a booking missed: refused with the difference.
    let missing = store
        .check_statement(&draft("musterbank-nord-2026-11-missing.toml"))
        .unwrap();
    assert_eq!(
        missing.balance,
        Balance::Off {
            difference_minor: -1_230
        },
        "{missing:#?}"
    );
    assert!(!missing.can_write());
    assert!(
        store
            .write_statement(&draft("musterbank-nord-2026-11-missing.toml"), None, "t3")
            .is_err()
    );
    assert_eq!(store.count().unwrap(), 5);
    // November complete: continues October, five new bookings.
    let november = draft("musterbank-nord-2026-11.toml");
    let c = store.check_statement(&november).unwrap();
    assert!(c.can_write() && c.errors.is_empty(), "{c:#?}");
    assert!(c.warnings.is_empty(), "{c:#?}");
    let w = store.write_statement(&november, None, "t4").unwrap();
    assert_eq!((w.imported, w.balance_checked), (5, true));
    // December without balances: stored, and marked.
    let december = draft("musterbank-nord-2026-12-no-balances.toml");
    let c = store.check_statement(&december).unwrap();
    assert!(
        c.warnings
            .iter()
            .any(|w| w.contains("missing or stopped payments")),
        "{c:#?}"
    );
    let w = store.write_statement(&december, None, "t5").unwrap();
    assert!(!w.balance_checked);
    let periods = store.unchecked_periods().unwrap();
    assert_eq!(periods.len(), 1);
    // Coverage: the statements; the export (first to last row) lies inside.
    let cov = store.coverage("DE00210000000099887766").unwrap();
    let firm: Vec<(String, String, Firmness)> = cov
        .iter()
        .map(|i| (i.from.to_string(), i.to.to_string(), i.firmness))
        .collect();
    assert_eq!(
        firm,
        [
            (
                "2026-10-01".into(),
                "2026-11-30".into(),
                Firmness::BalanceChecked
            ),
            (
                "2026-12-01".into(),
                "2026-12-15".into(),
                Firmness::NotBalanceChecked
            ),
        ]
    );
    // The findings see the December period as unproven.
    let txns = store.transactions(None, None).unwrap();
    let detection = detect_series(&txns);
    let as_of = Date::parse_iso("2026-12-18").unwrap();
    let cfg = FindingsConfig::default();
    let cov = store.coverage_view().unwrap();
    let a = assess(
        &txns,
        &detection,
        as_of,
        &cfg,
        Some(&cov),
        &store.answers().unwrap(),
    );
    let h = &a.horizon;
    assert_eq!(
        h.data_ends,
        Some(Date::parse_iso("2026-11-30").unwrap()),
        "{h:#?}"
    );
    assert!(
        h.line()
            .unwrap_or_default()
            .contains("Not proven or exported"),
        "{h:#?}"
    );
    let list = &a.findings;
    assert!(
        list.iter().all(|f| !f.message.contains("0099887766")),
        "{list:#?}"
    );
}
