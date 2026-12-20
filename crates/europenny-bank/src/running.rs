//! A running-balance column checks every row of an export: the balance
//! after a booking is the balance after the one before plus its amount.
//!
//! The check needs the order of the rows (`order` in the profile): rows of
//! one day carry no time, so only the file order says which came first. A
//! break is reported with its line and the difference, not refused: some
//! banks print balances by value date. Rows between two balances that fit
//! form a stretch; the days strictly inside a stretch are complete in the
//! file and are recorded as `export` coverage marked
//! `running_balance_consistent`, not as `balance_checked`: the file's own
//! balance proves nothing about the store until anchors exist (the
//! first and last day of a stretch may hold bookings before or after the
//! rows of the file).

use serde::Serialize;

use crate::date::Date;
use crate::matching::same_account;
use crate::model::ParsedRow;
use crate::profile::RowOrder;
use crate::statement::CHECK_LISTED;

/// Where the running balance does not fit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BalanceBreak {
    /// Line of the row whose balance does not fit.
    pub line: u64,
    /// Its booking date.
    pub date: Date,
    /// The balance before plus the amount.
    pub expected_minor: i64,
    /// The balance the row shows.
    pub found_minor: i64,
    /// Found minus expected.
    pub difference_minor: i64,
}

/// Rows of one account whose balances all fit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BalanceStretch {
    /// The account (never shown in full).
    #[serde(skip)]
    pub account: String,
    /// Booking date of the first row.
    pub from: Date,
    /// Booking date of the last row.
    pub to: Date,
    /// Rows in it.
    pub rows: usize,
}

impl BalanceStretch {
    /// The days proven complete: strictly inside the stretch. None when
    /// the stretch spans fewer than three days.
    pub fn proven_days(&self) -> Option<(Date, Date)> {
        let (from, to) = (self.from.add_days(1), self.to.add_days(-1));
        (from <= to).then_some((from, to))
    }
}

/// What the running balance of an export says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RunningBalance {
    /// The declared order, if any.
    pub order: Option<RowOrder>,
    /// Rows with a balance.
    pub rows_with_balance: usize,
    /// Rows checked against the one before.
    pub rows_checked: usize,
    /// Breaks (the first [`CHECK_LISTED`]).
    pub breaks: Vec<BalanceBreak>,
    /// How many breaks.
    pub break_count: usize,
    /// Stretches of two or more fitting rows.
    pub stretches: Vec<BalanceStretch>,
    /// One line for the person.
    pub note: String,
}

impl RunningBalance {
    /// True when every checked row fits.
    pub fn consistent(&self) -> bool {
        self.rows_checked > 0 && self.break_count == 0
    }
}

/// Check the running balance of `rows` (file order) in the declared
/// `order`, per account. None when no row has a balance.
pub fn check_running_balance(
    rows: &[ParsedRow],
    order: Option<RowOrder>,
) -> Option<RunningBalance> {
    let rows_with_balance = rows.iter().filter(|r| r.balance_minor.is_some()).count();
    if rows_with_balance == 0 {
        return None;
    }
    let Some(order) = order else {
        return Some(RunningBalance {
            order: None,
            rows_with_balance,
            rows_checked: 0,
            breaks: Vec::new(),
            break_count: 0,
            stretches: Vec::new(),
            note: "the profile declares no row order (order = \"oldest_first\" or \"newest_first\"): the running balance is not checked row by row; each day's closing balance still anchors the proof, its rows ordered by the balance chain".to_string(),
        });
    };
    let (checked, breaks, stretches) = walk(rows, order);
    let break_count = breaks.len();
    let mut note = if checked == 0 {
        "no two rows of one account have a balance: nothing to check".to_string()
    } else if break_count == 0 {
        format!("running balance consistent on all {rows_with_balance} rows")
    } else {
        let b = &breaks[0];
        format!(
            "running balance breaks at line {} ({}): difference {} minor units ({} break(s) in {} rows checked)",
            b.line, b.date, b.difference_minor, break_count, checked
        )
    };
    if break_count > 0 && break_count == checked {
        let other = match order {
            RowOrder::OldestFirst => RowOrder::NewestFirst,
            RowOrder::NewestFirst => RowOrder::OldestFirst,
        };
        if rows.iter().all(|r| r.balance_minor == Some(r.amount_minor)) {
            note.push_str("; every amount equals the balance: the amount column is probably the balance column");
        } else if walk(rows, other).1.is_empty() {
            note.push_str(&format!(
                "; read the other way round every row fits: the order is probably {}",
                other.as_str()
            ));
        } else {
            note.push_str("; no row fits: the amount column, its sign or the balance column is probably wrong");
        }
    }
    let mut listed = breaks;
    listed.truncate(CHECK_LISTED);
    Some(RunningBalance {
        order: Some(order),
        rows_with_balance,
        rows_checked: checked,
        breaks: listed,
        break_count,
        stretches,
        note,
    })
}

/// Rows checked, breaks and stretches in the given order.
fn walk(rows: &[ParsedRow], order: RowOrder) -> (usize, Vec<BalanceBreak>, Vec<BalanceStretch>) {
    let mut ordered: Vec<&ParsedRow> = rows.iter().collect();
    if order == RowOrder::NewestFirst {
        ordered.reverse();
    }
    let mut accounts: Vec<&str> = Vec::new();
    for r in &ordered {
        if !accounts
            .iter()
            .any(|a| same_account(a, &r.account) || *a == r.account)
        {
            accounts.push(&r.account);
        }
    }
    let mut checked = 0;
    let mut breaks = Vec::new();
    let mut stretches = Vec::new();
    for account in accounts {
        let mine: Vec<&&ParsedRow> = ordered
            .iter()
            .filter(|r| r.account == account || same_account(&r.account, account))
            .collect();
        let mut run: Option<BalanceStretch> = None;
        let close = |run: &mut Option<BalanceStretch>, out: &mut Vec<BalanceStretch>| {
            if let Some(s) = run.take()
                && s.rows >= 2
            {
                out.push(s);
            }
        };
        for pair in mine.windows(2) {
            let (prev, cur) = (pair[0], pair[1]);
            let (Some(before), Some(after)) = (prev.balance_minor, cur.balance_minor) else {
                close(&mut run, &mut stretches);
                continue;
            };
            checked += 1;
            let expected = before.saturating_add(cur.amount_minor);
            if expected == after && cur.booking_date >= prev.booking_date {
                match &mut run {
                    Some(s) => {
                        s.to = cur.booking_date;
                        s.rows += 1;
                    }
                    None => {
                        run = Some(BalanceStretch {
                            account: account.to_string(),
                            from: prev.booking_date,
                            to: cur.booking_date,
                            rows: 2,
                        });
                    }
                }
            } else {
                close(&mut run, &mut stretches);
                breaks.push(BalanceBreak {
                    line: cur.line,
                    date: cur.booking_date,
                    expected_minor: expected,
                    found_minor: after,
                    difference_minor: after.saturating_sub(expected),
                });
            }
        }
        close(&mut run, &mut stretches);
    }
    (checked, breaks, stretches)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::TxKind;

    fn row(line: u64, date: &str, amount: i64, balance: Option<i64>) -> ParsedRow {
        ParsedRow {
            line,
            account: "1234567890".into(),
            account_name: None,
            booking_date: Date::parse_iso(date).unwrap(),
            amount_minor: amount,
            currency: "EUR".into(),
            payee: "Beispiel".into(),
            iban: None,
            purpose: None,
            kind: TxKind::Other,
            kind_raw: None,
            category: None,
            subcategory: None,
            card_time: None,
            balance_minor: balance,
            value_date: None,
            bank_id: None,
            raw: String::new(),
        }
    }

    fn oldest_first() -> Vec<ParsedRow> {
        vec![
            row(2, "2026-10-01", -1_000, Some(9_000)),
            row(3, "2026-10-03", 500, Some(9_500)),
            row(4, "2026-10-03", -250, Some(9_250)),
            row(5, "2026-10-09", -1_250, Some(8_000)),
        ]
    }

    #[test]
    fn a_fitting_column_proves_the_inner_days() {
        let rows = oldest_first();
        let rb = check_running_balance(&rows, Some(RowOrder::OldestFirst)).unwrap();
        assert!(rb.consistent());
        assert_eq!(rb.note, "running balance consistent on all 4 rows");
        assert_eq!(rb.stretches.len(), 1);
        let s = &rb.stretches[0];
        assert_eq!(
            (s.from.to_string(), s.to.to_string(), s.rows),
            ("2026-10-01".into(), "2026-10-09".into(), 4)
        );
        let (a, b) = s.proven_days().unwrap();
        assert_eq!(
            (a.to_string(), b.to_string()),
            ("2026-10-02".into(), "2026-10-08".into())
        );
        // Newest first, declared so: the same.
        let mut rev = rows.clone();
        rev.reverse();
        assert!(
            check_running_balance(&rev, Some(RowOrder::NewestFirst))
                .unwrap()
                .consistent()
        );
        assert!(check_running_balance(&[], Some(RowOrder::OldestFirst)).is_none());
    }

    #[test]
    fn a_break_names_its_line_and_difference() {
        let mut rows = oldest_first();
        rows[2].balance_minor = Some(9_200);
        let rb = check_running_balance(&rows, Some(RowOrder::OldestFirst)).unwrap();
        assert!(!rb.consistent());
        assert_eq!(rb.break_count, 2);
        assert_eq!(rb.breaks[0].line, 4);
        assert_eq!(rb.breaks[0].difference_minor, -50);
        assert!(
            rb.note.starts_with("running balance breaks at line 4"),
            "{}",
            rb.note
        );
        // The stretch before the break proves the one day inside it.
        assert_eq!(rb.stretches.len(), 1);
        let d = Date::parse_iso("2026-10-02").unwrap();
        assert_eq!(rb.stretches[0].proven_days(), Some((d, d)));
        let short = BalanceStretch {
            account: String::new(),
            from: d,
            to: d.add_days(1),
            rows: 2,
        };
        assert_eq!(short.proven_days(), None);
    }

    #[test]
    fn order_missing_wrong_or_the_balance_read_as_amount() {
        let rows = oldest_first();
        let rb = check_running_balance(&rows, None).unwrap();
        assert_eq!(rb.rows_checked, 0);
        assert!(rb.note.contains("declares no row order"));
        let rb = check_running_balance(&rows, Some(RowOrder::NewestFirst)).unwrap();
        assert!(
            rb.note.contains("the order is probably oldest_first"),
            "{}",
            rb.note
        );
        let as_amount: Vec<ParsedRow> = rows
            .iter()
            .map(|r| {
                let mut r = r.clone();
                r.amount_minor = r.balance_minor.unwrap();
                r
            })
            .collect();
        let rb = check_running_balance(&as_amount, Some(RowOrder::OldestFirst)).unwrap();
        assert!(
            rb.note
                .contains("the amount column is probably the balance column"),
            "{}",
            rb.note
        );
    }
}
