//! A deterministic synthetic bank history for golden and timing tests:
//! about 2,200 bookings over 34 months (2024-02 to 2026-11) with 40
//! recurring streams and the messy cases detection has to cope with: amount
//! changes, payment-day moves, skipped and duplicate payments, a returned
//! debit, stopped and new series, two contracts at one insurer, names that
//! differ only in a number or a legal form, a debt collector quoting another
//! company's customer number, weekly card habits and random shopping.
//!
//! Every name, IBAN and amount is invented. Shared by path with other
//! crates' tests, so it uses only the public API of europenny-bank.

#![allow(dead_code)]

use europenny_bank::{Date, ParsedRow, TxKind, days_in_month};

/// First month of the history.
const START_YEAR: i32 = 2024;
const START_MONTH0: i64 = 1; // February, 0-based
/// Number of months.
pub const MONTHS: i64 = 34;

/// Small deterministic generator (xorshift64*).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in `lo..=hi`.
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        let span = u64::try_from(hi - lo + 1).unwrap();
        lo + i64::try_from(self.next() % span).unwrap()
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

/// `(year, month)` of month `m` of the history.
fn ym(m: i64) -> (i32, u8) {
    let abs = i64::from(START_YEAR) * 12 + START_MONTH0 + m;
    (
        i32::try_from(abs.div_euclid(12)).unwrap(),
        u8::try_from(abs.rem_euclid(12) + 1).unwrap(),
    )
}

/// Day `d` of month `m`, clamped to the month's length.
fn on(m: i64, d: u8) -> Date {
    let (y, mo) = ym(m);
    Date::new(y, mo, d.min(days_in_month(y, mo))).unwrap()
}

/// Day `d` of month `m`, moved off a weekend.
fn biz(m: i64, d: u8) -> Date {
    on(m, d).next_business_day()
}

fn iban(n: u32) -> String {
    format!("DE00{n:018}")
}

fn label(kind: TxKind) -> &'static str {
    match kind {
        TxKind::DirectDebit => "SEPA-Lastschrift",
        TxKind::Transfer => "SEPA-Überweisung",
        TxKind::StandingOrder => "Dauerauftrag",
        TxKind::Card => "Kartenzahlung",
        TxKind::Cash => "Bargeldabhebung",
        TxKind::Credit => "Gutschrift",
        TxKind::Refund => "Rückerstattung",
        TxKind::Interest => "Zinszahlung",
        TxKind::ReturnedDebit => "Lastschriftrückgabe",
        _ => "Sonstige Buchung",
    }
}

struct Out {
    rows: Vec<ParsedRow>,
}

impl Out {
    fn push(
        &mut self,
        date: Date,
        amount_minor: i64,
        payee: &str,
        iban: Option<&str>,
        purpose: &str,
        kind: TxKind,
    ) {
        let line = u64::try_from(self.rows.len()).unwrap() + 2;
        let raw = format!(
            "{date};{amount_minor};{payee};{};{purpose};{}",
            iban.unwrap_or(""),
            label(kind)
        );
        self.rows.push(ParsedRow {
            line,
            account: "1234567890".into(),
            account_name: Some("Girokonto".into()),
            booking_date: date,
            amount_minor,
            currency: "EUR".into(),
            payee: payee.into(),
            iban: iban.map(str::to_string),
            purpose: (!purpose.is_empty()).then(|| purpose.to_string()),
            kind,
            kind_raw: Some(label(kind).into()),
            category: None,
            subcategory: None,
            card_time: None,
            balance_minor: None,
            value_date: None,
            bank_id: None,
            raw,
        });
    }
}

fn mm_yyyy(m: i64) -> String {
    let (y, mo) = ym(m);
    format!("{mo:02}/{y}")
}

/// The whole history, oldest first.
pub fn history() -> Vec<ParsedRow> {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut o = Out { rows: Vec::new() };
    let dd = TxKind::DirectDebit;
    let card = TxKind::Card;
    let tr = TxKind::Transfer;

    for m in 0..MONTHS {
        let (_, month) = ym(m);
        let mmyy = mm_yyyy(m);

        // 1. Rent by standing order, raised in month 20, skipped in month 28.
        if m != 28 {
            let rent = if m < 20 { -120_000 } else { -125_000 };
            o.push(
                biz(m, 1),
                rent,
                "Vermietung Musterhaus GbR",
                Some(&iban(1)),
                "Miete Whg 3 OG links",
                TxKind::StandingOrder,
            );
        }
        // 2. Salary, varying a little.
        o.push(
            biz(m, 27),
            310_000 + rng.range(-5_000, 5_000),
            "Beispielwerk AG",
            Some(&iban(2)),
            &format!("Lohn/Gehalt {mmyy}"),
            TxKind::Credit,
        );
        // 3. Electricity advance, raised in month 15.
        o.push(
            biz(m, 15),
            if m < 15 { -7_800 } else { -8_600 },
            "Stadtwerke Beispielstadt",
            Some(&iban(3)),
            "Abschlag Strom Vertragskonto 400123456",
            dd,
        );
        // 4. Mobile contract with a customer number in the purpose.
        o.push(
            biz(m, 3),
            -2_999,
            "Funkbeispiel GmbH",
            Some(&iban(4)),
            &format!("Rechnung {mmyy} Kundennr. 12345678"),
            dd,
        );
        // 5. Gym, payment day moves from the 1st to the 15th in month 22.
        o.push(
            biz(m, if m < 22 { 1 } else { 15 }),
            -4_490,
            "Fitbeispiel GmbH",
            Some(&iban(5)),
            "Mitgliedsbeitrag",
            dd,
        );
        // 6. Streaming trial at 1.00, then 13.99.
        if m >= 10 {
            o.push(
                on(m, 9),
                if m == 10 { -100 } else { -1_399 },
                "Streambeispiel Ltd",
                None,
                "Streambeispiel Abo",
                card,
            );
        }
        // 7 and 8. Two contracts at one insurer, one IBAN, refs in the purpose.
        o.push(
            biz(m, 1),
            -1_250,
            "Beispiel Versicherung AG",
            Some(&iban(7)),
            &format!("Beitrag Vertrag HV-1001 {mmyy}"),
            dd,
        );
        o.push(
            biz(m, 1),
            -3_800,
            "Beispiel Versicherung AG",
            Some(&iban(7)),
            &format!("Beitrag Vertrag KFZ-2002 {mmyy}"),
            dd,
        );
        // 9. Yearly liability insurance in March.
        if month == 3 {
            o.push(
                biz(m, 1),
                -8_920,
                "Beispiel Haftpflicht VVaG",
                Some(&iban(9)),
                "Jahresbeitrag Haftpflicht",
                dd,
            );
        }
        // 10. Quarterly broadcasting fee.
        if matches!(month, 2 | 5 | 8 | 11) {
            o.push(
                biz(m, 15),
                -5_508,
                "Rundfunk Beispielservice",
                Some(&iban(10)),
                "Rundfunkbeitrag Beitragsnr. 998877665",
                dd,
            );
        }
        // 12. Newspaper, stopped after month 24.
        if m <= 24 {
            o.push(
                biz(m, 5),
                -990,
                "Beispielblatt Zeitung",
                Some(&iban(12)),
                "Abo Beispielblatt",
                dd,
            );
        }
        // 13. Cloud storage, new in month 30.
        if m >= 30 {
            o.push(
                on(m, 20),
                -299,
                "Wolke Beispiel UG",
                None,
                "Wolke Beispiel Speicher",
                card,
            );
        }
        // 14. Delivery subscription, charged twice in month 29.
        o.push(
            biz(m, 10),
            -799,
            "Lieferabo GmbH",
            Some(&iban(14)),
            "Lieferabo Monatsbeitrag",
            dd,
        );
        if m == 29 {
            o.push(
                on(m, 18),
                -799,
                "Lieferabo GmbH",
                Some(&iban(14)),
                "Lieferabo Monatsbeitrag",
                dd,
            );
        }
        // 15. Gas, a returned debit in month 27.
        o.push(
            biz(m, 20),
            -4_500,
            "Gas Beispiel GmbH",
            Some(&iban(15)),
            "Abschlag Gas",
            dd,
        );
        if m == 27 {
            o.push(
                on(m, 24),
                4_500,
                "Gas Beispiel GmbH",
                Some(&iban(15)),
                "Rueckgabe Lastschrift",
                TxKind::ReturnedDebit,
            );
        }
        // 16. A transfer on a different day each month.
        o.push(
            on(m, u8::try_from(rng.range(1, 28)).unwrap()),
            -15_000,
            "Tilda Muster",
            Some(&iban(16)),
            "Taschengeld",
            tr,
        );
        // 17. Child benefit.
        o.push(
            biz(m, 10),
            25_000,
            "Familienkasse Beispiel",
            Some(&iban(17)),
            "Kindergeld",
            TxKind::Credit,
        );
        // 18. Car lease from month 4.
        if m >= 4 {
            o.push(
                biz(m, 1),
                -31_245,
                "Autohaus Leasing Beispiel GmbH",
                Some(&iban(18)),
                &format!("Leasingrate Vertrag LV-9911/2233 {mmyy}"),
                dd,
            );
        }
        // 19. A debt collector quoting the mobile customer number.
        if (31..=33).contains(&m) {
            o.push(
                biz(m, 12),
                -5_000,
                "Inkasso Beispiel GmbH",
                Some(&iban(19)),
                "Forderung Kundennr. 12345678 Funkbeispiel",
                dd,
            );
        }
        // 20. Loan rate at the month's end.
        o.push(
            on(m, 30),
            -23_000,
            "Beispielbank Kredit",
            Some(&iban(20)),
            "Rate Darlehen 7781234",
            dd,
        );
        // 21 and 22. Two car parks that differ only in a number.
        o.push(
            on(m, 2),
            -6_000,
            "Parkhaus 1 Beispielstadt",
            None,
            "Dauerparker",
            card,
        );
        o.push(
            on(m, 2),
            -4_500,
            "Parkhaus 2 Beispielstadt",
            None,
            "Dauerparker",
            card,
        );
        // 23. Half-yearly club fee.
        if matches!(month, 1 | 7) {
            o.push(
                biz(m, 15),
                -6_000,
                "Sportverein Beispiel e.V.",
                Some(&iban(23)),
                "Halbjahresbeitrag",
                dd,
            );
        }
        // 24. Bi-monthly savings plan.
        if month % 2 == 1 {
            o.push(
                biz(m, 1),
                -5_000,
                "Bausparkasse Beispiel",
                Some(&iban(24)),
                "Sparrate Vertrag 55667788",
                dd,
            );
        }
        // 25. Childcare, raised twice.
        let kita = match m {
            0..12 => -32_000,
            12..24 => -34_000,
            _ => -36_000,
        };
        o.push(
            biz(m, 5),
            kita,
            "Kita Beispiel",
            Some(&iban(25)),
            "Elternbeitrag",
            tr,
        );
        // 26. Dental insurance, payment day moves from the 1st to the 20th.
        o.push(
            biz(m, if m < 17 { 1 } else { 20 }),
            -1_840,
            "Zahnzusatz Beispiel AG",
            Some(&iban(26)),
            "Beitrag Zahnzusatz",
            dd,
        );
        // 27. Music school, no lesson fee in August.
        if month != 8 {
            o.push(
                biz(m, 1),
                -7_500,
                "Musikschule Beispiel",
                Some(&iban(27)),
                "Unterricht",
                tr,
            );
        }
        // 28. Yearly vehicle tax in June.
        if month == 6 {
            o.push(
                biz(m, 10),
                -14_600,
                "Hauptzollamt Beispiel",
                Some(&iban(28)),
                "Kfz-Steuer B-XY 123",
                dd,
            );
        }
        // 29. Fuel, twice a month, variable.
        for _ in 0..2 {
            o.push(
                on(m, u8::try_from(rng.range(1, 28)).unwrap()),
                -rng.range(4_000, 8_000),
                "Tankstelle Beispiel",
                None,
                "",
                card,
            );
        }
        // 31. Music streaming, price up in month 26.
        o.push(
            on(m, 22),
            if m < 26 { -1_099 } else { -1_199 },
            "Klangbeispiel AB",
            None,
            "Klangbeispiel Premium",
            card,
        );
        // 32. Quarterly magazine, stopped after month 21.
        if m <= 21 && matches!(month, 3 | 6 | 9 | 12) {
            o.push(
                biz(m, 7),
                -2_400,
                "Zeitschrift Beispiel Verlag",
                Some(&iban(32)),
                "Quartalsabo",
                dd,
            );
        }
        // 33. Owners' association fee.
        o.push(
            biz(m, 3),
            -21_000,
            "Hausverwaltung Beispiel GmbH",
            Some(&iban(33)),
            "Hausgeld Whg 3",
            dd,
        );
        // 34. Subtenant paying in from month 6 to month 20.
        if (6..=20).contains(&m) {
            o.push(
                biz(m, 2),
                30_000,
                "Untermieter Beispiel",
                Some(&iban(34)),
                "Miete Zimmer",
                TxKind::Credit,
            );
        }
        // 35. Library card once a year in September.
        if month == 9 {
            o.push(
                on(m, 12),
                -2_500,
                "Stadtbibliothek Beispiel",
                None,
                "Jahresgebuehr",
                card,
            );
        }
        // 36. Second cloud storage, 1.99 then 2.99.
        o.push(
            on(m, 14),
            if m < 18 { -199 } else { -299 },
            "Cloudspeicher Zwei Ltd",
            None,
            "Speicherplan",
            card,
        );
        // 38. Interest, quarterly, small and variable.
        if matches!(month, 3 | 6 | 9 | 12) {
            o.push(
                on(m, 30),
                rng.range(80, 160),
                "Beispielbank",
                None,
                "Zinsen",
                TxKind::Interest,
            );
        }
        // 39. A club fee under a label the profile does not know.
        o.push(
            biz(m, 8),
            -1_500,
            "Kleingartenverein Beispiel",
            Some(&iban(39)),
            "Vereinsbeitrag",
            TxKind::Other,
        );
        // Cash twice a month, a refund now and then.
        for _ in 0..2 {
            o.push(
                on(m, u8::try_from(rng.range(1, 28)).unwrap()),
                -rng.range(2, 10) * 1_000,
                "Geldautomat Beispielbank",
                None,
                "",
                TxKind::Cash,
            );
        }
        if rng.chance(30) {
            o.push(
                on(m, u8::try_from(rng.range(1, 28)).unwrap()),
                rng.range(500, 6_000),
                "Versandhaus Beispiel",
                None,
                "Erstattung",
                TxKind::Refund,
            );
        }
        // Random shopping.
        const SHOPS: [&str; 24] = [
            "Supermarkt Beispiel",
            "Drogerie Muster",
            "Baeckerei Beispiel GmbH",
            "Baeckerei Beispiel KG",
            "Versandhaus Beispiel",
            "Buchladen Beispiel",
            "Apotheke am Markt",
            "Baumarkt Beispiel",
            "Kino Beispielstadt",
            "Restaurant Beispiel",
            "Cafe Muster",
            "Elektro Beispiel",
            "Moebelhaus Beispiel",
            "Schuhhaus Muster",
            "Bistro 7 Beispielstadt",
            "Bistro 9 Beispielstadt",
            "Optiker Beispiel",
            "Blumen Muster",
            "Getraenke Beispiel",
            "Spielwaren Beispiel",
            "Tierbedarf Muster",
            "Bahn Beispiel",
            "Museum Beispielstadt",
            "Eisdiele Muster",
        ];
        for _ in 0..21 {
            let shop = SHOPS[usize::try_from(rng.range(0, 23)).unwrap()];
            o.push(
                on(m, u8::try_from(rng.range(1, 28)).unwrap()),
                -rng.range(150, 12_000),
                shop,
                None,
                "",
                card,
            );
        }
    }

    // Weekly streams over the whole history.
    let first = on(0, 1);
    let last = on(MONTHS - 1, 30);
    let mut d = first;
    let mut week = 0i64;
    while d <= last {
        match d.weekday() {
            // 11. Farm shop every Saturday, variable, a few weeks missed.
            5 if !rng.chance(8) => o.push(
                d,
                -rng.range(1_200, 2_500),
                "Hofladen Gemuese",
                None,
                "",
                card,
            ),
            // 40. Pocket money every Friday by transfer.
            4 => {
                o.push(
                    d,
                    -2_000,
                    "Kind Beispiel",
                    Some(&iban(40)),
                    "Wochengeld",
                    tr,
                );
                week += 1;
                // 37. Swimming course every other Friday for a while.
                if week % 2 == 0 && week < 60 {
                    o.push(d, -900, "Schwimmbad Beispiel", None, "Kurs", card);
                }
            }
            // 30. Lunch on most Wednesdays, variable.
            2 if rng.chance(85) => o.push(
                d,
                -rng.range(700, 1_400),
                "Kantine Beispielwerk",
                None,
                "",
                card,
            ),
            _ => {}
        }
        d = d.add_days(1);
    }

    o.rows.sort_by_key(|r| r.booking_date);
    for (i, r) in o.rows.iter_mut().enumerate() {
        r.line = u64::try_from(i).unwrap() + 2;
    }
    o.rows
}
