//! Core value types: transaction kinds, directions and stored transactions.

use serde::{Deserialize, Serialize};

use crate::date::Date;

/// What kind of booking a row is, mapped from the bank's own label.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TxKind {
    /// SEPA direct debit pulled by the creditor.
    DirectDebit,
    /// Transfer started by the account holder (or received).
    Transfer,
    /// Standing order.
    StandingOrder,
    /// Card payment, in a shop or online.
    Card,
    /// Cash withdrawal or deposit. Never part of a series.
    Cash,
    /// Incoming credit (Gutschrift).
    Credit,
    /// Refund from a merchant, reversing card spending. Never part of a series.
    Refund,
    /// Interest. Never produces findings.
    Interest,
    /// A direct debit returned to the creditor (it bounced).
    ReturnedDebit,
    /// Anything the profile does not map.
    Other,
}

impl TxKind {
    /// All kinds.
    pub const ALL: [TxKind; 10] = [
        TxKind::DirectDebit,
        TxKind::Transfer,
        TxKind::StandingOrder,
        TxKind::Card,
        TxKind::Cash,
        TxKind::Credit,
        TxKind::Refund,
        TxKind::Interest,
        TxKind::ReturnedDebit,
        TxKind::Other,
    ];

    /// The stable snake_case name used in the store and in JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            TxKind::DirectDebit => "direct_debit",
            TxKind::Transfer => "transfer",
            TxKind::StandingOrder => "standing_order",
            TxKind::Card => "card",
            TxKind::Cash => "cash",
            TxKind::Credit => "credit",
            TxKind::Refund => "refund",
            TxKind::Interest => "interest",
            TxKind::ReturnedDebit => "returned_debit",
            TxKind::Other => "other",
        }
    }

    /// Inverse of [`TxKind::as_str`].
    pub fn parse(s: &str) -> Option<TxKind> {
        TxKind::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// True for kinds that never form or join a recurring series: cash,
    /// refunds and returned direct debits.
    pub fn is_series_kind(self) -> bool {
        !matches!(self, TxKind::Cash | TxKind::Refund | TxKind::ReturnedDebit)
    }
}

/// Money leaving (debit) or entering (credit) the account.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// Outgoing, negative amount.
    Debit,
    /// Incoming, positive amount.
    Credit,
}

impl Direction {
    /// Direction of a signed amount. Zero counts as credit.
    pub fn of(amount_minor: i64) -> Direction {
        if amount_minor < 0 {
            Direction::Debit
        } else {
            Direction::Credit
        }
    }

    /// `debit` or `credit`.
    pub fn as_str(self) -> &'static str {
        match self {
            Direction::Debit => "debit",
            Direction::Credit => "credit",
        }
    }
}

/// One row of a bank export after parsing, before it is stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedRow {
    /// Line number in the source file (1-based, header is line 1).
    pub line: u64,
    /// Account identifier (account number or IBAN of the own account).
    pub account: String,
    /// Account display name, if the export has one.
    pub account_name: Option<String>,
    /// Booking date.
    pub booking_date: Date,
    /// Value date, when the profile maps a column for it.
    pub value_date: Option<Date>,
    /// Signed amount in minor units; negative is a debit.
    pub amount_minor: i64,
    /// ISO currency code.
    pub currency: String,
    /// Counterparty name as exported.
    pub payee: String,
    /// Counterparty IBAN, normalized; `None` for card payments.
    pub iban: Option<String>,
    /// Purpose text (Verwendungszweck).
    pub purpose: Option<String>,
    /// Mapped kind.
    pub kind: TxKind,
    /// The bank's own kind label.
    pub kind_raw: Option<String>,
    /// Bank category, if exported.
    pub category: Option<String>,
    /// Bank subcategory, if exported.
    pub subcategory: Option<String>,
    /// Card use timestamp as exported, for card payments.
    pub card_time: Option<String>,
    /// The running balance after this booking, when the export has one.
    pub balance_minor: Option<i64>,
    /// The bank's own transaction id, when the profile maps one.
    pub bank_id: Option<String>,
    /// The original line as it appeared in the file.
    pub raw: String,
}

/// A stored, normalized transaction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Transaction {
    /// Stable identity: content hash plus ordinal among identical rows of the day.
    pub id: String,
    /// Account identifier.
    pub account: String,
    /// Account display name.
    pub account_name: Option<String>,
    /// Booking date.
    pub booking_date: Date,
    /// Signed amount in minor units; negative is a debit.
    pub amount_minor: i64,
    /// ISO currency code.
    pub currency: String,
    /// Counterparty name as exported.
    pub payee: String,
    /// Counterparty name normalized for grouping.
    pub payee_norm: String,
    /// Counterparty IBAN.
    pub iban: Option<String>,
    /// Purpose text.
    pub purpose: Option<String>,
    /// Mapped kind.
    pub kind: TxKind,
    /// Bank category.
    pub category: Option<String>,
    /// Bank subcategory.
    pub subcategory: Option<String>,
    /// Card use timestamp as exported.
    pub card_time: Option<String>,
    /// File name the row was first imported from.
    pub source_file: String,
    /// When it was first imported, as given by the caller.
    pub imported_at: String,
    /// The original line.
    pub raw_row: String,
}

impl Transaction {
    /// Debit or credit.
    pub fn direction(&self) -> Direction {
        Direction::of(self.amount_minor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_round_trip() {
        for k in TxKind::ALL {
            assert_eq!(TxKind::parse(k.as_str()), Some(k));
        }
        assert_eq!(TxKind::parse("nope"), None);
        assert!(TxKind::Card.is_series_kind());
        assert!(TxKind::Other.is_series_kind());
        assert!(!TxKind::Refund.is_series_kind());
        assert!(!TxKind::Cash.is_series_kind());
        assert!(!TxKind::ReturnedDebit.is_series_kind());
    }

    #[test]
    fn direction_from_sign() {
        assert_eq!(Direction::of(-1), Direction::Debit);
        assert_eq!(Direction::of(1), Direction::Credit);
        assert_eq!(Direction::of(0), Direction::Credit);
        assert_eq!(Direction::Debit.as_str(), "debit");
        assert_eq!(Direction::Credit.as_str(), "credit");
    }

    #[test]
    fn transaction_direction() {
        let t = Transaction {
            id: "x".into(),
            account: "1".into(),
            account_name: None,
            booking_date: Date::new(2026, 1, 1).unwrap(),
            amount_minor: -5,
            currency: "EUR".into(),
            payee: "A".into(),
            payee_norm: "a".into(),
            iban: None,
            purpose: None,
            kind: TxKind::Card,
            category: None,
            subcategory: None,
            card_time: None,
            source_file: "f.csv".into(),
            imported_at: "t".into(),
            raw_row: "r".into(),
        };
        assert_eq!(t.direction(), Direction::Debit);
    }
}
