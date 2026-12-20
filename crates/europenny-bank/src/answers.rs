//! The person's answers to findings, and the state a finding is in.
//!
//! A finding is `open` until it is answered. The person answers with one of:
//!
//! | State | Meaning |
//! |---|---|
//! | `seen` | No longer new; nothing else. It stays in the list. |
//! | `explained` | Closed with the person's words; closes this occurrence only and stays in the history. |
//! | `skip_once` | This occurrence is not expected; the series continues. |
//! | `not_applicable` | Never again for this series (for payments: none is expected from then on). |
//!
//! Only answers to a missing payment or a stopped series change what is
//! expected: `skip_once` takes that payment out, `not_applicable` every
//! payment of the series from it on, until a booking of the series dated
//! after the answer arrives (then the series is judged again from that
//! booking on). `not_applicable` on any other kind closes that finding
//! only. A `stale_account` finding takes only `seen` or `explained`: the
//! data of that account ended, which no answer changes; the account-closed
//! statement or an import does.
//!
//! `resolved_by_evidence` is set by the tool only: a booking or document
//! settles the finding, and the finding names it.
//!
//! An answer keeps what it was given for: the finding's severity and the
//! payments it covered. A finding that is more severe than when it was
//! answered, or that covers a payment the answer did not, is open again and
//! says what changed. A finding about a payment that an answer to another
//! finding covered (an uncertain warning answered before the import that
//! confirms it) says so too. Acknowledgements of schema 3 and before were
//! migrated as `seen`; they carry no snapshot and never reopen a finding.

use serde::Serialize;

use crate::date::Date;
use crate::findings::{Finding, FindingKind, Severity};

/// The state of a finding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingState {
    /// Not answered (or open again after a change).
    #[default]
    Open,
    /// The person saw it; it is no longer new.
    Seen,
    /// The person explained it; this occurrence is closed.
    Explained,
    /// This occurrence is not expected; the series continues.
    SkipOnce,
    /// Never again for this series.
    NotApplicable,
    /// A booking or document settles it (set by the tool only).
    ResolvedByEvidence,
}

impl FindingState {
    /// Every state a person can set.
    pub const PERSON: [FindingState; 4] = [
        FindingState::Seen,
        FindingState::Explained,
        FindingState::SkipOnce,
        FindingState::NotApplicable,
    ];

    /// snake_case name.
    pub fn as_str(self) -> &'static str {
        match self {
            FindingState::Open => "open",
            FindingState::Seen => "seen",
            FindingState::Explained => "explained",
            FindingState::SkipOnce => "skip_once",
            FindingState::NotApplicable => "not_applicable",
            FindingState::ResolvedByEvidence => "resolved_by_evidence",
        }
    }

    /// Inverse of [`FindingState::as_str`].
    pub fn parse(s: &str) -> Option<FindingState> {
        [
            FindingState::Open,
            FindingState::Seen,
            FindingState::Explained,
            FindingState::SkipOnce,
            FindingState::NotApplicable,
            FindingState::ResolvedByEvidence,
        ]
        .into_iter()
        .find(|st| st.as_str() == s)
    }

    /// A state the person may set; otherwise why not.
    pub fn person(s: &str) -> Result<FindingState, String> {
        match FindingState::parse(s.trim()) {
            Some(FindingState::ResolvedByEvidence) => Err(
                "resolved_by_evidence is set by the tool only, when a booking or document settles the finding".to_string(),
            ),
            Some(FindingState::Open) | None => Err(format!(
                "state must be one of {}, got {s:?}",
                FindingState::PERSON.map(FindingState::as_str).join(", ")
            )),
            Some(st) => Ok(st),
        }
    }

    /// True when the finding is closed: it leaves the default output.
    pub fn closes(self) -> bool {
        !matches!(self, FindingState::Open | FindingState::Seen)
    }

    /// True when the person must give words with this state.
    pub fn needs_words(self) -> bool {
        self == FindingState::Explained
    }

    /// Whether the person may answer a finding of `kind` with this state:
    /// `None` when yes, else why not and what to do instead. A
    /// `stale_account` finding takes only `seen` or `explained`.
    pub fn refused_for(self, kind: FindingKind) -> Option<String> {
        (kind == FindingKind::StaleAccount
            && !matches!(self, FindingState::Seen | FindingState::Explained))
        .then(|| {
            format!(
                "a stale_account finding takes only seen or explained, not {}: the account's data ended, which no answer changes. If the account is closed, state it (bank close-account, or the account_closed tool, with the person's words); otherwise import a newer export or statement. Nothing was recorded.",
                self.as_str()
            )
        })
    }
}

/// True for the kinds whose answers change which payments are expected: a
/// missing payment and a stopped series.
pub fn changes_expectation(kind: &str) -> bool {
    matches!(kind, "missing_payment" | "stopped_series")
}

/// One answer as stored.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct Answer {
    /// The finding's `ack_key` when answered.
    pub finding_key: String,
    /// The finding's id.
    pub finding_id: String,
    /// The series (or account) the finding is about; empty when migrated.
    pub series_id: String,
    /// The finding's kind (`missing_payment`, ...); empty when migrated.
    pub kind: String,
    /// The finding's expected date, when it had one.
    pub expected_date: Option<Date>,
    /// The state set.
    pub state: FindingState,
    /// The person's words.
    pub words: Option<String>,
    /// The severity when answered; `None` when migrated.
    pub severity: Option<Severity>,
    /// Payments outstanding when answered.
    pub outstanding: Option<usize>,
    /// The payments the finding covered (`<series id>@<expected date>`).
    pub payments: Vec<String>,
    /// When, as given by the caller.
    pub answered_at: String,
    /// Migrated from an acknowledgement of schema 3 or before.
    pub migrated: bool,
}

impl Answer {
    /// The answer to `finding` with `state` and `words`, as stored.
    pub fn to(finding: &Finding, state: FindingState, words: Option<&str>, at: &str) -> Answer {
        Answer {
            finding_key: finding.ack_key.clone(),
            finding_id: finding.id.clone(),
            series_id: finding.series_id.clone(),
            kind: finding.kind.as_str().to_string(),
            expected_date: finding.expected_date,
            state,
            words: words
                .map(|w| w.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|w| !w.is_empty()),
            severity: Some(finding.severity),
            outstanding: finding.outstanding_count,
            payments: finding.payments.clone(),
            answered_at: at.to_string(),
            migrated: false,
        }
    }

    /// An acknowledgement of schema 3 or before, read as `seen`.
    pub fn migrated(finding_key: &str, words: Option<String>, at: &str) -> Answer {
        Answer {
            finding_key: finding_key.to_string(),
            finding_id: finding_key.chars().take(16).collect(),
            series_id: String::new(),
            kind: String::new(),
            expected_date: None,
            state: FindingState::Seen,
            words,
            severity: None,
            outstanding: None,
            payments: Vec::new(),
            answered_at: at.to_string(),
            migrated: true,
        }
    }
}

/// An answer as a finding shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Answered {
    /// The state the person set.
    pub state: FindingState,
    /// The person's words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub words: Option<String>,
    /// When.
    pub answered_at: String,
    /// Migrated from an acknowledgement (it only means seen now).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub migrated: bool,
}

impl Answered {
    fn of(a: &Answer) -> Answered {
        Answered {
            state: a.state,
            words: a.words.clone(),
            answered_at: a.answered_at.clone(),
            migrated: a.migrated,
        }
    }
}

/// The key of one expected payment: `<series id>@<expected date>`.
pub fn payment_key(series_id: &str, expected: Date) -> String {
    format!("{series_id}@{expected}")
}

/// What changed since `a` was given for `f`, or `None` when nothing that
/// matters did.
fn change_since(a: &Answer, f: &Finding) -> Option<String> {
    if a.migrated {
        return None;
    }
    let mut what: Vec<String> = Vec::new();
    if a.finding_key != f.ack_key {
        what.push("the amount changed again".to_string());
    }
    if let Some(was) = a.severity
        && f.severity > was
    {
        what.push(format!(
            "{} now, {} when answered",
            f.severity.as_str(),
            was.as_str()
        ));
    }
    let more: Vec<&str> = f
        .payments
        .iter()
        .filter(|p| !a.payments.contains(p))
        .filter_map(|p| p.rsplit('@').next())
        .collect();
    if !more.is_empty() {
        what.push(format!(
            "{} more expected {} since the answer ({})",
            more.len(),
            if more.len() == 1 {
                "payment"
            } else {
                "payments"
            },
            more.join(", ")
        ));
    }
    (!what.is_empty()).then(|| {
        format!(
            "open again: {} (answered {} on {})",
            what.join("; "),
            a.state.as_str(),
            day_of(&a.answered_at)
        )
    })
}

/// The date part of a time as given.
pub(crate) fn day_of(at: &str) -> &str {
    at.get(..10).unwrap_or(at)
}

/// The words a kind is read as in a change note.
fn kind_words(kind: &str) -> &str {
    match kind {
        "missing_payment" => "a missing payment",
        "stopped_series" => "a stopped series",
        "stale_account" => "a payment that could not be checked",
        "duplicate_payment" => "a duplicate",
        _ => "another finding",
    }
}

/// Apply `answers` (oldest first) to `findings`: each takes the state of
/// its latest answer unless it changed since (then it is open again and
/// says what changed). A `not_applicable` answer to a missing payment or a
/// stopped series closes every finding of its kind for its series; on any
/// other kind it closes the answered finding only. A finding about a
/// payment another finding's answer covered says what it was then. State
/// the tool set (`resolved_by_evidence`) is kept.
pub fn apply_answers(findings: &mut [Finding], answers: &[Answer]) {
    for f in findings.iter_mut() {
        if f.state == FindingState::ResolvedByEvidence {
            continue;
        }
        if answers.iter().any(|a| {
            a.state == FindingState::NotApplicable
                && changes_expectation(&a.kind)
                && !a.series_id.is_empty()
                && a.series_id == f.series_id
                && a.kind == f.kind.as_str()
        }) {
            f.state = FindingState::NotApplicable;
            f.answered = answers
                .iter()
                .rev()
                .find(|a| a.series_id == f.series_id && a.kind == f.kind.as_str())
                .map(Answered::of);
            continue;
        }
        if let Some(a) = answers.iter().rev().find(|a| a.finding_id == f.id) {
            f.answered = Some(Answered::of(a));
            match change_since(a, f) {
                Some(c) => {
                    f.state = FindingState::Open;
                    f.changed = Some(c);
                }
                None => f.state = a.state,
            }
            continue;
        }
        if let Some(a) = answers.iter().rev().find(|a| {
            a.kind != f.kind.as_str() && f.payments.iter().any(|p| a.payments.contains(p))
        }) {
            let was = kind_words(&a.kind);
            f.changed = Some(format!(
                "was {was} (answered {} on {}); now {}",
                a.state.as_str(),
                day_of(&a.answered_at),
                match f.kind {
                    FindingKind::MissingPayment => "missing",
                    FindingKind::StoppedSeries => "stopped",
                    _ => f.kind.as_str(),
                }
            ));
        }
    }
}

/// How long the migration notice shows.
pub const NOTICE_UNTIL: &str = "This note shows until a bank command that writes (an import or an answer) records it as shown; reading never does.";

/// The note for migrated acknowledgements: how many current findings they
/// answer, which now only count as seen and are visible again. Shown until
/// a writing command records it ([`crate::Store::migration_notice_shown`]).
pub fn migration_notice(findings: &[Finding]) -> Option<String> {
    let n = findings
        .iter()
        .filter(|f| !f.historic && f.answered.as_ref().is_some_and(|a| a.migrated))
        .count();
    (n > 0).then(|| {
        format!(
            "Old acknowledgements now only mean seen: {n} {} answered before {} visible again. Answer {} with seen, explained, skip_once or not_applicable. {NOTICE_UNTIL}",
            if n == 1 { "finding" } else { "findings" },
            if n == 1 { "is" } else { "are" },
            if n == 1 { "it" } else { "each" },
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::findings::{FindingKind, Severity, finding_id};
    use crate::model::Direction;

    fn finding(kind: FindingKind, severity: Severity, payments: &[&str]) -> Finding {
        let id = finding_id("s1", kind, "2026-10-01");
        Finding {
            ack_key: id.clone(),
            id,
            kind,
            severity,
            historic: false,
            state: FindingState::Open,
            answered: None,
            changed: None,
            evidence: None,
            coverage: None,
            payments: payments.iter().map(|p| p.to_string()).collect(),
            series_id: "s1".into(),
            counterparty: "Vermietung Seeblick".into(),
            direction: Direction::Debit,
            cadence: None,
            initiator: None,
            currency: "EUR".into(),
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
            message: "m".into(),
        }
    }

    #[test]
    fn states_parse_and_only_the_person_states_are_settable() {
        for st in FindingState::PERSON {
            assert_eq!(FindingState::person(st.as_str()), Ok(st));
        }
        assert!(
            FindingState::person("resolved_by_evidence")
                .unwrap_err()
                .contains("tool only")
        );
        assert!(FindingState::person("open").is_err());
        assert!(FindingState::person("acknowledged").is_err());
        assert!(FindingState::Explained.closes() && !FindingState::Seen.closes());
        assert!(FindingState::Explained.needs_words() && !FindingState::Seen.needs_words());
        assert_eq!(
            FindingState::parse("resolved_by_evidence"),
            Some(FindingState::ResolvedByEvidence)
        );
    }

    #[test]
    fn an_answer_holds_until_the_finding_gets_worse() {
        let f = finding(
            FindingKind::MissingPayment,
            Severity::Warning,
            &["s1@2026-10-01"],
        );
        let a = Answer::to(
            &f,
            FindingState::Seen,
            Some("  I  know "),
            "2026-10-20T08:00:00Z",
        );
        assert_eq!(a.words.as_deref(), Some("I know"));
        let mut same = [f.clone()];
        apply_answers(&mut same, std::slice::from_ref(&a));
        assert_eq!(same[0].state, FindingState::Seen);
        assert!(same[0].changed.is_none());
        // More severe: open again, saying why.
        let mut worse = [finding(
            FindingKind::MissingPayment,
            Severity::Alert,
            &["s1@2026-10-01"],
        )];
        apply_answers(&mut worse, std::slice::from_ref(&a));
        assert_eq!(worse[0].state, FindingState::Open);
        assert_eq!(
            worse[0].changed.as_deref(),
            Some("open again: alert now, warning when answered (answered seen on 2026-10-20)")
        );
        // A payment more: open again.
        let mut more = [finding(
            FindingKind::MissingPayment,
            Severity::Warning,
            &["s1@2026-10-01", "s1@2026-11-01"],
        )];
        apply_answers(&mut more, std::slice::from_ref(&a));
        assert!(
            more[0].changed.as_deref().is_some_and(
                |c| c.contains("1 more expected payment since the answer (2026-11-01)")
            )
        );
        let json = serde_json::to_value(&more[0]).unwrap();
        assert_eq!(json["state"], "open");
        assert_eq!(json["answered"]["state"], "seen");
    }

    #[test]
    fn another_findings_answer_is_named_and_not_applicable_closes_the_kind() {
        let stale = {
            let mut f = finding(
                FindingKind::StaleAccount,
                Severity::Warning,
                &["s1@2026-10-01"],
            );
            f.id = "aaaa".into();
            f.ack_key = "aaaa".into();
            f
        };
        let a = Answer::to(&stale, FindingState::Seen, None, "2026-10-20T08:00:00Z");
        let mut now = [finding(
            FindingKind::MissingPayment,
            Severity::Alert,
            &["s1@2026-10-01"],
        )];
        apply_answers(&mut now, &[a]);
        assert_eq!(now[0].state, FindingState::Open);
        assert_eq!(
            now[0].changed.as_deref(),
            Some(
                "was a payment that could not be checked (answered seen on 2026-10-20); now missing"
            )
        );
        let change = finding(FindingKind::AmountChange, Severity::Info, &[]);
        let na = Answer::to(&change, FindingState::NotApplicable, None, "t");
        let mut later = [{
            let mut f = finding(FindingKind::AmountChange, Severity::Warning, &[]);
            f.id = "bbbb".into();
            f
        }];
        // not_applicable on any kind but a missing payment or a stopped
        // series closes the answered finding only.
        apply_answers(&mut later, std::slice::from_ref(&na));
        assert_eq!(later[0].state, FindingState::Open);
        let mut same = [change.clone()];
        apply_answers(&mut same, &[na]);
        assert_eq!(same[0].state, FindingState::NotApplicable);
        // On a missing payment it closes every one of the series.
        let gap = finding(FindingKind::MissingPayment, Severity::Warning, &[]);
        let na = Answer::to(&gap, FindingState::NotApplicable, None, "t");
        let mut next = [{
            let mut f = finding(FindingKind::MissingPayment, Severity::Warning, &[]);
            f.id = "cccc".into();
            f
        }];
        apply_answers(&mut next, &[na]);
        assert_eq!(next[0].state, FindingState::NotApplicable);
    }

    #[test]
    fn a_stale_account_takes_only_seen_or_explained() {
        for st in [FindingState::SkipOnce, FindingState::NotApplicable] {
            let why = st.refused_for(FindingKind::StaleAccount).unwrap();
            assert!(why.contains("bank close-account"), "{why}");
            assert!(why.contains("account_closed"), "{why}");
            assert!(why.contains("import a newer export"), "{why}");
            assert!(st.refused_for(FindingKind::MissingPayment).is_none());
        }
        for st in [FindingState::Seen, FindingState::Explained] {
            assert!(st.refused_for(FindingKind::StaleAccount).is_none());
        }
        assert!(changes_expectation("missing_payment") && changes_expectation("stopped_series"));
        assert!(!changes_expectation("duplicate_payment") && !changes_expectation("stale_account"));
    }

    #[test]
    fn migrated_acknowledgements_only_mean_seen_and_are_counted() {
        let f = finding(
            FindingKind::MissingPayment,
            Severity::Alert,
            &["s1@2026-10-01"],
        );
        let old = Answer::migrated(&f.id, Some("paid by hand".into()), "t0");
        assert_eq!(old.finding_id, f.id);
        let mut list = [f];
        apply_answers(&mut list, &[old]);
        assert_eq!(list[0].state, FindingState::Seen);
        assert!(list[0].changed.is_none());
        assert_eq!(
            migration_notice(&list),
            Some(format!(
                "Old acknowledgements now only mean seen: 1 finding answered before is visible again. Answer it with seen, explained, skip_once or not_applicable. {NOTICE_UNTIL}"
            ))
        );
        assert_eq!(
            payment_key("s", Date::parse_iso("2026-01-02").unwrap()),
            "s@2026-01-02"
        );
    }
}
