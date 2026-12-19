//! Helpers for unit tests: synthetic transactions.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::date::Date;
use crate::model::{Transaction, TxKind};
use crate::normalize::normalize_payee;

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

pub(crate) fn date(s: &str) -> Date {
    Date::parse_iso(s).unwrap()
}

/// A transaction with a fresh id.
pub(crate) fn tx(
    on: &str,
    amount: i64,
    payee: &str,
    iban: Option<&str>,
    purpose: &str,
) -> Transaction {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    Transaction {
        id: format!("{n:064}-0"),
        account: "9876543210".into(),
        account_name: None,
        booking_date: date(on),
        amount_minor: amount,
        currency: "EUR".into(),
        payee: payee.into(),
        payee_norm: normalize_payee(payee),
        iban: iban.map(str::to_string),
        purpose: Some(purpose.into()),
        kind: if iban.is_some() {
            TxKind::DirectDebit
        } else {
            TxKind::Card
        },
        category: None,
        subcategory: None,
        card_time: None,
        source_file: "test.csv".into(),
        imported_at: "t".into(),
        raw_row: String::new(),
    }
}

/// One booking per date with the same amount and counterparty.
pub(crate) fn series(dates: &[&str], amount: i64, payee: &str, iban: &str) -> Vec<Transaction> {
    dates
        .iter()
        .map(|d| tx(d, amount, payee, Some(iban), "Beitrag"))
        .collect()
}

/// The bookings plus one account fee on `on`, so the account's data reaches
/// that day. A single booking at a payee of its own: no series, candidate or
/// unusual charge can use it.
pub(crate) fn data_until(txns: &[Transaction], on: &str) -> Vec<Transaction> {
    let mut all = txns.to_vec();
    all.push(tx(on, -100, "Beispielbank Kontoentgelt", None, "Entgelt"));
    all
}

/// The same transactions with another kind.
pub(crate) fn with_kind(mut txns: Vec<Transaction>, kind: TxKind) -> Vec<Transaction> {
    for t in &mut txns {
        t.kind = kind;
    }
    txns
}

/// The first `n` months starting at `(year, month)` on `day` (clamped), moved
/// to Monday when on a weekend, as ISO strings.
pub(crate) fn monthly(year: i32, month: u8, day: u8, n: usize) -> Vec<String> {
    let start = Date::new(year, month, 1).unwrap().month_index();
    (0..n)
        .map(|i| {
            Date::from_month_index(start + i as i64, day)
                .next_business_day()
                .to_string()
        })
        .collect()
}

/// A card subscription with a messy past: an old run at 17.99 and 19.99, a
/// pause, a run at 13.99, another pause, two bookings at 18.98, a skipped
/// month, then the current run at 13.99 from 2026-05-15 that goes up to
/// 15.99 on 2026-10-26. No IBAN, empty purpose.
pub(crate) fn messy_card_subscription() -> Vec<Transaction> {
    [
        ("2024-03-29", -1_799),
        ("2024-04-28", -1_799),
        ("2024-05-30", -1_999),
        ("2024-06-29", -1_999),
        ("2024-07-29", -1_999),
        ("2025-02-02", -1_399),
        ("2025-03-01", -1_399),
        ("2025-04-01", -1_399),
        ("2025-06-01", -1_399),
        ("2025-06-30", -1_399),
        ("2025-07-31", -1_399),
        ("2025-08-31", -1_399),
        ("2025-09-30", -1_399),
        ("2026-02-02", -1_399),
        ("2026-02-23", -1_898),
        ("2026-03-23", -1_898),
        ("2026-05-15", -1_399),
        ("2026-06-14", -1_399),
        ("2026-07-14", -1_399),
        ("2026-08-14", -1_399),
        ("2026-09-14", -1_399),
        ("2026-10-26", -1_599),
        ("2026-11-25", -1_599),
    ]
    .iter()
    .map(|(d, a)| tx(d, *a, "Streamwelt", None, ""))
    .collect()
}

pub(crate) fn refs(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}

/// The invented fixture bank's profile, from `fixtures/bank/profiles/`.
pub(crate) fn fixture_profile() -> crate::profile::Profile {
    crate::profile::Profile::from_toml_str(include_str!(
        "../../../fixtures/bank/profiles/musterbank-west.toml"
    ))
    .unwrap()
}
