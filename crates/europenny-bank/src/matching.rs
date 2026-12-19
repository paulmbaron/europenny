//! When two bookings from different sources are one booking.
//!
//! A CSV row and a booking a session read from a statement never carry the
//! same text: the statement shortens the payee, drops the IBAN or prints
//! the purpose on two lines. Within CSV imports the content hash decides
//! (see the store). Between a statement and anything else this rule does:
//!
//! Two bookings are one when all of these hold:
//! 1. **the same account** ([`same_account`]): the identifiers are equal
//!    after removing spaces and case, or one is an IBAN whose last ten
//!    places are the other, an account number of at least six characters,
//!    padded with zeros (as a German IBAN ends with the account number);
//! 2. **the same amount** in minor units and the same currency;
//! 3. **the same day**: equal booking dates, or the booking date of one is
//!    the value date of the other;
//! 4. **no conflicting reference**: when both purposes carry references (a
//!    word of at least five characters that holds a digit), they share one;
//! 5. **the same counterparty or the same purpose**: the payee names,
//!    normalized as for series (legal forms, digits and anything after `//`
//!    dropped), are equal or the words of one are all among the words of the
//!    other with at least one word of four letters or more; or the purposes
//!    are equal word for word, or share a reference.
//!
//! # Pairing
//! Two ways, by what the period proves.
//!
//! Inside a period whose printed balances are proven
//! ([`pair_by_date_and_amount`]), the date the statement balances by,
//! amount and currency decide, counted: the statement is complete for the
//! period, so a stored booking of that day and amount is one of its lines.
//! Text only chooses among equal candidates which source text is attached.
//! A line and a stored booking left over that lie at most [`NEAR_DAYS`]
//! apart with the same amount ([`near`]) are offered to the person, never
//! merged.
//!
//! Where nothing proves completeness ([`pair_carefully`]), equal keys
//! ([`same_key`]) pair, counted, and a line pairs with a stored booking of
//! the same day and amount only when it is the only such candidate and the
//! texts are alike by the rule above; any other candidate of the same day
//! and amount leaves the line undecided. Never merged on amount alone.
//!
//! Where it can be wrong: in a proven period two bookings of equal date and
//! amount are told apart only by text, which changes which text is
//! attached, never the sums. Outside proven periods a booking dated more
//! than [`NEAR_DAYS`] apart by two sources, or printed with nothing alike,
//! looks new.

use crate::date::Date;
use crate::normalize::{fold_tokens, normalize_payee};

/// Spaces removed, uppercase.
pub fn normalize_account(account: &str) -> String {
    account
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_uppercase)
        .collect()
}

/// Two letters, two digits, then letters and digits: the shape of an IBAN.
fn iban_like(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 12
        && b[..2].iter().all(u8::is_ascii_uppercase)
        && b[2..4].iter().all(u8::is_ascii_digit)
        && b.iter().all(u8::is_ascii_alphanumeric)
}

/// True when two account identifiers name the same account (rule 1 of the
/// module docs). Empty identifiers never match.
pub fn same_account(a: &str, b: &str) -> bool {
    let (a, b) = (normalize_account(a), normalize_account(b));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    let (long, short) = if a.len() >= b.len() { (a, b) } else { (b, a) };
    let short = short.trim_start_matches('0');
    // The account number fills the IBAN's last ten places, zero-padded.
    let padded = format!("{short:0>10}");
    iban_like(&long)
        && !iban_like(short)
        && short.len() >= 6
        && short.chars().all(|c| c.is_ascii_alphanumeric())
        && long.ends_with(&padded)
}

/// True when `file`, an account as an export names it, is probably the
/// stored account `stored` in another form without being the same by
/// [`same_account`]: its trailing digits (at least four, after any mask
/// such as `*`, `x` or `.`) end the stored account's digits. The person
/// must name it as stored; it is never taken for it silently. A pure
/// decision on the strings.
pub fn account_resembles(file: &str, stored: &str) -> bool {
    let (f, s) = (normalize_account(file), normalize_account(stored));
    if f.is_empty() || s.is_empty() || f == s || same_account(&f, &s) {
        return false;
    }
    let tail: String = {
        let mut t: Vec<char> = f.chars().rev().take_while(char::is_ascii_digit).collect();
        t.reverse();
        t.into_iter().collect()
    };
    let stored_digits: String = s.chars().filter(char::is_ascii_digit).collect();
    tail.len() >= 4 && tail.len() < stored_digits.len() && stored_digits.ends_with(&tail)
}

/// Why `account`, a profile's `default_account`, cannot name an account:
/// it must be an IBAN or an account number of at least six digits, so it
/// can match the account of a statement or another export. A pure
/// decision on the string.
pub fn default_account_problem(account: &str) -> Option<String> {
    let a = normalize_account(account);
    let number = a.len() >= 6 && a.chars().all(|c| c.is_ascii_digit());
    (!(iban_like(&a) || number)).then(|| {
        "default_account must be the IBAN or the account number (at least 6 digits), not a label: a label never matches the account of a statement or another export".to_string()
    })
}

/// True when two payee names name the same counterparty (rule 5).
pub fn counterparty_match(a: &str, b: &str) -> bool {
    let (na, nb) = (normalize_payee(a), normalize_payee(b));
    if na.is_empty() || nb.is_empty() {
        return false;
    }
    if na == nb {
        return true;
    }
    let ta: Vec<&str> = na.split_whitespace().collect();
    let tb: Vec<&str> = nb.split_whitespace().collect();
    let (small, large) = if ta.len() <= tb.len() {
        (ta, tb)
    } else {
        (tb, ta)
    };
    small.iter().any(|t| t.chars().count() >= 4) && small.iter().all(|t| large.contains(t))
}

/// The references in a text: words of at least five characters that hold
/// a digit, folded to lowercase, in order, each once.
pub fn references(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in fold_tokens(text) {
        if t.chars().count() >= 5 && t.chars().any(|c| c.is_ascii_digit()) && !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

/// How two purposes relate (rules 4 and 5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PurposeRelation {
    /// Equal word for word, or sharing a reference.
    Same,
    /// Both carry references and share none: not the same booking.
    Differ,
    /// Nothing either way (one is empty, or no references to compare).
    Unknown,
}

/// Compare two purposes.
pub fn purpose_relation(a: Option<&str>, b: Option<&str>) -> PurposeRelation {
    let (Some(a), Some(b)) = (a, b) else {
        return PurposeRelation::Unknown;
    };
    let (ta, tb) = (fold_tokens(a), fold_tokens(b));
    if ta.is_empty() || tb.is_empty() {
        return PurposeRelation::Unknown;
    }
    if ta == tb {
        return PurposeRelation::Same;
    }
    let (ra, rb) = (references(a), references(b));
    if ra.is_empty() || rb.is_empty() {
        PurposeRelation::Unknown
    } else if ra.iter().any(|r| rb.contains(r)) {
        PurposeRelation::Same
    } else {
        PurposeRelation::Differ
    }
}

/// True when two purposes are the same text or share a reference.
pub fn purpose_match(a: &str, b: &str) -> bool {
    purpose_relation(Some(a), Some(b)) == PurposeRelation::Same
}

/// What the rule compares of one booking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BookingKey {
    /// Account identifier.
    pub account: String,
    /// Booking date.
    pub date: Date,
    /// Value date, when known.
    pub value_date: Option<Date>,
    /// Signed amount in minor units.
    pub amount_minor: i64,
    /// ISO currency code.
    pub currency: String,
    /// Counterparty name.
    pub payee: String,
    /// Purpose text.
    pub purpose: Option<String>,
}

impl BookingKey {
    fn same_day(&self, other: &BookingKey) -> bool {
        self.date == other.date
            || self.value_date == Some(other.date)
            || other.value_date == Some(self.date)
    }
}

/// True when two bookings have the same key: the same account, booking
/// date, amount and currency, and the same counterparty and purpose once
/// normalized (payee as for series, purpose folded word for word; no
/// purpose on both sides is the same purpose). Equal keys are the same
/// booking, counted: within one source equal rows are separate bookings.
pub fn same_key(a: &BookingKey, b: &BookingKey) -> bool {
    a.date == b.date
        && a.amount_minor == b.amount_minor
        && a.currency == b.currency
        && same_account(&a.account, &b.account)
        && normalize_payee(&a.payee) == normalize_payee(&b.payee)
        && a.purpose.as_deref().map(fold_tokens).unwrap_or_default()
            == b.purpose.as_deref().map(fold_tokens).unwrap_or_default()
}

/// True when `a` and `b` are probably one booking (rules 1 to 5).
pub fn same_booking(a: &BookingKey, b: &BookingKey) -> bool {
    if a.amount_minor != b.amount_minor
        || a.currency != b.currency
        || !a.same_day(b)
        || !same_account(&a.account, &b.account)
    {
        return false;
    }
    match purpose_relation(a.purpose.as_deref(), b.purpose.as_deref()) {
        PurposeRelation::Differ => false,
        PurposeRelation::Same => true,
        PurposeRelation::Unknown => counterparty_match(&a.payee, &b.payee),
    }
}

/// The outcome of pairing for one new booking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pairing {
    /// No stored booking is this one.
    New,
    /// It is this stored booking (index into the stored list).
    Paired(usize),
    /// It is probably one of these stored bookings, not certainly; the
    /// person decides.
    Undecided(Vec<usize>),
}

/// How many days apart a line and a stored booking may be and still be
/// offered as one booking seen twice (never merged on that alone).
pub const NEAR_DAYS: i64 = 2;

/// The fewest days between any date of `a` and any date of `b` (booking
/// and value dates).
pub fn days_apart(a: &BookingKey, b: &BookingKey) -> i64 {
    let da = [Some(a.date), a.value_date];
    let db = [Some(b.date), b.value_date];
    da.iter()
        .flatten()
        .flat_map(|x| db.iter().flatten().map(move |y| x.days_since(*y).abs()))
        .min()
        .unwrap_or(i64::MAX)
}

/// True when `a` and `b` could be one booking seen twice: the same
/// account, amount and currency, at most [`NEAR_DAYS`] apart.
pub fn near(a: &BookingKey, b: &BookingKey) -> bool {
    a.amount_minor == b.amount_minor
        && a.currency == b.currency
        && same_account(&a.account, &b.account)
        && days_apart(a, b) <= NEAR_DAYS
}

/// How alike two texts are: the words payee and purpose share, folded.
/// Only chooses among bookings already equal in date and amount.
pub fn text_closeness(a: &BookingKey, b: &BookingKey) -> usize {
    let words = |k: &BookingKey| -> Vec<String> {
        let mut w: Vec<String> = fold_tokens(&k.payee)
            .into_iter()
            .chain(k.purpose.as_deref().map(fold_tokens).unwrap_or_default())
            .collect();
        w.sort();
        w.dedup();
        w
    };
    let wb = words(b);
    words(a).iter().filter(|x| wb.contains(x)).count()
}

/// Pairing inside a period whose printed balances are proven: the date
/// `date_of` gives (booking or value date, as the statement balances),
/// amount and currency decide, counted, one to one. Among equal candidates
/// the closest text is taken; that only chooses which source text is
/// attached, never the sums. Returns per entry of `new` the index of its
/// stored booking, or none.
pub fn pair_by_date_and_amount(
    new: &[BookingKey],
    stored: &[BookingKey],
    date_of: &dyn Fn(&BookingKey) -> Date,
) -> Vec<Option<usize>> {
    let mut pairs: Vec<(usize, usize, usize)> = Vec::new();
    for (i, n) in new.iter().enumerate() {
        for (k, s) in stored.iter().enumerate() {
            if date_of(n) == date_of(s)
                && n.amount_minor == s.amount_minor
                && n.currency == s.currency
                && same_account(&n.account, &s.account)
            {
                pairs.push((text_closeness(n, s), i, k));
            }
        }
    }
    // Closest text first; ties in list order.
    pairs.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let mut out = vec![None; new.len()];
    let mut used = vec![false; stored.len()];
    for (_, i, k) in pairs {
        if out[i].is_none() && !used[k] {
            out[i] = Some(k);
            used[k] = true;
        }
    }
    out
}

/// Pairing where nothing proves completeness: only where certain. Equal
/// keys ([`same_key`]) pair, counted. A line left over pairs with a stored
/// booking of the same day and amount only when that booking is its only
/// such candidate, the text is similar ([`same_booking`]) and no other line
/// names it; any other stored booking of the same day and amount makes the
/// line [`Pairing::Undecided`]. Never merged on amount alone.
pub fn pair_carefully(new: &[BookingKey], stored: &[BookingKey]) -> Vec<Pairing> {
    let mut out = vec![Pairing::New; new.len()];
    let mut used = vec![false; stored.len()];
    for (i, n) in new.iter().enumerate() {
        if let Some(k) = (0..stored.len()).find(|k| !used[*k] && same_key(n, &stored[*k])) {
            used[k] = true;
            out[i] = Pairing::Paired(k);
        }
    }
    let candidates: Vec<Vec<usize>> = new
        .iter()
        .enumerate()
        .map(|(i, n)| {
            if out[i] != Pairing::New {
                return Vec::new();
            }
            (0..stored.len())
                .filter(|k| {
                    let s = &stored[*k];
                    !used[*k]
                        && n.amount_minor == s.amount_minor
                        && n.currency == s.currency
                        && n.same_day(s)
                        && same_account(&n.account, &s.account)
                })
                .collect()
        })
        .collect();
    for (i, c) in candidates.iter().enumerate() {
        match c.as_slice() {
            [] => {}
            [k] if same_booking(&new[i], &stored[*k])
                && candidates.iter().filter(|o| o.contains(k)).count() == 1 =>
            {
                out[i] = Pairing::Paired(*k);
            }
            _ => out[i] = Pairing::Undecided(c.clone()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(account: &str, date: &str, amount: i64, payee: &str, purpose: &str) -> BookingKey {
        BookingKey {
            account: account.into(),
            date: Date::parse_iso(date).unwrap(),
            value_date: None,
            amount_minor: amount,
            currency: "EUR".into(),
            payee: payee.into(),
            purpose: (!purpose.is_empty()).then(|| purpose.to_string()),
        }
    }

    #[test]
    fn accounts_match_by_number_or_iban_tail() {
        assert!(same_account(
            "DE00 1234 5678 0012 3456 78",
            "DE00123456780012345678"
        ));
        assert!(same_account("de00123456780012345678", "12345678"));
        assert!(same_account("DE00123456780012345678", "0012345678"));
        assert!(same_account("giro", "GIRO"));
        assert!(!same_account("DE00123456780012345678", "345678"));
        assert!(!same_account("DE00123456780012345678", "45678"));
        assert!(!same_account(
            "DE00123456780012345678",
            "DE99123456780012345678"
        ));
        assert!(!same_account("1234567890", "234567890"));
        assert!(!same_account("", ""));
        assert_eq!(normalize_account(" de00 12 "), "DE0012");
    }

    #[test]
    fn counterparties_and_purposes() {
        assert!(counterparty_match(
            "Beispiel Fitness GmbH",
            "BEISPIEL FITNESS"
        ));
        assert!(counterparty_match(
            "VISA BEISPIELMARKT 4711//MUSTERSTADT",
            "Beispielmarkt"
        ));
        assert!(!counterparty_match(
            "Beispiel Fitness GmbH",
            "Anderer Verein"
        ));
        assert!(!counterparty_match("AB", "AB CD"));
        assert!(!counterparty_match("", "x"));
        assert!(purpose_match("Miete 10/2026 Whg 3", "MIETE 10/2026 WHG 3"));
        assert!(purpose_match(
            "Ref. 20261001-77 Beitrag",
            "Beitrag 20261001"
        ));
        assert!(!purpose_match("Beitrag 10/2026", "Beitrag 11/2026"));
        assert!(!purpose_match("", "x"));
    }

    #[test]
    fn references_and_purpose_relations() {
        assert_eq!(
            references("Ref. RE-20261001 Kd 12345 Beitrag 10/2026 re20261001"),
            ["20261001", "12345", "re20261001"]
        );
        assert!(references("Beitrag Oktober").is_empty());
        use PurposeRelation::{Differ, Same, Unknown};
        assert_eq!(purpose_relation(Some("Rechnung 4711-AB"), None), Unknown);
        assert_eq!(
            purpose_relation(Some("Rechnung 47110"), Some("RECHNUNG 47110")),
            Same
        );
        assert_eq!(
            purpose_relation(Some("Rechnung 47110"), Some("Rechnung 47111")),
            Differ
        );
        assert_eq!(
            purpose_relation(Some("Rechnung 47110"), Some("Danke")),
            Unknown
        );
        assert_eq!(purpose_relation(Some(" "), Some("47110")), Unknown);
    }

    #[test]
    fn one_booking_from_csv_and_statement() {
        let csv = key(
            "1234567890",
            "2026-10-01",
            -4_990,
            "Beispiel Fitness GmbH",
            "Ref. 111/222 BEITRAG 10.2026",
        );
        let stmt = key(
            "DE00 1000 0000 1234 5678 90",
            "2026-10-01",
            -4_990,
            "BEISPIEL FITNESS",
            "",
        );
        assert!(same_booking(&csv, &stmt));
        let mut other_day = stmt.clone();
        other_day.date = Date::parse_iso("2026-10-02").unwrap();
        assert!(!same_booking(&csv, &other_day));
        other_day.value_date = Date::parse_iso("2026-10-01").ok();
        assert!(same_booking(&csv, &other_day));
        let mut other_amount = stmt.clone();
        other_amount.amount_minor = -4_991;
        assert!(!same_booking(&csv, &other_amount));
        // A payee printed differently, but the purpose carries the reference.
        let by_purpose = key(
            "1234567890",
            "2026-10-01",
            -4_990,
            "BF Club",
            "Ref. 111/222 BEITRAG",
        );
        assert!(!same_booking(&csv, &by_purpose));
        let by_ref = key(
            "1234567890",
            "2026-10-01",
            -4_990,
            "BF Club",
            "20261001 Beitrag",
        );
        let csv_ref = key(
            "1234567890",
            "2026-10-01",
            -4_990,
            "Beispiel",
            "Beitrag 20261001",
        );
        assert!(same_booking(&by_ref, &csv_ref));
    }

    #[test]
    fn differing_references_are_two_bookings_whatever_the_payee() {
        let a = key(
            "1234567890",
            "2026-10-05",
            -12_000,
            "Beispiel Versand",
            "Rechnung 47110",
        );
        let b = key(
            "1234567890",
            "2026-10-05",
            -12_000,
            "Beispiel Versand GmbH",
            "Rechnung 47111",
        );
        assert!(!same_booking(&a, &b));
        let mut without = b.clone();
        without.purpose = None;
        assert!(same_booking(&a, &without));
    }

    #[test]
    fn careful_pairing_merges_only_what_is_certain() {
        use Pairing::{New, Paired, Undecided};
        let coffee = key("giro", "2026-10-03", -350, "Cafe Beispiel", "");
        assert!(same_key(&coffee, &coffee));
        // Two on each side: two pairs; three lines: one new.
        let two = vec![coffee.clone(), coffee.clone()];
        assert_eq!(pair_carefully(&two, &two), [Paired(0), Paired(1)]);
        let three = vec![coffee.clone(), coffee.clone(), coffee.clone()];
        // The third coffee has no stored candidate left: new.
        assert_eq!(pair_carefully(&three, &two), [Paired(0), Paired(1), New]);
        // A shortened payee on the same day and amount, the only candidate:
        // the same booking.
        let shop = key("1234567890", "2026-10-03", -350, "Beispielmarkt", "");
        let csv_shop = key(
            "1234567890",
            "2026-10-03",
            -350,
            "VISA BEISPIELMARKT 4711//MUSTERSTADT",
            "",
        );
        assert_eq!(
            pair_carefully(std::slice::from_ref(&shop), std::slice::from_ref(&csv_shop)),
            [Paired(0)]
        );
        // Same day and amount, nothing alike: never merged, undecided.
        let kiosk = key("1234567890", "2026-10-03", -350, "Kiosk am Markt", "");
        assert_eq!(
            pair_carefully(
                std::slice::from_ref(&kiosk),
                std::slice::from_ref(&csv_shop)
            ),
            [Undecided(vec![0])]
        );
        // Two candidates: undecided, both offered.
        assert_eq!(
            pair_carefully(
                std::slice::from_ref(&shop),
                &[csv_shop.clone(), csv_shop.clone()]
            ),
            [Undecided(vec![0, 1])]
        );
        // An equal key wins.
        assert_eq!(
            pair_carefully(std::slice::from_ref(&shop), &[csv_shop, shop.clone()]),
            [Paired(1)]
        );
        // Another day: new.
        let other = key("giro", "2026-10-09", -100, "Kiosk", "");
        assert_eq!(pair_carefully(&[other], &two), [New]);
    }

    #[test]
    fn proven_pairing_goes_by_date_and_amount() {
        let line = key("giro", "2026-10-03", -350, "Beispielmarkt", "");
        let stored = [
            key("giro", "2026-10-03", -350, "Kiosk", ""),
            key("giro", "2026-10-03", -350, "BEISPIELMARKT MUSTERSTADT", ""),
            key("giro", "2026-10-04", -350, "Beispielmarkt", ""),
        ];
        let by_booking = |k: &BookingKey| k.date;
        // The closest text among equal date and amount; another day never.
        assert_eq!(
            pair_by_date_and_amount(std::slice::from_ref(&line), &stored, &by_booking),
            [Some(1)]
        );
        let two = [line.clone(), line.clone()];
        assert_eq!(
            pair_by_date_and_amount(&two, &stored, &by_booking),
            [Some(1), Some(0)]
        );
        // By value date when the statement balances by value date.
        let mut late = stored[2].clone();
        late.value_date = Date::parse_iso("2026-10-03").ok();
        let by_value = |k: &BookingKey| k.value_date.unwrap_or(k.date);
        assert_eq!(
            pair_by_date_and_amount(std::slice::from_ref(&line), &[late.clone()], &by_value),
            [Some(0)]
        );
        assert_eq!(
            pair_by_date_and_amount(std::slice::from_ref(&line), &[late], &by_booking),
            [None]
        );
        // Near: two days apart at most, same amount.
        assert!(near(&line, &stored[2]));
        let far = key("giro", "2026-10-06", -350, "Beispielmarkt", "");
        assert!(!near(&line, &far));
        assert_eq!(days_apart(&line, &far), 3);
        assert!(text_closeness(&line, &stored[1]) > text_closeness(&line, &stored[0]));
    }
}
