//! One deadline stated by several papers is one line. See "Deadlines" in
//! docs/SCHEMA.md.
//!
//! The rule is conservative: a line too many costs a glance, a deadline
//! merged away costs the deadline. Two papers that each stand for
//! themselves (two invoices due on one day) are never one line.

use std::collections::BTreeSet;

use chrono::NaiveDate;

/// A deadline as one paper states it.
#[derive(Debug, Clone)]
pub struct Matter<'a> {
    pub date: NaiveDate,
    /// `None` (the paper names several subjects) is never merged.
    pub subject: Option<&'a str>,
    pub what: &'a str,
    pub action: Option<&'a str>,
    /// The sheet id or file that states it.
    pub place: &'a str,
    /// The paper is of a kind that each stand for themselves: an invoice, a
    /// payslip, a statement ([`crate::Vocabulary::per_document_type`]).
    pub per_document: bool,
}

/// Groups of indices into `items` that are one deadline, in the order of
/// their first member; that member is the one to show.
pub fn same_deadlines(items: &[Matter<'_>]) -> Vec<Vec<usize>> {
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (i, m) in items.iter().enumerate() {
        match groups
            .iter_mut()
            .find(|g| g.iter().all(|j| same(&items[*j], m)))
        {
            Some(g) => g.push(i),
            None => groups.push(vec![i]),
        }
    }
    groups
}

/// Words that say no more than that something ends or falls due.
const END: &[&str] = &[
    "end",
    "ends",
    "ending",
    "last",
    "latest",
    "until",
    "due",
    "deadline",
    "expires",
    "expiry",
    "closes",
    "day",
    "ende",
    "endet",
    "letzter",
    "bis",
    "spätestens",
    "fällig",
    "frist",
    "tag",
    "ablauf",
];

const FILLER: &[&str] = &[
    "the", "a", "an", "of", "for", "to", "in", "on", "at", "by", "and", "is", "be", "your", "der",
    "die", "das", "des", "dem", "den", "ein", "eine", "und", "für", "von", "vom", "zum", "zur",
    "im", "am", "ist",
];

/// The words that make up a matter, without the date itself.
fn words(text: &str, date: NaiveDate) -> BTreeSet<String> {
    let mut t = text.to_lowercase();
    for f in [
        "%Y-%m-%d",
        "%d.%m.%Y",
        "%-d.%-m.%Y",
        "%d.%m.",
        "%-d %B %Y",
        "%-d %B",
        "%B %-d",
    ] {
        t = t.replace(&date.format(f).to_string().to_lowercase(), " ");
    }
    t.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && !FILLER.contains(w))
        .map(|w| if END.contains(&w) { "" } else { w }.to_string())
        .collect()
}

fn numbers(m: &Matter<'_>) -> BTreeSet<String> {
    let text = format!("{} {}", m.what, m.action.unwrap_or_default());
    let mut n = words(&text, m.date);
    n.retain(|w| w.chars().any(|c| c.is_ascii_digit()));
    n
}

fn same(a: &Matter<'_>, b: &Matter<'_>) -> bool {
    if a.date != b.date
        || a.subject.is_none()
        || a.subject != b.subject
        || a.place == b.place
        || (a.per_document && b.per_document)
    {
        return false;
    }
    let (na, nb) = (numbers(a), numbers(b));
    if !na.is_subset(&nb) && !nb.is_subset(&na) {
        return false;
    }
    let (wa, wb) = (words(a.what, a.date), words(b.what, b.date));
    let shared = wa.intersection(&wb).filter(|w| !w.is_empty()).count();
    if wa == wb {
        return shared > 0;
    }
    // One says more than the other: `Garage rent due` is not `Rent due`, so
    // one common word is too little.
    (wa.is_subset(&wb) || wb.is_subset(&wa))
        && shared >= 2
        && wa.len().min(wb.len()) * 2 > wa.len().max(wb.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m<'a>(what: &'a str, place: &'a str) -> Matter<'a> {
        Matter {
            date: crate::parse_iso_date("2027-08-12").unwrap(),
            subject: Some("mobile-1"),
            what,
            action: None,
            place,
            per_document: false,
        }
    }

    #[test]
    fn one_matter_in_other_words_is_one_line() {
        let items = [
            m("Minimum term ends", "sheet"),
            m("Something else", "sheet"),
            m("Last day of the minimum term (12.08.2027)", "a.md"),
            m("minimum contract term ends", "b.md"),
        ];
        assert_eq!(same_deadlines(&items), [vec![0, 2, 3], vec![1]]);
        assert_eq!(same_deadlines(&[]), Vec::<Vec<usize>>::new());
    }

    #[test]
    fn whatever_may_be_two_deadlines_stays_two_lines() {
        let two = |a: Matter<'_>, b: Matter<'_>| assert_eq!(same_deadlines(&[a, b]).len(), 2);
        two(m("Minimum term ends", "x"), m("Minimum term starts", "y"));
        two(m("Trial ends", "x"), m("Contract ends", "y"));
        two(m("Rent due", "x"), m("Garage rent due", "y"));
        two(m("Invoice 4711 due", "x"), m("Invoice 4712 due", "y"));
        // One paper lists both; the words alone say nothing.
        two(m("Rent due", "x"), m("Rent due", "x"));
        two(m("Due", "x"), m("Deadline", "y"));
        let other = |f: fn(&mut Matter<'_>)| {
            let mut b = m("Rent due", "y");
            f(&mut b);
            two(m("Rent due", "x"), b);
        };
        other(|b| b.date += chrono::Duration::days(1));
        other(|b| b.subject = Some("mobile-2"));
        other(|b| b.subject = None);
        // Two invoices due on one day; one invoice and the ledger's line on
        // it are one.
        let bill = |place, per_document, action| Matter {
            per_document,
            action,
            ..m("Invoice due", place)
        };
        two(bill("x", true, None), bill("y", true, None));
        assert_eq!(
            same_deadlines(&[bill("x", true, None), bill("y", false, None)]).len(),
            1
        );
        two(
            bill("x", false, Some("Pay 120.00 EUR")),
            bill("y", true, Some("Pay 130.00 EUR")),
        );
    }
}
