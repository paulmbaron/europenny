//! The ways a booking could be lost or stored twice, one test each, every
//! one asserting the safe outcome. Invented bank and account, stores in
//! memory or in a temporary directory.

use super::*;
use crate::amount::SignConvention;
use crate::csv_import::parse_csv;
use crate::statement::parse_statement_draft;
use crate::store::OverlapState;

const ACCOUNT: &str = "DE00100000001234567890";
const HEADER: &str = "Buchung;Valuta;Betrag;Name;Zweck;Art;Konto";
const HEADER_ID: &str = "Buchung;Valuta;Betrag;Name;Zweck;Art;Konto;Id";

/// The invented Testbank export, with or without its transaction id
/// column, and a label mapping that `rename` can change.
/// The dry run of a CSV import of `text` on a copy of `store`.
fn dry_csv(text: &str, p: &Profile, store: &Store) -> crate::report::CsvDryRun {
    crate::report::csv_dry_run(
        text.as_bytes(),
        p,
        Some(store),
        "dry.csv",
        "2026-12-18T08:00:00Z",
        None,
        false,
    )
    .unwrap()
}

/// The dry run of an import of `rows` (on a copy of the store).
fn dry(store: &Store, rows: &[ParsedRow]) -> ImportReport {
    store
        .dry_run_import(
            rows,
            "dry.csv",
            "0",
            None,
            "2026-12-18T08:00:00Z",
            None,
            false,
        )
        .unwrap()
}

fn profile(with_id: bool, debit_label: &str) -> Profile {
    let id = if with_id { "bank_id = \"Id\"\n" } else { "" };
    Profile::from_toml_str(&format!(
        r#"
name = "testbank"
delimiter = ";"
date_format = "dd.mm.yyyy"
currency = "EUR"
[amount]
decimal_separator = ","
thousands_separator = "."
[columns]
booking_date = "Buchung"
value_date = "Valuta"
amount = "Betrag"
payee = "Name"
purpose = "Zweck"
kind = "Art"
account_id = "Konto"
{id}
[kinds]
"{debit_label}" = "direct_debit"
"Karte" = "card"
"Gutschrift" = "credit"
"#
    ))
    .unwrap()
}

fn export(p: &Profile, lines: &[&str]) -> Vec<ParsedRow> {
    let header = if p.columns.bank_id.is_some() {
        HEADER_ID
    } else {
        HEADER
    };
    let mut s = format!("{header}\n");
    for l in lines {
        s.push_str(l);
        s.push('\n');
    }
    parse_csv(s.as_bytes(), p).unwrap()
}

/// One export line: booking date, value date, amount, name, purpose,
/// label, account; with `id`, the bank's id appended.
fn line(
    date: &str,
    value: &str,
    amount: &str,
    name: &str,
    label: &str,
    id: Option<&str>,
) -> String {
    let mut s = format!("{date};{value};{amount};{name};;{label};{ACCOUNT}");
    if let Some(id) = id {
        s.push(';');
        s.push_str(id);
    }
    s
}

/// A booking list for the account: `balanced` prints an opening balance of
/// 1,000.00 and the closing balance the lines add up to.
fn statement(
    from: &str,
    to: &str,
    balanced: bool,
    by: &str,
    lines: &[(&str, Option<&str>, i64, &str)],
) -> String {
    let sum: i64 = lines.iter().map(|l| l.2).sum();
    let balances = if balanced {
        format!(
            "opening_balance = 100000\nclosing_balance = {}\nbalances_at = \"Seite 1 oben und unten\"\n",
            100_000 + sum
        )
    } else {
        String::new()
    };
    let mut s = format!(
        "account = \"Girokonto\"\naccount_id = \"{ACCOUNT}\"\nfrom = \"{from}\"\nto = \"{to}\"\n{balances}balance_by = \"{by}\"\nsource = \"finanzen/akten/auszug-{from}.pdf\"\nbookings = [\n"
    );
    for (date, value, amount, name) in lines {
        let v = value
            .map(|v| format!(", value_date = \"{v}\""))
            .unwrap_or_default();
        s.push_str(&format!(
            "  {{ date = \"{date}\"{v}, amount = {amount}, counterparty = \"{name}\", kind = \"other\" }},\n"
        ));
    }
    s.push_str("]\n");
    s
}

/// `text` with its balances moved to start at `open` (to continue the
/// previous statement).
fn reopened(text: &str, open: i64) -> String {
    let closing: i64 = text
        .lines()
        .find_map(|l| l.strip_prefix("closing_balance = "))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(100_000);
    text.replace(
        "opening_balance = 100000",
        &format!("opening_balance = {open}"),
    )
    .replace(
        &format!("closing_balance = {closing}"),
        &format!("closing_balance = {}", closing - 100_000 + open),
    )
}

fn draft(text: &str) -> StatementDraft {
    parse_statement_draft(text).unwrap()
}

fn live(store: &Store) -> usize {
    store.transactions(None, None).unwrap().len()
}

fn id_of(store: &Store, date: &str, amount: i64) -> String {
    store
        .transactions(None, None)
        .unwrap()
        .into_iter()
        .find(|t| t.booking_date.to_string() == date && t.amount_minor == amount)
        .map(|t| t.id)
        .unwrap()
}

const GYM: (&str, Option<&str>, i64, &str) = ("2026-10-01", None, -4990, "Beispiel Fitness");
const RENT: (&str, Option<&str>, i64, &str) = ("2026-10-02", None, -112_000, "Vermietung Seeblick");
const SHOP: (&str, Option<&str>, i64, &str) = ("2026-10-20", None, -1200, "Kiosk Beispiel");

fn october_export() -> Vec<String> {
    vec![
        line(
            "01.10.2026",
            "01.10.2026",
            "-49,90",
            "Beispiel Fitness GmbH",
            "Lastschrift",
            None,
        ),
        line(
            "02.10.2026",
            "02.10.2026",
            "-1.120,00",
            "Vermietung Seeblick GbR",
            "Lastschrift",
            None,
        ),
        line(
            "20.10.2026",
            "20.10.2026",
            "-12,00",
            "Kiosk Beispiel",
            "Karte",
            None,
        ),
    ]
}

fn refs(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}

#[test]
fn one_page_of_a_two_page_statement_after_a_csv_loses_nothing() {
    let p = profile(false, "Lastschrift");
    let mut store = Store::open_in_memory().unwrap();
    store
        .import_with_profile(
            &export(&p, &refs(&october_export())),
            "okt.csv",
            Some(&p),
            "t1",
        )
        .unwrap();
    // Page 1 only: no closing balance on it, one of the three bookings.
    let page = statement("2026-10-01", "2026-10-31", false, "booking_date", &[GYM]);
    let c = store.check_statement(&draft(&page)).unwrap();
    assert!(c.can_write(), "{:?}", c.errors);
    assert_eq!(
        (
            c.already_stored_count,
            c.new_count,
            c.not_on_statement_count
        ),
        (1, 0, 2)
    );
    assert!(
        c.warnings
            .iter()
            .any(|w| w.contains("proves nothing about completeness"))
    );
    let w = store.write_statement(&draft(&page), None, "t2").unwrap();
    assert!(!w.balance_checked);
    // Nothing lost, nothing stored twice, the period is not proven.
    assert_eq!(live(&store), 3);
    assert_eq!(store.unchecked_periods().unwrap().len(), 1);
    assert!(store.held().unwrap().is_empty());
}

#[test]
fn a_booking_at_a_month_boundary_by_value_date_in_both_directions() {
    // Booked on 31 October, value date 1 November.
    let mut store = Store::open_in_memory().unwrap();
    let oct = statement(
        "2026-10-01",
        "2026-10-31",
        true,
        "booking_date",
        &[
            GYM,
            (
                "2026-10-31",
                Some("2026-11-01"),
                -2500,
                "Tankstelle Beispiel",
            ),
        ],
    );
    store.write_statement(&draft(&oct), None, "t1").unwrap();
    // November balances by value date: the booking lies in its period by
    // value date, but October proves it; it is not missing from November.
    let nov = reopened(
        &statement(
            "2026-11-01",
            "2026-11-30",
            true,
            "value_date",
            &[("2026-11-03", None, -3000, "Apotheke")],
        ),
        92510,
    );
    let c = store.check_statement(&draft(&nov)).unwrap();
    assert!(c.can_write(), "{:?}", c.errors);
    assert_eq!(c.not_on_statement_count, 0);
    store.write_statement(&draft(&nov), None, "t2").unwrap();
    assert_eq!(live(&store), 3);

    // Booked on 1 November, value date 31 October, the other way round.
    let mut store = Store::open_in_memory().unwrap();
    let oct = statement(
        "2026-10-01",
        "2026-10-31",
        true,
        "value_date",
        &[
            GYM,
            (
                "2026-11-01",
                Some("2026-10-31"),
                -2500,
                "Tankstelle Beispiel",
            ),
        ],
    );
    store.write_statement(&draft(&oct), None, "t1").unwrap();
    let nov = reopened(
        &statement(
            "2026-11-01",
            "2026-11-30",
            true,
            "booking_date",
            &[("2026-11-03", None, -3000, "Apotheke")],
        ),
        92510,
    );
    let c = store.check_statement(&draft(&nov)).unwrap();
    assert!(c.can_write(), "{:?}", c.errors);
    store.write_statement(&draft(&nov), None, "t2").unwrap();
    // The export brings the same booking with its value date: October's,
    // by value date, so it pairs and is neither held nor stored twice.
    let p = profile(false, "Lastschrift");
    let r = store
        .import_with_profile(
            &export(
                &p,
                &[&line(
                    "01.11.2026",
                    "31.10.2026",
                    "-25,00",
                    "TANKSTELLE BEISPIEL 0815",
                    "Karte",
                    None,
                )],
            ),
            "nov.csv",
            Some(&p),
            "t3",
        )
        .unwrap();
    assert_eq!((r.imported, r.from_statements, r.held.len()), (0, 1, 0));
    assert_eq!(live(&store), 3);
}

#[test]
fn the_same_export_after_the_bank_changed_its_ids() {
    let p = profile(true, "Lastschrift");
    let first: Vec<String> = october_export()
        .iter()
        .enumerate()
        .map(|(i, l)| format!("{l};A-{i}"))
        .collect();
    let again: Vec<String> = october_export()
        .iter()
        .enumerate()
        .map(|(i, l)| format!("{l};B-{i}"))
        .collect();
    let mut store = Store::open_in_memory().unwrap();
    store
        .import_with_profile(&export(&p, &refs(&first)), "a.csv", Some(&p), "t1")
        .unwrap();
    let plan = dry(&store, &export(&p, &refs(&again)));
    assert_eq!((plan.another_form, plan.imported), (3, 0));
    let r = store
        .import_with_profile(&export(&p, &refs(&again)), "b.csv", Some(&p), "t2")
        .unwrap();
    assert_eq!((r.imported, r.another_form), (0, 3));
    assert_eq!(live(&store), 3);
    let id = id_of(&store, "2026-10-01", -4990);
    assert_eq!(store.sources_of(&id).unwrap().len(), 2);
}

#[test]
fn the_same_export_after_the_profile_gained_a_bank_id() {
    let mut store = Store::open_in_memory().unwrap();
    let plain = profile(false, "Lastschrift");
    store
        .import_with_profile(
            &export(&plain, &refs(&october_export())),
            "a.csv",
            Some(&plain),
            "t1",
        )
        .unwrap();
    let with_id = profile(true, "Lastschrift");
    let lines: Vec<String> = october_export()
        .iter()
        .enumerate()
        .map(|(i, l)| format!("{l};X-{i}"))
        .collect();
    let r = store
        .import_with_profile(
            &export(&with_id, &refs(&lines)),
            "b.csv",
            Some(&with_id),
            "t2",
        )
        .unwrap();
    assert_eq!((r.imported, r.another_form), (0, 3));
    assert_eq!(live(&store), 3);
}

#[test]
fn the_same_export_after_a_reworded_kind_label() {
    let mut store = Store::open_in_memory().unwrap();
    let old = profile(false, "Lastschrift");
    store
        .import_with_profile(
            &export(&old, &refs(&october_export())),
            "a.csv",
            Some(&old),
            "t1",
        )
        .unwrap();
    let new = profile(false, "SEPA-Lastschrift");
    let lines: Vec<String> = october_export()
        .iter()
        .map(|l| l.replace(";Lastschrift;", ";SEPA-Lastschrift;"))
        .collect();
    let r = store
        .import_with_profile(&export(&new, &refs(&lines)), "b.csv", Some(&new), "t2")
        .unwrap();
    assert_eq!((r.imported, r.another_form), (0, 2));
    assert_eq!(r.skipped_duplicates, 3);
    assert_eq!(live(&store), 3);
}

#[test]
fn a_csv_date_one_day_off_at_the_period_edge() {
    let p = profile(false, "Lastschrift");
    let kiosk_nov = line(
        "01.11.2026",
        "01.11.2026",
        "-12,00",
        "Kiosk Beispiel",
        "Karte",
        None,
    );
    // CSV first: the export dates it 1 November, the statement 31 October.
    let mut store = Store::open_in_memory().unwrap();
    store
        .import_with_profile(&export(&p, &[&kiosk_nov]), "nov.csv", Some(&p), "t1")
        .unwrap();
    let id = id_of(&store, "2026-11-01", -1200);
    let oct = statement(
        "2026-10-01",
        "2026-10-31",
        true,
        "booking_date",
        &[GYM, ("2026-10-31", None, -1200, "Kiosk Beispiel")],
    );
    let c = store.check_statement(&draft(&oct)).unwrap();
    assert!(!c.can_write());
    assert_eq!(c.undecided.len(), 1);
    assert_eq!(c.undecided[0].candidates[0].id, id);
    let decided = oct.replace(
        "counterparty = \"Kiosk Beispiel\", kind = \"other\" }",
        &format!("counterparty = \"Kiosk Beispiel\", kind = \"other\", same_as = \"{id}\" }}"),
    );
    let w = store.write_statement(&draft(&decided), None, "t2").unwrap();
    assert_eq!((w.imported, w.already_stored), (1, 1));
    assert_eq!(live(&store), 2);
    // November does not miss it: October proves it.
    let nov = reopened(
        &statement(
            "2026-11-01",
            "2026-11-30",
            true,
            "booking_date",
            &[("2026-11-03", None, -3000, "Apotheke")],
        ),
        93810,
    );
    assert!(store.check_statement(&draft(&nov)).unwrap().can_write());

    // Statement first: the export row a day later is held, not stored twice.
    let mut store = Store::open_in_memory().unwrap();
    store
        .write_statement(
            &draft(&statement(
                "2026-10-01",
                "2026-10-31",
                true,
                "booking_date",
                &[GYM, ("2026-10-31", None, -1200, "Kiosk Beispiel")],
            )),
            None,
            "t1",
        )
        .unwrap();
    let r = store
        .import_with_profile(&export(&p, &[&kiosk_nov]), "nov.csv", Some(&p), "t2")
        .unwrap();
    assert_eq!((r.imported, r.held.len()), (0, 1));
    assert_eq!(live(&store), 2);
}

#[test]
fn same_as_pointing_at_last_months_rent_is_refused() {
    let p = profile(false, "Lastschrift");
    let mut store = Store::open_in_memory().unwrap();
    store
        .import_with_profile(
            &export(
                &p,
                &[&line(
                    "02.09.2026",
                    "02.09.2026",
                    "-1.120,00",
                    "Vermietung Seeblick GbR",
                    "Lastschrift",
                    None,
                )],
            ),
            "sep.csv",
            Some(&p),
            "t1",
        )
        .unwrap();
    let september = id_of(&store, "2026-09-02", -112_000);
    let oct = statement("2026-10-01", "2026-10-31", true, "booking_date", &[RENT]).replace(
        "kind = \"other\" }",
        &format!("kind = \"other\", same_as = \"{september}\" }}"),
    );
    let c = store.check_statement(&draft(&oct)).unwrap();
    assert!(
        c.errors.iter().any(|e| e.contains("30 days from the line")),
        "{:?}",
        c.errors
    );
    assert!(store.write_statement(&draft(&oct), None, "t2").is_err());
    assert_eq!(live(&store), 1);
    assert!(store.statements().unwrap().is_empty());
}

#[test]
fn a_draft_that_still_carries_supersedes_is_refused_with_the_hint() {
    let text = format!(
        "{}supersedes = [{{ id = \"x\", reason = \"y\" }}]\n",
        statement("2026-10-01", "2026-10-31", true, "booking_date", &[GYM])
    );
    let e = parse_statement_draft(&text).unwrap_err().to_string();
    assert!(e.contains("supersedes is no longer part"), "{e}");
    assert!(e.contains("booking_retire"), "{e}");
}

#[test]
fn retire_and_restore() {
    let p = profile(false, "Lastschrift");
    let mut store = Store::open_in_memory().unwrap();
    store
        .import_with_profile(
            &export(&p, &refs(&october_export())),
            "okt.csv",
            Some(&p),
            "t1",
        )
        .unwrap();
    let kiosk = id_of(&store, "2026-10-20", -1200);
    assert!(store.retire(&kiosk, "  ", "t2").is_err());
    let r = store
        .retire(&kiosk, "doppelt gebucht, sagt die Bank", "t2")
        .unwrap();
    assert_eq!(r.reason, "doppelt gebucht, sagt die Bank");
    assert_eq!(live(&store), 2);
    assert_eq!(store.count().unwrap(), 3);
    assert!(store.retire(&kiosk, "again", "t3").is_err());
    let retired = store.retired().unwrap();
    assert_eq!((retired.len(), retired[0].retired_at.as_str()), (1, "t2"));
    assert_eq!(store.status().unwrap().retired.len(), 1);
    assert!(
        store
            .status_lines()
            .unwrap()
            .iter()
            .any(|l| l.contains("1 booking(s) retired"))
    );
    store.restore(&kiosk).unwrap();
    assert_eq!(live(&store), 3);
    assert!(store.retired().unwrap().is_empty());
    assert!(store.restore(&kiosk).is_err());
}

#[test]
fn a_booking_a_balance_checked_statement_proves_cannot_be_retired() {
    let mut store = Store::open_in_memory().unwrap();
    let oct = statement(
        "2026-10-01",
        "2026-10-31",
        true,
        "booking_date",
        &[GYM, RENT],
    );
    store.write_statement(&draft(&oct), None, "t1").unwrap();
    let gym = id_of(&store, "2026-10-01", -4990);
    let e = store.retire(&gym, "falsch", "t2").unwrap_err().to_string();
    assert!(e.contains("auszug-2026-10-01.pdf"), "{e}");
    assert!(e.contains("cannot be retired"), "{e}");
    assert_eq!(live(&store), 2);
}

#[test]
fn a_reversal_pair_left_off_a_balanced_statement_is_held_then_accepted() {
    let mut store = Store::open_in_memory().unwrap();
    let oct = statement(
        "2026-10-01",
        "2026-10-31",
        true,
        "booking_date",
        &[GYM, RENT],
    );
    store.write_statement(&draft(&oct), None, "t1").unwrap();
    let p = profile(false, "Lastschrift");
    let mut lines = october_export();
    lines.truncate(2);
    lines.push(line(
        "10.10.2026",
        "10.10.2026",
        "-20,00",
        "Beispiel Versand",
        "Karte",
        None,
    ));
    lines.push(line(
        "10.10.2026",
        "10.10.2026",
        "20,00",
        "Beispiel Versand Storno",
        "Gutschrift",
        None,
    ));
    let r = store
        .import_with_profile(&export(&p, &refs(&lines)), "okt.csv", Some(&p), "t2")
        .unwrap();
    assert_eq!((r.imported, r.from_statements, r.held.len()), (0, 2, 2));
    assert_eq!(live(&store), 2);
    let held = store.held().unwrap();
    assert_eq!(held.len(), 2);
    assert!(
        store
            .status_lines()
            .unwrap()
            .iter()
            .any(|l| l.contains("2 export row(s) held"))
    );
    // The person accepts both: stored, and October is no longer proven.
    let a = store.accept_held(held[0].id, "t3").unwrap();
    assert_eq!(a.proof_broken.len(), 1);
    let b = store.accept_held(held[1].id, "t4").unwrap();
    assert!(b.proof_broken.is_empty());
    assert!(store.accept_held(held[1].id, "t5").is_err());
    assert_eq!(live(&store), 4);
    let st = &store.statements().unwrap()[0];
    assert!(!st.balance_checked);
    assert!(
        st.proof_broken
            .as_deref()
            .unwrap_or("")
            .contains("the proven sum no longer holds")
    );
    assert_eq!(store.unchecked_periods().unwrap().len(), 1);
    assert!(
        store
            .status_lines()
            .unwrap()
            .iter()
            .any(|l| l.contains("no longer holds"))
    );
    let account = &store.status().unwrap().accounts[0];
    assert!(
        account
            .coverage
            .iter()
            .all(|c| c.firmness != Firmness::BalanceChecked)
    );
    // The export again: everything is known, nothing held again.
    let r = store
        .import_with_profile(&export(&p, &refs(&lines)), "okt.csv", Some(&p), "t6")
        .unwrap();
    assert_eq!((r.imported, r.held.len()), (0, 0));
    assert!(store.held().unwrap().is_empty());
}

#[test]
fn two_overlapping_statements() {
    let mut store = Store::open_in_memory().unwrap();
    let oct = statement(
        "2026-10-01",
        "2026-10-31",
        true,
        "booking_date",
        &[GYM, SHOP],
    );
    store.write_statement(&draft(&oct), None, "t1").unwrap();
    let mid = statement(
        "2026-10-15",
        "2026-11-14",
        true,
        "booking_date",
        &[SHOP, ("2026-11-02", None, -112_000, "Vermietung Seeblick")],
    );
    let w = store.write_statement(&draft(&mid), None, "t2").unwrap();
    assert_eq!((w.imported, w.already_stored), (1, 1));
    assert_eq!(live(&store), 3);
    // An overlapping statement that does not show a booking both periods
    // hold is refused, not written.
    let short = statement(
        "2026-10-15",
        "2026-11-14",
        true,
        "booking_date",
        &[("2026-11-02", None, -112_000, "Vermietung Seeblick")],
    )
    .replace("2026-10-15.pdf", "2026-10-15-b.pdf");
    let c = store.check_statement(&draft(&short)).unwrap();
    assert_eq!(c.not_on_statement_count, 1);
    assert!(store.write_statement(&draft(&short), None, "t3").is_err());
    assert_eq!(live(&store), 3);
}

#[test]
fn the_same_statement_twice_stores_nothing_the_second_time() {
    let mut store = Store::open_in_memory().unwrap();
    let oct = statement(
        "2026-10-01",
        "2026-10-31",
        true,
        "booking_date",
        &[GYM, RENT, SHOP],
    );
    let first = store.write_statement(&draft(&oct), None, "t1").unwrap();
    let again = store.write_statement(&draft(&oct), None, "t2").unwrap();
    assert_eq!(
        (again.imported, again.statement_id),
        (0, first.statement_id)
    );
    assert_eq!(live(&store), 3);
    assert_eq!(store.statements().unwrap().len(), 1);
}

#[test]
fn a_statement_for_a_sub_period_of_an_earlier_one() {
    let mut store = Store::open_in_memory().unwrap();
    let oct = statement(
        "2026-10-01",
        "2026-10-31",
        true,
        "booking_date",
        &[GYM, RENT, SHOP],
    );
    store.write_statement(&draft(&oct), None, "t1").unwrap();
    let part = statement("2026-10-10", "2026-10-25", true, "booking_date", &[SHOP]);
    let w = store.write_statement(&draft(&part), None, "t2").unwrap();
    assert_eq!((w.imported, w.already_stored), (0, 1));
    assert_eq!(live(&store), 3);
    // A sub-period list that misses a booking the larger one holds is refused.
    let empty = statement("2026-10-10", "2026-10-25", true, "booking_date", &[])
        .replace("2026-10-10.pdf", "2026-10-10-b.pdf");
    assert!(store.write_statement(&draft(&empty), None, "t3").is_err());
}

#[test]
fn two_accounts_in_one_csv() {
    let p = profile(false, "Lastschrift");
    let other = "DE00100000009999999999";
    let lines = [
        line(
            "01.10.2026",
            "01.10.2026",
            "-49,90",
            "Beispiel Fitness GmbH",
            "Lastschrift",
            None,
        ),
        line(
            "01.10.2026",
            "01.10.2026",
            "-49,90",
            "Beispiel Fitness GmbH",
            "Lastschrift",
            None,
        )
        .replace(ACCOUNT, other),
    ];
    let mut store = Store::open_in_memory().unwrap();
    let r = store
        .import_with_profile(&export(&p, &refs(&lines)), "a.csv", Some(&p), "t1")
        .unwrap();
    assert_eq!(r.imported, 2);
    // The statement of one account neither pairs with nor misses the other's.
    let oct = statement("2026-10-01", "2026-10-31", true, "booking_date", &[GYM]);
    let c = store.check_statement(&draft(&oct)).unwrap();
    assert!(c.can_write(), "{:?}", c.errors);
    assert_eq!((c.already_stored_count, c.not_on_statement_count), (1, 0));
    store.write_statement(&draft(&oct), None, "t2").unwrap();
    let r = store
        .import_with_profile(&export(&p, &refs(&lines)), "a.csv", Some(&p), "t3")
        .unwrap();
    assert_eq!((r.imported, r.another_form, r.held.len()), (0, 0, 0));
    assert_eq!(live(&store), 2);
    assert_eq!(store.status().unwrap().accounts.len(), 2);
}

#[test]
fn a_hard_linked_store_is_not_opened_for_writing() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("europenny.db");
    drop(Store::open(&db).unwrap());
    std::fs::hard_link(&db, tmp.path().join("second-name.db")).unwrap();
    let e = Store::open(&db)
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    assert!(e.contains("2 names"), "{e}");
    // Reading is still possible.
    assert!(Store::open_read_only(&db).unwrap().is_some());
}

#[test]
fn an_earlier_form_of_schema_three_is_named() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL);",
    )
    .unwrap();
    for (v, name, sql) in MIGRATIONS.iter().filter(|m| m.0 <= 2) {
        conn.execute_batch(sql).unwrap();
        conn.execute(
            "INSERT INTO schema_migrations (version, name) VALUES (?1, ?2)",
            params![v, name],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO schema_migrations (version, name) VALUES (3, 'statements')",
        [],
    )
    .unwrap();
    let e = Store::init(conn)
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    assert!(e.contains("lacks the table booking_sources"), "{e}");
    assert!(e.contains("earlier development build"), "{e}");
}

#[test]
fn status_shows_coverage_held_retired_and_sources() {
    let p = profile(false, "Lastschrift");
    let mut store = Store::open_in_memory().unwrap();
    store
        .import_with_profile(
            &export(&p, &refs(&october_export())),
            "okt.csv",
            Some(&p),
            "t1",
        )
        .unwrap();
    let s = store.status().unwrap();
    assert_eq!(s.accounts.len(), 1);
    let a = &s.accounts[0];
    assert_eq!((a.bookings, a.legacy), (3, false));
    assert_eq!(
        a.data_ends.map(|d| d.to_string()).as_deref(),
        Some("2026-10-20")
    );
    assert_eq!(a.coverage[0].firmness, Firmness::Export);
    let json = serde_json::to_string(&s).unwrap();
    assert!(!json.contains("1234567890"), "{json}");
    let gym = id_of(&store, "2026-10-01", -4990);
    let d = store.booking(&gym).unwrap().unwrap();
    assert_eq!(d.sources.len(), 1);
    assert_eq!(
        d.value_date.map(|v| v.to_string()).as_deref(),
        Some("2026-10-01")
    );
    let json = serde_json::to_string(&d).unwrap();
    assert!(!json.contains("1234567890"), "{json}");
    assert!(store.booking("nope").unwrap().is_none());
}

/// The assertions of the former `links.rs` test, on the one link check
/// left (`check_writable`): a missing file and a file with one name pass, a
/// second name is refused, also on a journal beside an existing store.
#[test]
fn a_store_file_or_journal_with_a_second_name_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("europenny.db");
    assert!(check_writable(&db).is_ok(), "a missing file is fine");
    std::fs::write(&db, b"x").unwrap();
    assert!(check_writable(&db).is_ok());
    let other = tmp.path().join("other-name.db");
    std::fs::hard_link(&db, &other).unwrap();
    let e = check_writable(&db).unwrap_err().to_string();
    assert!(e.contains("2 names"), "{e}");
    // A journal with a second name beside an existing store.
    let tmp2 = tempfile::tempdir().unwrap();
    let db2 = tmp2.path().join("europenny.db");
    drop(Store::open(&db2).unwrap());
    let journal = sibling(&db2, "-journal");
    std::fs::write(&journal, b"j").unwrap();
    assert!(check_writable(&journal).is_ok());
    std::fs::hard_link(&journal, tmp2.path().join("elsewhere")).unwrap();
    let e = Store::open(&db2)
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    assert!(e.contains("-journal") && e.contains("2 names"), "{e}");
    assert_eq!(
        [
            sibling(Path::new("a/b.db"), "-journal"),
            sibling(Path::new("a/b.db"), "-wal")
        ],
        [
            std::path::PathBuf::from("a/b.db-journal"),
            std::path::PathBuf::from("a/b.db-wal")
        ]
    );
}

#[test]
fn an_older_store_is_created_as_an_older_build_wrote_it() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("old.db");
    Store::create_at_version(&db, 1).unwrap();
    assert!(
        Store::create_at_version(&db, 1).is_err(),
        "never over a file"
    );
    let ro = Store::open_read_only(&db).unwrap().unwrap();
    assert_eq!(ro.schema_version().unwrap(), 1);
    assert!(ro.acknowledgements().is_err(), "version 1 has none");
    drop(ro);
    let up = Store::open(&db).unwrap();
    assert_eq!(up.migrated_from(), Some(1));
    assert_eq!(up.schema_version().unwrap(), SCHEMA_VERSION);
}

/// An export file of the Testbank with its id column.
fn id_file(lines: &[String]) -> String {
    let mut s = format!("{HEADER_ID}\n");
    for l in lines {
        s.push_str(l);
        s.push('\n');
    }
    s
}

/// Third review, item 1: a mandate reference mapped as `bank_id` repeats
/// across real payments; the later ones were reported "already there" and
/// lost. Now a repeating id, a placeholder and an empty id are refused,
/// and what the dry run calls new is what the import stores.
#[test]
fn a_repeating_or_placeholder_bank_id_is_refused_and_the_dry_run_equals_the_import() {
    let p = profile(true, "Lastschrift");
    let gym =
        |date: &str, id: &str| line(date, date, "-49,90", "Fitnessclub", "Lastschrift", Some(id));
    let repeat = id_file(&[
        gym("01.10.2026", "MANDATE-77"),
        gym("01.11.2026", "MANDATE-77"),
    ]);
    let e = parse_csv(repeat.as_bytes(), &p).unwrap_err().to_string();
    assert!(e.contains("\"MANDATE-77\" appears 2 times"), "{e}");
    assert!(e.contains("ending 7890") && !e.contains(ACCOUNT), "{e}");
    let empty = Store::open_in_memory().unwrap();
    let d = dry_csv(&repeat, &p, &empty);
    assert_eq!((d.check.refused_count, d.check.rows_parsed), (2, 0));
    assert!(!d.imports_cleanly());
    for bad in ["NOTPROVIDED", "not provided", "NONREF", "0000", ""] {
        let t = id_file(&[gym("01.10.2026", bad)]);
        let e = parse_csv(t.as_bytes(), &p).unwrap_err().to_string();
        assert!(
            e.contains("placeholder") || e.contains("empty"),
            "{bad}: {e}"
        );
    }
    // Real ids: the dry run's count of new rows is what the import stores.
    let mut store = Store::open_in_memory().unwrap();
    store
        .import(&export(&p, &[&gym("01.09.2026", "TX-1")]), "a.csv", "t")
        .unwrap();
    let file = id_file(&[
        gym("01.09.2026", "TX-1"),
        gym("01.10.2026", "TX-2"),
        gym("01.11.2026", "TX-3"),
    ]);
    let d = dry_csv(&file, &p, &store);
    let plan = &d.report.as_ref().unwrap().accounts[0];
    assert_eq!((plan.already_stored, plan.new), (1, 2));
    let report = store
        .import(&parse_csv(file.as_bytes(), &p).unwrap(), "b.csv", "t")
        .unwrap();
    assert_eq!(report.imported, plan.new);
    let mut dates: Vec<String> = store
        .transactions(None, None)
        .unwrap()
        .iter()
        .map(|t| t.booking_date.to_string())
        .collect();
    dates.sort();
    assert_eq!(dates, ["2026-09-01", "2026-10-01", "2026-11-01"]);
}

/// Third review, item 1: a stored booking and a row with the same bank id
/// but another amount are not one booking; the import is refused with both
/// amounts and the store is as before.
#[test]
fn a_bank_id_with_another_amount_is_not_the_same_booking() {
    let p = profile(true, "Lastschrift");
    let mut store = Store::open_in_memory().unwrap();
    let first = line(
        "01.10.2026",
        "01.10.2026",
        "-49,90",
        "Fitnessclub",
        "Lastschrift",
        Some("TX-1"),
    );
    store.import(&export(&p, &[&first]), "a.csv", "t").unwrap();
    let before: Vec<String> = store
        .transactions(None, None)
        .unwrap()
        .into_iter()
        .map(|t| t.id)
        .collect();
    let other = line(
        "01.11.2026",
        "01.11.2026",
        "-12,00",
        "Kiosk",
        "Karte",
        Some("TX-1"),
    );
    let e = store
        .import(&export(&p, &[&other]), "b.csv", "t")
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("TX-1") && e.contains("a stored booking of -49.90 EUR, but -12.00 EUR;"),
        "{e}"
    );
    let after: Vec<String> = store
        .transactions(None, None)
        .unwrap()
        .into_iter()
        .map(|t| t.id)
        .collect();
    assert_eq!(after, before);
    assert_eq!(store.imports().unwrap().len(), 1);
    // A row planned as new whose id is stored is an error, never a skip.
    let row = &export(&p, &[&first])[0];
    let e = insert_row(&store.conn, row, &row.content_hash(), 0, "c.csv", "t", None)
        .unwrap_err()
        .to_string();
    assert!(e.contains("planned as a new booking"), "{e}");
}

/// Third review, item 5: an export that names the stored account in
/// another form (a masked number, the last digits) would make a second
/// account. The check says so, the import refuses it; an account of its
/// own is imported.
#[test]
fn an_account_in_another_form_is_named_not_split() {
    let p = profile(false, "Lastschrift");
    let mut store = Store::open_in_memory().unwrap();
    let gym = line(
        "01.10.2026",
        "01.10.2026",
        "-49,90",
        "Fitnessclub",
        "Lastschrift",
        None,
    );
    store.import(&export(&p, &[&gym]), "a.csv", "t").unwrap();
    let before: Vec<String> = store
        .transactions(None, None)
        .unwrap()
        .into_iter()
        .map(|t| t.id)
        .collect();
    for other in ["****4567890", "567890", "DE00 **** **** 1234 5678 90"] {
        let file = format!("{HEADER}\n01.11.2026;01.11.2026;-12,00;Kiosk;;Karte;{other}\n");
        let d = dry_csv(&file, &p, &store);
        let refusals = &d.report.as_ref().unwrap().outcome.refusals;
        assert_eq!(refusals.len(), 1, "{other}");
        assert!(refusals[0].contains("ending 7890"), "{refusals:?}");
        assert!(!d.imports_cleanly(), "{other}");
        let e = store
            .import(&parse_csv(file.as_bytes(), &p).unwrap(), "b.csv", "t")
            .unwrap_err()
            .to_string();
        assert!(e.contains("name the account in the profile"), "{e}");
        // The dry run's refusal is the import's, word for word.
        assert_eq!(e, format!("nothing was imported: {}", refusals[0]));
        let after: Vec<String> = store
            .transactions(None, None)
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(after, before, "{other}");
    }
    // The stored account in its own form, and another bank's account.
    for (acct, n) in [(ACCOUNT, 2), ("DE00999900000000000001", 3)] {
        let file = format!("{HEADER}\n0{n}.11.2026;0{n}.11.2026;-12,00;Kiosk;;Karte;{acct}\n");
        let d = dry_csv(&file, &p, &store);
        assert!(d.imports_cleanly(), "{acct}");
        store
            .import(&parse_csv(file.as_bytes(), &p).unwrap(), "c.csv", "t")
            .unwrap();
        assert_eq!(live(&store), n);
    }
    assert!(crate::matching::account_resembles("****7890", ACCOUNT));
    assert!(!crate::matching::account_resembles("1234567890", ACCOUNT));
    assert!(!crate::matching::account_resembles(
        "DE00999900000000000001",
        ACCOUNT
    ));
}

/// Third review, item 3: the same held row came from two exports (two
/// names, or one name with other content) and could be accepted twice.
/// Now it is held once; a row that is an equal live booking in another
/// form is refused on accept; each import records its file's hash.
#[test]
fn the_same_held_row_from_two_exports_is_held_and_accepted_once() {
    let mut store = Store::open_in_memory().unwrap();
    let oct = statement(
        "2026-10-01",
        "2026-10-31",
        true,
        "booking_date",
        &[GYM, RENT],
    );
    store.write_statement(&draft(&oct), None, "t1").unwrap();
    let p = profile(false, "Lastschrift");
    let mut lines = october_export();
    lines.truncate(2);
    let parcel = |purpose: &str| {
        format!("10.10.2026;10.10.2026;-20,00;Beispiel Versand;{purpose};Karte;{ACCOUNT}")
    };
    lines.push(parcel(""));
    let rows = export(&p, &refs(&lines));
    for (name, sha) in [("okt.csv", "aa"), ("okt-2.csv", "bb"), ("okt.csv", "cc")] {
        let r = store
            .import_file(&rows, name, sha, Some(&p), "t2", None)
            .unwrap();
        assert_eq!((r.imported, r.held.len()), (0, 1), "{name}");
    }
    assert_eq!(store.held().unwrap().len(), 1);
    let shas: Vec<Option<String>> = store
        .imports()
        .unwrap()
        .into_iter()
        .filter(|i| i.source_file.ends_with(".csv"))
        .map(|i| i.source_sha256)
        .collect();
    assert_eq!(
        shas,
        [Some("aa".into()), Some("bb".into()), Some("cc".into())]
    );
    // The bank rewords the purpose in a later export: a second held row of
    // the same booking.
    let mut reworded = lines.clone();
    reworded[2] = parcel("Paket 4711");
    store
        .import_file(
            &export(&p, &refs(&reworded)),
            "okt-3.csv",
            "dd",
            Some(&p),
            "t3",
            None,
        )
        .unwrap();
    let held = store.held().unwrap();
    assert_eq!(held.len(), 2);
    let stored = store.accept_held(held[0].id, "t4").unwrap();
    assert_eq!(live(&store), 3);
    let e = store.accept_held(held[1].id, "t5").unwrap_err().to_string();
    assert!(
        e.contains("equal booking") && e.contains(&stored.transaction_id),
        "{e}"
    );
    let parcels: Vec<String> = store
        .transactions(None, None)
        .unwrap()
        .into_iter()
        .filter(|t| t.payee == "Beispiel Versand")
        .map(|t| t.id)
        .collect();
    assert_eq!(parcels, [stored.transaction_id]);
    assert_eq!(store.held().unwrap().len(), 1, "the refused one stays held");
}

/// The sum of the live bookings each statement has as a line, by statement.
fn linked_sums(store: &Store) -> Vec<(i64, i64)> {
    let mut sums: Vec<(i64, i64)> = store
        .statements()
        .unwrap()
        .iter()
        .map(|s| (s.id, 0))
        .collect();
    for t in store.transactions(None, None).unwrap() {
        let mut seen = Vec::new();
        for src in store.sources_of(&t.id).unwrap() {
            if let Some(st) = src.statement_id
                && !seen.contains(&st)
            {
                seen.push(st);
                if let Some(s) = sums.iter_mut().find(|s| s.0 == st) {
                    s.1 += t.amount_minor;
                }
            }
        }
    }
    sums
}

/// Third review, item 2: a booking that October's statement has as a line
/// through `same_as` across the edge (dated 1 November) was paired again
/// by date and amount with a second real payment on November's statement,
/// which was then never stored while both read "balance-checked". Now a
/// booking proven by another statement never pairs, and the second
/// payment is stored; each proven period adds up.
#[test]
fn a_booking_proven_by_one_statement_is_never_the_line_of_the_next() {
    let p = profile(false, "Lastschrift");
    let kiosk_nov = line(
        "01.11.2026",
        "01.11.2026",
        "-12,00",
        "Kiosk Beispiel",
        "Karte",
        None,
    );
    let mut store = Store::open_in_memory().unwrap();
    store
        .import_with_profile(&export(&p, &[&kiosk_nov]), "nov.csv", Some(&p), "t1")
        .unwrap();
    let edge = id_of(&store, "2026-11-01", -1200);
    let oct = statement(
        "2026-10-01",
        "2026-10-31",
        true,
        "booking_date",
        &[GYM, ("2026-10-31", None, -1200, "Kiosk Beispiel")],
    )
    .replace(
        "counterparty = \"Kiosk Beispiel\", kind = \"other\" }",
        &format!("counterparty = \"Kiosk Beispiel\", kind = \"other\", same_as = \"{edge}\" }}"),
    );
    store.write_statement(&draft(&oct), None, "t2").unwrap();
    // November has its own payment at the kiosk on 1 November.
    let nov = reopened(
        &statement(
            "2026-11-01",
            "2026-11-30",
            true,
            "booking_date",
            &[
                ("2026-11-01", None, -1200, "Kiosk Beispiel"),
                ("2026-11-03", None, -3000, "Apotheke"),
            ],
        ),
        93810,
    );
    let c = store.check_statement(&draft(&nov)).unwrap();
    assert!(c.can_write(), "{:?}", c.errors);
    let w = store.write_statement(&draft(&nov), None, "t3").unwrap();
    assert_eq!((w.imported, w.already_stored), (2, 0));
    // Live: the gym, the edge booking, November's own kiosk payment, the
    // pharmacy.
    let mut live_now: Vec<(String, i64)> = store
        .transactions(None, None)
        .unwrap()
        .into_iter()
        .map(|t| (t.booking_date.to_string(), t.amount_minor))
        .collect();
    live_now.sort();
    assert_eq!(
        live_now,
        [
            ("2026-10-01".to_string(), -4990),
            ("2026-11-01".to_string(), -1200),
            ("2026-11-01".to_string(), -1200),
            ("2026-11-03".to_string(), -3000),
        ]
    );
    let statements = store.statements().unwrap();
    assert!(statements.iter().all(|s| s.balance_checked));
    for (id, sum) in linked_sums(&store) {
        let s = statements.iter().find(|s| s.id == id).unwrap();
        assert_eq!(
            sum,
            s.closing_minor.unwrap() - s.opening_minor.unwrap(),
            "{}",
            s.source_file
        );
    }
    // The other order: November proves the booking of 1 November, and
    // October may not take it across the edge.
    let mut store = Store::open_in_memory().unwrap();
    store
        .import_with_profile(&export(&p, &[&kiosk_nov]), "nov.csv", Some(&p), "t1")
        .unwrap();
    let edge = id_of(&store, "2026-11-01", -1200);
    let nov_alone = statement(
        "2026-11-01",
        "2026-11-30",
        true,
        "booking_date",
        &[("2026-11-01", None, -1200, "Kiosk Beispiel")],
    );
    store
        .write_statement(&draft(&nov_alone), None, "t2")
        .unwrap();
    let oct_edge = statement(
        "2026-10-01",
        "2026-10-31",
        true,
        "booking_date",
        &[GYM, ("2026-10-31", None, -1200, "Kiosk Beispiel")],
    )
    .replace(
        "counterparty = \"Kiosk Beispiel\", kind = \"other\" }",
        &format!("counterparty = \"Kiosk Beispiel\", kind = \"other\", same_as = \"{edge}\" }}"),
    );
    assert!(
        store
            .write_statement(&draft(&oct_edge), None, "t3")
            .is_err()
    );
    assert_eq!(live(&store), 1);
    assert_eq!(store.statements().unwrap().len(), 1);
}

/// Third review, item 6: a row of a retired booking is counted as
/// "retired, not stored", not as already there; it stays retired.
#[test]
fn a_reimported_row_of_a_retired_booking_stays_retired() {
    let p = profile(false, "Lastschrift");
    let rows = export(&p, &refs(&october_export()));
    let mut store = Store::open_in_memory().unwrap();
    store.import(&rows, "okt.csv", "t1").unwrap();
    let kiosk = id_of(&store, "2026-10-20", -1200);
    store.retire(&kiosk, "doppelt", "t2").unwrap();
    let r = store.import(&rows, "okt.csv", "t3").unwrap();
    assert_eq!(
        (r.imported, r.skipped_duplicates, r.retired_not_stored),
        (0, 2, 1)
    );
    assert_eq!(live(&store), 2);
    assert_eq!(store.retired().unwrap().len(), 1);
    // The overview names no retired booking; status and findings do.
    assert!(store.overview_lines().unwrap().is_empty());
    assert_eq!(store.status_lines().unwrap().len(), 1);
}

/// Third review, item 6: before an older store is upgraded its file is
/// copied beside it by exclusive create; an existing copy is never
/// written, the next name is taken; with no free name the upgrade stops.
#[test]
fn an_upgrade_keeps_a_copy_of_the_older_store() {
    assert_eq!(backup_name("europenny.db", 2, 1), "europenny.db.v2.bak");
    assert_eq!(backup_name("europenny.db", 2, 3), "europenny.db.v2-3.bak");
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("bank.db");
    Store::create_at_version(&db, 2).unwrap();
    let before = std::fs::read(&db).unwrap();
    std::fs::write(tmp.path().join("bank.db.v2.bak"), b"an earlier copy").unwrap();
    let store = Store::open(&db).unwrap();
    assert_eq!(store.migrated_from(), Some(2));
    let copy = store.backup_path().unwrap().to_path_buf();
    assert_eq!(copy, tmp.path().join("bank.db.v2-2.bak"));
    assert_eq!(std::fs::read(&copy).unwrap(), before);
    assert_eq!(
        std::fs::read(tmp.path().join("bank.db.v2.bak")).unwrap(),
        b"an earlier copy"
    );
    drop(store);
    // A current store is not copied again.
    assert!(Store::open(&db).unwrap().backup_path().is_none());
    // No free name: the upgrade does not happen.
    let full = tmp.path().join("full");
    std::fs::create_dir(&full).unwrap();
    let old = full.join("bank.db");
    Store::create_at_version(&old, 2).unwrap();
    for n in 1..=99 {
        std::fs::write(full.join(backup_name("bank.db", 2, n)), b"x").unwrap();
    }
    let e = Store::open(&old).err().unwrap().to_string();
    assert!(e.contains("was not upgraded"), "{e}");
    let ro = Store::open_read_only(&old).unwrap().unwrap();
    assert_eq!(ro.schema_version().unwrap(), 2);
}

/// An October export of five bookings, 01.10 to 31.10.
fn five_october() -> Vec<String> {
    [
        (
            "01.10.2026",
            "-49,90",
            "Beispiel Fitness GmbH",
            "Lastschrift",
        ),
        ("05.10.2026", "-10,00", "Laden Alpha", "Karte"),
        ("10.10.2026", "-20,00", "Laden Beta", "Karte"),
        ("15.10.2026", "-30,00", "Laden Gamma", "Karte"),
        ("31.10.2026", "-40,00", "Laden Delta", "Karte"),
    ]
    .iter()
    .map(|(d, a, n, k)| line(d, d, a, n, k, None))
    .collect()
}

/// Verification round, item 1: a profile replaced to fix the sign reads
/// the same bank differently. Inside the range both cover, the file has
/// rows the store lacks and lacks bookings the store has: refused before
/// anything is stored, with the closest pairs side by side; the dry run
/// says the same; only the person's acceptance stores them.
#[test]
fn readings_that_disagree_in_a_stored_range_are_refused() {
    let p = profile(false, "Lastschrift");
    let mut store = Store::open_in_memory().unwrap();
    let rows = export(&p, &refs(&five_october()));
    store.import(&rows, "okt.csv", "t1").unwrap();
    let mut flipped = profile(false, "Lastschrift");
    flipped.amount.sign = SignConvention::PositiveIsDebit;
    let again = export(&flipped, &refs(&five_october()));
    let e = store
        .import(&again, "okt-neu.csv", "t2")
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("of 3 stored bookings in the file's range, 0 are matched")
            && e.contains("3 rows of the file match nothing")
            && e.contains("read this range differently")
            && e.contains("stored against file: 2026-10-05 -10.00 Laden Alpha | line 3 2026-10-05 10.00 Laden Alpha"),
        "{e}"
    );
    assert_eq!(live(&store), 5);
    assert_eq!(store.imports().unwrap().len(), 1);
    let d = dry(&store, &again);
    assert!(
        d.refusals[0].contains("read this range differently"),
        "{:?}",
        d.refusals
    );
    let o = d.overlaps;
    assert_eq!(
        (o.len(), o[0].stored, o[0].matched, o[0].unmatched_rows),
        (1, 3, 0, 3)
    );
    assert!(o[0].disagrees());
    let text = format!(
        "Buchung;Valuta;Betrag;Name;Zweck;Art;Konto\n{}\n",
        five_october().join("\n")
    );
    let check = dry_csv(&text, &flipped, &store);
    assert!(!check.imports_cleanly());
    // A refused overlap shows under the outcome and under file lacks.
    let report = check.report.as_ref().unwrap();
    assert_eq!(report.outcome.result, "would be refused");
    assert_eq!(report.outcome.refusals, vec![o[0].sentence()]);
    match &report.file_lacks {
        crate::report::Field::Value(l) => {
            assert!(l[0].contains("3 stored bookings"), "{l:?}")
        }
        f => panic!("{f:?}"),
    }
    let text_report = crate::report::render_report(report);
    assert!(
        text_report.contains("\nfile lacks:\n  account ending 7890: 3 stored bookings")
            && text_report.contains("\noutcome: would be refused:\n  account ending 7890, 2026-10-02 to 2026-10-28: of 3 stored bookings"),
        "{text_report}"
    );
    // The person's acceptance (command line only) stores the file.
    let r = store
        .import_file_accepting_mismatch(&again, "okt-neu.csv", "abc", Some(&flipped), "t3", None)
        .unwrap();
    assert!(r.mismatch_accepted);
    assert_eq!(r.imported, 5);
    assert!(
        r.notes()
            .iter()
            .any(|n| n.starts_with("accepted by the person"))
    );
    assert_eq!(live(&store), 10);
}

/// Verification round, item 1: rows dated inside a range already
/// imported, while every stored booking of that range is in the file, are
/// late bookings: stored and counted.
#[test]
fn late_bookings_inside_an_imported_range_are_stored_and_counted() {
    let p = profile(false, "Lastschrift");
    let mut store = Store::open_in_memory().unwrap();
    store
        .import(&export(&p, &refs(&october_export())), "okt.csv", "t1")
        .unwrap();
    let mut later = october_export();
    later.push(line(
        "10.10.2026",
        "10.10.2026",
        "-7,50",
        "Bäckerei Beispiel",
        "Karte",
        None,
    ));
    later.push(line(
        "25.10.2026",
        "25.10.2026",
        "-3,00",
        "Kiosk Zwei",
        "Karte",
        None,
    ));
    let r = store
        .import(&export(&p, &refs(&later)), "okt-spaet.csv", "t2")
        .unwrap();
    assert_eq!(
        (
            r.imported,
            r.skipped_duplicates,
            r.late_rows,
            r.missing_in_file
        ),
        (2, 3, 1, 0)
    );
    assert!(r.notes()[0].starts_with("1 rows dated inside a range that was already imported"));
    assert_eq!(live(&store), 5);
    assert!(!id_of(&store, "2026-10-10", -750).is_empty());
}

/// Verification round, item 1: a filtered export lacks stored bookings
/// of its own range. Nothing in that range changes; its rows outside the
/// range are stored, and the report names what the file lacks.
#[test]
fn a_filtered_export_changes_nothing_in_its_range() {
    let p = profile(false, "Lastschrift");
    let mut store = Store::open_in_memory().unwrap();
    let all = five_october();
    store
        .import(&export(&p, &refs(&all)), "okt.csv", "t1")
        .unwrap();
    let filtered = vec![
        all[0].clone(),
        all[2].clone(),
        all[4].clone(),
        line(
            "03.11.2026",
            "03.11.2026",
            "-8,00",
            "Laden Epsilon",
            "Karte",
            None,
        ),
    ];
    let rows = export(&p, &refs(&filtered));
    let o = dry(&store, &rows).overlaps;
    assert_eq!(
        (o[0].stored, o[0].matched, o[0].missing, o[0].unmatched_rows),
        (3, 1, 2, 0)
    );
    assert!(!o[0].disagrees());
    let r = store.import(&rows, "gefiltert.csv", "t2").unwrap();
    assert_eq!(
        (r.imported, r.skipped_duplicates, r.missing_in_file),
        (1, 3, 2)
    );
    assert!(r.notes()[0].contains("the file lacks 2 stored bookings of its own date range"));
    assert_eq!(live(&store), 6);
    assert!(store.retired().unwrap().is_empty());
}

/// Verification round, item 2: a column that repeats across monthly files
/// (a mandate reference) is no bank id. November's row meets October's
/// booking with the same amount a month away: the import is refused with
/// the hint to remove bank_id; nothing is lost or stored.
#[test]
fn a_bank_id_that_repeats_across_files_is_refused() {
    let p = profile(true, "Lastschrift");
    let mut store = Store::open_in_memory().unwrap();
    let oct = line(
        "01.10.2026",
        "01.10.2026",
        "-49,90",
        "Beispiel Fitness",
        "Lastschrift",
        Some("M-2026-77"),
    );
    store.import(&export(&p, &[&oct]), "okt.csv", "t1").unwrap();
    let nov = line(
        "01.11.2026",
        "01.11.2026",
        "-49,90",
        "Beispiel Fitness",
        "Lastschrift",
        Some("M-2026-77"),
    );
    let e = store
        .import(&export(&p, &[&nov]), "nov.csv", "t2")
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("it is no booking id") && e.contains("remove bank_id from the profile"),
        "{e}"
    );
    assert_eq!(live(&store), 1);
    assert_eq!(store.imports().unwrap().len(), 1);
    // The same booking a day later in the next export is the same booking.
    let shifted = line(
        "02.10.2026",
        "02.10.2026",
        "-49,90",
        "Beispiel Fitness",
        "Lastschrift",
        Some("M-2026-77"),
    );
    let r = store
        .import(&export(&p, &[&shifted]), "okt2.csv", "t3")
        .unwrap();
    assert_eq!((r.imported, r.skipped_duplicates), (0, 1));
    assert_eq!(live(&store), 1);
}

/// Verification round, item 3: the digits of a unit follow the currency;
/// a yen export is stored in whole yen.
#[test]
fn a_yen_export_is_stored_in_whole_units() {
    let text = "name = \"yenbank\"\ndelimiter = \";\"\ndate_format = \"dd.mm.yyyy\"\ncurrency = \"JPY\"\ndefault_account = \"1234567890\"\n[amount]\ndecimal_separator = \",\"\nthousands_separator = \".\"\n[columns]\nbooking_date = \"Datum\"\namount = \"Betrag\"\npayee = \"Name\"\n";
    let p = Profile::from_toml_str(text).unwrap();
    assert_eq!(p.amount.minor_digits, 0);
    let rows = parse_csv(
        "Datum;Betrag;Name\n01.10.2026;-1.234;Laden\n".as_bytes(),
        &p,
    )
    .unwrap();
    let mut store = Store::open_in_memory().unwrap();
    store.import(&rows, "yen.csv", "t").unwrap();
    let t = store.transactions(None, None).unwrap();
    assert_eq!((t[0].amount_minor, t[0].currency.as_str()), (-1234, "JPY"));
    let four = text.replace(
        "thousands_separator = \".\"\n",
        "thousands_separator = \".\"\nminor_digits = 4\n",
    );
    assert!(Profile::from_toml_str(&four).is_err());
}

/// Verification rounds 5 and 6, item 4: a date more than a day after the
/// person's local today (day and month read the wrong way round) refuses
/// the import; nothing is stored. The local date decides, not the UTC
/// date of the import time, and one day is slack.
#[test]
fn a_future_date_refuses_the_import() {
    let p = profile(false, "Lastschrift");
    let mut store = Store::open_in_memory().unwrap();
    let on = |d: &str| export(&p, &[&line(d, d, "-1,00", "Kiosk", "Karte", None)]);
    let e = store
        .import(&on("06.12.2026"), "dez.csv", "2026-12-04T08:00:00Z")
        .unwrap_err()
        .to_string();
    assert!(e.contains("dated after 2026-12-05, first line 2"), "{e}");
    assert_eq!(live(&store), 0);
    assert!(store.imports().unwrap().is_empty());
    // 00:30 local on 2026-12-05 is still 2026-12-04 in UTC: a booking of
    // the local today is stored, and so is one of the day after.
    let today = Date::parse_iso("2026-12-05").ok();
    let r = store
        .import_file(
            &on("05.12.2026"),
            "a.csv",
            "aa",
            None,
            "2026-12-04T23:30:00Z",
            today,
        )
        .unwrap();
    assert_eq!(r.imported, 1);
    let r = store
        .import_file(
            &on("06.12.2026"),
            "b.csv",
            "bb",
            None,
            "2026-12-04T23:30:00Z",
            today,
        )
        .unwrap();
    assert_eq!(r.imported, 1);
    assert!(
        store
            .import_file(
                &on("07.12.2026"),
                "c.csv",
                "cc",
                None,
                "2026-12-04T23:30:00Z",
                today
            )
            .is_err()
    );
    assert_eq!(live(&store), 2);
}

/// Verification round, item 5: an empty account cell takes the one
/// account the other rows name; both rows are stored on it.
#[test]
fn an_empty_account_cell_takes_the_files_one_account() {
    let p = profile(false, "Lastschrift");
    let text = format!(
        "{HEADER}\n{}\n03.10.2026;03.10.2026;-5,00;Kiosk;;Karte;\n",
        line(
            "01.10.2026",
            "01.10.2026",
            "-49,90",
            "Beispiel Fitness",
            "Lastschrift",
            None
        )
    );
    let read = crate::csv_import::parse_csv_full(text.as_bytes(), &p).unwrap();
    assert_eq!(read.accounts_filled, 1);
    let mut store = Store::open_in_memory().unwrap();
    store.import(&read.rows, "okt.csv", "t").unwrap();
    let t = store.transactions(None, None).unwrap();
    assert_eq!(t.len(), 2);
    assert!(t.iter().all(|t| t.account == ACCOUNT));
}

/// Verification round, item 6: a retired booking whose row comes back in
/// another form (a reworded label) stays retired and is counted as
/// "retired, not stored", never stored anew.
#[test]
fn a_retired_booking_in_another_form_stays_retired() {
    let p = profile(false, "Lastschrift");
    let mut store = Store::open_in_memory().unwrap();
    store
        .import(&export(&p, &refs(&october_export())), "okt.csv", "t1")
        .unwrap();
    let kiosk = id_of(&store, "2026-10-20", -1200);
    store.retire(&kiosk, "doppelt", "t2").unwrap();
    let mut reworded = october_export();
    reworded[2] = reworded[2].replace(";Karte;", ";Kartenzahlung;");
    let r = store
        .import(&export(&p, &refs(&reworded)), "okt-neu.csv", "t3")
        .unwrap();
    assert_eq!(
        (r.imported, r.skipped_duplicates, r.retired_not_stored),
        (0, 2, 1)
    );
    assert_eq!(live(&store), 2);
    assert_eq!(store.retired().unwrap().len(), 1);
}

/// Verification round 6, item 1a: rows the status column marks as
/// pending are never stored, and counted; a column that looks like a
/// status is named when the profile maps none.
#[test]
fn pending_rows_are_never_stored() {
    let mut p = profile(false, "Lastschrift");
    p.status_column = Some("Status".to_string());
    p.pending_values = vec!["Vorgemerkt".to_string()];
    let mut text = format!("{HEADER};Status\n");
    for (d, a, n, s) in [
        ("01.10.2026", "-49,90", "Beispiel Fitness", "gebucht"),
        ("02.10.2026", "-1.120,00", "Vermietung Seeblick", "gebucht"),
        ("03.10.2026", "-5,00", "Kiosk", "gebucht"),
        ("04.10.2026", "-6,00", "Kiosk", "gebucht"),
        ("05.10.2026", "-7,00", "Kiosk", "gebucht"),
        ("06.10.2026", "-12,34", "KARTE*SHOP", " vorgemerkt "),
    ] {
        text.push_str(&line(d, d, a, n, "Karte", None));
        text.push(';');
        text.push_str(s);
        text.push('\n');
    }
    let read = crate::csv_import::parse_csv_full(text.as_bytes(), &p).unwrap();
    assert_eq!((read.rows.len(), read.pending), (5, 1));
    let mut store = Store::open_in_memory().unwrap();
    let mut r = store.import(&read.rows, "okt.csv", "t").unwrap();
    r.pending_skipped = read.pending;
    assert!(
        r.notes()
            .iter()
            .any(|n| n == "1 pending rows not stored; they arrive when booked")
    );
    assert_eq!(live(&store), 5);
    let d = dry_csv(&text, &p, &Store::open_in_memory().unwrap());
    assert_eq!(
        d.report.as_ref().unwrap().accounts[0].pending_not_stored,
        crate::report::Field::Value(1)
    );
    // Without the mapping the column is named in a note, nothing more.
    let plain = profile(false, "Lastschrift");
    let c = crate::profile_check::check_profile(text.as_bytes(), &plain);
    assert_eq!(c.rows_parsed, 6);
    assert!(
        c.notes.iter().any(|n| n.contains("the column \"Status\"")),
        "{:?}",
        c.notes
    );
}

/// A store with the October export of five bookings.
fn october_store(p: &Profile) -> Store {
    let mut store = Store::open_in_memory().unwrap();
    store
        .import(&export(p, &refs(&five_october())), "okt.csv", "t1")
        .unwrap();
    store
}

/// Verification round 6, item 1b: a pending card payment stored in the
/// last days arrives booked a day later under another payee. The row is
/// held as probably that booking, never stored twice and never refused;
/// the person links it and nothing new is stored.
#[test]
fn a_redated_booking_in_the_tail_is_held_then_linked() {
    let p = profile(false, "Lastschrift");
    let mut store = Store::open_in_memory().unwrap();
    let mut first = october_export();
    first.push(line(
        "30.10.2026",
        "30.10.2026",
        "-12,34",
        "KARTE*SHOP",
        "Karte",
        None,
    ));
    store
        .import(&export(&p, &refs(&first)), "okt.csv", "t1")
        .unwrap();
    let pending = id_of(&store, "2026-10-30", -1234);
    let next = [
        line(
            "28.10.2026",
            "28.10.2026",
            "-5,00",
            "Laden Neu",
            "Karte",
            None,
        ),
        line(
            "31.10.2026",
            "31.10.2026",
            "-12,34",
            "Shop Beispiel GmbH",
            "Karte",
            None,
        ),
        line(
            "05.11.2026",
            "05.11.2026",
            "-7,00",
            "Laden November",
            "Karte",
            None,
        ),
    ];
    let r = store
        .import(&export(&p, &refs(&next)), "nov.csv", "t2")
        .unwrap();
    assert_eq!((r.imported, r.held.len()), (2, 1));
    assert!(
        r.held[0].reason.starts_with(&format!(
            "probably the stored booking {} under another date or wording",
            crate::ids::mark(&pending)
        )),
        "{}",
        r.held[0].reason
    );
    assert_eq!(live(&store), 6);
    // Linking takes another amount nowhere; the right one adds a source.
    let held = store.held().unwrap()[0].id;
    let gym = id_of(&store, "2026-10-01", -4990);
    assert!(store.link_held(held, &gym, "t3").is_err());
    let before = store.sources_of(&pending).unwrap().len();
    let l = store.link_held(held, &pending, "t3").unwrap();
    assert_eq!(l.transaction_id, pending);
    assert!(store.held().unwrap().is_empty());
    assert_eq!(live(&store), 6);
    assert_eq!(store.sources_of(&pending).unwrap().len(), before + 1);
}

/// Verification round 6, item 1b: a booking in the middle of an imported
/// range, re-dated by a day and reworded, is held; the overlap rule counts
/// it on neither side, so the import is not refused.
#[test]
fn a_redated_booking_in_the_middle_is_held_not_refused() {
    let p = profile(false, "Lastschrift");
    let mut store = october_store(&p);
    let mut again = five_october();
    again[2] = line(
        "11.10.2026",
        "11.10.2026",
        "-20,00",
        "Laden Beta GmbH",
        "Karte",
        None,
    );
    let r = store
        .import(&export(&p, &refs(&again)), "okt-2.csv", "t2")
        .unwrap();
    assert_eq!((r.imported, r.skipped_duplicates, r.held.len()), (0, 4, 1));
    let o = &r.overlaps[0];
    assert_eq!(
        (o.stored, o.matched, o.missing, o.unmatched_rows),
        (3, 3, 0, 0)
    );
    assert_eq!(live(&store), 5);
}

/// Verification round 6, item 1b: two real payments of the same amount on
/// consecutive days are both stored: the stored one pairs exactly, the
/// other has no stored booking left to be.
#[test]
fn two_equal_payments_on_consecutive_days_are_both_stored() {
    let p = profile(false, "Lastschrift");
    let mut store = october_store(&p);
    let mut more = five_october();
    more.insert(
        2,
        line(
            "06.10.2026",
            "06.10.2026",
            "-10,00",
            "Laden Alpha",
            "Karte",
            None,
        ),
    );
    let r = store
        .import(&export(&p, &refs(&more)), "okt-2.csv", "t2")
        .unwrap();
    assert_eq!((r.imported, r.held.len(), r.late_rows), (1, 0, 1));
    assert_eq!(live(&store), 6);
}

/// Verification round 6, item 1b: a row with two stored candidates is
/// matched to neither; the overlap rule then sees the two readings
/// disagree, and nothing is stored or held.
#[test]
fn an_ambiguous_redate_is_not_matched() {
    let p = profile(false, "Lastschrift");
    let mut store = Store::open_in_memory().unwrap();
    let mut first = five_october();
    first.insert(
        3,
        line(
            "11.10.2026",
            "11.10.2026",
            "-20,00",
            "Laden Zeta",
            "Karte",
            None,
        ),
    );
    store
        .import(&export(&p, &refs(&first)), "okt.csv", "t1")
        .unwrap();
    let mut again = five_october();
    again[2] = line(
        "10.10.2026",
        "10.10.2026",
        "-20,00",
        "Laden Omega",
        "Karte",
        None,
    );
    let e = store
        .import(&export(&p, &refs(&again)), "okt-2.csv", "t2")
        .unwrap_err()
        .to_string();
    assert!(e.contains("read this range differently"), "{e}");
    assert_eq!(live(&store), 6);
    assert!(store.held().unwrap().is_empty());
}

/// Verification round 6, item 2: the overlap rule says per account when
/// it could not compare.
#[test]
fn the_overlap_rule_says_when_it_cannot_compare() {
    let p = profile(false, "Lastschrift");
    let mut store = Store::open_in_memory().unwrap();
    let r = store
        .import(&export(&p, &refs(&october_export())), "okt.csv", "t1")
        .unwrap();
    assert_eq!(r.overlaps[0].state, OverlapState::NothingStored);
    assert!(
        r.notes()
            .iter()
            .any(|n| n.ends_with("nothing stored yet for this account"))
    );
    let nov = [line(
        "05.11.2026",
        "05.11.2026",
        "-7,00",
        "Laden",
        "Karte",
        None,
    )];
    let r = store
        .import(&export(&p, &refs(&nov)), "nov.csv", "t2")
        .unwrap();
    assert!(
        r.notes()
            .iter()
            .any(|n| n.ends_with("overlap with stored bookings: none"))
    );
    let edge = [
        line("04.11.2026", "04.11.2026", "-3,00", "Laden", "Karte", None),
        line("05.11.2026", "05.11.2026", "-7,00", "Laden", "Karte", None),
        line("09.11.2026", "09.11.2026", "-4,00", "Laden", "Karte", None),
    ];
    let r = store
        .import(&export(&p, &refs(&edge)), "nov-2.csv", "t3")
        .unwrap();
    assert_eq!(r.overlaps[0].state, OverlapState::TooShort { days: 2 });
    assert!(
        r.notes()
            .iter()
            .any(|n| n.ends_with("overlap with stored bookings too short to compare (2 days)"))
    );
    assert_eq!(live(&store), 6);
}

/// Verification round 6, item 3: a bank id with an empty payee is the same
/// booking when the file comes again; a reworded payee is a note, not a
/// refusal. (A reference repeating a month later stays refused:
/// `a_bank_id_that_repeats_across_files_is_refused`.)
#[test]
fn a_bank_id_pairs_whatever_the_payee() {
    let p = profile(true, "Lastschrift");
    let mut store = Store::open_in_memory().unwrap();
    let fee = line(
        "30.10.2026",
        "30.10.2026",
        "-2,50",
        "",
        "Entgelt",
        Some("TX-9"),
    );
    let gym = line(
        "01.10.2026",
        "01.10.2026",
        "-49,90",
        "Beispiel Fitness",
        "Lastschrift",
        Some("TX-1"),
    );
    store
        .import(&export(&p, &[&fee, &gym]), "okt.csv", "t1")
        .unwrap();
    let r = store
        .import(&export(&p, &[&fee, &gym]), "okt.csv", "t2")
        .unwrap();
    assert_eq!((r.imported, r.skipped_duplicates), (0, 2));
    let reworded = line(
        "02.10.2026",
        "02.10.2026",
        "-49,90",
        "BEISPIEL SPORTSTUDIO",
        "Lastschrift",
        Some("TX-1"),
    );
    let r = store
        .import(&export(&p, &[&reworded]), "okt-3.csv", "t3")
        .unwrap();
    assert_eq!((r.imported, r.skipped_duplicates), (0, 1));
    assert!(
        r.pairing_notes[0].contains("taken as the same booking"),
        "{:?}",
        r.pairing_notes
    );
    assert_eq!(live(&store), 2);
}

/// Verification round 6, items 1a and 5: the status-likeness of a column
/// is a pure decision on its cells; an overlap that disagrees is a
/// refusal (review round: the dry run upgrades a copy and is exact).
#[test]
fn status_columns_and_older_store_figures() {
    use crate::csv_import::looks_like_status;
    let booked = ["gebucht"; 9];
    let mut cells: Vec<&str> = booked.to_vec();
    cells.push("vorgemerkt");
    assert!(looks_like_status(&cells));
    assert!(!looks_like_status(&booked));
    assert!(!looks_like_status(&["a", "b", "c", "d", "e"]));
    assert!(!looks_like_status(&["x", "x", "y"]));
    let o = Overlap {
        account: "ending 7890".to_string(),
        state: OverlapState::Compared,
        from: Date::parse_iso("2026-10-02").ok(),
        to: Date::parse_iso("2026-10-28").ok(),
        stored: 3,
        matched: 0,
        missing: 3,
        unmatched_rows: 3,
        currencies: None,
        closest: Vec::new(),
        missing_shown: Vec::new(),
        missing_ids: Vec::new(),
    };
    assert!(o.disagrees());
}

/// Follow-up round, items 2 to 4: a card payment exported first as
/// pending (a direct debit dated the 5th), later as booked (a card payment
/// dated the 8th), same amount and payee, three days apart: the booked
/// row is held, never stored beside the pending one. Accepted as new by
/// the person anyway, the next import of the export names the pending one
/// as what the file lacks and as the probable earlier form, and the status
/// counts the twins until the person keeps both.
#[test]
fn a_pending_form_three_days_earlier_is_held_then_named_as_a_twin() {
    let p = profile(false, "Lastschrift");
    let mut store = Store::open_in_memory().unwrap();
    let first = [
        line(
            "01.11.2026",
            "01.11.2026",
            "-49,90",
            "Beispiel Fitness",
            "Lastschrift",
            None,
        ),
        line(
            "03.11.2026",
            "03.11.2026",
            "-5,00",
            "Kiosk Beispiel",
            "Karte",
            None,
        ),
        line(
            "05.11.2026",
            "05.11.2026",
            "-12,34",
            "Shop Beispiel",
            "Lastschrift",
            None,
        ),
    ];
    store
        .import(&export(&p, &refs(&first)), "nov-1.csv", "t1")
        .unwrap();
    let pending = id_of(&store, "2026-11-05", -1234);
    let second = [
        first[0].clone(),
        first[1].clone(),
        line(
            "08.11.2026",
            "08.11.2026",
            "-12,34",
            "Shop Beispiel",
            "Karte",
            None,
        ),
        line(
            "10.11.2026",
            "10.11.2026",
            "-7,00",
            "Laden Beispiel",
            "Karte",
            None,
        ),
    ];
    let rows = export(&p, &refs(&second));
    let r = store.import(&rows, "nov-2.csv", "t2").unwrap();
    assert_eq!((r.imported, r.held.len()), (1, 1));
    assert!(r.held[0].reason.contains(&pending), "{}", r.held[0].reason);
    assert_eq!(live(&store), 4);
    // The person accepts it as new: both forms are live now.
    let held = store.held().unwrap()[0].id;
    let booked = store.accept_held(held, "t3").unwrap().transaction_id;
    assert_eq!(live(&store), 5);
    let r = store.import(&rows, "nov-2.csv", "t4").unwrap();
    assert_eq!(r.imported, 0);
    let notes = r.notes().join("\n");
    // Booking ids are marked as ids, for the command to show them short.
    let (pm, bm) = (crate::ids::mark(&pending), crate::ids::mark(&booked));
    assert!(
        notes.contains(&format!(
            "the file lacks 1 stored booking of its own date range (a filtered or partial export); nothing in that range was changed: {pm} (2026-11-05, -12.34, Shop Beispiel)"
        )),
        "{notes}"
    );
    assert!(
        notes.contains(&format!(
            "{pm} (2026-11-05, -12.34, Shop Beispiel) may be an earlier pending form of {bm} (2026-11-08, -12.34, Shop Beispiel), or a second real payment: check, then keep both: `europenny bank keep-both {pm} {bm}`, or retire it on the person's word: `europenny bank retire {pm} --reason ...`"
        )),
        "{notes}"
    );
    let st = store.status().unwrap();
    assert_eq!(st.twins.len(), 1);
    assert_eq!(
        (st.twins[0].phantom.as_str(), st.twins[0].confirmed.as_str()),
        (pending.as_str(), booked.as_str())
    );
    assert!(store.keep_both(&pending, "nope", "t5").is_err());
    store.keep_both(&pending, &booked, "t5").unwrap();
    assert!(store.status().unwrap().twins.is_empty());
    assert_eq!(live(&store), 5);
    // Review item 4: keep-both stays silent after a re-import of the same
    // file and of a later file that overlaps it.
    let r = store.import(&rows, "nov-2.csv", "t5a").unwrap();
    assert!(r.twins.is_empty(), "{:?}", r.twins);
    assert!(
        !r.notes()
            .join("\n")
            .contains("may be an earlier pending form")
    );
    let mut later = second.to_vec();
    later.push(line(
        "12.11.2026",
        "12.11.2026",
        "-3,00",
        "Kiosk Beispiel",
        "Karte",
        None,
    ));
    let r = store
        .import(&export(&p, &refs(&later)), "nov-3.csv", "t5b")
        .unwrap();
    assert_eq!(r.imported, 1);
    assert!(r.twins.is_empty(), "{:?}", r.twins);
    assert!(store.status().unwrap().twins.is_empty());
    assert_eq!(live(&store), 6);
    // Retiring the phantom instead would end it too.
    store
        .unacknowledge(&keep_both_key(&pending, &booked))
        .unwrap();
    assert_eq!(store.status().unwrap().twins.len(), 1);
    store.retire(&pending, "vorgemerkt, doppelt", "t6").unwrap();
    assert!(store.status().unwrap().twins.is_empty());
    assert_eq!(live(&store), 5);
}

/// Follow-up round, item 2: with another payee the window stays two days.
#[test]
fn another_payee_three_days_apart_is_no_redate() {
    let p = profile(false, "Lastschrift");
    let mut store = Store::open_in_memory().unwrap();
    let first = [
        line(
            "01.11.2026",
            "01.11.2026",
            "-49,90",
            "Beispiel Fitness",
            "Lastschrift",
            None,
        ),
        line(
            "05.11.2026",
            "05.11.2026",
            "-12,34",
            "KARTE*SHOP",
            "Lastschrift",
            None,
        ),
    ];
    store
        .import(&export(&p, &refs(&first)), "nov-1.csv", "t1")
        .unwrap();
    let second = [
        first[0].clone(),
        line(
            "08.11.2026",
            "08.11.2026",
            "-12,34",
            "Shop Beispiel",
            "Karte",
            None,
        ),
        line(
            "10.11.2026",
            "10.11.2026",
            "-7,00",
            "Laden Beispiel",
            "Karte",
            None,
        ),
    ];
    let r = store
        .import(&export(&p, &refs(&second)), "nov-2.csv", "t2")
        .unwrap();
    assert_eq!((r.imported, r.held.len()), (2, 0));
    assert_eq!(live(&store), 4);
}

/// Follow-up round, item 5: bookings imported before coverage was
/// recorded keep a legacy line beside the coverage of a later import.
#[test]
fn status_shows_legacy_stretches_beside_coverage() {
    let p = profile(false, "Lastschrift");
    let mut store = Store::open_in_memory().unwrap();
    store
        .import(&export(&p, &refs(&october_export())), "okt.csv", "t1")
        .unwrap();
    // As a store upgraded from schema 2 has it: bookings, no coverage.
    store.conn.execute("DELETE FROM coverage", []).unwrap();
    let nov = [
        line("03.11.2026", "03.11.2026", "-5,00", "Kiosk", "Karte", None),
        line("09.11.2026", "09.11.2026", "-6,00", "Kiosk", "Karte", None),
    ];
    store
        .import(&export(&p, &refs(&nov)), "nov.csv", "t2")
        .unwrap();
    let st = store.status().unwrap();
    let a = &st.accounts[0];
    assert!(!a.legacy);
    assert_eq!(a.coverage.len(), 1);
    assert_eq!(
        a.legacy_stretches,
        [LegacyStretch {
            from: Date::parse_iso("2026-10-01").unwrap(),
            to: Date::parse_iso("2026-10-20").unwrap(),
            bookings: 3
        }]
    );
    // A covered interval between two loose bookings splits them.
    let d = |s: &str| Date::parse_iso(s).unwrap();
    let split = legacy_stretches(
        &[d("2026-09-01"), d("2026-12-01")],
        &[(d("2026-11-03"), d("2026-11-09"))],
    );
    assert_eq!(split.len(), 2);
}

/// Item 6: the re-date window with the same payee is the profile's
/// `redate_days` (default 7): a bank whose pending forms never move more
/// than two days says so, and a three-day pair is then two bookings.
#[test]
fn the_profile_sets_the_redate_window() {
    let first = [
        line(
            "01.11.2026",
            "01.11.2026",
            "-49,90",
            "Beispiel Fitness",
            "Lastschrift",
            None,
        ),
        line(
            "05.11.2026",
            "05.11.2026",
            "-12,34",
            "Shop Beispiel",
            "Lastschrift",
            None,
        ),
    ];
    let second = [
        first[0].clone(),
        line(
            "08.11.2026",
            "08.11.2026",
            "-12,34",
            "Shop Beispiel",
            "Karte",
            None,
        ),
        line(
            "10.11.2026",
            "10.11.2026",
            "-7,00",
            "Laden Beispiel",
            "Karte",
            None,
        ),
    ];
    // Review item 1: with `redate_days = 10`, a row 9 days from a stored
    // booking: the dry run's report, its note and its verdict say what
    // the import does (held), not what a fixed 7-day window would.
    {
        let mut p = profile(false, "Lastschrift");
        p.redate_days = Some(10);
        let mut store = Store::open_in_memory().unwrap();
        store
            .import_with_profile(&export(&p, &refs(&first)), "nov-1.csv", Some(&p), "t1")
            .unwrap();
        let nine_days = [
            first[0].clone(),
            line(
                "14.11.2026",
                "14.11.2026",
                "-12,34",
                "Shop Beispiel",
                "Karte",
                None,
            ),
        ];
        let text = format!(
            "Buchung;Valuta;Betrag;Name;Zweck;Art;Konto\n{}\n",
            nine_days.join("\n")
        );
        let d = dry_csv(&text, &p, &store);
        let report = d.report.clone().unwrap();
        assert_eq!(
            report.accounts[0].held,
            crate::report::Field::Value(vec![crate::report::HeldCount {
                class: "redate".to_string(),
                rows: 1
            }])
        );
        assert!(
            report
                .notes
                .iter()
                .any(|n| n.starts_with("held, line 3, 2026-11-14")),
            "{:?}",
            report.notes
        );
        assert!(d.imports_cleanly());
        assert_eq!(report.outcome.result, "would be stored");
        let r = store
            .import_with_profile(&export(&p, &refs(&nine_days)), "nov-2.csv", Some(&p), "t2")
            .unwrap();
        assert_eq!((r.held.len(), r.imported), (1, 0));
        // With the default window of 7 days the same row is new.
        p.redate_days = None;
        let d = dry_csv(&text, &p, &Store::open_in_memory().unwrap());
        assert_eq!(d.report.unwrap().accounts[0].new, 2);
    }
    for (days, held) in [(None, 1), (Some(3), 1), (Some(2), 0)] {
        let mut p = profile(false, "Lastschrift");
        p.redate_days = days;
        let mut store = Store::open_in_memory().unwrap();
        store
            .import_with_profile(&export(&p, &refs(&first)), "nov-1.csv", Some(&p), "t1")
            .unwrap();
        let r = store
            .import_with_profile(&export(&p, &refs(&second)), "nov-2.csv", Some(&p), "t2")
            .unwrap();
        assert_eq!(r.held.len(), held, "{days:?}");
        assert_eq!(r.imported, 2 - held, "{days:?}");
    }
}

/// Item 7: a dry run is the real import on a copy in memory: the same
/// report, and the store is not touched.
#[test]
fn a_dry_run_reports_what_the_import_does_and_writes_nothing() {
    let p = profile(false, "Lastschrift");
    let mut store = Store::open_in_memory().unwrap();
    store
        .import(&export(&p, &refs(&october_export())), "okt.csv", "t1")
        .unwrap();
    let before = live(&store);
    let rows = export(&p, &refs(&october_export()));
    let dry = store
        .dry_run_import(
            &rows,
            "okt.csv",
            "abc",
            Some(&p),
            "2026-12-18T08:00:00Z",
            None,
            false,
        )
        .unwrap();
    assert_eq!(live(&store), before);
    assert_eq!(store.imports().unwrap().len(), 1);
    let real = store
        .import_file(
            &rows,
            "okt.csv",
            "abc",
            Some(&p),
            "2026-12-18T08:00:00Z",
            None,
        )
        .unwrap();
    assert_eq!(
        (dry.imported, dry.skipped_duplicates),
        (real.imported, real.skipped_duplicates)
    );
    assert_eq!(dry.accounts, real.accounts);
    assert_eq!(dry.firmness, real.firmness);
    assert_eq!(dry.accounts[0].already_stored, rows.len());
    assert_eq!(
        [
            held_class("inside 2026-10-01 to 2026-10-31, where", None),
            held_class("x", Some(3)),
            held_class("probably the booking a-0 stored from statement s", None),
            held_class("probably the stored booking a-0 under another date", None),
        ],
        ["statement", "statement", "statement_booking", "redate"]
    );
}

/// A booking list of [`statement`] as one in US dollars, from a file of its
/// own: the bank keeps both currencies under one account number.
fn in_dollars(text: &str) -> String {
    text.replacen("from = ", "currency = \"USD\"\nfrom = ", 1)
        .replace("/auszug-", "/usd-")
}

/// A booking list of [`statement`] that names the euro, as one must on an
/// account that holds dollars too.
fn in_euros(text: &str) -> String {
    text.replacen("from = ", "currency = \"EUR\"\nfrom = ", 1)
}

/// An export of one card payment in dollars, imported.
fn dollar_row(store: &mut Store, date: &str, amount: &str, name: &str, at: &str) -> ImportReport {
    let mut p = profile(false, "Lastschrift");
    p.currency = "USD".into();
    let rows = export(&p, &[&line(date, date, amount, name, "Karte", None)]);
    store
        .import_with_profile(&rows, "usd.csv", Some(&p), at)
        .unwrap()
}

/// The live bookings in `currency`.
fn live_in(store: &Store, currency: &str) -> Vec<Transaction> {
    let mut all = store.transactions(None, None).unwrap();
    all.retain(|t| t.currency == currency);
    all
}

/// The stored statement whose file ends with `source`.
fn stored_statement(store: &Store, source: &str) -> StatementRecord {
    store
        .statements()
        .unwrap()
        .into_iter()
        .find(|s| s.source_file.ends_with(source))
        .unwrap()
}

/// A balance-checked list for October.
fn october(lines: &[(&str, Option<&str>, i64, &str)]) -> String {
    statement("2026-10-01", "2026-10-31", true, "booking_date", lines)
}

const HOTEL: (&str, Option<&str>, i64, &str) = ("2026-10-12", None, -8000, "Example Hotel");

/// Said of the account wherever its days are shown.
const EUR_AND_USD: &str =
    "account Girokonto holds EUR and USD, and its covered days do not tell them apart";

#[test]
fn a_dollar_statement_goes_in_beside_the_euro_bookings_of_the_account() {
    let mut store = Store::open_in_memory().unwrap();
    // September in euro, proven; October in euro from an export.
    let sep = statement(
        "2026-09-01",
        "2026-09-30",
        true,
        "booking_date",
        &[("2026-09-02", None, -112_000, "Vermietung Seeblick")],
    );
    store.write_statement(&draft(&sep), None, "t1").unwrap();
    let p = profile(false, "Lastschrift");
    let rows = export(&p, &refs(&october_export()));
    store
        .import_with_profile(&rows, "okt.csv", Some(&p), "t2")
        .unwrap();
    let euros = live_in(&store, "EUR");
    assert_eq!(euros.len(), 4);
    let september = stored_statement(&store, "auszug-2026-09-01.pdf");
    let dollars = in_dollars(&reopened(&october(&[HOTEL]), 50_000));
    let c = store.check_statement(&draft(&dollars)).unwrap();
    assert!(c.can_write(), "{:?}", c.errors);
    assert_eq!((c.new_count, c.not_on_statement_count), (1, 0));
    let w = store.write_statement(&draft(&dollars), None, "t3").unwrap();
    assert_eq!((w.imported, w.balance_checked), (1, true));
    // The euro side is as it was, the dollar booking is there once.
    assert_eq!(live_in(&store, "EUR"), euros);
    assert_eq!(stored_statement(&store, "auszug-2026-09-01.pdf"), september);
    assert_eq!(live_in(&store, "USD").len(), 1);
    // Both statements prove their period.
    let status = store.status().unwrap();
    assert!(status.statements.iter().all(|s| s.balance_checked));
    let account = &status.accounts[0];
    assert!(account.broken.is_empty(), "{:?}", account.broken);
    // The stretch below is of both together, and says so.
    assert_eq!(account.currency_note.as_deref(), Some(EUR_AND_USD));
    let stretches: Vec<(String, String, &str)> = account
        .stretches
        .iter()
        .map(|s| (s.from.to_string(), s.to.to_string(), s.basis.as_str()))
        .collect();
    assert_eq!(
        stretches,
        [("2026-09-01".into(), "2026-10-31".into(), "proven")]
    );
    // The euro statement of October follows the euro one before it.
    let euro = in_euros(&reopened(&october(&[GYM, RENT, SHOP]), -12_000));
    let w = store.write_statement(&draft(&euro), None, "t4").unwrap();
    assert_eq!((w.imported, w.already_stored), (0, 3));
    assert!(w.check.warnings.is_empty(), "{:?}", w.check.warnings);
    assert_eq!((live(&store), store.statements().unwrap().len()), (5, 3));
}

#[test]
fn a_dollar_booking_missing_from_the_dollar_statement_is_still_refused() {
    let mut store = Store::open_in_memory().unwrap();
    dollar_row(&mut store, "20.10.2026", "-12,00", "Example Kiosk", "t1");
    let e = store
        .write_statement(&draft(&in_dollars(&october(&[HOTEL]))), None, "t2")
        .unwrap_err()
        .to_string();
    assert!(e.contains("in the store but not on the statement"), "{e}");
    assert_eq!(live(&store), 1);
    assert!(store.statements().unwrap().is_empty());
}

#[test]
fn an_empty_dollar_statement_is_not_the_euro_one_of_its_period() {
    let mut store = Store::open_in_memory().unwrap();
    let empty = october(&[]);
    let euro = store.write_statement(&draft(&empty), None, "t1").unwrap();
    let dollars = draft(&in_dollars(&reopened(&empty, 50_000)));
    let first = store.write_statement(&dollars, None, "t2").unwrap();
    assert_ne!(first.statement_id, euro.statement_id);
    let kept: Vec<(String, Option<i64>)> = store
        .statements()
        .unwrap()
        .into_iter()
        .map(|s| (s.currency, s.closing_minor))
        .collect();
    assert_eq!(
        kept,
        [("EUR".into(), Some(100_000)), ("USD".into(), Some(50_000))]
    );
    // The same dollar statement again is the stored dollar one.
    let again = store.write_statement(&dollars, None, "t3").unwrap();
    assert_eq!(again.statement_id, first.statement_id);
    assert_eq!(store.statements().unwrap().len(), 2);
}

#[test]
fn a_checked_dollar_statement_does_not_cover_an_unchecked_euro_one() {
    let mut store = Store::open_in_memory().unwrap();
    let page = statement("2026-10-01", "2026-10-31", false, "booking_date", &[GYM]);
    store.write_statement(&draft(&page), None, "t1").unwrap();
    let dollars = in_dollars(&october(&[HOTEL]));
    store.write_statement(&draft(&dollars), None, "t2").unwrap();
    assert_eq!(store.unchecked_periods().unwrap().len(), 1);
    let euro = in_euros(&october(&[GYM, RENT]));
    store.write_statement(&draft(&euro), None, "t3").unwrap();
    assert!(store.unchecked_periods().unwrap().is_empty());
}

#[test]
fn a_proven_period_holds_export_rows_of_its_own_currency_only() {
    let mut store = Store::open_in_memory().unwrap();
    let euro = october(&[GYM, RENT]);
    store.write_statement(&draft(&euro), None, "t1").unwrap();
    // A dollar row: the euro statement says nothing about it.
    let r = dollar_row(&mut store, "12.10.2026", "-80,00", "Example Hotel", "t2");
    assert_eq!((r.imported, r.held.len()), (1, 0));
    // A euro row of the same day and amount is held as before.
    let p = profile(false, "Lastschrift");
    let row = line(
        "12.10.2026",
        "12.10.2026",
        "-80,00",
        "Example Hotel",
        "Karte",
        None,
    );
    let r = store
        .import_with_profile(&export(&p, &[&row]), "okt.csv", Some(&p), "t3")
        .unwrap();
    assert_eq!((r.imported, r.held.len()), (0, 1));
    // Once a dollar statement proves the month, it holds dollar rows.
    let dollars = in_dollars(&october(&[HOTEL]));
    let w = store.write_statement(&draft(&dollars), None, "t4").unwrap();
    assert_eq!((w.imported, w.already_stored), (0, 1));
    let r = dollar_row(&mut store, "20.10.2026", "-12,00", "Example Kiosk", "t5");
    assert_eq!((r.imported, r.held.len()), (0, 1));
    assert!(
        r.held[0].reason.contains("usd-2026-10-01.pdf"),
        "{}",
        r.held[0].reason
    );
    assert_eq!(live(&store), 3);
}

#[test]
fn a_same_as_across_the_edge_meets_only_statements_of_its_currency() {
    let last_day = ("2026-10-31", None, -8000, "Example Hotel");
    let november = |id: &str| {
        in_dollars(&statement(
            "2026-11-01",
            "2026-11-30",
            true,
            "booking_date",
            &[("2026-11-01", None, -8000, "Example Hotel")],
        ))
        .replace(
            "kind = \"other\" }",
            &format!("kind = \"other\", same_as = \"{id}\" }}"),
        )
    };
    // The dollar booking of 31 October lies in the euro October only.
    let mut store = Store::open_in_memory().unwrap();
    let euro = october(&[GYM, RENT]);
    store.write_statement(&draft(&euro), None, "t1").unwrap();
    dollar_row(&mut store, "31.10.2026", "-80,00", "Example Hotel", "t2");
    let text = november(&id_of(&store, "2026-10-31", -8000));
    let w = store.write_statement(&draft(&text), None, "t3").unwrap();
    assert_eq!((w.imported, w.already_stored), (0, 1));
    assert_eq!(live(&store), 3);
    // A dollar October has it as its line: that statement proves it.
    let mut store = Store::open_in_memory().unwrap();
    let dollars = in_dollars(&october(&[last_day]));
    store.write_statement(&draft(&dollars), None, "t1").unwrap();
    let text = reopened(&november(&id_of(&store, "2026-10-31", -8000)), 92_000);
    let e = store
        .write_statement(&draft(&text), None, "t2")
        .unwrap_err()
        .to_string();
    assert!(e.contains("which proves it there"), "{e}");
}

#[test]
fn a_booking_is_restored_into_a_period_proven_in_another_currency() {
    let mut store = Store::open_in_memory().unwrap();
    let p = profile(false, "Lastschrift");
    let rows = export(&p, &refs(&october_export()));
    store
        .import_with_profile(&rows, "okt.csv", Some(&p), "t1")
        .unwrap();
    let kiosk = id_of(&store, "2026-10-20", -1200);
    store.retire(&kiosk, "nie gebucht", "t2").unwrap();
    let euro = october(&[GYM, RENT]);
    store.write_statement(&draft(&euro), None, "t3").unwrap();
    dollar_row(&mut store, "12.10.2026", "-80,00", "Example Hotel", "t4");
    let hotel = id_of(&store, "2026-10-12", -8000);
    store.retire(&hotel, "doch nicht", "t5").unwrap();
    assert_eq!(live(&store), 2);
    store.restore(&hotel).unwrap();
    assert_eq!(live_in(&store, "USD").len(), 1);
    // The euro booking stays out of the month that adds up without it.
    let e = store.restore(&kiosk).unwrap_err().to_string();
    assert!(e.contains("adds up without it"), "{e}");
    assert_eq!(live(&store), 3);
}

#[test]
fn accepting_a_held_dollar_row_leaves_the_euro_proof() {
    let mut store = Store::open_in_memory().unwrap();
    let euro = october(&[GYM, RENT]);
    store.write_statement(&draft(&euro), None, "t1").unwrap();
    let dollars = in_dollars(&october(&[HOTEL]));
    store.write_statement(&draft(&dollars), None, "t2").unwrap();
    let before = stored_statement(&store, "auszug-2026-10-01.pdf");
    assert!(before.balance_checked);
    dollar_row(&mut store, "20.10.2026", "-12,00", "Example Kiosk", "t3");
    let held = store.held().unwrap();
    assert_eq!(held.len(), 1);
    let a = store.accept_held(held[0].id, "t4").unwrap();
    let broken: Vec<&str> = a.proof_broken.iter().map(|s| s.currency.as_str()).collect();
    assert_eq!(broken, ["USD"]);
    assert_eq!(stored_statement(&store, "auszug-2026-10-01.pdf"), before);
    assert!(!stored_statement(&store, "usd-2026-10-01.pdf").balance_checked);
    assert_eq!(live(&store), 4);
}

/// A euro export with the rent of `months` and a fee on `last`, imported.
fn euro_rents(store: &mut Store, months: std::ops::RangeInclusive<u8>, last: &str) {
    let p = profile(false, "Lastschrift");
    let mut lines: Vec<String> = months
        .map(|m| {
            let day = format!("02.{m:02}.2026");
            let name = "Vermietung Seeblick GbR";
            line(&day, &day, "-1.120,00", name, "Lastschrift", None)
        })
        .collect();
    lines.push(line(last, last, "-3,00", "Beispielbank", "Karte", None));
    store
        .import_with_profile(&export(&p, &refs(&lines)), last, Some(&p), "t")
        .unwrap();
}

/// A euro export from the fee of 31 October to one on 30 November, without
/// a rent.
fn euro_november(store: &mut Store) {
    let p = profile(false, "Lastschrift");
    let fee = |on: &str| line(on, on, "-3,00", "Beispielbank", "Karte", None);
    let rows = export(&p, &refs(&[fee("31.10.2026"), fee("30.11.2026")]));
    store
        .import_with_profile(&rows, "nov.csv", Some(&p), "t")
        .unwrap();
}

/// A balance-checked dollar statement.
fn dollar_statement(
    store: &mut Store,
    from: &str,
    to: &str,
    open: i64,
    lines: &[(&str, Option<&str>, i64, &str)],
) -> StatementWritten {
    let text = statement(from, to, true, "booking_date", lines);
    store
        .write_statement(&draft(&in_dollars(&reopened(&text, open))), None, "t")
        .unwrap()
}

/// The store assessed as of 1 December 2026.
fn assessed(store: &Store) -> crate::Assessment {
    let txns = store.transactions(None, None).unwrap();
    crate::assess(
        &txns,
        &crate::detect_series(&txns),
        Date::parse_iso("2026-12-01").unwrap(),
        &crate::FindingsConfig::default(),
        Some(&store.coverage_view().unwrap()),
        &[],
    )
}

/// What the assessment says about the rent of 2 November.
fn november_rent(a: &crate::Assessment) -> String {
    a.series
        .iter()
        .find(|s| s.counterparty.contains("Vermietung"))
        .and_then(|s| s.payment(Date::parse_iso("2026-11-02").unwrap()))
        .unwrap()
        .reads()
}

const HOTEL_NOVEMBER: (&str, Option<&str>, i64, &str) =
    ("2026-11-10", None, -8000, "Example Hotel");

#[test]
fn a_dollar_statement_never_makes_a_euro_payment_missing() {
    let mut store = Store::open_in_memory().unwrap();
    euro_rents(&mut store, 3..=10, "31.10.2026");
    assert_eq!(
        november_rent(&assessed(&store)),
        "cannot be checked: account ending 7890 has data only up to 2026-10-31"
    );
    // The dollar November alone, then with the dollar October too, so that
    // every day around the rent is proven, in dollars.
    let w = dollar_statement(
        &mut store,
        "2026-11-01",
        "2026-11-30",
        50_000,
        &[HOTEL_NOVEMBER],
    );
    assert_eq!(
        w.firmness,
        [
            "proven, account ending 7890, 2026-11-01 to 2026-11-30",
            "account ending 7890 holds EUR and USD, and its covered days do not tell them apart"
        ]
    );
    // The last day of the euro export may be partial: a gap in any currency.
    let a = assessed(&store);
    let gap = "no source covers account Girokonto from 2026-10-31 to 2026-10-31";
    assert!(november_rent(&a).contains(gap), "{}", november_rent(&a));
    assert!(a.findings.is_empty(), "{:#?}", a.findings);
    dollar_statement(&mut store, "2026-10-01", "2026-10-31", 50_000, &[]);
    let a = assessed(&store);
    assert_eq!(
        november_rent(&a),
        format!("cannot be checked: {EUR_AND_USD}")
    );
    assert!(a.findings.is_empty(), "{:#?}", a.findings);
    // The data ends where the dollars do; no import is advised.
    let h = &a.horizon;
    assert_eq!(h.data_ends.unwrap().to_string(), "2026-11-30");
    assert_eq!(h.unchecked_since, None);
    assert_eq!((h.unchecked_count, h.unchecked.len()), (1, 0));
    assert!(h.not_supported.is_empty(), "{:?}", h.not_supported);
    assert_eq!(h.several_currencies, [EUR_AND_USD]);
    assert_eq!(
        h.line().unwrap(),
        format!(
            "bank data ends 2026-11-30; 1 expected payment cannot be checked. {EUR_AND_USD}: no payment on it is reported missing."
        )
    );
    assert_eq!(a.accounts[0].checked_until, None);
    // A euro export of November does not change it either.
    euro_november(&mut store);
    assert_eq!(
        november_rent(&assessed(&store)),
        format!("cannot be checked: {EUR_AND_USD}")
    );
}

#[test]
fn an_account_in_euros_only_reports_the_rent_missing() {
    let mut store = Store::open_in_memory().unwrap();
    euro_rents(&mut store, 3..=10, "31.10.2026");
    euro_november(&mut store);
    let a = assessed(&store);
    assert_eq!(november_rent(&a), "missing (exported, not balance-proven)");
    assert_eq!(a.findings.len(), 1, "{:#?}", a.findings);
    assert_eq!(a.findings[0].kind, crate::FindingKind::MissingPayment);
    // Nothing about currencies anywhere, the JSON included.
    assert_eq!(a.horizon.line(), None);
    let status = store.status().unwrap();
    for json in [
        serde_json::to_string(&a).unwrap(),
        serde_json::to_string(&status).unwrap(),
        serde_json::to_string(&store.coverage_view().unwrap()).unwrap(),
    ] {
        assert!(
            !json.contains("currencies") && !json.contains("currency_note"),
            "{json}"
        );
    }
}

#[test]
fn a_dollar_statement_without_bookings_is_a_second_currency() {
    let mut store = Store::open_in_memory().unwrap();
    euro_rents(&mut store, 3..=10, "31.10.2026");
    euro_november(&mut store);
    assert!(november_rent(&assessed(&store)).starts_with("missing"));
    dollar_statement(&mut store, "2026-10-01", "2026-10-31", 50_000, &[]);
    assert!(live_in(&store, "USD").is_empty());
    // The euro export gave the account no name.
    let note = "account ending 7890 holds EUR and USD, and its covered days do not tell them apart";
    let a = assessed(&store);
    assert_eq!(november_rent(&a), format!("cannot be checked: {note}"));
    assert!(a.findings.is_empty(), "{:#?}", a.findings);
    let status = store.status().unwrap();
    assert_eq!(status.accounts[0].currency_note.as_deref(), Some(note));
}

#[test]
fn retiring_the_last_dollar_booking_makes_it_an_account_in_euros_again() {
    let mut store = Store::open_in_memory().unwrap();
    euro_rents(&mut store, 3..=10, "31.10.2026");
    euro_november(&mut store);
    let before = assessed(&store);
    let r = dollar_row(&mut store, "12.10.2026", "-80,00", "Example Hotel", "t");
    let note = "account ending 7890 holds EUR and USD, and its covered days do not tell them apart";
    assert_eq!(r.firmness.last().map(String::as_str), Some(note));
    assert!(assessed(&store).findings.is_empty());
    let hotel = id_of(&store, "2026-10-12", -8000);
    store.retire(&hotel, "falsches Konto", "t").unwrap();
    assert_eq!(assessed(&store), before);
    assert_eq!(store.status().unwrap().accounts[0].currency_note, None);
    // Restored, the account holds dollars again.
    store.restore(&hotel).unwrap();
    assert!(november_rent(&assessed(&store)).ends_with(note));
}

/// A list whose draft names no currency is read as EUR: on an account that
/// holds another one its lines would be stored a second time as euros.
#[test]
fn a_list_without_a_currency_is_refused_on_an_account_of_others() {
    let dollars = in_dollars(&october(&[HOTEL]));
    let unnamed = dollars.replace("currency = \"USD\"\n", "");
    let named_euro = dollars.replace("\"USD\"", "\"EUR\"");
    // Dollars alone, beside euros, and from a statement without bookings.
    for (held, euros, empty) in [
        ("USD", false, false),
        ("EUR and USD", true, false),
        ("EUR and USD", true, true),
    ] {
        let mut store = Store::open_in_memory().unwrap();
        if euros {
            euro_rents(&mut store, 9..=9, "30.09.2026");
        }
        let lines: &[_] = if empty { &[] } else { &[HOTEL] };
        let w = in_dollars(&october(lines));
        store.write_statement(&draft(&w), None, "t1").unwrap();
        let before = live(&store);
        let e = store
            .write_statement(&draft(&unnamed), None, "t2")
            .unwrap_err()
            .to_string();
        assert!(
            e.contains(&format!(
                "the draft names no currency, but the account holds {held}: give the one printed on the statement"
            )),
            "{e}"
        );
        assert_eq!(live(&store), before);
        // Named, it is taken at its word.
        let w = store.check_statement(&draft(&named_euro)).unwrap();
        assert!(w.can_write(), "{:?}", w.errors);
    }
    // Only euros, or nothing stored yet: as ever.
    let mut store = Store::open_in_memory().unwrap();
    for at in ["t1", "t2"] {
        let w = store.write_statement(&draft(&unnamed), None, at).unwrap();
        assert!(w.check.warnings.iter().all(|w| !w.contains("currency")));
    }
    assert_eq!(live(&store), 1);
}

/// A euro export after a dollar statement: a file has one currency and is
/// compared with the stored bookings in it.
#[test]
fn a_euro_export_is_compared_with_the_euro_bookings_only() {
    let p = profile(false, "Lastschrift");
    let whole = five_october();
    for late in [true, false] {
        let mut store = Store::open_in_memory().unwrap();
        store
            .import(&export(&p, &refs(&whole)), "okt-1.csv", "t1")
            .unwrap();
        let w = in_dollars(&october(&[HOTEL]));
        store.write_statement(&draft(&w), None, "t2").unwrap();
        let mut again = whole.clone();
        if late {
            let on = "20.10.2026";
            again.push(line(on, on, "-6,00", "Laden Epsilon", "Karte", None));
        }
        let r = store
            .import(&export(&p, &refs(&again)), "okt-2.csv", "t3")
            .unwrap();
        assert_eq!((r.imported, r.late_rows), (late.into(), late.into()));
        assert_eq!((r.missing_in_file, r.overlaps[0].stored), (0, 3));
        assert!(!r.notes().join(" ").contains("lacks"), "{:?}", r.notes());
    }
}

/// The first export in a new currency is compared with all bookings, as a
/// profile with the wrong currency would be; the refusal names both.
#[test]
fn a_first_export_in_a_new_currency_is_refused_by_its_currency() {
    let p = profile(false, "Lastschrift");
    let mut store = Store::open_in_memory().unwrap();
    store
        .import(&export(&p, &refs(&five_october())), "okt.csv", "t1")
        .unwrap();
    let mut dollars = profile(false, "Lastschrift");
    dollars.currency = "USD".into();
    let own: Vec<String> = five_october()
        .iter()
        .map(|l| l.replace("Laden", "Shop"))
        .collect();
    let rows = export(&dollars, &refs(&own));
    let e = store.import(&rows, "usd.csv", "t2").unwrap_err();
    let e = e.to_string();
    assert!(
        e.contains(
            "read this range differently: the file is in USD, the stored bookings of this account are in EUR (check the currency, the sign, the date format and the payee column of the profile); stored against file: 2026-10-05 -10.00 EUR Laden Alpha | line 3 2026-10-05 -10.00 USD Shop Alpha;"
        ),
        "{e}"
    );
    let o = &dry(&store, &rows).overlaps[0];
    assert!(
        o.missing_shown[0].ends_with("(2026-10-05, -10.00 EUR, Laden Alpha)"),
        "{:?}",
        o.missing_shown
    );
    assert_eq!(live(&store), 5);
    // In euros nothing of this is said, in the text or the JSON.
    let mut flipped = profile(false, "Lastschrift");
    flipped.amount.sign = SignConvention::PositiveIsDebit;
    let o = &dry(&store, &export(&flipped, &refs(&five_october()))).overlaps[0];
    assert!(
        o.sentence().contains(
            "3 rows of the file match nothing; the file and the store read this range differently (check the sign, the date format and the payee column of the profile); stored against file: 2026-10-05 -10.00 Laden Alpha | line 3 2026-10-05 10.00 Laden Alpha;"
        ),
        "{}",
        o.sentence()
    );
    assert!(o.missing_shown[0].ends_with("(2026-10-05, -10.00, Laden Alpha)"));
    let json = serde_json::to_string(o).unwrap();
    assert!(!json.contains("currenc") && !json.contains("EUR"), "{json}");
}

/// Two forms of one dollar payment, named with their currency once the
/// account holds euros too.
#[test]
fn a_twin_names_its_currency_on_an_account_with_several() {
    let mut store = Store::open_in_memory().unwrap();
    let mut p = profile(false, "Lastschrift");
    p.currency = "USD".into();
    let row = |on: &str, amount: &str, name: &str| line(on, on, amount, name, "Karte", None);
    let first = [
        row("01.11.2026", "-5,00", "Kiosk"),
        row("05.11.2026", "-12,34", "Shop"),
    ];
    store
        .import(&export(&p, &refs(&first)), "1.csv", "t1")
        .unwrap();
    let second = [
        first[0].clone(),
        row("08.11.2026", "-12,34", "Shop"),
        row("10.11.2026", "-7,00", "Laden"),
    ];
    let rows = export(&p, &refs(&second));
    store.import(&rows, "2.csv", "t2").unwrap();
    let held = store.held().unwrap()[0].id;
    store.accept_held(held, "t3").unwrap();
    store.import(&rows, "2.csv", "t4").unwrap();
    let said = |store: &Store| store.status().unwrap().twins[0].sentence();
    assert!(said(&store).contains("(2026-11-05, -12.34, Shop)"));
    euro_rents(&mut store, 9..=9, "30.09.2026");
    let s = said(&store);
    assert!(
        s.contains("(2026-11-05, -12.34 USD, Shop)")
            && s.contains("(2026-11-08, -12.34 USD, Shop)"),
        "{s}"
    );
}

/// The data of an account ended in July, with one dollar booking in June:
/// nothing in any currency exists after July, and that comes first.
#[test]
fn an_account_with_dollars_whose_data_ended_is_stale() {
    let mut euro = Store::open_in_memory().unwrap();
    euro_rents(&mut euro, 1..=7, "31.07.2026");
    let mut store = Store::open_in_memory().unwrap();
    euro_rents(&mut store, 1..=7, "31.07.2026");
    dollar_row(&mut store, "12.06.2026", "-80,00", "Example Hotel", "t");
    let (a, plain) = (assessed(&store), assessed(&euro));
    assert_eq!(
        november_rent(&a),
        "cannot be checked: account ending 7890 has data only up to 2026-07-31"
    );
    assert_eq!(a.findings.len(), 1, "{:#?}", a.findings);
    assert_eq!(a.findings[0].kind, crate::FindingKind::StaleAccount);
    // As for an account in euros only, and no word of the currencies.
    assert_eq!(a.findings, plain.findings);
    assert_eq!(a.horizon, plain.horizon);
}

/// The line under the findings speaks of the currencies only when a payment
/// cannot be checked because of them; the status always does.
#[test]
fn the_currencies_are_said_only_when_a_payment_cannot_be_checked() {
    let mut store = Store::open_in_memory().unwrap();
    euro_rents(&mut store, 3..=11, "30.11.2026");
    dollar_row(&mut store, "12.10.2026", "-80,00", "Example Hotel", "t");
    let a = assessed(&store);
    assert_eq!(november_rent(&a), "paid");
    assert!(a.findings.is_empty(), "{:#?}", a.findings);
    assert_eq!(a.horizon.line(), None);
    assert!(a.horizon.several_currencies.is_empty());
    assert!(store.status().unwrap().accounts[0].currency_note.is_some());
}

/// [`profile`] reading amounts in `currency` of as many digits.
fn profile_in(currency: &str, digits: u8) -> Profile {
    let mut p = profile(false, "Lastschrift");
    p.currency = currency.into();
    p.amount.minor_digits = digits;
    p
}

/// A bank's euro and dollar files look alike: the euro file read with the
/// dollar profile is refused on an account that holds both, however little
/// the dollar bookings leave to compare.
#[test]
fn a_file_read_in_the_other_currency_of_the_account_is_refused() {
    let (euro, dollar) = (profile_in("EUR", 2), profile_in("USD", 2));
    let mut store = Store::open_in_memory().unwrap();
    let october = export(&euro, &refs(&five_october()));
    store.import(&october, "okt.csv", "t1").unwrap();
    dollar_row(&mut store, "12.10.2026", "-80,00", "Example Hotel", "t2");
    let wrong = export(&dollar, &refs(&five_october()));
    let said = "5 rows of the file equal stored bookings in EUR, the file is read as USD: either the profile or the stored bookings have the wrong currency, or both are real (a monthly fee, for example)";
    let e = store.import(&wrong, "usd.csv", "t3").unwrap_err();
    assert!(e.to_string().contains(said), "{e}");
    assert_eq!((live(&store), store.imports().unwrap().len()), (6, 2));
    assert!(dry(&store, &wrong).refusals[0].ends_with(said));
    // Only the person overrides it, and is shown the euro bookings. What is
    // stored in the file's currency then counts as its own.
    let laden = id_of(&store, "2026-10-05", -1000);
    let r = store
        .import_file_accepting_mismatch(&wrong, "usd.csv", "0", None, "t4", None)
        .unwrap();
    assert_eq!((r.imported, r.mismatch_accepted), (5, true));
    let notes = r.notes().join("\n");
    assert!(notes.contains("accepted by the person"), "{notes}");
    let check = "check the currency: these stored bookings in EUR equal rows of the file now stored in USD; the person checks which currency is right: ";
    let told = notes.lines().find(|n| n.starts_with(check)).unwrap();
    assert!(told.contains(&laden), "{told}");
    assert!(!notes.contains("without a matching row"), "{notes}");
    for rows in [&wrong, &october] {
        assert_eq!(store.import(rows, "again.csv", "t5").unwrap().imported, 0);
    }
    // The other way round it is the stored bookings that are wrong.
    let mut store = Store::open_in_memory().unwrap();
    store.import(&wrong, "usd.csv", "t1").unwrap();
    let e = store.import(&october, "okt.csv", "t2").unwrap_err();
    let said = "in USD, the file is read as EUR: either the profile or the stored bookings have";
    assert!(e.to_string().contains(said), "{e}");
}

/// One fee a month stands in both currencies: a quarter of dollars has
/// more rows of its own and goes in, and so does the next one.
#[test]
fn a_quarter_with_the_fees_of_the_other_currency_goes_in() {
    let (euro, dollar) = (profile_in("EUR", 2), profile_in("USD", 2));
    let quarter = |months: [u8; 3], name: &str, amount: &str, days: u8| {
        let row = |on: &str, amount: &str, name: &str| line(on, on, amount, name, "Karte", None);
        let mut lines = Vec::new();
        for (i, m) in months.iter().enumerate() {
            for d in 1..=days + u8::from(i == 0) {
                lines.push(row(&format!("{:02}.{m:02}.2026", 2 * d), amount, name));
            }
            lines.push(row(&format!("28.{m:02}.2026"), "-1,00", "Beispielbank"));
        }
        lines
    };
    let mut store = Store::open_in_memory().unwrap();
    dollar_row(&mut store, "12.01.2026", "-80,00", "Example Hotel", "t");
    for months in [[4, 5, 6], [7, 8, 9]] {
        let euros = quarter(months, "Laden Alpha", "-10,00", 8);
        store
            .import(&export(&euro, &refs(&euros)), "eur.csv", "t")
            .unwrap();
        let dollars = export(
            &dollar,
            &refs(&quarter(months, "Example Hotel", "-80,00", 8)),
        );
        assert_eq!(dollars.len(), 28);
        let r = store.import(&dollars, "usd.csv", "t").unwrap();
        assert_eq!(r.imported, 28);
    }
}

/// Euro statements of August and November whose balances do not close over
/// the two months between them, with a dollar booking: that nothing covers
/// September and October is true in every currency, and is said.
#[test]
fn a_gap_is_said_on_an_account_with_two_currencies() {
    let mut said = Vec::new();
    for dollars in [false, true] {
        let mut store = Store::open_in_memory().unwrap();
        euro_rents(&mut store, 3..=7, "31.07.2026");
        for (from, to, day) in [
            ("2026-08-01", "2026-08-31", "2026-08-02"),
            ("2026-11-01", "2026-11-30", "2026-11-02"),
        ] {
            let rent = (day, None, -112_000, "Vermietung Seeblick GbR");
            let text = statement(from, to, true, "booking_date", &[rent]);
            store.write_statement(&draft(&text), None, "t").unwrap();
        }
        if dollars {
            dollar_row(&mut store, "12.08.2026", "-80,00", "Example Hotel", "t");
        }
        let a = assessed(&store);
        let line = a.horizon.line().unwrap();
        assert!(line.contains("2026-09-01 to 2026-10-31 (gap)"), "{line}");
        let october = Date::parse_iso("2026-10-02").unwrap();
        let rent = a.series.iter().find_map(|s| s.payment(october)).unwrap();
        assert!(
            rent.reads()
                .starts_with("cannot be checked: no source covers account"),
            "{}",
            rent.reads()
        );
        said.push((line, rent.reads(), a.findings));
    }
    assert_eq!(said[0], said[1]);
}

/// What may stand in both currencies: one fee of a day, the fees of an
/// export that continues its own currency, and minor units that are not the
/// same money.
#[test]
fn equal_rows_in_two_currencies_are_no_wrong_profile_by_themselves() {
    let (euro, dollar) = (profile_in("EUR", 2), profile_in("USD", 2));
    let row = |on: &str, amount: &str, name: &str| line(on, on, amount, name, "Karte", None);
    let fee = |on: &str| row(on, "-1,00", "Beispielbank");
    let mut euros = vec![fee("30.09.2026"), row("05.10.2026", "-10,00", "Laden")];
    let mut dollars = vec![fee("30.09.2026"), row("06.10.2026", "-80,00", "Hotel")];
    let mut store = Store::open_in_memory().unwrap();
    let next = [("31.10.2026", 2), ("30.11.2026", 1), ("31.12.2026", 1)];
    for (month, new) in next {
        if month != "31.10.2026" {
            euros.push(fee(month));
            dollars.push(fee(month));
        }
        for (p, rows) in [(&euro, &euros), (&dollar, &dollars)] {
            let r = store.import(&export(p, &refs(rows)), month, month).unwrap();
            assert_eq!(r.imported, new, "{month} {}", p.currency);
            assert!(!r.overlaps[0].disagrees());
        }
    }
    // Two rows of the euro account, read as dollars and as yen.
    let two = |a: &str, b: &str| [row("05.10.2026", a, "Laden"), row("10.10.2026", b, "Bar")];
    let mut store = Store::open_in_memory().unwrap();
    let rows = export(&euro, &refs(&two("-10,00", "-20,00")));
    store.import(&rows, "eur.csv", "t1").unwrap();
    assert_eq!(store.import(&rows, "eur.csv", "t2").unwrap().imported, 0);
    let json = serde_json::to_string(&dry(&store, &rows).overlaps).unwrap();
    assert!(!json.contains("currenc"), "{json}");
    let rows = export(&dollar, &refs(&two("-10,00", "-20,00")));
    assert!(store.import(&rows, "usd.csv", "t3").is_err());
    let rows = export(&profile_in("JPY", 0), &refs(&two("-1.000", "-2.000")));
    assert_eq!(rows[0].amount_minor, -1000);
    assert_eq!(store.import(&rows, "jpy.csv", "t4").unwrap().imported, 2);
}
