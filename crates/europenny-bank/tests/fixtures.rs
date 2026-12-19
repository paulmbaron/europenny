//! Imports the synthetic Musterbank West fixtures and checks the acceptance cases from
//! `docs/ARCHITECTURE.md` (1: skipped manual rent, 2: trial price rolling
//! over, 5: count and sum of bookings to a lessor).

use std::path::PathBuf;

use europenny_bank::{
    Cadence, CounterpartyQuery, Date, Direction, FindingKind, FindingsConfig, Profile, SeriesClass,
    Severity, Store, Transaction, counterparty_report, detect_series, findings, parse_csv,
};

const EXPORT_A: &str = "musterbank-west-2025-10-to-2026-08.csv";
const EXPORT_B: &str = "musterbank-west-2026-07-to-2026-11.csv";

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/bank")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn date(s: &str) -> Date {
    Date::parse_iso(s).unwrap()
}

fn loaded() -> (Store, Vec<Transaction>) {
    let profile = Profile::from_toml_str(
        &String::from_utf8(fixture("profiles/musterbank-west.toml")).unwrap(),
    )
    .unwrap();
    let mut store = Store::open_in_memory().unwrap();
    for name in [EXPORT_A, EXPORT_B] {
        let rows = parse_csv(&fixture(name), &profile).unwrap();
        store.import(&rows, name, "2026-12-04T08:00:00Z").unwrap();
    }
    let txns = store.transactions(None, None).unwrap();
    (store, txns)
}

#[test]
fn overlapping_exports_import_without_duplicates() {
    let profile = Profile::from_toml_str(
        &String::from_utf8(fixture("profiles/musterbank-west.toml")).unwrap(),
    )
    .unwrap();
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .import(
            &parse_csv(&fixture(EXPORT_A), &profile).unwrap(),
            EXPORT_A,
            "t1",
        )
        .unwrap();
    assert_eq!(
        (a.rows_read, a.imported, a.skipped_duplicates),
        (191, 191, 0)
    );
    assert_eq!(a.first_date, Some(date("2025-10-01")));
    assert_eq!(a.last_date, Some(date("2026-08-31")));

    let b = store
        .import(
            &parse_csv(&fixture(EXPORT_B), &profile).unwrap(),
            EXPORT_B,
            "t2",
        )
        .unwrap();
    assert_eq!(
        (b.rows_read, b.imported, b.skipped_duplicates),
        (90, 52, 38)
    );
    assert_eq!(store.count().unwrap(), 243);

    // Importing both again adds nothing.
    for name in [EXPORT_A, EXPORT_B] {
        let again = store
            .import(&parse_csv(&fixture(name), &profile).unwrap(), name, "t3")
            .unwrap();
        assert_eq!(again.imported, 0, "{name}");
    }

    // The transfer sent twice on one day is kept twice.
    let txns = store.transactions(None, None).unwrap();
    let twice = txns
        .iter()
        .filter(|t| t.payee == "Tilda Beispiel" && t.booking_date == date("2026-07-15"))
        .count();
    assert_eq!(twice, 2);
}

#[test]
fn recurring_series_from_fixtures() {
    let (_, txns) = loaded();
    let detection = detect_series(&txns);
    let mut names: Vec<&str> = detection
        .series
        .iter()
        .map(|s| s.counterparty.as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "Beispiel Auto Leasing GmbH",
            "Beispiel Fitness GmbH",
            "Beispielblatt Verlag GmbH",
            "Funknetz Beispiel GmbH",
            "Musterwerk Technik GmbH",
            "Stadtwerke Musterstadt",
            "Streamflix Digital Ltd",
            "Tilda Beispiel",
            "Vermietung Lindenhof GbR",
            "Wolkenspeicher Beispiel UG",
        ]
    );
    assert!(
        detection
            .series
            .iter()
            .all(|s| s.cadence == Cadence::Monthly && s.class == SeriesClass::Obligation)
    );
    let power = detection
        .series
        .iter()
        .find(|s| s.counterparty == "Stadtwerke Musterstadt")
        .unwrap();
    assert_eq!(
        power.count, 14,
        "the annual bill is not part of the instalments"
    );
    assert_eq!(power.typical_amount_minor, -8_600);

    // The yearly premium has two bookings: a candidate, not a series.
    assert_eq!(detection.candidates.len(), 1);
    assert_eq!(
        detection.candidates[0].counterparty,
        "Beispiel Versicherung AG"
    );
    assert_eq!(detection.candidates[0].cadence, Cadence::Yearly);
}

#[test]
fn acceptance_1_skipped_rent_is_reported() {
    let (_, txns) = loaded();
    let cfg = FindingsConfig::default();

    // Four weeks after the skipped due date.
    let now = findings(&txns, date("2026-09-29"), &cfg);
    let rent: Vec<_> = now
        .iter()
        .filter(|f| f.counterparty == "Vermietung Lindenhof GbR")
        .collect();
    assert_eq!(rent.len(), 1, "{now:#?}");
    assert_eq!(rent[0].kind, FindingKind::MissingPayment);
    assert_eq!(rent[0].severity, Severity::Alert);
    assert_eq!(rent[0].expected_date, Some(date("2026-09-02")));
    assert_eq!(rent[0].amounts_minor, [-115_000]);

    // After the rent was paid again on 2026-10-02, the gap stays a current
    // warning for 60 days with the same id. Nothing made it up: a rent still
    // owed stays a current warning, saying so.
    let later = findings(&txns, date("2026-11-20"), &cfg);
    let gap: Vec<_> = later
        .iter()
        .filter(|f| f.counterparty == "Vermietung Lindenhof GbR")
        .collect();
    assert_eq!(gap.len(), 1, "{later:#?}");
    assert_eq!(gap[0].kind, FindingKind::MissingPayment);
    assert_eq!(gap[0].severity, Severity::Warning);
    assert_eq!(gap[0].expected_date, Some(date("2026-09-02")));
    assert!(gap[0].is_default_visible());
    assert_eq!(gap[0].id, rent[0].id);

    let december = findings(&txns, date("2026-12-04"), &cfg);
    let old = december
        .iter()
        .find(|f| f.counterparty == "Vermietung Lindenhof GbR")
        .unwrap();
    assert!(!old.historic && old.is_default_visible());
    assert_eq!(old.severity, Severity::Warning);
    assert_eq!(old.id, rent[0].id);
    assert!(
        old.message
            .ends_with("No catch-up payment followed: check whether it is still owed."),
        "{}",
        old.message
    );
}

#[test]
fn acceptance_2_trial_rolling_into_full_price() {
    let (_, txns) = loaded();
    let list = findings(&txns, date("2026-12-04"), &FindingsConfig::default());
    let change: Vec<_> = list
        .iter()
        .filter(|f| f.kind == FindingKind::AmountChange && f.is_default_visible())
        .collect();
    assert_eq!(change.len(), 1, "{list:#?}");
    assert_eq!(change[0].counterparty, "Streamflix Digital Ltd");
    assert_eq!(change[0].old_amount_minor, Some(-100));
    assert_eq!(change[0].new_amount_minor, Some(-3_499));
    assert_eq!(change[0].dates, [date("2026-10-12")]);
}

#[test]
fn all_findings_as_of_december() {
    let (_, txns) = loaded();
    let list = findings(&txns, date("2026-12-04"), &FindingsConfig::default());
    // The default output: only what is current.
    let shown: Vec<(FindingKind, Severity, &str)> = list
        .iter()
        .filter(|f| f.is_default_visible())
        .map(|f| (f.kind, f.severity, f.counterparty.as_str()))
        .collect();
    assert_eq!(
        shown,
        [
            // Skipped months that nothing made up stay current: the rent
            // still owed as a warning, the lease rate as info.
            (
                FindingKind::MissingPayment,
                Severity::Warning,
                "Vermietung Lindenhof GbR"
            ),
            (
                FindingKind::AmountChange,
                Severity::Warning,
                "Streamflix Digital Ltd"
            ),
            (
                FindingKind::MissingPayment,
                Severity::Info,
                "Beispiel Auto Leasing GmbH"
            ),
            (
                FindingKind::NewSeries,
                Severity::Info,
                "Wolkenspeicher Beispiel UG"
            ),
        ]
    );
    // Everything, history included.
    let mut got: Vec<(FindingKind, Severity, &str)> = list
        .iter()
        .map(|f| (f.kind, f.severity, f.counterparty.as_str()))
        .collect();
    got.sort();
    assert_eq!(
        got,
        [
            (
                FindingKind::MissingPayment,
                Severity::Info,
                "Beispiel Auto Leasing GmbH"
            ),
            (
                FindingKind::MissingPayment,
                Severity::Warning,
                "Vermietung Lindenhof GbR"
            ),
            (
                FindingKind::StoppedSeries,
                Severity::Warning,
                "Beispielblatt Verlag GmbH"
            ),
            (
                FindingKind::AmountChange,
                Severity::Warning,
                "Stadtwerke Musterstadt"
            ),
            (
                FindingKind::AmountChange,
                Severity::Warning,
                "Streamflix Digital Ltd"
            ),
            (
                FindingKind::NewSeries,
                Severity::Info,
                "Wolkenspeicher Beispiel UG"
            ),
            (
                FindingKind::DuplicatePayment,
                Severity::Warning,
                "Tilda Beispiel"
            ),
        ]
    );
    // No false alarm on the variable salary, ever.
    assert!(
        list.iter()
            .all(|f| f.counterparty != "Musterwerk Technik GmbH")
    );
}

#[test]
fn acceptance_5_bookings_to_the_lessor() {
    let (store, txns) = loaded();
    let query = CounterpartyQuery {
        text: "Beispiel Auto Leasing".to_string(),
        from: None,
        to: None,
        include_purpose: false,
    };
    let report = counterparty_report(&txns, &query);
    let debits = report.total(Direction::Debit, "EUR").unwrap();
    assert_eq!(debits.count, 13);
    assert_eq!(debits.sum_minor, -406_185);
    assert!(report.total(Direction::Credit, "EUR").is_none());

    // Same question for one year, by IBAN, through the store's date filter.
    let year = CounterpartyQuery {
        text: "DE00 3333 0000 0000 0000 33".to_string(),
        from: Some(date("2026-01-01")),
        to: Some(date("2026-12-31")),
        include_purpose: false,
    };
    let in_range = store.transactions(year.from, year.to).unwrap();
    let report = counterparty_report(&in_range, &year);
    let debits = report.total(Direction::Debit, "EUR").unwrap();
    assert_eq!((debits.count, debits.sum_minor), (10, -312_450));
}
