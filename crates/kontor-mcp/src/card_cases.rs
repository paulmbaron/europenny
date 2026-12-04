//! Synthetic cases for the bank cross-check, one per way it can go wrong:
//! a subject card, bookings and the refs of other subjects. All names,
//! numbers and IBANs are invented.

use chrono::NaiveDate;
use kontor_bank::{Date, Transaction, TxKind, normalize_payee};
use kontor_facts::{CardFact, CardRef, Level, SheetRef, Side, Status, SubjectCard, Value};

/// One case.
pub struct Case {
    pub name: &'static str,
    pub card: SubjectCard,
    pub txns: Vec<Transaction>,
    /// Refs of other subjects: `(subject, key, value)`.
    pub others: Vec<(String, String, String)>,
    pub as_of: NaiveDate,
}

pub fn as_of() -> NaiveDate {
    kontor_facts::parse_iso_date("2026-12-04").unwrap()
}

/// A booking.
pub fn booking(
    date: &str,
    amount: i64,
    payee: &str,
    iban: Option<&str>,
    purpose: &str,
    kind: TxKind,
) -> Transaction {
    Transaction {
        id: format!("{payee}|{date}|{amount}|{purpose}"),
        account: "1234567890".into(),
        account_name: None,
        booking_date: Date::parse_iso(date).unwrap(),
        amount_minor: amount,
        currency: "EUR".into(),
        payee: payee.into(),
        payee_norm: normalize_payee(payee),
        iban: iban.map(str::to_string),
        purpose: Some(purpose.into()),
        kind,
        category: None,
        subcategory: None,
        card_time: None,
        source_file: "cases.csv".into(),
        imported_at: "2026-12-01T07:00:00Z".into(),
        raw_row: String::new(),
    }
}

/// Monthly direct debits on `day` of the months `first..first + n`
/// (`first` as `YYYY-MM`), all with the same amount.
pub fn monthly(
    first: &str,
    n: u32,
    day: u32,
    amount: i64,
    payee: &str,
    iban: &str,
    purpose: &str,
) -> Vec<Transaction> {
    let (y, m) = first.split_once('-').unwrap();
    let (y, m): (i32, u32) = (y.parse().unwrap(), m.parse().unwrap());
    (0..n)
        .map(|i| {
            let idx = m - 1 + i;
            let date = format!("{}-{:02}-{day:02}", y + (idx / 12) as i32, idx % 12 + 1);
            booking(
                &date,
                amount,
                payee,
                Some(iban),
                purpose,
                TxKind::DirectDebit,
            )
        })
        .collect()
}

pub fn fact(key: &str, value: &str, unit: &str) -> CardFact {
    CardFact {
        key: key.into(),
        value: Value::Number(value.parse().unwrap()),
        unit: Some(unit.into()),
        level: Level::Document,
        note: None,
        sheet: "2026-01-05-case-sheet".into(),
        doc_date: kontor_facts::parse_iso_date("2026-01-05"),
        reviewed: true,
        status: Some(Status::Open),
        disputed: false,
        competing: vec![],
        newer_unknown: None,
    }
}

pub fn card(
    subject: &str,
    counterparty: &str,
    refs: &[(&str, &str)],
    facts: Vec<CardFact>,
) -> SubjectCard {
    SubjectCard {
        subject: subject.into(),
        counterparties: vec![counterparty.into()],
        facts,
        refs: refs
            .iter()
            .map(|(k, v)| CardRef {
                key: (*k).into(),
                value: (*v).into(),
                sheet: "2026-01-05-case-sheet".into(),
            })
            .collect(),
        open_deadlines: vec![],
        sheets: vec![SheetRef {
            id: "2026-01-05-case-sheet".into(),
            title: "Case".into(),
            doc_type: None,
            doc_date: kontor_facts::parse_iso_date("2026-01-05"),
            status: Some(Status::Open),
            reviewed: true,
        }],
        conflicts: vec![],
        issues: vec![],
    }
}

fn case(
    name: &'static str,
    card: SubjectCard,
    txns: Vec<Transaction>,
    others: &[(&str, &str, &str)],
) -> Case {
    Case {
        name,
        card,
        txns,
        others: others
            .iter()
            .map(|(s, k, v)| ((*s).into(), (*k).into(), (*v).into()))
            .collect(),
        as_of: as_of(),
    }
}

const STROM_IBAN: &str = "DE00500000000000000001";

/// A1: seven bookings at 50.00, then 55.00 last month. `fact_value` is the
/// card's advance.
pub fn amount_changed(fact_value: &str) -> Case {
    let mut txns = monthly(
        "2026-04",
        7,
        5,
        -5_000,
        "Beispiel Strom GmbH",
        STROM_IBAN,
        "Abschlag Strom",
    );
    txns.extend(monthly(
        "2026-11",
        1,
        5,
        -5_500,
        "Beispiel Strom GmbH",
        STROM_IBAN,
        "Abschlag Strom",
    ));
    case(
        "A1 amount changed",
        card(
            "power",
            "Beispiel Strom GmbH",
            &[],
            vec![fact("monthly_advance", fact_value, "EUR")],
        ),
        txns,
        &[],
    )
}

const VERS_IBAN: &str = "DE00700000000000000007";

fn two_policies() -> Vec<Transaction> {
    let mut txns = monthly(
        "2026-01",
        11,
        1,
        -1_250,
        "Beispiel Versicherung AG",
        VERS_IBAN,
        "Beitrag Vertrag HV-1001",
    );
    txns.extend(monthly(
        "2026-01",
        11,
        1,
        -3_800,
        "Beispiel Versicherung AG",
        VERS_IBAN,
        "Beitrag Vertrag KFZ-2002",
    ));
    txns
}

/// A2: two policies at one insurer; the card's ref is in one purpose and
/// the other subject's ref in the other.
pub fn two_policies_by_ref() -> Case {
    case(
        "A2 two policies, refs decide",
        card(
            "household-hv1001",
            "Beispiel Versicherung AG",
            &[("policy_no", "HV-1001")],
            vec![fact("monthly_premium", "12.50", "EUR")],
        ),
        two_policies(),
        &[("car-kfz2002", "policy_no", "KFZ-2002")],
    )
}

/// A2: the same, but the card has no ref that appears in a purpose.
pub fn two_policies_no_ref() -> Case {
    case(
        "A2 two policies, no ref",
        card(
            "household",
            "Beispiel Versicherung AG",
            &[("policy_no", "77-HR-5")],
            vec![fact("monthly_premium", "12.50", "EUR")],
        ),
        two_policies(),
        &[],
    )
}

/// A3: car parks that differ only in a number.
pub fn number_in_name() -> Case {
    case(
        "A3 number in name",
        card(
            "parking-1",
            "Parkhaus 1 Beispielstadt",
            &[],
            vec![fact("monthly_fee", "60.00", "EUR")],
        ),
        monthly(
            "2026-03",
            9,
            2,
            -4_500,
            "Parkhaus 2 Beispielstadt",
            "DE00210000000000000002",
            "Dauerparker",
        ),
        &[],
    )
}

/// A3: the same name with another legal form.
pub fn legal_form() -> Case {
    case(
        "A3 legal form",
        card(
            "gym-ag",
            "Beispiel Sport AG",
            &[],
            vec![fact("monthly_fee", "39.00", "EUR")],
        ),
        monthly(
            "2026-03",
            9,
            1,
            -2_900,
            "Beispiel Sport GmbH",
            "DE00220000000000000002",
            "Mitgliedsbeitrag",
        ),
        &[],
    )
}

const FUNK_IBAN: &str = "DE00400000000000000004";

/// A4: a debt collector quoting the mobile customer number.
pub fn debt_collector() -> Case {
    let mut txns = monthly(
        "2026-01",
        11,
        3,
        -2_999,
        "Funkbeispiel GmbH",
        FUNK_IBAN,
        "Rechnung Kundennr. 12345678",
    );
    txns.extend(monthly(
        "2026-09",
        3,
        12,
        -5_000,
        "Inkasso Beispiel GmbH",
        "DE00190000000000000019",
        "Forderung Kundennr. 12345678 Funkbeispiel",
    ));
    case(
        "A4 debt collector",
        card(
            "mobile-12345678",
            "Funkbeispiel GmbH",
            &[("customer_no", "12345678")],
            vec![fact("monthly_fee", "29.99", "EUR")],
        ),
        txns,
        &[],
    )
}

const LEASE_IBAN: &str = "DE00180000000000000018";

fn lease_txns(amount: i64) -> Vec<Transaction> {
    monthly(
        "2026-02",
        10,
        1,
        amount,
        "Autohaus Beispiel GmbH",
        LEASE_IBAN,
        "Leasingrate",
    )
}

/// A5: a net rate against gross bookings.
pub fn net_fact() -> Case {
    case(
        "A5 net fact",
        card(
            "lease-net",
            "Autohaus Beispiel GmbH",
            &[],
            vec![fact("monthly_rate_net", "100.00", "EUR")],
        ),
        lease_txns(-11_900),
        &[],
    )
}

/// A5: a gross rate: compared.
pub fn gross_fact() -> Case {
    case(
        "A5 gross fact",
        card(
            "lease-gross",
            "Autohaus Beispiel GmbH",
            &[],
            vec![fact("monthly_rate_gross", "119.00", "EUR")],
        ),
        lease_txns(-11_900),
        &[],
    )
}

/// A5: a yearly premium (said in the note) against a monthly series.
pub fn yearly_fact() -> Case {
    let mut premium = fact("premium", "600.00", "EUR");
    premium.note = Some("per year".into());
    case(
        "A5 yearly fact",
        card("liability-y", "Autohaus Beispiel GmbH", &[], vec![premium]),
        lease_txns(-5_000),
        &[],
    )
}

/// A5: a fee in another currency.
pub fn other_currency() -> Case {
    case(
        "A5 currency",
        card(
            "lease-usd",
            "Autohaus Beispiel GmbH",
            &[],
            vec![fact("monthly_rate", "119.00", "USD")],
        ),
        lease_txns(-11_900),
        &[],
    )
}

/// A6: a series that stopped in May.
pub fn lapsed() -> Case {
    case(
        "A6 lapsed",
        card(
            "newspaper",
            "Beispielblatt Verlag",
            &[],
            vec![fact("monthly_fee", "9.90", "EUR")],
        ),
        monthly(
            "2025-12",
            6,
            5,
            -990,
            "Beispielblatt Verlag",
            "DE00120000000000000012",
            "Abo",
        ),
        &[],
    )
}

fn rent_txns() -> Vec<Transaction> {
    monthly(
        "2026-01",
        11,
        1,
        -95_000,
        "Vermietung Beispiel GbR",
        "DE00010000000000000001",
        "Miete",
    )
}

/// A7: a German compound key.
pub fn german_key() -> Case {
    case(
        "A7 german key",
        card(
            "rent-de",
            "Vermietung Beispiel GbR",
            &[],
            vec![fact("kaltmiete", "950.00", "EUR")],
        ),
        rent_txns(),
        &[],
    )
}

/// A7: no payment fact at all.
pub fn no_payment_fact() -> Case {
    case(
        "A7 no payment fact",
        card(
            "rent-none",
            "Vermietung Beispiel GbR",
            &[],
            vec![fact("notice_period", "3", "months")],
        ),
        rent_txns(),
        &[],
    )
}

/// A7: a value with three decimals.
pub fn odd_value() -> Case {
    case(
        "A7 three decimals",
        card(
            "rent-odd",
            "Vermietung Beispiel GbR",
            &[],
            vec![fact("monthly_rent", "950.005", "EUR")],
        ),
        rent_txns(),
        &[],
    )
}

/// A8: an estimate that agrees.
pub fn estimate_agrees() -> Case {
    let mut f = fact("monthly_fee", "29.99", "EUR");
    f.level = Level::Estimate;
    f.note = Some("from the last invoice".into());
    case(
        "A8 estimate",
        card("mobile-est", "Funkbeispiel GmbH", &[], vec![f]),
        monthly(
            "2026-01",
            11,
            3,
            -2_999,
            "Funkbeispiel GmbH",
            FUNK_IBAN,
            "Rechnung",
        ),
        &[],
    )
}

/// A8: a disputed rate whose card value agrees.
pub fn disputed_agrees() -> Case {
    let mut f = fact("monthly_rate", "65.00", "EUR");
    f.disputed = true;
    f.competing = vec![Side {
        sheet: "2026-01-02-case-offer".into(),
        value: Value::Number("60.00".parse().unwrap()),
        unit: Some("EUR".into()),
        level: Level::Document,
    }];
    case(
        "A8 disputed",
        card("lease-disp", "Autohaus Beispiel GmbH", &[], vec![f]),
        lease_txns(-6_500),
        &[],
    )
}

/// A8: a fact on an unreviewed sheet.
pub fn unreviewed_agrees() -> Case {
    let mut f = fact("monthly_rate", "119.00", "EUR");
    f.reviewed = false;
    case(
        "A8 unreviewed",
        card("lease-unrev", "Autohaus Beispiel GmbH", &[], vec![f]),
        lease_txns(-11_900),
        &[],
    )
}

/// Every case, in report order.
pub fn all() -> Vec<Case> {
    vec![
        amount_changed("50.00"),
        amount_changed("55.00"),
        two_policies_by_ref(),
        two_policies_no_ref(),
        number_in_name(),
        legal_form(),
        debt_collector(),
        net_fact(),
        gross_fact(),
        yearly_fact(),
        other_currency(),
        lapsed(),
        german_key(),
        no_payment_fact(),
        odd_value(),
        estimate_agrees(),
        disputed_agrees(),
        unreviewed_agrees(),
    ]
}
