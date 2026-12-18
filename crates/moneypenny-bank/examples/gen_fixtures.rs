//! Writes the synthetic c24 fixtures in `fixtures/bank/`.
//!
//! Run with `cargo run -p moneypenny-bank --example gen_fixtures -- fixtures/bank`.
//! Everything is invented: the person, the counterparties, the IBANs (all
//! `DE00...`, which fails the IBAN checksum on purpose) and the amounts.
//!
//! The data covers October 2025 to November 2026 for one account:
//! - salary, variable, around the last business day of the month
//! - rent by manual transfer, drifting dates, September 2026 skipped
//! - car lease debit on the 15th, April 2026 not collected by the lessor
//! - a subscription at 1.00 for three months that rolls into 34.99
//! - a yearly liability insurance premium (two bookings)
//! - electricity instalments 78.00, then 86.00, plus one annual bill
//! - mobile phone, gym, a magazine that stops after May 2026
//! - a monthly repayment to a friend, sent twice on 15.07.2026
//! - a cloud subscription that starts in August 2026
//! - card payments at irregular intervals (groceries, bakery, fuel)
//!
//! Two exports: October 2025 to August 2026, and July to November 2026. They
//! overlap by two months, and in the second one the bank re-categorized the
//! gym debits.

use std::fmt::Write as _;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Day(i64);

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn ymd(y: i64, m: i64, d: i64) -> Day {
    Day(days_from_civil(y, m, d))
}

impl Day {
    fn de(self) -> String {
        let (y, m, d) = civil(self.0);
        format!("{d:02}.{m:02}.{y:04}")
    }

    fn weekday(self) -> i64 {
        (self.0 + 3).rem_euclid(7)
    }

    fn business(self) -> Day {
        match self.weekday() {
            5 => Day(self.0 + 2),
            6 => Day(self.0 + 1),
            _ => self,
        }
    }

    fn add(self, n: i64) -> Day {
        Day(self.0 + n)
    }
}

fn amount(minor: i64) -> String {
    let sign = if minor < 0 { "-" } else { "" };
    let a = minor.abs();
    format!("\"{sign}{},{:02} €\"", a / 100, a % 100)
}

fn quoted(s: &str) -> String {
    if s.contains(',') || s.contains('"') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

#[derive(Clone)]
struct Row {
    date: Day,
    seq: u32,
    typ: &'static str,
    card: String,
    amount: i64,
    payee: String,
    iban: String,
    bic: &'static str,
    purpose: String,
    cat: &'static str,
    sub: &'static str,
    short: bool,
}

impl Row {
    fn line(&self, cat_override: Option<&str>) -> String {
        let mut s = format!(
            "{},{},{},{},{},{},{},{},,9876543210,Girokonto,{},{}",
            self.typ,
            self.date.de(),
            self.card,
            amount(self.amount),
            quoted(&self.payee),
            self.iban,
            self.bic,
            quoted(&self.purpose),
            cat_override.unwrap_or(self.cat),
            self.sub
        );
        if !self.short {
            s.push(',');
        }
        s
    }
}

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        let span = u64::try_from(hi - lo + 1).unwrap_or(1);
        lo + i64::try_from(self.next() % span).unwrap_or(0)
    }
}

const LS: &str = "SEPA-Lastschrift";
const UE: &str = "SEPA-Überweisung";
const KZ: &str = "Kartenzahlung";
const BIC: &str = "TESTDEFFXXX";

struct Gen {
    rows: Vec<Row>,
    seq: u32,
}

impl Gen {
    #[allow(clippy::too_many_arguments)]
    fn sepa(
        &mut self,
        date: Day,
        typ: &'static str,
        amount: i64,
        payee: &str,
        iban: &str,
        purpose: String,
        cat: &'static str,
        sub: &'static str,
    ) -> Row {
        self.seq += 1;
        let row = Row {
            date,
            seq: self.seq,
            typ,
            card: String::new(),
            amount,
            payee: payee.into(),
            iban: iban.into(),
            bic: BIC,
            purpose,
            cat,
            sub,
            short: false,
        };
        self.rows.push(row.clone());
        row
    }
}

fn last_business_day(y: i64, m: i64) -> Day {
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    let mut d = ymd(ny, nm, 1).add(-1);
    while d.weekday() >= 5 {
        d = d.add(-1);
    }
    d
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::args()
        .nth(1)
        .ok_or("usage: gen_fixtures <output dir>")?;
    let mut g = Gen {
        rows: Vec::new(),
        seq: 0,
    };
    let months: Vec<(i64, i64)> = (0..14)
        .map(|i| {
            let mi = 2025 * 12 + 9 + i;
            (mi / 12, mi % 12 + 1)
        })
        .collect();

    // Salary, variable.
    let salary = [
        318_412, 331_077, 342_950, 309_833, 314_260, 326_118, 311_904, 329_475, 335_210, 316_688,
        322_041, 308_755, 333_902, 319_367,
    ];
    for (i, ((y, m), pay)) in months.iter().zip(salary).enumerate() {
        let shift = if i % 3 == 2 { -1 } else { 0 };
        g.sepa(
            last_business_day(*y, *m).add(shift),
            UE,
            pay,
            "Musterwerk Technik GmbH",
            "DE00111100000000000011",
            format!("Lohn/Gehalt {m:02}/{y} Personalnr. 4455"),
            "Einkommen",
            "Gehalt",
        );
    }

    // Rent by manual transfer: drifting dates, September 2026 skipped.
    let rent = [
        (ymd(2025, 10, 1), 2025, 10),
        (ymd(2025, 10, 31), 2025, 11),
        (ymd(2025, 12, 2), 2025, 12),
        (ymd(2026, 1, 8), 2026, 1),
        (ymd(2026, 2, 2), 2026, 2),
        (ymd(2026, 3, 2), 2026, 3),
        (ymd(2026, 4, 1), 2026, 4),
        (ymd(2026, 5, 4), 2026, 5),
        (ymd(2026, 6, 1), 2026, 6),
        (ymd(2026, 7, 9), 2026, 7),
        (ymd(2026, 8, 3), 2026, 8),
        (ymd(2026, 10, 2), 2026, 10),
        (ymd(2026, 11, 2), 2026, 11),
    ];
    for (d, y, m) in rent {
        g.sepa(
            d,
            UE,
            -115_000,
            "Vermietung Lindenhof GbR",
            "DE00222200000000000022",
            format!("Miete {m:02}/{y}, Whg. 3: Lindenweg 7"),
            "Wohnen",
            "Miete",
        );
    }

    // Car lease on the 15th; April 2026 not collected by the lessor.
    for (y, m) in months.iter().filter(|ym| **ym != (2026, 4)) {
        g.sepa(
            ymd(*y, *m, 15).business(),
            LS,
            -31_245,
            "Beispiel Auto Leasing GmbH",
            "DE00333300000000000033",
            format!("Leasingrate Vertrag LV-4711/0815 {m:02}/{y}"),
            "Mobilitaet",
            "Leasing",
        );
    }

    // Subscription: three trial months at 1.00, then 34.99.
    for (i, (y, m)) in [(2026, 7), (2026, 8), (2026, 9), (2026, 10), (2026, 11)]
        .into_iter()
        .enumerate()
    {
        g.sepa(
            ymd(y, m, 12).business(),
            LS,
            if i < 3 { -100 } else { -3_499 },
            "Streamflix Digital Ltd",
            "DE00444400000000000044",
            format!("Streamflix Abo Kd-Nr. 99887766 {m:02}.{y}"),
            "Freizeit",
            "Streaming",
        );
    }

    // Yearly liability insurance.
    for d in [ymd(2025, 11, 3), ymd(2026, 11, 2)] {
        g.sepa(
            d,
            LS,
            -38_920,
            "Beispiel Versicherung AG",
            "DE00555500000000000055",
            "Privathaftpflicht Police PH-123456 Jahresbeitrag".into(),
            "Versicherungen",
            "Haftpflicht",
        );
    }

    // Electricity: 78.00, then 86.00 from March 2026, plus the annual bill.
    for (y, m) in &months {
        let a = if (*y, *m) >= (2026, 3) {
            -8_600
        } else {
            -7_800
        };
        g.sepa(
            ymd(*y, *m, 5).business(),
            LS,
            a,
            "Stadtwerke Musterstadt",
            "DE00666600000000000066",
            format!("Abschlag Strom Vertragskonto 3344556677 {m:02}/{y}"),
            "Wohnen",
            "Energie",
        );
    }
    g.sepa(
        ymd(2026, 2, 20),
        LS,
        -14_237,
        "Stadtwerke Musterstadt",
        "DE00666600000000000066",
        "Jahresabrechnung Strom 2025 Nachzahlung Vertragskonto 3344556677".into(),
        "Wohnen",
        "Energie",
    );

    // Mobile phone on the 20th.
    for (y, m) in &months {
        g.sepa(
            ymd(*y, *m, 20).business(),
            LS,
            -2_999,
            "Funknetz Beispiel GmbH",
            "DE00888800000000000088",
            format!("Rechnung {m:02}/{y} Kundennr. 55443322"),
            "Kommunikation",
            "Mobilfunk",
        );
    }

    // Gym on the 1st.
    for (i, (y, m)) in months.iter().enumerate() {
        g.sepa(
            ymd(*y, *m, 1).business(),
            LS,
            -4_990,
            "Beispiel Fitness GmbH",
            "DE00123456780000000001",
            format!("Ref. {}/{} BEITRAG {m:02}.{y}", 100 + i, 200 + i),
            "Freizeit",
            "Sport",
        );
    }

    // Repayment to a friend by manual transfer; sent twice on 15.07.2026.
    let drift = [0, 1, -1, 2, 0, 1, 0, -1, 2, 0, 0, 1, 0, -1];
    for ((y, m), dr) in months.iter().zip(drift) {
        let twice = (*y, *m) == (2026, 7);
        let date = if twice {
            ymd(2026, 7, 15)
        } else {
            ymd(*y, *m, 15).add(dr).business()
        };
        let row = g.sepa(
            date,
            UE,
            -15_000,
            "Tilda Beispiel",
            "DE00777700000000000077",
            "Rueckzahlung Darlehen".into(),
            "Sonstiges",
            "Privat",
        );
        if twice {
            g.rows.push(row);
        }
    }

    // New cloud subscription from August 2026.
    for (y, m) in [(2026, 8), (2026, 9), (2026, 10), (2026, 11)] {
        g.sepa(
            ymd(y, m, 20).business(),
            LS,
            -299,
            "Wolkenspeicher Beispiel UG",
            "DE00999900000000000099",
            format!("Speicherplan 100 GB {m:02}/{y}"),
            "Kommunikation",
            "Internet",
        );
    }

    // Magazine that ends after May 2026.
    for (y, m) in months.iter().filter(|ym| **ym <= (2026, 5)) {
        g.sepa(
            ymd(*y, *m, 25).business(),
            LS,
            -990,
            "Beispielblatt Verlag GmbH",
            "DE00121200000000000012",
            format!("Abo Beispielblatt Lesernr. 778899 {m:02}/{y}"),
            "Freizeit",
            "Zeitschriften",
        );
    }

    // Card payments at irregular intervals.
    let mut rng = Lcg(20_251_001);
    let start = ymd(2025, 10, 1);
    let end = ymd(2026, 11, 27);
    let shops: [(&str, i64, i64, i64, i64, &'static str, &'static str); 3] = [
        (
            "BEISPIELMARKT MUSTERSTADT",
            2,
            9,
            800,
            9_500,
            "Lebensmittel",
            "Supermarkt",
        ),
        (
            "Baeckerei Kornfeld",
            3,
            20,
            210,
            980,
            "Lebensmittel",
            "Baeckerei",
        ),
        (
            "Tankstelle Muster",
            12,
            45,
            4_500,
            8_000,
            "Mobilitaet",
            "Tanken",
        ),
    ];
    for (payee, gap_min, gap_max, a_min, a_max, cat, sub) in shops {
        let mut d = start.add(rng.range(0, gap_max));
        while d <= end {
            let booked = d.add(rng.range(1, 2)).business();
            let hh = rng.range(7, 20);
            let mm = rng.range(0, 59);
            g.seq += 1;
            g.rows.push(Row {
                date: booked,
                seq: g.seq,
                typ: KZ,
                card: format!("{} {hh:02}:{mm:02}", d.de()),
                amount: -rng.range(a_min, a_max),
                payee: payee.into(),
                iban: String::new(),
                bic: "",
                purpose: String::new(),
                cat,
                sub,
                short: rng.range(0, 1) == 0,
            });
            d = d.add(rng.range(gap_min, gap_max));
        }
    }

    // Newest first, like the bank.
    g.rows
        .sort_by(|a, b| b.date.cmp(&a.date).then(b.seq.cmp(&a.seq)));

    let header = "Transaktionstyp,Buchungsdatum,Karteneinsatz,Betrag,Zahlungsempfänger,IBAN,BIC,Verwendungszweck,Beschreibung,Kontonummer,Kontoname,Kategorie,Unterkategorie,Bargeldabhebung";
    let exports = [
        (
            "c24-2025-10-to-2026-08.csv",
            ymd(2025, 10, 1),
            ymd(2026, 8, 31),
            false,
        ),
        (
            "c24-2026-07-to-2026-11.csv",
            ymd(2026, 7, 1),
            ymd(2026, 11, 30),
            true,
        ),
    ];
    for (name, from, to, recategorized) in exports {
        let mut out = String::from("\u{feff}");
        out.push_str(header);
        out.push('\n');
        let mut n = 0;
        for r in g.rows.iter().filter(|r| r.date >= from && r.date <= to) {
            let over =
                (recategorized && r.payee == "Beispiel Fitness GmbH").then_some("Gesundheit");
            writeln!(out, "{}", r.line(over))?;
            n += 1;
        }
        std::fs::write(format!("{dir}/{name}"), out)?;
        println!("{name}: {n} rows");
    }
    Ok(())
}
