//! Findings: what a person should act on or confirm about money.
//!
//! Findings are computed as of a date the caller passes; the library never
//! reads the clock. Only bookings on or before that date are considered, so
//! running the same data "as of" an earlier date reproduces what the tool
//! would have said then.
//!
//! "Should have happened by now" is measured against what the data can
//! support, never against the clock alone: each expected payment is judged
//! on its own by [`crate::assess()`] (see [`crate::assess`]). It is missing
//! only when the account the series runs on and every account it was ever
//! paid from are proven or exported over the payment's window; otherwise it
//! cannot be checked, is never counted as outstanding, and the finding,
//! the data horizon or a `stale_account` finding names the account and
//! where its data ends. A payment expected after the account was closed
//! (the person recorded it, with words) is not expected. [`findings`]
//! assumes complete exports ([`crate::Coverage::assumed`]); a store gives
//! its real coverage.
//!
//! When an account's data ends more than a series' interval plus grace
//! before the newest data of the store and payments of that series cannot
//! be checked because of it, the account itself is reported once
//! (`stale_account`), naming every series that cannot be checked on it.
//! Recording that the account is closed makes later payments not expected;
//! answering the finding `explained` closes this occurrence only: the next
//! expected payment that cannot be checked opens it again. A newer export
//! for the account changes the finding's id. [`data_horizon`] returns where
//! the data ends and how many other expected payments cannot be checked,
//! so the reader can be told, for example "bank data ends 2026-12-02; 2
//! payments expected since then cannot be checked." Account identifiers
//! never appear in a finding: an account is shown by its name in the
//! export, else as "ending" and the last four characters.
//!
//! Only `obligation` series produce series findings; habits (variable card
//! spending) and interest series never do. Who initiates a payment decides
//! how loud a missing one is: a payment the person sends (transfer, standing
//! order) or money that should come in is an alert; a payment the creditor
//! collects (direct debit, card) that stops is a warning to confirm the
//! cancellation or check for a failed collection. Series of bookings whose
//! bank label the profile does not map (initiator `unknown`) never produce
//! more than a warning. Findings past their reporting window are still
//! returned, marked `historic`; the default output leaves them out.
//!
//! | Kind | When | Severity | Historic after |
//! |---|---|---|---|
//! | `returned_debit` | A direct debit was returned (bank label for a bounced collection); linked to the matching series when there is one | alert | 60 days after the return |
//! | `missing_payment` | The next expected payment after the latest booking is missing (see above); payments that cannot be checked are named, never counted | alert (user or incoming), warning (creditor) | never (becomes a gap once paid again) |
//! | `stopped_series` | Two or more payments after the latest booking are missing. User and incoming: says how many are outstanding and their total. Creditor: "has not collected ... since". Says what the absence rests on ("balance-proven" or "exported, not balance-proven") | user and incoming: alert while the last booking is within 3 intervals, then warning; creditor: warning | the later of 120 days and 3 intervals plus grace after the last paid expected date; not returned at all 365 days after that |
//! | `missing_payment` (gap) | A slot between the first and the latest booking is empty, whoever initiates the payment. When the allocation matched an extra booking to it, the finding is `resolved_by_evidence` naming that booking (info). When the allocation is in doubt (see `allocation.rs`) it is a warning while current and stays open in the history (info): only an answer or a booking settles it | warning; once 60 days after payments resumed have passed: warning for user and incoming, info for creditor | paid by an extra booking: 60 days after payments resumed. Otherwise never while it is the newest unanswered such gap of its series (it says no catch-up followed); older ones 60 days after payments resumed |
//! | `duplicate_payment` | A slot holds two or more bookings with equal amounts (within 30 percent for variable series), not counting extras the allocation matched to an empty slot | warning | 60 days after the later booking |
//! | `stale_account` | An account's data ends more than the interval plus grace of a series on it before the store's newest data, and payments of that series cannot be checked because of it. One per account: "account ...: no bookings since ...; N expected payments cannot be checked: ..." with every counterparty (the first ten, then "and N more") | warning | never; recording the account as closed ends it |
//! | `amount_change` | A booking differs from the typical amount before it (fixed: any difference; variable: more than 30 percent). Reported once per change; a one-off that the next booking reverses is reported with that note. Two or more changes inside the 90-day window are one finding that lists every move of the amount since the first. Never for a variable series the person pays by own choice (user-initiated) | warning for a higher debit or a lower credit, else info; always info below 2.00; a list takes its highest part | 90 days after the booking |
//! | `schedule_changed` | The payment day moved: confirmed by 3 bookings, or a candidate when one or two bookings were paid outside the tolerance but inside their slot's month | info | 90 days after the first booking on the new day |
//! | `new_series` | The series' first booking is less than 120 days old (not after a schedule change) | info | 60 days after the third booking |
//! | `unusual_charge` | A card payment or direct debit at least 3 times the median of the counterparty's earlier debits outside obligation series (at least 3 of them) and at least 10.00 above it | warning | 60 days after the booking |
//!
//! A month without a booking inside a running series (a gap) is reported
//! the same way for transfers the person makes and for debits a creditor
//! collects. A gap an extra booking paid (the allocation) is settled by that
//! booking and history 60 days after payments resumed; in doubt it is history
//! then too, but open. A gap that nothing
//! paid is still open money: a skipped rent or salary may still be owed and
//! stays a warning; a skipped loan or lease instalment is usually collected
//! later or was returned and settled another way, so it turns info. Either
//! way it stays in the default output, with a note that no catch-up
//! followed, until it is answered or its expected date leaves the history
//! window. Only the newest unanswered such gap of a series stays current;
//! the older ones go to the history, ids unchanged, and the newest counts
//! them in its message. Answering the newest makes the one before it the
//! newest, so an older gap is never hidden by an answer to a newer one.
//!
//! The typical amount before booking `i` is, for fixed series, the most
//! common of the up to six primary bookings before it (at least one); for
//! variable series, their median (at least three).
//!
//! `unusual_charge` only looks at charges the creditor takes (card payments
//! and direct debits), never at transfers the person sends. It skips
//! bookings that belong to an obligation series (their amount changes are
//! that series' findings) and compares with the counterparty's other
//! bookings only. Refunds, cash and returned debits are never among them.
//! When those earlier bookings are widely spread (no single amount makes up
//! half of them), a charge must also be more than twice the highest of them.
//!
//! Nothing older than the history window (365 days) is returned at all,
//! except stopped series, whose window counts from the end of their current
//! window (above), so half-yearly and yearly series stay reachable.
//!
//! Every finding has a stable id: the first 16 hex digits of a SHA-256 over
//! the series id (the counterparty group for `unusual_charge`), the kind and
//! an anchor: the expected date for missing payments and gaps, the first
//! missed date for stopped series, the slot's expected date for duplicates
//! (for within-month series all of these are the calendar month,
//! `YYYY-MM`), the booking date for amount changes, the first booking on the
//! new day for schedule changes, the first booking for new series, the
//! booking date and amount for unusual charges and returned debits, and for
//! a stale account `account:` plus a hash of the account identifier, with
//! the account's newest booking date. A missing
//! payment and the gap it later becomes share an id, so an answer carries
//! over. A list of amount changes keeps the id of its first change.
//!
//! An answer ([`crate::answers`]) is stored under the finding's `ack_key`:
//! the id, or for amount changes the id plus the date of the latest change,
//! so a further change opens the finding again.

use std::collections::HashSet;

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::anchors::{Basis, Coverage, Shortfall};
use crate::answers::{Answer, Answered, FindingState, payment_key};
use crate::assess::{ExpectedPayment, PaymentState, SeriesAssessment, assess, basis_phrase};
use crate::date::Date;
use crate::model::{Direction, Transaction, TxKind};
use crate::recurring::{
    AmountKind, Cadence, Detection, Groups, Initiator, Occurrence, Series, SeriesClass, group_id,
    median, mode_latest,
};

/// Windows and thresholds for findings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FindingsConfig {
    /// Nothing older than this is returned.
    pub history_days: i64,
    /// A series whose first booking is this recent is new.
    pub new_series_days: i64,
    /// A new series stays current this long after its third booking.
    pub new_series_current_days: i64,
    /// Amount and schedule changes stay current this long.
    pub change_days: i64,
    /// A gap stays a warning this long after payments resumed; then it is
    /// history when a catch-up followed, else it stays current as info.
    pub gap_current_days: i64,
    /// A duplicate stays current this long after the later booking.
    pub duplicate_current_days: i64,
    /// A stopped series stays current at least this long after its last paid
    /// expected date.
    pub stopped_current_days: i64,
    /// A stopped series stays current at least this many intervals (plus
    /// grace) after its last paid expected date, and a user-initiated one
    /// keeps alert severity while its last booking is this many intervals old.
    pub stopped_alert_intervals: i64,
    /// Amount changes below this absolute difference (minor units) are info.
    pub material_minor: i64,
    /// An unusual charge is at least this many times the usual amount.
    pub unusual_factor: i64,
    /// ... and at least this much above it (minor units).
    pub unusual_min_excess_minor: i64,
    /// An unusual charge stays current this long.
    pub unusual_current_days: i64,
    /// A returned direct debit stays current this long.
    pub returned_current_days: i64,
}

impl Default for FindingsConfig {
    fn default() -> Self {
        FindingsConfig {
            history_days: 365,
            new_series_days: 120,
            new_series_current_days: 60,
            change_days: 90,
            gap_current_days: 60,
            duplicate_current_days: 60,
            stopped_current_days: 120,
            stopped_alert_intervals: 3,
            material_minor: 200,
            unusual_factor: 3,
            unusual_min_excess_minor: 1_000,
            unusual_current_days: 60,
            returned_current_days: 60,
        }
    }
}

/// What a finding is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    /// An expected booking did not happen.
    MissingPayment,
    /// A series ended or has several payments outstanding.
    StoppedSeries,
    /// The amount of a series changed.
    AmountChange,
    /// A charge far above what the counterparty usually takes.
    UnusualCharge,
    /// The payment day moved.
    ScheduleChanged,
    /// A series started recently.
    NewSeries,
    /// Two bookings of one series inside one interval.
    DuplicatePayment,
    /// A direct debit bounced.
    ReturnedDebit,
    /// An account's data ends well before the date asked about: its
    /// expected payments since cannot be checked.
    StaleAccount,
}

impl FindingKind {
    /// All kinds, in report order.
    pub const ALL: [FindingKind; 9] = [
        FindingKind::ReturnedDebit,
        FindingKind::MissingPayment,
        FindingKind::StoppedSeries,
        FindingKind::AmountChange,
        FindingKind::UnusualCharge,
        FindingKind::ScheduleChanged,
        FindingKind::NewSeries,
        FindingKind::DuplicatePayment,
        FindingKind::StaleAccount,
    ];

    /// snake_case name.
    pub fn as_str(self) -> &'static str {
        match self {
            FindingKind::MissingPayment => "missing_payment",
            FindingKind::StoppedSeries => "stopped_series",
            FindingKind::AmountChange => "amount_change",
            FindingKind::UnusualCharge => "unusual_charge",
            FindingKind::ScheduleChanged => "schedule_changed",
            FindingKind::NewSeries => "new_series",
            FindingKind::DuplicatePayment => "duplicate_payment",
            FindingKind::ReturnedDebit => "returned_debit",
            FindingKind::StaleAccount => "stale_account",
        }
    }
}

/// How urgent a finding is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Worth knowing.
    Info,
    /// Worth checking.
    Warning,
    /// Act now.
    Alert,
}

impl Severity {
    /// snake_case name.
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Info => "info",
            Severity::Warning => "warning",
            Severity::Alert => "alert",
        }
    }

    /// Inverse of [`Severity::as_str`].
    pub fn parse(s: &str) -> Option<Severity> {
        match s {
            "info" => Some(Severity::Info),
            "warning" => Some(Severity::Warning),
            "alert" => Some(Severity::Alert),
            _ => None,
        }
    }
}

/// A person's acknowledgement of a finding.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct Acknowledgement {
    /// The finding's id.
    pub finding_id: String,
    /// Optional note.
    pub note: Option<String>,
    /// When, as given by the caller.
    pub acknowledged_at: String,
}

/// One finding about one series or counterparty.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    /// Stable id (16 hex digits).
    pub id: String,
    /// What an acknowledgement is stored under: the id, or for amount
    /// changes the id plus the date of the latest change, so a further
    /// change surfaces again.
    pub ack_key: String,
    /// What kind of finding.
    pub kind: FindingKind,
    /// How urgent.
    pub severity: Severity,
    /// Past its reporting window; left out of the default output.
    pub historic: bool,
    /// Open, or what the person (or, `resolved_by_evidence`, the tool) set.
    pub state: FindingState,
    /// The person's latest answer, also when the finding is open again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answered: Option<Answered>,
    /// What changed since it was answered (it is open again), or what an
    /// answer to another finding about the same payment said.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changed: Option<String>,
    /// The extra booking counted for it: the one that settles it, for
    /// `resolved_by_evidence`; else the one that may.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
    /// What the absence rests on, for missing payments and gaps:
    /// "balance-proven" or "exported, not balance-proven".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<String>,
    /// The expected payments it is about (`<series id>@<date>`).
    #[serde(skip)]
    pub payments: Vec<String>,
    /// The series it is about (the counterparty group for unusual charges).
    pub series_id: String,
    /// Counterparty name.
    pub counterparty: String,
    /// Debit or credit.
    pub direction: Direction,
    /// Cadence of the series; none for unusual charges.
    pub cadence: Option<Cadence>,
    /// Who initiates the payments; none for unusual charges.
    pub initiator: Option<Initiator>,
    /// Currency of the amounts.
    pub currency: String,
    /// Booking dates involved.
    pub dates: Vec<Date>,
    /// Signed amounts involved, in minor units.
    pub amounts_minor: Vec<i64>,
    /// The expected date, for missing payments, gaps, stopped series and
    /// duplicates (the month's last day for within-month series).
    pub expected_date: Option<Date>,
    /// Payments missed, for missing payments and stopped series.
    pub outstanding_count: Option<usize>,
    /// Their signed total in minor units; only for payments the person sends
    /// or receives, not for collections a creditor stopped.
    pub outstanding_total_minor: Option<i64>,
    /// Previous (or usual) amount, for amount changes and unusual charges.
    pub old_amount_minor: Option<i64>,
    /// New amount, for amount changes and unusual charges.
    pub new_amount_minor: Option<i64>,
    /// For a one-off amount change: the next booking was back at the old amount.
    pub returned_to_usual: Option<bool>,
    /// Previous payment day, for schedule changes.
    pub old_day: Option<u8>,
    /// New payment day, for schedule changes.
    pub new_day: Option<u8>,
    /// One line in plain English.
    pub message: String,
}

impl Finding {
    /// True when the default output shows it: current, and open or seen.
    pub fn is_default_visible(&self) -> bool {
        !self.historic && !self.state.closes()
    }

    /// True when it is current and nobody answered it (or it is open again).
    pub fn is_new(&self) -> bool {
        !self.historic && self.state == FindingState::Open
    }
}

/// The stable id of a finding: 16 hex digits of SHA-256 over series id,
/// kind and anchor.
pub fn finding_id(series_id: &str, kind: FindingKind, anchor: &str) -> String {
    let digest = Sha256::digest(format!("v1|{series_id}|{}|{anchor}", kind.as_str()).as_bytes());
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// A period of one account whose bookings came from a statement without
/// printed balances: they cannot be proven complete. Within it, missing
/// and stopped payments of the series on that account are not reported,
/// and its bookings do not move the horizon past the day before it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct UncheckedPeriod {
    /// The account identifier (never shown in full).
    #[serde(skip)]
    pub account: String,
    /// First day.
    pub from: Date,
    /// Last day.
    pub to: Date,
}

impl UncheckedPeriod {
    /// True when `date` on `account` lies in this period.
    pub fn covers(&self, account: &str, date: Date) -> bool {
        self.from <= date
            && date <= self.to
            && crate::matching::same_account(&self.account, account)
    }
}

/// A stretch that supports no absence, as the horizon reports it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PeriodNote {
    /// The account as shown: its name, else the end of its number.
    pub account: String,
    /// First day.
    pub from: Date,
    /// Last day.
    pub to: Date,
    /// A gap, legacy or unproven.
    pub basis: Basis,
}

/// Most unchecked periods the horizon line names.
const PERIODS_LISTED: usize = 3;

/// How an account identifier is shown anywhere: "ending" and its last four
/// characters, never the whole number (as `stale_account` shows it).
pub fn masked_account(account: &str) -> String {
    account_label(account)
}

/// "ending" and the last four characters of an account identifier.
fn account_label(account: &str) -> String {
    let account = account.trim();
    let tail = account
        .char_indices()
        .rev()
        .nth(3)
        .map_or(account, |(i, _)| &account[i..]);
    format!("ending {tail}")
}

/// The series id of an account's own findings: a hash of the identifier, so
/// the number never appears in an id or in what is stored with it.
fn account_series_id(account: &str) -> String {
    let digest = Sha256::digest(format!("account|{account}").as_bytes());
    let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("account:{hex}")
}

/// Most counterparties a `stale_account` message names one by one.
const STALE_LISTED: usize = 10;

/// One payment that cannot be checked on a lagging account.
type Hit<'a> = (
    &'a str,
    &'a Series,
    &'a SeriesAssessment,
    &'a ExpectedPayment,
);

/// Accounts whose data ends more than a series' interval plus grace before
/// `as_of`, with payments of that series expected since that cannot be
/// checked because of it: one finding each, also when it is the only
/// account, anchored on the account (hashed) and where its data ends,
/// naming every series that cannot be checked on it.
pub(crate) fn stale_accounts(
    judged: &[(&Series, SeriesAssessment)],
    coverage: &Coverage,
    as_of: Date,
    out: &mut Vec<Finding>,
) {
    // Every payment that cannot be checked because its account's data ends.
    let mut hits: Vec<Hit<'_>> = Vec::new();
    for (s, j) in judged {
        for p in &j.expected {
            let Some(account) = p.short_account.as_deref() else {
                continue;
            };
            if p.state == PaymentState::CannotBeChecked
                && matches!(p.shortfall, Some(Shortfall::DataEnds { .. }))
            {
                hits.push((account, s, j, p));
            }
        }
    }
    // An account lags when it ends more than one such series' interval
    // plus grace before the date asked about; then all of them are named.
    let mut lagging: Vec<&str> = hits
        .iter()
        .filter(|(account, s, _, _)| {
            let until = coverage.account(account).and_then(|a| a.ends_for_reader());
            until.map_or(i64::MAX, |u| as_of.days_since(u))
                > s.cadence.nominal_days() + s.grace_days
        })
        .map(|h| h.0)
        .collect();
    lagging.sort_unstable();
    lagging.dedup();
    for &account in &lagging {
        let mut on: Vec<&Hit<'_>> = hits.iter().filter(|h| h.0 == account).collect();
        on.sort_by(|a, b| {
            (a.3.expected_date, &a.1.counterparty).cmp(&(b.3.expected_date, &b.1.counterparty))
        });
        let Some(first) = on.first() else {
            continue;
        };
        let cov = coverage.account(account);
        let label = cov.map_or_else(|| account_label(account), |c| c.account_shown.clone());
        let since = cov
            .and_then(|c| c.ends_for_reader())
            .unwrap_or(first.3.expected_date);
        let n = on.len();
        let mut names: Vec<&str> = Vec::new();
        for h in &on {
            if !names.contains(&h.1.counterparty.as_str()) {
                names.push(&h.1.counterparty);
            }
        }
        let mut listed = names
            .iter()
            .take(STALE_LISTED)
            .copied()
            .collect::<Vec<_>>()
            .join(", ");
        if names.len() > STALE_LISTED {
            listed.push_str(&format!(" and {} more", names.len() - STALE_LISTED));
        }
        // "Verein e.V." ends the sentence by itself.
        if !listed.ends_with('.') {
            listed.push('.');
        }
        let elsewhere = if coverage.accounts.len() < 2 {
            ""
        } else if names.len() == 1 {
            " It was not booked on any other account since."
        } else {
            " None of them was booked on any other account since."
        };
        // Bookings after `since` that no proof or export supports.
        let what = if cov.and_then(|c| c.data_ends()).is_some_and(|d| d > since) {
            "no proven or exported data"
        } else {
            "no bookings"
        };
        let mut f = Draft {
            series_id: account_series_id(account),
            counterparty: format!("account {label}"),
            direction: first.1.direction,
            cadence: None,
            initiator: None,
            currency: first.1.currency.clone(),
            kind: FindingKind::StaleAccount,
            anchor: since.to_string(),
            severity: Severity::Warning,
            historic: false,
            message: format!(
                "account {label}: {what} since {since}; {n} expected {} cannot be checked: {listed}{elsewhere} Import a newer export, or record that the account is closed: payments expected after the closing date are then not expected.",
                if n == 1 { "payment" } else { "payments" }
            ),
        }
        .finish();
        f.dates = vec![since];
        f.expected_date = on.iter().map(|h| h.3.expected_date).min();
        f.outstanding_count = Some(n);
        f.payments = on
            .iter()
            .map(|h| payment_key(&h.2.series_id, h.3.expected_date))
            .collect();
        out.push(f);
    }
}

/// The one finding that a `not_applicable` answer to series `s` was lifted
/// by a booking dated `booked`, after the answer: the series is judged
/// again from it on. Info; historic once `booked` is past the window of a
/// gap.
pub(crate) fn judged_again(
    s: &Series,
    a: &Answer,
    booked: Date,
    as_of: Date,
    cfg: &FindingsConfig,
) -> Finding {
    let day = crate::answers::day_of(&a.answered_at);
    let mut f = Draft::of(
        s,
        FindingKind::NewSeries,
        format!("judged-again|{day}"),
        Severity::Info,
        as_of > booked.add_days(cfg.gap_current_days),
        format!(
            "{}: judged again: a payment arrived after you set it not applicable on {day} (booked on {booked}); payments from it on are expected again.",
            s.counterparty
        ),
    )
    .finish();
    f.dates = vec![booked];
    f
}

/// Detect series in the bookings up to `as_of` and report findings: current
/// ones first, most severe first. Historic findings are included and marked.
///
/// Every account is assumed exported from its first booking to the day
/// before its last ([`Coverage::assumed`]): a payment is only missing when
/// its window ends before the newest booking of every account it was paid
/// from (see [`crate::assess`]). No answer is known here; use
/// [`crate::assess()`] with the store's coverage and answers.
pub fn findings(txns: &[Transaction], as_of: Date, cfg: &FindingsConfig) -> Vec<Finding> {
    let upto: Vec<Transaction> = txns
        .iter()
        .filter(|t| t.booking_date <= as_of)
        .cloned()
        .collect();
    let detection = crate::recurring::detect_series(&upto);
    assess(&upto, &detection, as_of, cfg, None, &[]).findings
}

/// One expected payment the store cannot check.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UncheckedPayment {
    /// The series.
    pub series_id: String,
    /// Counterparty name.
    pub counterparty: String,
    /// Debit or credit.
    pub direction: Direction,
    /// Cadence of the series.
    pub cadence: Cadence,
    /// The expected date (the month's last day for within-month series).
    pub expected_date: Date,
    /// The series' typical signed amount in minor units.
    pub amount_minor: i64,
    /// Currency of the amount.
    pub currency: String,
    /// The last day before the data stops supporting an absence.
    pub data_ends: Date,
    /// Why it cannot be checked: the account and where its data ends, or
    /// the stretch that is a gap, legacy or unproven.
    pub why: String,
}

/// Most unchecked payments [`DataHorizon`] lists one by one; the rest are
/// only counted.
pub const UNCHECKED_LISTED: usize = 5;

/// How far the bank data reaches as of a date, and the expected payments it
/// cannot check, also those on an account with a `stale_account` finding:
/// no answer to that finding makes them checked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DataHorizon {
    /// The date asked about.
    pub as_of: Date,
    /// The newest day whose data supports an absence (proven or exported,
    /// or an export's last day right after), never after `as_of`; on an
    /// account with several currencies the last day any data reaches. None
    /// when no account has such data.
    pub data_ends: Option<Date>,
    /// Earliest day the data behind an unchecked payment ends.
    pub unchecked_since: Option<Date>,
    /// How many expected payments of obligation series cannot be checked,
    /// in the history window. A stopped series expects nothing further.
    pub unchecked_count: usize,
    /// The first [`UNCHECKED_LISTED`] of them, oldest first, without those
    /// `several_currencies` leaves open: no day the data ends is the reason.
    pub unchecked: Vec<UncheckedPayment>,
    /// Stretches up to `as_of` that are a gap, legacy or unproven: no
    /// payment is reported missing there. Left out of the JSON when there
    /// are none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub not_supported: Vec<PeriodNote>,
    /// One phrase per account with a payment that cannot be checked because
    /// the account holds several currencies: none on it is reported missing.
    /// Left out of the JSON when there are none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub several_currencies: Vec<String>,
}

impl DataHorizon {
    /// One line for the reader when expected payments cannot be checked, for
    /// example "bank data ends 2026-12-02; 2 payments expected since then
    /// cannot be checked."; with stretches that support no absence, a
    /// sentence naming them; `None` when there is nothing to say.
    pub fn line(&self) -> Option<String> {
        let mut parts: Vec<String> = self.unchecked_line().into_iter().collect();
        parts.extend(self.periods_line());
        let mixed = self.several_currencies.iter();
        parts.extend(mixed.map(|s| format!("{s}: no payment on it is reported missing.")));
        (!parts.is_empty()).then(|| parts.join(" "))
    }

    fn unchecked_line(&self) -> Option<String> {
        let n = Some(self.unchecked_count).filter(|n| *n > 0)?;
        let ends = match (self.data_ends, self.unchecked_since) {
            (Some(d), Some(s)) if s < d => format!("bank data ends {d} (on some accounts {s}); "),
            (Some(d), _) | (None, Some(d)) => format!("bank data ends {d}; "),
            (None, None) => String::new(),
        };
        let payments = if n == 1 { "payment" } else { "payments" };
        Some(if self.several_currencies.is_empty() {
            format!("{ends}{n} {payments} expected since then cannot be checked.")
        } else {
            format!("{ends}{n} expected {payments} cannot be checked.")
        })
    }

    fn periods_line(&self) -> Option<String> {
        let p = &self.not_supported;
        if p.is_empty() {
            return None;
        }
        let mut named: Vec<String> = p
            .iter()
            .take(PERIODS_LISTED)
            .map(|n| {
                format!(
                    "{} {} to {} ({})",
                    n.account,
                    n.from,
                    n.to,
                    n.basis.as_str()
                )
            })
            .collect();
        if p.len() > PERIODS_LISTED {
            named.push(format!("and {} more", p.len() - PERIODS_LISTED));
        }
        let todo = match p.as_slice() {
            [one] => crate::anchors::import_again(one.from, one.to),
            _ => "import the export or statement covering each of them again".to_string(),
        };
        Some(format!(
            "Not proven or exported: {}; no payment is reported missing there: {todo}.",
            named.join(", ")
        ))
    }
}

/// Where the bank data ends as of `as_of` and which expected payments
/// cannot be checked, under the same assumption as [`findings`].
pub fn data_horizon(txns: &[Transaction], as_of: Date, cfg: &FindingsConfig) -> DataHorizon {
    let upto: Vec<Transaction> = txns
        .iter()
        .filter(|t| t.booking_date <= as_of)
        .cloned()
        .collect();
    let detection = crate::recurring::detect_series(&upto);
    assess(&upto, &detection, as_of, cfg, None, &[]).horizon
}

/// Sort findings: current first, most severe first, then by kind, latest
/// date and counterparty.
pub(crate) fn sort_findings(out: &mut [Finding]) {
    out.sort_by(|a, b| {
        a.historic
            .cmp(&b.historic)
            .then_with(|| b.severity.cmp(&a.severity))
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| b.dates.last().cmp(&a.dates.last()))
            .then_with(|| a.counterparty.cmp(&b.counterparty))
    });
}

/// The findings that are not about one series' expected payments:
/// unusual charges and returned debits.
pub(crate) fn other_findings(
    upto: &[&Transaction],
    groups: &Groups<'_>,
    detection: &Detection,
    as_of: Date,
    cfg: &FindingsConfig,
    out: &mut Vec<Finding>,
) {
    unusual_charges(groups, detection, as_of, cfg, out);
    returned_debits(upto, detection, as_of, cfg, out);
}

fn money(minor: i64, currency: &str) -> String {
    format!(
        "{} {currency}",
        crate::amount::format_amount(minor.saturating_abs(), currency)
    )
}

fn noun(s: &Series) -> &'static str {
    match s.direction {
        Direction::Debit => "payment",
        Direction::Credit => "incoming payment",
    }
}

fn what(s: &Series) -> String {
    format!("{} {}", s.cadence.as_str(), noun(s))
}

fn weekday_name(d: u8) -> &'static str {
    match d {
        0 => "Monday",
        1 => "Tuesday",
        2 => "Wednesday",
        3 => "Thursday",
        4 => "Friday",
        5 => "Saturday",
        _ => "Sunday",
    }
}

/// "1st", "2nd", "15th", "22nd".
fn ordinal(d: u8) -> String {
    let suffix = match (d % 10, d % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{d}{suffix}")
}

/// Stable anchor of slot `k`: the calendar month for within-month series.
fn slot_anchor(s: &Series, k: i64) -> String {
    if s.within_month {
        s.slot_month(k)
    } else {
        s.slot_date(k).to_string()
    }
}

/// "on 2026-09-02", or "in 2026-09" for within-month series.
fn slot_words(s: &Series, k: i64) -> String {
    if s.within_month {
        format!("in {}", s.slot_month(k))
    } else {
        format!("on {}", s.slot_date(k))
    }
}

/// The expected date reported for slot `k`: the month's last day for
/// within-month series.
pub(crate) fn slot_expected(s: &Series, k: i64) -> Date {
    if s.within_month {
        s.due_date(k)
    } else {
        s.slot_date(k)
    }
}

struct Draft {
    series_id: String,
    counterparty: String,
    direction: Direction,
    cadence: Option<Cadence>,
    initiator: Option<Initiator>,
    currency: String,
    kind: FindingKind,
    anchor: String,
    severity: Severity,
    historic: bool,
    message: String,
}

impl Draft {
    fn of(
        s: &Series,
        kind: FindingKind,
        anchor: String,
        severity: Severity,
        historic: bool,
        message: String,
    ) -> Draft {
        Draft {
            series_id: s.id.clone(),
            counterparty: s.counterparty.clone(),
            direction: s.direction,
            cadence: Some(s.cadence),
            initiator: Some(s.initiator),
            currency: s.currency.clone(),
            kind,
            anchor,
            severity,
            historic,
            message,
        }
    }

    fn finish(self) -> Finding {
        let id = finding_id(&self.series_id, self.kind, &self.anchor);
        Finding {
            ack_key: id.clone(),
            id,
            kind: self.kind,
            severity: self.severity,
            historic: self.historic,
            state: FindingState::Open,
            answered: None,
            changed: None,
            evidence: None,
            coverage: None,
            payments: Vec::new(),
            series_id: self.series_id,
            counterparty: self.counterparty,
            direction: self.direction,
            cadence: self.cadence,
            initiator: self.initiator,
            currency: self.currency,
            dates: Vec::new(),
            amounts_minor: Vec::new(),
            expected_date: None,
            outstanding_count: None,
            outstanding_total_minor: None,
            old_amount_minor: None,
            new_amount_minor: None,
            returned_to_usual: None,
            old_day: None,
            new_day: None,
            message: self.message,
        }
    }
}

/// Findings for one series from its assessment `j` (none for habits and
/// interest, which produce no findings). `answered` are the ids of findings
/// the person answered: the newest gap that is not answered counts the
/// older ones, so answering one never hides an older gap.
pub(crate) fn finding_series(
    s: &Series,
    j: Option<&SeriesAssessment>,
    as_of: Date,
    cfg: &FindingsConfig,
    answered: &HashSet<&str>,
) -> Vec<Finding> {
    let Some(j) = j else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let history_start = as_of.add_days(-cfg.history_days);
    missing_and_stopped(s, j, as_of, cfg, &mut out);
    gaps(s, j, as_of, cfg, answered, &mut out);
    duplicates(s, j, as_of, cfg, history_start, &mut out);
    amount_changes(s, as_of, cfg, history_start, &mut out);
    schedule_changed(s, as_of, cfg, history_start, &mut out);
    new_series(s, as_of, cfg, &mut out);
    // Bookings with labels the profile does not know never raise an alert.
    if s.initiator == Initiator::Unknown {
        for f in &mut out {
            f.severity = f.severity.min(Severity::Warning);
        }
    }
    out
}

fn schedule_changed(
    s: &Series,
    as_of: Date,
    cfg: &FindingsConfig,
    history_start: Date,
    out: &mut Vec<Finding>,
) {
    let Some(c) = &s.schedule_change else {
        return;
    };
    if c.since < history_start {
        return;
    }
    let message = if c.confirmed {
        let (old, new) = if s.cadence == Cadence::Weekly {
            (
                weekday_name(c.previous_day).to_string(),
                weekday_name(c.new_day).to_string(),
            )
        } else {
            (
                format!("day {}", c.previous_day),
                format!("day {}", c.new_day),
            )
        };
        format!(
            "{}: the {} moved from {old} to {new} since {}.",
            s.counterparty,
            what(s),
            c.since
        )
    } else {
        format!(
            "{}: the {} on {} was paid on the {} instead of around the {}; the next one is expected on the {}.",
            s.counterparty,
            what(s),
            c.since,
            ordinal(c.new_day),
            ordinal(c.previous_day),
            ordinal(c.new_day)
        )
    };
    let mut f = Draft::of(
        s,
        FindingKind::ScheduleChanged,
        c.since.to_string(),
        Severity::Info,
        c.since < as_of.add_days(-cfg.change_days),
        message,
    )
    .finish();
    f.dates = vec![c.since];
    f.old_day = Some(c.previous_day);
    f.new_day = Some(c.new_day);
    out.push(f);
}

fn new_series(s: &Series, as_of: Date, cfg: &FindingsConfig, out: &mut Vec<Finding>) {
    if s.schedule_change.is_some() || s.first_date < as_of.add_days(-cfg.new_series_days) {
        return;
    }
    let trigger = s.primaries().nth(2).map_or(s.last_date, |o| o.date);
    let mut f = Draft::of(
        s,
        FindingKind::NewSeries,
        s.first_date.to_string(),
        Severity::Info,
        as_of > trigger.add_days(cfg.new_series_current_days),
        format!(
            "{}: new {} of {} since {}, {} bookings so far.",
            s.counterparty,
            what(s),
            money(s.typical_amount_minor, &s.currency),
            s.first_date,
            s.count
        ),
    )
    .finish();
    f.dates = vec![s.first_date];
    f.amounts_minor = vec![s.typical_amount_minor];
    out.push(f);
}

fn in_slot(s: &Series, k: i64) -> Vec<&Occurrence> {
    s.occurrences.iter().filter(|o| o.slot == k).collect()
}

/// What the absence of `ps` rests on: " Checked on account X: exported,
/// not balance-proven." and the phrase alone.
fn checked_on(j: &SeriesAssessment, ps: &[&ExpectedPayment]) -> Option<(String, String)> {
    let basis = ps.iter().filter_map(|p| p.basis).min()?;
    let phrase = basis_phrase(basis).to_string();
    let on = match j.accounts.as_slice() {
        [] => String::new(),
        [one] => format!(" on account {one}"),
        many => format!(" on accounts {}", many.join(", ")),
    };
    Some((format!(" Checked{on}: {phrase}."), phrase))
}

/// Payments after the latest booking that the data shows missing: one is a
/// missing payment, two or more a stopped series. Payments that cannot be
/// checked are never counted as outstanding; the finding names them.
fn missing_and_stopped(
    s: &Series,
    j: &SeriesAssessment,
    as_of: Date,
    cfg: &FindingsConfig,
    out: &mut Vec<Finding>,
) {
    let tail: Vec<&ExpectedPayment> = j.tail().collect();
    let missed: Vec<&ExpectedPayment> = tail
        .iter()
        .copied()
        .filter(|p| p.state == PaymentState::Missing)
        .collect();
    let Some(first_p) = missed.first() else {
        return;
    };
    let first_k = first_p.slot;
    let n = missed.len();
    let interval = s.cadence.nominal_days();
    // Current for the stopped window, then in the history for the history
    // window, both counted from the last paid expected date: a yearly series
    // stays reachable for years, not 365 days from its last booking.
    let stopped_window = cfg
        .stopped_current_days
        .max(cfg.stopped_alert_intervals * interval + s.grace_days);
    let last_paid = s.slot_date(s.last_slot());
    if n >= 2 && as_of > last_paid.add_days(stopped_window + cfg.history_days) {
        return;
    }
    let first = first_p.expected_date;
    let total = s
        .typical_amount_minor
        .saturating_mul(i64::try_from(n).unwrap_or(i64::MAX));
    let recent = as_of.days_since(s.last_date) <= cfg.stopped_alert_intervals * interval;
    let creditor = s.initiator == Initiator::Creditor;
    let kind = if n == 1 {
        FindingKind::MissingPayment
    } else {
        FindingKind::StoppedSeries
    };
    let severity = match (creditor, n, recent) {
        (true, _, _) => Severity::Warning,
        (false, 1, _) | (false, _, true) => Severity::Alert,
        (false, _, false) => Severity::Warning,
    };
    let historic = n >= 2 && as_of > last_paid.add_days(stopped_window);
    let mut message = if creditor {
        format!(
            "{} has not collected the {} {} since {}; confirm it was cancelled or check for a failed payment.",
            s.counterparty,
            s.cadence.as_str(),
            money(s.typical_amount_minor, &s.currency),
            s.last_date
        )
    } else if n == 1 {
        format!(
            "{}: the {} of {} expected {} has not been booked ({} days ago); the last one was on {}.",
            s.counterparty,
            what(s),
            money(s.typical_amount_minor, &s.currency),
            slot_words(s, first_k),
            as_of.days_since(first),
            s.last_date
        )
    } else if recent {
        format!(
            "{}: {n} {} {}s of {} have not been booked since {}; {} outstanding, the first expected {}.",
            s.counterparty,
            s.cadence.as_str(),
            noun(s),
            money(s.typical_amount_minor, &s.currency),
            s.last_date,
            money(total, &s.currency),
            slot_words(s, first_k)
        )
    } else {
        format!(
            "{}: the {} of {} has stopped; the last one was on {} and {n} expected dates have passed since.",
            s.counterparty,
            what(s),
            money(s.typical_amount_minor, &s.currency),
            s.last_date
        )
    };
    let checked = checked_on(j, &missed);
    if let Some((sentence, _)) = &checked {
        message.push_str(sentence);
    }
    let unchecked: Vec<&&ExpectedPayment> = tail
        .iter()
        .filter(|p| p.state == PaymentState::CannotBeChecked)
        .collect();
    if let Some(sf) = unchecked.first().and_then(|p| p.shortfall.as_ref()) {
        let m = unchecked.len();
        message.push_str(&format!(
            " {m} other expected {} cannot be checked: {}.",
            if m == 1 { "payment" } else { "payments" },
            sf.phrase()
        ));
    }
    let mut f = Draft::of(
        s,
        kind,
        slot_anchor(s, first_k),
        severity,
        historic,
        message,
    )
    .finish();
    f.dates = vec![s.last_date];
    f.amounts_minor = vec![s.typical_amount_minor];
    f.expected_date = Some(first);
    f.outstanding_count = Some(n);
    f.outstanding_total_minor = (!creditor).then_some(total);
    f.coverage = checked.map(|c| c.1);
    f.payments = missed
        .iter()
        .map(|p| payment_key(&s.id, p.expected_date))
        .collect();
    out.push(f);
}

/// Empty slots between the first and the latest booking: missing (a gap),
/// or paid by an extra booking (resolved by that evidence).
fn gaps(
    s: &Series,
    j: &SeriesAssessment,
    as_of: Date,
    cfg: &FindingsConfig,
    answered: &HashSet<&str>,
    out: &mut Vec<Finding>,
) {
    let first_slot = s.first_slot();
    let last_slot = s.last_slot();
    let allocated = |p: &ExpectedPayment| j.allocation.iter().find(|a| a.pays == p.expected_date);
    let empty: Vec<&ExpectedPayment> = j
        .expected
        .iter()
        .filter(|p| !p.after_last && p.slot > first_slot && p.slot < last_slot)
        .filter(|p| {
            p.state == PaymentState::Missing
                || (p.state == PaymentState::Paid && allocated(p).is_some())
        })
        .collect();
    let open_gaps: Vec<i64> = empty
        .iter()
        .filter(|p| p.state == PaymentState::Missing)
        .map(|p| p.slot)
        .collect();
    let id_of = |k: i64| finding_id(&s.id, FindingKind::MissingPayment, &slot_anchor(s, k));
    // The newest gap nothing paid that the person did not answer: it stays
    // current and counts the older ones. An answer to a newer gap never
    // hides an older one.
    let newest_open = open_gaps
        .iter()
        .rev()
        .copied()
        .find(|k| !answered.contains(id_of(*k).as_str()));
    for p in empty {
        let k = p.slot;
        let expected = p.expected_date;
        let resumed = s.occurrences.iter().find(|o| o.slot > k).map(|o| o.date);
        let around = if s.within_month {
            slot_words(s, k)
        } else {
            format!("around {}", s.slot_date(k))
        };
        let mut message = format!(
            "{}: the {} expected {around} was never booked",
            s.counterparty,
            what(s)
        );
        if let Some(r) = resumed {
            message.push_str(&format!("; payments resumed on {r}"));
        }
        let past_window = resumed.is_some_and(|r| as_of > r.add_days(cfg.gap_current_days));
        let mut f = if let Some(a) = allocated(p) {
            // Paid by an extra booking. That booking may as well have been
            // a double charge, so while current it stays a visible info
            // line; past its window the evidence settles it. An allocation in
            // doubt is a question: time ends the reminding, not the doubt, so
            // it goes to the history open.
            let due = if s.within_month {
                s.slot_month(k).to_string()
            } else {
                s.slot_date(k).to_string()
            };
            let message = if let Some(d) = &a.doubt {
                format!(
                    "{}: two bookings ({}, {}) both name {}, and the {} of {due} was never booked: either one of the two is a double payment and {due} is still open, or the extra booking of {} pays it. Answer explained when it pays {due}, skip_once when {due} is not owed; not_applicable is for the whole series: no payment is expected from {due} on.",
                    s.counterparty,
                    d.other.min(a.booked_on),
                    d.other.max(a.booked_on),
                    d.month,
                    what(s),
                    a.booked_on
                )
            } else {
                format!(
                    "{}: the {} of {due} was not paid on time; the extra booking of {} is counted for it ({}): if that was a double charge, {due} is still open.",
                    s.counterparty,
                    what(s),
                    a.booked_on,
                    if a.catch_up {
                        "a catch-up"
                    } else {
                        "paid in advance"
                    }
                )
            };
            let mut f = Draft::of(
                s,
                FindingKind::MissingPayment,
                slot_anchor(s, k),
                if a.doubt.is_some() && !past_window {
                    Severity::Warning
                } else {
                    Severity::Info
                },
                past_window,
                message,
            )
            .finish();
            if past_window && a.doubt.is_none() {
                f.state = FindingState::ResolvedByEvidence;
            }
            f.evidence = Some(a.booking.clone());
            f
        } else {
            message.push('.');
            // One that nothing paid stays current while it is the newest
            // such gap of the series (answered or not), or the newest one
            // nobody answered: the payment may still be owed or due.
            let newest = newest_open == Some(k) || open_gaps.last() == Some(&k);
            if past_window {
                message.push_str(match s.initiator {
                    Initiator::Creditor => {
                        " No catch-up collection followed: it may still be collected, or it was settled another way."
                    }
                    Initiator::User => {
                        " No catch-up payment followed: check whether it is still owed."
                    }
                    Initiator::Incoming => {
                        " No catch-up payment followed: check whether it is still owed to you."
                    }
                    Initiator::Unknown => {
                        " No catch-up booking followed: check whether it is still open."
                    }
                });
            }
            // The newest gap nothing paid counts the older ones, which may
            // already be in the history, whether or not it is past its window.
            let earlier = open_gaps.iter().filter(|j| **j < k).count();
            if newest && earlier > 0 {
                message.push_str(&format!(
                    " {earlier} earlier {} of this series had no catch-up either.",
                    if earlier == 1 { "gap" } else { "gaps" }
                ));
            }
            let checked = checked_on(j, &[p]);
            if let Some((sentence, _)) = &checked {
                message.push_str(sentence);
            }
            // Money still owed (a payment the person makes or receives) stays
            // a warning; a creditor collects again or writes, so its gap is
            // info.
            let severity = if !past_window {
                Severity::Warning
            } else {
                match s.initiator {
                    Initiator::User | Initiator::Incoming => Severity::Warning,
                    Initiator::Creditor | Initiator::Unknown => Severity::Info,
                }
            };
            let mut f = Draft::of(
                s,
                FindingKind::MissingPayment,
                slot_anchor(s, k),
                severity,
                past_window && !newest,
                message,
            )
            .finish();
            f.coverage = checked.map(|c| c.1);
            f
        };
        f.dates = resumed.map(|r| vec![r]).unwrap_or_default();
        f.amounts_minor = vec![s.typical_amount_minor];
        f.expected_date = Some(expected);
        f.payments = vec![payment_key(&s.id, expected)];
        out.push(f);
    }
}

/// Slots with two or more bookings of about the same amount, leaving out
/// the extra bookings the allocation matched to an empty slot.
fn duplicates(
    s: &Series,
    j: &SeriesAssessment,
    as_of: Date,
    cfg: &FindingsConfig,
    history_start: Date,
    out: &mut Vec<Finding>,
) {
    let matched: HashSet<&str> = j.allocation.iter().map(|a| a.booking.as_str()).collect();
    for k in s.first_slot()..=s.last_slot() {
        let occ = in_slot(s, k);
        let Some(p) = occ.iter().find(|o| o.primary) else {
            continue;
        };
        let doubles: Vec<&&Occurrence> = occ
            .iter()
            .filter(|o| {
                o.primary
                    || (!matched.contains(o.transaction_id.as_str())
                        && !s
                            .amount_kind
                            .differs(o.amount_minor, p.amount_minor, p.amount_minor))
            })
            .collect();
        let Some(latest) = doubles.iter().map(|o| o.date).max() else {
            continue;
        };
        if doubles.len() < 2 || latest < history_start {
            continue;
        }
        let dates: Vec<Date> = doubles.iter().map(|o| o.date).collect();
        let listed: Vec<String> = dates.iter().map(Date::to_string).collect();
        let message = format!(
            "{}: {} bookings of {} within one {} interval ({}); no empty interval nearby that it could pay.",
            s.counterparty,
            doubles.len(),
            money(p.amount_minor, &s.currency),
            s.cadence.as_str(),
            listed.join(", ")
        );
        let mut f = Draft::of(
            s,
            FindingKind::DuplicatePayment,
            slot_anchor(s, k),
            Severity::Warning,
            as_of > latest.add_days(cfg.duplicate_current_days),
            message,
        )
        .finish();
        f.dates = dates;
        f.amounts_minor = doubles.iter().map(|o| o.amount_minor).collect();
        f.expected_date = Some(slot_expected(s, k));
        out.push(f);
    }
}

/// The typical amount before primary `i`: mode of up to six before (fixed,
/// at least one), median of up to six before (variable, at least three).
fn typical_before(kind: AmountKind, amounts: &[i64], i: usize) -> Option<i64> {
    let before = amounts.get(i.saturating_sub(6)..i)?;
    match kind {
        AmountKind::Fixed => mode_latest(before),
        AmountKind::Variable if before.len() >= 3 => Some(median(&mut before.to_vec())),
        AmountKind::Variable => None,
    }
}

fn amount_changes(
    s: &Series,
    as_of: Date,
    cfg: &FindingsConfig,
    history_start: Date,
    out: &mut Vec<Finding>,
) {
    // A variable amount the person sends by choice is not a price change.
    if s.initiator == Initiator::User && s.amount_kind == AmountKind::Variable {
        return;
    }
    let prims: Vec<&Occurrence> = s.primaries().collect();
    let amounts: Vec<i64> = prims.iter().map(|o| o.amount_minor).collect();
    let kind = s.amount_kind;
    let deviant = |i: usize| -> Option<i64> {
        let tb = typical_before(kind, &amounts, i)?;
        kind.differs(*amounts.get(i)?, tb, tb).then_some(tb)
    };
    let severity_of = |old: i64, new: i64| -> Severity {
        let diff = (new.saturating_abs() - old.saturating_abs()).saturating_abs();
        let up = new.abs() > old.abs();
        match (s.direction, up) {
            _ if diff < cfg.material_minor => Severity::Info,
            (Direction::Debit, true) | (Direction::Credit, false) => Severity::Warning,
            _ => Severity::Info,
        }
    };
    let window_start = as_of.add_days(-cfg.change_days);
    // (index, usual amount before) of every change event.
    let mut events: Vec<(usize, i64)> = Vec::new();
    for (i, o) in prims.iter().enumerate() {
        let Some(old) = deviant(i) else {
            continue;
        };
        // Not a new change when it continues the previous booking's new level.
        if i >= 1
            && deviant(i - 1).is_some()
            && !kind.differs(o.amount_minor, amounts[i - 1], amounts[i - 1])
        {
            continue;
        }
        if o.date >= history_start {
            events.push((i, old));
        }
    }
    let current: Vec<(usize, i64)> = events
        .iter()
        .copied()
        .filter(|(i, _)| prims.get(*i).is_some_and(|o| o.date >= window_start))
        .collect();
    if let [(first, usual), _, ..] = current.as_slice() {
        // Several changes in the window: one finding that lists every move
        // of the amount from the first change on.
        let moves: Vec<&Occurrence> = (*first..prims.len())
            .filter(|&j| j == *first || kind.differs(amounts[j], amounts[j - 1], amounts[j - 1]))
            .filter_map(|j| prims.get(j).copied())
            .collect();
        let mut severity = Severity::Info;
        let mut before = *usual;
        for m in &moves {
            severity = severity.max(severity_of(before, m.amount_minor));
            before = m.amount_minor;
        }
        let since = prims.get(*first).map_or(as_of, |o| o.date);
        let listed: Vec<String> = moves
            .iter()
            .map(|m| format!("{} on {}", money(m.amount_minor, &s.currency), m.date))
            .collect();
        let latest = moves.last().map_or(since, |m| m.date);
        let mut f = Draft::of(
            s,
            FindingKind::AmountChange,
            since.to_string(),
            severity,
            false,
            format!(
                "{}: {} amount changes since {since}: {}; the earlier usual amount was {}.",
                s.counterparty,
                moves.len(),
                listed.join(", "),
                money(*usual, &s.currency)
            ),
        )
        .finish();
        f.ack_key = format!("{}@{latest}", f.id);
        f.dates = moves.iter().map(|m| m.date).collect();
        f.amounts_minor = moves.iter().map(|m| m.amount_minor).collect();
        f.old_amount_minor = Some(*usual);
        f.new_amount_minor = moves.last().map(|m| m.amount_minor);
        out.push(f);
    }
    let collapsed = current.len() >= 2;
    for (i, old) in events {
        let Some(o) = prims.get(i).copied() else {
            continue;
        };
        if collapsed && o.date >= window_start {
            continue;
        }
        let returned = amounts
            .get(i + 1)
            .map(|next| !kind.differs(*next, old, old));
        let severity = severity_of(old, o.amount_minor);
        let message = if returned == Some(true) {
            format!(
                "{}: the {} on {} was {} instead of the usual {}; the next booking returned to the usual amount.",
                s.counterparty,
                what(s),
                o.date,
                money(o.amount_minor, &s.currency),
                money(old, &s.currency)
            )
        } else {
            format!(
                "{}: the {} changed from {} to {} on {}.",
                s.counterparty,
                what(s),
                money(old, &s.currency),
                money(o.amount_minor, &s.currency),
                o.date
            )
        };
        let mut f = Draft::of(
            s,
            FindingKind::AmountChange,
            o.date.to_string(),
            severity,
            o.date < window_start,
            message,
        )
        .finish();
        f.ack_key = format!("{}@{}", f.id, o.date);
        f.dates = vec![o.date];
        f.amounts_minor = vec![old, o.amount_minor];
        f.old_amount_minor = Some(old);
        f.new_amount_minor = Some(o.amount_minor);
        f.returned_to_usual = returned;
        out.push(f);
    }
}

/// Debits far above what a counterparty usually takes, whether or not its
/// bookings form a series.
fn unusual_charges(
    groups: &Groups<'_>,
    detection: &Detection,
    as_of: Date,
    cfg: &FindingsConfig,
    out: &mut Vec<Finding>,
) {
    let history_start = as_of.add_days(-cfg.history_days);
    let obligation: HashSet<&str> = detection
        .series
        .iter()
        .filter(|s| s.class == SeriesClass::Obligation)
        .flat_map(|s| s.occurrences.iter().map(|o| o.transaction_id.as_str()))
        .collect();
    for (key, members) in groups {
        if key.1 != Direction::Debit {
            continue;
        }
        // Bookings outside obligation series: the counterparty's spending.
        let loose: Vec<&Transaction> = members
            .iter()
            .copied()
            .filter(|t| !obligation.contains(t.id.as_str()))
            .collect();
        for (i, t) in loose.iter().enumerate().skip(3) {
            // Only charges the creditor takes: card payments and direct debits.
            if t.booking_date < history_start
                || !matches!(t.kind, TxKind::Card | TxKind::DirectDebit)
            {
                continue;
            }
            let earlier: Vec<i64> = loose
                .get(..i)
                .unwrap_or_default()
                .iter()
                .map(|e| e.amount_minor.saturating_abs())
                .collect();
            let usual = median(&mut earlier.clone());
            let amount = t.amount_minor.saturating_abs();
            if amount < usual.saturating_mul(cfg.unusual_factor)
                || amount - usual < cfg.unusual_min_excess_minor
            {
                continue;
            }
            // Widely spread spending: only more than twice the highest counts.
            let top =
                mode_latest(&earlier).map_or(0, |m| earlier.iter().filter(|a| **a == m).count());
            let max = earlier.iter().copied().max().unwrap_or(0);
            if top * 2 < earlier.len() && max.saturating_mul(2) >= amount {
                continue;
            }
            let mut f = Draft {
                series_id: group_id(key),
                counterparty: t.payee.clone(),
                direction: Direction::Debit,
                cadence: None,
                initiator: None,
                currency: key.2.clone(),
                kind: FindingKind::UnusualCharge,
                anchor: format!("{}|{}", t.booking_date, t.amount_minor),
                severity: Severity::Warning,
                historic: as_of > t.booking_date.add_days(cfg.unusual_current_days),
                message: format!(
                    "{} charged {} on {}; the usual amount is {} ({} earlier bookings).",
                    t.payee,
                    money(t.amount_minor, &key.2),
                    t.booking_date,
                    money(usual, &key.2),
                    earlier.len()
                ),
            }
            .finish();
            f.dates = vec![t.booking_date];
            f.amounts_minor = vec![t.amount_minor];
            f.old_amount_minor = Some(-usual);
            f.new_amount_minor = Some(t.amount_minor);
            out.push(f);
        }
    }
}

/// Returned direct debits, linked to the series they belong to when one
/// matches: same IBAN (or counterparty name), preferring the same amount.
fn returned_debits(
    txns: &[&Transaction],
    detection: &Detection,
    as_of: Date,
    cfg: &FindingsConfig,
    out: &mut Vec<Finding>,
) {
    let history_start = as_of.add_days(-cfg.history_days);
    for t in txns.iter().filter(|t| t.kind == TxKind::ReturnedDebit) {
        if t.booking_date < history_start {
            continue;
        }
        let amount = t.amount_minor.saturating_abs();
        let same_party = |s: &&Series| {
            s.direction == Direction::Debit
                && s.currency == t.currency
                && match (&s.iban, &t.iban) {
                    (Some(a), Some(b)) => a == b,
                    _ => s.matches_counterparty(&t.payee),
                }
        };
        let series =
            detection.series.iter().filter(same_party).min_by_key(|s| {
                (s.typical_amount_minor.saturating_abs() - amount).saturating_abs()
            });
        let counterparty = series.map_or_else(|| t.payee.clone(), |s| s.counterparty.clone());
        let series_id = series.map_or_else(
            || {
                let key = t.iban.as_ref().map_or_else(
                    || format!("payee:{}", t.payee_norm),
                    |i| format!("iban:{i}"),
                );
                format!("{key}/debit/{}", t.currency)
            },
            |s| s.id.clone(),
        );
        let mut f = Draft {
            series_id,
            counterparty: counterparty.clone(),
            direction: Direction::Debit,
            cadence: series.map(|s| s.cadence),
            initiator: Some(Initiator::Creditor),
            currency: t.currency.clone(),
            kind: FindingKind::ReturnedDebit,
            anchor: format!("{}|{}", t.booking_date, t.amount_minor),
            severity: Severity::Alert,
            historic: as_of > t.booking_date.add_days(cfg.returned_current_days),
            message: format!(
                "A direct debit of {} by {counterparty} was returned on {}; check whether the payment must be repeated.",
                money(t.amount_minor, &t.currency),
                t.booking_date
            ),
        }
        .finish();
        f.dates = vec![t.booking_date];
        f.amounts_minor = vec![t.amount_minor];
        out.push(f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assess::Assessment;
    use crate::model::TxKind;
    use crate::testutil::{data_until, date, monthly, refs, series, tx, with_kind};

    const IBAN: &str = "DE00123400000000000001";

    /// Findings as of `as_of` for a store whose data reaches that day: the
    /// bookings plus one account fee on `as_of`, a booking no series or
    /// unusual charge can use. Without it the horizon is the last booking of
    /// the series and nothing after it is missing.
    fn run(txns: &[Transaction], as_of: &str) -> Vec<Finding> {
        findings(
            &data_until(txns, as_of),
            date(as_of),
            &FindingsConfig::default(),
        )
    }

    #[test]
    fn findings_with_a_detection_equal_findings() {
        // A series that stops, a returned debit and an unusual charge.
        let mut txns = series(
            &refs(&monthly(2025, 10, 1, 8)),
            -4_990,
            "Beispiel Fitness GmbH",
            IBAN,
        );
        let mut back = tx("2026-03-03", 4_990, "Beispiel Fitness GmbH", Some(IBAN), "");
        back.kind = TxKind::ReturnedDebit;
        txns.push(back);
        for (d, a) in [
            ("2025-11-10", -1_200),
            ("2026-01-12", -1_500),
            ("2026-02-11", -1_300),
            ("2026-05-20", -9_900),
        ] {
            txns.push(tx(d, a, "Musterladen", None, ""));
        }
        let detection = crate::detect_series(&txns);
        let cfg = FindingsConfig::default();
        for as_of in ["2026-01-15", "2026-05-25", "2026-09-01", "2027-06-01"] {
            assert_eq!(
                assess(&txns, &detection, date(as_of), &cfg, None, &[]).findings,
                findings(&txns, date(as_of), &cfg),
                "{as_of}"
            );
            assert_eq!(
                assess(&txns, &detection, date(as_of), &cfg, None, &[]).horizon,
                data_horizon(&txns, date(as_of), &cfg),
                "{as_of}"
            );
        }
        // With data to September the gym has stopped.
        assert!(
            run(&txns, "2026-09-01")
                .iter()
                .any(|f| f.kind == FindingKind::StoppedSeries)
        );
        // Horizons before `as_of` of both kinds (the store's for the rent
        // and salary, an account's for the debits), lagging accounts, a
        // bank switch and a card account with a single series.
        let txns = four_accounts();
        let detection = crate::detect_series(&txns);
        let mut kinds = HashSet::new();
        for as_of in ["2025-12-20", "2026-08-01", "2026-12-18", "2027-01-20"] {
            let list = findings(&txns, date(as_of), &cfg);
            assert_eq!(
                assess(&txns, &detection, date(as_of), &cfg, None, &[]).findings,
                list,
                "{as_of}"
            );
            assert_eq!(
                assess(&txns, &detection, date(as_of), &cfg, None, &[]).horizon,
                data_horizon(&txns, date(as_of), &cfg),
                "{as_of}"
            );
            kinds.extend(list.iter().map(|f| f.kind));
        }
        assert!(kinds.contains(&FindingKind::StaleAccount), "{kinds:?}");
        // As of 2026-08-01 the store's data ends before `as_of` too.
        let h = data_horizon(&txns, date("2026-08-01"), &cfg);
        assert!(h.data_ends < Some(date("2026-08-01")));
    }

    /// Kind and severity of the findings the default output shows.
    fn visible(list: &[Finding]) -> Vec<(FindingKind, Severity)> {
        list.iter()
            .filter(|f| f.is_default_visible())
            .map(|f| (f.kind, f.severity))
            .collect()
    }

    fn transfers(dates: &[&str], amount: i64, payee: &str) -> Vec<Transaction> {
        with_kind(series(dates, amount, payee, IBAN), TxKind::Transfer)
    }

    fn amounts_series(dates: &[String], amounts: &[i64]) -> Vec<Transaction> {
        dates
            .iter()
            .zip(amounts)
            .map(|(d, a)| tx(d, *a, "Beispiel Abo", Some(IBAN), "Beitrag"))
            .collect()
    }

    const RENT: [&str; 13] = [
        "2025-10-01",
        "2025-10-31",
        "2025-12-02",
        "2026-01-08",
        "2026-02-02",
        "2026-03-02",
        "2026-04-01",
        "2026-05-04",
        "2026-06-01",
        "2026-07-09",
        "2026-08-03",
        "2026-10-02",
        "2026-11-02",
    ];

    #[test]
    fn skipped_manual_rent_is_missing_now_and_a_gap_later() {
        let txns = transfers(&RENT, -115_000, "Vermietung Lindenhof GbR");
        assert!(run(&txns, "2026-09-08").is_empty());
        let now = run(&txns, "2026-09-29");
        assert_eq!(
            visible(&now),
            [(FindingKind::MissingPayment, Severity::Alert)]
        );
        assert_eq!(now[0].expected_date, Some(date("2026-09-02")));
        assert_eq!(now[0].outstanding_count, Some(1));
        assert_eq!(now[0].outstanding_total_minor, Some(-115_000));
        assert_eq!(now[0].initiator, Some(Initiator::User));
        // Paid again on 2026-10-02: a warning gap for 60 days. No double
        // payment made it up: a rent still owed, so it stays a current
        // warning after that, saying so.
        let nov = run(&txns, "2026-11-20");
        assert_eq!(
            visible(&nov),
            [(FindingKind::MissingPayment, Severity::Warning)]
        );
        let dec = run(&txns, "2026-12-04");
        assert_eq!(
            visible(&dec),
            [(FindingKind::MissingPayment, Severity::Warning)]
        );
        assert_eq!(dec.len(), 1);
        assert!(!dec[0].historic);
        assert!(
            dec[0].message.contains(
                "payments resumed on 2026-10-02. No catch-up payment followed: check whether it is still owed."
            ),
            "{}",
            dec[0].message
        );
        // The alert and the later gap share an id, so an acknowledgement carries over.
        assert_eq!(now[0].id, dec[0].id);
        // A rent paid twice in October made it up: history after 60 days.
        let mut caught_up = txns.clone();
        caught_up.extend(transfers(
            &["2026-10-09"],
            -115_000,
            "Vermietung Lindenhof GbR",
        ));
        let dec = run(&caught_up, "2026-12-04");
        let gap = dec
            .iter()
            .find(|f| f.kind == FindingKind::MissingPayment)
            .unwrap();
        assert!(gap.historic && gap.severity == Severity::Info);
        assert_eq!(gap.id, now[0].id);
    }

    /// Monthly bookings around the 1st from `from` (year, month) for `n`
    /// months, without the month `skip` (`YYYY-MM`).
    fn skipped_month(
        from: (i32, u8),
        n: usize,
        skip: &str,
        kind: TxKind,
        amount: i64,
        payee: &str,
    ) -> Vec<Transaction> {
        let dates: Vec<String> = monthly(from.0, from.1, 1, n)
            .into_iter()
            .filter(|d| !d.starts_with(skip))
            .collect();
        with_kind(series(&refs(&dates), amount, payee, IBAN), kind)
    }

    /// The gaps among `list`, as (severity, historic).
    fn gaps_in(list: &[Finding]) -> Vec<(Severity, bool)> {
        list.iter()
            .filter(|f| f.kind == FindingKind::MissingPayment && f.outstanding_count.is_none())
            .map(|f| (f.severity, f.historic))
            .collect()
    }

    #[test]
    fn skipped_month_in_a_running_series_whoever_initiates_it() {
        // Three series of one shape, December 2025 to December 2026, each
        // with one month without a booking; asked on 2026-12-18.
        let as_of = "2026-12-18";
        let rent = skipped_month(
            (2025, 12),
            13,
            "2026-11",
            TxKind::Transfer,
            -95_000,
            "Vermietung Beispielhof",
        );
        let loan = skipped_month(
            (2025, 12),
            13,
            "2026-08",
            TxKind::DirectDebit,
            -38_500,
            "Beispiel Kreditbank",
        );
        let lease = skipped_month(
            (2025, 12),
            13,
            "2026-09",
            TxKind::DirectDebit,
            -31_245,
            "Muster Leasing",
        );
        // The rent's gap is a month old: a warning, as before.
        let r = run(&rent, as_of);
        assert_eq!(gaps_in(&r), [(Severity::Warning, false)]);
        assert_eq!(r[0].initiator, Some(Initiator::User));
        // The loan's and the lease's gaps are older than 60 days after
        // payments resumed. Before, both were history and the default
        // output said nothing; nothing made them up, so they stay as info.
        for (txns, resumed) in [(&loan, "2026-09-01"), (&lease, "2026-10-01")] {
            let list = run(txns, as_of);
            assert_eq!(
                visible(&list),
                [(FindingKind::MissingPayment, Severity::Info)]
            );
            assert_eq!(list[0].initiator, Some(Initiator::Creditor));
            assert!(
                list[0].message.contains(&format!(
                    "payments resumed on {resumed}. No catch-up collection followed: it may still be collected, or it was settled another way."
                )),
                "{}",
                list[0].message
            );
        }
        // A rent or a salary skipped as long ago is money still owed: a
        // current warning, with its own note.
        let old_rent = skipped_month(
            (2025, 12),
            13,
            "2026-08",
            TxKind::Transfer,
            -95_000,
            "Vermietung Beispielhof",
        );
        let list = run(&old_rent, as_of);
        assert_eq!(
            visible(&list),
            [(FindingKind::MissingPayment, Severity::Warning)]
        );
        assert!(list[0].message.contains("check whether it is still owed."));
        let salary = skipped_month(
            (2025, 12),
            13,
            "2026-08",
            TxKind::Transfer,
            310_000,
            "Musterwerk Technik GmbH",
        );
        let list = run(&salary, as_of);
        assert_eq!(
            visible(&list),
            [(FindingKind::MissingPayment, Severity::Warning)]
        );
        assert_eq!(list[0].initiator, Some(Initiator::Incoming));
        assert!(
            list[0]
                .message
                .contains("check whether it is still owed to you.")
        );
        // The loan's gap keeps the id it had while the payment was missing.
        let missing = run(
            &loan
                .iter()
                .filter(|t| t.booking_date < date("2026-08-20"))
                .cloned()
                .collect::<Vec<_>>(),
            "2026-08-20",
        );
        assert_eq!(
            visible(&missing),
            [(FindingKind::MissingPayment, Severity::Warning)]
        );
        let gap = run(&loan, as_of).remove(0);
        assert_eq!(missing[0].id, gap.id);
        assert_eq!(
            gap.id,
            finding_id(&gap.series_id, FindingKind::MissingPayment, "2026-08-01")
        );
        // Collected twice in September: made up, history after 60 days.
        let mut caught_up = loan.clone();
        caught_up.extend(with_kind(
            series(&["2026-09-08"], -38_500, "Beispiel Kreditbank", IBAN),
            TxKind::DirectDebit,
        ));
        let list = run(&caught_up, as_of);
        assert_eq!(gaps_in(&list), [(Severity::Info, true)]);
        assert!(visible(&list).is_empty(), "{list:?}");
        // A gap expected before the history window is not returned at all.
        let long_ago = skipped_month(
            (2025, 6),
            19,
            "2025-11",
            TxKind::DirectDebit,
            -38_500,
            "Beispiel Kreditbank",
        );
        assert!(gaps_in(&run(&long_ago, as_of)).is_empty());
        assert_eq!(
            gaps_in(&run(&long_ago, "2026-10-15")),
            [(Severity::Info, false)]
        );
    }

    #[test]
    fn a_gap_paid_in_advance_and_a_payment_skipped_often() {
        let as_of = "2026-12-18";
        // Rent paid twice in July before a holiday, nothing in August.
        let mut ahead = skipped_month(
            (2025, 12),
            13,
            "2026-08",
            TxKind::Transfer,
            -95_000,
            "Vermietung Beispielhof",
        );
        ahead.extend(transfers(
            &["2026-07-10"],
            -95_000,
            "Vermietung Beispielhof",
        ));
        let list = run(&ahead, as_of);
        assert_eq!(gaps_in(&list), [(Severity::Info, true)]);
        let gap = list
            .iter()
            .find(|f| f.kind == FindingKind::MissingPayment)
            .unwrap();
        assert!(
            gap.message.ends_with(
                "the extra booking of 2026-07-10 is counted for it (paid in advance): if that was a double charge, 2026-08-01 is still open."
            ),
            "{}",
            gap.message
        );
        // Past its window the evidence settles it.
        assert_eq!(gap.state, FindingState::ResolvedByEvidence);
        // Once September is booked, the July double is the payment in
        // advance, not a duplicate.
        let early = run(&ahead, "2026-09-05");
        assert!(
            !early
                .iter()
                .any(|f| f.kind == FindingKind::DuplicatePayment)
        );
        // A transfer skipped four times in a year: only the newest gap stays
        // current and counts the others; the older ones keep their ids in
        // the history.
        let dates: Vec<String> = monthly(2025, 9, 1, 16)
            .into_iter()
            .filter(|d| {
                !["2026-02", "2026-04", "2026-06", "2026-09"]
                    .iter()
                    .any(|m| d.starts_with(m))
            })
            .collect();
        let often = transfers(&refs(&dates), -95_000, "Vermietung Beispielhof");
        let list = run(&often, as_of);
        assert_eq!(
            gaps_in(&list),
            [
                (Severity::Warning, false),
                (Severity::Warning, true),
                (Severity::Warning, true),
                (Severity::Warning, true)
            ]
        );
        let current = &list[0];
        assert_eq!(current.expected_date, Some(date("2026-09-01")));
        assert!(
            current
                .message
                .contains("3 earlier gaps of this series had no catch-up either."),
            "{}",
            current.message
        );
        // Ids are those of the single gaps, unchanged.
        let sid = &current.series_id;
        let mut ids: Vec<&str> = list
            .iter()
            .filter(|f| f.kind == FindingKind::MissingPayment)
            .map(|f| f.id.as_str())
            .collect();
        ids.sort_unstable();
        let mut want: Vec<String> = ["2026-02-01", "2026-04-01", "2026-06-01", "2026-09-01"]
            .iter()
            .map(|a| finding_id(sid, FindingKind::MissingPayment, a))
            .collect();
        want.sort_unstable();
        assert_eq!(ids, want);
    }

    const IBAN_B: &str = "DE00123400000000000002";

    /// Two monthly direct debits on the 5th, January to November 2026.
    fn two_debits_on_the_fifth() -> Vec<Transaction> {
        let dates = monthly(2026, 1, 5, 11);
        let mut txns = series(&refs(&dates), -24_900, "Beispiel Kredit AG", IBAN);
        txns.extend(series(&refs(&dates), -9_990, "Muster Versicherung", IBAN_B));
        txns
    }

    fn on_account(mut txns: Vec<Transaction>, account: &str) -> Vec<Transaction> {
        for t in &mut txns {
            t.account = account.into();
        }
        txns
    }

    #[test]
    fn nothing_is_missing_after_the_data_ends() {
        // The store's newest booking is on 2026-12-02; the debits are due
        // around 2026-12-07 (the 5th is a Saturday), after the data ends.
        let cfg = FindingsConfig::default();
        let txns = data_until(&two_debits_on_the_fifth(), "2026-12-02");
        for as_of in ["2026-12-18", "2027-06-30"] {
            let list = findings(&txns, date(as_of), &cfg);
            assert!(
                !list.iter().any(|f| matches!(
                    f.kind,
                    FindingKind::MissingPayment | FindingKind::StoppedSeries
                )),
                "{as_of}: {list:?}"
            );
        }
        let h = data_horizon(&txns, date("2026-12-18"), &cfg);
        assert_eq!(h.data_ends, Some(date("2026-12-02")));
        assert_eq!(h.unchecked_count, 2);
        assert_eq!(h.unchecked.len(), 2);
        assert!(h.unchecked.iter().all(|u| u.data_ends == date("2026-12-02")
            && u.expected_date == date("2026-12-05")));
        assert_eq!(
            h.line().as_deref(),
            Some("bank data ends 2026-12-02; 2 payments expected since then cannot be checked.")
        );
        // Half a year later by the clock: still nothing missing, and every
        // payment since (December to June, 7 per series) cannot be checked;
        // the first few are listed.
        let late = data_horizon(&txns, date("2027-06-30"), &cfg);
        assert_eq!(late.unchecked_count, 14);
        assert_eq!(late.unchecked.len(), UNCHECKED_LISTED);
        assert_eq!(
            late.line().as_deref(),
            Some("bank data ends 2026-12-02; 14 payments expected since then cannot be checked.")
        );
        assert!(
            late.unchecked
                .windows(2)
                .all(|w| w[0].expected_date <= w[1].expected_date)
        );
        // With data up to the 18th the same two payments are missing.
        let known = findings(&data_until(&txns, "2026-12-18"), date("2026-12-18"), &cfg);
        assert_eq!(
            visible(&known),
            [
                (FindingKind::MissingPayment, Severity::Warning),
                (FindingKind::MissingPayment, Severity::Warning)
            ]
        );
        assert!(
            data_horizon(&data_until(&txns, "2026-12-18"), date("2026-12-18"), &cfg)
                .line()
                .is_none()
        );
    }

    /// Payments on an account with several currencies are counted, but not
    /// as expected since a day its data ends: there is none.
    #[test]
    fn the_horizon_line_of_an_account_with_several_currencies() {
        let mut h = DataHorizon {
            as_of: date("2026-12-18"),
            data_ends: Some(date("2026-12-17")),
            unchecked_since: Some(date("2026-12-02")),
            unchecked_count: 3,
            unchecked: Vec::new(),
            not_supported: Vec::new(),
            several_currencies: vec!["account C holds EUR and USD".into()],
        };
        let c = "account C holds EUR and USD: no payment on it is reported missing.";
        assert_eq!(
            h.line().unwrap(),
            format!(
                "bank data ends 2026-12-17 (on some accounts 2026-12-02); 3 expected payments cannot be checked. {c}"
            )
        );
        // No other account has a payment that cannot be checked.
        (h.unchecked_since, h.unchecked_count) = (None, 1);
        assert_eq!(
            h.line().unwrap(),
            format!("bank data ends 2026-12-17; 1 expected payment cannot be checked. {c}")
        );
        h.unchecked_count = 0;
        assert_eq!(h.line().unwrap(), c);
    }

    #[test]
    fn the_horizon_is_every_account_the_series_was_paid_from() {
        let cfg = FindingsConfig::default();
        let as_of = date("2026-12-18");
        let missing = |txns: &[Transaction]| {
            findings(txns, as_of, &cfg)
                .iter()
                .filter(|f| f.kind == FindingKind::MissingPayment)
                .count()
        };
        // The debits run on account A, whose data ends on 2026-12-02; the
        // newer bookings of account B say nothing about them.
        let debits = on_account(two_debits_on_the_fifth(), "A");
        let mut txns = data_until(
            &on_account(data_until(&debits, "2026-12-02"), "A"),
            "2026-12-17",
        );
        if let Some(fee) = txns.last_mut() {
            fee.account = "B".into();
        }
        assert_eq!(missing(&txns), 0);
        let a = assess(&txns, &crate::detect_series(&txns), as_of, &cfg, None, &[]);
        let h = &a.horizon;
        assert_eq!(h.data_ends, Some(date("2026-12-17")));
        // Each series' next payment cannot be checked: account A ends.
        assert_eq!(a.series.len(), 2);
        for j in &a.series {
            let next = j.next().unwrap();
            assert_eq!(next.state, PaymentState::CannotBeChecked);
            assert_eq!(
                next.reads(),
                "cannot be checked: account ending A has data only up to 2026-12-02"
            );
        }
        assert_eq!(
            h.line().as_deref(),
            Some(
                "bank data ends 2026-12-17 (on some accounts 2026-12-02); 2 payments expected since then cannot be checked."
            )
        );
        // A lag shorter than a month plus grace is no stale account.
        assert!(
            !a.findings
                .iter()
                .any(|f| f.kind == FindingKind::StaleAccount)
        );
        // Account A's own data reaching the 17th makes them missing.
        let a_known = on_account(data_until(&debits, "2026-12-17"), "A");
        assert_eq!(missing(&a_known), 2);
        // Bookings that name no account: that (empty) account's data counts.
        let unnamed = on_account(data_until(&two_debits_on_the_fifth(), "2026-12-17"), "");
        assert_eq!(missing(&unnamed), 2);
        // Transfers the person makes on account A are bound to A as well:
        // B's newer data does not show that they were not paid from A.
        let mut sent = txns.clone();
        for t in sent.iter_mut().filter(|t| t.account == "A") {
            t.kind = TxKind::StandingOrder;
        }
        assert_eq!(missing(&sent), 0);
        let mut one = a.horizon.clone();
        one.unchecked_count = 1;
        assert_eq!(
            one.line().as_deref(),
            Some(
                "bank data ends 2026-12-17 (on some accounts 2026-12-02); 1 payment expected since then cannot be checked."
            )
        );
        // An empty store: no horizon, nothing to say.
        let empty = data_horizon(&[], as_of, &cfg);
        assert_eq!(empty.data_ends, None);
        assert!(empty.unchecked.is_empty() && empty.line().is_none());
    }

    /// Four accounts as of late 2026:
    /// - "G" (Girokonto): a salary to 2026-11 and an account fee on
    ///   2026-12-17, the store's newest booking;
    /// - "A" (Altes Konto, newest booking 2026-10-02): a rent by standing
    ///   order and a gym debit to 2026-10, never set up on G (a bank
    ///   switch), and a quarterly insurance debit to 2026-07;
    /// - "K" (Kreditkarte): a card subscription, the account's only series,
    ///   to 2026-09;
    /// - an account without a name: twelve monthly direct debits, all of
    ///   2025, then nothing.
    fn four_accounts() -> Vec<Transaction> {
        let mut all = Vec::new();
        let salary = with_kind(
            series(
                &refs(&monthly(2026, 1, 28, 11)),
                310_000,
                "Musterwerk Technik GmbH",
                "DE00123400000000000010",
            ),
            TxKind::Transfer,
        );
        all.extend(named(data_until(&salary, "2026-12-17"), "G", "Girokonto"));
        let mut old = with_kind(
            series(
                &refs(&monthly(2026, 1, 1, 10)),
                -95_000,
                "Vermietung Beispielhof",
                "DE00123400000000000011",
            ),
            TxKind::StandingOrder,
        );
        old.extend(series(
            &refs(&monthly(2026, 1, 2, 10)),
            -4_990,
            "Beispiel Fitness GmbH",
            "DE00123400000000000012",
        ));
        old.extend(series(
            &["2025-10-15", "2026-01-15", "2026-04-15", "2026-07-15"],
            -18_000,
            "Muster Versicherung AG",
            "DE00123400000000000013",
        ));
        all.extend(named(old, "A", "Altes Konto"));
        let card: Vec<Transaction> = monthly(2026, 1, 14, 9)
            .iter()
            .map(|d| tx(d, -1_299, "Streamwelt", None, ""))
            .collect();
        all.extend(named(card, "K", "Kreditkarte"));
        for (i, name) in [
            "Versorger Alpha",
            "Versorger Beta",
            "Versorger Gamma",
            "Versorger Delta",
            "Versorger Epsilon",
            "Versorger Zeta",
            "Versorger Eta",
            "Versorger Theta",
            "Versorger Iota",
            "Versorger Kappa",
            "Versorger Lambda",
            "Versorger My",
        ]
        .iter()
        .enumerate()
        {
            let iban = format!("DE001234000000000001{i:02}");
            let dates = monthly(2025, 1, 3, 12);
            all.extend(on_account(
                series(&refs(&dates), -2_000 - 100 * i as i64, name, &iban),
                DEAD_ACCOUNT,
            ));
        }
        all
    }

    /// The identifier of the account without a name in [`four_accounts`].
    const DEAD_ACCOUNT: &str = "DE00999900001234567890";

    /// `txns` on `account`, named `name` in the export.
    fn named(txns: Vec<Transaction>, account: &str, name: &str) -> Vec<Transaction> {
        let mut txns = on_account(txns, account);
        for t in &mut txns {
            t.account_name = Some(name.into());
        }
        txns
    }

    #[test]
    fn accounts_that_lag_the_store() {
        let cfg = FindingsConfig::default();
        let txns = four_accounts();
        let list = findings(&txns, date("2026-12-18"), &cfg);
        let of = |list: &[Finding], kind: FindingKind| -> Vec<Finding> {
            list.iter().filter(|f| f.kind == kind).cloned().collect()
        };
        // The bank switch: the rent and the gym ran on the old account,
        // whose data ends; their payments cannot be checked, so nothing has
        // stopped and nothing is outstanding.
        assert!(
            of(&list, FindingKind::StoppedSeries).is_empty(),
            "{list:#?}"
        );
        // One finding per lagging account, naming every series on it and
        // never the account number.
        let stale = of(&list, FindingKind::StaleAccount);
        let messages: Vec<&str> = stale.iter().map(|f| f.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "account Altes Konto: no bookings since 2026-10-02; 5 expected payments cannot be checked: Muster Versicherung AG, Vermietung Beispielhof, Beispiel Fitness GmbH. None of them was booked on any other account since. Import a newer export, or record that the account is closed: payments expected after the closing date are then not expected.",
                "account Kreditkarte: no bookings since 2026-09-14; 2 expected payments cannot be checked: Streamwelt. It was not booked on any other account since. Import a newer export, or record that the account is closed: payments expected after the closing date are then not expected.",
                "account ending 7890: no bookings since 2025-12-03; 144 expected payments cannot be checked: Versorger Alpha, Versorger Beta, Versorger Delta, Versorger Epsilon, Versorger Eta, Versorger Gamma, Versorger Iota, Versorger Kappa, Versorger Lambda, Versorger My and 2 more. None of them was booked on any other account since. Import a newer export, or record that the account is closed: payments expected after the closing date are then not expected.",
            ]
        );
        assert!(
            stale
                .iter()
                .all(|f| f.severity == Severity::Warning && !f.historic)
        );
        assert!(stale.iter().all(|f| f.outstanding_total_minor.is_none()));
        // The id hashes the account identifier: the number is in no field.
        assert_eq!(stale[1].series_id, account_series_id("K"));
        assert_eq!(
            stale[1].id,
            finding_id(
                &account_series_id("K"),
                FindingKind::StaleAccount,
                "2026-09-14"
            )
        );
        let dead = format!("{:?}", stale[2]);
        assert!(!dead.contains("1234567890"), "{dead}");
        assert_eq!(stale[2].counterparty, "account ending 7890");
        // Nothing else. The horizon counts them too: no answer to these
        // findings makes a payment checked, so its line stays.
        assert_eq!(list.len(), 3, "{list:#?}");
        let h = data_horizon(&txns, date("2026-12-18"), &cfg);
        assert_eq!(h.unchecked_count, 5 + 2 + 144, "{h:#?}");
        assert!(
            h.line()
                .unwrap()
                .contains("151 payments expected since then cannot be checked."),
            "{h:#?}"
        );
        // A month later the ids stay, the counts grow.
        let later = findings(&txns, date("2027-01-20"), &cfg);
        let again = of(&later, FindingKind::StaleAccount);
        assert_eq!(again.len(), 3);
        assert_eq!(again[1].id, stale[1].id);
        assert_eq!(again[1].outstanding_count, Some(3));
    }

    /// `txns` assumed complete, with `account` closed from `from`.
    fn closed(txns: &[Transaction], account: &str, from: &str) -> Coverage {
        let mut cov = Coverage::assumed(txns);
        for a in cov.accounts.iter_mut().filter(|a| a.account == account) {
            a.closed_from = Some(date(from));
            a.closed_words = Some("moved to the Girokonto".into());
        }
        cov
    }

    /// Acceptance: an account closed in October with series on it. Nothing
    /// expected after the closing date is missing or unchecked.
    #[test]
    fn an_account_closed_in_october_expects_nothing_after_it() {
        let cfg = FindingsConfig::default();
        let as_of = date("2026-12-18");
        let txns = four_accounts();
        let detection = crate::detect_series(&txns);
        let cov = closed(&txns, "A", "2026-10-03");
        let a = assess(&txns, &detection, as_of, &cfg, Some(&cov), &[]);
        assert!(
            !a.findings
                .iter()
                .any(|f| f.counterparty == "account Altes Konto"),
            "{:#?}",
            a.findings
        );
        for name in ["Vermietung Beispielhof", "Beispiel Fitness GmbH"] {
            assert!(
                !a.findings
                    .iter()
                    .any(|f| f.counterparty == name && f.is_default_visible()),
                "{name}"
            );
            let j = a.series.iter().find(|j| j.counterparty == name).unwrap();
            let next = j.next().unwrap();
            assert_eq!(next.state, PaymentState::NotExpected);
            assert_eq!(
                next.reads(),
                "not expected: account Altes Konto closed from 2026-10-03 (moved to the Girokonto)"
            );
            let json = serde_json::to_value(j).unwrap();
            let last = json["expected"]
                .as_array()
                .unwrap()
                .last()
                .cloned()
                .unwrap();
            assert_eq!(last["state"], "not_expected");
        }
        // Only the other lagging accounts' payments stay unchecked.
        assert_eq!(a.horizon.unchecked_count, 2 + 144, "{:#?}", a.horizon);
        assert!(
            a.horizon
                .unchecked
                .iter()
                .all(|u| u.counterparty != "Vermietung Beispielhof"
                    && u.counterparty != "Beispiel Fitness GmbH")
        );
        let altes = a
            .accounts
            .iter()
            .find(|h| h.account_shown == "Altes Konto")
            .unwrap();
        assert_eq!(altes.closed_from, Some(date("2026-10-03")));
        // Closed later than the payments: those before the date are still
        // judged (here: they cannot be checked).
        let late = closed(&txns, "A", "2026-12-15");
        let b = assess(&txns, &detection, as_of, &cfg, Some(&late), &[]);
        let rent = b
            .series
            .iter()
            .find(|j| j.counterparty == "Vermietung Beispielhof")
            .unwrap();
        assert_eq!(rent.next().unwrap().state, PaymentState::CannotBeChecked);
        // Bookings after `as_of`: detected again, same result.
        let mut future = txns.clone();
        future.extend(data_until(&[], "2027-02-01"));
        assert_eq!(
            assess(
                &future,
                &crate::detect_series(&future),
                as_of,
                &cfg,
                Some(&closed(&future, "A", "2026-10-03")),
                &[]
            )
            .findings,
            a.findings
        );
    }

    /// Acceptance: rent on an account whose export ended early cannot be
    /// checked: not missing, nothing outstanding.
    #[test]
    fn rent_on_an_account_whose_export_ended_early_cannot_be_checked() {
        let cfg = FindingsConfig::default();
        let as_of = date("2026-11-15");
        // Rent by standing order from a joint account last imported on
        // 2026-09-30; the main account reaches 2026-11-14.
        let rent = with_kind(
            series(
                &refs(&monthly(2026, 1, 1, 9)),
                -120_000,
                "Vermietung Beispielhof",
                "DE00123400000000000011",
            ),
            TxKind::StandingOrder,
        );
        let mut txns = named(data_until(&rent, "2026-09-30"), "J", "Gemeinschaftskonto");
        txns.extend(on_account(data_until(&[], "2026-11-14"), "G"));
        let a = assess(&txns, &crate::detect_series(&txns), as_of, &cfg, None, &[]);
        assert!(
            !a.findings.iter().any(|f| matches!(
                f.kind,
                FindingKind::MissingPayment | FindingKind::StoppedSeries
            )),
            "{:#?}",
            a.findings
        );
        assert!(
            a.findings
                .iter()
                .all(|f| f.outstanding_total_minor.is_none())
        );
        let stale: Vec<&Finding> = a
            .findings
            .iter()
            .filter(|f| f.kind == FindingKind::StaleAccount)
            .collect();
        assert_eq!(stale.len(), 1);
        assert_eq!(
            stale[0].message,
            "account Gemeinschaftskonto: no bookings since 2026-09-30; 2 expected payments cannot be checked: Vermietung Beispielhof. It was not booked on any other account since. Import a newer export, or record that the account is closed: payments expected after the closing date are then not expected."
        );
        let j = &a.series[0];
        assert!(!j.stopped);
        let next = j.next().unwrap();
        assert_eq!(next.state, PaymentState::CannotBeChecked);
        assert_eq!(
            next.reads(),
            "cannot be checked: account Gemeinschaftskonto has data only up to 2026-09-30"
        );
        let json = serde_json::to_value(&a).unwrap();
        let f = &json["findings"][0];
        assert_eq!(f["kind"], "stale_account");
        assert!(f["outstanding_total_minor"].is_null());
        let p = &json["series"][0]["expected"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["state"] == "cannot_be_checked")
            .cloned()
            .unwrap();
        assert_eq!(p["shortfall"]["reason"], "data_ends");
        assert_eq!(p["shortfall"]["account"], "Gemeinschaftskonto");
        assert_eq!(p["shortfall"]["data_ends"], "2026-09-30");
        // With the joint account's data reaching mid-November the rent really
        // stopped: an alert, saying what it rests on.
        let fresh = named(data_until(&rent, "2026-11-14"), "J", "Gemeinschaftskonto");
        let list = findings(&fresh, as_of, &cfg);
        let f = list
            .iter()
            .find(|f| f.counterparty == "Vermietung Beispielhof")
            .unwrap();
        assert_eq!(f.kind, FindingKind::StoppedSeries);
        assert_eq!(f.severity, Severity::Alert);
        assert_eq!(f.coverage.as_deref(), Some("exported, not balance-proven"));
        assert!(
            f.message
                .ends_with(" Checked on account Gemeinschaftskonto: exported, not balance-proven."),
            "{}",
            f.message
        );
    }

    /// Acceptance: one extra booking and two gaps. The extra is allocated
    /// once, to the older gap; the newer gap stays open; no duplicate.
    #[test]
    fn one_extra_and_two_gaps_close_one_gap_and_report_no_duplicate() {
        let cfg = FindingsConfig::default();
        let as_of = date("2026-09-20");
        let dates: Vec<String> = monthly(2025, 10, 1, 12)
            .into_iter()
            .filter(|d| !d.starts_with("2026-06") && !d.starts_with("2026-07"))
            .collect();
        let mut txns = transfers(&refs(&dates), -95_000, "Vermietung Beispielhof");
        txns.extend(transfers(
            &["2026-08-05"],
            -95_000,
            "Vermietung Beispielhof",
        ));
        let extra = txns.last().unwrap().id.clone();
        let txns = data_until(&txns, "2026-09-19");
        let a = assess(&txns, &crate::detect_series(&txns), as_of, &cfg, None, &[]);
        let j = &a.series[0];
        assert_eq!(j.allocation.len(), 1, "{:#?}", a.series);
        assert_eq!(j.allocation[0].booking, extra);
        let june = j.payment(date("2026-06-01")).unwrap();
        assert_eq!(june.state, PaymentState::Paid);
        assert_eq!(june.booking.as_deref(), Some(extra.as_str()));
        assert_eq!(
            june.reads(),
            "paid: by the extra booking on 2026-08-05 (a catch-up)"
        );
        let july = j.payment(date("2026-07-01")).unwrap();
        assert_eq!(july.state, PaymentState::Missing);
        let gaps: Vec<&Finding> = a
            .findings
            .iter()
            .filter(|f| f.kind == FindingKind::MissingPayment)
            .collect();
        assert_eq!(gaps.len(), 2, "{gaps:#?}");
        let closed = gaps
            .iter()
            .find(|f| f.expected_date == Some(date("2026-06-01")))
            .unwrap();
        // Paid by the extra booking, but visible while current: if the
        // extra was a double charge, June is still open.
        assert_eq!(closed.state, FindingState::Open);
        assert_eq!(closed.severity, Severity::Info);
        assert_eq!(closed.evidence.as_deref(), Some(extra.as_str()));
        assert!(closed.is_default_visible());
        assert!(
            closed.message.ends_with(
                "the monthly payment of 2026-06-01 was not paid on time; the extra booking of 2026-08-05 is counted for it (a catch-up): if that was a double charge, 2026-06-01 is still open."
            ),
            "{}",
            closed.message
        );
        let open = gaps
            .iter()
            .find(|f| f.expected_date == Some(date("2026-07-01")))
            .unwrap();
        assert_eq!(open.state, FindingState::Open);
        assert!(open.is_default_visible());
        assert!(
            !a.findings
                .iter()
                .any(|f| f.kind == FindingKind::DuplicatePayment),
            "{:#?}",
            a.findings
        );
        let json = serde_json::to_value(&a).unwrap();
        assert_eq!(json["series"][0]["allocation"][0]["booking"], extra);
        let states: Vec<&str> = json["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["kind"] == "missing_payment")
            .map(|f| f["state"].as_str().unwrap())
            .collect();
        // The paid gap is a visible info line while current, not resolved.
        assert_eq!(states, ["open", "open"]);
    }

    /// A monthly rent of 900.00 due on `day` from June 2025 on without the
    /// months `gaps`, plus extra transfers (date, purpose); data to the day
    /// before `as_of`. The purpose of an ordinary booking is `own` of its
    /// date.
    fn rent_txns(
        day: u8,
        gaps: &[&str],
        extras: &[(&str, &str)],
        own: &dyn Fn(Date) -> String,
        as_of: &str,
    ) -> Vec<Transaction> {
        let dates: Vec<String> = monthly(2025, 6, day, 24)
            .into_iter()
            .filter(|d| d.as_str() < as_of && !gaps.iter().any(|g| d.starts_with(g)))
            .collect();
        let mut txns = transfers(&refs(&dates), -90_000, "Vermietung Beispielhof");
        for t in &mut txns {
            t.purpose = Some(own(t.booking_date));
        }
        for (d, purpose) in extras {
            let mut t = transfers(&[d], -90_000, "Vermietung Beispielhof");
            t[0].purpose = Some((*purpose).into());
            txns.extend(t);
        }
        txns.sort_by_key(|t| t.booking_date);
        let end = date(as_of).add_days(-1).to_string();
        data_until(&txns, &end)
    }

    /// "Miete" for every booking.
    fn plain(_: Date) -> String {
        "Miete".into()
    }

    /// "Miete", with the purposes of `named` for their dates.
    fn but(named: &'static [(&'static str, &'static str)]) -> impl Fn(Date) -> String {
        move |d| {
            named
                .iter()
                .find(|(on, _)| date(on) == d)
                .map_or_else(|| plain(d), |(_, p)| (*p).to_string())
        }
    }

    /// "Miete MM/YYYY" of the month `offset` months after the booking's.
    fn naming(offset: i64) -> impl Fn(Date) -> String {
        move |d| {
            let m = Date::from_month_index(d.month_index() + offset, 1);
            format!("Miete {:02}/{}", m.month(), m.year())
        }
    }

    fn rent_with(
        gaps: &[&str],
        extras: &[(&str, &str)],
        own: &dyn Fn(Date) -> String,
        as_of: &str,
    ) -> Assessment {
        rent_answered(&rent_txns(1, gaps, extras, own, as_of), as_of, &[])
    }

    fn rent_answered(txns: &[Transaction], as_of: &str, answers: &[Answer]) -> Assessment {
        assess(
            txns,
            &crate::detect_series(txns),
            date(as_of),
            &FindingsConfig::default(),
            None,
            answers,
        )
    }

    fn open_payments(a: &Assessment) -> Vec<&Finding> {
        a.findings
            .iter()
            .filter(|f| {
                matches!(
                    f.kind,
                    FindingKind::MissingPayment | FindingKind::DuplicatePayment
                )
            })
            .collect()
    }

    /// Gaps in June and August, extras in May and July: both gaps are paid
    /// in advance; nothing is missing and nothing is a duplicate.
    #[test]
    fn two_gaps_and_two_extras_are_matched_together() {
        let a = rent_with(
            &["2026-06", "2026-08"],
            &[("2026-05-12", "Miete"), ("2026-07-10", "Miete")],
            &plain,
            "2026-09-20",
        );
        let pairs: Vec<(Date, Date)> = a.series[0]
            .allocation
            .iter()
            .map(|x| (x.booked_on, x.pays))
            .collect();
        assert_eq!(
            pairs,
            [
                (date("2026-05-12"), date("2026-06-01")),
                (date("2026-07-10"), date("2026-08-01")),
            ]
        );
        let list = open_payments(&a);
        assert_eq!(list.len(), 2, "{list:#?}");
        assert!(
            list.iter()
                .all(|f| f.kind == FindingKind::MissingPayment && f.severity == Severity::Info),
            "{list:#?}"
        );
    }

    const ON: &str = "2026-12-20";

    /// Two October transfers, none in November, December normal; the first
    /// names October, the purpose of the extra one is `purpose`.
    fn two_octobers(purpose: &str, as_of: &str) -> Vec<Transaction> {
        rent_txns(
            1,
            &["2026-11"],
            &[("2026-10-06", purpose)],
            &but(&[("2026-10-01", "Miete Oktober")]),
            as_of,
        )
    }

    /// The one finding about a gap or a duplicate.
    fn only_one(a: &Assessment) -> Finding {
        let list = open_payments(a);
        assert_eq!(list.len(), 1, "{list:#?}");
        list[0].clone()
    }

    /// The allocation is counted without a doubt: today's info line.
    fn assert_info(a: &Assessment, ends: &str) {
        let f = only_one(a);
        assert_eq!(f.kind, FindingKind::MissingPayment);
        assert_eq!(f.severity, Severity::Info, "{f:#?}");
        assert!(f.message.ends_with(ends), "{}", f.message);
    }

    const COUNTED: &str = "the extra booking of 2026-10-06 is counted for it (paid in advance): if that was a double charge, 2026-11-01 is still open.";

    /// Two bookings of October name October: whether one pays November is
    /// open. One warning asks, and nothing else is said.
    #[test]
    fn two_bookings_that_name_one_month_need_the_person() {
        for purpose in ["Miete Oktober", "Miete 10/2026"] {
            let a = rent_answered(&two_octobers(purpose, ON), ON, &[]);
            let f = only_one(&a);
            assert_eq!(f.kind, FindingKind::MissingPayment);
            assert_eq!(f.severity, Severity::Warning);
            assert!(f.is_new() && f.is_default_visible());
            assert_eq!(f.expected_date, Some(date("2026-11-01")));
            assert_eq!(
                f.message,
                "Vermietung Beispielhof: two bookings (2026-10-01, 2026-10-06) both name 2026-10, and the monthly payment of 2026-11-01 was never booked: either one of the two is a double payment and 2026-11-01 is still open, or the extra booking of 2026-10-06 pays it. Answer explained when it pays 2026-11-01, skip_once when 2026-11-01 is not owed; not_applicable is for the whole series: no payment is expected from 2026-11-01 on."
            );
            // The id and evidence are those of the info line.
            let info = only_one(&rent_answered(&two_octobers("Miete", ON), ON, &[]));
            assert_eq!(f.id, info.id);
            assert!(f.evidence.is_some());
            // The payment carries the doubt itself; the purpose is nowhere.
            let v = serde_json::to_value(&a).unwrap();
            let p = v["series"][0]["expected"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["expected_date"] == "2026-11-01")
                .unwrap();
            assert_eq!(p["state"], "paid");
            assert_eq!(
                p["note"],
                "by the extra booking on 2026-10-06 (in advance), which is not certain: two bookings name 2026-10"
            );
            let x = v["series"][0]["allocation"][0].as_object().unwrap();
            assert_eq!(x.len(), 4, "{x:?}");
            assert!(!v.to_string().contains("Miete"));
        }
    }

    /// Someone paying ahead names November on 28 and again on 31 October.
    #[test]
    fn a_double_payment_of_someone_paying_ahead_needs_the_person() {
        let on = "2027-01-15";
        let extra = [("2026-10-31", "Miete November")];
        let txns = rent_txns(28, &["2026-11"], &extra, &naming(1), on);
        let f = only_one(&rent_answered(&txns, on, &[]));
        assert_eq!(f.severity, Severity::Warning, "{f:#?}");
        assert!(
            f.message
                .contains("two bookings (2026-10-28, 2026-10-31) both name 2026-11"),
            "{}",
            f.message
        );
        // Nobody else's purpose names a month: nothing speaks against it.
        let extra = [("2026-10-31", "Miete Oktober")];
        let txns = rent_txns(28, &["2026-11"], &extra, &plain, on);
        let f = only_one(&rent_answered(&txns, on, &[]));
        assert_eq!(f.severity, Severity::Info, "{f:#?}");
    }

    /// September is paid on 5 October, October on 5 November and November
    /// on 10 November: every reference names a month of its own.
    #[test]
    fn a_late_payer_gets_no_warning() {
        // Every other booking names its own month.
        let own = |d: Date| match d.to_string().as_str() {
            "2026-10-05" => "Miete September".to_string(),
            "2026-11-05" => "Miete Oktober".to_string(),
            _ => naming(0)(d),
        };
        let extra = [("2026-11-10", "Miete November")];
        let txns = rent_txns(5, &["2026-09"], &extra, &own, ON);
        let a = rent_answered(&txns, ON, &[]);
        assert_info(
            &a,
            "the extra booking of 2026-11-10 is counted for it (a catch-up): if that was a double charge, 2026-09-05 is still open.",
        );
    }

    /// A salary names the month before; the extra one names October.
    #[test]
    fn a_salary_in_arrears_gets_no_warning() {
        for own in [&naming(-1) as &dyn Fn(Date) -> String, &plain] {
            let extra = [("2026-10-06", "Miete Oktober")];
            let mut txns = rent_txns(1, &["2026-11"], &extra, own, ON);
            for t in &mut txns {
                t.amount_minor = -t.amount_minor;
            }
            let a = rent_answered(&txns, ON, &[]);
            assert_eq!(a.series[0].direction, Direction::Credit);
            assert_info(&a, COUNTED);
        }
    }

    #[test]
    fn without_two_equal_names_the_allocation_reads_as_before() {
        // The gap's month, no month at all, nothing recognisable.
        for purpose in [
            "Miete November",
            "Miete",
            "Miete 06.10.2026",
            "Miete Okt",
            "Rechnung 10/2026",
        ] {
            let a = rent_answered(&two_octobers(purpose, ON), ON, &[]);
            assert_info(&a, COUNTED);
        }
        // A month that stands in every purpose is part of the contract.
        for purpose in ["Mietvertrag 05/2026", "Miete Objekt 05/2026"] {
            let own = move |_: Date| purpose.to_string();
            let a = rent_with(&["2026-11"], &[("2026-10-06", purpose)], &own, ON);
            assert_info(&a, COUNTED);
        }
        // Another amount beside it is not the same payment twice.
        let mut txns = two_octobers("Miete Oktober", ON);
        let mut costs = txns[0].clone();
        costs.id = "nebenkosten".into();
        costs.booking_date = date("2026-10-02");
        costs.amount_minor = -4_500;
        costs.purpose = Some("Miete Oktober".into());
        for t in &mut txns {
            if t.booking_date == date("2026-10-01") {
                t.purpose = Some("Miete".into());
            }
        }
        txns.push(costs);
        txns.sort_by_key(|t| t.booking_date);
        assert_info(&rent_answered(&txns, ON, &[]), COUNTED);
    }

    /// September is empty; two bookings name October, two of November name
    /// nothing. The extra nothing speaks against pays September, and
    /// October is the duplicate.
    #[test]
    fn an_extra_without_a_doubt_is_counted_first() {
        let a = rent_with(
            &["2026-09"],
            &[("2026-10-06", "Miete Oktober"), ("2026-11-05", "Miete")],
            &but(&[("2026-10-01", "Miete Oktober")]),
            ON,
        );
        let x = &a.series[0].allocation;
        assert_eq!(x.len(), 1);
        assert_eq!(x[0].booked_on, date("2026-11-05"));
        assert_eq!(x[0].pays, date("2026-09-01"));
        let list = open_payments(&a);
        assert_eq!(list.len(), 2, "{list:#?}");
        let dup = list
            .iter()
            .find(|f| f.kind == FindingKind::DuplicatePayment)
            .unwrap();
        assert_eq!(dup.dates, [date("2026-10-01"), date("2026-10-06")]);
        let gap = list
            .iter()
            .find(|f| f.kind == FindingKind::MissingPayment)
            .unwrap();
        assert_eq!(gap.severity, Severity::Info);
    }

    /// The person's answers apply. Past its window time ends the reminding,
    /// not the doubt: only an allocation without one is settled by it.
    #[test]
    fn a_doubted_allocation_can_be_answered_and_is_not_settled_by_time() {
        let doubt = two_octobers("Miete Oktober", ON);
        let f = only_one(&rent_answered(&doubt, ON, &[]));
        let answer = |f: &Finding, st| {
            [Answer::to(
                f,
                st,
                Some("pays November"),
                "2026-12-20T09:00:00Z",
            )]
        };
        for st in [FindingState::Seen, FindingState::Explained] {
            let g = only_one(&rent_answered(&doubt, ON, &answer(&f, st)));
            assert_eq!(g.state, st);
            assert!(!g.is_new());
        }
        // November is not owed: the extra is a double payment.
        let a = rent_answered(&doubt, ON, &answer(&f, FindingState::SkipOnce));
        assert_eq!(only_one(&a).kind, FindingKind::DuplicatePayment);
        // What the message says about not_applicable.
        let a = rent_answered(&doubt, ON, &answer(&f, FindingState::NotApplicable));
        let next = a.series[0].next().unwrap();
        assert_eq!(next.state, PaymentState::NotExpected);
        // The same id as the info line; the doubt is more severe, so an
        // answer to that opens again.
        let info = only_one(&rent_answered(&two_octobers("Miete", ON), ON, &[]));
        let a = rent_answered(&doubt, ON, &answer(&info, FindingState::Explained));
        assert!(only_one(&a).is_new());
        let late = "2027-04-20";
        // The series goes on, or the export ends in December for good.
        for data in [late, ON] {
            for (purpose, state) in [
                ("Miete Oktober", FindingState::Open),
                ("Miete", FindingState::ResolvedByEvidence),
            ] {
                let txns = two_octobers(purpose, data);
                let gap = |answers: &[Answer]| {
                    let a = rent_answered(&txns, late, answers);
                    a.findings.into_iter().find(|x| x.id == f.id).unwrap()
                };
                let g = gap(&[]);
                assert_eq!(g.state, state, "{purpose}, data to {data}");
                assert!(g.historic && !g.is_new() && !g.is_default_visible());
                assert_eq!(g.severity, Severity::Info);
                assert!(g.evidence.is_some());
                // An answer settles the doubt, whenever it was given.
                if state == FindingState::Open {
                    let g = gap(&answer(&f, FindingState::Explained));
                    assert_eq!(g.state, FindingState::Explained);
                    assert!(g.historic);
                }
            }
        }
    }

    #[test]
    fn only_monthly_series_read_a_month_from_the_purpose() {
        let dates = [
            "2025-10-01",
            "2026-01-01",
            "2026-04-01",
            "2026-07-01",
            "2026-10-01",
        ];
        let mut txns = transfers(&dates, -30_000, "Beispiel Versicherung");
        for t in &mut txns {
            t.purpose = Some("Beitrag Oktober".into());
        }
        let d = crate::detect_series(&txns);
        assert_eq!(d.series[0].cadence, Cadence::Quarterly);
        assert!(d.series[0].occurrences.iter().all(|o| o.names.is_none()));
    }

    /// Acceptance: nine transfers ending in September, asked in December.
    /// With data to December the series stopped, saying what supports it;
    /// with data ending in September it cannot be checked.
    #[test]
    fn nine_transfers_ending_in_september_asked_in_december() {
        let cfg = FindingsConfig::default();
        let as_of = date("2026-12-18");
        let nine = transfers(&refs(&monthly(2026, 1, 15, 9)), -20_000, "Tilda Beispiel");
        // Data to December.
        let txns = data_until(&nine, "2026-12-16");
        let a = assess(&txns, &crate::detect_series(&txns), as_of, &cfg, None, &[]);
        let f = a
            .findings
            .iter()
            .find(|f| f.counterparty == "Tilda Beispiel")
            .unwrap();
        assert_eq!(f.kind, FindingKind::StoppedSeries, "{f:#?}");
        assert_eq!(f.coverage.as_deref(), Some("exported, not balance-proven"));
        assert!(
            f.message
                .ends_with("Checked on account ending 3210: exported, not balance-proven."),
            "{}",
            f.message
        );
        assert!(a.series[0].stopped);
        let json = serde_json::to_value(f).unwrap();
        assert_eq!(json["kind"], "stopped_series");
        assert_eq!(json["coverage"], "exported, not balance-proven");
        // Data ending in September.
        let txns = data_until(&nine, "2026-09-30");
        let a = assess(&txns, &crate::detect_series(&txns), as_of, &cfg, None, &[]);
        assert!(
            !a.findings.iter().any(|f| matches!(
                f.kind,
                FindingKind::StoppedSeries | FindingKind::MissingPayment
            )),
            "{:#?}",
            a.findings
        );
        let j = &a.series[0];
        assert!(!j.stopped);
        let next = j.next().unwrap();
        assert_eq!(next.state, PaymentState::CannotBeChecked);
        assert_eq!(
            next.reads(),
            "cannot be checked: account ending 3210 has data only up to 2026-09-30"
        );
        assert_eq!(a.horizon.data_ends, Some(date("2026-09-30")));
        assert!(a.horizon.unchecked_count >= 2, "{:#?}", a.horizon);
        assert_eq!(
            a.horizon.line().unwrap(),
            "bank data ends 2026-09-30; 2 payments expected since then cannot be checked."
        );
        let json = serde_json::to_value(&a).unwrap();
        assert_eq!(json["series"][0]["stopped"], false);
        assert_eq!(json["horizon"]["data_ends"], "2026-09-30");
    }

    #[test]
    fn unknown_and_mixed_labels_are_bound_to_their_account_too() {
        let cfg = FindingsConfig::default();
        let as_of = date("2026-12-18");
        // Monthly debits on account X, whose data ends on 2026-10-30, under
        // a label the profile does not map, or under mixed labels.
        let dates = monthly(2026, 1, 5, 10);
        let unknown = with_kind(
            series(&refs(&dates), -24_900, "Beispiel Kredit AG", IBAN),
            TxKind::Other,
        );
        let mut mixed = series(&refs(&dates), -24_900, "Beispiel Kredit AG", IBAN);
        for (i, t) in mixed.iter_mut().enumerate() {
            t.kind = if i % 2 == 0 {
                TxKind::StandingOrder
            } else {
                TxKind::DirectDebit
            };
        }
        for txns in [unknown, mixed] {
            let mut all = on_account(data_until(&txns, "2026-10-30"), "X");
            all.extend(on_account(data_until(&[], "2026-12-17"), "G"));
            let list = findings(&all, as_of, &cfg);
            assert!(
                !list.iter().any(|f| f.kind == FindingKind::StoppedSeries),
                "{list:#?}"
            );
            let stale: Vec<&Finding> = list
                .iter()
                .filter(|f| f.kind == FindingKind::StaleAccount)
                .collect();
            assert_eq!(stale.len(), 1, "{list:#?}");
            assert!(
                stale[0].message.contains("Beispiel Kredit AG"),
                "{}",
                stale[0].message
            );
        }
    }

    #[test]
    fn the_newest_gap_counts_older_ones_while_still_recent() {
        // Rent skipped in February and again in October; asked on
        // 2026-11-20, three weeks after payments resumed.
        let dates: Vec<String> = monthly(2025, 12, 1, 12)
            .into_iter()
            .filter(|d| !d.starts_with("2026-02") && !d.starts_with("2026-10"))
            .collect();
        let rent = transfers(&refs(&dates), -95_000, "Vermietung Beispielhof");
        let list = run(&rent, "2026-11-20");
        assert_eq!(
            gaps_in(&list),
            [(Severity::Warning, false), (Severity::Warning, true)]
        );
        let newest = &list[0];
        assert_eq!(newest.expected_date, Some(date("2026-10-01")));
        assert!(
            newest
                .message
                .contains("payments resumed on 2026-11-02. 1 earlier gap of this series had no catch-up either."),
            "{}",
            newest.message
        );
    }

    #[test]
    fn accounts_are_shown_by_name_or_last_four() {
        assert_eq!(account_label("DE00999900001234567890"), "ending 7890");
        assert_eq!(account_label(" 1234 "), "ending 1234");
        assert_eq!(account_label("X"), "ending X");
        let id = account_series_id("DE00999900001234567890");
        assert!(id.starts_with("account:") && id.len() == "account:".len() + 16);
        assert!(!id.contains("7890"));
        assert_ne!(id, account_series_id("DE00999900001234567891"));
    }

    #[test]
    fn a_stopped_series_expects_nothing_further() {
        // Two payments missed before the data ends: a stopped series, and
        // the payments after the data ends are not counted as unchecked.
        let cfg = FindingsConfig::default();
        let dates = monthly(2026, 1, 5, 9);
        let txns = data_until(
            &series(&refs(&dates), -24_900, "Beispiel Kredit AG", IBAN),
            "2026-12-02",
        );
        let list = findings(&txns, date("2027-02-15"), &cfg);
        assert!(list.iter().any(|f| f.kind == FindingKind::StoppedSeries));
        assert!(
            data_horizon(&txns, date("2027-02-15"), &cfg)
                .unchecked
                .is_empty()
        );
    }

    #[test]
    fn weekend_slip_extends_the_due_date() {
        let dates = monthly(2025, 10, 1, 10);
        let txns = series(&refs(&dates), -4_990, "Beispiel Fitness GmbH", IBAN);
        assert!(run(&txns, "2026-08-10").is_empty());
        assert_eq!(
            visible(&run(&txns, "2026-08-11")),
            [(FindingKind::MissingPayment, Severity::Warning)]
        );
        let mut on_monday = txns.clone();
        on_monday.extend(series(
            &["2026-08-03"],
            -4_990,
            "Beispiel Fitness GmbH",
            IBAN,
        ));
        assert!(run(&on_monday, "2026-08-20").is_empty());
    }

    #[test]
    fn february_to_march_is_not_a_missed_payment() {
        let dates = [
            "2025-10-31",
            "2025-11-28",
            "2025-12-31",
            "2026-01-30",
            "2026-02-27",
        ];
        let txns = series(&dates, -1_000, "Ultimo AG", IBAN);
        assert!(run(&txns, "2026-04-05").is_empty());
        assert_eq!(
            run(&txns, "2026-04-08")[0].expected_date,
            Some(date("2026-03-31"))
        );
    }

    fn salary(pay: &[i64]) -> Vec<Transaction> {
        let txns = monthly(2025, 10, 28, pay.len())
            .iter()
            .zip(pay)
            .map(|(d, p)| tx(d, *p, "Musterwerk Technik GmbH", Some(IBAN), "Gehalt"))
            .collect();
        with_kind(txns, TxKind::Transfer)
    }

    const PAY: [i64; 12] = [
        318_412, 331_077, 342_950, 309_833, 314_260, 326_118, 311_904, 329_475, 335_210, 316_688,
        322_041, 308_755,
    ];

    #[test]
    fn variable_salary_raises_no_false_alarm() {
        let txns = salary(&PAY);
        for as_of in ["2026-03-31", "2026-07-30", "2026-09-29", "2026-10-02"] {
            assert!(run(&txns, as_of).is_empty(), "as of {as_of}");
        }
        let mut cut = PAY;
        cut[11] = 160_000;
        let list = run(&salary(&cut), "2026-10-02");
        assert_eq!(
            visible(&list),
            [(FindingKind::AmountChange, Severity::Warning)]
        );
        assert_eq!(list[0].new_amount_minor, Some(160_000));
    }

    #[test]
    fn missing_salary_is_an_alert() {
        let list = run(&salary(&PAY), "2026-11-10");
        assert_eq!(
            visible(&list),
            [(FindingKind::MissingPayment, Severity::Alert)]
        );
        assert_eq!(list[0].initiator, Some(Initiator::Incoming));
    }

    #[test]
    fn unpaid_obligation_stays_an_alert_while_recent() {
        let dates = monthly(2025, 10, 25, 8);
        let txns = transfers(&refs(&dates), -990, "Beispielblatt Verlag");
        // One payment missed.
        assert_eq!(
            visible(&run(&txns, "2026-07-30")),
            [(FindingKind::MissingPayment, Severity::Alert)]
        );
        // Two missed, last booking 77 days ago: still an alert, with the total.
        let two = run(&txns, "2026-08-10");
        assert_eq!(
            visible(&two),
            [(FindingKind::StoppedSeries, Severity::Alert)]
        );
        assert_eq!(two[0].outstanding_count, Some(2));
        assert_eq!(two[0].outstanding_total_minor, Some(-1_980));
        assert!(
            two[0].message.contains("19.80 EUR outstanding"),
            "{}",
            two[0].message
        );
        // Beyond three intervals: a warning, same id.
        let later = run(&txns, "2026-09-10");
        assert_eq!(
            visible(&later),
            [(FindingKind::StoppedSeries, Severity::Warning)]
        );
        assert_eq!(later[0].id, two[0].id);
        // 120 days after the last paid expected date (2026-05-25): history.
        let old = run(&txns, "2026-10-01");
        assert!(visible(&old).is_empty());
        assert!(old[0].historic);
        // 365 days of history after that (2027-09-22), then nothing.
        assert!(run(&txns, "2027-09-22")[0].historic);
        assert!(run(&txns, "2027-09-23").is_empty());
    }

    /// Stopped-series findings for `txns` as of `day`: (historic) or none.
    fn stopped_at(txns: &[Transaction], day: Date) -> Option<bool> {
        let txns = data_until(txns, &day.to_string());
        findings(&txns, day, &FindingsConfig::default())
            .iter()
            .find(|f| f.kind == FindingKind::StoppedSeries)
            .map(|f| f.historic)
    }

    #[test]
    fn half_yearly_and_yearly_stopped_series_stay_reachable() {
        let half = ["2023-03-01", "2023-09-01", "2024-03-01", "2024-09-02"];
        let yearly = ["2020-06-15", "2021-06-15", "2022-06-15"];
        for (dates, interval) in [(&half[..], 182), (&yearly[..], 365)] {
            let txns = transfers(dates, -20_000, "Versicherung");
            let s = crate::recurring::detect_series(&txns).series.remove(0);
            let last_paid = s.occurrences.last().unwrap().expected_date;
            let window = (3 * interval + s.grace_days).max(120);
            let current_end = last_paid.add_days(window);
            assert_eq!(stopped_at(&txns, current_end), Some(false), "{interval}");
            assert_eq!(
                stopped_at(&txns, current_end.add_days(1)),
                Some(true),
                "{interval}"
            );
            let history_end = current_end.add_days(365);
            assert_eq!(stopped_at(&txns, history_end), Some(true), "{interval}");
            assert_eq!(
                stopped_at(&txns, history_end.add_days(1)),
                None,
                "{interval}"
            );
        }
    }

    #[test]
    fn unknown_labels_never_alert_and_interest_never_reports() {
        let dates = monthly(2025, 10, 25, 8);
        let txns = with_kind(
            series(&refs(&dates), -990, "Unbekannt", IBAN),
            TxKind::Other,
        );
        let list = run(&txns, "2026-07-30");
        assert_eq!(
            visible(&list),
            [(FindingKind::MissingPayment, Severity::Warning)]
        );
        assert_eq!(list[0].initiator, Some(Initiator::Unknown));
        let two = run(&txns, "2026-08-10");
        assert_eq!(
            visible(&two),
            [(FindingKind::StoppedSeries, Severity::Warning)]
        );
        // Quarterly interest that stops and changes: nothing.
        let q = ["2025-03-31", "2025-06-30", "2025-09-30", "2025-12-31"];
        let interest: Vec<Transaction> = q
            .iter()
            .zip([310, 295, 980, 305])
            .map(|(d, a)| tx(d, a, "Beispielbank", Some(IBAN), "Zinsen"))
            .collect();
        let interest = with_kind(interest, TxKind::Interest);
        assert_eq!(crate::recurring::detect_series(&interest).series.len(), 1);
        assert!(run(&interest, "2026-09-01").is_empty());
    }

    #[test]
    fn returned_direct_debit_is_an_alert_linked_to_its_series() {
        let dates = monthly(2026, 1, 1, 6);
        let mut txns = series(&refs(&dates), -4_990, "Beispiel Fitness GmbH", IBAN);
        let mut ret = tx(
            "2026-06-04",
            4_990,
            "Beispiel Fitness GmbH",
            Some(IBAN),
            "Rueckgabe",
        );
        ret.kind = TxKind::ReturnedDebit;
        txns.push(ret);
        let list = run(&txns, "2026-06-10");
        assert_eq!(
            visible(&list),
            [(FindingKind::ReturnedDebit, Severity::Alert)]
        );
        let f = &list[0];
        assert_eq!(
            f.message,
            "A direct debit of 49.90 EUR by Beispiel Fitness GmbH was returned on 2026-06-04; \
             check whether the payment must be repeated."
        );
        assert_eq!(f.series_id, format!("iban:{IBAN}/debit/EUR"));
        assert_eq!(f.cadence, Some(Cadence::Monthly));
        // The return never joins the series as a credit.
        assert_eq!(crate::recurring::detect_series(&txns).series.len(), 1);
        // Answerable, and history after 60 days.
        let mut acked = list.clone();
        crate::answers::apply_answers(
            &mut acked,
            &[crate::Answer::to(
                f,
                FindingState::Explained,
                Some("repeated by hand"),
                "t",
            )],
        );
        assert!(!acked[0].is_default_visible());
        let mut more = txns.clone();
        more.extend(series(
            &refs(&monthly(2026, 7, 1, 2)),
            -4_990,
            "Beispiel Fitness GmbH",
            IBAN,
        ));
        let later = run(&more, "2026-08-04");
        assert!(visible(&later).is_empty(), "{later:#?}");
        assert!(
            later
                .iter()
                .any(|f| f.kind == FindingKind::ReturnedDebit && f.historic)
        );
        // Without a matching series it still reports.
        let mut lone = tx(
            "2026-06-04",
            1_999,
            "Unbekannter Glaeubiger",
            Some("DE00999"),
            "",
        );
        lone.kind = TxKind::ReturnedDebit;
        let list = run(&[lone], "2026-06-10");
        assert_eq!(list[0].series_id, "iban:DE00999/debit/EUR");
        assert_eq!(list[0].cadence, None);
    }

    #[test]
    fn several_amount_changes_are_one_finding() {
        let dates = monthly(2026, 6, 1, 7);
        let amounts = [-99, -99, -99, -99, -2_749, -99, -2_749];
        let txns = amounts_series(&dates, &amounts);
        // One change that returned: a single finding with its note.
        let first = run(&txns[..6], "2026-11-20");
        assert_eq!(
            visible(&first),
            [(FindingKind::AmountChange, Severity::Warning)]
        );
        assert_eq!(first[0].returned_to_usual, Some(true));
        // A second change: one finding listing every move.
        let list = run(&txns, "2026-12-10");
        assert_eq!(
            visible(&list),
            [(FindingKind::AmountChange, Severity::Warning)]
        );
        let f = &list[0];
        assert_eq!(
            f.message,
            "Beispiel Abo: 3 amount changes since 2026-10-01: 27.49 EUR on 2026-10-01, \
             0.99 EUR on 2026-11-02, 27.49 EUR on 2026-12-01; the earlier usual amount was 0.99 EUR."
        );
        assert_eq!(f.id, first[0].id);
        // The answer to the single change does not cover the new one.
        let ack = |f: &Finding| crate::Answer::to(f, FindingState::Explained, Some("known"), "t");
        let mut again = list.clone();
        crate::answers::apply_answers(&mut again, &[ack(&first[0])]);
        assert!(again[0].is_default_visible());
        assert_eq!(
            again[0].changed.as_deref(),
            Some("open again: the amount changed again (answered explained on t)")
        );
        // Answered now, it stays closed until the amount moves again.
        let mut later = run(&txns, "2026-12-20");
        crate::answers::apply_answers(&mut later, &[ack(f)]);
        assert!(!later[0].is_default_visible());
    }

    #[test]
    fn unusual_charge_ignores_spread_shopping_and_own_transfers() {
        // A marketplace with spread purchases and a card subscription.
        let spread: [i64; 12] = [
            1_299, 2_099, 1_599, 2_499, 899, 8_999, 1_749, 2_199, 3_350, 1_050, 2_650, 4_100,
        ];
        let mut txns: Vec<Transaction> = spread
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let d = date("2026-01-03").add_days(11 * i as i64).to_string();
                tx(&d, -a, "Marktplatz Beispiel", None, "")
            })
            .collect();
        for d in monthly(2026, 1, 20, 6) {
            txns.push(tx(&d, -899, "Marktplatz Beispiel", None, "Abo"));
        }
        txns.push(tx("2026-06-25", -6_599, "Marktplatz Beispiel", None, ""));
        // 65.99 is over 3 times the median, but not over twice the highest
        // earlier purchase (89.99): no unusual charge.
        assert!(
            run(&txns, "2026-06-30")
                .iter()
                .all(|f| !(f.kind == FindingKind::UnusualCharge
                    && f.dates == [date("2026-06-25")])),
        );
        // 189.99 is: reported.
        txns.push(tx("2026-06-27", -18_999, "Marktplatz Beispiel", None, ""));
        assert!(
            run(&txns, "2026-06-30")
                .iter()
                .any(|f| f.kind == FindingKind::UnusualCharge && f.dates == [date("2026-06-27")])
        );
        // Transfers to the own credit card are the person's choice.
        let mut own: Vec<Transaction> = monthly(2026, 1, 5, 6)
            .iter()
            .zip([14_733, 13_910, 15_020, 14_733, 16_100, 150_000])
            .map(|(d, a)| tx(d, -a, "Kreditkarte", Some(IBAN), "Ausgleich"))
            .collect();
        own = with_kind(own, TxKind::Transfer);
        assert!(
            run(&own, "2026-06-10")
                .iter()
                .all(|f| f.kind != FindingKind::UnusualCharge),
        );
    }

    #[test]
    fn creditor_that_stops_collecting_is_a_warning() {
        let dates = monthly(2025, 10, 10, 8);
        let txns = series(&refs(&dates), -7_799, "Softwarehaus Beispiel", IBAN);
        let one = run(&txns, "2026-06-25");
        assert_eq!(
            visible(&one),
            [(FindingKind::MissingPayment, Severity::Warning)]
        );
        assert_eq!(one[0].initiator, Some(Initiator::Creditor));
        let two = run(&txns, "2026-07-25");
        assert_eq!(
            visible(&two),
            [(FindingKind::StoppedSeries, Severity::Warning)]
        );
        let f = &two[0];
        assert_eq!(f.outstanding_total_minor, None);
        assert_eq!(f.outstanding_count, Some(2));
        assert_eq!(
            f.message,
            "Softwarehaus Beispiel has not collected the monthly 77.99 EUR since 2026-05-11; \
             confirm it was cancelled or check for a failed payment. \
             Checked on account ending 3210: exported, not balance-proven."
        );
        assert!(!f.message.contains("outstanding"));
    }

    #[test]
    fn messy_card_subscription_reports_its_current_run() {
        let txns = crate::testutil::messy_card_subscription();
        // 2026-10-14 is due; the grace of 7 days ends on 2026-10-21.
        assert!(visible(&run(&txns, "2026-10-20")).is_empty());
        let late = run(&txns, "2026-10-22");
        assert_eq!(
            visible(&late),
            [(FindingKind::MissingPayment, Severity::Warning)]
        );
        assert!(late[0].message.starts_with("Streamwelt has not collected"));
        assert_eq!(late[0].expected_date, Some(date("2026-10-14")));
        // The late booking on 2026-10-26 pays October at the new price.
        for as_of in ["2026-11-12", "2026-12-04"] {
            let list = run(&txns, as_of);
            assert_eq!(
                visible(&list),
                [(FindingKind::AmountChange, Severity::Warning)],
                "{as_of}: {list:#?}"
            );
            assert!(
                list[0]
                    .message
                    .contains("from 13.99 EUR to 15.99 EUR on 2026-10-26"),
                "{}",
                list[0].message
            );
        }
    }

    #[test]
    fn fixed_card_subscription_reports_a_price_change_and_a_missed_collection() {
        let dates = monthly(2025, 12, 9, 10);
        let txns: Vec<Transaction> = dates
            .iter()
            .enumerate()
            .map(|(i, d)| {
                let amount = if i < 8 { -1_299 } else { -1_499 };
                tx(d, amount, "Musikdienst", None, "")
            })
            .collect();
        // Last booking 2026-09-09; October is due 2026-10-09.
        let list = run(&txns, "2026-10-20");
        let mut kinds = visible(&list);
        kinds.sort();
        let mut expected = vec![
            (FindingKind::MissingPayment, Severity::Warning),
            (FindingKind::AmountChange, Severity::Warning),
        ];
        expected.sort();
        assert_eq!(kinds, expected, "{list:#?}");
        let missing = list
            .iter()
            .find(|f| f.kind == FindingKind::MissingPayment)
            .unwrap();
        assert_eq!(missing.initiator, Some(Initiator::Creditor));
        assert!(missing.message.contains("Musikdienst has not collected"));
        let change = list
            .iter()
            .find(|f| f.kind == FindingKind::AmountChange)
            .unwrap();
        assert!(
            change.message.contains("from 12.99 EUR to 14.99 EUR"),
            "{}",
            change.message
        );
    }

    #[test]
    fn stopped_quarterly_series_stays_visible_for_three_intervals() {
        let dates = [
            "2025-01-15",
            "2025-04-15",
            "2025-07-15",
            "2025-10-15",
            "2026-01-15",
        ];
        let txns = transfers(&dates, -9_000, "Quartal");
        // Two quarters missed, the last paid expected date 2026-01-15 is
        // 198 days ago: past 120 days, still inside 3 intervals plus grace.
        let list = run(&txns, "2026-08-01");
        assert_eq!(
            visible(&list),
            [(FindingKind::StoppedSeries, Severity::Alert)]
        );
        // More than 3 intervals after the last booking: a warning.
        let late = run(&txns, "2026-10-20");
        assert_eq!(
            visible(&late),
            [(FindingKind::StoppedSeries, Severity::Warning)]
        );
        // 3 x 91 days plus grace after 2026-01-15 it moves to the history.
        let gone = run(&txns, "2026-11-15");
        assert!(visible(&gone).is_empty());
        assert!(gone[0].historic);
        // Monthly series keep the 120-day floor.
        let m = monthly(2025, 10, 25, 8);
        let monthly_list = run(&transfers(&refs(&m), -990, "M"), "2026-09-20");
        assert!(!monthly_list[0].historic);
    }

    #[test]
    fn fixed_amounts_are_exact() {
        let dates = monthly(2025, 10, 15, 8);
        for (old, new) in [(-63_510, -63_560), (-1_000, -1_001), (-63_511, -63_510)] {
            let mut amounts = vec![old; 7];
            amounts.push(new);
            let list = run(&amounts_series(&dates, &amounts), "2026-05-20");
            assert_eq!(
                visible(&list),
                [(FindingKind::AmountChange, Severity::Info)],
                "{old} to {new}"
            );
            assert_eq!(list[0].old_amount_minor, Some(old));
            assert_eq!(list[0].new_amount_minor, Some(new));
        }
    }

    #[test]
    fn trial_price_rolling_over_is_an_amount_change() {
        let dates = monthly(2026, 7, 12, 5);
        let txns = amounts_series(&dates, &[-99, -99, -99, -2_749, -2_749]);
        let list = run(&txns, "2026-11-20");
        assert_eq!(
            visible(&list),
            [(FindingKind::AmountChange, Severity::Warning)]
        );
        let f = &list[0];
        assert_eq!(f.old_amount_minor, Some(-99));
        assert_eq!(f.new_amount_minor, Some(-2_749));
        assert_eq!(f.dates, [date("2026-10-12")]);
        assert_eq!(f.returned_to_usual, Some(false));
        assert!(
            f.message.contains("from 0.99 EUR to 27.49 EUR"),
            "{}",
            f.message
        );
        // Reported from the first 27.49 booking on, then history after 90 days.
        assert!(
            visible(&run(&txns[..4], "2026-10-15"))
                .contains(&(FindingKind::AmountChange, Severity::Warning))
        );
        let mut longer = txns.clone();
        let more = monthly(2026, 12, 12, 3);
        longer.extend(amounts_series(&more, &[-2_749; 3]));
        let late = run(&longer, "2027-02-20");
        assert!(visible(&late).is_empty());
        assert!(late.iter().all(|f| f.historic));
    }

    #[test]
    fn one_off_that_returns_is_reported_with_a_note() {
        let dates = monthly(2025, 10, 15, 7);
        let amounts = [-1_000, -1_000, -1_000, -1_000, -1_000, -1_500, -1_000];
        let list = run(&amounts_series(&dates, &amounts), "2026-04-20");
        assert_eq!(
            visible(&list),
            [(FindingKind::AmountChange, Severity::Warning)]
        );
        let f = &list[0];
        assert_eq!(f.returned_to_usual, Some(true));
        assert_eq!(f.new_amount_minor, Some(-1_500));
        assert!(
            f.message.contains("returned to the usual amount"),
            "{}",
            f.message
        );
    }

    #[test]
    fn small_variable_changes_are_info() {
        // Quarterly interest of a few euros.
        let dates: Vec<String> = [
            "2025-03-31",
            "2025-06-30",
            "2025-09-30",
            "2025-12-31",
            "2026-03-31",
        ]
        .iter()
        .map(|d| d.to_string())
        .collect();
        let txns = amounts_series(&dates, &[310, 295, 320, 305, 490]);
        let list = run(&txns, "2026-04-02");
        assert_eq!(
            visible(&list),
            [(FindingKind::AmountChange, Severity::Info)]
        );
        // Within 30 percent: nothing.
        let calm = amounts_series(&dates, &[310, 295, 320, 305, 330]);
        assert!(run(&calm, "2026-04-02").is_empty());
    }

    #[test]
    fn amounts_the_person_chooses_are_not_price_changes() {
        // Repaying the own credit card by manual transfer.
        let dates = monthly(2025, 10, 3, 8);
        let amounts = [
            -13_024, -400_000, -52_310, -8_870, -250_000, -19_999, -61_500, -300_000,
        ];
        let txns: Vec<Transaction> = dates
            .iter()
            .zip(amounts)
            .map(|(d, a)| tx(d, a, "Kreditkarte Beispielbank", Some(IBAN), "Ausgleich"))
            .collect();
        let txns = with_kind(txns, TxKind::Transfer);
        assert!(run(&txns, "2026-05-10").is_empty());
        // A fixed rent by transfer still reports its change.
        let rent_dates = monthly(2025, 10, 1, 8);
        let mut rent = vec![-115_000; 7];
        rent.push(-120_000);
        let txns = with_kind(amounts_series(&rent_dates, &rent), TxKind::Transfer);
        assert_eq!(
            visible(&run(&txns, "2026-05-10")),
            [(FindingKind::AmountChange, Severity::Warning)]
        );
    }

    #[test]
    fn habits_never_produce_series_findings() {
        let dates: Vec<String> = (0..12)
            .map(|i| date("2026-01-03").add_days(7 * i).to_string())
            .collect();
        let txns: Vec<Transaction> = dates
            .iter()
            .enumerate()
            .map(|(i, d)| tx(d, -4_000 - 517 * i as i64, "Beispielmarkt", None, ""))
            .collect();
        let d = crate::recurring::detect_series(&txns);
        assert_eq!(d.series[0].class, SeriesClass::Habit);
        // Weeks without shopping: no missing payment.
        assert!(run(&txns, "2026-06-01").is_empty());
    }

    #[test]
    fn unusual_charge_without_a_series() {
        // A newspaper trial billed by card at irregular dates.
        let bookings = [
            ("2026-01-07", -99),
            ("2026-02-19", -99),
            ("2026-03-03", -5_299),
            ("2026-05-26", -99),
            ("2026-06-08", -99),
            ("2026-07-29", -2_749),
            ("2026-08-04", -99),
            ("2026-10-15", -2_749),
        ];
        let txns: Vec<Transaction> = bookings
            .iter()
            .map(|(d, a)| tx(d, *a, "Beispielzeitung Digital", None, ""))
            .collect();
        let list = run(&txns, "2026-10-20");
        assert_eq!(
            visible(&list),
            [(FindingKind::UnusualCharge, Severity::Warning)]
        );
        let f = &list[0];
        assert_eq!(
            f.message,
            "Beispielzeitung Digital charged 27.49 EUR on 2026-10-15; the usual amount is 0.99 EUR (7 earlier bookings)."
        );
        assert_eq!(f.cadence, None);
        // The July charge is in the history by now (60 days).
        let old: Vec<&Finding> = list.iter().filter(|f| f.historic).collect();
        assert_eq!(old.len(), 1);
        assert_eq!(old[0].dates, [date("2026-07-29")]);
        // The March charge had only two earlier bookings.
        assert!(list.iter().all(|f| f.dates != [date("2026-03-03")]));
    }

    #[test]
    fn widely_spread_shopping_has_no_unusual_charge() {
        let amounts: [i64; 10] = [
            800, 9_500, 2_310, 6_120, 4_450, 1_275, 7_730, 3_390, 5_060, 9_990,
        ];
        let mut txns: Vec<Transaction> = amounts
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let d = date("2026-01-02").add_days(9 * i as i64).to_string();
                tx(&d, -a, "Beispielmarkt", None, "")
            })
            .collect();
        txns.push(tx("2026-05-02", -16_000, "Beispielmarkt", None, ""));
        assert!(run(&txns, "2026-05-10").is_empty());
        // A charge far above everything earlier still shows.
        txns.push(tx("2026-05-06", -60_000, "Beispielmarkt", None, ""));
        assert_eq!(
            visible(&run(&txns, "2026-05-10")),
            [(FindingKind::UnusualCharge, Severity::Warning)]
        );
    }

    #[test]
    fn unusual_charge_is_not_reported_twice() {
        // The series reports the price change; no unusual charge on top.
        let dates = monthly(2026, 6, 12, 6);
        let txns = amounts_series(&dates, &[-99, -99, -99, -99, -2_749, -2_749]);
        let list = run(&txns, "2026-11-20");
        assert_eq!(
            visible(&list),
            [(FindingKind::AmountChange, Severity::Warning)]
        );
        assert!(list.iter().all(|f| f.kind != FindingKind::UnusualCharge));
    }

    #[test]
    fn wandering_payer_gets_no_gap_or_duplicate() {
        let dates = [
            "2026-01-01",
            "2026-02-05",
            "2026-03-10",
            "2026-04-28",
            "2026-05-30",
            "2026-06-02",
            "2026-07-19",
            "2026-08-27",
            "2026-09-03",
        ];
        let txns = transfers(&dates, -20_000, "Sparplan");
        for as_of in ["2026-09-30", "2026-10-31", "2026-11-07"] {
            assert!(run(&txns, as_of).is_empty(), "as of {as_of}");
        }
        // Nothing in October by the month end plus grace: missing.
        let missing = run(&txns, "2026-11-08");
        assert_eq!(
            visible(&missing),
            [(FindingKind::MissingPayment, Severity::Alert)]
        );
        assert!(
            missing[0].message.contains("expected in 2026-10"),
            "{}",
            missing[0].message
        );
        assert_eq!(missing[0].expected_date, Some(date("2026-10-31")));
        // Paid again in November on another day: the gap keeps the id.
        let mut later = txns.clone();
        later.extend(transfers(&["2026-11-21"], -20_000, "Sparplan"));
        let gap = run(&later, "2026-11-25");
        assert_eq!(
            visible(&gap),
            [(FindingKind::MissingPayment, Severity::Warning)]
        );
        assert_eq!(gap[0].id, missing[0].id);
        assert!(
            gap[0].message.contains("expected in 2026-10"),
            "{}",
            gap[0].message
        );
        assert_eq!(
            gap[0].id,
            finding_id(&gap[0].series_id, FindingKind::MissingPayment, "2026-10")
        );
    }

    #[test]
    fn schedule_change_keeps_alerts_alive() {
        let mut dates = monthly(2026, 1, 1, 6);
        dates.extend(monthly(2026, 7, 15, 3));
        let txns = transfers(&refs(&dates), -115_000, "Vermietung");
        let list = run(&txns, "2026-09-20");
        assert_eq!(
            visible(&list),
            [(FindingKind::ScheduleChanged, Severity::Info)]
        );
        assert_eq!((list[0].old_day, list[0].new_day), (Some(1), Some(15)));
        assert!(
            list[0].message.contains("from day 1 to day 15"),
            "{}",
            list[0].message
        );
        // October on the new day is skipped: alert. The day change itself is
        // more than 90 days old by now and only in the history.
        let later = run(&txns, "2026-10-30");
        assert_eq!(
            visible(&later),
            [(FindingKind::MissingPayment, Severity::Alert)]
        );
        assert_eq!(later[0].expected_date, Some(date("2026-10-15")));
        assert!(
            later
                .iter()
                .any(|f| f.kind == FindingKind::ScheduleChanged && f.historic)
        );
    }

    #[test]
    fn payment_on_a_new_day_pays_its_slot() {
        let mut dates = monthly(2026, 1, 1, 6);
        dates.push("2026-07-15".into());
        let txns = transfers(&refs(&dates), -115_000, "Vermietung");
        // Weeks after the old due date and before the new one: no alert.
        for as_of in ["2026-07-20", "2026-08-10", "2026-08-20"] {
            let list = run(&txns, as_of);
            assert_eq!(
                visible(&list),
                [(FindingKind::ScheduleChanged, Severity::Info)],
                "as of {as_of}"
            );
            assert_eq!(
                list[0].message,
                "Vermietung: the monthly payment on 2026-07-15 was paid on the 15th instead of around the 1st; \
                 the next one is expected on the 15th."
            );
        }
        let candidate_id = run(&txns, "2026-07-20")[0].id.clone();
        // Not paid in August on the new day either: then it is missing.
        assert!(
            visible(&run(&txns, "2026-08-27"))
                .contains(&(FindingKind::MissingPayment, Severity::Alert))
        );
        // Two months on the 15th: still a candidate, still no alert.
        let mut two = txns.clone();
        two.extend(transfers(&["2026-08-17"], -115_000, "Vermietung"));
        assert_eq!(
            visible(&run(&two, "2026-09-10")),
            [(FindingKind::ScheduleChanged, Severity::Info)]
        );
        // Confirmed by the third: the same finding id.
        let mut three = two.clone();
        three.extend(transfers(&["2026-09-15"], -115_000, "Vermietung"));
        let confirmed = run(&three, "2026-09-20");
        assert_eq!(confirmed[0].kind, FindingKind::ScheduleChanged);
        assert_eq!(confirmed[0].id, candidate_id);
    }

    #[test]
    fn second_move_of_the_payment_day() {
        let mut dates = monthly(2025, 10, 1, 6);
        dates.extend(monthly(2026, 4, 15, 3));
        dates.extend(monthly(2026, 7, 28, 3));
        let txns = transfers(&refs(&dates), -115_000, "Vermietung");
        let list = run(&txns, "2026-10-01");
        let change: Vec<&Finding> = list
            .iter()
            .filter(|f| f.kind == FindingKind::ScheduleChanged && !f.historic)
            .collect();
        assert_eq!(change.len(), 1, "{list:#?}");
        assert_eq!((change[0].old_day, change[0].new_day), (Some(15), Some(28)));
        assert!(list.iter().all(|f| f.kind != FindingKind::MissingPayment));
    }

    #[test]
    fn duplicate_payment_and_catch_up() {
        let dates = monthly(2025, 10, 15, 14);
        let mut txns = series(&refs(&dates), -15_000, "Tilda Beispiel", IBAN);
        txns.extend(series(&["2026-07-15"], -15_000, "Tilda Beispiel", IBAN));
        let list = run(&txns, "2026-08-20");
        assert_eq!(
            visible(&list),
            [(FindingKind::DuplicatePayment, Severity::Warning)]
        );
        assert_eq!(list[0].dates, [date("2026-07-15"), date("2026-07-15")]);
        // 60 days after the later booking it is history.
        let later = run(&txns, "2026-09-14");
        assert!(visible(&later).is_empty());
        assert!(later[0].historic);

        let mut dates = monthly(2025, 10, 15, 14);
        assert_eq!(dates.remove(5), "2026-03-16");
        let mut caught = series(&refs(&dates), -31_245, "Leasing", IBAN);
        caught.extend(series(&["2026-04-17"], -31_245, "Leasing", IBAN));
        // The April double pays the empty March and is no duplicate. It may
        // as well have been a double charge with March still unpaid, so
        // while current the gap stays a visible info line saying so.
        let list = run(&caught, "2026-05-01");
        assert_eq!(
            visible(&list),
            [(FindingKind::MissingPayment, Severity::Info)],
            "{list:#?}"
        );
        let gap = list
            .iter()
            .find(|f| f.kind == FindingKind::MissingPayment)
            .unwrap();
        assert_eq!(gap.state, FindingState::Open);
        assert_eq!(
            gap.message,
            "Leasing: the monthly payment of 2026-03-15 was not paid on time; the extra booking of 2026-04-17 is counted for it (a catch-up): if that was a double charge, 2026-03-15 is still open."
        );
        assert_eq!(gap.evidence, Some(caught.last().unwrap().id.clone()));
        assert!(!list.iter().any(|f| f.kind == FindingKind::DuplicatePayment));
        // Past its window the booking settles it.
        let settled = run(&caught, "2026-07-01");
        let gap = settled
            .iter()
            .find(|f| f.kind == FindingKind::MissingPayment)
            .unwrap();
        assert!(gap.historic && gap.state == FindingState::ResolvedByEvidence);
    }

    #[test]
    fn new_series_only_while_recent() {
        let recent = monthly(2026, 8, 20, 4);
        let txns = series(&refs(&recent), -299, "Wolkenspeicher", IBAN);
        assert_eq!(
            visible(&run(&txns, "2026-12-04")),
            [(FindingKind::NewSeries, Severity::Info)]
        );
        // 60 days after the third booking it is history: weekly from
        // 2026-10-01, third booking 2026-10-15, history after 2026-12-14.
        let weekly: Vec<String> = (0..12)
            .map(|i| date("2026-10-01").add_days(7 * i).to_string())
            .collect();
        let txns = series(&refs(&weekly), -1_500, "Wochenkiste", IBAN);
        assert_eq!(
            visible(&run(&txns, "2026-12-14")),
            [(FindingKind::NewSeries, Severity::Info)]
        );
        let later = run(&txns, "2026-12-18");
        assert!(visible(&later).is_empty(), "{later:#?}");
        assert!(later[0].historic);
        let old = monthly(2026, 1, 20, 11);
        let txns = series(&refs(&old), -299, "Wolkenspeicher", IBAN);
        assert!(run(&txns, "2026-12-04").is_empty());
    }

    #[test]
    fn ids_and_acknowledgements() {
        let recent = monthly(2026, 8, 20, 4);
        let txns = series(&refs(&recent), -299, "Wolkenspeicher", IBAN);
        let mut list = run(&txns, "2026-12-04");
        let id = list[0].id.clone();
        assert_eq!(id.len(), 16);
        assert_eq!(id, run(&txns, "2026-12-10")[0].id);
        assert_eq!(
            id,
            finding_id(&list[0].series_id, FindingKind::NewSeries, "2026-08-20")
        );
        let seen = crate::Answer::to(&list[0], FindingState::Seen, Some("known"), "t");
        crate::answers::apply_answers(&mut list, std::slice::from_ref(&seen));
        assert_eq!(list[0].state, FindingState::Seen);
        assert_eq!(
            list[0].answered.as_ref().and_then(|a| a.words.as_deref()),
            Some("known")
        );
        // Seen stays visible, only no longer new; explained closes it.
        assert!(list[0].is_default_visible() && !list[0].is_new());
        let done = crate::Answer::to(&list[0], FindingState::Explained, Some("known"), "t2");
        crate::answers::apply_answers(&mut list, &[seen, done]);
        assert!(!list[0].is_default_visible());
        assert!(run(&txns, "2026-12-04")[0].is_new());
    }

    #[test]
    fn series_findings_and_names() {
        let dates = monthly(2026, 8, 20, 4);
        let det = crate::recurring::detect_series(&series(&refs(&dates), -299, "W", IBAN));
        let cfg = FindingsConfig::default();
        assert_eq!(det.series.len(), 1);
        let txns = series(&refs(&dates), -299, "W", IBAN);
        let list = findings(&data_until(&txns, "2026-12-04"), date("2026-12-04"), &cfg);
        assert_eq!(list.len(), 1, "{list:#?}");
        // Two due dates passed by the clock, none before the end of the data.
        let late = date("2027-01-31");
        let stopped = |known: &str| {
            findings(&data_until(&txns, known), late, &cfg)
                .iter()
                .any(|f| f.kind == FindingKind::StoppedSeries)
        };
        assert!(!stopped("2026-11-20"));
        assert!(stopped("2027-01-31"));
        assert_eq!(FindingKind::ScheduleChanged.as_str(), "schedule_changed");
        assert_eq!(FindingKind::StoppedSeries.as_str(), "stopped_series");
        assert_eq!(FindingKind::UnusualCharge.as_str(), "unusual_charge");
        assert_eq!(FindingKind::ALL.len(), 9);
        assert_eq!(FindingKind::StaleAccount.as_str(), "stale_account");
        assert_eq!(FindingKind::ReturnedDebit.as_str(), "returned_debit");
        assert_eq!(Severity::parse("warning"), Some(Severity::Warning));
        assert_eq!(Severity::parse("loud"), None);
        assert_eq!(Severity::Alert.as_str(), "alert");
        assert!(Severity::Alert > Severity::Warning && Severity::Warning > Severity::Info);
        assert_eq!(ordinal(1), "1st");
        assert_eq!(ordinal(12), "12th");
        assert_eq!(ordinal(22), "22nd");
        assert_eq!(ordinal(23), "23rd");
        let json = serde_json::to_value(&list[0]).unwrap();
        assert_eq!(json["kind"], "new_series");
        assert_eq!(json["severity"], "info");
        assert_eq!(json["historic"], false);
        assert_eq!(json["initiator"], "creditor");
        assert_eq!(json["dates"][0], "2026-08-20");
    }
}

#[cfg(test)]
mod period_tests {
    use super::*;
    use crate::anchors::Stretch;
    use crate::model::TxKind;
    use crate::testutil::{data_until, date, monthly, refs, series, with_kind};

    /// The coverage of `txns` assumed from complete exports, with
    /// `from..=to` of `account` read from a statement without balances.
    fn unproven(txns: &[Transaction], account: &str, from: &str, to: &str) -> Coverage {
        let (f, t) = (date(from), date(to));
        let mut cov = Coverage::assumed(txns);
        for a in cov
            .accounts
            .iter_mut()
            .filter(|a| crate::matching::same_account(&a.account, account))
        {
            let mut out = Vec::new();
            for s in &a.stretches {
                if s.to < f || s.from > t {
                    out.push(s.clone());
                    continue;
                }
                if s.from < f {
                    out.push(Stretch {
                        to: f.add_days(-1),
                        ..s.clone()
                    });
                }
                out.push(Stretch {
                    from: f.max(s.from),
                    to: t.min(s.to),
                    basis: Basis::Unproven,
                });
                if s.to > t {
                    out.push(Stretch {
                        from: t.add_days(1),
                        ..s.clone()
                    });
                }
            }
            a.stretches = out;
        }
        cov
    }

    fn of(list: &[Finding], kind: FindingKind) -> Vec<&Finding> {
        list.iter().filter(|f| f.kind == kind).collect()
    }

    /// A month inside the history read from a statement without balances:
    /// its missing rent cannot be checked; outside it, it would be missing.
    #[test]
    fn a_gap_inside_an_unproven_stretch_is_not_reported() {
        let dates = monthly(2026, 1, 1, 12);
        let mut kept = refs(&dates);
        kept.retain(|d| !d.starts_with("2026-10"));
        let txns = with_kind(
            series(
                &kept,
                -95_000,
                "Vermietung Beispiel",
                "DE00999900000000000002",
            ),
            TxKind::Transfer,
        );
        let txns = data_until(&txns, "2026-12-10");
        let cfg = FindingsConfig::default();
        let as_of = date("2026-12-12");
        let detection = crate::detect_series(&txns);
        let plain = assess(&txns, &detection, as_of, &cfg, None, &[]);
        assert!(
            of(&plain.findings, FindingKind::MissingPayment)
                .iter()
                .any(|f| f.expected_date.is_some_and(|d| d.month() == 10)),
            "{:#?}",
            plain.findings
        );
        let october = unproven(&txns, "9876543210", "2026-10-01", "2026-10-31");
        let a = assess(&txns, &detection, as_of, &cfg, Some(&october), &[]);
        assert!(
            of(&a.findings, FindingKind::MissingPayment).is_empty(),
            "{:#?}",
            a.findings
        );
        // The payment says why.
        let rent = &a.series[0];
        let oct = rent
            .expected
            .iter()
            .find(|p| p.expected_date.month() == 10)
            .unwrap();
        assert_eq!(oct.state, PaymentState::CannotBeChecked);
        assert_eq!(
            oct.reads(),
            "cannot be checked: only a statement without balances covers account ending 3210 from 2026-10-01 to 2026-10-08: import the export or statement covering 2026-10-01 to 2026-10-08 again"
        );
        // The rest is unchanged.
        let others = |l: &[Finding]| -> Vec<String> {
            l.iter()
                .filter(|f| f.kind != FindingKind::MissingPayment)
                .map(|f| f.id.clone())
                .collect()
        };
        assert_eq!(others(&a.findings), others(&plain.findings));
        // Another account's stretch changes nothing.
        let elsewhere = unproven(&txns, "1111222233", "2026-10-01", "2026-10-31");
        assert_eq!(
            assess(&txns, &detection, as_of, &cfg, Some(&elsewhere), &[]).findings,
            plain.findings
        );
        // The horizon names the stretch.
        let h = &a.horizon;
        assert_eq!(h.not_supported.len(), 1);
        assert_eq!(h.not_supported[0].account, "ending 3210");
        assert!(
            h.line().unwrap_or_default().ends_with(
                "Not proven or exported: ending 3210 2026-10-01 to 2026-10-31 (unproven); no payment is reported missing there: import the export or statement covering 2026-10-01 to 2026-10-31 again."
            ),
            "{h:#?}"
        );
        assert!(plain.horizon.not_supported.is_empty());
        assert!(
            serde_json::to_value(&plain.horizon)
                .unwrap()
                .get("not_supported")
                .is_none()
        );
    }

    /// The data of the account ends with a statement without balances: what
    /// is due inside it cannot be checked, so the debit is not reported as
    /// stopped, and the horizon counts it as unchecked.
    #[test]
    fn an_unproven_tail_ends_the_horizon_before_it() {
        let dates = monthly(2026, 1, 5, 9);
        let txns = series(
            &refs(&dates),
            -2_400,
            "Beispiel Turnhalle e.V.",
            "DE00454500000000000045",
        );
        let txns = data_until(&txns, "2026-12-01");
        let cfg = FindingsConfig::default();
        let as_of = date("2026-12-18");
        let detection = crate::detect_series(&txns);
        let plain = assess(&txns, &detection, as_of, &cfg, None, &[]).findings;
        assert_eq!(
            of(&plain, FindingKind::StoppedSeries).len(),
            1,
            "{plain:#?}"
        );
        let tail = unproven(&txns, "9876543210", "2026-10-01", "2026-12-15");
        let a = assess(&txns, &detection, as_of, &cfg, Some(&tail), &[]);
        assert!(
            of(&a.findings, FindingKind::StoppedSeries).is_empty(),
            "{:#?}",
            a.findings
        );
        assert!(of(&a.findings, FindingKind::MissingPayment).is_empty());
        let h = &a.horizon;
        assert_eq!(h.data_ends, Some(date("2026-09-30")));
        assert!(h.unchecked_count >= 2, "{h:#?}");
        let line = h.line().unwrap_or_default();
        assert!(line.starts_with("bank data ends 2026-09-30;"), "{line}");
        assert!(line.contains("Not proven or exported"), "{line}");
    }

    #[test]
    fn periods_cover_dates_of_their_account() {
        let p = UncheckedPeriod {
            account: "9876543210".into(),
            from: date("2026-10-01"),
            to: date("2026-10-31"),
        };
        assert!(p.covers("9876543210", date("2026-10-01")));
        assert!(p.covers("DE00100000009876543210", date("2026-10-31")));
        assert!(!p.covers("9876543210", date("2026-11-01")));
        assert!(!p.covers("1111222233", date("2026-10-05")));
        assert_eq!(masked_account("DE00100000009876543210"), "ending 3210");
    }

    /// An account that lags because its newest data is unproven says so.
    #[test]
    fn a_stale_account_with_unproven_bookings_says_so() {
        let dates = monthly(2026, 1, 5, 9);
        let mut txns = series(
            &refs(&dates),
            -2_400,
            "Beispiel Turnhalle e.V.",
            "DE00454500000000000045",
        );
        txns.push(crate::testutil::tx(
            "2026-11-20",
            -100,
            "Unchecked Laden",
            None,
            "x",
        ));
        let mut other = data_until(&[], "2026-12-15");
        other[0].account = "5555666677".into();
        txns.extend(other);
        let cfg = FindingsConfig::default();
        let as_of = date("2026-12-18");
        let detection = crate::detect_series(&txns);
        let tail = unproven(&txns, "9876543210", "2026-10-01", "2026-11-30");
        let list = assess(&txns, &detection, as_of, &cfg, Some(&tail), &[]).findings;
        let stale = of(&list, FindingKind::StaleAccount);
        assert_eq!(stale.len(), 1, "{list:#?}");
        assert!(
            stale[0]
                .message
                .starts_with("account ending 3210: no proven or exported data since 2026-09-30;"),
            "{}",
            stale[0].message
        );
    }
}
