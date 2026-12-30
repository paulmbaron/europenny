//! Counterparty queries: which bookings went to or came from someone, and
//! what they add up to.

use serde::Serialize;

use crate::date::Date;
use crate::model::{Direction, Transaction};
use crate::normalize::{has_digit_token, normalize_iban, normalize_payee, tokens_match};

/// What to search for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CounterpartyQuery {
    /// Search text, matched case-insensitively against the payee name, the
    /// normalized payee name and, from four characters on, the IBAN (spaces
    /// ignored). When the text holds a digit, it must match whole words of
    /// the raw payee name in order ("Parkhaus 1" finds "PARKHAUS 1", not
    /// "Parkhaus 2" or "Parkhaus 10"), or the IBAN.
    pub text: String,
    /// Earliest booking date, inclusive.
    pub from: Option<Date>,
    /// Latest booking date, inclusive.
    pub to: Option<Date>,
    /// Also match the purpose text.
    pub include_purpose: bool,
}

/// Count and sum for one direction and currency.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DirectionTotal {
    /// Debit or credit.
    pub direction: Direction,
    /// Currency.
    pub currency: String,
    /// Number of bookings.
    pub count: usize,
    /// Signed sum in minor units.
    pub sum_minor: i64,
}

/// Matching bookings and their totals.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CounterpartyReport {
    /// The search text.
    pub query: String,
    /// Earliest booking date searched.
    pub from: Option<Date>,
    /// Latest booking date searched.
    pub to: Option<Date>,
    /// Matching bookings, oldest first.
    pub bookings: Vec<Transaction>,
    /// Totals per direction and currency, debits first.
    pub totals: Vec<DirectionTotal>,
}

impl CounterpartyReport {
    /// The total for one direction in one currency, if any booking matched.
    pub fn total(&self, direction: Direction, currency: &str) -> Option<&DirectionTotal> {
        self.totals
            .iter()
            .find(|t| t.direction == direction && t.currency == currency)
    }
}

fn matches(t: &Transaction, q: &CounterpartyQuery, lower: &str, norm: &str, iban: &str) -> bool {
    if q.from.is_some_and(|f| t.booking_date < f) || q.to.is_some_and(|to| t.booking_date > to) {
        return false;
    }
    if !iban.is_empty() && t.iban.as_deref().is_some_and(|i| i.contains(iban)) {
        return true;
    }
    if has_digit_token(&q.text) {
        // A digit token is part of the name: "Parkhaus 1" is not "Parkhaus 2".
        if tokens_match(&q.text, &t.payee) {
            return true;
        }
    } else {
        if t.payee.to_lowercase().contains(lower) {
            return true;
        }
        if !norm.is_empty() && t.payee_norm.contains(norm) {
            return true;
        }
    }
    q.include_purpose
        && t.purpose
            .as_deref()
            .is_some_and(|p| p.to_lowercase().contains(lower))
}

/// Run a counterparty query over transactions.
pub fn counterparty_report(txns: &[Transaction], q: &CounterpartyQuery) -> CounterpartyReport {
    let lower = q.text.trim().to_lowercase();
    let norm = normalize_payee(&q.text);
    // A shorter text is not a part of an IBAN: "de" is in every German one.
    let iban = normalize_iban(&q.text)
        .filter(|i| i.len() >= 4)
        .unwrap_or_default();
    let mut bookings: Vec<Transaction> = if lower.is_empty() {
        Vec::new()
    } else {
        txns.iter()
            .filter(|t| matches(t, q, &lower, &norm, &iban))
            .cloned()
            .collect()
    };
    bookings.sort_by(|a, b| (a.booking_date, &a.id).cmp(&(b.booking_date, &b.id)));

    let mut totals: Vec<DirectionTotal> = Vec::new();
    for t in &bookings {
        let dir = t.direction();
        match totals
            .iter_mut()
            .find(|x| x.direction == dir && x.currency == t.currency)
        {
            Some(x) => {
                x.count += 1;
                x.sum_minor = x.sum_minor.saturating_add(t.amount_minor);
            }
            None => totals.push(DirectionTotal {
                direction: dir,
                currency: t.currency.clone(),
                count: 1,
                sum_minor: t.amount_minor,
            }),
        }
    }
    totals.sort_by(|a, b| (a.direction, &a.currency).cmp(&(b.direction, &b.currency)));
    CounterpartyReport {
        query: q.text.clone(),
        from: q.from,
        to: q.to,
        bookings,
        totals,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::TxKind;

    fn tx(
        id: &str,
        date: &str,
        amount: i64,
        payee: &str,
        iban: Option<&str>,
        purpose: &str,
    ) -> Transaction {
        Transaction {
            id: id.into(),
            account: "1".into(),
            account_name: None,
            booking_date: date.parse().unwrap(),
            amount_minor: amount,
            currency: "EUR".into(),
            payee: payee.into(),
            payee_norm: normalize_payee(payee),
            iban: iban.map(str::to_string),
            purpose: Some(purpose.into()),
            kind: TxKind::DirectDebit,
            category: None,
            subcategory: None,
            card_time: None,
            source_file: "f".into(),
            imported_at: "t".into(),
            raw_row: "r".into(),
        }
    }

    fn sample() -> Vec<Transaction> {
        vec![
            tx(
                "a",
                "2026-01-15",
                -31_245,
                "Beispiel Leasing GmbH",
                Some("DE00777700000000000004"),
                "Rate 1",
            ),
            tx(
                "b",
                "2026-02-16",
                -31_245,
                "BEISPIEL LEASING GMBH",
                Some("DE00777700000000000004"),
                "Rate 2",
            ),
            tx(
                "c",
                "2026-03-02",
                5_000,
                "Beispiel Leasing GmbH",
                Some("DE00777700000000000004"),
                "Gutschrift",
            ),
            tx(
                "d",
                "2026-03-16",
                -31_245,
                "Beispiel Leasing GmbH",
                Some("DE00777700000000000004"),
                "Rate 3",
            ),
            tx(
                "e",
                "2026-03-20",
                -2_000,
                "Tankstelle Muster",
                None,
                "Leasingfahrzeug tanken",
            ),
        ]
    }

    fn q(text: &str) -> CounterpartyQuery {
        CounterpartyQuery {
            text: text.into(),
            from: None,
            to: None,
            include_purpose: false,
        }
    }

    #[test]
    fn digit_in_the_query_matches_whole_words() {
        let txns = vec![
            tx("p1", "2026-01-05", -500, "Parkhaus 1", None, ""),
            tx("p2", "2026-01-05", -500, "Parkhaus 2", None, ""),
            tx(
                "p10",
                "2026-01-06",
                -500,
                "PARKHAUS 10 // Musterstadt",
                None,
                "",
            ),
        ];
        let ids = |text: &str| -> Vec<String> {
            counterparty_report(&txns, &q(text))
                .bookings
                .into_iter()
                .map(|t| t.id)
                .collect()
        };
        assert_eq!(ids("Parkhaus 1"), ["p1"]);
        assert_eq!(ids("parkhaus 10"), ["p10"]);
        assert_eq!(ids("Parkhaus"), ["p1", "p2", "p10"]);
        // IBAN queries hold digits too and still work.
        assert_eq!(
            counterparty_report(&sample(), &q("DE00 7777 0000"))
                .bookings
                .len(),
            4
        );
    }

    #[test]
    fn counts_and_sums_per_direction() {
        let r = counterparty_report(&sample(), &q("beispiel leasing"));
        assert_eq!(r.bookings.len(), 4);
        let debit = r.total(Direction::Debit, "EUR").unwrap();
        assert_eq!((debit.count, debit.sum_minor), (3, -93_735));
        let credit = r.total(Direction::Credit, "EUR").unwrap();
        assert_eq!((credit.count, credit.sum_minor), (1, 5_000));
        assert_eq!(r.totals[0].direction, Direction::Debit);
    }

    #[test]
    fn matches_iban_and_normalized_name() {
        assert_eq!(
            counterparty_report(&sample(), &q("de00 7777 0000"))
                .bookings
                .len(),
            4
        );
        assert_eq!(
            counterparty_report(&sample(), &q("Beispiel Leasing AG"))
                .bookings
                .len(),
            4
        );
        assert_eq!(counterparty_report(&sample(), &q("")).bookings.len(), 0);
        assert_eq!(
            counterparty_report(&sample(), &q("nobody")).bookings.len(),
            0
        );
        assert!(
            counterparty_report(&sample(), &q("nobody"))
                .totals
                .is_empty()
        );
    }

    #[test]
    fn date_range_and_purpose() {
        let mut query = q("leasing");
        query.from = "2026-02-01".parse().ok();
        query.to = "2026-03-10".parse().ok();
        let r = counterparty_report(&sample(), &query);
        let ids: Vec<&str> = r.bookings.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["b", "c"]);

        let mut query = q("leasingfahrzeug");
        assert!(counterparty_report(&sample(), &query).bookings.is_empty());
        query.include_purpose = true;
        assert_eq!(counterparty_report(&sample(), &query).bookings.len(), 1);
    }
}
