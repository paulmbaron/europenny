//! What closes a deadline that its paper still states as open: the person's
//! words (`europenny_sessions::settled_deadlines`) and the bank, for an
//! invoice whose payment is booked. See "Deadline" in docs/SCHEMA.md.

use std::collections::{BTreeMap, BTreeSet};

use europenny_bank::{Transaction, normalize_iban};
use europenny_facts::{DeadlineRef, FactBase, Level, Sheet, Value, unit_currency};

use crate::card::{iban_like, purpose_ref, to_minor};
use crate::context::{BankState, Ctx, bank_date};
use crate::text::{money, one_line, ref_in_text};

/// The payment an invoice asks for, as far as one is stated beyond doubt.
struct Invoice<'a> {
    sheet: &'a Sheet,
    minor: i64,
    currency: String,
}

/// The sheet's one total, exact, read from the paper, in a currency.
fn invoice<'a>(fb: &FactBase, sheet: &'a Sheet) -> Option<Invoice<'a>> {
    let mut totals = sheet
        .facts
        .iter()
        .filter(|f| fb.canonical_key(&sheet.subject, &f.key) == "invoice_total");
    let f = totals.next()?;
    match (&f.value, totals.next()) {
        (Value::Number(d), None) if f.level == Level::Document => Some(Invoice {
            sheet,
            minor: to_minor(d).filter(|m| *m > 0)?,
            currency: unit_currency(f.unit.as_deref()?)?.0,
        }),
        _ => None,
    }
}

/// The day the sheet's `due_date` fact names.
fn due_date(fb: &FactBase, s: &Sheet) -> Option<chrono::NaiveDate> {
    s.facts.iter().find_map(|f| match &f.value {
        Value::Date(d) if fb.canonical_key(&s.subject, &f.key) == "due_date" => Some(*d),
        _ => None,
    })
}

/// The bookings that fit `inv` by the whole amount (either sign: money that
/// came back is a doubt) from its date on, and by a reference in the purpose
/// or the payee's IBAN; those by a reference no other invoice of this amount
/// has go before the IBAN's. `false`: the purpose names another number.
fn bookings<'t>(
    inv: &Invoice<'_>,
    rivals: &[&Invoice<'_>],
    txns: &'t [Transaction],
) -> Vec<(&'t Transaction, bool)> {
    let Some(from) = inv.sheet.doc_date.and_then(|d| bank_date(d).ok()) else {
        return Vec::new();
    };
    let has = |s: &Sheet, r: &[String]| {
        let mut own = s.refs.values().filter_map(|v| purpose_ref(v));
        own.any(|x| x == r)
    };
    let refs: Vec<Vec<String>> = inv
        .sheet
        .refs
        .values()
        .filter_map(|v| purpose_ref(v))
        .filter(|r| !rivals.iter().any(|o| has(o.sheet, r)))
        .collect();
    let ibans: Vec<String> = inv
        .sheet
        .refs
        .values()
        .filter_map(|v| iban_like(v))
        .collect();
    let amount: Vec<&Transaction> = txns
        .iter()
        .filter(|t| {
            t.amount_minor.abs() == inv.minor
                && t.currency == inv.currency
                && t.booking_date >= from
        })
        .collect();
    let names =
        |t: &&&Transaction, r: &[String]| t.purpose.as_deref().is_some_and(|p| ref_in_text(p, r));
    let by_ref: Vec<&Transaction> = amount
        .iter()
        .filter(|t| refs.iter().any(|r| names(t, r)))
        .copied()
        .collect();
    if !by_ref.is_empty() {
        return by_ref.into_iter().map(|t| (t, true)).collect();
    }
    let paid_to = |t: &&Transaction| {
        let iban = t.iban.as_deref().and_then(normalize_iban);
        iban.is_some_and(|i| ibans.contains(&i))
    };
    // A number in the purpose that is not this invoice's may be another's.
    let own = |t: &Transaction| {
        let mut words = t.purpose.as_deref().unwrap_or_default().split_whitespace();
        words.all(|w| purpose_ref(w).is_none_or(|r| has(inv.sheet, &r)))
    };
    let to_iban = amount.into_iter().filter(paid_to);
    to_iban.map(|t| (t, own(t))).collect()
}

/// Open invoice deadlines with their payment: booked beyond doubt, or only
/// possibly.
#[derive(Default)]
pub(crate) struct Paid {
    pub booked: Vec<(DeadlineRef, String)>,
    pub possible: Vec<(DeadlineRef, String)>,
}

/// Read the bookings for every open deadline of an invoice. Booked: exactly
/// one booking fits, it is a debit, it fits no other invoice, and the
/// deadline is the only one on the invoice's due date. Anything less is a
/// possible payment. A pure decision.
fn paid(fb: &FactBase, txns: &[Transaction]) -> Paid {
    let mut invoices: Vec<Invoice<'_>> =
        fb.sheets().iter().filter_map(|s| invoice(fb, s)).collect();
    // Only the amounts of invoices with something open.
    let open = |i: &&Invoice<'_>| i.sheet.deadlines.iter().any(|d| !d.done);
    let amounts: BTreeSet<i64> = invoices.iter().filter(open).map(|i| i.minor).collect();
    invoices.retain(|i| amounts.contains(&i.minor));
    let fits: Vec<Vec<(&Transaction, bool)>> = invoices
        .iter()
        .map(|inv| {
            // A second paper on the same invoice (a reminder) has its refs.
            let rivals: Vec<&Invoice<'_>> = invoices
                .iter()
                .filter(|o| o.minor == inv.minor && o.currency == inv.currency)
                .filter(|o| o.sheet.refs != inv.sheet.refs)
                .collect();
            bookings(inv, &rivals, txns)
        })
        .collect();
    let mut claims: BTreeMap<&str, Vec<&BTreeMap<String, String>>> = BTreeMap::new();
    for (inv, fit) in invoices.iter().zip(&fits) {
        for (t, _) in fit.iter().filter(|(_, own)| *own) {
            let by = claims.entry(t.id.as_str()).or_default();
            if !by.contains(&&inv.sheet.refs) {
                by.push(&inv.sheet.refs);
            }
        }
    }
    let mut out = Paid::default();
    for (inv, fit) in invoices.iter().zip(&fits) {
        let Some((t, own)) = fit.first() else {
            continue;
        };
        let (s, due) = (inv.sheet, due_date(fb, inv.sheet));
        let booking = format!(
            "{} {}, {}",
            money(t.amount_minor),
            t.currency,
            one_line(&t.payee)
        );
        let on_due = s.deadlines.iter().filter(|d| Some(d.date) == due).count();
        let sure = fit.len() == 1
            && *own
            && t.amount_minor < 0
            && on_due == 1
            && claims.get(t.id.as_str()).is_some_and(|c| c.len() == 1);
        for d in s.deadlines.iter().filter(|d| !d.done) {
            let at = DeadlineRef {
                place: s.id.clone(),
                date: d.date,
                what: d.what.clone(),
            };
            if sure && Some(d.date) == due {
                out.booked
                    .push((at, format!("paid {}, booked ({booking})", t.booking_date)));
            } else if due.is_none_or(|x| x == d.date) {
                let more = match fit.len() {
                    1 => String::new(),
                    n => format!(", one of {n} bookings that fit"),
                };
                out.possible
                    .push((at, format!("{} ({booking}{more})", t.booking_date)));
            }
        }
    }
    out
}

/// [`paid`] from the store; nothing without one that can be read (the
/// tools say so on their own lines).
pub(crate) fn payments(ctx: &Ctx<'_>, fb: &FactBase) -> Paid {
    match ctx.bank() {
        Ok(BankState::Open(b)) => paid(fb, &b.data.txns),
        _ => Paid::default(),
    }
}
