//! The compact subject card and its cross-check against the bank.
//!
//! # Text format
//! ```text
//! <subject> | <counterparties, or: no sheet; known from index entries only> | refs: <key>=<value>, ...
//! <sheet id> [<date if it differs from the id>] [UNREVIEWED] [<status if not open>]:
//!   <key> = <value> <unit>[ (also: "<other words>" in <sheet>)][ [user]| [est: <note>]][ (beats <level> <value>)][ DISPUTED vs <value> (<sheet>)][ (later: unknown in <sheet>)][ (in <sheet>; same date: <value> in <sheet>)][ (before: <value> <unit>[ [user]| [est]] in <sheet>, ...)]
//! ... <n> more facts[, <n> of them unknown]; ask with key: <key> (DISPUTED), <key>, ... and <n> more
//! other sheets: <ids of sheets that hold no current fact>
//! indexed (read from files by a session; not checked, not compared with the bank):
//!   <key>: <file> (<where>) says <value> <unit>[ [user]]; differs from the checked <value> <unit> (<sheet>)[ [stale]]
//!   <key> = <value> <unit>[ [user]| [est: <note>]] [indexed: <file>, <where>[, stale]][ (<other file> says <value>)]
//! ... <n> more indexed facts; ask with key: <key>, ...
//! files (newest first):
//!   <path> (<kind>, <date>): <first line of the summary>[ [stale]| [gone; <n> facts not shown]| [skip: <reason>]]
//! ... <n> more files (format json for all)
//! deadlines:
//!   <date> <OVERDUE 14d|TODAY|in 6d>: <what> - <action>[ [indexed: <file>[, stale]]]
//! issues:
//!   <severity> <sheet>: <message>
//! bank (bookings to <date>):
//!   <counterparty>: <cadence> <latest amount> <currency>[ (changed from <a> to <b> <currency> on <date>)], <who pays>, last <date>, next <date>[ (linked by <how>)]
//!   <counterparty>: ..., <who pays>, no booking since <date> (was due <date>)
//!   <counterparty>: ..., <who pays>, last <date>, next <date> (not checked: bank data ends <date>)
//!     <check result>
//!     [note: the subject is marked closed, but this payee last collected on <date>]
//!   facts not compared: <key> (<reason>), ...
//! ```
//! A fact is shown once, under the sheet it comes from; the level appears only
//! when it is not `document`. `beats` names a lower-level value on the same
//! key that this fact overrides (a note the letter contradicts). A value
//! another sheet gives without contradicting this one is not on the card;
//! a text in other words stands beside the value, and the answer for one `key` and the
//! JSON have all of them.
//!
//! Everything is shown while the card stays within [`CARD_BUDGET`]
//! characters. Above it what stands around the facts gets short first (two
//! refs, counts instead of lists), and the card fills in the order the
//! person would ask: the next deadline, the first disputed facts with their
//! values, then [`FIRST_FACTS`] facts that are certain of their room: the
//! standard keys of the subject type and their variants
//! (`monthly_rate_gross`), what is paid before dates, terms and counts.
//! Then the bank series, two more deadlines, every disputed fact, and the
//! rest: `differs` lines, deadlines, facts, indexed facts, `unknown`
//! values, files. The facts left out are named, at most [`MAX_NAMES`] of
//! them, so a session can ask for one with `key`; every other cut is
//! counted (`... N more deadlines, K of them overdue`). A line `index: not
//! read: <reason>` under the head says the index could not be read; it is
//! never cut. A cut card also reads in that order, sheet by sheet and fact
//! by fact; a whole one lists sheets by date and facts by key.
//!
//! `before` names what earlier sheets on the winning sheet's own `supersedes`
//! chain stated (at most three, each with its sheet): `supersedes` does not
//! tell a change from a correction, so no time range is claimed. They and
//! are the first part to give way, before any fact.
//!
//! A series is shown as lapsed (`no booking since`) only when the assessment
//! the findings read judges its next payment missing: every account it was
//! paid from has proven or exported data over the date. A payment that
//! cannot be checked says why (`not checked: ...`), one not expected says
//! why (`nothing more expected (...)`); neither is a lapse.
//!
//! The amount change on a series line is shown while the `amount_change`
//! finding would still be current (90 days); after that only the current
//! amount.
//!
//! # Bank cross-check
//! `agrees` and `MISMATCH` are claims a session repeats to a person as fact.
//! They are printed only when the link between subject and series is strong
//! and the comparison is like for like; every other case says what was found
//! and why it was not compared.
//!
//! An equal amount is evidence for a link; an unequal amount is a claim only
//! when the link is unambiguous. So `agrees` may stand on a weaker link when
//! fact and latest booking are equal to the cent (a shared payee) or but for
//! rounding (a ref), while `MISMATCH` needs a link by equal name or IBAN
//! with this subject the only candidate subject.
//! Every other unequal case is `differs` or `not compared`, with the reason.
//!
//! ## Linking
//! A series is linked to the subject by identity, strongly, when
//! * `name`: its counterparty names the same party as a counterparty of the
//!   subject ([`same_party`]: case, umlauts and punctuation ignored, digit
//!   tokens count, a differing legal form means a different party), or
//! * `ref <key> = IBAN`: a ref of the subject is an IBAN equal to the
//!   series IBAN.
//!
//! A ref of the subject (at least five letters or digits, one a digit, not
//! an IBAN) that appears as whole tokens in the purpose of the series'
//! latest booking ([`ref_in_text`]: not joined by a hyphen to more letters
//! or digits) decides between several series at one payee:
//! * a series linked by identity whose purpose carries a ref of this subject
//!   belongs to it (`name, ref <key> in purpose`); when there is one, the
//!   other series at the payee are listed but not compared;
//! * a series whose purpose carries only another subject's ref is left out;
//!   with no series left, the card names that subject;
//! * a purpose that carries refs of this and other subjects is one booking
//!   for several subjects: not compared per subject (the sum of their
//!   payment facts is named when it is equal);
//! * when refs do not decide, a series is compared only if it is the one
//!   candidate left (same currency and cadence as a payment fact); with
//!   several, none is compared.
//!
//! Without a deciding ref, the other subjects that are not superseded and
//! name the same party (or carry the series IBAN) are candidates too. With
//! several candidate subjects only an equal amount assigns the series
//! (`agrees ... (2 subjects at this payee; assigned by equal amount)`).
//!
//! A series at a payee with another name (banks abbreviate and truncate
//! payee names) is linked by refs in its purpose, strongly when a ref of
//! the subject is in the purpose of each of its last three bookings (all,
//! if fewer) and at least one of these holds:
//! * two different refs of the subject are there consistently, or
//! * payee and counterparty share a distinctive name word
//!   ([`shared_name_token`]: five letters or more, not a legal form, not a
//!   generic word such as `leasing` or `bank`).
//!
//! Otherwise it is a possible match: listed with its booked amount, never
//! compared. One long ref at an unrelated payee name is no more than that:
//! a debt collector quotes the customer number too. The series line says
//! how a strong ref link was made
//! (`linked by refs contract_no, plate in purpose`). On such a link an
//! unequal amount `differs`, never a `MISMATCH`.
//!
//! ## Payment facts
//! A fact counts as a payment when its value is a number with a currency
//! unit (`EUR`, `€` or another three-letter code, also `EUR/month`) and its key holds a
//! recurring-payment word (`rate`, `premium`, `rent`, `instalment`,
//! `advance`, `subscription`), a German recurring stem at the end of a
//! compound (`miete`, `kaltmiete`, `rate`, `beitrag`, `praemie`,
//! `abschlag`, umlauts folded), or a cadence word (`monthly`, `yearly`,
//! `jahres...`, ...). `fee`, `charge` or `gebuehr` count only with a cadence
//! word (`monthly_fee`). A key with a one-off word (`deposit`, `down`,
//! `balance`, `total`, `sum`, `claims`, `credit`, `refund`, `interest`,
//! ...) or a date (`charge_2026-09-12_to_2026-11-30`) never counts; such
//! facts are not mentioned in the bank section. A value of zero or with
//! more decimals than its currency has is named as not compared.
//!
//! ## Like for like
//! A fact is not compared with a series, and the reason is given, when
//! * its key or note says net (`net`, `netto`): bookings are gross; a gross
//!   fact (`gross`, `brutto`) is compared;
//! * its key or note names a cadence (`yearly`, `per year`, `jahres...`,
//!   `monthly`, ...) other than the series' (no conversion);
//! * its currency differs from the series'.
//!
//! ## Comparison
//! Against the series' latest booked amount, by absolute amount:
//! * `agrees`: a fact equals it, or the sum of all compared facts does
//!   (rent plus utilities advance), or on a sole or ref link differs from
//!   it by rounding only, which is said (`rounding: 271.31 on the card`);
//! * `agrees_with_competing`: only a disputed fact's competing value equals it;
//! * `before_change`: a fact equals the amount before the latest change,
//!   when that change is inside the 90-day window above;
//! * `earlier_amount`: a fact equals an older amount booked inside that
//!   window (an amount booked only before it is a plain mismatch);
//! * `mismatch`: none of the above, on a sole link by name or IBAN; both
//!   numbers are given;
//! * `differs`: none of the above, on a link by refs only; with the reason;
//! * `not_compared`: with the reason (variable amount, possible match,
//!   several series or subjects, one booking for several subjects, no
//!   payment fact, like-for-like failure).
//!
//! A check on a fact that is an estimate, stated by the person, DISPUTED or
//! on an unreviewed sheet carries that tag. A series whose next booking is
//! overdue past the grace the findings use is shown as `no booking since`,
//! and an agreement as `agreed with the last booking on <date>; nothing
//! booked since`.
//!
//! When every sheet of the subject that is not superseded is `closed` and a
//! strongly linked series has not lapsed, one line notes that the payee
//! still books (`note: the subject is marked closed, but this payee last
//! collected on <date>`); nothing more is claimed. Such a subject projects
//! no next payment: the series line ends at `last <date>` (or, when it has
//! lapsed, `no booking since <date>` without a due date) and the JSON has
//! no `next_due`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::sync::Arc;

use chrono::NaiveDate;
use europenny_bank::{
    AmountKind, Answer, Cadence, Date, FindingsConfig, Initiator, PaymentState, Series,
    SeriesAssessment, Shortfall, Transaction, currency_minor_digits, normalize_iban,
};
use europenny_facts::matching::ref_tokens;
use europenny_facts::{
    Agreement, Cadence as VocabCadence, CardFact, EntryMark, FactBase, FactsError, FindingKind,
    IndexDiffers, IndexPicture, KeyDef, KeyKind, Level, Matter, Scope, SheetRef, Side, Status,
    SubjectCard, TypeReading, Value, Vocabulary, same_deadlines, within_rounding,
};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::Serialize;

use crate::context::{BankData, BankState, Ctx, display};
use crate::text::{
    edit_distance, fold, money, one_line, ref_in_text, same_party, shared_name_token, short,
    similar_party, timing,
};

/// Longest value shown in full on a fact line.
const VALUE_CHARS: usize = 80;
/// Longest estimate note shown.
const NOTE_CHARS: usize = 48;
/// Longest issue message shown.
const ISSUE_CHARS: usize = 140;
/// Most replaced values named on a fact line (`before: ...`).
const MAX_BEFORE: usize = 3;
/// Most linked series listed on a card.
const MAX_SERIES: usize = 5;
/// Characters a text card aims to stay within. Below it every fact is
/// shown; above it the least important facts are named only.
pub(crate) const CARD_BUDGET: usize = 1600;
/// Facts certain of their room when a card is over its budget: they are
/// placed before anything that can be cut.
const FIRST_FACTS: usize = 12;
/// Longest line of a fact outside the standard keys among them.
const FIRST_CHARS: usize = 60;
/// Indexed values that differ from a checked fact, shown before the
/// deadlines after the next ones.
const FEW_DIFFERS: usize = 2;
/// Disputed facts placed even before those, with their values.
const FIRST_DISPUTED: usize = 4;
/// A text another paper words in another way, in the answer for its key.
/// Longest text of another paper beside the value on a card.
const OTHER_TEXT_CHARS: usize = 40;
const READS_DIFFERENTLY: &str = "reads differently, same meaning?";
/// Names of facts left out (or on file, for an unknown `key`); the rest is
/// counted.
const MAX_NAMES: usize = 10;
/// Names kept before the first facts have their room.
const FEW_NAMES: usize = 3;
/// Names of indexed facts left out.
const MAX_INDEXED_NAMES: usize = 5;
/// Longest key name on such a line.
const NAME_CHARS: usize = 48;
/// Close keys answered with their values when `key` itself is not held.
const MAX_NEAR: usize = 5;
/// Deadlines shown before the facts beyond the first ones.
const FIRST_DEADLINES: usize = 3;
/// On a cut card: refs, sheets without a current fact and issues named.
const FEW_REFS: usize = 2;
const FEW_SHEETS: usize = 2;
const FEW_ISSUES: usize = 2;
/// Longest bank line on a cut card, and longest list of counterparties.
const BANK_LINE_CHARS: usize = 200;
const PARTIES_CHARS: usize = 80;
/// Most similar payees named when no series is linked.
const MAX_SIMILAR: usize = 2;
/// Most `differs` lines on a text card.
const MAX_CARD_DIFFERS: usize = 8;
/// Most deadline lines on a text card (sheet and index together).
const MAX_CARD_DEADLINES: usize = 8;
/// Most indexed facts on a text card.
const MAX_CARD_INDEXED: usize = 12;
/// Most `files` lines on a text card.
const MAX_CARD_FILES: usize = 8;
/// Longest `what` or action of a deadline on a card.
const DEADLINE_TEXT_CHARS: usize = 100;

/// What a text card shows: the sheet facts marked, and how many lines of
/// each other group; the rest is counted on a line.
#[derive(Debug, Clone)]
struct Shown {
    facts: Vec<bool>,
    /// The earlier values on fact lines (`before: ...`): the first part to
    /// give way, before any fact.
    before: bool,
    differs: usize,
    deadlines: usize,
    idx: usize,
    files: usize,
    /// Names of facts left out, and of indexed ones.
    names: usize,
    idx_names: usize,
    /// Linked bank series.
    series: usize,
    /// Everything around the facts is short: two refs, counts for lists.
    brief: bool,
}

/// What every rendering of one card shares: worked out once.
struct Parts {
    /// See [`CardView::fact_order`].
    order: Vec<(Rank, usize)>,
    /// See [`CardView::deadline_lines`].
    deadlines: Vec<(NaiveDate, String)>,
}

/// Longest summary line of a file on a card.
const FILE_SUMMARY_CHARS: usize = 80;
/// Longest `where` shown.
const WHERE_CHARS: usize = 40;

/// `<key> = <value> [indexed: <file>] (<other file> says <value>)`.
fn indexed_line(f: &europenny_facts::IndexedFact) -> String {
    let mut line = format!(
        "{} = {}{} {}",
        f.key,
        value_with_unit(&f.side.value, f.side.unit.as_deref()),
        level_tag(f.side.level, f.note.as_deref()),
        indexed_tag(&f.side.file, f.side.location.as_deref(), f.side.mark)
    );
    if let Some(sheet) = &f.sheet_unknown {
        let _ = write!(line, " (sheet {sheet} says unknown)");
    }
    for o in &f.others {
        let _ = write!(
            line,
            " ({} says {}{})",
            o.file,
            value_with_unit(&o.value, o.unit.as_deref()),
            level_tag(o.level, None)
        );
    }
    one_line(&line)
}

/// `[indexed: <file>, <where>, stale]`: where an indexed value comes from
/// and, when its entry is not current, that it is stale, gone or out of
/// scope.
pub(crate) fn indexed_tag(file: &str, location: Option<&str>, mark: EntryMark) -> String {
    let mut parts = vec![file.to_string()];
    if let Some(w) = location.filter(|w| !w.trim().is_empty()) {
        parts.push(short(w, WHERE_CHARS));
    }
    if mark != EntryMark::Current {
        parts.push(mark.as_str().to_string());
    }
    format!("[indexed: {}]", parts.join(", "))
}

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
    #[serde(skip)]
    pub per_document: bool,
}

impl CardDeadline {
    fn matter<'a>(&'a self, subject: Option<&'a str>) -> Matter<'a> {
        Matter {
            date: self.date,
            subject,
            what: &self.what,
            action: self.action.as_deref(),
            place: &self.sheet,
            per_document: self.per_document,
        }
    }
}

/// The latest change of a series' amount, in absolute minor units.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct AmountChange {
    pub from_minor: i64,
    pub to_minor: i64,
    pub on: String,
}

/// The first day of the window in which an amount change is still news:
/// the window the `amount_change` finding stays current in. `None` without
/// a date.
pub(crate) fn change_window_start(as_of: Option<Date>) -> Option<Date> {
    as_of.map(|d| d.add_days(-FindingsConfig::default().change_days))
}

/// What a series line shows, for cards and the `recurring` tool.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct SeriesView {
    pub series_id: String,
    pub counterparty: String,
    pub cadence: &'static str,
    /// Latest booked amount, signed.
    pub amount_minor: i64,
    pub amount_kind: &'static str,
    pub currency: String,
    /// The latest change of a fixed amount.
    pub change: Option<AmountChange>,
    pub class: &'static str,
    pub initiator: &'static str,
    pub last_date: String,
    /// The projected next booking; `None` on a closed subject, which
    /// expects nothing more.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_due: Option<String>,
    /// The next expected payment is missing: overdue past the grace the
    /// findings use, and every account it could be paid from has proven or
    /// exported data over its date.
    pub lapsed: bool,
    /// Set when the next expected payment is overdue but cannot be checked:
    /// why (an account's data ends before it, or a gap covers it).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_checked: Option<String>,
    /// Set when the next payment is not expected: why (the account closed,
    /// the person said so).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_expected: Option<String>,
}

impl SeriesView {
    /// The view of `s` as of `as_of`, for a series whose bookings are all
    /// there is: the data is assumed complete up to `as_of`, so a booking
    /// overdue past the grace is lapsed. For amounts and tests; the tools
    /// use [`SeriesView::of_with`].
    pub(crate) fn of(s: &Series, as_of: Option<Date>) -> SeriesView {
        let mut v = SeriesView::base(s, as_of);
        v.lapsed = as_of.is_some_and(|d| d > s.next_due.add_days(s.grace_days));
        v
    }

    /// The view of `s` as of `as_of` with its assessment (the one the
    /// findings read): the next payment is lapsed only when the assessment
    /// judges it missing; one that cannot be checked says why, one not
    /// expected says why. Without an assessment (a habit, or no date)
    /// nothing is claimed about the next payment.
    pub(crate) fn of_with(
        s: &Series,
        as_of: Option<Date>,
        judged: Option<&SeriesAssessment>,
    ) -> SeriesView {
        let mut v = SeriesView::base(s, as_of);
        let Some(next) = judged.and_then(SeriesAssessment::next) else {
            return v;
        };
        match next.state {
            PaymentState::Missing => v.lapsed = true,
            PaymentState::CannotBeChecked => {
                v.not_checked = next.shortfall.as_ref().map(Shortfall::phrase);
            }
            PaymentState::NotExpected => v.not_expected = next.note.clone(),
            PaymentState::Paid | PaymentState::Upcoming => {}
        }
        v
    }

    /// The view without any claim about the next payment.
    fn base(s: &Series, as_of: Option<Date>) -> SeriesView {
        let primaries: Vec<_> = s.primaries().collect();
        // A fixed amount is shown as last booked; a variable one as typical
        // (`~`), since no single booking stands for it.
        let amount_minor = match s.amount_kind {
            AmountKind::Fixed => primaries
                .last()
                .map_or(s.typical_amount_minor, |o| o.amount_minor),
            _ => s.typical_amount_minor,
        };
        // A change is shown while the amount_change finding is current;
        // after that it is history.
        let since = change_window_start(as_of);
        let change = if s.amount_kind == AmountKind::Fixed {
            primaries
                .windows(2)
                .rev()
                .find(|w| w[0].amount_minor != w[1].amount_minor)
                .filter(|w| since.is_none_or(|d| w[1].date >= d))
                .map(|w| AmountChange {
                    from_minor: w[0].amount_minor.saturating_abs(),
                    to_minor: w[1].amount_minor.saturating_abs(),
                    on: w[1].date.to_string(),
                })
        } else {
            None
        };
        SeriesView {
            series_id: s.id.clone(),
            counterparty: s.counterparty.clone(),
            cadence: s.cadence.as_str(),
            amount_minor,
            amount_kind: s.amount_kind.as_str(),
            currency: s.currency.clone(),
            change,
            class: s.class.as_str(),
            initiator: initiator_text(s.initiator),
            last_date: s.last_date.to_string(),
            next_due: Some(s.next_due.to_string()),
            lapsed: false,
            not_checked: None,
            not_expected: None,
        }
    }

    /// `<cadence> <amount> <cur>[ (changed ...)], <who>, last <d>, next <d>`
    /// or `..., <who>, no booking since <d> (was due <d>)`.
    pub(crate) fn render(&self, class: bool) -> String {
        let var = if self.amount_kind == "variable" {
            "~"
        } else {
            ""
        };
        let mut s = format!(
            "{} {var}{}",
            self.cadence,
            amount_text(self.amount_minor, &self.currency)
        );
        if let Some(c) = &self.change {
            let _ = write!(
                s,
                " (changed from {} to {} on {})",
                money(c.from_minor, &self.currency),
                amount_text(c.to_minor, &self.currency),
                c.on
            );
        }
        if class {
            let _ = write!(s, ", {}", self.class);
        }
        let _ = write!(s, ", {}, ", self.initiator);
        if self.lapsed
            && let Some(due) = &self.next_due
        {
            let _ = write!(s, "no booking since {} (was due {due})", self.last_date);
        } else if self.lapsed {
            let _ = write!(s, "no booking since {}", self.last_date);
        } else if let Some(why) = &self.not_expected {
            let _ = write!(s, "last {}, nothing more expected ({why})", self.last_date);
        } else if let Some(next) = &self.next_due {
            let _ = write!(s, "last {}, next {next}", self.last_date);
            if let Some(why) = &self.not_checked {
                let _ = write!(s, " (not checked: {why})");
            }
        } else {
            let _ = write!(s, "last {}", self.last_date);
        }
        s
    }

    /// The view without the projected next booking: a closed subject
    /// expects no more payments, so a lapsed series is not shown as a
    /// missed one either: `no booking since <date>` without a due date.
    pub(crate) fn without_projection(mut self) -> SeriesView {
        self.next_due = None;
        self
    }
}

/// How firmly a series is linked to the subject.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LinkStrength {
    /// Same party (name or IBAN): its amounts may be compared.
    Strong,
    /// Only a ref in the purpose of another payee: listed, never compared.
    Possible,
}

/// A recurring series shown on the card with its check.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct LinkedSeries {
    #[serde(flatten)]
    pub view: SeriesView,
    pub matched_by: String,
    pub link: LinkStrength,
    pub check: Check,
    /// A remark beside the check, for example that the subject is closed
    /// but the payee still books.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// True when every sheet of the subject that is not superseded is closed
/// (the schema's only ended status), and there is at least one.
fn subject_closed(card: &SubjectCard) -> bool {
    let mut live = card
        .sheets
        .iter()
        .filter(|s| s.status != Some(Status::Superseded))
        .peekable();
    live.peek().is_some() && live.all(|s| s.status == Some(Status::Closed))
}

/// The note for a strongly linked series that still books on a closed
/// subject, if that is the case.
fn closed_note(closed: bool, link: LinkStrength, view: &SeriesView) -> Option<String> {
    (closed && link == LinkStrength::Strong && !view.lapsed).then(|| {
        let who = if view.initiator == initiator_text(Initiator::Creditor) {
            "this payee last collected"
        } else {
            "this series was last booked"
        };
        format!(
            "note: the subject is marked closed, but {who} on {}",
            view.last_date
        )
    })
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
pub(crate) enum Check {
    /// One fact, or the sum of the compared facts, equals the latest booking.
    Agrees {
        keys: Vec<String>,
        booked_minor: i64,
        /// The amount on the card when it differs from the booked one by
        /// rounding only.
        #[serde(skip_serializing_if = "Option::is_none")]
        rounded_minor: Option<i64>,
        /// Why the agreeing fact is not settled: level, dispute, review.
        fact_flags: Vec<String>,
        /// Set when the link alone would not assign the series to this
        /// subject and the equal amount did, for example
        /// `2 subjects at this payee; assigned by equal amount`.
        #[serde(skip_serializing_if = "Option::is_none")]
        basis: Option<String>,
    },
    /// Only a competing value of a disputed fact equals it.
    AgreesWithCompeting {
        key: String,
        card_value_minor: i64,
        competing_value_minor: i64,
        sheet: String,
        booked_minor: i64,
    },
    /// A fact equals the amount before the latest change.
    BeforeChange {
        key: String,
        value_minor: i64,
        changed_on: String,
        booked_minor: i64,
        fact_flags: Vec<String>,
    },
    /// A fact equals an older booked amount.
    EarlierAmount {
        key: String,
        value_minor: i64,
        last_booked_on: String,
        booked_minor: i64,
        fact_flags: Vec<String>,
    },
    /// No fact equals the latest booking, and the link is unambiguous: by
    /// equal name or IBAN, with this subject the only candidate.
    Mismatch {
        facts: Vec<FactAmount>,
        booked_minor: i64,
        fact_flags: Vec<String>,
    },
    /// No fact equals the latest booking, but the link is not firm enough
    /// for a mismatch; `reason` says why. A lead to check, not a claim.
    Differs {
        facts: Vec<FactAmount>,
        booked_minor: i64,
        fact_flags: Vec<String>,
        reason: String,
    },
    /// Nothing compared, and why.
    NotCompared { reason: String },
}

/// A payment fact that no series was compared with, and why.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct UncheckedFact {
    pub key: String,
    pub reason: String,
}

/// The bank part of a card.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(crate) enum BankSection {
    /// No store: nothing imported yet.
    NoStore { path: String },
    /// The subject has no sheet: no counterparty or ref to link a series
    /// by, and index facts are not compared with the bank.
    NoSheet,
    /// The store exists but could not be read.
    Unavailable { error: String },
    /// Series linked to the subject and their checks.
    Checked {
        latest_booking: Option<String>,
        series: Vec<LinkedSeries>,
        /// Payment facts no series was compared with.
        unchecked_facts: Vec<UncheckedFact>,
        /// Payees of series not linked whose names share most words with a
        /// counterparty of the subject (only when no series is linked).
        similar_payees: Vec<String>,
        /// Subjects that series at this subject's payee belong to instead,
        /// by their refs (only when no series is linked).
        belongs_to: Vec<String>,
        /// Where the bank data ends and how many expected payments cannot
        /// be checked, when a linked series has one: the same line as the
        /// findings, the overview and the digest.
        #[serde(skip_serializing_if = "Option::is_none")]
        horizon: Option<String>,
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
    /// What index entries hold for the subject, under "checked beats
    /// indexed" (docs/INDEX.md).
    pub index: IndexPicture,
    /// What of the index could not be read (`index: not read: ...`); shown
    /// on the card, never cut.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub index_notes: Vec<String>,
    /// The vocabulary the card was read with; it decides which facts are payments.
    #[serde(skip)]
    pub vocab: Vocabulary,
}

/// A lower-level value that lost to a higher-level fact on the same key.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Overridden {
    pub key: String,
    #[serde(flatten)]
    pub side: Side,
}

/// A ref of another subject, as purpose tokens.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OtherRef {
    pub subject: String,
    pub tokens: Vec<String>,
}

/// Another subject as the cross-check needs it: its counterparties and IBAN
/// refs from sheets that are not superseded, and, when it has refs that can
/// appear in a purpose, its comparable payment facts.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct OtherSubject {
    pub subject: String,
    pub counterparties: Vec<String>,
    pub ibans: Vec<String>,
    /// Payment facts in minor units with their currency.
    pub payments: Vec<(i64, String)>,
}

/// A subject's card from the facts crate, the values its facts beat and
/// what the cross-check needs to know about the other subjects.
pub(crate) struct Resolved {
    pub card: SubjectCard,
    pub overridden: Vec<Overridden>,
    pub other_refs: Vec<OtherRef>,
    pub others: Vec<OtherSubject>,
    pub vocab: Vocabulary,
}

/// The bank as a card needs it.
pub(crate) enum BankInput {
    NoStore(String),
    Unavailable(String),
    /// The bookings and the store's answers (they decide which payments
    /// are expected).
    Open(Arc<BankData>, Vec<Answer>),
}

/// Read the store (from the cache when unchanged).
pub(crate) fn bank_input(ctx: &Ctx<'_>) -> BankInput {
    match ctx.bank() {
        Ok(BankState::Missing(p)) => BankInput::NoStore(display(&p)),
        Err(e) => BankInput::Unavailable(e),
        Ok(BankState::Open(bank)) => match bank.answers() {
            Ok(acks) => BankInput::Open(bank.data, acks),
            Err(e) => BankInput::Unavailable(e),
        },
    }
}

/// Build the card for `subject`: the sheets' card, what the index holds
/// for the subject and the bank cross-check. A subject that only index
/// entries name gets a card too. An unknown subject is an error naming the
/// closest keys; the bank is read only once the subject is known.
pub(crate) fn build(ctx: &Ctx<'_>, subject: &str, as_of: NaiveDate) -> Result<CardView, String> {
    // An index that cannot be read leaves the card to the sheets, and the
    // card says so.
    let view = crate::index::index_view(ctx);
    let fb = view.facts.clone()?;
    let index_subjects: Vec<String> = view
        .index
        .subjects()
        .into_iter()
        .map(str::to_string)
        .collect();
    let resolved = match index_only(&fb, &index_subjects, subject) {
        Some(key) => Resolved::empty(&key, &fb),
        None => resolve(&fb, subject, &index_subjects).map_err(|e| {
            if view.notes.is_empty() {
                e
            } else {
                format!("{e}\n{}", view.notes.join("\n"))
            }
        })?,
    };
    let picture = view.index.picture(
        &resolved.card.subject,
        (!resolved.card.sheets.is_empty()).then_some(&resolved.card),
        &resolved.vocab,
        |e| view.mark(e),
    );
    let mut card = assemble(resolved, picture, as_of, &bank_input(ctx));
    card.index_notes = view.notes;
    Ok(card)
}

/// The key of `subject` (any case) when no sheet names it and an index
/// entry does.
fn index_only(fb: &FactBase, index_subjects: &[String], subject: &str) -> Option<String> {
    let s = subject.trim().to_lowercase();
    let in_sheets = fb.subjects().iter().any(|x| x.subject.to_lowercase() == s)
        || fb
            .load_issues()
            .iter()
            .any(|f| f.subject.as_deref().is_some_and(|x| x.to_lowercase() == s));
    if in_sheets {
        return None;
    }
    index_subjects
        .iter()
        .find(|k| k.as_str() == subject.trim())
        .or_else(|| index_subjects.iter().find(|k| k.to_lowercase() == s))
        .cloned()
}

impl Resolved {
    /// A subject no sheet names: an empty card, filled by the index.
    fn empty(subject: &str, fb: &FactBase) -> Resolved {
        Resolved {
            card: SubjectCard {
                subject: subject.to_string(),
                subject_type: None,
                counterparties: Vec::new(),
                facts: Vec::new(),
                refs: Vec::new(),
                open_deadlines: Vec::new(),
                sheets: Vec::new(),
                conflicts: Vec::new(),
                issues: Vec::new(),
            },
            overridden: Vec::new(),
            other_refs: Vec::new(),
            others: Vec::new(),
            vocab: fb.vocabulary().clone(),
        }
    }
}

/// The facts crate's card for `subject` (any case) with the values its facts
/// beat, or an error that names the closest keys (of sheets and of the
/// index, `index_subjects`) or the load problems.
pub(crate) fn resolve(
    fb: &FactBase,
    subject: &str,
    index_subjects: &[String],
) -> Result<Resolved, String> {
    let subject = subject.trim();
    let mut keys: Vec<(String, Vec<String>)> = fb
        .subjects()
        .into_iter()
        .map(|s| (s.subject, s.counterparties))
        .collect();
    for k in index_subjects {
        if !keys.iter().any(|(x, _)| x == k) {
            keys.push((k.clone(), Vec::new()));
        }
    }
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
            let shown = one_line(subject);
            return Err(if near.is_empty() {
                format!("unknown subject `{shown}`; there are no subjects")
            } else {
                one_line(&format!(
                    "unknown subject `{shown}`; closest: {}",
                    near.join(", ")
                ))
            });
        }
        Err(FactsError::SubjectUnreadable { subject, issues }) => {
            let mut msg = format!("subject `{}` has no readable sheet:", one_line(&subject));
            for i in &issues {
                let line = format!("{}: {}", i.sheet, short(&i.message, ISSUE_CHARS));
                let _ = write!(msg, "\n  {}", one_line(&line));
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
    let other_refs: Vec<OtherRef> = fb
        .sheets()
        .iter()
        .filter(|s| s.subject != key)
        .flat_map(|s| {
            s.refs.values().filter_map(|v| {
                purpose_ref(v).map(|tokens| OtherRef {
                    subject: s.subject.clone(),
                    tokens,
                })
            })
        })
        .collect();
    let others = other_subjects(fb, &key, &other_refs);
    Ok(Resolved {
        card,
        overridden,
        other_refs,
        others,
        vocab: fb.vocabulary().clone(),
    })
}

/// The subjects other than `key` that have a sheet that is not superseded.
fn other_subjects(fb: &FactBase, key: &str, other_refs: &[OtherRef]) -> Vec<OtherSubject> {
    let mut by_subject: BTreeMap<&str, OtherSubject> = BTreeMap::new();
    for s in fb.sheets() {
        if s.subject == key || s.status == Some(Status::Superseded) {
            continue;
        }
        let o = by_subject
            .entry(s.subject.as_str())
            .or_insert_with(|| OtherSubject {
                subject: s.subject.clone(),
                ..OtherSubject::default()
            });
        if !s.counterparty.trim().is_empty() && !o.counterparties.contains(&s.counterparty) {
            o.counterparties.push(s.counterparty.clone());
        }
        for v in s.refs.values() {
            if let Some(i) = iban_like(v)
                && !o.ibans.contains(&i)
            {
                o.ibans.push(i);
            }
        }
    }
    // Payment facts only where a purpose may carry the subject's refs.
    for o in by_subject.values_mut() {
        if !other_refs.iter().any(|r| r.subject == o.subject) {
            continue;
        }
        if let Ok(card) = fb.card(&o.subject) {
            o.payments = payment_facts(&card.facts, fb.vocabulary())
                .into_iter()
                .filter_map(|p| p.minor.ok().map(|m| (m, p.currency)))
                .collect();
        }
    }
    by_subject.into_values().collect()
}

/// Add timing to the deadlines, the index picture and the bank cross-check
/// to a card.
pub(crate) fn assemble(
    resolved: Resolved,
    index: IndexPicture,
    as_of: NaiveDate,
    bank: &BankInput,
) -> CardView {
    let Resolved {
        card,
        overridden,
        other_refs,
        others,
        vocab,
    } = resolved;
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
                per_document: d.per_document,
            }
        })
        .collect();
    let bank = match bank {
        _ if card.sheets.is_empty() => BankSection::NoSheet,
        BankInput::NoStore(path) => BankSection::NoStore { path: path.clone() },
        BankInput::Unavailable(error) => BankSection::Unavailable {
            error: error.clone(),
        },
        BankInput::Open(data, acks) => {
            cross_check(&card, &other_refs, &others, data, acks, as_of, &vocab)
        }
    };
    CardView {
        as_of,
        card,
        deadlines,
        overridden,
        bank,
        index,
        index_notes: Vec::new(),
        vocab,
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

pub(crate) fn initiator_text(i: Initiator) -> &'static str {
    match i {
        Initiator::User => "sent by the person",
        Initiator::Creditor => "collected by the payee",
        Initiator::Incoming => "incoming",
        Initiator::Unknown => "initiator unknown",
    }
}

/// A normalized IBAN when `s` looks like one: two letters, two digits, then
/// letters and digits, 15 to 34 characters in all.
pub(crate) fn iban_like(s: &str) -> Option<String> {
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
pub(crate) fn purpose_ref(s: &str) -> Option<Vec<String>> {
    ref_tokens(s).filter(|_| iban_like(s).is_none())
}

/// A series linked to the subject.
pub(crate) struct Link<'a> {
    pub series: &'a Series,
    pub how: String,
    pub strength: LinkStrength,
    /// The purpose carries a ref of this subject.
    pub own_ref: bool,
    /// Linked by refs in the purpose only; the payee name differs.
    pub by_refs: bool,
    /// Other subjects whose refs the latest purpose carries as well.
    pub ref_subjects: Vec<String>,
}

/// The links of a subject and the subjects that series at its payee
/// belong to instead (their purpose carries only the other subject's ref).
pub(crate) struct Linking<'a> {
    pub links: Vec<Link<'a>>,
    pub elsewhere: BTreeSet<String>,
}

/// Bookings whose purposes must all carry a ref for a consistent ref link:
/// the last three, or all when there are fewer.
const RECENT_PURPOSES: usize = 3;

/// A ref of the subject that may appear in purpose texts.
struct PurposeRef<'a> {
    key: &'a str,
    tokens: Vec<String>,
}

/// Purpose texts of a series' bookings, latest last.
fn purposes<'t>(s: &Series, by_id: &HashMap<&str, &'t Transaction>) -> Vec<&'t str> {
    s.primaries()
        .filter_map(|o| by_id.get(o.transaction_id.as_str()))
        .map(|t| t.purpose.as_deref().unwrap_or_default())
        .collect()
}

/// The other subjects whose refs `purpose` carries, leaving out refs equal
/// to one of this subject's.
fn ref_subjects(purpose: &str, own: &[PurposeRef<'_>], other_refs: &[OtherRef]) -> Vec<String> {
    let found: BTreeSet<String> = other_refs
        .iter()
        .filter(|o| !own.iter().any(|p| p.tokens == o.tokens))
        .filter(|o| ref_in_text(purpose, &o.tokens))
        .map(|o| o.subject.clone())
        .collect();
    found.into_iter().collect()
}

/// The series that belong to the subject, with how they matched (see the
/// module docs). Series that carry only another subject's ref are left out
/// and their subjects named.
pub(crate) fn link_series<'a>(
    card: &SubjectCard,
    other_refs: &[OtherRef],
    series: &'a [Series],
    txns: &[Transaction],
) -> Linking<'a> {
    let ibans: Vec<(&str, String)> = card
        .refs
        .iter()
        .filter_map(|r| iban_like(&r.value).map(|i| (r.key.as_str(), i)))
        .collect();
    let mut in_purpose: Vec<PurposeRef<'_>> = Vec::new();
    for r in &card.refs {
        let Some(t) = purpose_ref(&r.value) else {
            continue;
        };
        // The same value under two keys is one ref.
        if in_purpose.iter().any(|p| p.tokens == t) {
            continue;
        }
        in_purpose.push(PurposeRef {
            key: r.key.as_str(),
            tokens: t,
        });
    }
    let by_id: HashMap<&str, &Transaction> = txns.iter().map(|t| (t.id.as_str(), t)).collect();
    let mut out = Vec::new();
    let mut elsewhere = BTreeSet::new();
    let mut ref_only: Vec<(&'a Series, Vec<&str>)> = Vec::new();
    for s in series {
        let identity = if card
            .counterparties
            .iter()
            .any(|c| same_party(c, &s.counterparty))
        {
            Some("name".to_string())
        } else {
            ibans
                .iter()
                .find(|(_, i)| s.iban.as_deref() == Some(i.as_str()))
                .map(|(k, _)| format!("ref {k} = IBAN"))
        };
        let all = purposes(s, &by_id);
        let latest = all.last().copied().unwrap_or_default();
        let own = in_purpose
            .iter()
            .find(|p| ref_in_text(latest, &p.tokens))
            .map(|p| p.key);
        let Some(id) = identity else {
            if own.is_some() {
                ref_only.push((s, all));
            }
            continue;
        };
        let foreign = ref_subjects(latest, &in_purpose, other_refs);
        let (how, own_ref) = match own {
            Some(k) => (format!("{id}, ref {k} in purpose"), true),
            None if !foreign.is_empty() => {
                elsewhere.extend(foreign);
                continue;
            }
            None => (id, false),
        };
        out.push(Link {
            series: s,
            how,
            strength: LinkStrength::Strong,
            own_ref,
            by_refs: false,
            ref_subjects: if own_ref { foreign } else { Vec::new() },
        });
    }
    // Series at a payee with another name, linked only by refs in the
    // purpose: strong when the refs are there consistently and something
    // else confirms it.
    for (s, all) in ref_only {
        let recent = &all[all.len().saturating_sub(RECENT_PURPOSES)..];
        let consistent: Vec<&PurposeRef<'_>> = in_purpose
            .iter()
            .filter(|p| !recent.is_empty() && recent.iter().all(|pt| ref_in_text(pt, &p.tokens)))
            .collect();
        let shared_name = card
            .counterparties
            .iter()
            .any(|c| shared_name_token(c, &s.counterparty).is_some());
        let strong = !consistent.is_empty() && (consistent.len() >= 2 || shared_name);
        let latest = all.last().copied().unwrap_or_default();
        let foreign = ref_subjects(latest, &in_purpose, other_refs);
        let link = if strong {
            let keys: Vec<&str> = consistent.iter().map(|p| p.key).collect();
            let word = if keys.len() > 1 { "refs" } else { "ref" };
            Link {
                series: s,
                how: format!("{word} {} in purpose", keys.join(", ")),
                strength: LinkStrength::Strong,
                own_ref: true,
                by_refs: true,
                ref_subjects: foreign,
            }
        } else {
            let key = in_purpose
                .iter()
                .find(|p| ref_in_text(latest, &p.tokens))
                .map_or("?", |p| p.key);
            Link {
                series: s,
                how: format!("ref {key} in purpose"),
                strength: LinkStrength::Possible,
                own_ref: true,
                by_refs: true,
                ref_subjects: foreign,
            }
        };
        out.push(link);
    }
    // Keep the detection's order.
    out.sort_by_key(|l| series.iter().position(|s| std::ptr::eq(s, l.series)));
    Linking {
        links: out,
        elsewhere,
    }
}

/// Words that name a recurring payment on their own.
const PAYMENT_WORDS: &[&str] = &[
    "rate",
    "premium",
    "rent",
    "rental",
    "instalment",
    "installment",
    "advance",
    "subscription",
];
/// German recurring-payment nouns; they also count at the end of a compound
/// key (`kaltmiete`, `leasingrate`, `monatsbeitrag`). Folded.
const PAYMENT_STEMS: &[&str] = &["miete", "rate", "beitrag", "praemie", "abschlag"];
/// Words that name a payment but not that it recurs (`fee`, `charge`,
/// `gebuehr`): a key with one of them counts only with a cadence word
/// (`monthly_fee`, `jahresgebuehr`).
const ONE_OFF_WORDS: &[&str] = &[
    "deposit",
    "down",
    "balance",
    "residual",
    "total",
    "sum",
    "refund",
    "interest",
    "one",
    "once",
    "final",
    "kaution",
    "claim",
    "claims",
    "credit",
    "settlement",
    "nachzahlung",
    "guthaben",
];

/// True when a key holds a date (`2026-09-12`, `2026_09`, `12.09.2026`,
/// `20260912`): such a fact is about one period, never a recurring amount.
fn key_has_date(key: &str) -> bool {
    let parts: Vec<&str> = key
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    let year = |t: &str| t.len() == 4 && t.parse::<u32>().is_ok_and(|y| (1900..=2100).contains(&y));
    let month = |t: &str| {
        (1..=2).contains(&t.len()) && t.parse::<u32>().is_ok_and(|m| (1..=12).contains(&m))
    };
    let compact = |t: &str| {
        t.len() == 8 && t.chars().all(|c| c.is_ascii_digit()) && year(&t[..4]) && month(&t[4..6])
    };
    parts.iter().any(|t| compact(t))
        || parts
            .windows(2)
            .any(|w| (year(w[0]) && month(w[1])) || (month(w[0]) && year(w[1])))
}

/// Lowercase, folded tokens of a key or note.
fn word_tokens(s: &str) -> Vec<String> {
    fold(s)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

fn is_payment_word(t: &str) -> bool {
    PAYMENT_WORDS.contains(&t) || PAYMENT_STEMS.iter().any(|s| t.ends_with(s))
}

/// The cadence a key or note names, if any.
fn cadence_hint(words: &[String]) -> Option<Cadence> {
    words.iter().find_map(|t| {
        let t = t.as_str();
        if t.starts_with("halbjahr") || t == "semiannual" || t == "halbjaehrlich" {
            Some(Cadence::HalfYearly)
        } else if matches!(t, "weekly" | "week" | "woechentlich") || t.starts_with("wochen") {
            Some(Cadence::Weekly)
        } else if matches!(t, "monthly" | "month" | "monat" | "monatlich" | "pm")
            || t.starts_with("monats")
        {
            Some(Cadence::Monthly)
        } else if matches!(t, "quarterly" | "quarter" | "quartal" | "quartalsweise")
            || t.starts_with("quartals")
        {
            Some(Cadence::Quarterly)
        } else if matches!(
            t,
            "yearly" | "annual" | "annually" | "year" | "jahr" | "jaehrlich" | "pa"
        ) || t.starts_with("jahres")
        {
            Some(Cadence::Yearly)
        } else {
            None
        }
    })
}

fn says_net(words: &[String]) -> bool {
    words
        .iter()
        .any(|t| t == "net" || t == "netto" || t.starts_with("netto"))
}

fn currency_of(unit: &str) -> Option<String> {
    let u = unit.trim();
    if u == "€" {
        return Some("EUR".to_string());
    }
    (u.len() == 3 && u.chars().all(|c| c.is_ascii_alphabetic())).then(|| u.to_ascii_uppercase())
}

/// The digits of one unit of `currency`; two when it is not in the table.
fn digits(currency: &str) -> u32 {
    u32::from(currency_minor_digits(currency).unwrap_or(2))
}

/// Absolute minor units of an exact decimal with no more non-zero decimals
/// than `currency` has.
pub(crate) fn to_minor(d: &Decimal, currency: &str) -> Option<i64> {
    let m = d.checked_mul(Decimal::from(10_i64.pow(digits(currency))))?;
    if !m.fract().is_zero() {
        return None;
    }
    m.to_i64().map(i64::saturating_abs)
}

/// A fact that looks like a regular payment.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PaymentFact {
    pub key: String,
    /// Minor units, or why the value cannot be compared.
    pub minor: Result<i64, &'static str>,
    pub currency: String,
    pub cadence: Option<Cadence>,
    /// The key or note says net.
    pub net: bool,
    /// Competing values of a disputed fact, with their sheets.
    pub competing: Vec<(i64, String)>,
    /// Tags of a fact that is not settled: `[user]`, `[est]`,
    /// `DISPUTED vs ...`, `UNREVIEWED`.
    pub flags: Vec<String>,
}

fn fact_flags(f: &CardFact) -> Vec<String> {
    let mut flags = Vec::new();
    match f.level {
        Level::Document => {}
        Level::User => flags.push("[user]".to_string()),
        Level::Estimate => flags.push("[est]".to_string()),
        _ => flags.push("[level?]".to_string()),
    }
    if f.disputed {
        let vs: Vec<String> = f
            .competing
            .iter()
            .map(|c| value_with_unit(&c.value, None))
            .collect();
        flags.push(format!("DISPUTED vs {}", vs.join(", ")));
    }
    if !f.reviewed {
        flags.push("UNREVIEWED".to_string());
    }
    flags
}

/// The regular cadences a series can be compared in.
fn bank_cadence(c: VocabCadence) -> Option<Cadence> {
    match c {
        VocabCadence::Monthly => Some(Cadence::Monthly),
        VocabCadence::Quarterly => Some(Cadence::Quarterly),
        VocabCadence::Yearly => Some(Cadence::Yearly),
        _ => None,
    }
}

/// How the vocabulary classifies a key for the cross-check: `Some(cadence)`
/// for a money key with a recurring cadence, `None` for any other known key,
/// and no answer (outer `None`) for a key it does not know.
fn vocab_payment(vocab: &Vocabulary, key: &str) -> Option<Option<(Cadence, bool)>> {
    let canonical = vocab.canonical_key(key, None);
    let def = vocab.key(&canonical)?;
    let cadence = def.cadence.filter(|_| def.kind == KeyKind::Money);
    let cadence = cadence.and_then(bank_cadence);
    Some(cadence.map(|c| (c, canonical.ends_with("_net"))))
}

/// The card's facts that look like regular payments (see the module docs).
/// A key the vocabulary knows counts when it is money with a monthly,
/// quarterly or yearly cadence; other keys go by the word rules.
pub(crate) fn payment_facts(facts: &[CardFact], vocab: &Vocabulary) -> Vec<PaymentFact> {
    facts
        .iter()
        .filter_map(|f| {
            let Value::Number(d) = &f.value else {
                return None;
            };
            // The paper may name the period: `449.80 EUR/month`.
            let unit = f.unit.as_deref()?;
            let named = europenny_facts::unit_currency(unit);
            let (currency, unit_cadence) = match named {
                Some((c, period)) => (c, period.and_then(bank_cadence)),
                None => (currency_of(unit)?, None),
            };
            let key_words = word_tokens(&f.key);
            let note_words = f.note.as_deref().map(word_tokens).unwrap_or_default();
            let (key_cadence, key_net) = match vocab_payment(vocab, &f.key) {
                Some(None) => return None,
                Some(Some((c, net))) => (Some(c), net),
                None => {
                    if key_has_date(&f.key)
                        || key_words
                            .iter()
                            .any(|t| ONE_OFF_WORDS.contains(&t.as_str()))
                    {
                        return None;
                    }
                    let c = cadence_hint(&key_words);
                    if !key_words.iter().any(|t| is_payment_word(t)) && c.is_none() {
                        return None;
                    }
                    (c, says_net(&key_words))
                }
            };
            let minor = match to_minor(d, &currency) {
                // `monthly_x` in `EUR/year`: which of them holds is not ours to say.
                _ if key_cadence.zip(unit_cadence).is_some_and(|(k, u)| k != u) => {
                    Err("names one period in the key and another in the unit")
                }
                None if digits(&currency) == 2 => Err("has more than two decimals"),
                None => Err("has more decimals than its currency"),
                Some(0) => Err("is zero"),
                Some(m) => Ok(m),
            };
            let competing = f
                .competing
                .iter()
                .filter_map(|c| match &c.value {
                    Value::Number(cd) => to_minor(cd, &currency).map(|m| (m, c.sheet.clone())),
                    _ => None,
                })
                .collect();
            Some(PaymentFact {
                key: f.key.clone(),
                minor,
                currency,
                cadence: key_cadence
                    .or(unit_cadence)
                    .or_else(|| cadence_hint(&note_words)),
                net: key_net || says_net(&note_words),
                competing,
                flags: fact_flags(f),
            })
        })
        .collect()
}

/// Why `f` cannot be compared with `s`, if it cannot.
fn unlike(f: &PaymentFact, s: &Series) -> Option<String> {
    if let Err(why) = f.minor {
        return Some(format!("{} {why}", f.key));
    }
    if f.currency != s.currency {
        return Some(format!(
            "{} is in {}, the series in {}",
            f.key, f.currency, s.currency
        ));
    }
    if f.net {
        return Some(format!("{} is net, bookings are gross", f.key));
    }
    match f.cadence {
        Some(c) if c != s.cadence => Some(format!(
            "{} is {}, the series {}",
            f.key,
            c.as_str(),
            s.cadence.as_str()
        )),
        _ => None,
    }
}

/// How firmly a compared series belongs to this subject: what an unequal
/// amount may be called.
enum Firmness {
    /// By equal name or IBAN, the only candidate subject: `MISMATCH`.
    Sole,
    /// By equal name or IBAN, but other subjects at the payee too (their
    /// keys): only an equal amount assigns it.
    Shared(Vec<String>),
    /// By refs in the purpose of a payee with another name: `differs`.
    RefsOnly,
}

/// How one linked series is treated.
enum Plan {
    Compare(Firmness),
    /// The purpose carries refs of these other subjects too.
    Combined(Vec<String>),
    Skip(String),
}

/// Why a ref-only link cannot carry a mismatch.
const REFS_ONLY_REASON: &str =
    "linked by refs only, payee name differs - check whether this series is this contract";

/// Keys of subjects, at most three, then `...`.
fn subject_list(keys: &[String]) -> String {
    let mut shown: Vec<&str> = keys.iter().take(3).map(String::as_str).collect();
    if keys.len() > 3 {
        shown.push("...");
    }
    shown.join(", ")
}

/// The other subjects that could own a series linked by name or IBAN: not
/// superseded, with the same party as counterparty or the series IBAN as a
/// ref.
fn candidate_subjects(s: &Series, others: &[OtherSubject]) -> Vec<String> {
    others
        .iter()
        .filter(|o| {
            o.counterparties
                .iter()
                .any(|c| same_party(c, &s.counterparty))
                || s.iban
                    .as_deref()
                    .is_some_and(|i| o.ibans.iter().any(|x| x == i))
        })
        .map(|o| o.subject.clone())
        .collect()
}

/// The text for one booking that carries refs of several subjects, with the
/// sum note when each subject has exactly one payment fact and they add up.
fn combined_text(
    subject: &str,
    own: &[PaymentFact],
    subs: &[String],
    others: &[OtherSubject],
    view: &SeriesView,
) -> String {
    let mut keys: Vec<String> = subs.to_vec();
    keys.push(subject.to_string());
    keys.sort();
    let booked = view.amount_minor.saturating_abs();
    let mut s = format!(
        "this series carries refs of {} subjects ({}), not compared individually; booked {}",
        keys.len(),
        subject_list(&keys),
        amount_text(booked, &view.currency)
    );
    let one = |p: &[(i64, String)]| match p {
        [(m, c)] if *c == view.currency => Some(*m),
        _ => None,
    };
    let own: Vec<(i64, String)> = own
        .iter()
        .filter_map(|f| f.minor.ok().map(|m| (m, f.currency.clone())))
        .collect();
    let mut sum = one(&own);
    for k in subs {
        let part = others
            .iter()
            .find(|o| &o.subject == k)
            .and_then(|o| one(&o.payments));
        sum = sum.zip(part).map(|(a, b)| a.saturating_add(b));
    }
    if sum == Some(booked) {
        s.push_str("; equals the sum of their payment facts");
    }
    s
}

/// Link, plan and compare: the bank section of a card.
fn cross_check(
    card: &SubjectCard,
    other_refs: &[OtherRef],
    others: &[OtherSubject],
    data: &BankData,
    acks: &[Answer],
    as_of: NaiveDate,
    vocab: &Vocabulary,
) -> BankSection {
    let detection = data.detection();
    let Linking { links, elsewhere } = link_series(card, other_refs, &detection.series, &data.txns);
    let facts = payment_facts(&card.facts, vocab);
    let as_of_date = Date::parse_iso(&as_of.to_string()).ok();
    // The assessment the findings read: a series lapses only when its
    // next payment is judged missing there.
    let assessment = as_of_date.map(|d| data.assessment(d, acks));
    let judged = |s: &Series| assessment.as_ref().and_then(|a| a.series(&s.id));
    let closed = subject_closed(card);
    let latest_booking = data.latest_booking().map(|d| d.to_string());
    if links.is_empty() && !elsewhere.is_empty() {
        let owners: Vec<String> = elsewhere.into_iter().collect();
        let reason = format!(
            "the series at this payee belongs to {}",
            subject_list(&owners)
        );
        return BankSection::Checked {
            latest_booking,
            series: Vec::new(),
            unchecked_facts: facts
                .iter()
                .map(|f| UncheckedFact {
                    key: f.key.clone(),
                    reason: reason.clone(),
                })
                .collect(),
            similar_payees: Vec::new(),
            belongs_to: owners,
            horizon: None,
        };
    }
    if links.is_empty() {
        let similar: BTreeSet<String> = detection
            .series
            .iter()
            .filter(|s| {
                card.counterparties
                    .iter()
                    .any(|c| similar_party(c, &s.counterparty))
            })
            .map(|s| s.counterparty.clone())
            .collect();
        return BankSection::Checked {
            latest_booking,
            series: Vec::new(),
            unchecked_facts: facts
                .iter()
                .map(|f| UncheckedFact {
                    key: f.key.clone(),
                    reason: "no linked series".to_string(),
                })
                .collect(),
            similar_payees: similar.into_iter().take(MAX_SIMILAR).collect(),
            belongs_to: Vec::new(),
            horizon: None,
        };
    }

    let decided = links
        .iter()
        .any(|l| l.strength == LinkStrength::Strong && l.own_ref);
    // Without a deciding ref: the strong series some payment fact could be
    // compared with. More than one means the facts cannot be assigned.
    let candidates: Vec<&Series> = if decided {
        Vec::new()
    } else {
        links
            .iter()
            .filter(|l| l.strength == LinkStrength::Strong)
            .map(|l| l.series)
            .filter(|s| {
                s.amount_kind == AmountKind::Fixed && facts.iter().any(|f| unlike(f, s).is_none())
            })
            .collect()
    };
    let ambiguous = candidates.len() > 1;
    let mut reasons: BTreeMap<String, String> = BTreeMap::new();
    let mut compared: BTreeSet<String> = BTreeSet::new();
    let mut series = Vec::new();
    for l in &links {
        let s = l.series;
        let view = SeriesView::of_with(s, as_of_date, judged(s));
        let view = if closed {
            view.without_projection()
        } else {
            view
        };
        let plan = match l.strength {
            LinkStrength::Possible => {
                Plan::Skip(format!("possible match by {}, not compared", l.how))
            }
            LinkStrength::Strong if !l.ref_subjects.is_empty() => {
                Plan::Combined(l.ref_subjects.clone())
            }
            LinkStrength::Strong if decided && !l.own_ref => {
                Plan::Skip("no ref of this subject in the purpose, not compared".to_string())
            }
            LinkStrength::Strong if ambiguous && candidates.iter().any(|c| c.id == s.id) => {
                let same_payee = candidates
                    .iter()
                    .all(|c| same_party(&c.counterparty, &s.counterparty));
                let at = if same_payee {
                    "at this payee"
                } else {
                    "match this subject"
                };
                Plan::Skip(format!("{} series {at}, not compared", candidates.len()))
            }
            LinkStrength::Strong if l.by_refs => Plan::Compare(Firmness::RefsOnly),
            LinkStrength::Strong => {
                let subs = if l.own_ref {
                    Vec::new()
                } else {
                    candidate_subjects(s, others)
                };
                if subs.is_empty() {
                    Plan::Compare(Firmness::Sole)
                } else {
                    Plan::Compare(Firmness::Shared(subs))
                }
            }
        };
        let check = match plan {
            Plan::Combined(subs) => {
                let reason = combined_text(&card.subject, &facts, &subs, others, &view);
                for f in &facts {
                    reasons
                        .entry(f.key.clone())
                        .or_insert_with(|| "one booking carries refs of several subjects".into());
                }
                Check::NotCompared { reason }
            }
            Plan::Compare(firm) => {
                let mut tried_reasons = BTreeMap::new();
                let mut tried = BTreeSet::new();
                let check = evaluate(
                    s,
                    &view,
                    &facts,
                    change_window_start(as_of_date),
                    &mut tried_reasons,
                    &mut tried,
                );
                let (check, keep) = settle(check, &firm, &card.subject, &view);
                for (k, v) in tried_reasons {
                    reasons.entry(k).or_insert(v);
                }
                if keep {
                    compared.extend(tried);
                } else if let Check::NotCompared { reason } = &check {
                    for f in &facts {
                        // The series line names the subjects; the fact
                        // line keeps the reason short.
                        let why = reason.split(", not compared").next().unwrap_or(reason);
                        let why = why.split(" (").next().unwrap_or(why);
                        reasons
                            .entry(f.key.clone())
                            .or_insert_with(|| why.to_string());
                    }
                }
                check
            }
            Plan::Skip(reason) => {
                for f in &facts {
                    let mut why = reason.trim_end_matches(", not compared").to_string();
                    if ambiguous
                        && f.minor.is_ok_and(|m| {
                            candidates
                                .iter()
                                .filter(|c| c.currency == f.currency)
                                .any(|c| SeriesView::of(c, None).amount_minor.saturating_abs() == m)
                        })
                        && let Ok(m) = f.minor
                    {
                        let _ = write!(why, "; one of them books {}", amount_text(m, &f.currency));
                    }
                    reasons.entry(f.key.clone()).or_insert(why);
                }
                Check::NotCompared { reason }
            }
        };
        let note = closed_note(closed, l.strength, &view);
        series.push(LinkedSeries {
            view,
            matched_by: l.how.clone(),
            link: l.strength,
            check,
            note,
        });
    }
    let unchecked_facts = facts
        .iter()
        .filter(|f| !compared.contains(&f.key))
        .map(|f| UncheckedFact {
            key: f.key.clone(),
            reason: reasons
                .get(&f.key)
                .cloned()
                .unwrap_or_else(|| "no comparable series".to_string()),
        })
        .collect();
    let horizon = series
        .iter()
        .any(|l| l.view.not_checked.is_some())
        .then(|| assessment.as_ref().and_then(|a| a.horizon.line()))
        .flatten();
    BankSection::Checked {
        latest_booking,
        series,
        unchecked_facts,
        similar_payees: Vec::new(),
        belongs_to: Vec::new(),
        horizon,
    }
}

/// What a comparison may say given how firmly the series belongs to the
/// subject: an equal amount stands on any link; an unequal one is a
/// mismatch only on a sole link by name or IBAN. Returns the check and
/// whether the facts count as compared.
fn settle(check: Check, firm: &Firmness, subject: &str, view: &SeriesView) -> (Check, bool) {
    let booked = view.amount_minor.saturating_abs();
    match (firm, check) {
        (_, c @ Check::NotCompared { .. }) => (c, false),
        (Firmness::Sole, c) => (c, true),
        (
            Firmness::Shared(subs),
            Check::Agrees {
                keys,
                booked_minor,
                fact_flags,
                rounded_minor: None,
                ..
            },
        ) => (
            Check::Agrees {
                keys,
                booked_minor,
                rounded_minor: None,
                fact_flags,
                basis: Some(format!(
                    "{} subjects at this payee; assigned by equal amount",
                    subs.len() + 1
                )),
            },
            true,
        ),
        (Firmness::Shared(subs), _) => {
            let mut keys = subs.clone();
            keys.push(subject.to_string());
            keys.sort();
            (
                Check::NotCompared {
                    reason: format!(
                        "{} subjects at this payee ({}), not compared; booked {}",
                        keys.len(),
                        subject_list(&keys),
                        amount_text(booked, &view.currency)
                    ),
                },
                false,
            )
        }
        (Firmness::RefsOnly, c @ (Check::Agrees { .. } | Check::AgreesWithCompeting { .. })) => {
            (c, true)
        }
        (Firmness::RefsOnly, c) => {
            let (facts, fact_flags) = match c {
                Check::Mismatch {
                    facts, fact_flags, ..
                } => (facts, fact_flags),
                Check::BeforeChange {
                    key,
                    value_minor,
                    fact_flags,
                    ..
                }
                | Check::EarlierAmount {
                    key,
                    value_minor,
                    fact_flags,
                    ..
                } => (vec![FactAmount { key, value_minor }], fact_flags),
                _ => (Vec::new(), Vec::new()),
            };
            (
                Check::Differs {
                    facts,
                    booked_minor: booked,
                    fact_flags,
                    reason: REFS_ONLY_REASON.to_string(),
                },
                true,
            )
        }
    }
}

/// Compare one strongly linked series with the payment facts.
/// `since` starts the window in which older amounts are still news; a fact
/// equal to an amount booked only before it is a plain mismatch.
fn evaluate(
    s: &Series,
    view: &SeriesView,
    facts: &[PaymentFact],
    since: Option<Date>,
    reasons: &mut BTreeMap<String, String>,
    compared: &mut BTreeSet<String>,
) -> Check {
    if facts.is_empty() {
        return Check::NotCompared {
            reason: "no payment fact recognised for comparison".to_string(),
        };
    }
    if s.amount_kind == AmountKind::Variable {
        for f in facts {
            reasons
                .entry(f.key.clone())
                .or_insert_with(|| "the series amount varies".to_string());
        }
        return Check::NotCompared {
            reason: "variable amount; not compared".to_string(),
        };
    }
    let mut applicable: Vec<(&PaymentFact, i64)> = Vec::new();
    let mut why_not: Vec<String> = Vec::new();
    for f in facts {
        match (unlike(f, s), f.minor) {
            (None, Ok(m)) => applicable.push((f, m)),
            (Some(why), _) => {
                let short_why = why.trim_start_matches(&f.key).trim().to_string();
                reasons.entry(f.key.clone()).or_insert(short_why);
                why_not.push(why);
            }
            (None, Err(_)) => {}
        }
    }
    if applicable.is_empty() {
        return Check::NotCompared {
            reason: format!("not compared: {}", why_not.join("; ")),
        };
    }
    compared.extend(applicable.iter().map(|(f, _)| f.key.clone()));
    compare(&applicable, s, view, since)
}

fn compare(
    facts: &[(&PaymentFact, i64)],
    s: &Series,
    view: &SeriesView,
    since: Option<Date>,
) -> Check {
    let booked = view.amount_minor.saturating_abs();
    if let Some((f, _)) = facts.iter().find(|(_, m)| *m == booked) {
        return Check::Agrees {
            keys: vec![f.key.clone()],
            booked_minor: booked,
            rounded_minor: None,
            fact_flags: f.flags.clone(),
            basis: None,
        };
    }
    for (f, m) in facts {
        if let Some((c, sheet)) = f.competing.iter().find(|(c, _)| *c == booked) {
            return Check::AgreesWithCompeting {
                key: f.key.clone(),
                card_value_minor: *m,
                competing_value_minor: *c,
                sheet: sheet.clone(),
                booked_minor: booked,
            };
        }
    }
    let sum = facts
        .iter()
        .map(|(_, m)| *m)
        .fold(0i64, i64::saturating_add);
    // The same rounding as between two papers: a rate of 271.31 on the
    // letter and 271.30 at the bank is one rate.
    let decimal = |m: i64| Decimal::new(m, digits(&s.currency));
    let near = |m: i64| within_rounding(&decimal(m), &decimal(booked));
    let single = facts.iter().find(|(_, m)| sum != booked && near(*m));
    if let Some((f, m)) = single {
        return Check::Agrees {
            keys: vec![f.key.clone()],
            booked_minor: booked,
            rounded_minor: Some(*m),
            fact_flags: f.flags.clone(),
            basis: None,
        };
    }
    if facts.len() > 1 && (sum == booked || near(sum)) {
        return Check::Agrees {
            keys: facts.iter().map(|(f, _)| f.key.clone()).collect(),
            booked_minor: booked,
            rounded_minor: (sum != booked).then_some(sum),
            fact_flags: facts
                .iter()
                .flat_map(|(f, _)| f.flags.iter().map(|x| format!("{} {x}", f.key)))
                .collect(),
            basis: None,
        };
    }
    if let Some(c) = &view.change
        && let Some((f, m)) = facts.iter().find(|(_, m)| *m == c.from_minor)
    {
        return Check::BeforeChange {
            key: f.key.clone(),
            value_minor: *m,
            changed_on: c.on.clone(),
            booked_minor: booked,
            fact_flags: f.flags.clone(),
        };
    }
    for (f, m) in facts {
        if let Some(o) = s
            .primaries()
            .filter(|o| o.amount_minor.saturating_abs() == *m)
            .filter(|o| since.is_none_or(|d| o.date >= d))
            .last()
        {
            return Check::EarlierAmount {
                key: f.key.clone(),
                value_minor: *m,
                last_booked_on: o.date.to_string(),
                booked_minor: booked,
                fact_flags: f.flags.clone(),
            };
        }
    }
    Check::Mismatch {
        facts: facts
            .iter()
            .map(|(f, m)| FactAmount {
                key: f.key.clone(),
                value_minor: *m,
            })
            .collect(),
        booked_minor: booked,
        fact_flags: facts
            .iter()
            .flat_map(|(f, _)| f.flags.iter().map(|x| format!("{} {x}", f.key)))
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

/// The level tag a search snippet or card shows for a fact.
pub(crate) fn level_note_tag(level: Level, note: Option<&str>) -> String {
    level_tag(level, note)
}

pub(crate) fn value_with_unit(v: &Value, unit: Option<&str>) -> String {
    if v.is_unknown() {
        return "unknown".to_string();
    }
    let unit = unit.map(|u| format!(" {u}")).unwrap_or_default();
    format!("{}{unit}", short(&v.to_string(), VALUE_CHARS))
}

/// `also` is what another paper says in other words, already in brackets.
fn fact_line(f: &CardFact, overridden: &[Overridden], also: &str, before: bool) -> String {
    let mut s = format!(
        "  {} = {}{also}{}",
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
    if !f.same_date.is_empty() {
        let other: Vec<String> = f
            .same_date
            .iter()
            .map(|c| {
                format!(
                    "{} in {}",
                    value_with_unit(&c.value, c.unit.as_deref()),
                    c.sheet
                )
            })
            .collect();
        let _ = write!(s, " (in {}; same date: {})", f.sheet, other.join(", "));
    }
    // What earlier sheets on the winner's chain stated, each formatted
    // as the main value, with its sheet.
    if before && !f.before.is_empty() {
        let mut parts: Vec<String> = f
            .before
            .iter()
            .take(MAX_BEFORE)
            .map(|b| {
                format!(
                    "{}{} in {}",
                    value_with_unit(&b.value, b.unit.as_deref()),
                    level_tag(b.level, None),
                    b.sheet
                )
            })
            .collect();
        if f.before.len() > MAX_BEFORE {
            parts.push(format!("... {} more", f.before.len() - MAX_BEFORE));
        }
        let _ = write!(s, " (before: {})", parts.join(", "));
    }
    // Key and unit are free text in a sheet with errors: one line, indented.
    format!("  {}", one_line(&s))
}

fn status_flag(status: Option<Status>) -> String {
    match status {
        Some(Status::Open) => String::new(),
        Some(s) => format!(" [{s}]"),
        None => " [status?]".to_string(),
    }
}

fn amount_text(minor: i64, currency: &str) -> String {
    format!("{} {currency}", money(minor, currency))
}

/// `a, b (DISPUTED), c and 4 more`: the first `max` names.
fn names_text(names: &[String], max: usize) -> String {
    let shown: Vec<String> = names.iter().take(max).map(|n| one_line(n)).collect();
    let mut s = shown.join(", ");
    if names.len() > max {
        let _ = write!(s, " and {} more", names.len() - max);
    }
    s
}

/// Words that make a key the whole amount, and words that only repeat its
/// unit: `monthly_rate_gross`, `mileage_per_year_km`.
const TOTAL_WORDS: &[&str] = &[
    "gross", "total", "brutto", "gesamt", "all", "in", "incl", "vat",
];
const NET_WORDS: &[&str] = &["net", "netto"];
const UNIT_WORDS: &[&str] = &["eur", "km", "months", "month", "date", "agreed", "current"];
/// What a person asks of a contract, most asked first; dates, terms and
/// counts not named here follow by name.
const ASKED_FIRST: &[&str] = &[
    "end_date",
    "term_months",
    "mileage_per_year",
    "excess_km_charge",
    "first_instalment_date",
    "notice_deadline",
    "notice_period",
    "minimum_term",
    "start_date",
];

/// How a key stands to the standard key it is or varies; the order in which
/// variants of one key are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Variant {
    Total,
    Same,
    Net,
    /// One component of it, or something about it.
    Part,
}

fn key_words(key: &str) -> Vec<&str> {
    key.split(['_', '-', '.'])
        .filter(|w| !w.is_empty())
        .collect()
}

/// The keys of `held` close to `asked`: the same words with others added or
/// left out, or a shared beginning (two words, or a first word that says
/// more than a period or a kind). In the order of `held`.
fn near_keys(asked: &str, held: &[String]) -> Vec<String> {
    const VAGUE: &[&str] = &[
        "monthly",
        "quarterly",
        "yearly",
        "annual",
        "first",
        "last",
        "start",
        "end",
        "total",
        "net",
        "gross",
        "date",
        "contract",
        "customer",
    ];
    let asked = asked.trim().to_lowercase().replace([' ', '-'], "_");
    let a = key_words(&asked);
    let Some(first) = a.first() else {
        return Vec::new();
    };
    held.iter()
        .filter(|k| {
            let k = key_words(k);
            let within = |x: &[&str], y: &[&str]| x.iter().all(|w| y.contains(w));
            let same = within(&a, &k) || (within(&k, &a) && !k.iter().all(|w| VAGUE.contains(w)));
            let begins = k.first() == Some(first)
                && (!VAGUE.contains(first) || (a.len() > 2 && k.get(1) == a.get(1)));
            same || begins
        })
        .cloned()
        .collect()
}

/// How soon the person would ask for a fact: see [`CardView::fact_rank`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Rank {
    /// A recurring amount among the subject type's standard keys, or a
    /// variant of one (`monthly_rate_gross`).
    Paid,
    /// A standing date, term, count or price per unit among them.
    Term,
    /// Any other fact two papers disagree on.
    Open,
    /// A component of a standard key (`finance_rate_net`).
    Part,
    /// The other standard keys and payment facts.
    Standard,
    Rest,
    Unknown,
}

impl CardView {
    /// The standard key `f` is, or the longest one it is a variant of: all
    /// words of that key (or of one of its aliases) and others beside them,
    /// with a value of the same kind.
    fn standard_of(&self, f: &CardFact) -> Option<(&KeyDef, Variant)> {
        // A type outside the standard list has no keys of its own there:
        // every key of the vocabulary is then a standard one.
        let stype = (self.card.subject_type.as_deref())
            .filter(|t| self.vocab.read_subject_type(t) != TypeReading::Freeform);
        let applies = |d: &&KeyDef| stype.is_none_or(|t| d.applies_to(t));
        let words = key_words(&f.key);
        if let Some(d) = self.vocab.key(&f.key) {
            let whole = |w: &&str| TOTAL_WORDS.contains(w) || w.starts_with("warm");
            let variant = if let Some(base) = f.key.strip_suffix("_net") {
                let family = [base.to_string(), format!("{base}_gross")];
                if family.iter().any(|k| self.vocab.key(k).is_some()) {
                    Variant::Net
                } else {
                    Variant::Part
                }
            } else if words.iter().any(whole) {
                Variant::Total
            } else {
                Variant::Same
            };
            return Some((d, variant)).filter(|(d, _)| applies(d));
        }
        let fits = |d: &&KeyDef| match d.kind {
            KeyKind::Date => matches!(f.value, Value::Date(_)),
            KeyKind::Money => {
                matches!(f.value, Value::Number(_))
                    && f.unit.as_deref().and_then(currency_of).is_some()
            }
            KeyKind::Duration | KeyKind::Count => matches!(f.value, Value::Number(_)),
            _ => false,
        };
        let (def, n, name) = self
            .vocab
            .keys()
            .iter()
            .filter(applies)
            .filter(fits)
            .flat_map(|d| {
                std::iter::once(&d.key)
                    .chain(&d.aliases)
                    .map(move |name| (d, key_words(name)))
            })
            .filter(|(_, k)| k.len() > 1 && k.iter().all(|w| words.contains(w)))
            .map(|(d, k)| (d, k.len(), k))
            .max_by_key(|(_, n, _)| *n)?;
        let extra: Vec<&&str> = words.iter().filter(|w| !name.contains(w)).collect();
        let only = |list: &[&str]| {
            extra
                .iter()
                .all(|w| list.contains(*w) || UNIT_WORDS.contains(*w))
        };
        let variant = if n == words.len() || only(&[]) {
            Variant::Same
        } else if only(TOTAL_WORDS) {
            Variant::Total
        } else if only(NET_WORDS) {
            Variant::Net
        } else {
            Variant::Part
        };
        Some((def, variant))
    }

    /// The rank of a fact, and its place within the rank.
    fn fact_rank(&self, f: &CardFact, payments: &BTreeSet<String>) -> (Rank, usize, Variant) {
        let last = ASKED_FIRST.len();
        if f.value.is_unknown() {
            return (Rank::Unknown, last, Variant::Same);
        }
        let standard = self.standard_of(f);
        let variant = standard.map_or(Variant::Same, |(_, v)| v);
        let open = f.disputed || !f.same_date.is_empty();
        if let Some((d, v)) = standard
            && f.scope == Scope::Subject
            && v != Variant::Part
        {
            let recurring = d.cadence.is_some_and(VocabCadence::is_recurring);
            if d.kind == KeyKind::Money && recurring {
                return (Rank::Paid, last, v);
            }
            // Money of one type without a cadence is a price per unit or a
            // limit: a term like the others.
            let per_unit = d.kind == KeyKind::Money && d.cadence.is_none() && !d.is_generic();
            if per_unit || matches!(d.kind, KeyKind::Date | KeyKind::Duration | KeyKind::Count) {
                let at = ASKED_FIRST.iter().position(|k| *k == d.key);
                return (Rank::Term, at.unwrap_or(last), v);
            }
        }
        let rank = if open {
            Rank::Open
        } else if variant == Variant::Part {
            Rank::Part
        } else if standard.is_some() || payments.contains(&f.key) {
            Rank::Standard
        } else {
            Rank::Rest
        };
        (rank, last, variant)
    }

    /// The facts in the order the card fills, each with its rank: indices
    /// into `card.facts`, by rank, what is asked first, the whole amount
    /// before its variants, then by key.
    fn fact_order(&self) -> Vec<(Rank, usize)> {
        let payments: BTreeSet<String> = payment_facts(&self.card.facts, &self.vocab)
            .into_iter()
            .map(|f| f.key)
            .collect();
        let mut order: Vec<((Rank, usize, Variant), usize)> = self
            .card
            .facts
            .iter()
            .enumerate()
            .map(|(i, f)| (self.fact_rank(f, &payments), i))
            .collect();
        order.sort_by(|a, b| {
            let key = |i: usize| &self.card.facts[i].key;
            a.0.cmp(&b.0).then_with(|| key(a.1).cmp(key(b.1)))
        });
        order.into_iter().map(|((r, ..), i)| (r, i)).collect()
    }

    /// Every key the subject has, on a sheet or in an index entry, in the
    /// order of the card.
    fn held_keys(&self) -> Vec<String> {
        let sheet = self.fact_order().into_iter();
        let mut names: Vec<String> = Vec::new();
        for k in sheet
            .map(|(_, i)| &self.card.facts[i].key)
            .chain(self.index.facts.iter().map(|f| &f.key))
        {
            if !names.contains(k) {
                names.push(k.clone());
            }
        }
        names
    }

    /// The first keys on file and how many more there are.
    pub(crate) fn keys(&self) -> String {
        names_text(&self.held_keys(), MAX_NAMES)
    }

    /// The keys on file close to `asked`, best first, at most [`MAX_NEAR`];
    /// empty when `asked` itself is held.
    pub(crate) fn near(&self, asked: &str) -> Vec<String> {
        let held = self.held_keys();
        if held.iter().any(|k| k == asked) {
            return Vec::new();
        }
        let mut near = near_keys(asked, &held);
        near.truncate(MAX_NEAR);
        near
    }

    /// True for a text of another sheet that says it in other words.
    fn is_other_text(&self, f: &CardFact, c: &Side) -> bool {
        let def = self.vocab.key(&f.key);
        let (a, b) = (f.unit.as_deref(), c.unit.as_deref());
        europenny_facts::compare(def, &f.value, a, &c.value, b) == Agreement::Wording
    }

    /// The line of a fact on this card, with the newest text that words it
    /// otherwise beside the value: ` (also: "<text>" in <sheet>)`.
    fn fact_text(&self, f: &CardFact, before: bool) -> String {
        let sheets = f.also.iter().filter(|c| self.is_other_text(f, c));
        let files = (self.index.differs.iter())
            .filter(|d| d.wording && !d.per_document && d.key == f.key)
            .map(|d| (&d.indexed.value, d.indexed.file.as_str()));
        let others: Vec<_> = sheets
            .map(|c| (&c.value, c.sheet.as_str()))
            .chain(files)
            .collect();
        let Some((value, place)) = others.first() else {
            return fact_line(f, &self.overridden, "", before);
        };
        let more = match others.len() - 1 {
            0 => String::new(),
            n => format!(" and {n} more"),
        };
        let text = short(&one_line(&value.to_string()), OTHER_TEXT_CHARS);
        let also = format!(" (also: \"{text}\" in {place}{more})");
        fact_line(f, &self.overridden, &also, before)
    }

    /// One line per value of `key`: `  <key> = <value> (<sheet or file>)`.
    pub(crate) fn key_lines(&self, key: &str) -> String {
        let mut s = String::new();
        for f in self.card.facts.iter().filter(|f| f.key == key) {
            let line = self.fact_text(f, false);
            let _ = writeln!(s, "{line} ({})", f.sheet);
        }
        for f in self.index.facts.iter().filter(|f| f.key == key) {
            let _ = writeln!(s, "  {}", indexed_line(f));
        }
        s
    }

    /// Everything the card holds on `key` (its name on the card): the fact
    /// in full with its whole note, what every other paper says, what index
    /// entries say, and the bank part when the fact is a payment. Empty
    /// when nothing is held.
    pub(crate) fn render_key(&self, key: &str) -> String {
        let mut s = String::new();
        let mut line = |text: String| {
            let _ = writeln!(s, "  {}", one_line(&text));
        };
        let full = |v: &Value, unit: Option<&str>, level: Level| {
            let unit = unit.map(|u| format!(" {u}")).unwrap_or_default();
            format!("{v}{unit} [{level}]")
        };
        for f in self.card.facts.iter().filter(|f| f.key == key) {
            let mut head = format!(
                "{} in {}",
                full(&f.value, f.unit.as_deref(), f.level),
                f.sheet
            );
            if f.disputed {
                head.push_str(" DISPUTED");
            }
            if !f.reviewed {
                head.push_str(" [UNREVIEWED]");
            }
            if let Some(w) = &f.written_as {
                let _ = write!(head, " (written as {w})");
            }
            line(head);
            if let Some(n) = &f.note {
                line(format!("note: {n}"));
            }
            if let Some(u) = &f.newer_unknown {
                line(format!("later: unknown in {u}"));
            }
            let beaten = self.overridden.iter().filter(|o| o.key == f.key);
            let sides = (f.competing.iter().map(|c| ("disagrees", c)))
                .chain(f.same_date.iter().map(|c| ("same date", c)))
                .chain(beaten.map(|o| ("beats", &o.side)))
                .chain(f.also.iter().map(|c| {
                    let what = if self.is_other_text(f, c) {
                        READS_DIFFERENTLY
                    } else {
                        "also, no contradiction"
                    };
                    (what, c)
                }))
                .chain(f.before.iter().map(|c| ("before", c)))
                .chain(f.earlier.iter().map(|c| ("other document", c)));
            for (what, c) in sides {
                let value = full(&c.value, c.unit.as_deref(), c.level);
                line(format!("{what}: {value} in {}", c.sheet));
            }
        }
        for f in self.index.facts.iter().filter(|f| f.key == key) {
            for (i, x) in std::iter::once(&f.side).chain(&f.others).enumerate() {
                let value = full(&x.value, x.unit.as_deref(), x.level);
                let tag = indexed_tag(&x.file, x.location.as_deref(), x.mark);
                line(format!("{value} {tag}"));
                if i == 0
                    && let Some(n) = &f.note
                {
                    line(format!("note: {n}"));
                }
            }
        }
        for d in self.index.differs.iter().filter(|d| d.key == key) {
            let x = &d.indexed;
            let value = full(&x.value, x.unit.as_deref(), x.level);
            let tag = indexed_tag(&x.file, x.location.as_deref(), x.mark);
            let what = if d.per_document {
                "other document"
            } else if d.wording {
                READS_DIFFERENTLY
            } else {
                "disagrees"
            };
            line(format!("{what}: {value} {tag}"));
        }
        if payment_facts(&self.card.facts, &self.vocab)
            .iter()
            .any(|f| f.key == key)
        {
            self.render_bank(&mut s);
        }
        s
    }

    /// The compact text card (see the module docs for the format). Every
    /// part is shown while the card stays within [`CARD_BUDGET`] characters
    /// (each index group and the deadlines up to their caps). Above it the
    /// card fills in the order of the module docs until nothing more fits.
    pub(crate) fn render_text(&self) -> String {
        let parts = Parts {
            order: self.fact_order(),
            deadlines: self.deadline_lines(),
        };
        let all = self.shown_all(&parts);
        let text = self.render_with(&all, &parts);
        if text.chars().count() <= CARD_BUDGET {
            return text;
        }
        let length = |sh: &Shown| self.render_with(sh, &parts).chars().count();
        let fits = |sh: &Shown| length(sh) <= CARD_BUDGET;
        // The earlier values give way first.
        let plain = Shown {
            before: false,
            ..all.clone()
        };
        if fits(&plain) {
            return self.render_with(&plain, &parts);
        }
        // Then what stands around the facts.
        let brief = Shown {
            brief: true,
            ..plain
        };
        if fits(&brief) {
            return self.render_with(&brief, &parts);
        }
        let mut sh = Shown {
            facts: vec![false; self.card.facts.len()],
            before: false,
            differs: 0,
            deadlines: all.deadlines.min(1),
            idx: 0,
            files: 0,
            names: FEW_NAMES,
            idx_names: FEW_NAMES,
            series: 1,
            brief: true,
        };
        let open = |f: &CardFact| f.disputed || !f.same_date.is_empty();
        // A fact too long for the room left is passed over: a shorter one
        // may still fit.
        let facts = |sh: &mut Shown, wanted: &dyn Fn(Rank, &CardFact) -> bool, most: usize| {
            let room = |sh: &Shown| CARD_BUDGET.saturating_sub(length(sh));
            let mut left = room(sh);
            let ranked = parts
                .order
                .iter()
                .filter(|(r, i)| wanted(*r, &self.card.facts[*i]));
            for (_, i) in ranked.take(most) {
                if sh.facts[*i] {
                    continue;
                }
                let f = &self.card.facts[*i];
                // Showing it may free its name and the line of names.
                let freed = 2 * NAME_CHARS;
                if self.fact_text(f, false).chars().count() > left + freed {
                    continue;
                }
                sh.facts[*i] = true;
                if fits(sh) {
                    left = room(sh);
                } else {
                    sh.facts[*i] = false;
                }
            }
        };
        let lines = |sh: &mut Shown, group: fn(&mut Shown) -> &mut usize, cap: usize| {
            while *group(sh) < cap {
                *group(sh) += 1;
                if !fits(sh) {
                    *group(sh) -= 1;
                    break;
                }
            }
        };
        let every = usize::MAX;
        facts(&mut sh, &|_, f| open(f), FIRST_DISPUTED);
        // Of the others only short ones: a long text waits for what is left.
        let first = |r: Rank, f: &CardFact| {
            r <= Rank::Standard
                || (r == Rank::Rest && self.fact_text(f, false).chars().count() <= FIRST_CHARS)
        };
        facts(&mut sh, &first, FIRST_FACTS);
        lines(&mut sh, |s| &mut s.series, all.series);
        lines(
            &mut sh,
            |s| &mut s.deadlines,
            all.deadlines.min(FIRST_DEADLINES),
        );
        facts(&mut sh, &|_, f| open(f), every);
        lines(&mut sh, |s| &mut s.names, all.names);
        facts(&mut sh, &|r, _| r <= Rank::Term, every);
        lines(&mut sh, |s| &mut s.differs, all.differs.min(FEW_DIFFERS));
        lines(&mut sh, |s| &mut s.deadlines, all.deadlines);
        facts(&mut sh, &|r, _| r <= Rank::Standard, every);
        lines(&mut sh, |s| &mut s.differs, all.differs);
        facts(&mut sh, &|r, _| r < Rank::Unknown, every);
        lines(&mut sh, |s| &mut s.idx, all.idx);
        lines(&mut sh, |s| &mut s.idx_names, all.idx_names);
        facts(&mut sh, &|_, _| true, every);
        lines(&mut sh, |s| &mut s.files, all.files);
        // The earlier values last, when they still fit.
        sh.before = true;
        if !fits(&sh) {
            sh.before = false;
        }
        self.render_with(&sh, &parts)
    }

    /// Everything, each group up to its cap.
    fn shown_all(&self, parts: &Parts) -> Shown {
        let differs = self.index.differs.iter().filter(|d| d.disagrees()).count();
        Shown {
            facts: vec![true; self.card.facts.len()],
            before: true,
            differs: differs.min(MAX_CARD_DIFFERS),
            deadlines: parts.deadlines.len().min(MAX_CARD_DEADLINES),
            idx: self.index.facts.len().min(MAX_CARD_INDEXED),
            files: self.index.files.len().min(MAX_CARD_FILES),
            names: MAX_NAMES,
            idx_names: MAX_INDEXED_NAMES,
            series: MAX_SERIES,
            brief: false,
        }
    }

    /// `contract_number=..., customer_number=... and 4 more`: every ref, or
    /// on a cut card the main ones, a contract's number first.
    fn refs_text(&self, brief: bool) -> String {
        const MAIN: &[&str] = &["contract", "vertrag", "polic", "customer", "kunde"];
        let mut refs: Vec<&europenny_facts::CardRef> = self.card.refs.iter().collect();
        let most = if brief { FEW_REFS } else { refs.len() };
        if brief {
            refs.sort_by_key(|r| {
                let main = MAIN.iter().position(|m| r.key.contains(m));
                main.unwrap_or(MAIN.len())
            });
        }
        let list: Vec<String> = refs
            .iter()
            .map(|r| format!("{}={}", r.key, short(&r.value, 40)))
            .collect();
        names_text(&list, most)
    }

    /// The card with the parts `sh` names.
    fn render_with(&self, sh: &Shown, parts: &Parts) -> String {
        let keep = &sh.facts;
        let c = &self.card;
        let cps = if c.sheets.is_empty() {
            "no sheet; known from index entries only".to_string()
        } else {
            let all = c.counterparties.join(", ");
            if sh.brief {
                short(&all, PARTIES_CHARS)
            } else {
                all
            }
        };
        let mut s = format!("{} | {cps}", c.subject);
        if !c.refs.is_empty() {
            let _ = write!(s, " | refs: {}", self.refs_text(sh.brief));
        }
        let mut s = one_line(&s);
        s.push('\n');
        for n in &self.index_notes {
            let _ = writeln!(s, "{}", one_line(n));
        }
        let mut idle: Vec<String> = Vec::new();
        // Those with two values are named first.
        let mut left_out: Vec<&CardFact> = parts
            .order
            .iter()
            .filter(|(_, i)| !keep[*i])
            .map(|(_, i)| &c.facts[*i])
            .collect();
        left_out.sort_by_key(|f| !f.disputed && f.same_date.is_empty());
        let unknown = left_out.iter().filter(|f| f.value.is_unknown()).count();
        let hidden: Vec<String> = left_out
            .iter()
            .map(|f| {
                let mark = if f.disputed {
                    " (DISPUTED)"
                } else if !f.same_date.is_empty() {
                    " (two values)"
                } else if f.value.is_unknown() {
                    " (unknown)"
                } else {
                    ""
                };
                format!("{}{mark}", short(&f.key, NAME_CHARS))
            })
            .collect();
        // A cut card also reads in that order: the sheet with what the
        // person would ask first, and on each sheet those facts, on top.
        let mut shown: Vec<usize> = (0..c.facts.len()).collect();
        let mut sheets: Vec<&SheetRef> = c.sheets.iter().collect();
        if !hidden.is_empty() {
            shown = parts.order.iter().map(|(_, i)| *i).collect();
            sheets.sort_by_key(|s| {
                let first = shown
                    .iter()
                    .position(|i| keep[*i] && c.facts[*i].sheet == s.id);
                first.unwrap_or(usize::MAX)
            });
        }
        for sheet in sheets {
            let on_sheet = c.facts.iter().filter(|f| f.sheet == sheet.id).count();
            let facts: Vec<&CardFact> = shown
                .iter()
                .filter(|i| keep[**i] && c.facts[**i].sheet == sheet.id)
                .map(|i| &c.facts[*i])
                .collect();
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
            if on_sheet == 0 {
                idle.push(head);
                continue;
            }
            // A sheet whose facts were all cut is counted in the line below.
            if facts.is_empty() {
                continue;
            }
            let _ = writeln!(s, "{head}:");
            for f in &facts {
                let _ = writeln!(s, "{}", self.fact_text(f, sh.before));
            }
        }
        if !hidden.is_empty() {
            let unknown = match unknown {
                0 => String::new(),
                n => format!(", {n} of them unknown"),
            };
            let _ = writeln!(
                s,
                "... {} more facts{unknown}; ask with key: {}",
                hidden.len(),
                names_text(&hidden, sh.names)
            );
        }
        if !idle.is_empty() {
            let most = if sh.brief { FEW_SHEETS } else { idle.len() };
            let _ = writeln!(s, "other sheets: {}", names_text(&idle, most));
        }
        self.render_index(&mut s, sh);
        self.render_deadlines(&mut s, &parts.deadlines, sh.deadlines);
        if !c.issues.is_empty() {
            let _ = writeln!(s, "issues:");
            let most = if sh.brief { FEW_ISSUES } else { c.issues.len() };
            for i in c.issues.iter().take(most) {
                let sev = match i.severity {
                    europenny_facts::Severity::Error => "error",
                    _ => "warning",
                };
                let _ = writeln!(s, "  {sev} {}: {}", i.sheet, short(&i.message, ISSUE_CHARS));
            }
            if c.issues.len() > most {
                let _ = writeln!(s, "  ... {} more issues", c.issues.len() - most);
            }
        }
        self.render_bank_with(&mut s, sh.series, sh.brief);
        s
    }

    /// The deadline lines by date, on a date sheets first; one that several
    /// papers state is one line, of a sheet in force when there is one, that
    /// names the others.
    fn deadline_lines(&self) -> Vec<(NaiveDate, String)> {
        let subject = Some(self.card.subject.as_str());
        let retired =
            |d: &CardDeadline| matches!(d.sheet_status, Some(Status::Superseded | Status::Closed));
        // Each with its tag, and whether it is an index entry's.
        let mut all: Vec<(Matter<'_>, String, bool)> = Vec::new();
        let (past, live): (Vec<_>, Vec<_>) = self.deadlines.iter().partition(|d| retired(d));
        let sheet = |d: &'_ CardDeadline| match d.sheet_status {
            Some(st) if st != Status::Open => format!(" [sheet {st}]"),
            _ => String::new(),
        };
        for d in live {
            all.push((d.matter(subject), sheet(d), false));
        }
        for d in &self.index.deadlines {
            let matter = Matter {
                date: d.date,
                subject,
                what: &d.what,
                action: d.action.as_deref(),
                place: &d.file,
                per_document: self.vocab.per_document_type(Some(&d.kind)).is_some(),
            };
            let tag = format!(" {}", indexed_tag(&d.file, None, d.mark));
            all.push((matter, tag, true));
        }
        for d in past {
            all.push((d.matter(subject), sheet(d), false));
        }
        let mut groups = same_deadlines(all, |(m, ..)| m.clone());
        groups.sort_by_key(|g| g.first().map(|(m, _, indexed)| (m.date, *indexed)));
        groups
            .iter()
            .filter_map(|g| {
                let ((m, tag, _), others) = g.split_first()?;
                let action = g
                    .iter()
                    .find_map(|(m, ..)| m.action)
                    .map(|a| format!(" - {}", short(&one_line(a), DEADLINE_TEXT_CHARS)))
                    .unwrap_or_default();
                let places: Vec<&str> = others.iter().map(|(m, ..)| m.place).collect();
                let also = if places.is_empty() {
                    String::new()
                } else {
                    format!(" (also in {})", places.join(", "))
                };
                let line = format!(
                    "  {} {}: {}{action}{tag}{also}",
                    m.date,
                    timing((m.date - self.as_of).num_days()),
                    short(&one_line(m.what), DEADLINE_TEXT_CHARS)
                );
                Some((m.date, line))
            })
            .collect()
    }

    /// Sheet and index deadlines together, by date; the first `keep`, and
    /// a line that counts the rest and how many of them are overdue.
    fn render_deadlines(&self, s: &mut String, lines: &[(NaiveDate, String)], keep: usize) {
        if lines.is_empty() {
            return;
        }
        let _ = writeln!(s, "deadlines:");
        let total = lines.len();
        let mut overdue_cut = 0;
        for (i, (date, l)) in lines.iter().enumerate() {
            if i < keep {
                let _ = writeln!(s, "{l}");
            } else if *date < self.as_of {
                overdue_cut += 1;
            }
        }
        if keep < total {
            let overdue = if overdue_cut > 0 {
                format!(", {overdue_cut} of them overdue")
            } else {
                String::new()
            };
            let _ = writeln!(
                s,
                "... {} more deadlines{overdue} (format json for all)",
                total - keep
            );
        }
    }

    /// The index part: the values that differ from a checked fact (the
    /// first `sh.differs`), the indexed facts (the first `sh.idx`) and the
    /// files (the first `sh.files`). Values and `where` are shortened;
    /// marks and tags are always whole.
    fn render_index(&self, s: &mut String, sh: &Shown) {
        let p = &self.index;
        let differs: Vec<&IndexDiffers> = p.differs.iter().filter(|d| d.disagrees()).collect();
        if !p.facts.is_empty() || !differs.is_empty() {
            let _ = writeln!(
                s,
                "indexed (read from files by a session; not checked, not compared with the bank):"
            );
            for d in differs.iter().take(sh.differs) {
                let i = &d.indexed;
                let at = i
                    .location
                    .as_deref()
                    .map(|w| format!(" ({})", short(&one_line(w), WHERE_CHARS)))
                    .unwrap_or_default();
                let mut line = format!(
                    "{}: {}{at} says {}{}; differs from the checked {} ({})",
                    d.key,
                    i.file,
                    value_with_unit(&i.value, i.unit.as_deref()),
                    level_tag(i.level, None),
                    value_with_unit(&d.checked.value, d.checked.unit.as_deref()),
                    d.checked.sheet
                );
                if !i.mark.is_current() {
                    let _ = write!(line, " [{}]", i.mark.as_str());
                }
                let _ = writeln!(s, "  {}", one_line(&line));
            }
            if sh.differs < differs.len() {
                let _ = writeln!(
                    s,
                    "... {} more indexed values that differ from a checked fact (format json for all)",
                    differs.len() - sh.differs
                );
            }
            for f in p.facts.iter().take(sh.idx) {
                let _ = writeln!(s, "  {}", indexed_line(f));
            }
            if sh.idx < p.facts.len() {
                let left = p.facts.iter().skip(sh.idx);
                let names: Vec<String> = left.map(|f| short(&f.key, NAME_CHARS)).collect();
                let _ = writeln!(
                    s,
                    "... {} more indexed facts; ask with key: {}",
                    names.len(),
                    names_text(&names, sh.idx_names)
                );
            }
        }
        if p.files.is_empty() {
            return;
        }
        if sh.files > 0 {
            let _ = writeln!(s, "files (newest first):");
        }
        for f in p.files.iter().take(sh.files) {
            let date = f.doc_date.map(|d| format!(", {d}")).unwrap_or_default();
            let mark = match (f.mark, &f.skip) {
                (EntryMark::Gone, _) if !europenny_facts::is_outside(&f.path) => {
                    let n = f.facts;
                    let what = if n == 1 { "fact" } else { "facts" };
                    format!(" [gone; {n} {what} not shown]")
                }
                (EntryMark::Current, None) => String::new(),
                (EntryMark::Current, Some(why)) => {
                    format!(" [skip: {}]", short(&one_line(why), 60))
                }
                (m, _) => format!(" [{}]", m.as_str()),
            };
            let line = format!(
                "{} ({}{date}): {}{mark}",
                f.path,
                f.kind,
                short(&one_line(&f.summary), FILE_SUMMARY_CHARS)
            );
            let _ = writeln!(s, "  {}", one_line(&line));
        }
        if sh.files < p.files.len() {
            let _ = writeln!(
                s,
                "... {} more files (format json for all)",
                p.files.len() - sh.files
            );
        }
    }

    pub(crate) fn render_bank(&self, s: &mut String) {
        self.render_bank_with(s, MAX_SERIES, false);
    }

    /// The bank part with the first `most` series; `brief` shortens its
    /// lines and counts the facts not compared.
    fn render_bank_with(&self, s: &mut String, most: usize, brief: bool) {
        let cut = |l: &str| {
            let l = one_line(l);
            if brief { short(&l, BANK_LINE_CHARS) } else { l }
        };
        let uncompared = |n: usize| {
            let what = if n == 1 {
                "payment fact"
            } else {
                "payment facts"
            };
            format!("{n} {what} not compared (format json for the reasons)")
        };
        let cps = cut(&self.card.counterparties.join(", "));
        match &self.bank {
            BankSection::NoStore { .. } => {
                let _ = writeln!(s, "bank: no bank data imported");
            }
            BankSection::NoSheet => {
                let _ = writeln!(
                    s,
                    "bank: not cross-checked; no sheet gives a counterparty or ref for this subject"
                );
            }
            BankSection::Unavailable { error } => {
                let _ = writeln!(s, "bank: unavailable ({})", short(error, ISSUE_CHARS));
            }
            BankSection::Checked {
                latest_booking,
                series,
                unchecked_facts,
                similar_payees,
                belongs_to,
                horizon,
            } => {
                if series.is_empty() {
                    if belongs_to.is_empty() {
                        let _ = write!(s, "bank: no recurring series matches {cps} or the refs");
                    } else {
                        let _ = write!(
                            s,
                            "bank: a series at this payee belongs to {}",
                            subject_list(belongs_to)
                        );
                    }
                    if !similar_payees.is_empty() {
                        let _ = write!(
                            s,
                            "; similar payee, not linked: {}",
                            one_line(&similar_payees.join(", "))
                        );
                    }
                    if brief && !unchecked_facts.is_empty() {
                        let _ = write!(s, "; {}", uncompared(unchecked_facts.len()));
                    } else if !unchecked_facts.is_empty() {
                        let keys: Vec<&str> =
                            unchecked_facts.iter().map(|f| f.key.as_str()).collect();
                        let _ = write!(s, "; not compared: {}", keys.join(", "));
                    }
                    s.push('\n');
                    return;
                }
                let to = latest_booking.as_deref().unwrap_or("?");
                let _ = writeln!(s, "bank (bookings to {to}):");
                for l in series.iter().take(most) {
                    let how =
                        if l.link == LinkStrength::Possible || l.matched_by.starts_with("name") {
                            String::new()
                        } else {
                            format!(" (linked by {})", l.matched_by)
                        };
                    let head = format!("{}: {}{how}", l.view.counterparty, l.view.render(false));
                    let _ = writeln!(s, "  {}", cut(&head));
                    let _ = writeln!(s, "    {}", cut(&check_text(&l.check, &l.view)));
                    if let Some(n) = &l.note {
                        let _ = writeln!(s, "    {}", cut(n));
                    }
                }
                if series.len() > most {
                    let left = &series[most..];
                    let bad = left
                        .iter()
                        .filter(|l| check_text(&l.check, &l.view).starts_with("MISMATCH"))
                        .count();
                    let bad = match bad {
                        0 => String::new(),
                        n => format!(", {n} MISMATCH (format json for all)"),
                    };
                    let _ = writeln!(s, "  ... {} more series{bad}", left.len());
                }
                if let Some(line) = horizon {
                    let _ = writeln!(s, "  {}", one_line(line));
                }
                if brief && !unchecked_facts.is_empty() {
                    let _ = writeln!(s, "  {}", uncompared(unchecked_facts.len()));
                } else if !unchecked_facts.is_empty() {
                    let list: Vec<String> = unchecked_facts
                        .iter()
                        .map(|f| format!("{} ({})", f.key, f.reason))
                        .collect();
                    let _ = writeln!(s, "  facts not compared: {}", list.join("; "));
                }
            }
        }
    }
}

/// ` (fact is [est], UNREVIEWED)` or ` (DISPUTED vs 60.00)`, empty when settled.
fn flags_text(flags: &[String]) -> String {
    if flags.is_empty() {
        return String::new();
    }
    let level: Vec<&str> = flags
        .iter()
        .filter(|f| f.starts_with('['))
        .map(String::as_str)
        .collect();
    let mut parts: Vec<String> = Vec::new();
    if !level.is_empty() {
        parts.push(format!("fact is {}", level.join(" ")));
    }
    parts.extend(flags.iter().filter(|f| !f.starts_with('[')).cloned());
    format!(" ({})", parts.join(", "))
}

pub(crate) fn check_text(c: &Check, view: &SeriesView) -> String {
    let cur = &view.currency;
    let since = |s: &mut String| {
        if view.lapsed {
            let _ = write!(s, "; nothing booked since {}", view.last_date);
        }
    };
    match c {
        Check::Agrees {
            keys,
            booked_minor,
            rounded_minor,
            fact_flags,
            basis,
        } => {
            let mut flags = flags_text(fact_flags);
            if let Some(m) = rounded_minor {
                let _ = write!(flags, " (rounding: {} on the card)", money(*m, cur));
            }
            if let Some(b) = basis {
                let _ = write!(flags, " ({b})");
            }
            if view.lapsed {
                format!(
                    "agreed with the last booking on {}: {} = {}; nothing booked since{flags}",
                    view.last_date,
                    keys.join(" + "),
                    amount_text(*booked_minor, cur)
                )
            } else {
                format!(
                    "agrees: {} = booked {}{flags}",
                    keys.join(" + "),
                    amount_text(*booked_minor, cur)
                )
            }
        }
        Check::Differs {
            facts,
            booked_minor,
            fact_flags,
            reason,
        } => {
            let f: Vec<String> = facts
                .iter()
                .map(|f| format!("{} {}", f.key, money(f.value_minor, cur)))
                .collect();
            let mut s = format!(
                "differs: {} on the card, booked {}",
                f.join(", "),
                amount_text(*booked_minor, cur)
            );
            since(&mut s);
            let _ = write!(s, "; {reason}");
            s.push_str(&flags_text(fact_flags));
            s
        }
        Check::AgreesWithCompeting {
            key,
            card_value_minor,
            competing_value_minor,
            sheet,
            booked_minor,
        } => {
            let mut s = format!(
                "booked {} matches the competing {key} {} from {sheet}, not {}",
                amount_text(*booked_minor, cur),
                money(*competing_value_minor, cur),
                money(*card_value_minor, cur)
            );
            since(&mut s);
            s
        }
        Check::BeforeChange {
            key,
            value_minor,
            changed_on,
            booked_minor,
            fact_flags,
        } => {
            let mut s = format!(
                "{key} {} matches the amount before the change on {changed_on}; booked now {}",
                money(*value_minor, cur),
                amount_text(*booked_minor, cur)
            );
            since(&mut s);
            s.push_str(&flags_text(fact_flags));
            s
        }
        Check::EarlierAmount {
            key,
            value_minor,
            last_booked_on,
            booked_minor,
            fact_flags,
        } => {
            let mut s = format!(
                "{key} {} matches an amount last booked on {last_booked_on}; booked now {}",
                money(*value_minor, cur),
                amount_text(*booked_minor, cur)
            );
            since(&mut s);
            s.push_str(&flags_text(fact_flags));
            s
        }
        Check::Mismatch {
            facts,
            booked_minor,
            fact_flags,
        } => {
            let f: Vec<String> = facts
                .iter()
                .map(|f| format!("{} {}", f.key, money(f.value_minor, cur)))
                .collect();
            let booked = amount_text(*booked_minor, cur);
            let mut s = if view.lapsed {
                format!(
                    "MISMATCH: {} on the card, last booked {booked} on {}; nothing booked since",
                    f.join(", "),
                    view.last_date
                )
            } else {
                format!("MISMATCH: {} on the card, booked {booked}", f.join(", "))
            };
            s.push_str(&flags_text(fact_flags));
            s
        }
        Check::NotCompared { reason } => reason.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card_cases::{self, Case};
    use crate::context::testutil::*;
    use europenny_facts::Side;

    fn view(subject: &str) -> CardView {
        let env = env();
        build(&env.ctx(), subject, d("2026-12-04")).unwrap()
    }

    /// The card of a synthetic case.
    fn case_view(c: Case) -> CardView {
        let others = c
            .others
            .iter()
            .filter_map(|(s, _, v)| {
                purpose_ref(v).map(|tokens| OtherRef {
                    subject: s.clone(),
                    tokens,
                })
            })
            .collect();
        let bank = BankInput::Open(Arc::new(BankData::new(c.txns)), Vec::new());
        assemble(
            Resolved {
                card: c.card,
                overridden: vec![],
                other_refs: others,
                others: c.subjects,
                vocab: Vocabulary::standard().unwrap(),
            },
            IndexPicture::default(),
            c.as_of,
            &bank,
        )
    }

    fn case_text(c: Case) -> String {
        case_view(c).render_text()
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
            text.contains("    agrees: monthly_fee = booked 29.99 EUR\n"),
            "{text}"
        );
        assert!(
            text.contains("2027-08-12 in 251d: Minimum term ends"),
            "{text}"
        );
        let BankSection::Checked { series, .. } = &v.bank else {
            panic!("checked expected");
        };
        assert_eq!(series[0].matched_by, "name, ref customer_no in purpose");
        assert!(matches!(series[0].check, Check::Agrees { .. }));
    }

    #[test]
    fn gym_membership_mismatch_names_both_numbers() {
        let text = view("gym-beispiel-fitness").render_text();
        assert!(
            text.contains("MISMATCH: monthly_fee 44.90 on the card, booked 49.90 EUR\n"),
            "{text}"
        );
        assert!(
            text.contains("  start_date = 2025-10-01 [user]\n"),
            "{text}"
        );
        // The sheet writes `sign_up_fee`, an alias: the card shows the canonical key.
        assert!(text.contains("  setup_fee = unknown\n"), "{text}");
    }

    #[test]
    fn lease_card_shows_dispute_estimate_deadlines_and_no_series() {
        let v = view("lease-4711");
        let text = v.render_text();
        assert!(text.starts_with(
            "lease-4711 | Beispiel Leasing GmbH | refs: contract_no=BL-4711, plate=XX-AB 123\n"
        ));
        assert!(text.contains(
            "  monthly_rate = 512.40 EUR DISPUTED vs 498.00 EUR (2026-03-02-beispiel-leasing-antrag)"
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
        // "Beispiel Leasing GmbH" is not "Beispiel Auto Leasing GmbH": no
        // guess, but the similar payee is named.
        assert!(text.contains(
            "bank: no recurring series matches Beispiel Leasing GmbH or the refs; similar payee, not linked: Beispiel Auto Leasing GmbH; not compared: monthly_rate"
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
            assemble(
                resolve(&fb, subject, &[]).unwrap(),
                IndexPicture::default(),
                d("2026-12-04"),
                &bank,
            )
            .render_text()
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
        let lease = card("lease-4711");
        assert!(lease.chars().count() < 1600, "{}", lease.chars().count());
    }

    /// A card over the lapsed case's bank data with `sheets` sheets of the
    /// given fact counts; fact keys `detail_<sheet>_<n>` with a long value.
    fn card_with_sheets(counts: &[usize], value: &str) -> Case {
        let mut c = card_cases::lapsed();
        c.card.facts.clear();
        c.card.sheets.clear();
        for (i, n) in counts.iter().enumerate() {
            let id = format!("2026-0{}-01-case-sheet-{i}", i + 1);
            c.card.sheets.push(europenny_facts::SheetRef {
                id: id.clone(),
                title: "Case".into(),
                doc_type: None,
                doc_date: europenny_facts::parse_iso_date(&format!("2026-0{}-01", i + 1)),
                status: Some(Status::Open),
                reviewed: true,
            });
            for j in 0..*n {
                let mut f = card_cases::fact(&format!("detail_{i}_{j:02}"), "1", "km");
                f.value = Value::Text(value.into());
                f.unit = None;
                f.sheet = id.clone();
                c.card.facts.push(f);
            }
        }
        c
    }

    /// An index picture of `facts` indexed facts, one differs line and
    /// `files` files, all long.
    fn big_picture(facts: usize, files: usize) -> IndexPicture {
        use europenny_facts::{IndexFile, IndexedFact, IndexedSide, Scope};
        let side = |file: &str, v: &str| IndexedSide {
            file: file.into(),
            value: Value::Text(v.into()),
            unit: None,
            level: Level::User,
            location: Some("a heading of the ledger".into()),
            mark: EntryMark::Current,
        };
        IndexPicture {
            facts: (0..facts)
                .map(|i| IndexedFact {
                    key: format!("indexed_detail_{i:02}"),
                    written_as: None,
                    side: side(
                        &format!("notes/ledger-{i:02}.md"),
                        "a long free-text value from a note",
                    ),
                    note: None,
                    scope: Scope::Subject,
                    doc_date: None,
                    indexed: None,
                    others: vec![],
                    sheet_unknown: None,
                })
                .collect(),
            differs: vec![IndexDiffers {
                key: "monthly_fee".into(),
                checked: Side {
                    sheet: "2026-01-05-case-sheet".into(),
                    value: Value::Text("9.90".into()),
                    unit: Some("EUR".into()),
                    level: Level::Document,
                },
                indexed: side("notes/abo.md", "12.90"),
                per_document: false,
                wording: false,
            }],
            deadlines: vec![],
            files: (0..files)
                .map(|i| IndexFile {
                    path: format!("notes/ledger-{i:02}.md"),
                    kind: "ledger".into(),
                    title: "Ledger".into(),
                    summary: "A ledger kept by the person, with many lines of payments and notes about them".into(),
                    doc_date: europenny_facts::parse_iso_date(&format!("2026-0{}-01", i % 9 + 1)),
                    indexed: None,
                    mark: EntryMark::Current,
                    skip: None,
                    facts: 1,
                })
                .collect(),
        }
    }

    #[test]
    fn the_index_part_gives_way_first_and_says_so() {
        let c = card_cases::lapsed();
        let mut v = case_view(c);
        let sheet_only = v.render_text();
        v.index = big_picture(30, 12);
        let text = v.render_text();
        eprintln!("{} characters:\n{text}", text.chars().count());
        assert!(text.chars().count() <= CARD_BUDGET, "{text}");
        // The sheet facts and the bank part are all still there.
        assert!(text.contains("  monthly_fee = 9.90 EUR\n"), "{text}");
        assert!(text.contains("Beispielblatt Verlag: monthly"), "{text}");
        assert!(sheet_only.lines().all(|l| text.contains(l)), "{text}");
        // The differs line is never dropped; the cuts are counted.
        assert!(
            text.contains("monthly_fee: notes/abo.md (a heading of the ledger) says 12.90 [user]; differs from the checked 9.90 EUR (2026-01-05-case-sheet)"),
            "{text}"
        );
        // Files give way first, then indexed facts; each cut is counted.
        assert!(
            text.contains("... 12 more files (format json for all)"),
            "{text}"
        );
        assert!(
            text.contains("more indexed facts; ask with key: indexed_detail_0"),
            "{text}"
        );
        assert_eq!(text.matches("  notes/ledger-").count(), 0, "{text}");
        assert!(!text.contains("files (newest first):"), "{text}");
        // A small picture is shown whole.
        v.index = big_picture(2, 2);
        let text = v.render_text();
        assert!(
            !text.contains("more files") && !text.contains("more indexed"),
            "{text}"
        );
        assert!(text.contains("  indexed_detail_01 = a long free-text value from a note [user] [indexed: notes/ledger-01.md, a heading of the ledger]\n"), "{text}");
    }

    /// Checked facts and the next deadlines survive, then `differs`, then
    /// indexed facts, then files; every group has a cap and says what it
    /// cut, and an overdue deadline that is cut is counted as overdue.
    #[test]
    fn the_card_budget_keeps_checked_facts_deadlines_then_differs() {
        let c = card_cases::lapsed();
        let mut v = case_view(c);
        let sheet_only = v.render_text();
        let mut p = big_picture(20, 6);
        let one = p.differs[0].clone();
        p.differs = (0..20)
            .map(|i| {
                let mut d = one.clone();
                d.key = format!("fee_{i:02}");
                d
            })
            .collect();
        p.deadlines = (0..30)
            .map(|i| europenny_facts::IndexDeadline {
                date: v.as_of + chrono::Duration::days(i - 20),
                what: format!("a long reminder from a ledger that needs doing, number {i:02}"),
                action: Some("write to the landlord and keep a copy".into()),
                file: "notes/ledger-00.md".into(),
                kind: "ledger".into(),
                mark: EntryMark::Unchecked(europenny_facts::Unchecked::BehindLink),
            })
            .collect();
        v.index = p;
        v.index_notes = vec!["index: 2 index problems (entries that could not be read or are invalid); see index_todo".into()];
        let text = v.render_text();
        eprintln!("{} characters:\n{text}", text.chars().count());
        assert!(text.chars().count() <= CARD_BUDGET, "{text}");
        // Every checked fact and the bank part survive.
        assert!(sheet_only.lines().all(|l| text.contains(l)), "{text}");
        // The note is never cut.
        assert!(text.contains("\nindex: 2 index problems"), "{text}");
        // Files and indexed facts went first, entirely.
        assert!(
            text.contains("... 6 more files (format json for all)"),
            "{text}"
        );
        assert!(
            text.contains("... 20 more indexed facts; ask with key: indexed_detail_00, "),
            "{text}"
        );
        // The next deadlines stand; what is cut is counted.
        assert!(text.contains("more deadlines"), "{text}");
        assert!(text.contains(", number 02 - "), "{text}");
        let shown_differs = text.matches("; differs from the checked").count();
        assert!((1..=MAX_CARD_DIFFERS).contains(&shown_differs), "{text}");
        assert!(
            text.contains(&format!(
                "... {} more indexed values that differ from a checked fact",
                20 - shown_differs
            )),
            "{text}"
        );
        // A shown deadline keeps its mark whole; overdue ones come first.
        if text.contains("[indexed: notes/ledger-00.md") {
            assert!(text.contains("unchecked (behind a link)]"), "{text}");
        }
        // Without the bulk, deadlines are capped and the overdue cut counted.
        let mut v2 = case_view(card_cases::lapsed());
        v2.index.deadlines = v
            .index
            .deadlines
            .iter()
            .map(|d| europenny_facts::IndexDeadline {
                what: "call".into(),
                action: None,
                ..d.clone()
            })
            .collect();
        let text = v2.render_text();
        assert_eq!(
            text.matches("[indexed: notes/ledger-00.md, unchecked (behind a link)]")
                .count(),
            MAX_CARD_DEADLINES,
            "{text}"
        );
        assert!(
            text.contains("... 22 more deadlines, 12 of them overdue (format json for all)"),
            "{text}"
        );
    }

    #[test]
    fn an_unknown_on_the_sheet_shows_the_indexed_value_beside_it() {
        let mut v = case_view(card_cases::lapsed());
        let mut p = big_picture(1, 0);
        p.differs.clear();
        p.facts[0].sheet_unknown = Some("2026-01-05-case-sheet".into());
        v.index = p;
        let text = v.render_text();
        assert!(
            text.contains("  indexed_detail_00 = a long free-text value from a note [user] [indexed: notes/ledger-00.md, a heading of the ledger] (sheet 2026-01-05-case-sheet says unknown)\n"),
            "{text}"
        );
    }

    #[test]
    fn indexed_tag_names_file_where_and_mark() {
        assert_eq!(
            indexed_tag("auto/CAR-LEDGER.md", None, EntryMark::Current),
            "[indexed: auto/CAR-LEDGER.md]"
        );
        assert_eq!(
            indexed_tag("auto/CAR-LEDGER.md", Some("Rates"), EntryMark::Stale),
            "[indexed: auto/CAR-LEDGER.md, Rates, stale]"
        );
        assert_eq!(
            indexed_tag("a.md", Some(" "), EntryMark::OutOfScope),
            "[indexed: a.md, out of scope]"
        );
        assert_eq!(
            indexed_tag(
                "a.md",
                None,
                EntryMark::Unchecked(europenny_facts::Unchecked::Unreadable)
            ),
            "[indexed: a.md, unchecked (cannot be read)]"
        );
    }

    #[test]
    fn an_eighteen_fact_sheet_shows_every_fact() {
        // A settlement sheet: 18 facts, the important ones late in the
        // alphabet; the card stays within the budget, so nothing is cut.
        let mut c = card_with_sheets(&[15], "x");
        c.card.facts.clear();
        c.card.subject = "rent-settlement".into();
        c.card.counterparties = vec!["Beispiel Hausverwaltung GmbH".into()];
        let sheet = "2026-01-01-case-sheet-0".to_string();
        let keys = [
            ("account_no", "12-345"),
            ("billing_period_end", "2026-11-30"),
            ("billing_period_start", "2025-12-01"),
            ("credit_amount", "212.40"),
            ("deposit_held", "1500.00"),
            ("heating_costs", "1184.22"),
            ("house_cleaning", "96.00"),
            ("insurance_share", "143.10"),
            ("janitor", "120.00"),
            ("monthly_advance", "195.00"),
            ("new_monthly_advance", "180.00"),
            ("property_tax_share", "88.30"),
            ("refuse", "131.55"),
            ("settlement_date", "2026-11-30"),
            ("sum_paid", "2340.00"),
            ("total_costs", "2127.60"),
            ("water_sewage", "251.43"),
            ("winter_service", "42.00"),
        ];
        for (k, v) in keys {
            let mut f = card_cases::fact(k, "1", "EUR");
            f.value = match europenny_facts::parse_iso_date(v) {
                Some(d) => Value::Date(d),
                None => match v.parse() {
                    Ok(n) if !v.contains('-') => Value::Number(n),
                    _ => Value::Text(v.into()),
                },
            };
            if !matches!(f.value, Value::Number(_)) {
                f.unit = None;
            }
            f.sheet = sheet.clone();
            c.card.facts.push(f);
        }
        let v = case_view(c);
        let text = v.render_text();
        eprintln!("18 facts, {} characters:\n{text}", text.chars().count());
        assert!(text.chars().count() <= CARD_BUDGET);
        assert!(!text.contains("more facts"), "{text}");
        for k in [
            "credit_amount = 212.40 EUR",
            "deposit_held = 1500.00 EUR",
            "sum_paid = 2340.00 EUR",
        ] {
            assert!(text.contains(k), "{k}: {text}");
        }
    }

    /// Earlier values give way before any fact: the eighteen-fact sheet
    /// with three long earlier values on one fact still shows every fact,
    /// within the budget. Each earlier value reads like the main value: an
    /// estimate as one, a long text cut, at most three.
    #[test]
    fn earlier_values_never_push_a_fact_off() {
        let mut c = card_with_sheets(&[15], "x");
        c.card.facts.clear();
        let sheet = "2026-01-01-case-sheet-0".to_string();
        for i in 0..18 {
            let mut f = card_cases::fact(&format!("fee_{i:02}"), "12.50", "EUR");
            f.sheet = sheet.clone();
            c.card.facts.push(f);
        }
        let long =
            "an earlier free-text value that is far longer than a card line should be ".repeat(3);
        let earlier = |i: usize, level: Level| Side {
            sheet: format!("2025-0{}-01-earlier-sheet-with-a-long-name-{i}", i + 1),
            value: Value::Text(format!("{long}{i}")),
            unit: None,
            level,
        };
        c.card.facts[0].before = vec![
            earlier(1, Level::Estimate),
            earlier(2, Level::Document),
            earlier(3, Level::User),
            earlier(4, Level::Document),
        ];
        let line = fact_line(&c.card.facts[0], &[], "", true);
        assert!(line.contains(" [est] in 2025-02-01-earlier"), "{line}");
        assert!(line.contains(" [user] in 2025-04-01-earlier"), "{line}");
        assert!(line.contains("... [est] in"), "cut: {line}");
        assert!(line.ends_with(", ... 1 more)"), "{line}");
        assert!(!line.contains(&long), "a long value is cut: {line}");
        assert!(!fact_line(&c.card.facts[0], &[], "", false).contains("before"));
        let v = case_view(c);
        let text = v.render_text();
        eprintln!("{} characters:\n{text}", text.chars().count());
        assert!(text.chars().count() <= CARD_BUDGET, "{text}");
        assert!(!text.contains("more facts"), "{text}");
        for i in 0..18 {
            assert!(
                text.contains(&format!("fee_{i:02} = 12.50 EUR")),
                "{i}: {text}"
            );
        }
    }

    #[test]
    fn over_the_budget_important_facts_are_kept() {
        // 30 facts over 5 sheets, unevenly, with long values: far over the
        // budget.
        let long = "a long free-text value that fills the line ".repeat(2);
        let mut c = card_with_sheets(&[12, 8, 5, 3, 2], long.trim());
        let sheet = |i: usize| format!("2026-0{}-01-case-sheet-{i}", i + 1);
        // On the last sheet, alphabetically last: a disputed fact, a user
        // fact, a payment fact and a date.
        let mut disputed = card_cases::fact("zz_disputed", "65.00", "EUR");
        disputed.disputed = true;
        disputed.competing = vec![Side {
            sheet: sheet(3),
            value: Value::Number("60".parse().unwrap()),
            unit: Some("EUR".into()),
            level: Level::Document,
        }];
        let mut user = card_cases::fact("zz_user", "3", "months");
        user.level = Level::User;
        let fee = card_cases::fact("zz_monthly_fee", "9.90", "EUR");
        let mut date = card_cases::fact("zz_date", "1", "EUR");
        date.value = Value::Date(d("2027-01-31"));
        date.unit = None;
        for mut f in [disputed, user, fee, date] {
            f.sheet = sheet(4);
            c.card.facts.push(f);
        }
        let v = case_view(c);
        let text = v.render_text();
        let n = text.chars().count();
        eprintln!("{n} characters:\n{text}");
        assert!(n <= CARD_BUDGET, "{n}");
        for k in [
            "  zz_disputed = 65.00 EUR DISPUTED",
            "  zz_user = 3 months [user]",
            "  zz_monthly_fee = 9.90 EUR",
            "  zz_date = 2027-01-31",
        ] {
            assert!(text.contains(k), "{k}: {text}");
        }
        // The rest by key until the budget is used, then the names left out.
        assert!(text.contains("  detail_0_00 = "), "{text}");
        assert!(!text.contains("  detail_4_01 = "), "{text}");
        let shown = text.matches("  detail_").count();
        assert!(
            text.contains(&format!(
                "\n... {} more facts; ask with key: detail_0_",
                30 - shown
            )),
            "{text}"
        );
        // JSON keeps all of them.
        assert_eq!(v.card.facts.len(), 34);
    }

    #[test]
    fn a1_compares_with_the_latest_booking() {
        let text = case_text(card_cases::amount_changed("50.00"));
        eprintln!("A1 fact 50.00:\n{text}");
        assert!(text.contains(
            "Beispiel Strom GmbH: monthly -55.00 EUR (changed from 50.00 to 55.00 EUR on 2026-11-05), collected by the payee, last 2026-11-05, next 2026-12-07\n"
        ), "{text}");
        assert!(text.contains(
            "    monthly_advance 50.00 matches the amount before the change on 2026-11-05; booked now 55.00 EUR\n"
        ), "{text}");
        assert!(
            !text.contains("agrees") && !text.contains("MISMATCH"),
            "{text}"
        );
        let text = case_text(card_cases::amount_changed("55.00"));
        eprintln!("A1 fact 55.00:\n{text}");
        assert!(
            text.contains("    agrees: monthly_advance = booked 55.00 EUR\n"),
            "{text}"
        );
    }

    #[test]
    fn a2_two_contracts_at_one_insurer() {
        let text = case_text(card_cases::two_policies_by_ref());
        eprintln!("A2 by ref:\n{text}");
        assert!(text.contains(
            "  Beispiel Versicherung AG: monthly -12.50 EUR, collected by the payee, last 2026-11-01, next 2026-12-01\n    agrees: monthly_premium = booked 12.50 EUR\n"
        ), "{text}");
        // The other policy's series carries the other subject's ref: left out.
        assert!(!text.contains("38.00"), "{text}");
        let text = case_text(card_cases::two_policies_no_ref());
        eprintln!("A2 no ref:\n{text}");
        assert_eq!(
            text.matches("    2 series at this payee, not compared\n")
                .count(),
            2,
            "{text}"
        );
        assert!(text.contains(
            "  facts not compared: monthly_premium (2 series at this payee; one of them books 12.50 EUR)\n"
        ), "{text}");
        assert!(
            !text.contains("agrees") && !text.contains("MISMATCH"),
            "{text}"
        );
    }

    /// Yen and euros may share their minor units: the hint names no
    /// booking of another currency.
    #[test]
    fn a2_the_booking_named_is_of_the_facts_currency() {
        let mut case = card_cases::two_policies_no_ref();
        case.card
            .facts
            .push(fact("monthly_fee", "1250", Some("JPY")));
        let text = case_text(case);
        assert!(
            text.contains("one of them books 12.50 EUR") && !text.contains("books 1250"),
            "{text}"
        );
    }

    #[test]
    fn a2_another_subjects_ref_without_own_ref_leaves_the_series_out() {
        // Card without a ref in purposes, other subject's ref on the KFZ
        // series: only the household series is a candidate and compared.
        let mut c = card_cases::two_policies_no_ref();
        c.others = vec![("car".into(), "policy_no".into(), "KFZ-2002".into())];
        let text = case_text(c);
        assert!(
            text.contains("    agrees: monthly_premium = booked 12.50 EUR\n"),
            "{text}"
        );
        assert!(!text.contains("38.00"), "{text}");
    }

    #[test]
    fn a3_names_that_only_look_equal() {
        let text = case_text(card_cases::number_in_name());
        eprintln!("A3 number:\n{text}");
        assert!(text.ends_with(
            "bank: no recurring series matches Parkhaus 1 Beispielstadt or the refs; similar payee, not linked: Parkhaus 2 Beispielstadt; not compared: monthly_fee\n"
        ), "{text}");
        let text = case_text(card_cases::legal_form());
        eprintln!("A3 legal form:\n{text}");
        assert!(text.ends_with(
            "bank: no recurring series matches Beispiel Sport AG or the refs; similar payee, not linked: Beispiel Sport GmbH; not compared: monthly_fee\n"
        ), "{text}");
    }

    #[test]
    fn a4_ref_at_another_payee_is_only_a_possible_match() {
        let text = case_text(card_cases::debt_collector());
        eprintln!("A4:\n{text}");
        assert!(text.contains(
            "  Inkasso Beispiel GmbH: monthly -50.00 EUR, collected by the payee, last 2026-11-12, next 2026-12-14\n    possible match by ref customer_no in purpose, not compared\n"
        ), "{text}");
        assert!(
            text.contains("    agrees: monthly_fee = booked 29.99 EUR\n"),
            "{text}"
        );
        assert!(!text.contains("MISMATCH"), "{text}");
        let BankSection::Checked { series, .. } = case_view(card_cases::debt_collector()).bank
        else {
            panic!("checked expected");
        };
        assert_eq!(series[1].link, LinkStrength::Possible);
    }

    #[test]
    fn r1_two_refs_at_a_shortened_payee_name_link_strongly() {
        let text = case_text(card_cases::ref_linked_lease());
        eprintln!("R1 shape:\n{text}");
        assert!(text.contains(
            "  BW Mitarbeiter Fahrzeuge: monthly -500.00 EUR, collected by the payee, last 2026-11-01, next 2026-12-01 (linked by refs lastschrift_vertrag, kennzeichen in purpose)\n    agrees: monthly_rate = booked 500.00 EUR\n"
        ), "{text}");
    }

    #[test]
    fn r1_one_short_ref_needs_a_shared_name_word_and_consistency() {
        // Shared distinctive word "muellerhaus": compared.
        let text = case_text(card_cases::short_ref("MUELLERHAUS HV", false));
        eprintln!("R1 short ref, shared name:\n{text}");
        assert!(text.contains("(linked by ref object_no in purpose)\n    agrees: monthly_rent = booked 750.00 EUR\n"), "{text}");
        // No shared word, ref shorter than eight: possible only.
        let text = case_text(card_cases::short_ref("Hausverwaltung Nord", false));
        eprintln!("R1 short ref, other name:\n{text}");
        assert!(
            text.contains("    possible match by ref object_no in purpose, not compared\n"),
            "{text}"
        );
        assert!(
            !text.contains("agrees") && !text.contains("MISMATCH"),
            "{text}"
        );
        // The ref in only the latest of the last three bookings: possible only.
        let text = case_text(card_cases::short_ref("MUELLERHAUS HV", true));
        eprintln!("R1 short ref, once:\n{text}");
        assert!(
            text.contains("    possible match by ref object_no in purpose, not compared\n"),
            "{text}"
        );
        assert!(
            !text.contains("agrees") && !text.contains("MISMATCH"),
            "{text}"
        );
    }

    #[test]
    fn r1_one_long_ref_at_another_name_stays_possible() {
        // The debt collector quotes the 8-digit customer number in every
        // booking. With or without the own payee's bookings it is a
        // possible match, never compared.
        for own_payee in [true, false] {
            let mut c = card_cases::debt_collector();
            if !own_payee {
                c.txns.retain(|t| t.payee.starts_with("Inkasso"));
            }
            let v = case_view(c);
            let text = v.render_text();
            assert!(
                text.contains("  Inkasso Beispiel GmbH: monthly -50.00 EUR, collected by the payee, last 2026-11-12, next 2026-12-14\n    possible match by ref customer_no in purpose, not compared\n"),
                "{own_payee}: {text}"
            );
            assert!(!text.contains("MISMATCH"), "{own_payee}: {text}");
            let BankSection::Checked { series, .. } = &v.bank else {
                panic!("checked expected");
            };
            assert!(
                series
                    .iter()
                    .filter(|s| s.view.counterparty.starts_with("Inkasso"))
                    .all(|s| s.link == LinkStrength::Possible)
            );
        }
    }

    #[test]
    fn r4a_several_subjects_at_one_payee_only_an_equal_amount_assigns() {
        let text = case_text(card_cases::two_subjects_one_payee("phone-a", "30.00"));
        eprintln!("R4 A, 30.00:\n{text}");
        assert!(text.contains(
            "    agrees: monthly_fee = booked 30.00 EUR (2 subjects at this payee; assigned by equal amount)\n"
        ), "{text}");
        let text = case_text(card_cases::two_subjects_one_payee("phone-b", "45.00"));
        eprintln!("R4 A, 45.00:\n{text}");
        assert!(
            text.contains(
                "    2 subjects at this payee (phone-a, phone-b), not compared; booked 30.00 EUR\n"
            ),
            "{text}"
        );
        assert!(
            !text.contains("MISMATCH") && !text.contains("agrees"),
            "{text}"
        );
        assert!(
            text.ends_with("  facts not compared: monthly_fee (2 subjects at this payee)\n"),
            "{text}"
        );
        // With no other subject at the payee the mismatch is a firm claim.
        let mut c = card_cases::two_subjects_one_payee("phone-b", "45.00");
        c.subjects.clear();
        assert!(case_text(c).contains("MISMATCH: monthly_fee 45.00 on the card, booked 30.00 EUR"));
    }

    #[test]
    fn r4b_ref_only_links_say_differs_never_mismatch() {
        let text = case_text(card_cases::loan_and_insurer_product());
        eprintln!("R4 B loan and insurer:\n{text}");
        assert!(
            text.contains("    agrees: monthly_rate = booked 350.00 EUR\n"),
            "{text}"
        );
        assert!(text.contains(
            "  Beispiel Kreditschutz Versicherung: monthly -19.90 EUR, collected by the payee, last 2026-11-01, next 2026-12-01 (linked by refs loan_no, customer_no in purpose)\n    differs: monthly_rate 350.00 on the card, booked 19.90 EUR; linked by refs only, payee name differs - check whether this series is this contract\n"
        ), "{text}");
        assert!(!text.contains("MISMATCH"), "{text}");
        let text = case_text(card_cases::collector_with_both_refs());
        eprintln!("R4 B collector:\n{text}");
        assert!(
            text.contains("    agrees: monthly_rate = booked 500.00 EUR\n"),
            "{text}"
        );
        assert!(text.contains(
            "    differs: monthly_rate 500.00 on the card, booked 85.00 EUR; linked by refs only, payee name differs - check whether this series is this contract\n"
        ), "{text}");
        assert!(!text.contains("MISMATCH"), "{text}");
        // The real shape still agrees.
        assert!(
            case_text(card_cases::ref_linked_lease())
                .contains("    agrees: monthly_rate = booked 500.00 EUR\n")
        );
        // A ref with a hyphenated suffix in the purpose is another number.
        let text = case_text(card_cases::hyphen_suffix());
        eprintln!("R4 B hyphen:\n{text}");
        assert!(
            text.contains(
                "bank: no recurring series matches Muellerhaus Immobilien GmbH or the refs"
            ),
            "{text}"
        );
    }

    #[test]
    fn r4c_one_booking_with_refs_of_two_subjects() {
        for (subject, fee) in [("household", "80.00"), ("liability", "30.00")] {
            let text = case_text(card_cases::combined_booking(subject));
            eprintln!("R4 C {subject}:\n{text}");
            assert!(
                text.contains(&format!("  monthly_premium = {fee} EUR\n")),
                "{text}"
            );
            assert!(text.contains(
                "    this series carries refs of 2 subjects (household, liability), not compared individually; booked 110.00 EUR; equals the sum of their payment facts\n"
            ), "{text}");
            assert!(
                !text.contains("MISMATCH") && !text.contains("agrees"),
                "{text}"
            );
        }
        // Without a single payment fact on the other side: no sum claim.
        let mut c = card_cases::combined_booking("household");
        c.subjects[0].payments.push((500, "EUR".into()));
        let text = case_text(c);
        assert!(
            text.contains("not compared individually; booked 110.00 EUR\n"),
            "{text}"
        );
    }

    #[test]
    fn r4e_a_series_of_another_subject_is_named() {
        let text = case_text(card_cases::series_of_another_subject());
        eprintln!("R4 E:\n{text}");
        assert!(
            text.ends_with(
                "bank: a series at this payee belongs to car; not compared: monthly_premium\n"
            ),
            "{text}"
        );
    }

    #[test]
    fn r4d_an_unknown_value_is_shown_or_named_as_unknown() {
        let long = "a long free-text value that fills the line ".repeat(2);
        let mut c = card_with_sheets(&[12, 8, 5, 3, 2], long.trim());
        let mut unknown = card_cases::fact("zz_end_date", "1", "EUR");
        unknown.value = Value::Text("unknown".into());
        unknown.unit = None;
        unknown.sheet = "2026-05-01-case-sheet-4".into();
        c.card.facts.push(unknown);
        let text = case_text(c);
        // Last in line: shown when there is room, else counted as such.
        assert!(
            text.contains(" more facts, 1 of them unknown; ask with key: "),
            "{text}"
        );
        let mut c = card_cases::lapsed();
        for i in 0..150 {
            let mut f = card_cases::fact(&format!("a_{i:02}"), "1", "EUR");
            f.value = Value::Text("unknown".into());
            c.card.facts.push(f);
        }
        let text = case_text(c);
        assert!(text.contains(" (unknown)"), "{text}");
    }

    /// The card of a lease with three sheets and more than sixty facts:
    /// what the person asks first is on it, the rest is named.
    #[test]
    fn a_full_card_answers_the_first_questions_and_names_the_rest() {
        let long = "terms as printed on the back of the contract, second paragraph".to_string();
        let mut c = card_with_sheets(&[20, 20, 12], &long);
        c.card.subject_type = Some("lease".into());
        let sheet = "2026-03-01-case-sheet-2".to_string();
        let mut add = |key: &str, value: Value, unit: Option<&str>| {
            let mut f = card_cases::fact(key, "1", "EUR");
            f.value = value;
            f.unit = unit.map(str::to_string);
            f.sheet = sheet.clone();
            c.card.facts.push(f);
        };
        let n = |s: &str| Value::Number(s.parse().unwrap());
        add("monthly_rate", n("271.30"), Some("EUR"));
        add("term_months", n("24"), Some("months"));
        add("mileage_per_year", n("12000"), Some("km"));
        add("end_date", Value::Date(d("2028-10-31")), None);
        add("residual_value", n("9100"), Some("EUR"));
        add("excess_km_charge", n("0.09"), Some("EUR"));
        add("transfer_fee", Value::Text("unknown".into()), None);
        add("registration_fee", Value::Text("unknown".into()), None);
        add("a_note", n("65"), Some("EUR"));
        let last = c.card.facts.len() - 1;
        c.card.facts[last].disputed = true;
        c.card.facts[last].competing = vec![Side {
            sheet: "2026-02-01-case-sheet-1".into(),
            value: n("66"),
            unit: Some("EUR".into()),
            level: Level::Document,
        }];
        // The other text stands beside it also where the budget cut the card.
        let term = |f: &CardFact| f.key == "end_date";
        let end = c.card.facts.iter().position(term).unwrap();
        c.card.facts[end].also = vec![Side {
            sheet: "2026-02-01-case-sheet-1".into(),
            value: Value::Text("end of 2028-10-31".into()),
            unit: None,
            level: Level::Document,
        }];
        let note = "Page 3: ".to_string() + &"per kilometre above the allowance, net ".repeat(8);
        let km = c
            .card
            .facts
            .iter()
            .position(|f| f.key == "excess_km_charge");
        c.card.facts[km.unwrap()].note = Some(note.clone());
        let mut v = case_view(c);
        for (i, day) in ["2026-12-20", "2027-01-15", "2027-03-01", "2027-04-01"]
            .iter()
            .enumerate()
        {
            v.deadlines.push(CardDeadline {
                date: d(day),
                days_until: 1,
                overdue: false,
                what: format!("step {i} of the handover"),
                action: None,
                sheet: sheet.clone(),
                sheet_status: Some(Status::Open),
                per_document: false,
            });
        }
        let text = v.render_text();
        eprintln!("{} characters:\n{text}", text.chars().count());
        assert!(text.chars().count() <= CARD_BUDGET, "{text}");
        for line in [
            "  monthly_rate = 271.30 EUR\n",
            "  term_months = 24 months\n",
            "  mileage_per_year = 12000 km\n",
            "  end_date = 2028-10-31 (also: \"end of 2028-10-31\" in 2026-02-01-case-sheet-1)\n",
            "  a_note = 65 EUR DISPUTED vs 66 EUR (2026-02-01-case-sheet-1)",
            "step 0 of the handover",
            "step 3 of the handover",
            " more facts; ask with key: ",
        ] {
            assert!(text.contains(line), "{line}: {text}");
        }
        // They stand on top, not below the other sheets' small print.
        let first = text.lines().nth(2).unwrap();
        assert_eq!(first, "  monthly_rate = 271.30 EUR", "{text}");
        // A type outside the standard list loses none of them.
        v.card.subject_type = Some("vehicle_lease".into());
        let other = v.render_text();
        assert!(other.contains("  mileage_per_year = 12000 km\n"), "{other}");
        assert!(other.contains("  residual_value = 9100 EUR\n"), "{other}");
        // A key asked for: the whole note, also of a fact left out.
        let one = v.render_key("excess_km_charge");
        assert!(one.starts_with("  0.09 EUR [document] in "), "{one}");
        assert!(one.contains(note.trim()), "{one}");
        assert!(v.render_key("nothing").is_empty());
        let keys = v.keys();
        assert!(
            keys.starts_with("monthly_rate, end_date, term_months, "),
            "{keys}"
        );
        assert_eq!(keys.split(", ").count(), MAX_NAMES, "{keys}");
        assert!(keys.ends_with(" and 51 more"), "{keys}");
    }

    /// A variant of a standard key ranks with it, the gross amount first,
    /// a part of it later; a value of another kind is no variant.
    #[test]
    fn variants_of_a_standard_key_rank_with_it() {
        let mut c = card_cases::lapsed();
        c.card.subject_type = Some("lease".into());
        c.card.facts.clear();
        for key in [
            "a_detail",
            "finance_rate_net",
            "monthly_rate_net",
            "monthly_rate_gross",
            "monthly_rate_notes",
        ] {
            c.card.facts.push(card_cases::fact(key, "10.00", "EUR"));
        }
        let mut km = card_cases::fact("mileage_per_year_agreed", "15000", "km");
        km.value = Value::Number("15000".parse().unwrap());
        c.card.facts.push(km);
        let last = c.card.facts.len() - 2;
        c.card.facts[last].value = Value::Text("see page 2".into());
        c.card.facts[last].unit = None;
        let v = case_view(c);
        let order: Vec<&str> = v
            .fact_order()
            .iter()
            .map(|(_, i)| v.card.facts[*i].key.as_str())
            .collect();
        assert_eq!(
            order[..3],
            [
                "monthly_rate_gross",
                "monthly_rate_net",
                "mileage_per_year_agreed"
            ],
            "{order:?}"
        );
        let at = |k: &str| order.iter().position(|o| *o == k).unwrap();
        assert!(at("finance_rate_net") < at("a_detail"), "{order:?}");
        assert!(
            at("monthly_rate_notes") > at("finance_rate_net"),
            "{order:?}"
        );
    }

    #[test]
    fn near_keys_share_words_or_a_beginning() {
        let held: Vec<String> = [
            "monthly_rate_gross",
            "monthly_rate_net",
            "monthly_fee",
            "end_date",
            "residual_value",
        ]
        .map(String::from)
        .to_vec();
        let near = |k: &str| near_keys(k, &held);
        assert_eq!(near("monthly_rate"), held[..2]);
        assert_eq!(near("Monthly rate"), held[..2]);
        assert_eq!(near("residual"), held[4..]);
        assert_eq!(near("residual_amount"), held[4..]);
        // A period or `date` alone makes no two keys close.
        for far in ["monthly_premium", "start_date", "colour", ""] {
            assert!(near(far).is_empty(), "{far}: {:?}", near(far));
        }
    }

    /// Everything other papers say on a key is in its answer; the card
    /// itself only names other wording.
    #[test]
    fn a_key_shows_what_every_paper_says() {
        let mut c = card_cases::lapsed();
        let side = |value: Value, unit: Option<&str>| Side {
            sheet: "2025-12-01-case-offer".into(),
            value,
            unit: unit.map(str::to_string),
            level: Level::Document,
        };
        c.card.facts[0].also = vec![side(Value::Number("9.91".parse().unwrap()), Some("EUR"))];
        let mut model = card_cases::fact("vehicle_model", "1", "EUR");
        model.value = Value::Text("Q 510".into());
        model.unit = None;
        model.also = vec![side(Value::Text("Q 510 Kombi (used)".into()), None)];
        c.card.facts.push(model);
        let v = case_view(c);
        let text = v.render_text();
        assert!(text.contains("  monthly_fee = 9.90 EUR\n"), "{text}");
        assert!(
            text.contains(
                "  vehicle_model = Q 510 (also: \"Q 510 Kombi (used)\" in 2025-12-01-case-offer)\n"
            ),
            "{text}"
        );
        assert!(!text.contains("DISPUTED"), "{text}");
        let one = v.render_key("monthly_fee");
        assert!(
            one.contains(
                "  also, no contradiction: 9.91 EUR [document] in 2025-12-01-case-offer\n"
            ),
            "{one}"
        );
        assert!(one.contains("Beispielblatt Verlag: monthly"), "{one}");
        assert!(v.render_key("vehicle_model").contains(
            "  reads differently, same meaning?: Q 510 Kombi (used) [document] in 2025-12-01-case-offer\n"
        ));
    }

    /// The bank check rounds as two papers do: a cent agrees and is said,
    /// ten cents are a mismatch.
    #[test]
    fn a_cent_between_paper_and_bank_agrees_and_is_said() {
        let with = |value: &str| {
            let mut c = card_cases::debt_collector();
            c.card.facts[0].value = Value::Number(value.parse().unwrap());
            case_text(c)
        };
        assert!(
            with("30.00")
                .contains("agrees: monthly_fee = booked 29.99 EUR (rounding: 30.00 on the card)"),
            "{}",
            with("30.00")
        );
        assert!(with("30.09").contains("MISMATCH"), "{}", with("30.09"));
        // The key says monthly, the unit a year: not compared, with why.
        let mut c = card_cases::debt_collector();
        c.card.facts[0].value = Value::Number("359.88".parse().unwrap());
        c.card.facts[0].unit = Some("EUR/year".into());
        let text = case_text(c);
        assert!(
            text.contains("names one period in the key and another in the unit"),
            "{text}"
        );
        assert!(!text.contains("MISMATCH"), "{text}");
    }

    /// One deadline on a sheet and in a ledger is one line.
    #[test]
    fn a_deadline_stated_twice_is_one_line_on_the_card() {
        let mut v = view("mobile-55443322");
        let due = |what: &str, action: Option<&str>| europenny_facts::IndexDeadline {
            date: d("2027-08-12"),
            what: what.into(),
            action: action.map(str::to_string),
            file: "vertraege/OPEN.md".into(),
            kind: "ledger".into(),
            mark: EntryMark::Current,
        };
        // The same words with another thing to do stay a line of their own.
        v.index.deadlines = vec![
            due("Ends: minimum term", None),
            due("Minimum term ends", Some("write to the provider")),
            due("Phone goes back", Some("send it")),
        ];
        let text = v.render_text();
        assert_eq!(text.matches("2027-08-12 in").count(), 3, "{text}");
        assert!(text.contains(": Minimum term ends - write to"), "{text}");
        assert!(text.contains("(also in vertraege/OPEN.md)"), "{text}");
        assert!(text.contains(": Phone goes back - "), "{text}");
    }

    #[test]
    fn closed_subject_with_a_payee_still_collecting_gets_a_note() {
        // The A4 card with its sheet closed: the payee still collects.
        let mut c = card_cases::debt_collector();
        c.card.sheets[0].status = Some(Status::Closed);
        let text = case_text(c);
        eprintln!("closed:\n{text}");
        assert!(text.contains(
            "    agrees: monthly_fee = booked 29.99 EUR\n    note: the subject is marked closed, but this payee last collected on 2026-11-03\n"
        ), "{text}");
        // Only the strong link gets it, not the possible match.
        assert_eq!(text.matches("note: ").count(), 1, "{text}");
        // An open sheet beside the closed one: no note.
        let mut c = card_cases::debt_collector();
        c.card.sheets[0].status = Some(Status::Closed);
        let mut open = c.card.sheets[0].clone();
        open.id = "2026-02-01-case-open".into();
        open.status = Some(Status::Open);
        c.card.sheets.push(open);
        assert!(!case_text(c).contains("note: "));
    }

    #[test]
    fn closed_subject_projects_no_next_payment() {
        // A settled contract whose series would otherwise project a debit.
        let open = case_text(card_cases::debt_collector());
        assert!(open.contains(", next "), "{open}");
        // Closed, with a superseded sheet beside it: no expectation.
        let mut c = card_cases::debt_collector();
        c.card.sheets[0].status = Some(Status::Closed);
        let mut old = c.card.sheets[0].clone();
        old.id = "2025-01-01-case-old".into();
        old.status = Some(Status::Superseded);
        c.card.sheets.push(old);
        let text = case_text(c);
        assert!(!text.contains(", next "), "{text}");
        assert!(text.contains(", last 2026-11-03\n"), "{text}");
        // The past bookings and the check stay.
        assert!(text.contains("agrees: monthly_fee"), "{text}");
        // One open sheet brings the projection back.
        let mut c = card_cases::debt_collector();
        c.card.sheets[0].status = Some(Status::Closed);
        let mut live = c.card.sheets[0].clone();
        live.id = "2026-02-01-case-open".into();
        live.status = Some(Status::Open);
        c.card.sheets.push(live);
        assert!(case_text(c).contains(", next "));
        // The view itself.
        let data = BankData::new(card_cases::debt_collector().txns);
        let s = &data.detection().series[0];
        let v = SeriesView::of(s, None).without_projection();
        assert!(v.next_due.is_none() && !v.render(false).contains("next"));
        let json = serde_json::to_string(&v).unwrap();
        assert!(!json.contains("next_due"), "{json}");
        // Far past the grace period: lapsed, but no due date on a closed subject.
        let v = SeriesView::of(s, Date::parse_iso("2027-06-01").ok());
        assert!(v.lapsed && v.next_due.is_some());
        assert!(v.render(false).contains("(was due "));
        let v = v.without_projection();
        assert!(v.lapsed && v.next_due.is_none());
        assert!(
            v.render(false).ends_with("no booking since 2026-11-03"),
            "{}",
            v.render(false)
        );
        let json = serde_json::to_string(&v).unwrap();
        assert!(!json.contains("next_due"), "{json}");
    }

    #[test]
    fn closed_subject_with_a_lapsed_series_gets_no_note() {
        // The newspaper was cancelled and stopped booking: nothing to note.
        let mut c = card_cases::lapsed();
        c.card.sheets[0].status = Some(Status::Closed);
        let text = case_text(c);
        assert!(text.contains("no booking since 2026-05-05\n"), "{text}");
        assert!(!text.contains("was due"), "{text}");
        assert!(!text.contains("note: "), "{text}");
        // Superseded sheets do not count; with no other sheet it is not closed.
        let mut card = card_cases::lapsed().card;
        card.sheets[0].status = Some(Status::Superseded);
        assert!(!subject_closed(&card));
        card.sheets[0].status = Some(Status::Closed);
        let mut old = card.sheets[0].clone();
        old.status = Some(Status::Superseded);
        card.sheets.push(old);
        assert!(subject_closed(&card));
    }

    #[test]
    fn r3_old_changes_are_history() {
        let text = case_text(card_cases::old_change("1040.73"));
        eprintln!("R3 old amount on the card:\n{text}");
        assert!(text.contains(
            "  Beispiel Wasser GmbH: monthly -874.13 EUR, collected by the payee, last 2026-11-03, next 2026-12-03\n    MISMATCH: monthly_advance 1040.73 on the card, booked 874.13 EUR\n"
        ), "{text}");
        assert!(!text.contains("changed from"), "{text}");
        let text = case_text(card_cases::old_change("874.13"));
        assert!(
            text.contains("    agrees: monthly_advance = booked 874.13 EUR\n"),
            "{text}"
        );
        // Inside the window the change still shows (A1 covers the wording).
        let data = BankData::new(card_cases::old_change("874.13").txns);
        let s = &data.detection().series[0];
        let early = SeriesView::of(s, Date::parse_iso("2026-01-15").ok());
        assert!(early.change.is_some());
        assert!(
            SeriesView::of(s, Date::parse_iso("2026-12-04").ok())
                .change
                .is_none()
        );
        assert_eq!(
            change_window_start(Date::parse_iso("2026-12-04").ok()),
            Date::parse_iso("2026-09-05").ok()
        );
    }

    #[test]
    fn a5_like_for_like_only() {
        let text = case_text(card_cases::net_fact());
        eprintln!("A5 net:\n{text}");
        assert!(text.contains(
            "    not compared: monthly_rate_net is net, bookings are gross\n  facts not compared: monthly_rate_net (is net, bookings are gross)\n"
        ), "{text}");
        let text = case_text(card_cases::gross_fact());
        assert!(
            text.contains("    agrees: monthly_rate_gross = booked 119.00 EUR\n"),
            "{text}"
        );
        let text = case_text(card_cases::yearly_fact());
        eprintln!("A5 yearly:\n{text}");
        assert!(
            text.contains("    not compared: premium is yearly, the series monthly\n"),
            "{text}"
        );
        let text = case_text(card_cases::other_currency());
        eprintln!("A5 currency:\n{text}");
        assert!(
            text.contains("    not compared: monthly_rate is in USD, the series in EUR\n"),
            "{text}"
        );
        assert!(
            !text.contains("agrees") && !text.contains("MISMATCH"),
            "{text}"
        );
    }

    #[test]
    fn a6_lapsed_series_says_nothing_booked_since() {
        let text = case_text(card_cases::lapsed());
        eprintln!("A6:\n{text}");
        assert!(text.contains(
            "  Beispielblatt Verlag: monthly -9.90 EUR, collected by the payee, no booking since 2026-05-05 (was due 2026-06-05)\n    agreed with the last booking on 2026-05-05: monthly_fee = 9.90 EUR; nothing booked since\n"
        ), "{text}");
        // Not lapsed within the grace period.
        let mut c = card_cases::lapsed();
        c.as_of = d("2026-06-08");
        let text = case_text(c);
        assert!(
            text.contains("last 2026-05-05, next 2026-06-05\n    agrees:"),
            "{text}"
        );
    }

    #[test]
    fn a6b_no_lapse_after_the_bank_data_ends() {
        // The store's bookings end with the newspaper's last debit: a missed
        // debit cannot be told from data not yet imported.
        let text = case_text(card_cases::lapsed_beyond_the_data());
        assert!(
            text.contains(
                "collected by the payee, last 2026-05-05, next 2026-06-05 (not checked: account ending 7890 has data only up to 2026-05-05)\n    agrees: monthly_fee = booked 9.90 EUR\n"
            ),
            "{text}"
        );
        assert!(
            !text.contains("no booking since") && !text.contains("was due"),
            "{text}"
        );
        // The view itself: past by the date, not lapsed, the end named.
        let det = BankData::new(card_cases::lapsed_beyond_the_data().txns);
        let s = &det.detection().series[0];
        let as_of = Date::parse_iso("2026-12-04").ok();
        let a = det.assessment(as_of.unwrap(), &[]);
        let v = SeriesView::of_with(s, as_of, a.series(&s.id));
        assert!(!v.lapsed);
        assert_eq!(
            v.not_checked.as_deref(),
            Some("account ending 7890 has data only up to 2026-05-05")
        );
        // With the data reaching past the due date it lapses as before.
        let mut txns = card_cases::lapsed_beyond_the_data().txns;
        let mut later = txns[0].clone();
        later.booking_date = Date::parse_iso("2026-11-30").unwrap();
        later.payee = "Anderer Laden".into();
        later.payee_norm = "anderer laden".into();
        later.iban = None;
        later.purpose = None;
        later.amount_minor = -1_234;
        later.id = "later".into();
        txns.push(later);
        let wide = BankData::new(txns);
        let a = wide.assessment(as_of.unwrap(), &[]);
        let v = SeriesView::of_with(s, as_of, a.series(&s.id));
        assert!(v.lapsed && v.not_checked.is_none(), "{v:?}");
        // Not yet past the grace: nothing to say either way.
        let june = Date::parse_iso("2026-06-06").unwrap();
        let a = det.assessment(june, &[]);
        let v = SeriesView::of_with(s, Some(june), a.series(&s.id));
        assert!(!v.lapsed && v.not_checked.is_none(), "{v:?}");
    }

    #[test]
    fn a7_no_silence() {
        let text = case_text(card_cases::german_key());
        eprintln!("A7 german:\n{text}");
        assert!(
            text.contains("    agrees: kaltmiete = booked 950.00 EUR\n"),
            "{text}"
        );
        let text = case_text(card_cases::no_payment_fact());
        eprintln!("A7 none:\n{text}");
        assert!(
            text.contains("    no payment fact recognised for comparison\n"),
            "{text}"
        );
        let text = case_text(card_cases::odd_value());
        eprintln!("A7 decimals:\n{text}");
        assert!(text.contains(
            "    not compared: monthly_rent has more than two decimals\n  facts not compared: monthly_rent (has more than two decimals)\n"
        ), "{text}");
    }

    #[test]
    fn a8_shaky_facts_keep_their_tags_in_the_check() {
        let text = case_text(card_cases::estimate_agrees());
        eprintln!("A8 est:\n{text}");
        assert!(
            text.contains("    agrees: monthly_fee = booked 29.99 EUR (fact is [est])\n"),
            "{text}"
        );
        let text = case_text(card_cases::disputed_agrees());
        eprintln!("A8 disputed:\n{text}");
        assert!(
            text.contains("    agrees: monthly_rate = booked 65.00 EUR (DISPUTED vs 60.00)\n"),
            "{text}"
        );
        let text = case_text(card_cases::unreviewed_agrees());
        eprintln!("A8 unreviewed:\n{text}");
        assert!(
            text.contains("    agrees: monthly_rate = booked 119.00 EUR (UNREVIEWED)\n"),
            "{text}"
        );
    }

    #[test]
    fn print_all_cases() {
        // Writes the after texts next to the before texts for the report.
        let mut out = String::new();
        for c in card_cases::all() {
            let name = c.name;
            let _ = write!(out, "=== {name}\n{}\n", case_text(c));
        }
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/cases-after.txt");
        let _ = std::fs::write(path, out);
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
            // The sheets write `utilities_advance`, an alias of this key.
            text.contains("  nebenkosten_vorauszahlung = 195.00 EUR (beats user 180.00 EUR)\n"),
            "{text}"
        );
        let text = view("liability-88").render_text();
        assert!(
            text.contains("2026-01-25-muster-versicherung-bestaetigung [superseded]:"),
            "{text}"
        );
        // What the superseded sheets stated, where the value changed: the
        // premium twice, the coverage never.
        assert!(
            text.contains(
                "  monthly_premium = 13.40 EUR (before: 12.99 EUR in 2026-01-25-muster-versicherung-bestaetigung, 12.90 EUR in 2026-01-10-muster-versicherung-antrag)\n"
            ),
            "{text}"
        );
        assert!(text.contains("  coverage = 10000000.00 EUR\n"), "{text}");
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
        let issue = europenny_facts::Finding {
            severity: europenny_facts::Severity::Error,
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
        let err = resolve(&fb, "lost", &[]).err().unwrap();
        assert_eq!(
            err,
            "subject `lost` has no readable sheet:\n  2026-01-01-x-bad: YAML does not parse"
        );
        let err = resolve(&fb, "nothing", &[]).err().unwrap();
        assert_eq!(err, "unknown subject `nothing`; closest: lost");
        let empty = FactBase::from_sheets(vec![], vec![]);
        let err = resolve(&empty, "x", &[]).err().unwrap();
        assert_eq!(err, "unknown subject `x`; there are no subjects");
        // An echoed subject stays on one line.
        let err = resolve(&empty, "x\neuropenny: forged", &[]).err().unwrap();
        assert_eq!(
            err,
            "unknown subject `x / europenny: forged`; there are no subjects"
        );
    }

    #[test]
    fn other_subjects_refs_are_collected() {
        let env = env();
        let fb = env.ctx().facts().unwrap();
        let r = resolve(&fb, "gym-beispiel-fitness", &[]).unwrap();
        assert!(
            r.other_refs
                .iter()
                .any(|o| o.subject == "mobile-55443322" && o.tokens == ["55443322"])
        );
        assert!(
            r.other_refs
                .iter()
                .all(|o| o.subject != "gym-beispiel-fitness")
        );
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
        let s = &json["bank"]["series"][0];
        assert_eq!(s["check"]["result"], "mismatch");
        assert_eq!(s["check"]["booked_minor"], 4990);
        assert_eq!(s["check"]["facts"][0]["value_minor"], 4490);
        assert_eq!(s["link"], "strong");
        assert_eq!(s["amount_minor"], -4990);
        assert_eq!(s["lapsed"], false);
        let v = view("lease-4711");
        let json = serde_json::to_value(&v).unwrap();
        assert_eq!(json["deadlines"][0]["overdue"], true);
        assert_eq!(json["deadlines"][0]["days_until"], -14);
        assert_eq!(
            json["bank"]["similar_payees"][0],
            "Beispiel Auto Leasing GmbH"
        );
    }

    fn fact(key: &str, value: &str, unit: Option<&str>) -> CardFact {
        let mut f = card_cases::fact(key, value, unit.unwrap_or("EUR"));
        f.unit = unit.map(str::to_string);
        f
    }

    #[test]
    fn payment_facts_use_the_vocabulary_first() {
        let facts = vec![
            fact("kfz_steuer", "120", Some("EUR")),
            fact("coverage", "100", Some("EUR")),
            fact("monthly_rate_net", "500", Some("EUR")),
            fact("selbstbeteiligung", "150", Some("EUR")),
            fact("custom_rate", "10", Some("EUR")),
        ];
        let p = payment_facts(&facts, &Vocabulary::standard().unwrap());
        let keys: Vec<&str> = p.iter().map(|f| f.key.as_str()).collect();
        // Known keys: money with a recurring cadence only; unknown keys: word rules.
        assert_eq!(keys, ["kfz_steuer", "monthly_rate_net", "custom_rate"]);
        assert_eq!(p[0].cadence, Some(Cadence::Yearly));
        assert!(p[1].net && !p[0].net);
        assert_eq!(p[2].cadence, None);
        // Without a vocabulary the word rules decide everything.
        let p = payment_facts(&facts, &Vocabulary::empty());
        let keys: Vec<&str> = p.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(keys, ["monthly_rate_net", "custom_rate"]);
    }

    #[test]
    fn payment_fact_heuristic() {
        let mut yearly_note = fact("premium", "160.80", Some("EUR"));
        yearly_note.note = Some("pro Jahr".into());
        let facts = vec![
            fact("monthly_rate", "512.40", Some("EUR")),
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
            fact("Monatsbeitrag", "20", Some("EUR")),
            fact("jahresprämie", "120", Some("EUR")),
            fact("leasingrate_netto", "100", Some("EUR")),
            fact("kontofuehrungsgebühr", "4.95", Some("EUR")),
            yearly_note,
            // Not payments: one-off totals, periods, credits, fees and
            // charges without a cadence.
            fact(
                "extension_charge_2026-09-12_to_2026-11-30",
                "310.00",
                Some("EUR"),
            ),
            fact("rent_2026_11", "950.00", Some("EUR")),
            fact("charge", "12.00", Some("EUR")),
            fact("sum_paid", "2340.00", Some("EUR")),
            fact("claims", "80.00", Some("EUR")),
            fact("credit_amount", "212.40", Some("EUR")),
            fact("fee", "5.00", Some("EUR")),
            fact("jahresgebuehr", "60.00", Some("EUR")),
        ];
        let p = payment_facts(&facts, &Vocabulary::standard().unwrap());
        let keys: Vec<&str> = p.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "monthly_rate",
                "premium_yearly",
                "rent_cold",
                "fee_monthly",
                "beitrag",
                "Monatsbeitrag",
                "jahresprämie",
                "leasingrate_netto",
                "premium",
                "jahresgebuehr"
            ]
        );
        assert!(key_has_date("x_2026-09-12_to_2026-11-30"));
        assert!(key_has_date("rent_20261101") && key_has_date("rent_11.2026"));
        assert!(!key_has_date("premium_2026") && !key_has_date("term_36_months"));
        assert_eq!(p[0].minor, Ok(51240));
        assert_eq!(p[0].cadence, Some(Cadence::Monthly));
        assert_eq!(p[1].currency, "EUR");
        assert_eq!(p[1].cadence, Some(Cadence::Yearly));
        // `rent_cold` is an alias of `kaltmiete`, money with a monthly cadence
        // in the vocabulary (the word rules found no cadence in it).
        assert_eq!(p[2].cadence, Some(Cadence::Monthly));
        assert_eq!(p[3].minor, Err("has more than two decimals"));
        assert_eq!(p[4].minor, Err("is zero"));
        assert_eq!(p[5].cadence, Some(Cadence::Monthly));
        assert_eq!(p[6].cadence, Some(Cadence::Yearly));
        assert!(p[7].net);
        assert_eq!(p[8].cadence, Some(Cadence::Yearly));
        assert_eq!(p[9].cadence, Some(Cadence::Yearly));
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
        let mut c = card_cases::card("s", cps.first().copied().unwrap_or(""), refs, facts);
        c.counterparties = cps.iter().map(|c| c.to_string()).collect();
        c
    }

    fn fixture_bank() -> Arc<BankData> {
        let env = env();
        let BankState::Open(bank) = env.ctx().bank().unwrap() else {
            panic!("store expected");
        };
        bank.data
    }

    fn links(card: &SubjectCard, data: &BankData) -> Vec<(String, String, LinkStrength)> {
        link_series(card, &[], &data.detection().series, &data.txns)
            .links
            .into_iter()
            .map(|l| (l.series.counterparty.clone(), l.how, l.strength))
            .collect()
    }

    #[test]
    fn linking_by_name_iban_and_purpose_never_by_part_of_a_name() {
        let data = fixture_bank();
        // A short name that is part of many payees matches none of them.
        let card = card_with(&[], &["Beispiel GmbH"], vec![]);
        assert!(links(&card, &data).is_empty());
        // Customer number in the purpose of another payee: possible only.
        let card = card_with(&[("customer_no", "55443322")], &["Mobilfunk AG"], vec![]);
        let l = links(&card, &data);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].0, "Funknetz Beispiel GmbH");
        assert_eq!(l[0].1, "ref customer_no in purpose");
        assert_eq!(l[0].2, LinkStrength::Possible);
        // IBAN ref: strong.
        let card = card_with(
            &[("iban", "DE00 3333 0000 0000 0000 33")],
            &["Other"],
            vec![],
        );
        let l = links(&card, &data);
        assert_eq!(l[0].0, "Beispiel Auto Leasing GmbH");
        assert_eq!(l[0].1, "ref iban = IBAN");
        assert_eq!(l[0].2, LinkStrength::Strong);
        // Contract number BL-4711 does not match LV-4711/0815.
        let card = card_with(
            &[("contract_no", "BL-4711")],
            &["Beispiel Leasing GmbH"],
            vec![],
        );
        assert!(links(&card, &data).is_empty());
    }

    fn checks(card: &SubjectCard, data: &BankData) -> Vec<String> {
        let BankSection::Checked { series, .. } = cross_check(
            card,
            &[],
            &[],
            data,
            &[],
            d("2026-12-04"),
            &Vocabulary::standard().unwrap(),
        ) else {
            panic!("checked expected");
        };
        series
            .iter()
            .map(|l| check_text(&l.check, &l.view))
            .collect()
    }

    #[test]
    fn checks_cover_competing_sum_earlier_and_cadence() {
        let data = fixture_bank();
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
        assert_eq!(
            checks(&card, &data),
            ["booked 312.45 EUR matches the competing monthly_rate 312.45 from s0, not 312.40"]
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
        assert_eq!(
            checks(&card, &data),
            ["agrees: rent_cold + utilities_advance = booked 1150.00 EUR"]
        );
        // The trial price before the change.
        let card = card_with(
            &[],
            &["Streamflix Digital Ltd"],
            vec![fact("monthly_fee", "0.99", Some("EUR"))],
        );
        let c = checks(&card, &data);
        assert!(
            c[0].starts_with("monthly_fee 0.99 matches the amount before the change on 2026-"),
            "{c:?}"
        );
        assert!(c[0].ends_with("; booked now 27.49 EUR"), "{c:?}");
        // A yearly fact is not compared with a monthly series.
        let card = card_with(
            &[],
            &["Beispiel Fitness GmbH"],
            vec![fact("premium_yearly", "598.80", Some("EUR"))],
        );
        assert_eq!(
            checks(&card, &data),
            ["not compared: premium_yearly is yearly, the series monthly"]
        );
        // Variable salary series: nothing compared.
        let card = card_with(
            &[],
            &["Musterwerk Technik GmbH"],
            vec![fact("monthly_advance", "3000", Some("EUR"))],
        );
        assert_eq!(checks(&card, &data), ["variable amount; not compared"]);
    }

    #[test]
    fn series_view_reports_change_and_lapse() {
        let data = fixture_bank();
        let s = data
            .detection()
            .series
            .iter()
            .find(|s| s.counterparty == "Stadtwerke Musterstadt")
            .unwrap();
        // The change of 2026-03-05 is news in April, history in December.
        let v = SeriesView::of(s, Date::parse_iso("2026-04-01").ok());
        assert_eq!(v.amount_minor, -8600);
        let c = v.change.as_ref().unwrap();
        assert_eq!((c.from_minor, c.to_minor), (7800, 8600));
        let v = SeriesView::of(s, Date::parse_iso("2026-12-04").ok());
        assert_eq!(v.amount_minor, -8600);
        assert!(v.change.is_none());
        assert!(!v.lapsed);
        assert!(
            v.render(true)
                .contains(", obligation, collected by the payee, last ")
        );
        let s = data
            .detection()
            .series
            .iter()
            .find(|s| s.counterparty == "Beispielblatt Verlag GmbH")
            .unwrap();
        let v = SeriesView::of(s, Date::parse_iso("2026-12-04").ok());
        assert!(v.lapsed);
        assert!(
            v.render(false).contains("no booking since 2026-05-"),
            "{}",
            v.render(false)
        );
        assert!(!SeriesView::of(s, None).lapsed);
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
        assert_eq!(level_note_tag(Level::Estimate, Some("n")), " [est: n]");
        assert_eq!(level_tag(Level::Unknown, None), " [level?]");
        assert_eq!(
            value_with_unit(&Value::Text("Unknown".into()), Some("EUR")),
            "unknown"
        );
        assert_eq!(status_flag(None), " [status?]");
        assert_eq!(status_flag(Some(Status::Closed)), " [closed]");
        assert_eq!(to_minor(&"12.5".parse().unwrap(), "EUR"), Some(1250));
        assert_eq!(to_minor(&"-3".parse().unwrap(), "EUR"), Some(300));
        assert_eq!(to_minor(&"0.001".parse().unwrap(), "EUR"), None);
        assert_eq!(currency_of("eur").as_deref(), Some("EUR"));
        assert_eq!(currency_of("km"), None);
        assert_eq!(flags_text(&[]), "");
        assert_eq!(
            flags_text(&["[user]".into(), "UNREVIEWED".into()]),
            " (fact is [user], UNREVIEWED)"
        );
        let mut f = fact("k", "1", None);
        f.newer_unknown = Some("s2".into());
        assert_eq!(
            fact_line(&f, &[], "", true),
            "  k = 1 (later: unknown in s2)"
        );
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
            fact_line(&f, &[beaten, other], "", true),
            "  k = 1 (beats estimate 2) (later: unknown in s2)"
        );
        // Two documents of one date with different values: both shown, an open question.
        let mut f = fact("k", "1", None);
        f.sheet = "s1".into();
        f.same_date = vec![Side {
            sheet: "s2".into(),
            value: Value::Number(2.into()),
            unit: None,
            level: Level::Document,
        }];
        assert_eq!(
            fact_line(&f, &[], "", true),
            "  k = 1 (in s1; same date: 2 in s2)"
        );
    }
}
