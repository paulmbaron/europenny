//! Synthetic cases for the bank cross-check, one per way it can go wrong:
//! a subject card, bookings and the refs of other subjects. All names,
//! numbers and IBANs are invented.

use chrono::NaiveDate;
use europenny_bank::{Date, Transaction, TxKind, normalize_payee};
use europenny_facts::{CardFact, CardRef, Level, SheetRef, Side, Status, SubjectCard, Value};

use crate::card::OtherSubject;

/// One case.
pub struct Case {
    pub name: &'static str,
    pub card: SubjectCard,
    pub txns: Vec<Transaction>,
    /// Refs of other subjects: `(subject, key, value)`.
    pub others: Vec<(String, String, String)>,
    /// Other subjects with their counterparties and payment facts.
    pub subjects: Vec<OtherSubject>,
    pub as_of: NaiveDate,
}

pub fn as_of() -> NaiveDate {
    europenny_facts::parse_iso_date("2026-12-04").unwrap()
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
        also: vec![],
        reads_differently: false,
        key: key.into(),
        written_as: None,
        value: Value::Number(value.parse().unwrap()),
        unit: Some(unit.into()),
        level: Level::Document,
        note: None,
        sheet: "2026-01-05-case-sheet".into(),
        doc_date: europenny_facts::parse_iso_date("2026-01-05"),
        reviewed: true,
        status: Some(Status::Open),
        disputed: false,
        competing: vec![],
        newer_unknown: None,
        scope: europenny_facts::Scope::Subject,
        earlier: vec![],
        same_date: vec![],
        before: vec![],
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
        subject_type: None,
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
            doc_date: europenny_facts::parse_iso_date("2026-01-05"),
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
        subjects: Vec::new(),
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
    // The rent runs on the same account to 2026-11: the bank data reaches
    // past the missed due dates, so the lapse can be told.
    let mut txns = monthly(
        "2025-12",
        6,
        5,
        -990,
        "Beispielblatt Verlag",
        "DE00120000000000000012",
        "Abo",
    );
    txns.extend(rent_txns());
    case(
        "A6 lapsed",
        card(
            "newspaper",
            "Beispielblatt Verlag",
            &[],
            vec![fact("monthly_fee", "9.90", "EUR")],
        ),
        txns,
        &[],
    )
}

/// A6 with the bank data ending with the newspaper's last booking: whether
/// it lapsed cannot be told.
pub fn lapsed_beyond_the_data() -> Case {
    let mut c = lapsed();
    c.name = "A6b data ends";
    c.txns.retain(|t| t.payee == "Beispielblatt Verlag");
    c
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

/// R1: the bank books the lessor under a shortened name; every purpose
/// carries the contract number and the plate.
pub fn ref_linked_lease() -> Case {
    let txns = monthly(
        "2026-04",
        8,
        1,
        -50_000,
        "BW Mitarbeiter Fahrzeuge",
        "DE00300000000000000030",
        "Ref. 5550001111/7654321 RATE XX-A 1234:01.12.2026:500,00",
    );
    case(
        "R1 refs at a shortened payee name",
        card(
            "car-xxa1234",
            "Beispiel-Werke Mitarbeiter-Fahrzeuge Leasing GmbH",
            &[
                ("lastschrift_vertrag", "7654321"),
                ("kennzeichen", "XX-A 1234"),
            ],
            vec![fact("monthly_rate", "500.00", "EUR")],
        ),
        txns,
        &[],
    )
}

/// R1: one short ref at a payee that shares a distinctive name word. With
/// `only_last`, only the latest of the bookings carries the ref; with
/// another `payee`, no name word is shared.
pub fn short_ref(payee: &str, only_last: bool) -> Case {
    let mut txns = monthly(
        "2026-03",
        9,
        2,
        -75_000,
        payee,
        "DE00310000000000000031",
        if only_last { "Miete" } else { "Miete W-0815" },
    );
    if only_last {
        txns.push(booking(
            "2026-12-02",
            -75_000,
            payee,
            Some("DE00310000000000000031"),
            "Miete W-0815",
            TxKind::DirectDebit,
        ));
    }
    case(
        "R1 one short ref",
        card(
            "flat-w0815",
            "Muellerhaus Immobilien GmbH",
            &[("object_no", "W-0815")],
            vec![fact("monthly_rent", "750.00", "EUR")],
        ),
        txns,
        &[],
    )
}

/// R3: the amount changed thirteen months ago. `fact_value` is the card's.
pub fn old_change(fact_value: &str) -> Case {
    let mut txns = monthly(
        "2025-01",
        10,
        3,
        -104_073,
        "Beispiel Wasser GmbH",
        "DE00320000000000000032",
        "Abschlag",
    );
    txns.extend(monthly(
        "2025-11",
        13,
        3,
        -87_413,
        "Beispiel Wasser GmbH",
        "DE00320000000000000032",
        "Abschlag",
    ));
    case(
        "R3 old change",
        card(
            "water",
            "Beispiel Wasser GmbH",
            &[],
            vec![fact("monthly_advance", fact_value, "EUR")],
        ),
        txns,
        &[],
    )
}

/// Another subject for a case.
fn other(subject: &str, counterparty: &str, payments: &[i64]) -> OtherSubject {
    OtherSubject {
        subject: subject.into(),
        counterparties: vec![counterparty.into()],
        ibans: vec![],
        payments: payments.iter().map(|m| (*m, "EUR".to_string())).collect(),
    }
}

/// R4 A: two subjects at one payee, no refs, one series at 30.00. The card
/// of the subject with `fee`.
pub fn two_subjects_one_payee(subject: &str, fee: &str) -> Case {
    let txns = monthly(
        "2026-03",
        9,
        5,
        -3_000,
        "Gamma Telekom GmbH",
        "DE00400000000000000040",
        "Mobilfunk Rechnung",
    );
    let other_key = if subject == "phone-a" {
        "phone-b"
    } else {
        "phone-a"
    };
    let mut c = case(
        "R4 A two subjects at one payee",
        card(
            subject,
            "Gamma Telekom GmbH",
            &[],
            vec![fact("monthly_fee", fee, "EUR")],
        ),
        txns,
        &[],
    );
    c.subjects = vec![other(other_key, "Gamma Telekom GmbH", &[])];
    c
}

/// R4 B: a bank loan whose two refs a related insurer quotes for its
/// separate payment protection product. The bank's own instalments are
/// booked too.
pub fn loan_and_insurer_product() -> Case {
    let mut txns = monthly(
        "2026-03",
        9,
        30,
        -35_000,
        "Beispielbank AG",
        "DE00410000000000000041",
        "Darlehen 8800112233 Rate",
    );
    txns.extend(monthly(
        "2026-03",
        9,
        1,
        -1_990,
        "Beispiel Kreditschutz Versicherung",
        "DE00420000000000000042",
        "Restschuldversicherung Darlehen 8800112233 Kunde 4455667",
    ));
    case(
        "R4 B loan and insurer product",
        card(
            "loan-8800112233",
            "Beispielbank AG",
            &[("loan_no", "8800112233"), ("customer_no", "4455667")],
            vec![fact("monthly_rate", "350.00", "EUR")],
        ),
        txns,
        &[],
    )
}

/// R4 B: a debt collector quoting both refs of the lease from R1.
pub fn collector_with_both_refs() -> Case {
    let mut c = ref_linked_lease();
    c.txns.extend(monthly(
        "2026-08",
        4,
        15,
        -8_500,
        "Inkasso Nord GmbH",
        "DE00430000000000000043",
        "Forderung Vertrag 7654321 Kennz. XX-A 1234",
    ));
    c.name = "R4 B collector quoting both refs";
    c
}

/// R4 C: one booking of 110.00 that carries the refs of two policies at
/// one insurer (80.00 and 30.00). The card of `subject`.
pub fn combined_booking(subject: &str) -> Case {
    let txns = monthly(
        "2026-03",
        9,
        1,
        -11_000,
        "Beispiel Versicherung AG",
        VERS_IBAN,
        "Beitraege HV-1001 HP-2002",
    );
    let (refs, fee, other_key, other_ref, other_fee): (&[(&str, &str)], &str, &str, &str, i64) =
        if subject == "household" {
            (
                &[("policy_no", "HV-1001")],
                "80.00",
                "liability",
                "HP-2002",
                3_000,
            )
        } else {
            (
                &[("policy_no", "HP-2002")],
                "30.00",
                "household",
                "HV-1001",
                8_000,
            )
        };
    let mut c = case(
        "R4 C one booking for two subjects",
        card(
            subject,
            "Beispiel Versicherung AG",
            refs,
            vec![fact("monthly_premium", fee, "EUR")],
        ),
        txns,
        &[(other_key, "policy_no", other_ref)],
    );
    c.subjects = vec![other(other_key, "Beispiel Versicherung AG", &[other_fee])];
    c
}

/// R4 E: the only series at the payee carries another subject's ref.
pub fn series_of_another_subject() -> Case {
    let txns = monthly(
        "2026-03",
        9,
        1,
        -3_800,
        "Beispiel Versicherung AG",
        VERS_IBAN,
        "Beitrag KFZ-2002",
    );
    case(
        "R4 E series of another subject",
        card(
            "household-hv1001",
            "Beispiel Versicherung AG",
            &[("policy_no", "HV-1001")],
            vec![fact("monthly_premium", "12.50", "EUR")],
        ),
        txns,
        &[("car", "policy_no", "KFZ-2002")],
    )
}

/// R4 B: a ref followed by a hyphenated suffix names another number.
pub fn hyphen_suffix() -> Case {
    let txns = monthly(
        "2026-03",
        9,
        2,
        -75_000,
        "MUELLERHAUS HV",
        "DE00310000000000000031",
        "Miete W-0815-02",
    );
    case(
        "R4 B hyphen suffix",
        card(
            "flat-w0815",
            "Muellerhaus Immobilien GmbH",
            &[("object_no", "W-0815")],
            vec![fact("monthly_rent", "750.00", "EUR")],
        ),
        txns,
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
        lapsed_beyond_the_data(),
        german_key(),
        no_payment_fact(),
        odd_value(),
        estimate_agrees(),
        disputed_agrees(),
        unreviewed_agrees(),
        ref_linked_lease(),
        short_ref("MUELLERHAUS HV", false),
        short_ref("Hausverwaltung Nord", false),
        short_ref("MUELLERHAUS HV", true),
        old_change("1040.73"),
        old_change("874.13"),
        two_subjects_one_payee("phone-a", "30.00"),
        two_subjects_one_payee("phone-b", "45.00"),
        loan_and_insurer_product(),
        collector_with_both_refs(),
        combined_booking("household"),
        combined_booking("liability"),
        series_of_another_subject(),
        hyphen_suffix(),
    ]
}
