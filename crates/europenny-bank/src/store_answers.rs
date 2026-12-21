//! The person's answers to findings, through the store: each test asserts
//! the store, the text and the JSON. Invented accounts and payees, stores
//! in memory.

use super::*;
use crate::answers::FindingState;
use crate::assess::{Assessment, PaymentState, assess};
use crate::csv_import::parse_csv;
use crate::findings::{FindingKind, FindingsConfig};

/// The joint account the rent is paid from.
const JOINT: &str = "DE00100000000000000011";
/// The main account, imported up to date.
const MAIN: &str = "DE00100000000000000022";

fn profile() -> Profile {
    Profile::from_toml_str(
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
"Dauerauftrag" = "standing_order"
"#,
    )
    .unwrap()
}

/// An export without balances: rows (ISO date, amount, payee, kind label,
/// account).
fn export(rows: &[(String, &str, &str, &str, &str)]) -> Vec<ParsedRow> {
    let mut s = String::from("Buchung;Betrag;Name;Art;Konto\n");
    for (date, amount, name, kind, account) in rows {
        let d = Date::parse_iso(date).unwrap();
        s.push_str(&format!(
            "{:02}.{:02}.{};{amount};{name};{kind};{account}\n",
            d.day(),
            d.month(),
            d.year()
        ));
    }
    parse_csv(s.as_bytes(), &profile()).unwrap()
}

fn import(store: &mut Store, rows: &[(String, &str, &str, &str, &str)], file: &str) {
    store
        .import_with_profile(&export(rows), file, Some(&profile()), "t")
        .unwrap();
}

/// Rent by standing order from the joint account on the 1st, January to
/// September 2026, the joint account exported to 2026-09-30; the main
/// account exported to 2026-11-16.
fn store_with_a_lagging_joint_account() -> Store {
    let mut store = Store::open_in_memory().unwrap();
    let mut joint: Vec<(String, &str, &str, &str, &str)> = (1..=9)
        .map(|m| {
            (
                format!("2026-{m:02}-01"),
                "-950,00",
                "Vermietung Beispielhof",
                "Dauerauftrag",
                JOINT,
            )
        })
        .collect();
    joint.push(("2026-09-30".into(), "-5,00", "Kiosk", "Lastschrift", JOINT));
    import(&mut store, &joint, "joint.csv");
    let main: Vec<(String, &str, &str, &str, &str)> =
        ["2026-09-01", "2026-10-01", "2026-11-14", "2026-11-16"]
            .iter()
            .map(|d| (d.to_string(), "-5,00", "Kiosk", "Lastschrift", MAIN))
            .collect();
    import(&mut store, &main, "main.csv");
    store
}

/// The joint account from 2026-09-30 (a whole day now) to November: no
/// rent.
fn joint_autumn(store: &mut Store) {
    let rows: Vec<(String, &str, &str, &str, &str)> =
        ["2026-09-30", "2026-10-05", "2026-11-16", "2026-11-17"]
            .iter()
            .map(|d| (d.to_string(), "-6,00", "Kiosk", "Lastschrift", JOINT))
            .collect();
    import(store, &rows, "joint-autumn.csv");
}

fn assessed(store: &Store, as_of: &str) -> Assessment {
    let txns = store.transactions(None, None).unwrap();
    let detection = crate::detect_series(&txns);
    assess(
        &txns,
        &detection,
        Date::parse_iso(as_of).unwrap(),
        &FindingsConfig::default(),
        Some(&store.coverage_view().unwrap()),
        &store.answers().unwrap(),
    )
}

fn of_kind(a: &Assessment, kind: FindingKind) -> Vec<Finding> {
    a.findings
        .iter()
        .filter(|f| f.kind == kind)
        .cloned()
        .collect()
}

/// Acceptance: an uncertain warning (payments that cannot be checked)
/// answered `seen` before the import that confirms them opens again as
/// the stopped series it turned out to be, saying what changed.
#[test]
fn an_uncertain_warning_seen_before_the_confirming_import_opens_again() {
    let mut store = store_with_a_lagging_joint_account();
    let a = assessed(&store, "2026-11-17");
    let stale = of_kind(&a, FindingKind::StaleAccount);
    assert_eq!(stale.len(), 1, "{:#?}", a.findings);
    assert!(
        !a.findings
            .iter()
            .any(|f| f.kind == FindingKind::StoppedSeries)
    );
    let answer = store
        .answer(&stale[0], FindingState::Seen, None, "2026-11-17T09:00:00Z")
        .unwrap();
    assert_eq!(answer.payments.len(), 2, "{answer:?}");
    // Store: the answer with its snapshot.
    let stored = store.answers().unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].state, FindingState::Seen);
    assert_eq!(stored[0].kind, "stale_account");
    // Seen: still shown, no longer new.
    let a = assessed(&store, "2026-11-17");
    let seen = &of_kind(&a, FindingKind::StaleAccount)[0];
    assert_eq!(seen.state, FindingState::Seen);
    assert!(seen.is_default_visible() && !seen.is_new());
    // The confirming import: the joint account reaches November, no rent.
    joint_autumn(&mut store);
    let a = assessed(&store, "2026-11-18");
    assert!(of_kind(&a, FindingKind::StaleAccount).is_empty());
    let stopped = of_kind(&a, FindingKind::StoppedSeries);
    assert_eq!(stopped.len(), 1, "{:#?}", a.findings);
    let f = &stopped[0];
    assert_eq!(f.state, FindingState::Open);
    assert!(f.is_new());
    assert_eq!(
        f.changed.as_deref(),
        Some("was a payment that could not be checked (answered seen on 2026-11-17); now stopped")
    );
    let json = serde_json::to_value(f).unwrap();
    assert_eq!(json["state"], "open");
    assert_eq!(
        json["changed"],
        "was a payment that could not be checked (answered seen on 2026-11-17); now stopped"
    );
}

/// Acceptance: two gaps of a series, the newer answered: the older one is
/// not hidden by it, it becomes the current gap.
#[test]
fn two_gaps_with_the_newer_answered_leave_the_older_open() {
    let mut store = Store::open_in_memory().unwrap();
    let rows: Vec<(String, &str, &str, &str, &str)> = (1..=11)
        .filter(|m| *m != 2 && *m != 9)
        .map(|m| {
            (
                format!("2026-{m:02}-02"),
                "-950,00",
                "Vermietung Beispielhof",
                "Dauerauftrag",
                MAIN,
            )
        })
        .chain(std::iter::once((
            "2026-11-20".to_string(),
            "-5,00",
            "Kiosk",
            "Lastschrift",
            MAIN,
        )))
        .collect();
    import(&mut store, &rows, "main.csv");
    let gaps = |a: &Assessment| -> Vec<(String, FindingState, bool)> {
        of_kind(a, FindingKind::MissingPayment)
            .iter()
            .map(|f| {
                (
                    f.expected_date.unwrap().to_string(),
                    f.state,
                    f.is_default_visible(),
                )
            })
            .collect()
    };
    let a = assessed(&store, "2026-11-20");
    let mut before = gaps(&a);
    before.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        before,
        [
            ("2026-02-02".to_string(), FindingState::Open, false),
            ("2026-09-02".to_string(), FindingState::Open, true),
        ],
        "{:#?}",
        a.findings
    );
    let newer = of_kind(&a, FindingKind::MissingPayment)
        .into_iter()
        .find(|f| f.expected_date == Date::parse_iso("2026-09-02").ok())
        .unwrap();
    store
        .answer(
            &newer,
            FindingState::Explained,
            Some("paid in cash to the landlord"),
            "2026-11-20T10:00:00Z",
        )
        .unwrap();
    assert_eq!(store.answers().unwrap()[0].finding_id, newer.id);
    let a = assessed(&store, "2026-11-20");
    let mut after = gaps(&a);
    after.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        after,
        [
            ("2026-02-02".to_string(), FindingState::Open, true),
            ("2026-09-02".to_string(), FindingState::Explained, false),
        ]
    );
    let older = a
        .findings
        .iter()
        .find(|f| f.expected_date == Date::parse_iso("2026-02-02").ok())
        .unwrap();
    assert!(!older.historic);
    assert!(
        older.message.contains("expected around 2026-02-02"),
        "{}",
        older.message
    );
    let json = serde_json::to_value(&a.findings).unwrap();
    let states: Vec<&str> = json
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["kind"] == "missing_payment")
        .map(|f| f["state"].as_str().unwrap())
        .collect();
    assert!(states.contains(&"open") && states.contains(&"explained"));
}

/// Acceptance: a stale account answered "will import later". `explained`
/// closes this occurrence; the next expected date is judged afresh and
/// opens it again, naming the new payment.
#[test]
fn a_stale_account_explained_closes_the_occurrence_and_the_next_date_is_judged_afresh() {
    let mut store = store_with_a_lagging_joint_account();
    let a = assessed(&store, "2026-11-17");
    let stale = of_kind(&a, FindingKind::StaleAccount).remove(0);
    store
        .answer(
            &stale,
            FindingState::Explained,
            Some("will import later"),
            "2026-11-17T09:00:00Z",
        )
        .unwrap();
    let stored = store.answers().unwrap();
    assert_eq!(stored[0].words.as_deref(), Some("will import later"));
    let a = assessed(&store, "2026-11-17");
    let f = &of_kind(&a, FindingKind::StaleAccount)[0];
    assert_eq!(f.state, FindingState::Explained);
    assert!(!f.is_default_visible());
    let answered = f.answered.as_ref().unwrap();
    assert_eq!(answered.words.as_deref(), Some("will import later"));
    // Still nothing reported missing: the payments cannot be checked.
    let rent = &a.series[0];
    assert!(
        rent.expected
            .iter()
            .filter(|p| p.expected_date >= Date::parse_iso("2026-10-01").unwrap())
            .all(|p| matches!(
                p.state,
                PaymentState::CannotBeChecked | PaymentState::Upcoming
            ))
    );
    // December: the main account reaches it, the joint account still ends
    // in September. The December rent is a new payment: open again.
    let main: Vec<(String, &str, &str, &str, &str)> = ["2026-12-14", "2026-12-16"]
        .iter()
        .map(|d| (d.to_string(), "-5,00", "Kiosk", "Lastschrift", MAIN))
        .collect();
    import(&mut store, &main, "main-dec.csv");
    let a = assessed(&store, "2026-12-17");
    let f = &of_kind(&a, FindingKind::StaleAccount)[0];
    assert_eq!(f.id, stale.id);
    assert_eq!(f.state, FindingState::Open);
    assert!(f.is_new());
    assert_eq!(
        f.changed.as_deref(),
        Some(
            "open again: 1 more expected payment since the answer (2026-12-01) (answered explained on 2026-11-17)"
        )
    );
    let json = serde_json::to_value(f).unwrap();
    assert_eq!(json["state"], "open");
    assert_eq!(json["answered"]["state"], "explained");
    assert_eq!(json["answered"]["words"], "will import later");
}

/// Booking ids: shown as ten hex digits and the ordinal, resolved from the
/// full id, the shown form or a unique prefix, everywhere the store takes
/// one.
#[test]
fn booking_ids_are_shown_short_and_resolved_from_any_unique_prefix() {
    let mut store = store_with_a_lagging_joint_account();
    let ids = store.booking_ids().unwrap();
    let shown = store.short_booking_ids().unwrap();
    let id = ids[0].clone();
    let short = shown[&id].clone();
    assert!(short.len() >= 12 && id.starts_with(&short[..10]), "{short}");
    assert!(short.ends_with(&id[id.rfind('-').unwrap()..]), "{short}");
    assert_eq!(store.resolve_booking(&short).unwrap(), id);
    assert_eq!(store.resolve_booking(&id[..8]).unwrap(), id);
    assert_eq!(store.resolve_booking(&id).unwrap(), id);
    // Only a marked id the store holds is shortened.
    let text = format!("retired {} (purpose {id})", crate::ids::mark(&id));
    assert_eq!(
        store.shorten_ids(&text).unwrap(),
        format!("retired {short} (purpose {id})")
    );
    // The store's own commands take the shown form.
    assert!(store.booking(&short).unwrap().is_some());
    let r = store.retire(&short, "twice in the export", "t").unwrap();
    assert_eq!(r.id, id);
    store.restore(&id[..9]).unwrap();
    assert!(store.booking("ffffffff").unwrap().is_none());
    assert!(
        store
            .resolve_booking("ab")
            .unwrap_err()
            .to_string()
            .contains("too short")
    );
}

/// Rent of 950,00 by standing order on the 2nd of each month of `months`
/// (2026), on the main account.
fn rent(
    months: &[u32],
) -> Vec<(
    String,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
)> {
    months
        .iter()
        .map(|m| {
            (
                format!("2026-{m:02}-02"),
                "-950,00",
                "Vermietung Beispielhof",
                "Dauerauftrag",
                MAIN,
            )
        })
        .collect()
}

/// A kiosk booking on the main account on `day`: the data reaches it.
fn kiosk(
    day: &str,
) -> (
    String,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
) {
    (day.to_string(), "-5,00", "Kiosk", "Lastschrift", MAIN)
}

/// Reviewer's case (item 2): `not_applicable` on a duplicate closes that
/// duplicate only. A later missed rent is still reported missing.
#[test]
fn not_applicable_on_a_duplicate_closes_only_the_duplicate() {
    let mut store = Store::open_in_memory().unwrap();
    let mut rows = rent(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 11]);
    rows.push(rent(&[3]).remove(0));
    rows.push(kiosk("2026-11-20"));
    import(&mut store, &rows, "main.csv");
    let a = assessed(&store, "2026-11-20");
    let dup = of_kind(&a, FindingKind::DuplicatePayment).remove(0);
    store
        .answer(
            &dup,
            FindingState::NotApplicable,
            None,
            "2026-04-10T09:00:00Z",
        )
        .unwrap();
    let a = assessed(&store, "2026-11-20");
    assert_eq!(
        of_kind(&a, FindingKind::DuplicatePayment)[0].state,
        FindingState::NotApplicable
    );
    let october = a.series[0]
        .payment(Date::parse_iso("2026-10-02").unwrap())
        .unwrap();
    assert_eq!(october.state, PaymentState::Missing, "{october:?}");
    let gap = of_kind(&a, FindingKind::MissingPayment).remove(0);
    assert_eq!(gap.state, FindingState::Open);
    assert!(gap.is_new());
    assert!(
        gap.message.contains("expected around 2026-10-02"),
        "{}",
        gap.message
    );
    let json = serde_json::to_value(&a.findings).unwrap();
    assert!(
        json.as_array()
            .unwrap()
            .iter()
            .any(|f| f["kind"] == "missing_payment" && f["state"] == "open")
    );
}

/// Reviewer's case (item 3): a stale account answered with skip_once or
/// not_applicable is refused, pointing to the closed statement and to
/// importing; seen and explained change neither the horizon line nor any
/// payment.
#[test]
fn a_stale_account_takes_only_seen_or_explained_and_keeps_the_horizon() {
    let store = store_with_a_lagging_joint_account();
    let before = assessed(&store, "2026-11-17");
    let stale = of_kind(&before, FindingKind::StaleAccount).remove(0);
    for st in [FindingState::SkipOnce, FindingState::NotApplicable] {
        let e = store
            .answer(&stale, st, Some("moved banks"), "2026-11-17T09:00:00Z")
            .unwrap_err()
            .to_string();
        assert!(e.contains("takes only seen or explained"), "{e}");
        assert!(e.contains("bank close-account"), "{e}");
        assert!(e.contains("import a newer export"), "{e}");
    }
    assert!(store.answers().unwrap().is_empty());
    let line = before.horizon.line().unwrap();
    assert!(
        line.contains("2 payments expected since then cannot be checked"),
        "{line}"
    );
    let states = |a: &Assessment| -> Vec<(Date, PaymentState)> {
        a.series[0]
            .expected
            .iter()
            .map(|p| (p.expected_date, p.state))
            .collect()
    };
    for (st, words) in [
        (FindingState::Seen, None),
        (FindingState::Explained, Some("will import later")),
    ] {
        store
            .answer(&stale, st, words, "2026-11-17T09:00:00Z")
            .unwrap();
        let after = assessed(&store, "2026-11-17");
        assert_eq!(after.horizon, before.horizon);
        assert_eq!(after.horizon.line().as_deref(), Some(line.as_str()));
        assert_eq!(states(&after), states(&before));
        let json = serde_json::to_value(&after).unwrap();
        assert_eq!(json["horizon"]["unchecked_count"], 2);
    }
}

/// Reviewer's case (item 5): the rent set not applicable after it stopped
/// comes back. The answer is lifted from the first booking after it: the
/// series is judged from that booking on, and one finding says so.
#[test]
fn a_payment_after_not_applicable_lifts_it() {
    let mut store = Store::open_in_memory().unwrap();
    let mut rows = rent(&[1, 2, 3, 4, 5, 6]);
    rows.push(kiosk("2026-08-20"));
    import(&mut store, &rows, "main.csv");
    let a = assessed(&store, "2026-08-20");
    let stopped = of_kind(&a, FindingKind::StoppedSeries)
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("{:#?}", a.findings));
    store
        .answer(
            &stopped,
            FindingState::NotApplicable,
            None,
            "2026-08-20T09:00:00Z",
        )
        .unwrap();
    let a = assessed(&store, "2026-08-20");
    assert!(
        of_kind(&a, FindingKind::StoppedSeries)
            .iter()
            .all(|f| f.state == FindingState::NotApplicable)
    );
    assert_eq!(a.series[0].next().unwrap().state, PaymentState::NotExpected);
    // The rent comes back in September: one finding says so.
    let mut later = rent(&[9, 10]);
    later.push(kiosk("2026-10-20"));
    import(&mut store, &later, "main-oct.csv");
    let a = assessed(&store, "2026-10-20");
    let again: Vec<&Finding> = a
        .findings
        .iter()
        .filter(|f| f.message.contains("judged again"))
        .collect();
    assert_eq!(again.len(), 1, "{:#?}", a.findings);
    assert_eq!(
        again[0].message,
        "Vermietung Beispielhof: judged again: a payment arrived after you set it not applicable on 2026-08-20 (booked on 2026-09-02); payments from it on are expected again."
    );
    assert!(again[0].is_default_visible() && again[0].is_new());
    // November is not paid.
    import(
        &mut store,
        &[kiosk("2026-10-20"), kiosk("2026-11-20")],
        "main-nov.csv",
    );
    let a = assessed(&store, "2026-11-20");
    let rent = a
        .series
        .iter()
        .find(|s| s.counterparty == "Vermietung Beispielhof")
        .unwrap();
    let state = |d: &str| {
        rent.payment(Date::parse_iso(d).unwrap())
            .map(|p| p.state)
            .unwrap()
    };
    // Before the booking: still not expected, as answered.
    assert_eq!(state("2026-07-02"), PaymentState::NotExpected);
    assert_eq!(state("2026-09-02"), PaymentState::Paid);
    assert_eq!(state("2026-11-02"), PaymentState::Missing);
    // Said once: the same finding, past its window now.
    let again: Vec<&Finding> = a
        .findings
        .iter()
        .filter(|f| f.message.contains("judged again"))
        .collect();
    assert_eq!(again.len(), 1, "{:#?}", a.findings);
    // The November gap is reported, not hidden by the lifted answer.
    assert!(
        a.findings.iter().any(|f| f.is_default_visible()
            && f.kind == FindingKind::MissingPayment
            && f.state == FindingState::Open),
        "{:#?}",
        a.findings
    );
    let json = serde_json::to_value(&a).unwrap();
    assert!(
        json["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["message"].as_str().unwrap().contains("judged again"))
    );
}

/// Item 11: the migration notice is recorded as shown only when a writing
/// open finds the store already upgraded; a read-only open never records it.
#[test]
fn the_migration_notice_is_recorded_by_the_next_writing_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bank.db");
    let store = Store::open(&path).unwrap();
    assert!(!store.migration_notice_shown().unwrap());
    store
        .conn
        .execute(
            "INSERT INTO finding_answers (finding_key, finding_id, state, words, answered_at, migrated)
             VALUES ('k', 'k', 'seen', NULL, '2026-11-01T08:00:00Z', 1)",
            [],
        )
        .unwrap();
    drop(store);
    let read = Store::open_read_only(&path).unwrap().unwrap();
    assert!(!read.migration_notice_shown().unwrap());
    drop(read);
    assert!(
        Store::open(&path)
            .unwrap()
            .migration_notice_shown()
            .unwrap()
    );
}

/// The June rent the person waived and two July transfers: the second July
/// transfer pays no waived slot, so it is a duplicate. Assessed after the
/// July import, by store.
fn waived_june_then_july(answer_first: bool) -> (Store, Assessment) {
    let mut store = Store::open_in_memory().unwrap();
    let june = Date::parse_iso("2026-06-02").unwrap();
    let mut first = rent(&[1, 2, 3, 4, 5]);
    first.push(kiosk("2026-06-20"));
    let mut july = rent(&[7]);
    july.push((
        "2026-07-03".into(),
        "-950,00",
        "Vermietung Beispielhof",
        "Dauerauftrag",
        MAIN,
    ));
    july.push(kiosk("2026-07-20"));
    let skip = |store: &Store, as_of: &str| {
        let a = assessed(store, as_of);
        let f = a
            .findings
            .iter()
            .find(|f| f.expected_date == Some(june) && f.payments.len() == 1)
            .cloned()
            .unwrap_or_else(|| panic!("no finding for June: {:#?}", a.findings));
        store
            .answer(&f, FindingState::SkipOnce, None, "2026-07-21T09:00:00Z")
            .unwrap();
        f.id
    };
    if answer_first {
        import(&mut store, &first, "june.csv");
        skip(&store, "2026-06-20");
        import(&mut store, &july, "july.csv");
    } else {
        first.extend(july);
        import(&mut store, &first, "all.csv");
        skip(&store, "2026-07-20");
    }
    let a = assessed(&store, "2026-07-20");
    (store, a)
}

/// Fault E: a waived payment takes no booking in the allocation; the extra
/// July transfer is a duplicate, whichever came first, the answer or the
/// import, and removing the answer gives the catch-up back.
#[test]
fn a_waived_payment_does_not_swallow_a_later_duplicate() {
    let june = Date::parse_iso("2026-06-02").unwrap();
    let mut seen = Vec::new();
    for answer_first in [true, false] {
        let (store, a) = waived_june_then_july(answer_first);
        let rent = &a.series[0];
        assert_eq!(
            rent.payment(june).map(|p| p.state),
            Some(PaymentState::NotExpected),
            "{rent:#?}"
        );
        assert!(rent.allocation.is_empty(), "{:#?}", rent.allocation);
        let dups = of_kind(&a, FindingKind::DuplicatePayment);
        assert_eq!(dups.len(), 1, "{:#?}", a.findings);
        assert_eq!(dups[0].state, FindingState::Open);
        assert_eq!(dups[0].dates.len(), 2);
        assert!(
            !a.findings
                .iter()
                .any(|f| f.message.contains("is counted for it")),
            "{:#?}",
            a.findings
        );
        seen.push((
            rent.expected.clone(),
            dups.iter().map(|f| f.id.clone()).collect::<Vec<_>>(),
        ));
        // Removed again: the extra July transfer pays June once more.
        let answered = store.answers().unwrap();
        store.unanswer(&answered[0].finding_id).unwrap();
        let b = assessed(&store, "2026-07-20");
        assert_eq!(
            b.series[0].payment(june).map(|p| p.state),
            Some(PaymentState::Paid)
        );
        assert_eq!(b.series[0].allocation.len(), 1);
        assert!(of_kind(&b, FindingKind::DuplicatePayment).is_empty());
    }
    assert_eq!(seen[0], seen[1], "the same whichever came first");
}
