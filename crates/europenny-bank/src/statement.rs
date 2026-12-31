//! Booking lists a session read from a statement (a PDF, a screenshot, a
//! photographed paper statement), and the check before they are stored.
//!
//! The tool does not read the statement. It checks what can be checked
//! without understanding it: the bookings add up to the printed balance,
//! every booking lies in the period, nothing is in the list twice by
//! mistake, what is already stored (from a CSV export or an earlier
//! statement) is paired with the line it is, every stored booking of the
//! account and currency in the period is on the list, and the statement
//! continues the previous one of the account and currency. A list that does
//! not add up is refused with the difference.
//!
//! A statement speaks only for the bookings of its account in its own
//! currency, and two statements meet only when account and currency agree:
//! some banks keep several currencies under one account number.
//!
//! What it cannot catch: errors that cancel out (a booking left out and
//! another one read too high by the same amount), a booking given a wrong
//! date inside the period, and a closing balance the session computed
//! itself instead of reading it. The draft therefore says where on the
//! statement the two balances are printed (`balances_at`).
//!
//! The draft is TOML, like a profile. TOML keeps integers and decimals
//! apart, so an amount written as `-49.90` is refused instead of read as
//! something else, and strings are quoted, so nothing is guessed from a bare
//! value:
//!
//! ```toml
//! account = "Girokonto Beispielbank"        # a name the person recognises
//! account_id = "DE00 1000 0000 1234 5678 90" # the IBAN or account number as printed
//! currency = "EUR"                           # default EUR
//! from = "2026-10-01"                        # statement period
//! to = "2026-10-31"
//! opening_balance = 125000                   # minor units, as printed; optional
//! closing_balance = 116510                   # minor units, as printed; optional
//! balances_at = "page 1 top: alter Kontostand; page 2 bottom: neuer Kontostand"
//! balance_by = "booking_date"               # or "value_date": which date the balances follow
//! source = "finanzen/akten/2026-10-31-auszug.pdf" # the filed statement
//! bookings = [
//!   { date = "2026-10-01", amount = -4990, counterparty = "Beispiel Fitness GmbH", purpose = "Beitrag 10/2026", kind = "direct_debit" },
//!   { date = "2026-10-02", value_date = "2026-10-01", amount = -3500, counterparty = "Beispielmarkt", kind = "card" },
//! ]
//! ```
//!
//! A booking also takes `iban` (the counterparty's), and, when the check
//! asks for it, `same_as = "<stored booking id>"` (this line is that stored
//! booking) or `new = true` (it is none of the candidates). `kind` is one
//! of the kinds of a profile (`direct_debit`, `transfer`, `standing_order`,
//! `card`, `cash`, `credit`, `refund`, `interest`, `returned_debit`,
//! `other`).
//!
//! A statement never retires a stored booking. A balance-checked statement
//! (both balances printed, `balances_at` given, the bookings add up) is
//! complete for its period: a stored booking of the account and currency in
//! the period that no line is blocks the write, until the draft is
//! corrected, a line says `same_as`, or the person retires the booking with
//! its own command.
//! A list without proven balances proves nothing about completeness: stored
//! bookings it does not show are counted in a warning and stay.
//!
//! `same_as` names a live booking of the account with the same amount and
//! currency, at most [`NEAR_DAYS`] days from the line, that no other line
//! of the list names and that no balance-checked statement of another
//! period has as its line.
//!
//! The opening balance is the balance at the start of `from`, the closing
//! balance the balance at the end of `to`: two statements whose periods
//! meet (one ends on the 31st, the next starts on the 1st) join without a
//! gap. A statement whose balances follow value dates says
//! `balance_by = "value_date"`; its lines and the stored bookings are then
//! placed in the period by value date where one is known. Without
//! `balance_by` the check goes by booking date and says so.

use serde::{Deserialize, Serialize};

use crate::amount::format_amount;
use crate::date::Date;
use crate::error::{BankError, Result};
use crate::findings::masked_account;
use crate::matching::{
    BookingKey, NEAR_DAYS, Pairing, days_apart, near, normalize_account, pair_by_date_and_amount,
    pair_carefully, same_account,
};
use crate::model::{ParsedRow, TxKind};
use crate::normalize::{collapse_ws, normalize_iban, normalize_payee};
use crate::probe::mask_numbers;

/// Most entries listed per section of a check.
pub const CHECK_LISTED: usize = 15;

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum DateIn {
    Text(String),
    Toml(toml::value::Datetime),
}

impl DateIn {
    fn date(&self, what: &str) -> Result<Date> {
        let s = match self {
            DateIn::Text(s) => s.trim().to_string(),
            DateIn::Toml(d) => d.to_string(),
        };
        Date::parse_iso(&s)
            .map_err(|_| BankError::Refused(format!("{what}: {s:?} is not a date YYYY-MM-DD")))
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BookingIn {
    date: DateIn,
    value_date: Option<DateIn>,
    amount: i64,
    counterparty: String,
    purpose: Option<String>,
    iban: Option<String>,
    kind: String,
    same_as: Option<String>,
    new: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DraftIn {
    account: String,
    account_id: Option<String>,
    currency: Option<String>,
    from: DateIn,
    to: DateIn,
    opening_balance: Option<i64>,
    closing_balance: Option<i64>,
    balances_at: Option<String>,
    balance_by: Option<String>,
    source: String,
    #[serde(default)]
    bookings: Vec<BookingIn>,
    /// No longer part of the format; present only to refuse it with a hint.
    supersedes: Option<toml::Value>,
}

/// One booking of a statement draft.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DraftBooking {
    /// Position in the list, from 1.
    pub n: usize,
    /// Booking date.
    pub date: Date,
    /// Value date, when printed.
    pub value_date: Option<Date>,
    /// Signed amount in minor units; negative is money leaving.
    pub amount_minor: i64,
    /// Counterparty as printed.
    pub counterparty: String,
    /// Purpose as printed.
    pub purpose: Option<String>,
    /// Counterparty IBAN, normalized.
    pub iban: Option<String>,
    /// The kind.
    pub kind: TxKind,
    /// The stored booking this line is, as the draft says.
    pub same_as: Option<String>,
    /// The draft says this line is none of the stored bookings.
    pub new: bool,
}

/// A balance-checked statement that has a booking as one of its lines.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProvenBy {
    /// The statement's row id.
    pub statement_id: i64,
    /// Its period.
    pub from: Date,
    /// Its period.
    pub to: Date,
    /// Its file.
    pub source_file: String,
}

impl ProvenBy {
    /// How a message names the statement.
    pub fn label(&self) -> String {
        format!(
            "the balance-checked statement {} ({} to {})",
            self.source_file, self.from, self.to
        )
    }
}

/// Which date a statement's balances follow.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BalanceBy {
    /// Booking dates (the usual case).
    BookingDate,
    /// Value dates.
    ValueDate,
}

impl BalanceBy {
    /// The name in a draft: `booking_date` or `value_date`.
    pub fn as_str(self) -> &'static str {
        match self {
            BalanceBy::BookingDate => "booking_date",
            BalanceBy::ValueDate => "value_date",
        }
    }

    /// The date of a booking that places it in a period.
    pub fn date_of(self, date: Date, value_date: Option<Date>) -> Date {
        match self {
            BalanceBy::BookingDate => date,
            BalanceBy::ValueDate => value_date.unwrap_or(date),
        }
    }
}

/// A statement draft as the session wrote it, parsed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatementDraft {
    /// The account's name.
    pub account_label: String,
    /// The account identifier as printed, spaces removed.
    pub account_id: Option<String>,
    /// ISO currency code.
    pub currency: String,
    /// First day of the statement period.
    pub from: Date,
    /// Last day of the statement period.
    pub to: Date,
    /// Opening balance as printed.
    pub opening_minor: Option<i64>,
    /// Closing balance as printed.
    pub closing_minor: Option<i64>,
    /// Where on the statement the two balances are printed.
    pub balances_at: Option<String>,
    /// Which date the balances follow, as the draft says; `None` when it
    /// does not say (checked by booking date).
    pub balance_by: Option<BalanceBy>,
    /// The statement file, relative to the data folder.
    pub source: String,
    /// The bookings.
    pub bookings: Vec<DraftBooking>,
    /// The draft as written, kept with the statement.
    pub text: String,
}

/// Why a source path cannot name a file inside the data folder; `None`
/// when it can. A pure decision on the string: relative, forward or
/// backward slashes, no drive, no `..` or `.` segment, no empty segment.
pub fn source_path_problem(source: &str) -> Option<String> {
    let s = source.trim();
    if s.is_empty() {
        return Some("source is empty: give the statement file's path in the data folder".into());
    }
    if s.starts_with(['/', '\\']) || s.contains(':') {
        return Some(format!(
            "source {s:?} is absolute or names a drive; give the path inside the data folder"
        ));
    }
    if s.split(['/', '\\'])
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Some(format!(
            "source {s:?} contains `..`, `.` or an empty segment"
        ));
    }
    None
}

/// Parse a statement draft. Field errors name the field; an amount with a
/// decimal point is refused with the hint that amounts are minor units.
pub fn parse_statement_draft(text: &str) -> Result<StatementDraft> {
    let d: DraftIn = toml::from_str(text).map_err(|e| {
        let m = e.to_string();
        let hint = if m.contains("float") || m.contains("floating") {
            " Amounts and balances are whole numbers of minor units (cents): -49.90 EUR is -4990."
        } else {
            ""
        };
        BankError::Refused(format!(
            "the booking list does not parse: {}{hint}",
            collapse_ws(&m)
        ))
    })?;
    if d.supersedes.is_some() {
        return Err(BankError::Refused(
            "supersedes is no longer part of a booking list: a statement cannot retire a stored booking. Correct the draft, add same_as to the line that is the stored booking, or, if the person says a stored booking is wrong, they retire it themselves (booking_retire, or `europenny bank retire`)".to_string(),
        ));
    }
    let mut bookings = Vec::with_capacity(d.bookings.len());
    for (i, b) in d.bookings.into_iter().enumerate() {
        let n = i + 1;
        let kind = TxKind::parse(b.kind.trim()).ok_or_else(|| {
            BankError::Refused(format!(
                "booking {n}: kind {:?} is not one of {}",
                b.kind,
                TxKind::ALL.map(TxKind::as_str).join(", ")
            ))
        })?;
        bookings.push(DraftBooking {
            n,
            date: b.date.date(&format!("booking {n}: date"))?,
            value_date: b
                .value_date
                .map(|v| v.date(&format!("booking {n}: value_date")))
                .transpose()?,
            amount_minor: b.amount,
            counterparty: collapse_ws(&b.counterparty),
            purpose: b.purpose.map(|p| collapse_ws(&p)).filter(|p| !p.is_empty()),
            iban: b.iban.as_deref().and_then(normalize_iban),
            kind,
            same_as: b
                .same_as
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            new: b.new.unwrap_or(false),
        });
    }
    Ok(StatementDraft {
        account_label: collapse_ws(&d.account),
        account_id: d
            .account_id
            .map(|a| normalize_account(&a))
            .filter(|a| !a.is_empty()),
        currency: d
            .currency
            .map(|c| c.trim().to_string())
            .unwrap_or_else(|| "EUR".to_string()),
        from: d.from.date("from")?,
        to: d.to.date("to")?,
        opening_minor: d.opening_balance,
        closing_minor: d.closing_balance,
        balances_at: d
            .balances_at
            .map(|s| collapse_ws(&s))
            .filter(|s| !s.is_empty()),
        balance_by: match d.balance_by.as_deref().map(str::trim) {
            None => None,
            Some("booking_date") => Some(BalanceBy::BookingDate),
            Some("value_date") => Some(BalanceBy::ValueDate),
            Some(other) => {
                return Err(BankError::Refused(format!(
                    "balance_by {other:?} is not booking_date or value_date"
                )));
            }
        },
        source: d.source.trim().replace('\\', "/"),
        bookings,
        text: text.to_string(),
    })
}

/// A booking in the store, as the check compares it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredBooking {
    /// The transaction id.
    pub id: String,
    /// What the match rule compares.
    pub key: BookingKey,
    /// The account's display name.
    pub account_name: Option<String>,
    /// Where it came from.
    pub source_file: String,
    /// It came from a statement.
    pub from_statement: bool,
    /// A balance-checked statement that has it as a line.
    pub proven_by: Option<ProvenBy>,
}

/// One statement in the store.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StatementRecord {
    /// Row id.
    pub id: i64,
    /// Account identifier as stored (never shown in full).
    #[serde(skip)]
    pub account: String,
    /// The account as shown: its name and the end of its number.
    pub account_shown: String,
    /// Statement period.
    pub from: Date,
    /// Statement period.
    pub to: Date,
    /// ISO currency code.
    pub currency: String,
    /// Opening balance as printed.
    pub opening_minor: Option<i64>,
    /// Closing balance as printed.
    pub closing_minor: Option<i64>,
    /// Whether the bookings add up to the printed balances (and still
    /// do: accepting a held row takes the mark off).
    pub balance_checked: bool,
    /// Which date its balances follow.
    pub balance_by: BalanceBy,
    /// Why it is no longer balance-checked, when a held row was accepted
    /// into its period.
    pub proof_broken: Option<String>,
    /// The statement file.
    pub source_file: String,
    /// When it was written.
    pub written_at: String,
    /// Bookings in the list.
    pub bookings: i64,
    /// Bookings newly stored (the others were there already).
    pub imported: i64,
}

impl StatementRecord {
    /// True when the statement speaks for bookings of `account` in
    /// `currency`, or meets another statement of them: it says nothing
    /// about the account's bookings in another currency.
    pub(crate) fn speaks_for(&self, account: &str, currency: &str) -> bool {
        self.currency == currency && same_account(&self.account, account)
    }
}

/// The balance check of a draft.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Balance {
    /// The bookings add up to the printed balance: opening plus bookings
    /// equals closing.
    Checked,
    /// Opening plus bookings differs from closing by `difference_minor`
    /// (closing minus computed).
    Off {
        /// Closing balance minus opening balance plus bookings.
        difference_minor: i64,
    },
    /// A balance is not printed: there is nothing to add the bookings up to.
    NotChecked {
        /// Which balance is missing.
        reason: String,
    },
}

/// A booking of the draft that is already in the store.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct KnownBooking {
    /// Position in the draft.
    pub n: usize,
    /// The stored booking's id.
    pub id: String,
    /// Where the stored booking came from.
    pub source_file: String,
    /// The draft named it with `same_as` (else the match rule paired it).
    pub by_draft: bool,
}

/// A stored booking as a check lists it (purpose with numbers masked). It
/// has no currency of its own: a check lists only bookings in the
/// statement's currency ([`StatementCheck::currency`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BookingCandidate {
    /// The stored booking's id, for `same_as`.
    pub id: String,
    /// Booking date.
    pub date: Date,
    /// Signed amount in minor units.
    pub amount_minor: i64,
    /// Counterparty as stored.
    pub counterparty: String,
    /// Purpose as stored, long numbers masked.
    pub purpose: Option<String>,
    /// Where it came from.
    pub source_file: String,
}

impl BookingCandidate {
    fn of(s: &StoredBooking) -> BookingCandidate {
        BookingCandidate {
            id: s.id.clone(),
            date: s.key.date,
            amount_minor: s.key.amount_minor,
            counterparty: mask_numbers(&s.key.payee),
            purpose: s.key.purpose.as_deref().map(mask_numbers),
            source_file: s.source_file.clone(),
        }
    }
}

/// A line of the draft that is probably a stored booking, not certainly.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UndecidedLine {
    /// Position in the draft.
    pub n: usize,
    /// The stored bookings it could be.
    pub candidates: Vec<BookingCandidate>,
}

/// What [`check_statement`] found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StatementCheck {
    /// The account the bookings go to (never shown in full).
    #[serde(skip)]
    pub account: String,
    /// The account as shown.
    pub account_shown: String,
    /// How the account was recognised.
    pub account_note: String,
    /// Statement period.
    pub from: Date,
    /// Statement period.
    pub to: Date,
    /// ISO currency code.
    pub currency: String,
    /// Bookings in the draft.
    pub bookings: usize,
    /// Sum of debits (negative).
    pub debits_minor: i64,
    /// Sum of credits.
    pub credits_minor: i64,
    /// The balance check.
    pub balance: Balance,
    /// Where the draft says the balances are printed.
    pub balances_at: Option<String>,
    /// Which date the balances and the period follow.
    pub balance_by: BalanceBy,
    /// Bookings already stored, paired one to one (the first
    /// [`CHECK_LISTED`]).
    pub already_stored: Vec<KnownBooking>,
    /// How many are already stored.
    pub already_stored_count: usize,
    /// How many would be new.
    pub new_count: usize,
    /// Lines that are probably a stored booking but not certainly (the
    /// texts differ, or there are several candidates; the first
    /// [`CHECK_LISTED`]); each blocks writing until the draft says
    /// `same_as` or `new`.
    pub undecided: Vec<UndecidedLine>,
    /// Stored bookings of the account in the statement's currency in the
    /// period that no line is (the first [`CHECK_LISTED`]); they block
    /// writing a balance-checked statement and are only counted for one
    /// without proven balances.
    pub not_on_statement: Vec<BookingCandidate>,
    /// How many stored bookings are not on the statement.
    pub not_on_statement_count: usize,
    /// What blocks writing.
    pub errors: Vec<String>,
    /// What to tell the person; does not block writing.
    pub warnings: Vec<String>,
    /// Per booking of the draft: the stored booking it is.
    #[serde(skip)]
    pub matched: Vec<Option<String>>,
}

impl StatementCheck {
    /// True when nothing blocks writing.
    pub fn can_write(&self) -> bool {
        self.errors.is_empty()
    }

    /// True when the bookings add up to the printed balances.
    pub fn balance_checked(&self) -> bool {
        self.balance == Balance::Checked
    }
}

/// How an account is shown: its name and the end of its number.
pub fn account_shown(label: &str, account: &str) -> String {
    let masked = masked_account(account);
    if label.trim().is_empty() {
        masked
    } else if normalize_account(label) == normalize_account(account) {
        label.to_string()
    } else {
        format!("{label} ({masked})")
    }
}

/// The account the draft names, among the stored ones, by identifier
/// ([`same_account`]) only: a name alone never decides. No identifier, or
/// one that fits several stored accounts, is an error listing the stored
/// accounts (masked).
fn resolve_account(
    d: &StatementDraft,
    stored: &[StoredBooking],
    statements: &[StatementRecord],
    errors: &mut Vec<String>,
) -> (String, String) {
    let mut accounts: Vec<(&str, Option<&str>)> = Vec::new();
    let known = stored
        .iter()
        .map(|b| (b.key.account.as_str(), b.account_name.as_deref()))
        .chain(statements.iter().map(|s| (s.account.as_str(), None)));
    for (a, n) in known {
        match accounts.iter_mut().find(|(x, _)| *x == a) {
            Some(entry) => {
                if entry.1.is_none() {
                    entry.1 = n;
                }
            }
            None => accounts.push((a, n)),
        }
    }
    let shown = |(a, n): &(&str, Option<&str>)| account_shown(n.unwrap_or(""), a);
    let listing = || {
        if accounts.is_empty() {
            String::new()
        } else {
            let names: Vec<String> = accounts.iter().map(shown).collect();
            format!("; stored accounts: {}", names.join(", "))
        }
    };
    let Some(id) = &d.account_id else {
        errors.push(format!(
            "account_id is missing: give the IBAN or account number as printed on the statement; a name alone does not decide the account{}",
            listing()
        ));
        return (String::new(), "unknown (no account_id)".to_string());
    };
    let found: Vec<&(&str, Option<&str>)> = accounts
        .iter()
        .filter(|(a, _)| same_account(id, a))
        .collect();
    match found.as_slice() {
        [one] => (
            one.0.to_string(),
            format!("the stored account {}", shown(one)),
        ),
        [] => (
            id.clone(),
            "a new account (no booking of it is stored yet)".to_string(),
        ),
        many => {
            let names: Vec<String> = many.iter().map(|a| shown(a)).collect();
            errors.push(format!(
                "account_id fits {} stored accounts ({}); give the full IBAN as printed",
                many.len(),
                names.join(", ")
            ));
            (String::new(), "ambiguous".to_string())
        }
    }
}

/// Check a draft against the stored bookings (superseded ones left out)
/// and statements. Writes nothing.
pub fn check_statement(
    d: &StatementDraft,
    stored: &[StoredBooking],
    statements: &[StatementRecord],
) -> StatementCheck {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    if d.account_label.is_empty() {
        errors.push("account is empty: name the account as the person knows it".into());
    }
    if let Some(p) = source_path_problem(&d.source) {
        errors.push(p);
    }
    if d.currency.len() != 3 || !d.currency.chars().all(|c| c.is_ascii_uppercase()) {
        errors.push(format!(
            "currency {:?} is not a three-letter code such as EUR",
            d.currency
        ));
    }
    if d.from > d.to {
        errors.push(format!(
            "the period ends ({}) before it starts ({})",
            d.to, d.from
        ));
    }
    let (account, account_note) = resolve_account(d, stored, statements, &mut errors);
    let by = d.balance_by.unwrap_or(BalanceBy::BookingDate);
    let inside = |date: Date, value: Option<Date>| {
        let at = by.date_of(date, value);
        at >= d.from && at <= d.to
    };
    if d.balance_by.is_none() && d.opening_minor.is_some() && d.closing_minor.is_some() {
        warnings.push(
            "balance_by is not given: the balances are checked by booking date; if the statement's balances follow value dates, say balance_by = \"value_date\"".to_string(),
        );
    }
    for b in &d.bookings {
        if !inside(b.date, b.value_date) {
            errors.push(format!(
                "booking {}: {} lies outside the period {} to {} (by {})",
                b.n,
                by.date_of(b.date, b.value_date),
                d.from,
                d.to,
                by.as_str()
            ));
        }
        if b.counterparty.is_empty() {
            errors.push(format!(
                "booking {}: counterparty is empty; for a fee or interest name the bank",
                b.n
            ));
        }
        if b.amount_minor == 0 {
            warnings.push(format!("booking {}: the amount is 0", b.n));
        }
    }
    let sum: i64 = d
        .bookings
        .iter()
        .map(|b| b.amount_minor)
        .fold(0, i64::saturating_add);
    let debits_minor = d
        .bookings
        .iter()
        .map(|b| b.amount_minor)
        .filter(|a| *a < 0)
        .fold(0, i64::saturating_add);
    let credits_minor = sum.saturating_sub(debits_minor);
    let balance = balance_of(d, sum, &mut errors, &mut warnings);
    // Duplicates inside the draft: the same date, amount, payee and purpose.
    for (i, a) in d.bookings.iter().enumerate() {
        if let Some(b) = d.bookings[..i].iter().find(|b| {
            b.date == a.date
                && b.amount_minor == a.amount_minor
                && normalize_payee(&b.counterparty) == normalize_payee(&a.counterparty)
                && b.purpose == a.purpose
        }) {
            warnings.push(format!(
                "booking {} repeats booking {} (same date, amount, counterparty and purpose); keep both only if the statement prints both",
                a.n, b.n
            ));
        }
    }
    let mine: Vec<&StoredBooking> = stored
        .iter()
        .filter(|s| !account.is_empty() && same_account(&s.key.account, &account))
        .collect();
    // The draft claims proven balances when it gives both; whether they
    // add up is checked above, and an error blocks writing.
    let proven = d.opening_minor.is_some() && d.closing_minor.is_some();
    let pairing = pair_lines(d, &account, &mine, proven, by, &mut errors);
    warnings.extend(new_currency(d, &account, &mine, statements));
    // Every stored booking of the account in the statement's currency in
    // the period (by the date the statement balances by) is a line; one
    // that a balance-checked statement of another period has as its line is
    // proven there.
    let mut not_on_statement: Vec<BookingCandidate> = mine
        .iter()
        .filter(|s| s.key.currency == d.currency)
        .filter(|s| inside(s.key.date, s.key.value_date))
        .filter(|s| !pairing.matched.iter().flatten().any(|m| *m == s.id))
        .filter(|s| !pairing.blocked.contains(&s.id))
        .filter(|s| proven_elsewhere(d, s).is_none())
        .map(|s| BookingCandidate::of(s))
        .collect();
    let not_on_statement_count = not_on_statement.len();
    if not_on_statement_count > 0 && proven {
        errors.push(format!(
            "{not_on_statement_count} stored {} booking(s) of this account in the period are in the store but not on the statement (listed under not_on_statement). The statement adds up to its printed balances, so it is complete for the period: if a line was missed or misread, correct the draft; if a line is one of them, add same_as = \"<id>\" to that line; if the person says a stored booking is wrong, they retire it (booking_retire) and you check again",
            d.currency
        ));
    } else if not_on_statement_count > 0 {
        warnings.push(format!(
            "{not_on_statement_count} stored {} booking(s) of this account in the period are not on this list; a list without proven balances proves nothing about completeness, so they stay as they are",
            d.currency
        ));
    }
    not_on_statement.truncate(CHECK_LISTED);
    let already_stored_count = pairing.known.len();
    let mut already_stored = pairing.known;
    already_stored.truncate(CHECK_LISTED);
    let new_count = pairing
        .matched
        .iter()
        .zip(&d.bookings)
        .filter(|(m, b)| m.is_none() && !pairing.undecided.iter().any(|a| a.n == b.n))
        .count();
    let mut undecided = pairing.undecided;
    undecided.truncate(CHECK_LISTED);
    continuity(d, &account, statements, &mut errors, &mut warnings);
    StatementCheck {
        account_shown: account_shown(&d.account_label, &account),
        account,
        account_note,
        from: d.from,
        to: d.to,
        currency: d.currency.clone(),
        bookings: d.bookings.len(),
        debits_minor,
        credits_minor,
        balance,
        balances_at: d.balances_at.clone(),
        balance_by: by,
        already_stored,
        already_stored_count,
        new_count,
        undecided,
        not_on_statement,
        not_on_statement_count,
        errors,
        warnings,
        matched: pairing.matched,
    }
}

/// The question to ask when the account has live stored bookings but none,
/// and no statement, in the draft's currency: a draft without `currency` is
/// read as EUR, and a list in the wrong currency pairs with nothing stored,
/// so every line would be stored a second time.
fn new_currency(
    d: &StatementDraft,
    account: &str,
    mine: &[&StoredBooking],
    statements: &[StatementRecord],
) -> Option<String> {
    let mut stored: Vec<&str> = mine
        .iter()
        .map(|s| s.key.currency.as_str())
        .chain(
            statements
                .iter()
                .filter(|s| same_account(&s.account, account))
                .map(|s| s.currency.as_str()),
        )
        .collect();
    if mine.is_empty() || stored.contains(&d.currency.as_str()) {
        return None;
    }
    stored.sort_unstable();
    stored.dedup();
    Some(format!(
        "this list is in {}, but the account is stored in {} only: check the currency printed on the statement (a list that names no currency is read as EUR)",
        d.currency,
        stored.join(", ")
    ))
}

/// The balance check: opening plus the bookings against closing.
fn balance_of(
    d: &StatementDraft,
    sum: i64,
    errors: &mut Vec<String>,
    warnings: &mut Vec<String>,
) -> Balance {
    match (d.opening_minor, d.closing_minor) {
        (Some(o), Some(c)) => {
            if d.balances_at.is_none() {
                errors.push(
                    "balances_at is missing: say where on the statement the opening and the closing balance are printed (page and label), so both are read from it and not computed".to_string(),
                );
            }
            let computed = o.saturating_add(sum);
            let diff = c.saturating_sub(computed);
            if diff == 0 {
                Balance::Checked
            } else {
                let money = |minor| format_amount(minor, &d.currency);
                errors.push(format!(
                    "the bookings do not add up to the printed balance: opening {} plus bookings {} is {}, the statement says {}; difference {diff} minor units ({}). A booking is missing, doubled, or has the wrong amount or sign",
                    money(o),
                    money(sum),
                    money(computed),
                    money(c),
                    money(diff)
                ));
                Balance::Off {
                    difference_minor: diff,
                }
            }
        }
        (o, c) => {
            let reason = match (o, c) {
                (None, None) => "no opening or closing balance",
                (None, _) => "no opening balance",
                _ => "no closing balance",
            };
            warnings.push(format!(
                "{reason}: there is no printed balance to add the bookings up to; the list is stored as not balance-checked, and missing or stopped payments on this account are not reported for {} to {}",
                d.from, d.to
            ));
            Balance::NotChecked {
                reason: reason.to_string(),
            }
        }
    }
}

/// What pairing the draft's lines with the stored bookings gave.
struct LinePairing {
    matched: Vec<Option<String>>,
    known: Vec<KnownBooking>,
    undecided: Vec<UndecidedLine>,
    /// Stored bookings that are candidates of an undecided line: they are
    /// reported there, not again as missing from the statement.
    blocked: Vec<String>,
}

/// A line as the pairing compares it.
fn line_key(d: &StatementDraft, account: &str, b: &DraftBooking) -> BookingKey {
    BookingKey {
        account: account.to_string(),
        date: b.date,
        value_date: b.value_date,
        amount_minor: b.amount_minor,
        currency: d.currency.clone(),
        payee: b.counterparty.clone(),
        purpose: b.purpose.clone(),
    }
}

/// True when the stored booking is a line of a balance-checked statement
/// whose period does not overlap the draft's: that statement proves it
/// where it is.
fn proven_elsewhere(d: &StatementDraft, s: &StoredBooking) -> Option<String> {
    s.proven_by
        .as_ref()
        .filter(|p| p.to < d.from || p.from > d.to)
        .map(ProvenBy::label)
}

/// Pair the lines with the stored bookings of the account: `same_as`
/// first, then by what the statement proves. A balance-checked statement
/// (`proven`) is complete for its period, so date (as it balances), amount
/// and currency decide, counted; a line left over with a stored booking of
/// the same amount at most [`NEAR_DAYS`] away (also across the period edge)
/// is undecided. Without proven balances only what is certain pairs
/// ([`pair_carefully`]). Lines marked `new` are left out.
fn pair_lines(
    d: &StatementDraft,
    account: &str,
    mine: &[&StoredBooking],
    proven: bool,
    by: BalanceBy,
    errors: &mut Vec<String>,
) -> LinePairing {
    let mut matched: Vec<Option<String>> = vec![None; d.bookings.len()];
    let mut known = Vec::new();
    let mut taken: Vec<String> = Vec::new();
    for (i, b) in d.bookings.iter().enumerate() {
        let Some(id) = &b.same_as else { continue };
        let line = line_key(d, account, b);
        let problem = if b.new {
            Some("same_as and new = true contradict each other".to_string())
        } else if let Some(s) = mine.iter().find(|s| s.id == *id) {
            if taken.contains(id) {
                Some(format!(
                    "same_as {id:?} is already another line of this list"
                ))
            } else if s.key.amount_minor != b.amount_minor || s.key.currency != d.currency {
                Some(format!(
                    "same_as {id:?} has the amount {} {}, the line {} {}; a line can only be a booking of the same amount",
                    format_amount(s.key.amount_minor, &s.key.currency),
                    s.key.currency,
                    format_amount(b.amount_minor, &d.currency),
                    d.currency
                ))
            } else if days_apart(&line, &s.key) > NEAR_DAYS {
                Some(format!(
                    "same_as {id:?} is dated {}, {} days from the line; a line can only be a booking at most {NEAR_DAYS} days away",
                    s.key.date,
                    days_apart(&line, &s.key)
                ))
            } else {
                proven_elsewhere(d, s)
                    .map(|p| format!("same_as {id:?} is a line of {p}, which proves it there"))
            }
        } else {
            Some(format!(
                "same_as {id:?} is no stored booking of this account (or it is retired)"
            ))
        };
        if let Some(p) = problem {
            errors.push(format!("booking {}: {p}", b.n));
            continue;
        }
        let Some(s) = mine.iter().find(|s| s.id == *id) else {
            continue;
        };
        taken.push(id.clone());
        matched[i] = Some(id.clone());
        known.push(KnownBooking {
            n: b.n,
            id: id.clone(),
            source_file: s.source_file.clone(),
            by_draft: true,
        });
    }
    let open_lines: Vec<usize> = (0..d.bookings.len())
        .filter(|i| d.bookings[*i].same_as.is_none() && !d.bookings[*i].new)
        .collect();
    // A booking a balance-checked statement of another period has as its
    // line is proven there: it never pairs with a line of this one, or a
    // second real payment of the same date and amount would be taken for
    // it and never stored.
    let free: Vec<&StoredBooking> = mine
        .iter()
        .copied()
        .filter(|s| !taken.contains(&s.id))
        .filter(|s| proven_elsewhere(d, s).is_none())
        .collect();
    let keys: Vec<BookingKey> = open_lines
        .iter()
        .map(|i| line_key(d, account, &d.bookings[*i]))
        .collect();
    let free_keys: Vec<BookingKey> = free.iter().map(|s| s.key.clone()).collect();
    let pairings: Vec<Pairing> = if proven {
        let date_of = |k: &BookingKey| by.date_of(k.date, k.value_date);
        let pairs = pair_by_date_and_amount(&keys, &free_keys, &date_of);
        let used: Vec<usize> = pairs.iter().flatten().copied().collect();
        pairs
            .iter()
            .zip(&keys)
            .map(|(p, key)| match p {
                Some(k) => Pairing::Paired(*k),
                None => {
                    let near_ones: Vec<usize> = (0..free.len())
                        .filter(|k| !used.contains(k))
                        .filter(|k| proven_elsewhere(d, free[*k]).is_none())
                        .filter(|k| near(key, &free_keys[*k]))
                        .collect();
                    if near_ones.is_empty() {
                        Pairing::New
                    } else {
                        Pairing::Undecided(near_ones)
                    }
                }
            })
            .collect()
    } else {
        pair_carefully(&keys, &free_keys)
    };
    let mut undecided = Vec::new();
    let mut blocked = Vec::new();
    for (i, p) in open_lines.iter().zip(pairings) {
        let b = &d.bookings[*i];
        match p {
            Pairing::New => {}
            Pairing::Paired(k) => {
                matched[*i] = Some(free[k].id.clone());
                known.push(KnownBooking {
                    n: b.n,
                    id: free[k].id.clone(),
                    source_file: free[k].source_file.clone(),
                    by_draft: false,
                });
            }
            Pairing::Undecided(ks) => {
                let what = if proven {
                    format!(
                        "has no stored booking of the same date and amount, but {} of the same amount at most {NEAR_DAYS} days away",
                        if ks.len() == 1 {
                            "one".to_string()
                        } else {
                            ks.len().to_string()
                        }
                    )
                } else {
                    format!(
                        "has {} stored booking(s) of the same day and amount whose text is not certainly the same",
                        ks.len()
                    )
                };
                errors.push(format!(
                    "booking {} {what} (listed under undecided): add same_as = \"<id>\" if it is one of them, or new = true if it is a different booking",
                    b.n
                ));
                for k in &ks {
                    if !blocked.contains(&free[*k].id) {
                        blocked.push(free[*k].id.clone());
                    }
                }
                undecided.push(UndecidedLine {
                    n: b.n,
                    candidates: ks.iter().map(|k| BookingCandidate::of(free[*k])).collect(),
                });
            }
        }
    }
    known.sort_by_key(|k| k.n);
    LinePairing {
        matched,
        known,
        undecided,
        blocked,
    }
}

/// The statements before and after this one on the account in the same
/// currency: periods that meet must carry the balance over; a gap or an
/// overlap is a warning.
fn continuity(
    d: &StatementDraft,
    account: &str,
    statements: &[StatementRecord],
    errors: &mut Vec<String>,
    warnings: &mut Vec<String>,
) {
    if account.is_empty() {
        return;
    }
    let money = |minor| format_amount(minor, &d.currency);
    let mine: Vec<&StatementRecord> = statements
        .iter()
        .filter(|s| s.speaks_for(account, &d.currency))
        .collect();
    for s in &mine {
        if s.from == d.from && s.to == d.to {
            warnings.push(format!(
                "a statement for {} to {} of this account is already stored (from {}); lines paired with a stored booking are not stored again",
                s.from, s.to, s.source_file
            ));
        } else if s.from <= d.to && d.from <= s.to {
            warnings.push(format!(
                "the period overlaps the stored statement {} to {} (from {})",
                s.from, s.to, s.source_file
            ));
        }
    }
    let previous = mine.iter().filter(|s| s.to < d.from).max_by_key(|s| s.to);
    if let Some(p) = previous {
        if p.to.add_days(1) != d.from {
            warnings.push(format!(
                "no statement covers {} to {} in {}: the previous one ends {}",
                p.to.add_days(1),
                d.from.add_days(-1),
                d.currency,
                p.to
            ));
        } else if let (Some(prev), Some(open)) = (p.closing_minor, d.opening_minor)
            && prev != open
        {
            errors.push(format!(
                "the opening balance {} differs from the closing balance {} of the previous statement ({} to {}); difference {} minor units: check both",
                money(open),
                money(prev),
                p.from,
                p.to,
                open.saturating_sub(prev)
            ));
        }
    }
    let next = mine.iter().filter(|s| s.from > d.to).min_by_key(|s| s.from);
    if let Some(n) = next
        && d.to.add_days(1) == n.from
        && let (Some(close), Some(next_open)) = (d.closing_minor, n.opening_minor)
        && close != next_open
    {
        errors.push(format!(
            "the closing balance {} differs from the opening balance {} of the next statement ({} to {}); difference {} minor units: check both",
            money(close),
            money(next_open),
            n.from,
            n.to,
            next_open.saturating_sub(close)
        ));
    }
}

impl StatementDraft {
    /// The text a line is kept under: the statement file, the position
    /// and the line as read.
    pub fn line_text(&self, b: &DraftBooking) -> String {
        format!(
            "statement {} booking {}: {};{};{};{}",
            self.source,
            b.n,
            b.date,
            format_amount(b.amount_minor, &self.currency),
            b.counterparty,
            b.purpose.as_deref().unwrap_or("")
        )
    }

    /// The rows to store for the bookings that are new (not matched in
    /// `check`), each with its line text for the store and its value date.
    /// A row's `line` is the booking's position in the draft.
    pub fn new_rows(&self, check: &StatementCheck) -> Vec<(ParsedRow, Option<Date>)> {
        self.bookings
            .iter()
            .zip(&check.matched)
            .filter(|(_, m)| m.is_none())
            .map(|(b, _)| {
                (
                    ParsedRow {
                        line: u64::try_from(b.n).unwrap_or(u64::MAX),
                        account: check.account.clone(),
                        account_name: Some(self.account_label.clone()),
                        booking_date: b.date,
                        amount_minor: b.amount_minor,
                        currency: self.currency.clone(),
                        payee: b.counterparty.clone(),
                        iban: b.iban.clone(),
                        purpose: b.purpose.clone(),
                        kind: b.kind,
                        kind_raw: None,
                        category: None,
                        subcategory: None,
                        card_time: None,
                        balance_minor: None,
                        value_date: b.value_date,
                        bank_id: None,
                        raw: self.line_text(b),
                    },
                    b.value_date,
                )
            })
            .collect()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const OCTOBER: &str = r#"
account = "Girokonto Beispielbank"
account_id = "DE00 1000 0000 1234 5678 90"
from = "2026-10-01"
to = 2026-10-31
opening_balance = 125000
closing_balance = 116510
balances_at = "Seite 1 oben: alter Kontostand; Seite 1 unten: neuer Kontostand"
balance_by = "booking_date"
source = "eingang/kontoauszug-2026-10.pdf"
bookings = [
  { date = "2026-10-01", amount = -4990, counterparty = "Beispiel Fitness GmbH", purpose = "Beitrag 10/2026", kind = "direct_debit" },
  { date = "2026-10-02", value_date = "2026-10-01", amount = -3500, counterparty = "Beispielmarkt", kind = "card" },
]
"#;

    fn date(s: &str) -> Date {
        Date::parse_iso(s).unwrap()
    }

    pub(crate) fn stored(
        account: &str,
        d: &str,
        amount: i64,
        payee: &str,
        source: &str,
    ) -> StoredBooking {
        StoredBooking {
            id: format!("{account}-{d}-{amount}"),
            key: BookingKey {
                account: account.into(),
                date: date(d),
                value_date: None,
                amount_minor: amount,
                currency: "EUR".into(),
                payee: payee.into(),
                purpose: None,
            },
            account_name: Some("Girokonto".into()),
            source_file: source.into(),
            from_statement: false,
            proven_by: None,
        }
    }

    fn record(from: &str, to: &str, open: Option<i64>, close: Option<i64>) -> StatementRecord {
        StatementRecord {
            id: 1,
            account: "DE00100000001234567890".into(),
            account_shown: "x".into(),
            from: date(from),
            to: date(to),
            currency: "EUR".into(),
            opening_minor: open,
            closing_minor: close,
            balance_checked: open.is_some() && close.is_some(),
            balance_by: BalanceBy::BookingDate,
            proof_broken: None,
            source_file: "akten/x.pdf".into(),
            written_at: "t".into(),
            bookings: 0,
            imported: 0,
        }
    }

    #[test]
    fn parses_the_documented_draft() {
        let d = parse_statement_draft(OCTOBER).unwrap();
        assert_eq!(d.account_id.as_deref(), Some("DE00100000001234567890"));
        assert_eq!(d.currency, "EUR");
        assert_eq!((d.from, d.to), (date("2026-10-01"), date("2026-10-31")));
        assert_eq!(d.bookings.len(), 2);
        assert_eq!(d.bookings[1].value_date, Some(date("2026-10-01")));
        assert_eq!(d.bookings[1].kind, TxKind::Card);
        assert_eq!(d.bookings[0].n, 1);
    }

    #[test]
    fn bad_drafts_are_refused_with_the_reason() {
        let float = OCTOBER.replace("amount = -4990", "amount = -49.90");
        let e = parse_statement_draft(&float).unwrap_err().to_string();
        assert!(e.contains("-4990"), "{e}");
        let kind = OCTOBER.replace("\"card\"", "\"karte\"");
        let e = parse_statement_draft(&kind).unwrap_err().to_string();
        assert!(e.contains("booking 2: kind \"karte\""), "{e}");
        let bad_date = OCTOBER.replace("\"2026-10-02\"", "\"02.10.2026\"");
        let e = parse_statement_draft(&bad_date).unwrap_err().to_string();
        assert!(e.contains("booking 2: date"), "{e}");
        let unknown = OCTOBER
            .replace("currency", "x")
            .replace("account_id", "konto");
        assert!(parse_statement_draft(&unknown).is_err());
    }

    #[test]
    fn source_paths_are_decided_on_the_string() {
        for ok in [
            "eingang/a.pdf",
            "finanzen/akten/2026-10-x.pdf",
            "a.png",
            "eingang\\a.pdf",
        ] {
            assert_eq!(source_path_problem(ok), None, "{ok}");
        }
        for bad in [
            "",
            "/etc/x",
            "\\\\server\\x",
            "C:/x.pdf",
            "../x.pdf",
            "a/../../x",
            "a//b",
            "./a",
        ] {
            assert!(source_path_problem(bad).is_some(), "accepted {bad:?}");
        }
    }

    #[test]
    fn a_balanced_draft_passes_and_an_unbalanced_one_names_the_difference() {
        let d = parse_statement_draft(OCTOBER).unwrap();
        let c = check_statement(&d, &[], &[]);
        assert!(c.can_write(), "{:?}", c.errors);
        assert!(c.balance_checked());
        assert_eq!((c.debits_minor, c.credits_minor), (-8_490, 0));
        assert_eq!((c.new_count, c.already_stored_count), (2, 0));
        assert_eq!(c.account_shown, "Girokonto Beispielbank (ending 7890)");
        assert!(c.account_note.contains("new account"));
        assert!(
            c.errors.is_empty() && c.warnings.is_empty(),
            "{:?}",
            c.warnings
        );
        // One booking left out: off by its amount.
        let short = OCTOBER.replace(
            "  { date = \"2026-10-02\", value_date = \"2026-10-01\", amount = -3500, counterparty = \"Beispielmarkt\", kind = \"card\" },\n",
            "",
        );
        let c = check_statement(&parse_statement_draft(&short).unwrap(), &[], &[]);
        assert!(!c.can_write());
        assert_eq!(
            c.balance,
            Balance::Off {
                difference_minor: -3_500
            }
        );
        assert!(
            c.errors[0].contains("difference -3500 minor units (-35.00)"),
            "{}",
            c.errors[0]
        );
    }

    #[test]
    fn without_balances_it_is_stored_unchecked_with_a_warning() {
        let text = OCTOBER
            .replace("opening_balance = 125000\n", "")
            .replace("closing_balance = 116510\n", "");
        let c = check_statement(&parse_statement_draft(&text).unwrap(), &[], &[]);
        assert!(c.can_write());
        assert!(!c.balance_checked());
        assert!(
            c.warnings[0].starts_with("no opening or closing balance"),
            "{:?}",
            c.warnings
        );
        let one = OCTOBER.replace("opening_balance = 125000\n", "");
        let c = check_statement(&parse_statement_draft(&one).unwrap(), &[], &[]);
        assert_eq!(
            c.balance,
            Balance::NotChecked {
                reason: "no opening balance".into()
            }
        );
    }

    #[test]
    fn dates_outside_the_period_and_duplicates() {
        let text = OCTOBER.replace("\"2026-10-02\", value_date", "\"2026-11-02\", value_date");
        let c = check_statement(&parse_statement_draft(&text).unwrap(), &[], &[]);
        assert!(
            c.errors
                .iter()
                .any(|e| e.contains("booking 2: 2026-11-02 lies outside")),
            "{:?}",
            c.errors
        );
        let twice = OCTOBER.replace(
            "bookings = [\n",
            "bookings = [\n  { date = \"2026-10-01\", amount = 0, counterparty = \"Beispiel Fitness GmbH\", purpose = \"Beitrag 10/2026\", kind = \"direct_debit\" },\n  { date = \"2026-10-01\", amount = 0, counterparty = \"Beispiel Fitness\", purpose = \"Beitrag 10/2026\", kind = \"direct_debit\" },\n",
        );
        let c = check_statement(&parse_statement_draft(&twice).unwrap(), &[], &[]);
        assert!(
            c.warnings
                .iter()
                .any(|w| w.starts_with("booking 2 repeats booking 1")),
            "{:?}",
            c.warnings
        );
        assert!(c.can_write());
    }

    #[test]
    fn stored_csv_bookings_are_recognised_and_the_account_resolved() {
        let mut csv = vec![
            stored(
                "1234567890",
                "2026-10-01",
                -4_990,
                "BEISPIEL FITNESS GMBH",
                "export.csv",
            ),
            stored(
                "1234567890",
                "2026-10-01",
                -3_500,
                "Beispielmarkt//Musterstadt",
                "export.csv",
            ),
            stored(
                "5555666677",
                "2026-10-02",
                -3_500,
                "Beispielmarkt",
                "other.csv",
            ),
        ];
        csv[0].key.purpose = Some("BEITRAG 10/2026".into());
        let c = check_statement(&parse_statement_draft(OCTOBER).unwrap(), &csv, &[]);
        assert_eq!(c.account, "1234567890");
        assert!(
            c.account_note
                .contains("stored account Girokonto (ending 7890)"),
            "{}",
            c.account_note
        );
        // The direct debit has the same key: paired. The card payment is
        // linked only through its value date and a longer payee: undecided.
        assert_eq!((c.already_stored_count, c.new_count), (1, 0));
        assert_eq!(c.matched, [Some(csv[0].id.clone()), None]);
        assert_eq!(c.undecided[0].n, 2);
        assert_eq!(c.undecided[0].candidates[0].id, csv[1].id);
        assert!(!c.can_write());
        let decided = OCTOBER.replace(
            "kind = \"card\" }",
            &format!("kind = \"card\", same_as = \"{}\" }}", csv[1].id),
        );
        let d = parse_statement_draft(&decided).unwrap();
        let c = check_statement(&d, &csv, &[]);
        assert!(c.can_write(), "{:?}", c.errors);
        assert_eq!(
            c.matched,
            [Some(csv[0].id.clone()), Some(csv[1].id.clone())]
        );
        assert!(d.new_rows(&c).is_empty());
        // A name alone never decides: the stored accounts are listed, masked.
        let text = OCTOBER
            .replace("account_id = \"DE00 1000 0000 1234 5678 90\"\n", "")
            .replace("Girokonto Beispielbank", "Girokonto");
        let c = check_statement(&parse_statement_draft(&text).unwrap(), &csv, &[]);
        let e = c
            .errors
            .iter()
            .find(|e| e.starts_with("account_id is missing"))
            .expect("missing id is an error");
        assert!(
            e.contains("Girokonto (ending 7890), Girokonto (ending 6677)"),
            "{e}"
        );
        assert!(
            !e.contains("1234567890") && !e.contains("5555666677"),
            "{e}"
        );
        assert!(!c.can_write());
        // An identifier that fits two stored accounts is an error too.
        let twins = vec![
            stored("1234567890", "2026-09-01", -1, "A", "a.csv"),
            stored("DE00100000001234567890", "2026-09-01", -1, "A", "b.csv"),
        ];
        let c = check_statement(&parse_statement_draft(OCTOBER).unwrap(), &twins, &[]);
        assert!(
            c.errors
                .iter()
                .any(|e| e.contains("fits 2 stored accounts")),
            "{:?}",
            c.errors
        );
    }

    fn with_bookings(lines: &str) -> String {
        let start = OCTOBER.find("bookings = [").unwrap();
        format!("{}bookings = [\n{lines}]\n", &OCTOBER[..start])
    }

    #[test]
    fn a_stored_booking_missing_from_the_statement_blocks_writing() {
        let mut csv = vec![
            stored(
                "1234567890",
                "2026-10-01",
                -4_990,
                "Beispiel Fitness",
                "e.csv",
            ),
            stored("1234567890", "2026-10-02", -3_500, "Beispielmarkt", "e.csv"),
            // On the account and in the period, but not on the statement.
            stored(
                "1234567890",
                "2026-10-20",
                -1_200,
                "Kiosk 0099887766",
                "e.csv",
            ),
            // Outside the period: not this statement's business.
            stored("1234567890", "2026-11-02", -700, "Kiosk", "e.csv"),
        ];
        csv[0].key.purpose = Some("Beitrag 10/2026".into());
        csv[2].key.purpose = Some("Ref 0099887766".into());
        let d = parse_statement_draft(OCTOBER).unwrap();
        let c = check_statement(&d, &csv, &[]);
        assert!(c.balance_checked());
        assert!(!c.can_write());
        assert_eq!(c.not_on_statement_count, 1);
        assert_eq!(c.not_on_statement[0].id, csv[2].id);
        assert_eq!(
            c.not_on_statement[0].purpose.as_deref(),
            Some("Ref ****7766")
        );
        assert_eq!(c.not_on_statement[0].counterparty, "Kiosk ****7766");
        assert!(
            c.errors[0].contains("in the store but not on the statement"),
            "{:?}",
            c.errors
        );
        // The same stored bookings against a list without balances: a
        // warning with the count, nothing refused.
        let loose = OCTOBER
            .replace("opening_balance = 125000\n", "")
            .replace("closing_balance = 116510\n", "");
        let c = check_statement(&parse_statement_draft(&loose).unwrap(), &csv, &[]);
        assert!(c.can_write(), "{:?}", c.errors);
        assert_eq!(c.not_on_statement_count, 1);
        assert!(
            c.warnings
                .iter()
                .any(|w| w.contains("proves nothing about completeness")),
            "{:?}",
            c.warnings
        );
    }

    #[test]
    fn an_undecided_line_needs_same_as_or_new() {
        // Two stored coffees at two branches, one line naming neither.
        let mut a = stored(
            "1234567890",
            "2026-10-02",
            -350,
            "Cafe Beispiel Nord",
            "e.csv",
        );
        let b = stored(
            "1234567890",
            "2026-10-02",
            -350,
            "Cafe Beispiel Sued",
            "f.csv",
        );
        let a_id = format!("{}-a", a.id);
        a.id = a_id.clone();
        let text = with_bookings(
            "  { date = \"2026-10-02\", amount = -350, counterparty = \"Cafe Beispiel\", kind = \"card\" },\n",
        )
        .replace("closing_balance = 116510", "closing_balance = 124650");
        let lines = [a.clone(), b.clone()];
        // Balance-checked: date and amount decide; one coffee is the line,
        // the other is not on the statement and the write is refused.
        let c = check_statement(&parse_statement_draft(&text).unwrap(), &lines, &[]);
        assert!(!c.can_write());
        assert_eq!((c.undecided.len(), c.already_stored_count), (0, 1));
        assert_eq!(c.not_on_statement_count, 1);
        // Without proven balances the careful rule: undecided.
        let text = text
            .replace("opening_balance = 125000\n", "")
            .replace("closing_balance = 124650\n", "");
        let c = check_statement(&parse_statement_draft(&text).unwrap(), &lines, &[]);
        assert!(!c.can_write());
        assert_eq!(c.undecided.len(), 1);
        assert_eq!(c.undecided[0].candidates.len(), 2);
        assert_eq!(c.new_count, 0);
        // Candidates of an undecided line are not reported twice.
        assert_eq!(c.not_on_statement_count, 0, "{:?}", c.errors);
        // same_as names the one; the other is then missing from the statement.
        let named = text.replace(
            "kind = \"card\" }",
            &format!("kind = \"card\", same_as = \"{a_id}\" }}"),
        );
        let c = check_statement(&parse_statement_draft(&named).unwrap(), &lines, &[]);
        assert_eq!(c.matched, [Some(a_id.clone())]);
        assert!(c.already_stored[0].by_draft);
        assert_eq!(c.not_on_statement_count, 1);
        // same_as with the wrong amount, twice, or with new: refused.
        let wrong = named.replace("amount = -350", "amount = -351");
        let c = check_statement(&parse_statement_draft(&wrong).unwrap(), &lines, &[]);
        assert!(
            c.errors
                .iter()
                .any(|e| e.contains("a booking of the same amount")),
            "{:?}",
            c.errors
        );
        let both = named.replace("same_as", "new = true, same_as");
        let c = check_statement(&parse_statement_draft(&both).unwrap(), &lines, &[]);
        assert!(
            c.errors.iter().any(|e| e.contains("contradict")),
            "{:?}",
            c.errors
        );
        // new = true: stored as new; both stored ones are then not on it.
        let fresh = text.replace("kind = \"card\" }", "kind = \"card\", new = true }");
        let c = check_statement(&parse_statement_draft(&fresh).unwrap(), &lines, &[]);
        assert_eq!((c.new_count, c.not_on_statement_count), (1, 2));
    }

    #[test]
    fn printed_balances_need_their_place() {
        let text = OCTOBER.replace(
            "balances_at = \"Seite 1 oben: alter Kontostand; Seite 1 unten: neuer Kontostand\"\n",
            "",
        );
        let c = check_statement(&parse_statement_draft(&text).unwrap(), &[], &[]);
        assert!(c.balance_checked());
        assert!(
            c.errors[0].starts_with("balances_at is missing"),
            "{:?}",
            c.errors
        );
        let d = parse_statement_draft(OCTOBER).unwrap();
        assert_eq!(d.text, OCTOBER);
        assert!(d.balances_at.unwrap().contains("neuer Kontostand"));
    }

    #[test]
    fn balances_by_booking_or_value_date() {
        let d = parse_statement_draft(OCTOBER).unwrap();
        assert_eq!(d.balance_by, Some(BalanceBy::BookingDate));
        // Not said: checked by booking date, with a note.
        let unsaid = OCTOBER.replace("balance_by = \"booking_date\"\n", "");
        let c = check_statement(&parse_statement_draft(&unsaid).unwrap(), &[], &[]);
        assert!(c.can_write());
        assert!(
            c.warnings[0].starts_with("balance_by is not given"),
            "{:?}",
            c.warnings
        );
        assert_eq!(c.balance_by, BalanceBy::BookingDate);
        // By value date: a line booked on 1 November with value date 31
        // October belongs to October.
        let late = OCTOBER.replace(
            "{ date = \"2026-10-02\", value_date = \"2026-10-01\"",
            "{ date = \"2026-11-01\", value_date = \"2026-10-31\"",
        );
        let c = check_statement(&parse_statement_draft(&late).unwrap(), &[], &[]);
        assert!(
            c.errors.iter().any(|e| e.contains("lies outside")),
            "{:?}",
            c.errors
        );
        let by_value = late.replace("\"booking_date\"", "\"value_date\"");
        let c = check_statement(&parse_statement_draft(&by_value).unwrap(), &[], &[]);
        assert!(c.can_write(), "{:?}", c.errors);
        assert_eq!(BalanceBy::ValueDate.as_str(), "value_date");
        let bad = OCTOBER.replace("\"booking_date\"", "\"valuta\"");
        assert!(parse_statement_draft(&bad).is_err());
    }

    #[test]
    fn continuity_with_the_previous_and_next_statement() {
        let d = parse_statement_draft(OCTOBER).unwrap();
        let fits = [record(
            "2026-09-01",
            "2026-09-30",
            Some(100_000),
            Some(125_000),
        )];
        let c = check_statement(&d, &[], &fits);
        assert!(
            c.can_write() && c.warnings.is_empty(),
            "{:?} {:?}",
            c.errors,
            c.warnings
        );
        let off = [record(
            "2026-09-01",
            "2026-09-30",
            Some(100_000),
            Some(124_000),
        )];
        let c = check_statement(&d, &[], &off);
        assert!(
            c.errors.iter().any(|e| e.contains("previous statement")),
            "{:?}",
            c.errors
        );
        let gap = [record("2026-08-01", "2026-08-31", Some(1), Some(2))];
        let c = check_statement(&d, &[], &gap);
        assert!(c.can_write());
        assert!(
            c.warnings[0].starts_with("no statement covers 2026-09-01 to 2026-09-30"),
            "{:?}",
            c.warnings
        );
        let next = [record("2026-11-01", "2026-11-30", Some(116_000), None)];
        let c = check_statement(&d, &[], &next);
        assert!(
            c.errors.iter().any(|e| e.contains("next statement")),
            "{:?}",
            c.errors
        );
        let same = [record(
            "2026-10-01",
            "2026-10-31",
            Some(125_000),
            Some(116_510),
        )];
        let c = check_statement(&d, &[], &same);
        assert!(c.warnings[0].contains("already stored"), "{:?}", c.warnings);
    }

    /// [`OCTOBER`] as a statement in `currency`.
    fn october_in(currency: &str) -> String {
        OCTOBER.replacen("from = ", &format!("currency = \"{currency}\"\nfrom = "), 1)
    }

    fn in_currency(mut b: StoredBooking, currency: &str) -> StoredBooking {
        b.key.currency = currency.into();
        b.id = format!("{}-{currency}", b.id);
        b
    }

    #[test]
    fn a_statement_speaks_only_for_bookings_in_its_currency() {
        let euro = stored("1234567890", "2026-10-20", -1_200, "Kiosk", "e.csv");
        let dollar = in_currency(euro.clone(), "USD");
        let d = parse_statement_draft(&october_in("USD")).unwrap();
        // The euro booking of the period is not this statement's business.
        let c = check_statement(&d, std::slice::from_ref(&euro), &[]);
        assert!(c.can_write(), "{:?}", c.errors);
        assert_eq!((c.not_on_statement_count, c.new_count), (0, 2));
        // A dollar booking of the period that no line is still blocks it,
        // and only that one is listed.
        let c = check_statement(&d, &[euro.clone(), dollar.clone()], &[]);
        assert!(!c.can_write());
        assert_eq!(c.not_on_statement_count, 1);
        assert_eq!(c.not_on_statement[0].id, dollar.id);
        assert!(
            c.errors[0].starts_with("1 stored USD booking(s) of this account"),
            "{:?}",
            c.errors
        );
        // The same without proven balances: only the dollar booking counts.
        let loose = october_in("USD")
            .replace("opening_balance = 125000\n", "")
            .replace("closing_balance = 116510\n", "");
        let d = parse_statement_draft(&loose).unwrap();
        let c = check_statement(&d, &[euro, dollar], &[]);
        assert!(c.can_write(), "{:?}", c.errors);
        assert_eq!(c.not_on_statement_count, 1);
    }

    #[test]
    fn statements_meet_only_in_the_same_currency() {
        let in_dollars = |mut r: StatementRecord| {
            r.currency = "USD".into();
            r
        };
        let september = record("2026-09-01", "2026-09-30", Some(1), Some(2));
        let october = record("2026-10-01", "2026-10-31", Some(3), Some(4));
        let overlap = record("2026-10-15", "2026-11-14", Some(5), Some(6));
        let november = record("2026-11-01", "2026-11-30", Some(7), Some(8));
        let d = parse_statement_draft(&october_in("USD")).unwrap();
        // Previous, same period, overlapping and next, all in euro.
        let euro = [
            september.clone(),
            october.clone(),
            overlap.clone(),
            november.clone(),
        ];
        let c = check_statement(&d, &[], &euro);
        assert!(
            c.errors.is_empty() && c.warnings.is_empty(),
            "{:?} {:?}",
            c.errors,
            c.warnings
        );
        // In dollars each of them is named.
        for (r, error, said) in [
            (september, true, "previous statement"),
            (october, false, "already stored"),
            (overlap, false, "overlaps the stored statement"),
            (november, true, "next statement"),
        ] {
            let c = check_statement(&d, &[], &[in_dollars(r)]);
            let list = if error { &c.errors } else { &c.warnings };
            assert!(list.iter().any(|m| m.contains(said)), "{said}: {c:?}");
        }
        // The gap is counted from the last dollar statement, whatever euro
        // statement lies in between, and names the currency.
        let august = in_dollars(record("2026-08-01", "2026-08-31", Some(1), Some(2)));
        let between = record("2026-09-01", "2026-09-30", Some(1), Some(2));
        let c = check_statement(&d, &[], &[august, between]);
        assert!(c.can_write(), "{:?}", c.errors);
        assert_eq!(
            c.warnings,
            [
                "no statement covers 2026-09-01 to 2026-09-30 in USD: the previous one ends 2026-08-31"
            ]
        );
    }

    #[test]
    fn messages_print_each_amount_in_the_digits_of_its_currency() {
        for (currency, difference, opening, previous) in [
            ("JPY", "(-3500)", "125000", "124000"),
            ("KWD", "(-3.500)", "125.000", "124.000"),
            ("EUR", "(-35.00)", "1250.00", "1240.00"),
        ] {
            let short = october_in(currency).replace(
                "  { date = \"2026-10-02\", value_date = \"2026-10-01\", amount = -3500, counterparty = \"Beispielmarkt\", kind = \"card\" },\n",
                "",
            );
            let mut before = record("2026-09-01", "2026-09-30", Some(1), Some(124_000));
            before.currency = currency.into();
            let d = parse_statement_draft(&short).unwrap();
            let c = check_statement(&d, &[], &[before]);
            assert!(
                c.errors[0].contains(&format!("opening {opening} plus"))
                    && c.errors[0].contains(difference),
                "{:?}",
                c.errors
            );
            assert!(
                c.errors[1].contains(&format!(
                    "opening balance {opening} differs from the closing balance {previous} "
                )),
                "{:?}",
                c.errors
            );
        }
        // same_as across currencies: each amount in its own digits.
        let euro = stored("1234567890", "2026-10-02", -3_500, "Beispielmarkt", "e.csv");
        let named = october_in("JPY").replace(
            "kind = \"card\" }",
            &format!("kind = \"card\", same_as = \"{}\" }}", euro.id),
        );
        let d = parse_statement_draft(&named).unwrap();
        let c = check_statement(&d, &[euro], &[]);
        assert!(
            c.errors[0].contains("has the amount -35.00 EUR, the line -3500 JPY;"),
            "{:?}",
            c.errors
        );
        // The text a line is kept under.
        let text = d.line_text(&d.bookings[0]);
        assert!(
            text.contains("2026-10-01;-4990;Beispiel Fitness GmbH"),
            "{text}"
        );
    }

    #[test]
    fn a_currency_new_to_the_account_is_asked_about() {
        let asked = |text: &str, stored: &[StoredBooking], statements: &[StatementRecord]| {
            let d = parse_statement_draft(text).unwrap();
            let c = check_statement(&d, stored, statements);
            assert!(c.can_write(), "{:?}", c.errors);
            c.warnings
                .into_iter()
                .find(|w| w.contains("check the currency printed on the statement"))
        };
        let earlier = stored("1234567890", "2026-09-20", -1_200, "Kiosk", "e.csv");
        let franc = in_currency(earlier.clone(), "CHF");
        let dollar = in_currency(earlier.clone(), "USD");
        // A draft without a currency on an account of other currencies.
        let several = [dollar.clone(), franc.clone(), dollar];
        let w = asked(OCTOBER, &several, &[]).unwrap();
        assert!(
            w.starts_with("this list is in EUR, but the account is stored in CHF, USD only"),
            "{w}"
        );
        // Known from a booking or from a statement, nothing stored yet, or
        // stored on another account only: not asked.
        assert_eq!(asked(OCTOBER, &[franc.clone(), earlier], &[]), None);
        let mut known = record("2026-08-01", "2026-08-31", None, None);
        known.account = "1234567890".into();
        assert_eq!(asked(OCTOBER, std::slice::from_ref(&franc), &[known]), None);
        assert_eq!(asked(OCTOBER, &[], &[]), None);
        let mut other = franc;
        other.key.account = "5555666677".into();
        assert_eq!(asked(OCTOBER, &[other], &[]), None);
    }

    #[test]
    fn rows_for_the_new_bookings() {
        let d = parse_statement_draft(OCTOBER).unwrap();
        let c = check_statement(&d, &[], &[]);
        let rows = d.new_rows(&c);
        assert_eq!(rows.len(), 2);
        let (r, value) = &rows[1];
        assert_eq!(r.account, "DE00100000001234567890");
        assert_eq!(r.account_name.as_deref(), Some("Girokonto Beispielbank"));
        assert_eq!(*value, Some(date("2026-10-01")));
        assert!(r.raw.starts_with(
            "statement eingang/kontoauszug-2026-10.pdf booking 2: 2026-10-02;-35.00;Beispielmarkt"
        ));
        assert_eq!(account_shown("", "DE00100000001234567890"), "ending 7890");
        assert_eq!(account_shown("Giro", "giro"), "Giro");
    }
}
