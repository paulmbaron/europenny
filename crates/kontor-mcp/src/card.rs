//! The compact subject card and its cross-check against the bank.
//!
//! # Text format
//! ```text
//! <subject> | <counterparties> | refs: <key>=<value>, ...
//! <sheet id> [<date if it differs from the id>] [UNREVIEWED] [<status if not open>]:
//!   <key> = <value> <unit>[ [user]| [est: <note>]][ (beats <level> <value>)][ DISPUTED vs <value> (<sheet>)][ (later: unknown in <sheet>)]
//! other sheets: <ids of sheets that hold no current fact>
//! deadlines:
//!   <date> <OVERDUE 14d|TODAY|in 6d>: <what> - <action>
//! issues:
//!   <severity> <sheet>: <message>
//! bank (bookings to <date>):
//!   <counterparty>: <cadence> <amount> <currency>, <who pays>, last <date>, next <date>
//!     <check result>
//! ```
//! A fact is shown once, under the sheet it comes from; the level appears only
//! when it is not `document`. `beats` names a lower-level value on the same
//! key that this fact overrides (a note the letter contradicts).
//!
//! # Bank cross-check
//! A recurring series belongs to the subject when one of these holds, in this
//! order (the first that holds is reported as `matched_by`):
//! 1. `name`: the series counterparty and a counterparty of the subject have
//!    the same normalized name ([`normalize_payee`]: case, umlauts,
//!    punctuation and legal forms such as GmbH ignored). The bank crate's
//!    looser `series_for_counterparty` is not used here: it matches parts of
//!    names, so "Beispiel GmbH" would claim every "Beispiel ..." series.
//! 2. `ref <key> = IBAN`: a ref of the subject is an IBAN and equals the
//!    series IBAN.
//! 3. `ref <key> in purpose`: a ref with at least five letters or digits, one
//!    of them a digit, appears as whole tokens in the purpose text of the
//!    series' latest booking (contract and customer numbers usually do).
//!
//! A fact counts as a regular payment when its value is a number with a
//! currency unit (`EUR`, `€` or another three-letter code) and its key holds a
//! payment word (`rate`, `premium`, `rent`, `instalment`, `advance`,
//! `subscription`, `beitrag`, `miete`, `abschlag`) or a cadence word
//! (`monthly`, `yearly`, `quarterly`, `weekly`, ...), and no one-off word
//! (`deposit`, `down`, `balance`, `residual`, `total`, `refund`, `interest`,
//! ...). A cadence word restricts the comparison to series of that cadence.
//! Each linked series with a fixed amount is compared with the subject's
//! payment facts in the same currency, by absolute amount:
//! * `agrees`: a fact equals the booked amount, or the sum of all payment
//!   facts does (rent plus utilities advance);
//! * `agrees_with_competing`: only a disputed fact's competing value equals it;
//! * `earlier_amount`: a fact equals an earlier booking of the series but not
//!   the current one;
//! * `mismatch`: none of the above; both numbers are given;
//! * `variable`: the series amount varies, nothing is compared.
//!
//! A payment fact that no linked series could be compared with is listed as
//! not checked. Nothing here guesses: no series, no claim.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;

use chrono::NaiveDate;
use kontor_bank::{
    AmountKind, Cadence, Detection, Initiator, Series, Transaction, detect_series, normalize_iban,
    normalize_payee,
};
use kontor_facts::{
    CardFact, FactBase, FactsError, FindingKind, Level, Side, Status, SubjectCard, Value,
};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::Serialize;

use crate::context::{BankState, Ctx, display};
use crate::text::{contains_tokens, edit_distance, money, one_line, short, timing, tokens};

/// Longest value shown in full on a fact line.
const VALUE_CHARS: usize = 80;
/// Longest estimate note shown.
const NOTE_CHARS: usize = 48;
/// Longest issue message shown.
const ISSUE_CHARS: usize = 140;
/// Most linked series listed on a card.
const MAX_SERIES: usize = 5;

/// An open deadline with its timing.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct CardDeadline {
    pub date: NaiveDate,
    pub days_until: i64,
    pub overdue: bool,
    pub what: String,
    pub action: Option<String>,
    pub sheet: String,
    pub sheet_status: Option<Status>,
}

/// A recurring series that belongs to the subject.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct LinkedSeries {
    pub series_id: String,
    pub counterparty: String,
    pub matched_by: String,
    pub cadence: &'static str,
    pub amount_minor: i64,
    pub amount_kind: &'static str,
    pub currency: String,
    pub class: &'static str,
    pub initiator: &'static str,
    pub last_date: String,
    pub next_due: String,
}

/// A fact amount in a check result.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct FactAmount {
    pub key: String,
    pub value_minor: i64,
}

/// Outcome of comparing a series with the subject's payment facts.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub(crate) enum CheckResult {
    /// One fact, or the sum of all payment facts, equals the booked amount.
    Agrees { keys: Vec<String> },
    /// Only a competing value of a disputed fact equals it.
    AgreesWithCompeting {
        key: String,
        card_value_minor: i64,
        competing_value_minor: i64,
        sheet: String,
    },
    /// A fact equals an earlier booking of the series, not the current amount.
    EarlierAmount { key: String, value_minor: i64 },
    /// No fact equals the booked amount.
    Mismatch { facts: Vec<FactAmount> },
    /// The series amount varies; nothing compared.
    Variable,
}

/// One comparison.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct PaymentCheck {
    pub series_id: String,
    pub booked_minor: i64,
    pub currency: String,
    #[serde(flatten)]
    pub result: CheckResult,
}

/// The bank part of a card.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(crate) enum BankSection {
    /// No store: nothing imported yet.
    NoStore { path: String },
    /// The store exists but could not be read.
    Unavailable { error: String },
    /// Series linked to the subject and the payment checks.
    Checked {
        latest_booking: Option<String>,
        series: Vec<LinkedSeries>,
        checks: Vec<PaymentCheck>,
        /// Payment facts no linked series could be compared with.
        unchecked_facts: Vec<String>,
    },
}

/// Everything the `subject` tool returns.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct CardView {
    pub as_of: NaiveDate,
    pub card: SubjectCard,
    pub deadlines: Vec<CardDeadline>,
    /// Values a higher-level fact beat (a user note the letter contradicts).
    pub overridden: Vec<Overridden>,
    pub bank: BankSection,
}

/// A lower-level value that lost to a higher-level fact on the same key.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Overridden {
    pub key: String,
    #[serde(flatten)]
    pub side: Side,
}

/// A subject's card from the facts crate plus the values its facts beat.
pub(crate) struct Resolved {
    pub card: SubjectCard,
    pub overridden: Vec<Overridden>,
}

/// The bank as a card needs it: series detected once.
pub(crate) enum BankInput {
    NoStore(String),
    Unavailable(String),
    Open {
        detection: Detection,
        txns: Vec<Transaction>,
        latest_booking: Option<String>,
    },
}

/// Read the store and detect its series.
pub(crate) fn bank_input(ctx: &Ctx<'_>) -> BankInput {
    match ctx.bank() {
        Ok(BankState::Missing(p)) => BankInput::NoStore(display(&p)),
        Err(e) => BankInput::Unavailable(e),
        Ok(BankState::Open(bank)) => BankInput::Open {
            detection: detect_series(&bank.txns),
            latest_booking: bank.latest_booking().map(|d| d.to_string()),
            txns: bank.txns,
        },
    }
}

/// Build the card for `subject`. An unknown subject is an error naming the
/// closest keys; the bank is read only once the subject is known.
pub(crate) fn build(ctx: &Ctx<'_>, subject: &str, as_of: NaiveDate) -> Result<CardView, String> {
    let fb = ctx.facts()?;
    let card = resolve(&fb, subject)?;
    Ok(assemble(card, as_of, &bank_input(ctx)))
}

/// The facts crate's card for `subject` (any case) with the values its facts
/// beat, or an error that names the closest keys or the load problems.
pub(crate) fn resolve(fb: &FactBase, subject: &str) -> Result<Resolved, String> {
    let subject = subject.trim();
    let keys: Vec<(String, Vec<String>)> = fb
        .subjects()
        .into_iter()
        .map(|s| (s.subject, s.counterparties))
        .collect();
    // Keys are lowercase; accept any case.
    let key = keys
        .iter()
        .find(|(k, _)| k == subject)
        .or_else(|| {
            keys.iter()
                .find(|(k, _)| k.to_lowercase() == subject.to_lowercase())
        })
        .map_or(subject.to_string(), |(k, _)| k.clone());
    let card = match fb.card(&key) {
        Ok(c) => c,
        Err(FactsError::UnknownSubject(_)) => {
            let near = closest(subject, &keys, 5);
            return Err(if near.is_empty() {
                format!("unknown subject `{subject}`; there are no subjects")
            } else {
                format!("unknown subject `{subject}`; closest: {}", near.join(", "))
            });
        }
        Err(FactsError::SubjectUnreadable { subject, issues }) => {
            let mut msg = format!("subject `{subject}` has no readable sheet:");
            for i in &issues {
                let _ = write!(msg, "\n  {}: {}", i.sheet, short(&i.message, ISSUE_CHARS));
            }
            return Err(msg);
        }
        Err(e) => return Err(e.to_string()),
    };
    // Level-resolved findings name the winner in `a` and the loser in `b`.
    let overridden = fb
        .check()
        .findings
        .into_iter()
        .filter(|f| f.kind == FindingKind::LevelResolved && f.subject.as_deref() == Some(&key))
        .filter_map(|f| {
            Some(Overridden {
                key: f.key?,
                side: f.b?,
            })
        })
        .collect();
    Ok(Resolved { card, overridden })
}

/// Add timing to the deadlines and the bank cross-check to a card.
pub(crate) fn assemble(resolved: Resolved, as_of: NaiveDate, bank: &BankInput) -> CardView {
    let Resolved { card, overridden } = resolved;
    let deadlines = card
        .open_deadlines
        .iter()
        .map(|d| {
            let days_until = (d.date - as_of).num_days();
            CardDeadline {
                date: d.date,
                days_until,
                overdue: days_until < 0,
                what: d.what.clone(),
                action: d.action.clone(),
                sheet: d.sheet.clone(),
                sheet_status: d.sheet_status,
            }
        })
        .collect();
    let bank = match bank {
        BankInput::NoStore(path) => BankSection::NoStore { path: path.clone() },
        BankInput::Unavailable(error) => BankSection::Unavailable {
            error: error.clone(),
        },
        BankInput::Open {
            detection,
            txns,
            latest_booking,
        } => {
            let linked = link_series(&card, detection, txns);
            let (checks, unchecked_facts) = check_payments(&card, &linked);
            BankSection::Checked {
                latest_booking: latest_booking.clone(),
                series: linked
                    .iter()
                    .map(|(s, how)| linked_series(s, how))
                    .collect(),
                checks,
                unchecked_facts,
            }
        }
    };
    CardView {
        as_of,
        card,
        deadlines,
        overridden,
        bank,
    }
}

/// Up to `n` subject keys closest to `query`: substring hits in the key or a
/// counterparty first, then by edit distance.
pub(crate) fn closest(query: &str, keys: &[(String, Vec<String>)], n: usize) -> Vec<String> {
    let q = query.trim().to_lowercase();
    let mut scored: Vec<(usize, &str)> = keys
        .iter()
        .map(|(k, cps)| {
            let hit = !q.is_empty()
                && (k.contains(&q)
                    || q.contains(k.as_str())
                    || cps.iter().any(|c| c.to_lowercase().contains(&q)));
            let score = if hit { 0 } else { 1 + edit_distance(&q, k) };
            (score, k.as_str())
        })
        .collect();
    scored.sort();
    scored
        .into_iter()
        .take(n)
        .map(|(_, k)| k.to_string())
        .collect()
}

fn initiator_text(i: Initiator) -> &'static str {
    match i {
        Initiator::User => "sent by the person",
        Initiator::Creditor => "collected by the payee",
        Initiator::Incoming => "incoming",
        Initiator::Unknown => "initiator unknown",
    }
}

fn linked_series(s: &Series, how: &str) -> LinkedSeries {
    LinkedSeries {
        series_id: s.id.clone(),
        counterparty: s.counterparty.clone(),
        matched_by: how.to_string(),
        cadence: s.cadence.as_str(),
        amount_minor: s.typical_amount_minor,
        amount_kind: s.amount_kind.as_str(),
        currency: s.currency.clone(),
        class: s.class.as_str(),
        initiator: initiator_text(s.initiator),
        last_date: s.last_date.to_string(),
        next_due: s.next_due.to_string(),
    }
}

/// A normalized IBAN when `s` looks like one: two letters, two digits, then
/// letters and digits, 15 to 34 characters in all.
fn iban_like(s: &str) -> Option<String> {
    let iban = normalize_iban(s)?;
    let b = iban.as_bytes();
    let ok = (15..=34).contains(&b.len())
        && b[..2].iter().all(u8::is_ascii_uppercase)
        && b[2..4].iter().all(u8::is_ascii_digit)
        && b.iter().all(u8::is_ascii_alphanumeric);
    ok.then_some(iban)
}

/// A ref worth looking for in purpose texts: at least five letters or digits,
/// at least one digit, and not an IBAN.
fn purpose_ref(s: &str) -> Option<Vec<String>> {
    let alnum = s.chars().filter(|c| c.is_alphanumeric()).count();
    let digit = s.chars().any(|c| c.is_ascii_digit());
    (alnum >= 5 && digit && iban_like(s).is_none()).then(|| tokens(s))
}

/// The series that belong to the subject, each with how it matched.
pub(crate) fn link_series<'a>(
    card: &SubjectCard,
    detection: &'a Detection,
    txns: &[Transaction],
) -> Vec<(&'a Series, String)> {
    let names: BTreeSet<String> = card
        .counterparties
        .iter()
        .map(|c| normalize_payee(c))
        .filter(|n| !n.is_empty())
        .collect();
    let ibans: Vec<(&str, String)> = card
        .refs
        .iter()
        .filter_map(|r| iban_like(&r.value).map(|i| (r.key.as_str(), i)))
        .collect();
    let in_purpose: Vec<(&str, Vec<String>)> = card
        .refs
        .iter()
        .filter_map(|r| purpose_ref(&r.value).map(|t| (r.key.as_str(), t)))
        .collect();
    let by_id: HashMap<&str, &Transaction> = txns.iter().map(|t| (t.id.as_str(), t)).collect();
    let mut out = Vec::new();
    for s in &detection.series {
        let how = if names.contains(&normalize_payee(&s.counterparty)) {
            Some("name".to_string())
        } else if let Some((k, _)) = ibans
            .iter()
            .find(|(_, i)| s.iban.as_deref() == Some(i.as_str()))
        {
            Some(format!("ref {k} = IBAN"))
        } else {
            let purpose = s
                .occurrences
                .last()
                .and_then(|o| by_id.get(o.transaction_id.as_str()))
                .and_then(|t| t.purpose.as_deref())
                .map(tokens)
                .unwrap_or_default();
            in_purpose
                .iter()
                .find(|(_, t)| contains_tokens(&purpose, t))
                .map(|(k, _)| format!("ref {k} in purpose"))
        };
        if let Some(how) = how {
            out.push((s, how));
        }
    }
    out
}

const PAYMENT_WORDS: &[&str] = &[
    "rate",
    "premium",
    "rent",
    "rental",
    "instalment",
    "installment",
    "advance",
    "subscription",
    "beitrag",
    "miete",
    "abschlag",
];
const ONE_OFF_WORDS: &[&str] = &[
    "deposit", "down", "balance", "residual", "total", "refund", "interest", "one", "once",
    "final", "kaution",
];

fn cadence_hint(key_tokens: &[String]) -> Option<Cadence> {
    key_tokens.iter().find_map(|t| match t.as_str() {
        "weekly" | "week" | "woechentlich" => Some(Cadence::Weekly),
        "monthly" | "month" | "monat" | "monatlich" => Some(Cadence::Monthly),
        "quarterly" | "quarter" | "quartal" => Some(Cadence::Quarterly),
        "yearly" | "annual" | "annually" | "year" | "jahr" | "jaehrlich" => Some(Cadence::Yearly),
        _ => None,
    })
}

fn currency_of(unit: &str) -> Option<String> {
    let u = unit.trim();
    if u == "€" {
        return Some("EUR".to_string());
    }
    (u.len() == 3 && u.chars().all(|c| c.is_ascii_alphabetic())).then(|| u.to_ascii_uppercase())
}

/// Absolute minor units of an exact decimal with at most two non-zero decimals.
fn to_minor(d: &Decimal) -> Option<i64> {
    let m = d.checked_mul(Decimal::from(100))?;
    if !m.fract().is_zero() {
        return None;
    }
    m.to_i64().map(i64::saturating_abs)
}

/// A fact that looks like a regular payment.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PaymentFact {
    pub key: String,
    pub minor: i64,
    pub currency: String,
    pub cadence: Option<Cadence>,
    /// Competing values of a disputed fact, with their sheets.
    pub competing: Vec<(i64, String)>,
}

/// The card's facts that look like regular payments (see the module docs).
pub(crate) fn payment_facts(facts: &[CardFact]) -> Vec<PaymentFact> {
    facts
        .iter()
        .filter_map(|f| {
            let Value::Number(d) = &f.value else {
                return None;
            };
            let currency = currency_of(f.unit.as_deref()?)?;
            let key_tokens: Vec<String> = f
                .key
                .split(['_', '-', '.'])
                .map(str::to_lowercase)
                .collect();
            if key_tokens
                .iter()
                .any(|t| ONE_OFF_WORDS.contains(&t.as_str()))
            {
                return None;
            }
            let cadence = cadence_hint(&key_tokens);
            let payment_word = key_tokens
                .iter()
                .any(|t| PAYMENT_WORDS.contains(&t.as_str()));
            if !payment_word && cadence.is_none() {
                return None;
            }
            let minor = to_minor(d).filter(|m| *m != 0)?;
            let competing = f
                .competing
                .iter()
                .filter_map(|c| match &c.value {
                    Value::Number(cd) => to_minor(cd).map(|m| (m, c.sheet.clone())),
                    _ => None,
                })
                .collect();
            Some(PaymentFact {
                key: f.key.clone(),
                minor,
                currency,
                cadence,
                competing,
            })
        })
        .collect()
}

/// Compare every linked series with the payment facts. Returns the checks and
/// the payment facts that no series could be compared with.
pub(crate) fn check_payments(
    card: &SubjectCard,
    linked: &[(&Series, String)],
) -> (Vec<PaymentCheck>, Vec<String>) {
    let facts = payment_facts(&card.facts);
    let mut checked: BTreeSet<&str> = BTreeSet::new();
    let mut checks = Vec::new();
    for (s, _) in linked {
        let applicable: Vec<&PaymentFact> = facts
            .iter()
            .filter(|f| f.currency == s.currency && f.cadence.is_none_or(|c| c == s.cadence))
            .collect();
        if applicable.is_empty() {
            continue;
        }
        checked.extend(applicable.iter().map(|f| f.key.as_str()));
        let booked = s.typical_amount_minor.saturating_abs();
        let result = if s.amount_kind == AmountKind::Variable {
            CheckResult::Variable
        } else {
            compare(&applicable, s, booked)
        };
        checks.push(PaymentCheck {
            series_id: s.id.clone(),
            booked_minor: booked,
            currency: s.currency.clone(),
            result,
        });
    }
    let unchecked = facts
        .iter()
        .filter(|f| !checked.contains(f.key.as_str()))
        .map(|f| f.key.clone())
        .collect();
    (checks, unchecked)
}

fn compare(facts: &[&PaymentFact], s: &Series, booked: i64) -> CheckResult {
    if let Some(f) = facts.iter().find(|f| f.minor == booked) {
        return CheckResult::Agrees {
            keys: vec![f.key.clone()],
        };
    }
    for f in facts {
        if let Some((m, sheet)) = f.competing.iter().find(|(m, _)| *m == booked) {
            return CheckResult::AgreesWithCompeting {
                key: f.key.clone(),
                card_value_minor: f.minor,
                competing_value_minor: *m,
                sheet: sheet.clone(),
            };
        }
    }
    let sum = facts
        .iter()
        .map(|f| f.minor)
        .fold(0i64, i64::saturating_add);
    if facts.len() > 1 && sum == booked {
        return CheckResult::Agrees {
            keys: facts.iter().map(|f| f.key.clone()).collect(),
        };
    }
    let earlier: BTreeSet<i64> = s
        .primaries()
        .map(|o| o.amount_minor.saturating_abs())
        .collect();
    if let Some(f) = facts.iter().find(|f| earlier.contains(&f.minor)) {
        return CheckResult::EarlierAmount {
            key: f.key.clone(),
            value_minor: f.minor,
        };
    }
    CheckResult::Mismatch {
        facts: facts
            .iter()
            .map(|f| FactAmount {
                key: f.key.clone(),
                value_minor: f.minor,
            })
            .collect(),
    }
}

fn level_tag(level: Level, note: Option<&str>) -> String {
    match level {
        Level::Document => String::new(),
        Level::User => " [user]".to_string(),
        Level::Estimate => match note {
            Some(n) if !n.trim().is_empty() => format!(" [est: {}]", short(n, NOTE_CHARS)),
            _ => " [est]".to_string(),
        },
        _ => " [level?]".to_string(),
    }
}

fn value_with_unit(v: &Value, unit: Option<&str>) -> String {
    if v.is_unknown() {
        return "unknown".to_string();
    }
    let unit = unit.map(|u| format!(" {u}")).unwrap_or_default();
    format!("{}{unit}", short(&v.to_string(), VALUE_CHARS))
}

fn fact_line(f: &CardFact, overridden: &[Overridden]) -> String {
    let mut s = format!(
        "  {} = {}{}",
        f.key,
        value_with_unit(&f.value, f.unit.as_deref()),
        level_tag(f.level, f.note.as_deref())
    );
    let beaten: Vec<String> = overridden
        .iter()
        .filter(|o| o.key == f.key)
        .map(|o| {
            format!(
                "{} {}",
                o.side.level,
                value_with_unit(&o.side.value, o.side.unit.as_deref())
            )
        })
        .collect();
    if !beaten.is_empty() {
        let _ = write!(s, " (beats {})", beaten.join(", "));
    }
    if f.disputed {
        let vs: Vec<String> = f
            .competing
            .iter()
            .map(|c| {
                let tag = if c.level == f.level {
                    String::new()
                } else {
                    level_tag(c.level, None)
                };
                format!(
                    "{}{tag} ({})",
                    value_with_unit(&c.value, c.unit.as_deref()),
                    c.sheet
                )
            })
            .collect();
        let _ = write!(s, " DISPUTED vs {}", vs.join(", "));
    }
    if let Some(u) = &f.newer_unknown {
        let _ = write!(s, " (later: unknown in {u})");
    }
    s
}

fn status_flag(status: Option<Status>) -> String {
    match status {
        Some(Status::Open) => String::new(),
        Some(s) => format!(" [{s}]"),
        None => " [status?]".to_string(),
    }
}

fn amount_text(minor: i64, currency: &str) -> String {
    format!("{} {currency}", money(minor))
}

impl CardView {
    /// The compact text card (see the module docs for the format).
    pub(crate) fn render_text(&self) -> String {
        let c = &self.card;
        let mut s = format!("{} | {}", c.subject, c.counterparties.join(", "));
        if !c.refs.is_empty() {
            let refs: Vec<String> = c
                .refs
                .iter()
                .map(|r| format!("{}={}", r.key, short(&r.value, 40)))
                .collect();
            let _ = write!(s, " | refs: {}", refs.join(", "));
        }
        s.push('\n');
        let mut idle: Vec<String> = Vec::new();
        for sheet in &c.sheets {
            let facts: Vec<&CardFact> = c.facts.iter().filter(|f| f.sheet == sheet.id).collect();
            let mut head = sheet.id.clone();
            match sheet.doc_date {
                Some(d) if sheet.id.starts_with(&d.to_string()) => {}
                Some(d) => {
                    let _ = write!(head, " ({d})");
                }
                None => head.push_str(" (no date)"),
            }
            if !sheet.reviewed {
                head.push_str(" [UNREVIEWED]");
            }
            head.push_str(&status_flag(sheet.status));
            if facts.is_empty() {
                idle.push(head);
                continue;
            }
            let _ = writeln!(s, "{head}:");
            for f in facts {
                let _ = writeln!(s, "{}", fact_line(f, &self.overridden));
            }
        }
        if !idle.is_empty() {
            let _ = writeln!(s, "other sheets: {}", idle.join(", "));
        }
        if !self.deadlines.is_empty() {
            let _ = writeln!(s, "deadlines:");
            for d in &self.deadlines {
                let action = d
                    .action
                    .as_deref()
                    .map(|a| format!(" - {}", one_line(a)))
                    .unwrap_or_default();
                let status = match d.sheet_status {
                    Some(Status::Open) | None => String::new(),
                    Some(st) => format!(" [sheet {st}]"),
                };
                let _ = writeln!(
                    s,
                    "  {} {}: {}{action}{status}",
                    d.date,
                    timing(d.days_until),
                    one_line(&d.what)
                );
            }
        }
        if !c.issues.is_empty() {
            let _ = writeln!(s, "issues:");
            for i in &c.issues {
                let sev = match i.severity {
                    kontor_facts::Severity::Error => "error",
                    _ => "warning",
                };
                let _ = writeln!(s, "  {sev} {}: {}", i.sheet, short(&i.message, ISSUE_CHARS));
            }
        }
        self.render_bank(&mut s);
        s
    }

    fn render_bank(&self, s: &mut String) {
        let cps = self.card.counterparties.join(", ");
        match &self.bank {
            BankSection::NoStore { .. } => {
                let _ = writeln!(s, "bank: no bank data imported");
            }
            BankSection::Unavailable { error } => {
                let _ = writeln!(s, "bank: unavailable ({})", short(error, ISSUE_CHARS));
            }
            BankSection::Checked {
                latest_booking,
                series,
                checks,
                unchecked_facts,
            } => {
                if series.is_empty() {
                    let _ = write!(s, "bank: no recurring series matches {cps} or the refs");
                    if !unchecked_facts.is_empty() {
                        let _ = write!(s, "; not checked: {}", unchecked_facts.join(", "));
                    }
                    s.push('\n');
                    return;
                }
                let to = latest_booking.as_deref().unwrap_or("?");
                let _ = writeln!(s, "bank (bookings to {to}):");
                for l in series.iter().take(MAX_SERIES) {
                    let var = if l.amount_kind == "variable" { "~" } else { "" };
                    let how = if l.matched_by == "name" {
                        String::new()
                    } else {
                        format!(" (matched by {})", l.matched_by)
                    };
                    let _ = writeln!(
                        s,
                        "  {}: {} {var}{}, {}, last {}, next {}{how}",
                        l.counterparty,
                        l.cadence,
                        amount_text(l.amount_minor, &l.currency),
                        l.initiator,
                        l.last_date,
                        l.next_due
                    );
                    if let Some(c) = checks.iter().find(|c| c.series_id == l.series_id) {
                        let _ = writeln!(s, "    {}", check_text(c));
                    }
                }
                if series.len() > MAX_SERIES {
                    let _ = writeln!(s, "  ... {} more series", series.len() - MAX_SERIES);
                }
                if !unchecked_facts.is_empty() {
                    let _ = writeln!(
                        s,
                        "  not checked (no series of that cadence or currency): {}",
                        unchecked_facts.join(", ")
                    );
                }
            }
        }
    }
}

fn check_text(c: &PaymentCheck) -> String {
    let booked = amount_text(c.booked_minor, &c.currency);
    match &c.result {
        CheckResult::Agrees { keys } => format!("agrees: {} = booked {booked}", keys.join(" + ")),
        CheckResult::AgreesWithCompeting {
            key,
            card_value_minor,
            competing_value_minor,
            sheet,
        } => format!(
            "booked {booked} matches the competing {key} {} from {sheet}, not {}",
            money(*competing_value_minor),
            money(*card_value_minor)
        ),
        CheckResult::EarlierAmount { key, value_minor } => format!(
            "MISMATCH: {key} {} matches an earlier booking; booked now {booked}",
            money(*value_minor)
        ),
        CheckResult::Mismatch { facts } => {
            let f: Vec<String> = facts
                .iter()
                .map(|f| format!("{} {}", f.key, money(f.value_minor)))
                .collect();
            format!("MISMATCH: {} on the card, booked {booked}", f.join(", "))
        }
        CheckResult::Variable => "variable amount; not compared".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::testutil::*;
    use kontor_facts::{CardRef, Side};

    fn view(subject: &str) -> CardView {
        let env = env();
        build(&env.ctx(), subject, d("2026-12-04")).unwrap()
    }

    #[test]
    fn mobile_contract_agrees_with_the_bank() {
        let v = view("mobile-55443322");
        let text = v.render_text();
        assert!(text.starts_with(
            "mobile-55443322 | Funknetz Beispiel GmbH | refs: customer_no=55443322\n"
        ));
        assert!(text.contains("  monthly_fee = 29.99 EUR\n"), "{text}");
        assert!(
            text.contains("Funknetz Beispiel GmbH: monthly -29.99 EUR, collected by the payee"),
            "{text}"
        );
        assert!(
            text.contains("    agrees: monthly_fee = booked 29.99 EUR"),
            "{text}"
        );
        assert!(
            text.contains("2027-08-12 in 251d: Minimum term ends"),
            "{text}"
        );
        let BankSection::Checked { checks, series, .. } = &v.bank else {
            panic!("checked expected");
        };
        assert_eq!(series[0].matched_by, "name");
        assert!(matches!(checks[0].result, CheckResult::Agrees { .. }));
    }

    #[test]
    fn gym_membership_mismatch_names_both_numbers() {
        let text = view("gym-beispiel-fitness").render_text();
        assert!(
            text.contains("MISMATCH: monthly_fee 44.90 on the card, booked 49.90 EUR"),
            "{text}"
        );
        assert!(
            text.contains("  start_date = 2025-10-01 [user]\n"),
            "{text}"
        );
        assert!(text.contains("  sign_up_fee = unknown\n"), "{text}");
    }

    #[test]
    fn lease_card_shows_dispute_estimate_deadlines_and_no_series() {
        let v = view("lease-4711");
        let text = v.render_text();
        assert!(text.starts_with(
            "lease-4711 | Beispiel Leasing GmbH | refs: contract_no=BL-4711, plate=XX-AB 123\n"
        ));
        assert!(text.contains(
            "  monthly_rate = 635.10 EUR DISPUTED vs 635.11 EUR (2026-03-02-beispiel-leasing-antrag)"
        ), "{text}");
        assert!(text.contains("  mileage_per_year = 13100-17099 km [est: Band derived from last three service records]"), "{text}");
        // Acceptance case 4: the letter's date beats the person's note, visibly.
        assert!(
            text.contains("  end_date = 2029-04-17 (beats user 2029-04-16)\n"),
            "{text}"
        );
        assert_eq!(v.overridden.len(), 1);
        let json = serde_json::to_value(&v).unwrap();
        assert_eq!(json["overridden"][0]["key"], "end_date");
        assert_eq!(json["overridden"][0]["level"], "user");
        assert_eq!(json["overridden"][0]["value"], "2029-04-16");
        assert!(
            text.contains("2026-11-20 OVERDUE 14d: Early cancellation window closes"),
            "{text}"
        );
        // Sheet id and date given once per group, never on the fact lines.
        assert_eq!(
            text.matches("2026-03-20-beispiel-leasing-bestaetigung")
                .count(),
            1,
            "{text}"
        );
        assert!(
            text.contains("2026-03-20-beispiel-leasing-bestaetigung:\n"),
            "{text}"
        );
        // "Beispiel Leasing GmbH" is not "Beispiel Auto Leasing GmbH": no guess.
        assert!(text.contains(
            "bank: no recurring series matches Beispiel Leasing GmbH or the refs; not checked: monthly_rate"
        ), "{text}");
        assert!(!text.contains('\u{2013}') && !text.contains('\u{2014}'));
    }

    #[test]
    fn card_size_stays_small() {
        let env = env();
        let ctx = env.ctx();
        let fb = ctx.facts().unwrap();
        let bank = bank_input(&ctx);
        let card = |subject: &str| {
            assemble(resolve(&fb, subject).unwrap(), d("2026-12-04"), &bank).render_text()
        };
        let mut sizes: Vec<(usize, String)> = fb
            .subjects()
            .into_iter()
            .filter(|s| s.sheets > 0)
            .map(|s| (card(&s.subject).chars().count(), s.subject))
            .collect();
        sizes.sort();
        eprintln!("card sizes in characters: {sizes:?}");
        let (largest, subject) = sizes.last().unwrap();
        assert!(*largest < 1600, "{subject}: {largest} characters");
        // The largest fixture subject by sheets and facts, measured on its own.
        let lease = card("lease-4711");
        assert!(lease.chars().count() < 1600, "{}", lease.chars().count());
    }

    #[test]
    fn unreviewed_and_superseded_sheets_are_flagged_once() {
        let text = view("rent-musterstr-5").render_text();
        assert_eq!(text.matches("UNREVIEWED").count(), 1, "{text}");
        assert!(
            text.contains("2026-11-30-beispiel-hausverwaltung-nebenkosten [UNREVIEWED]:"),
            "{text}"
        );
        assert!(
            text.contains("  utilities_advance = 195.00 EUR (beats user 180.00 EUR)\n"),
            "{text}"
        );
        let text = view("liability-88").render_text();
        assert!(
            text.contains("2026-01-25-muster-versicherung-bestaetigung [superseded]:"),
            "{text}"
        );
        assert!(
            text.contains("other sheets: 2026-01-10-muster-versicherung-antrag [superseded]"),
            "{text}"
        );
    }

    #[test]
    fn broken_subject_shows_issues_and_unknown_level() {
        let text = view("broken-level").render_text();
        assert!(text.contains("issues:\n  error "), "{text}");
        assert!(text.contains("[level?]"), "{text}");
    }

    #[test]
    fn unknown_subject_lists_closest_keys() {
        let env = env();
        let ctx = env.ctx();
        let err = build(&ctx, "lease-4712", d("2026-12-04")).unwrap_err();
        assert!(
            err.starts_with("unknown subject `lease-4712`; closest: lease-4711"),
            "{err}"
        );
        let err = build(&ctx, "fitness", d("2026-12-04")).unwrap_err();
        assert!(err.contains("closest: gym-beispiel-fitness"), "{err}");
        // Any case is accepted.
        assert!(build(&ctx, "LEASE-4711", d("2026-12-04")).is_ok());
    }

    #[test]
    fn unreadable_subject_explains() {
        // A subject known only from a load problem: no sheet of it loaded.
        let issue = kontor_facts::Finding {
            severity: kontor_facts::Severity::Error,
            kind: FindingKind::Structure,
            sheet: "2026-01-01-x-bad".into(),
            path: Some("v/akten/2026-01-01-x-bad.md".into()),
            subject: Some("lost".into()),
            key: None,
            a: None,
            b: None,
            message: "YAML does not parse".into(),
        };
        let fb = FactBase::from_sheets(vec![], vec![issue]);
        let err = resolve(&fb, "lost").err().unwrap();
        assert_eq!(
            err,
            "subject `lost` has no readable sheet:\n  2026-01-01-x-bad: YAML does not parse"
        );
        let err = resolve(&fb, "nothing").err().unwrap();
        assert_eq!(err, "unknown subject `nothing`; closest: lost");
        let empty = FactBase::from_sheets(vec![], vec![]);
        let err = resolve(&empty, "x").err().unwrap();
        assert_eq!(err, "unknown subject `x`; there are no subjects");
    }

    #[test]
    fn without_bank_the_card_says_so() {
        let env = env_without_bank();
        let v = build(&env.ctx(), "gym-beispiel-fitness", d("2026-12-04")).unwrap();
        assert!(v.render_text().ends_with("bank: no bank data imported\n"));
        let json = serde_json::to_value(&v).unwrap();
        assert_eq!(json["bank"]["state"], "no_store");
        assert_eq!(json["card"]["facts"][0]["kind"], "number");
    }

    #[test]
    fn json_carries_checks_and_deadlines() {
        let v = view("gym-beispiel-fitness");
        let json = serde_json::to_value(&v).unwrap();
        assert_eq!(json["bank"]["state"], "checked");
        assert_eq!(json["bank"]["checks"][0]["result"], "mismatch");
        assert_eq!(json["bank"]["checks"][0]["booked_minor"], 4990);
        assert_eq!(json["bank"]["checks"][0]["facts"][0]["value_minor"], 4490);
        let v = view("lease-4711");
        let json = serde_json::to_value(&v).unwrap();
        assert_eq!(json["deadlines"][0]["overdue"], true);
        assert_eq!(json["deadlines"][0]["days_until"], -14);
    }

    fn fact(key: &str, value: &str, unit: Option<&str>) -> CardFact {
        CardFact {
            key: key.into(),
            value: Value::Number(value.parse().unwrap()),
            unit: unit.map(str::to_string),
            level: Level::Document,
            note: None,
            sheet: "s1".into(),
            doc_date: None,
            reviewed: true,
            status: Some(Status::Open),
            disputed: false,
            competing: vec![],
            newer_unknown: None,
        }
    }

    #[test]
    fn payment_fact_heuristic() {
        let facts = vec![
            fact("monthly_rate", "635.10", Some("EUR")),
            fact("premium_yearly", "160.80", Some("€")),
            fact("rent_cold", "850", Some("EUR")),
            fact("deposit", "2550", Some("EUR")),
            fact("down_payment", "1000", Some("EUR")),
            fact("monthly_fee", "10", Some("km")),
            fact("term_months", "36", Some("months")),
            fact("coverage", "10000000", Some("EUR")),
            fact("interest_rate", "3.5", Some("EUR")),
            fact("fee_monthly", "0.005", Some("EUR")),
            fact("beitrag", "0", Some("EUR")),
        ];
        let p = payment_facts(&facts);
        let keys: Vec<&str> = p.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(keys, ["monthly_rate", "premium_yearly", "rent_cold"]);
        assert_eq!(p[0].minor, 63510);
        assert_eq!(p[0].cadence, Some(Cadence::Monthly));
        assert_eq!(p[1].currency, "EUR");
        assert_eq!(p[1].cadence, Some(Cadence::Yearly));
        assert_eq!(p[2].cadence, None);
    }

    #[test]
    fn ref_shapes() {
        assert_eq!(
            iban_like("DE00 8888 0000 0000 0000 88").as_deref(),
            Some("DE00888800000000000088")
        );
        assert!(iban_like("BL-4711").is_none());
        assert!(iban_like("55443322").is_none());
        assert!(purpose_ref("55443322").is_some());
        assert!(purpose_ref("113").is_none());
        assert!(purpose_ref("Musterstrasse").is_none());
        assert!(purpose_ref("DE00888800000000000088").is_none());
    }

    fn card_with(refs: &[(&str, &str)], cps: &[&str], facts: Vec<CardFact>) -> SubjectCard {
        SubjectCard {
            subject: "s".into(),
            counterparties: cps.iter().map(|c| c.to_string()).collect(),
            facts,
            refs: refs
                .iter()
                .map(|(k, v)| CardRef {
                    key: k.to_string(),
                    value: v.to_string(),
                    sheet: "s1".into(),
                })
                .collect(),
            open_deadlines: vec![],
            sheets: vec![],
            conflicts: vec![],
            issues: vec![],
        }
    }

    fn fixture_bank() -> (Detection, Vec<Transaction>) {
        let env = env();
        let BankState::Open(bank) = env.ctx().bank().unwrap() else {
            panic!("store expected");
        };
        (detect_series(&bank.txns), bank.txns)
    }

    #[test]
    fn linking_by_name_iban_and_purpose_never_by_part_of_a_name() {
        let (det, txns) = fixture_bank();
        // A short name that is part of many payees matches none of them.
        let card = card_with(&[], &["Beispiel GmbH"], vec![]);
        assert!(link_series(&card, &det, &txns).is_empty());
        // Customer number in the purpose text.
        let card = card_with(&[("customer_no", "55443322")], &["Mobilfunk AG"], vec![]);
        let l = link_series(&card, &det, &txns);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].0.counterparty, "Funknetz Beispiel GmbH");
        assert_eq!(l[0].1, "ref customer_no in purpose");
        // IBAN ref.
        let card = card_with(
            &[("iban", "DE00 3333 0000 0000 0000 33")],
            &["Other"],
            vec![],
        );
        let l = link_series(&card, &det, &txns);
        assert_eq!(l[0].0.counterparty, "Beispiel Auto Leasing GmbH");
        assert_eq!(l[0].1, "ref iban = IBAN");
        // Contract number BL-4711 does not match LV-4711/0815.
        let card = card_with(
            &[("contract_no", "BL-4711")],
            &["Beispiel Leasing GmbH"],
            vec![],
        );
        assert!(link_series(&card, &det, &txns).is_empty());
    }

    #[test]
    fn checks_cover_competing_sum_earlier_and_cadence() {
        let (det, txns) = fixture_bank();
        // Disputed fact: only the competing value matches the booking.
        let mut rate = fact("monthly_rate", "312.40", Some("EUR"));
        rate.disputed = true;
        rate.competing = vec![Side {
            sheet: "s0".into(),
            value: Value::Number("312.45".parse().unwrap()),
            unit: Some("EUR".into()),
            level: Level::Document,
        }];
        let card = card_with(&[], &["Beispiel Auto Leasing GmbH"], vec![rate]);
        let linked = link_series(&card, &det, &txns);
        let (checks, unchecked) = check_payments(&card, &linked);
        assert!(unchecked.is_empty());
        assert!(matches!(
            &checks[0].result,
            CheckResult::AgreesWithCompeting {
                competing_value_minor: 31245,
                ..
            }
        ));
        assert!(
            check_text(&checks[0])
                .contains("matches the competing monthly_rate 312.45 from s0, not 312.40")
        );
        // Sum of two payment facts.
        let card = card_with(
            &[],
            &["Vermietung Lindenhof GbR"],
            vec![
                fact("rent_cold", "950", Some("EUR")),
                fact("utilities_advance", "200", Some("EUR")),
            ],
        );
        let linked = link_series(&card, &det, &txns);
        let (checks, _) = check_payments(&card, &linked);
        assert_eq!(
            checks[0].result,
            CheckResult::Agrees {
                keys: vec!["rent_cold".into(), "utilities_advance".into()]
            }
        );
        // An amount the series had before its price change.
        let card = card_with(
            &[],
            &["Streamflix Digital Ltd"],
            vec![fact("monthly_fee", "1.00", Some("EUR"))],
        );
        let linked = link_series(&card, &det, &txns);
        let (checks, _) = check_payments(&card, &linked);
        assert!(matches!(
            checks[0].result,
            CheckResult::EarlierAmount {
                value_minor: 100,
                ..
            }
        ));
        assert!(
            check_text(&checks[0]).contains("matches an earlier booking; booked now 34.99 EUR")
        );
        // A yearly fact is not compared with a monthly series.
        let card = card_with(
            &[],
            &["Beispiel Fitness GmbH"],
            vec![fact("premium_yearly", "598.80", Some("EUR"))],
        );
        let linked = link_series(&card, &det, &txns);
        let (checks, unchecked) = check_payments(&card, &linked);
        assert!(checks.is_empty());
        assert_eq!(unchecked, ["premium_yearly"]);
        // Variable salary series: nothing compared.
        let card = card_with(
            &[],
            &["Musterwerk Technik GmbH"],
            vec![fact("monthly_advance", "3000", Some("EUR"))],
        );
        let linked = link_series(&card, &det, &txns);
        let (checks, _) = check_payments(&card, &linked);
        assert_eq!(checks[0].result, CheckResult::Variable);
        assert_eq!(check_text(&checks[0]), "variable amount; not compared");
    }

    #[test]
    fn closest_prefers_substrings() {
        let keys = vec![
            (
                "lease-4711".to_string(),
                vec!["Beispiel Leasing GmbH".to_string()],
            ),
            ("rent-x".to_string(), vec!["Hausverwaltung".to_string()]),
        ];
        assert_eq!(closest("leasing", &keys, 1), ["lease-4711"]);
        assert_eq!(closest("haus", &keys, 1), ["rent-x"]);
        assert_eq!(closest("rent-y", &keys, 1), ["rent-x"]);
        assert!(closest("x", &[], 3).is_empty());
    }

    #[test]
    fn value_and_level_rendering() {
        assert_eq!(level_tag(Level::User, Some("x")), " [user]");
        assert_eq!(level_tag(Level::Estimate, None), " [est]");
        assert_eq!(level_tag(Level::Unknown, None), " [level?]");
        assert_eq!(
            value_with_unit(&Value::Text("Unknown".into()), Some("EUR")),
            "unknown"
        );
        assert_eq!(status_flag(None), " [status?]");
        assert_eq!(status_flag(Some(Status::Closed)), " [closed]");
        assert_eq!(to_minor(&"12.5".parse().unwrap()), Some(1250));
        assert_eq!(to_minor(&"-3".parse().unwrap()), Some(300));
        assert_eq!(to_minor(&"0.001".parse().unwrap()), None);
        assert_eq!(currency_of("eur").as_deref(), Some("EUR"));
        assert_eq!(currency_of("km"), None);
        let mut f = fact("k", "1", None);
        f.newer_unknown = Some("s2".into());
        assert_eq!(fact_line(&f, &[]), "  k = 1 (later: unknown in s2)");
        let beaten = Overridden {
            key: "k".into(),
            side: Side {
                sheet: "s0".into(),
                value: Value::Number(2.into()),
                unit: None,
                level: Level::Estimate,
            },
        };
        let other = Overridden {
            key: "other".into(),
            ..beaten.clone()
        };
        assert_eq!(
            fact_line(&f, &[beaten, other]),
            "  k = 1 (beats estimate 2) (later: unknown in s2)"
        );
    }
}
