//! The bank beside an open invoice: a booking that fits is a hint for the
//! person and never closes a deadline. See "Deadline" in docs/SCHEMA.md.

use europenny_bank::{Transaction, normalize_iban};
use europenny_facts::{DeadlineRef, FactBase, Level, Sheet, Value, unit_currency};

use crate::card::{iban_like, purpose_ref, to_minor};
use crate::context::{BankState, Ctx, bank_date};
use crate::text::{money, ref_in_text};

/// The sheet's one total, exact, read from the paper: minor units, currency.
fn total(fb: &FactBase, s: &Sheet) -> Option<(i64, String)> {
    let named =
        |f: &&europenny_facts::Fact| fb.canonical_key(&s.subject, &f.key) == "invoice_total";
    let mut totals = s.facts.iter().filter(named);
    let f = totals.next()?;
    match (&f.value, totals.next()) {
        (Value::Number(d), None) if f.level == Level::Document => Some((
            to_minor(d).filter(|m| *m > 0)?,
            unit_currency(f.unit.as_deref()?)?.0,
        )),
        _ => None,
    }
}

/// The latest debit of the whole total from the invoice's date on, with a
/// reference of the sheet in its purpose or the sheet's IBAN as the payee's.
/// None when money came back from that payee since. A pure decision.
fn payment<'t>(fb: &FactBase, s: &Sheet, txns: &'t [Transaction]) -> Option<&'t Transaction> {
    let (minor, currency) = total(fb, s)?;
    let from = bank_date(s.doc_date?).ok()?;
    let refs: Vec<_> = s.refs.values().filter_map(|v| purpose_ref(v)).collect();
    let ibans: Vec<_> = s.refs.values().filter_map(|v| iban_like(v)).collect();
    let iban = |t: &Transaction| t.iban.as_deref().and_then(normalize_iban);
    let named = |t: &Transaction| {
        let purpose = t.purpose.as_deref().unwrap_or_default();
        refs.iter().any(|r| ref_in_text(purpose, r)) || iban(t).is_some_and(|i| ibans.contains(&i))
    };
    let paid = txns
        .iter()
        .filter(|t| t.amount_minor == -minor && t.currency == currency)
        .filter(|t| t.booking_date >= from && named(t))
        .max_by_key(|t| t.booking_date)?;
    let same_payee = |t: &Transaction| {
        named(t) || t.payee_norm == paid.payee_norm || (iban(t).is_some() && iban(t) == iban(paid))
    };
    let back = |t: &Transaction| {
        t.amount_minor > 0 && t.booking_date >= paid.booking_date && same_payee(t)
    };
    (!txns.iter().any(back)).then_some(paid)
}

/// One line per open invoice deadline that a booking may have paid: on the
/// sheet's `due_date`, or any where it names none.
pub(crate) fn payment_hints(ctx: &Ctx<'_>, fb: &FactBase) -> Vec<(DeadlineRef, String)> {
    let Ok(BankState::Open(bank)) = ctx.bank() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for s in fb.sheets() {
        let due = s.facts.iter().find_map(|f| match &f.value {
            Value::Date(d) if fb.canonical_key(&s.subject, &f.key) == "due_date" => Some(*d),
            _ => None,
        });
        let open = |d: &&europenny_facts::Deadline| !d.done && due.is_none_or(|x| x == d.date);
        let Some(d) = s.deadlines.iter().find(open) else {
            continue;
        };
        if let Some(t) = payment(fb, s, &bank.data.txns) {
            let at = DeadlineRef {
                place: s.id.clone(),
                date: d.date,
                what: d.what.clone(),
            };
            let line = format!(
                "possible payment of {} {} on {}; ask the person",
                money(-t.amount_minor),
                t.currency,
                t.booking_date
            );
            out.push((at, line));
        }
    }
    out
}
