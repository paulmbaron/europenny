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

pub(crate) fn refs(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}
