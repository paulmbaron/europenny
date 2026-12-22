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

/// `items` with those that are one deadline in one group, in the order of
/// their first member; that member is the one to show.
pub fn same_deadlines<T>(items: Vec<T>, matter: impl Fn(&T) -> Matter<'_>) -> Vec<Vec<T>> {
    let mut groups: Vec<Vec<T>> = Vec::new();
    for item in items {
        let one = |g: &Vec<T>| g.iter().all(|x| same(&matter(x), &matter(&item)));
        match groups.iter().position(one) {
            Some(i) => groups[i].push(item),
            None => groups.push(vec![item]),
        }
    }
    groups
}

/// The words of a text, in any order and case.
pub(crate) fn words(text: &str) -> BTreeSet<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// The same words, and the same action or none on one side.
pub(crate) fn same(a: &Matter<'_>, b: &Matter<'_>) -> bool {
    a.date == b.date
        && a.subject.is_some()
        && a.subject == b.subject
        && a.place != b.place
        && !(a.per_document && b.per_document)
        && words(a.what) == words(b.what)
        && match (a.action, b.action) {
            (Some(x), Some(y)) => words(x) == words(y),
            _ => true,
        }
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

    fn groups(items: Vec<Matter<'_>>) -> Vec<Vec<String>> {
        same_deadlines(items, |m| m.clone())
            .into_iter()
            .map(|g| g.iter().map(|m| m.place.to_string()).collect())
            .collect()
    }

    #[test]
    fn one_matter_in_the_same_words_is_one_line() {
        let items = vec![
            m("Minimum term ends", "sheet"),
            m("Something else", "sheet"),
            m("minimum term ends.", "a.md"),
            m("Ends: minimum term", "b.md"),
        ];
        let want = [vec!["sheet", "a.md", "b.md"], vec!["sheet"]];
        assert_eq!(groups(items), want);
        assert!(groups(vec![]).is_empty());
    }

    #[test]
    fn whatever_may_be_two_deadlines_stays_two_lines() {
        let two = |a: Matter<'_>, b: Matter<'_>| assert_eq!(groups(vec![a, b]).len(), 2);
        two(m("Minimum term ends", "x"), m("Minimum term starts", "y"));
        two(
            m("Minimum term ends", "x"),
            m("Last day to cancel before the minimum term ends", "y"),
        );
        two(
            m("Premium due", "x"),
            m("Premium due, last day to object", "y"),
        );
        two(m("Rent due", "x"), m("Garage rent due", "y"));
        two(m("Invoice 4711 due", "x"), m("Invoice 4712 due", "y"));
        // One title, two things to do.
        let to_do = |place, action| Matter {
            action: Some(action),
            ..m("Minimum term ends", place)
        };
        two(
            to_do("x", "Cancel in writing"),
            to_do("y", "Return the car"),
        );
        assert_eq!(
            groups(vec![to_do("x", "Cancel"), to_do("y", "cancel")]).len(),
            1
        );
        assert_eq!(
            groups(vec![to_do("x", "Cancel"), m("Minimum term ends", "y")]).len(),
            1
        );
        // One paper lists both; the words alone say nothing.
        two(m("Rent due", "x"), m("Rent due", "x"));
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
            groups(vec![bill("x", true, None), bill("y", false, None)]).len(),
            1
        );
        two(
            bill("x", false, Some("Pay 120.00 EUR")),
            bill("y", true, Some("Pay 130.00 EUR")),
        );
    }
}
