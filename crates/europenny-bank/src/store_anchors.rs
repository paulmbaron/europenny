//! Anchors and proven intervals in the store: each test asserts the store
//! and the text it gives. Invented bank and account, stores in memory or in
//! a temporary directory.

use super::*;
use crate::anchors::Basis;
use crate::csv_import::parse_csv;
use crate::statement::parse_statement_draft;

const ACCOUNT: &str = "DE00100000001234567890";

/// The invented Saldobank export: a running balance after each row, oldest
/// first.
fn profile() -> Profile {
    Profile::from_toml_str(
        r#"
name = "saldobank"
delimiter = ";"
date_format = "dd.mm.yyyy"
currency = "EUR"
order = "oldest_first"
[amount]
decimal_separator = ","
thousands_separator = "."
[columns]
booking_date = "Buchung"
amount = "Betrag"
payee = "Name"
kind = "Art"
account_id = "Konto"
balance = "Saldo"
[kinds]
"Lastschrift" = "direct_debit"
"Gutschrift" = "credit"
"#,
    )
    .unwrap()
}

/// Rows (date, amount, name, balance after) as the export prints them.
fn export(rows: &[(&str, &str, &str, &str)]) -> Vec<ParsedRow> {
    let mut s = String::from("Buchung;Betrag;Name;Art;Konto;Saldo\n");
    for (date, amount, name, balance) in rows {
        let art = if amount.starts_with('-') {
            "Lastschrift"
        } else {
            "Gutschrift"
        };
        s.push_str(&format!(
            "{date};{amount};{name};{art};{ACCOUNT};{balance}\n"
        ));
    }
    parse_csv(s.as_bytes(), &profile()).unwrap()
}

/// October: four days of bookings, the balance running from 1,000.00.
fn october() -> Vec<ParsedRow> {
    export(&[
        ("01.10.2026", "-49,90", "Beispiel Fitness GmbH", "950,10"),
        ("02.10.2026", "-500,00", "Vermietung Seeblick GbR", "450,10"),
        (
            "15.10.2026",
            "2.000,00",
            "Musterwerk Technik GmbH",
            "2.450,10",
        ),
        ("15.10.2026", "-12,00", "Kiosk Beispiel", "2.438,10"),
        ("30.10.2026", "-10,00", "Kiosk Beispiel", "2.428,10"),
    ])
}

fn stretches(store: &Store) -> Vec<(String, String, &'static str)> {
    let view = store.coverage_view().unwrap();
    view.account(ACCOUNT)
        .unwrap()
        .stretches
        .iter()
        .map(|s| (s.from.to_string(), s.to.to_string(), s.basis.as_str()))
        .collect()
}

fn e(a: &str, b: &str, c: &'static str) -> (String, String, &'static str) {
    (a.to_string(), b.to_string(), c)
}

#[test]
fn a_running_balance_proves_the_export_and_the_report_says_so() {
    let p = profile();
    let mut store = Store::open_in_memory().unwrap();
    let r = store
        .import_with_profile(&october(), "okt.csv", Some(&p), "t1")
        .unwrap();
    // Start of each of the four days, end of each but the last.
    assert_eq!(store.anchors().unwrap().len(), 7);
    assert_eq!(stretches(&store), [e("2026-10-01", "2026-10-29", "proven")]);
    assert_eq!(
        r.firmness,
        [
            "proven, account ending 7890, 2026-10-01 to 2026-10-29",
            "not counted, account ending 7890, 2026-10-30: the file's last day may be partial; it counts once a later source covers it",
        ]
    );
    let json = serde_json::to_value(&r).unwrap();
    assert_eq!(
        json["firmness"][0],
        "proven, account ending 7890, 2026-10-01 to 2026-10-29"
    );
    // The same file again adds no anchor.
    store
        .import_with_profile(&october(), "okt.csv", Some(&p), "t2")
        .unwrap();
    assert_eq!(store.anchors().unwrap().len(), 7);
    // The status shows the stretch and the anchors.
    let st = store.status().unwrap();
    assert_eq!(st.accounts[0].stretches.len(), 1);
    assert_eq!(st.accounts[0].anchors, 7);
    assert!(st.accounts[0].broken.is_empty());
}

#[test]
fn a_proven_interval_breaks_when_a_booking_in_it_is_retired() {
    let p = profile();
    let mut store = Store::open_in_memory().unwrap();
    store
        .import_with_profile(&october(), "okt.csv", Some(&p), "t1")
        .unwrap();
    let kiosk = store
        .transactions(None, None)
        .unwrap()
        .into_iter()
        .find(|t| t.amount_minor == -1_200)
        .unwrap()
        .id;
    store.retire(&kiosk, "the person says so", "t2").unwrap();
    // The 15th no longer closes: unproven, though an export covers it
    // (one rule for statement and export); the rest stays proven.
    assert_eq!(
        stretches(&store),
        [
            e("2026-10-01", "2026-10-14", "proven"),
            e("2026-10-15", "2026-10-15", "unproven"),
            e("2026-10-16", "2026-10-29", "proven"),
        ]
    );
    let view = store.coverage_view().unwrap();
    let broken = &view.account(ACCOUNT).unwrap().broken;
    assert_eq!(broken.len(), 1);
    assert_eq!(broken[0].difference_minor, -1_200);
    assert!(
        broken[0]
            .sentence()
            .starts_with("2026-10-15 to 2026-10-15: broken, the balances (okt.csv line 4 and okt.csv line 5) differ from the stored bookings by -12.00 EUR"),
        "{}",
        broken[0].sentence()
    );
    let json = serde_json::to_value(store.status().unwrap()).unwrap();
    assert_eq!(json["accounts"][0]["broken"][0]["difference_minor"], -1_200);
    assert_eq!(json["accounts"][0]["stretches"][1]["basis"], "unproven");
    // An absence there cannot be checked, and says why and what to do.
    let day = Date::parse_iso("2026-10-15").unwrap();
    let why = store
        .coverage_view()
        .unwrap()
        .support(ACCOUNT, day, day)
        .unwrap_err();
    assert_eq!(
        why.phrase(),
        "the balances of account ending 7890 from 2026-10-15 to 2026-10-15 do not close (difference -12.00 EUR): import the export or statement covering 2026-10-15 to 2026-10-15 again"
    );
    // Restored, it is proven again: proof is read, never stored.
    store.restore(&kiosk).unwrap();
    assert_eq!(stretches(&store), [e("2026-10-01", "2026-10-29", "proven")]);
}

#[test]
fn two_statement_anchors_that_do_not_close_are_broken() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .import_with_profile(&october(), "okt.csv", Some(&profile()), "t1")
        .unwrap();
    // A November statement whose opening balance is not October's end.
    let text = format!(
        "account = \"Girokonto\"\naccount_id = \"{ACCOUNT}\"\nfrom = \"2026-11-01\"\nto = \"2026-11-30\"\nopening_balance = 300000\nclosing_balance = 299000\nbalances_at = \"Seite 1\"\nbalance_by = \"booking_date\"\nsource = \"finanzen/akten/auszug-nov.pdf\"\nbookings = [\n  {{ date = \"2026-11-05\", amount = -1000, counterparty = \"Kiosk Beispiel\", kind = \"other\" }},\n]\n"
    );
    store
        .write_statement(&parse_statement_draft(&text).unwrap(), None, "t2")
        .unwrap();
    // November closes on its own; the stretch from October's last full day
    // to November's opening does not: 2,428.10 then 3,000.00 with 10.00 of
    // bookings between.
    let view = store.coverage_view().unwrap();
    let a = view.account(ACCOUNT).unwrap();
    assert_eq!(a.broken.len(), 1, "{:?}", a.broken);
    let b = &a.broken[0];
    assert_eq!(
        (b.from.to_string(), b.to.to_string()),
        ("2026-10-30".into(), "2026-10-31".into())
    );
    assert_eq!(b.difference_minor, 300_000 - 243_810 + 1_000);
    assert_eq!(
        stretches(&store),
        [
            e("2026-10-01", "2026-10-29", "proven"),
            e("2026-10-30", "2026-10-31", "gap"),
            e("2026-11-01", "2026-11-30", "proven"),
        ]
    );
    // The statement's anchors name their rows.
    let anchors = store.anchors().unwrap();
    assert!(anchors.iter().any(|a| a.source_row == "opening balance"
        && a.at == crate::anchors::AnchorAt::Start
        && a.source == crate::anchors::AnchorSource::Statement));
}

#[test]
fn a_late_booking_inside_a_proven_interval_breaks_it_until_the_balance_agrees() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .import_with_profile(&october(), "okt.csv", Some(&profile()), "t1")
        .unwrap();
    // An export without balances brings one more booking on the 20th.
    let plain = Profile::from_toml_str(&profile_text_without_balance()).unwrap();
    let mut rows = parse_csv(
        format!("Buchung;Betrag;Name;Art;Konto\n20.10.2026;-5,00;Kiosk Beispiel;Lastschrift;{ACCOUNT}\n21.10.2026;-1,00;Kiosk Beispiel;Lastschrift;{ACCOUNT}\n").as_bytes(),
        &plain,
    )
    .unwrap();
    rows.truncate(1);
    store
        .import_with_profile(&rows, "spaet.csv", Some(&plain), "t2")
        .unwrap();
    let got = stretches(&store);
    // The interval it falls in no longer closes: unproven, not exported.
    assert!(
        got.contains(&e("2026-10-16", "2026-10-29", "unproven")),
        "{got:?}"
    );
    assert!(!got.iter().any(|s| s.2 == "proven" && s.0 == "2026-10-16"));
}

fn profile_text_without_balance() -> String {
    r#"
name = "ohnesaldo"
delimiter = ";"
date_format = "dd.mm.yyyy"
currency = "EUR"
[amount]
decimal_separator = ","
thousands_separator = "."
[columns]
booking_date = "Buchung"
amount = "Betrag"
payee = "Name"
kind = "Art"
account_id = "Konto"
[kinds]
"Lastschrift" = "direct_debit"
"#
    .to_string()
}

#[test]
fn an_export_without_balances_is_exported_and_a_hole_is_a_gap() {
    let plain = Profile::from_toml_str(&profile_text_without_balance()).unwrap();
    let mut store = Store::open_in_memory().unwrap();
    for (file, a, b) in [
        ("a.csv", "01.09.2026", "10.09.2026"),
        ("b.csv", "01.11.2026", "10.11.2026"),
    ] {
        let rows = parse_csv(
            format!("Buchung;Betrag;Name;Art;Konto\n{a};-5,00;Kiosk;Lastschrift;{ACCOUNT}\n{b};-5,00;Kiosk;Lastschrift;{ACCOUNT}\n").as_bytes(),
            &plain,
        )
        .unwrap();
        let r = store
            .import_with_profile(&rows, file, Some(&plain), "t")
            .unwrap();
        assert!(
            r.firmness[0].starts_with("exported, account ending 7890"),
            "{:?}",
            r.firmness
        );
    }
    assert_eq!(
        stretches(&store),
        [
            e("2026-09-01", "2026-09-09", "exported"),
            e("2026-09-10", "2026-10-31", "gap"),
            e("2026-11-01", "2026-11-09", "exported"),
        ]
    );
    assert_eq!(
        store.coverage_view().unwrap().support(
            ACCOUNT,
            Date::parse_iso("2026-10-01").unwrap(),
            Date::parse_iso("2026-10-05").unwrap()
        ),
        Err(crate::anchors::Shortfall::NotCovered {
            account: "ending 7890".into(),
            from: Date::parse_iso("2026-10-01").unwrap(),
            to: Date::parse_iso("2026-10-05").unwrap(),
            basis: Basis::Gap,
        })
    );
}

#[test]
fn schema_three_upgrades_to_four_with_a_backup_and_keeps_its_acknowledgements() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("europenny.db");
    Store::create_at_version(&path, 3).unwrap();
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute(
            "INSERT INTO acknowledgements (finding_id, note, acknowledged_at) VALUES ('0123456789abcdef', 'paid by hand', 't0'), ('keep-both:a:b', 'x', 't0')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO statements (account, account_name, period_from, period_to, currency, opening_minor, closing_minor, balance_checked, source_file, written_at, bookings, imported, balance_by) VALUES (?1, 'Girokonto', '2026-10-01', '2026-10-31', 'EUR', 1000, 900, 1, 'okt.pdf', 't0', 0, 0, 'value_date')",
            params![ACCOUNT],
        )
        .unwrap();
    }
    // Reading never upgrades, and says what is not shown.
    {
        let ro = Store::open_read_only(&path).unwrap().unwrap();
        assert_eq!(ro.schema_version().unwrap(), 3);
        assert!(ro.anchors().unwrap().is_empty());
        let note = ro.upgrade_note().unwrap();
        assert!(
            note.contains("balance anchors and proven intervals"),
            "{note}"
        );
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.schema_version().unwrap(), 4);
    assert_eq!(store.migrated_from(), Some(3));
    assert!(store.backup_path().is_some_and(Path::exists));
    // The statement's printed balances became anchors, by value date.
    let anchors = store.anchors().unwrap();
    assert_eq!(anchors.len(), 2);
    assert!(anchors.iter().all(|a| a.by_value_date));
    // The acknowledgement became a `seen` answer; keep-both stays where it was.
    let n: i64 = store
        .conn
        .query_row(
            "SELECT COUNT(*) FROM finding_answers WHERE state = 'seen' AND migrated = 1 AND finding_id = '0123456789abcdef'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
    let kept: i64 = store
        .conn
        .query_row("SELECT COUNT(*) FROM finding_answers", [], |r| r.get(0))
        .unwrap();
    assert_eq!(kept, 1);
}

#[test]
fn an_account_is_closed_by_its_end_and_the_words_are_kept() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .import_with_profile(&october(), "okt.csv", Some(&profile()), "t1")
        .unwrap();
    assert!(
        store
            .close_account("78", Date::parse_iso("2026-11-01").unwrap(), "closed", "t")
            .is_err()
    );
    assert!(
        store
            .close_account(
                "9999",
                Date::parse_iso("2026-11-01").unwrap(),
                "closed",
                "t"
            )
            .is_err()
    );
    assert!(
        store
            .close_account("7890", Date::parse_iso("2026-11-01").unwrap(), "  ", "t")
            .is_err()
    );
    let c = store
        .close_account(
            "ending 7890",
            Date::parse_iso("2026-11-01").unwrap(),
            "the bank closed it",
            "t2",
        )
        .unwrap();
    assert_eq!(c.account_shown, "ending 7890");
    assert_eq!(store.account_closures().unwrap(), [c]);
    assert_eq!(
        store
            .coverage_view()
            .unwrap()
            .account(ACCOUNT)
            .unwrap()
            .closed_from,
        Some(Date::parse_iso("2026-11-01").unwrap())
    );
    assert_eq!(store.account_by_end("1234 5678 90").unwrap(), ACCOUNT);
}

/// Reviewer's case (item 6): a closing can be corrected. A date before the
/// account's last booking is refused naming it; reopening needs words and
/// a closed account; the latest statement holds and every earlier one is
/// kept.
#[test]
fn the_latest_closing_statement_holds_and_the_history_is_kept() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .import_with_profile(&october(), "okt.csv", Some(&profile()), "t1")
        .unwrap();
    let closed_from = |s: &Store| {
        s.coverage_view()
            .unwrap()
            .account(ACCOUNT)
            .unwrap()
            .closed_from
    };
    let e = store
        .close_account("7890", Date::parse_iso("2026-10-20").unwrap(), "w", "t")
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("has bookings on or after 2026-10-20; the newest is 2026-10-30 Kiosk Beispiel -10.00 EUR (booking "),
        "{e}"
    );
    assert!(store.account_closures().unwrap().is_empty());
    let e = store
        .reopen_account("7890", "w", "t")
        .unwrap_err()
        .to_string();
    assert!(e.contains("is not recorded as closed"), "{e}");
    let first = store
        .close_account(
            "7890",
            Date::parse_iso("2026-10-31").unwrap(),
            "moved banks",
            "t2",
        )
        .unwrap();
    assert_eq!(
        closed_from(&store),
        Some(Date::parse_iso("2026-10-31").unwrap())
    );
    assert!(store.reopen_account("7890", "  ", "t").is_err());
    let open = store
        .reopen_account("7890", "closed by mistake", "t3")
        .unwrap();
    assert!(open.reopened && open.closed_from.is_none());
    assert_eq!(
        open.sentence(),
        "account ending 7890 open again (closed by mistake)"
    );
    assert_eq!(closed_from(&store), None);
    let again = store
        .close_account(
            "7890",
            Date::parse_iso("2026-12-01").unwrap(),
            "closed after all",
            "t4",
        )
        .unwrap();
    assert_eq!(
        closed_from(&store),
        Some(Date::parse_iso("2026-12-01").unwrap())
    );
    assert_eq!(store.account_closures().unwrap(), [first, open, again]);
}
