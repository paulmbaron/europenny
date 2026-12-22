//! Findings and the check report.

use std::fmt::Write as _;

use chrono::NaiveDate;
use serde::Serialize;

use crate::model::{Level, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum Severity {
    /// Information only: never changes an exit code or blocks a write.
    Info,
    Warning,
    Error,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Info => "info",
            Severity::Warning => "warning",
            Severity::Error => "error",
        }
    }

    /// Errors first, then warnings, then information.
    fn order(self) -> u8 {
        match self {
            Severity::Error => 0,
            Severity::Warning => 1,
            Severity::Info => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum FindingKind {
    /// Structure problem: missing or bad field, id or vault mismatch, bad or looping
    /// supersedes, duplicate key, estimate without note, unknown field name, nothing found.
    Structure,
    /// Equal-level disagreement (values or units) that needs a decision.
    Conflict,
    /// Different-level disagreement, resolved for the higher level.
    LevelResolved,
    /// A newer sheet says `unknown` where an older one had a value.
    UnknownReplaces,
    /// Equal values where one side has a unit and the other has none.
    UnitMissing,
    /// An original listed under `originals` is missing or its content changed.
    Original,
    /// A key written as an alias of a vocabulary key (warning), or two names
    /// for one key with the same value on one sheet (warning; with different
    /// values it is a `Conflict`).
    Alias,
    /// Keys outside the vocabulary, one line per sheet (info).
    UnknownKey,
    /// Two current facts under different keys with the same kind and unit and
    /// values equal, a rounding 0.02 apart, or within 0.01 percent (info).
    PossibleDuplicate,
    /// A known key whose value does not fit its kind (warning).
    KindMismatch,
    /// The sheets of a subject give different subject types (warning).
    SubjectType,
    /// A subject type or document type outside the standard list, or written
    /// as an alias of one (info).
    TypeName,
    /// How a key's scope came about where it could hide something (info): a
    /// key outside the vocabulary taken as per-document from the document
    /// type while another sheet gives another value, a per-fact `scope`
    /// against the vocabulary, or two documents of the same date with
    /// different values.
    Scope,
}

/// The order of findings in a report: errors first, then warnings, then
/// information; within each by subject, key, sheet and message.
pub(crate) fn sort_findings(findings: &mut [Finding]) {
    findings.sort_by(|a, b| {
        (a.severity.order(), &a.subject, &a.key, &a.sheet, &a.message).cmp(&(
            b.severity.order(),
            &b.subject,
            &b.key,
            &b.sheet,
            &b.message,
        ))
    });
}

/// Render a value on one line: line breaks (CR, LF, CRLF, U+0085, U+2028,
/// U+2029) are shown as ` / `, tabs and other control characters as a space.
/// Every text renderer passes sheet values through this, so a value can never
/// forge a line of output.
pub fn one_line(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push_str(" / ");
            }
            '\n' | '\u{85}' | '\u{2028}' | '\u{2029}' => out.push_str(" / "),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// One side of a conflict.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Side {
    pub sheet: String,
    #[serde(flatten)]
    pub value: Value,
    pub unit: Option<String>,
    pub level: Level,
}

impl Side {
    /// `<sheet> (<level> <value> <unit>)`, on one line.
    pub fn render(&self) -> String {
        let unit = self
            .unit
            .as_deref()
            .map(|u| format!(" {u}"))
            .unwrap_or_default();
        one_line(&format!(
            "{} ({} {}{})",
            self.sheet, self.level, self.value, unit
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Finding {
    pub severity: Severity,
    pub kind: FindingKind,
    /// Sheet id (the file name stem when the id is unreadable). For conflicts, the first side.
    pub sheet: String,
    /// Path of that sheet relative to the data folder.
    pub path: Option<String>,
    pub subject: Option<String>,
    pub key: Option<String>,
    /// For level-resolved findings this is the winning side.
    pub a: Option<Side>,
    pub b: Option<Side>,
    pub message: String,
}

impl Finding {
    pub(crate) fn structure(
        severity: Severity,
        sheet: &str,
        path: &str,
        subject: Option<&str>,
        key: Option<&str>,
        msg: String,
    ) -> Self {
        Finding {
            severity,
            kind: FindingKind::Structure,
            sheet: sheet.to_string(),
            path: Some(path.to_string()),
            subject: subject.map(str::to_string),
            key: key.map(str::to_string),
            a: None,
            b: None,
            message: msg,
        }
    }

    pub fn render(&self) -> String {
        let mut s = format!("{}: ", self.severity.as_str());
        if let Some(subj) = &self.subject {
            let _ = write!(s, "[{subj}] ");
        }
        if let Some(k) = &self.key {
            let _ = write!(s, "{k}: ");
        }
        match (&self.a, &self.b) {
            (Some(a), Some(b)) => {
                let _ = write!(s, "{} vs {} - {}", a.render(), b.render(), self.message);
            }
            _ => {
                let _ = write!(s, "{}", self.sheet);
                if let Some(p) = &self.path {
                    let _ = write!(s, " ({p})");
                }
                let _ = write!(s, " - {}", self.message);
            }
        }
        one_line(&s)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UnreviewedSheet {
    pub id: String,
    pub subject: String,
    pub doc_date: Option<NaiveDate>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Report {
    pub sheets_checked: usize,
    pub findings: Vec<Finding>,
    pub unreviewed: Vec<UnreviewedSheet>,
}

impl Report {
    pub fn errors(&self) -> usize {
        self.findings
            .iter()
            .filter(|f| f.severity == Severity::Error)
            .count()
    }

    pub fn warnings(&self) -> usize {
        self.findings
            .iter()
            .filter(|f| f.severity == Severity::Warning)
            .count()
    }

    /// Information lines; they never change the exit code.
    pub fn infos(&self) -> usize {
        self.findings
            .iter()
            .filter(|f| f.severity == Severity::Info)
            .count()
    }

    /// Add findings (for example from [`crate::FactBase::check_originals`]) and
    /// keep the report's order.
    pub fn add_findings(&mut self, more: Vec<Finding>) {
        self.findings.extend(more);
        sort_findings(&mut self.findings);
    }

    /// 0 clean, 1 warnings only, 2 errors. Information does not count.
    pub fn exit_code(&self) -> i32 {
        if self.errors() > 0 {
            2
        } else if self.warnings() > 0 {
            1
        } else {
            0
        }
    }

    pub fn render_text(&self) -> String {
        let mut s = String::new();
        for f in &self.findings {
            let _ = writeln!(s, "{}", f.render());
        }
        if !self.unreviewed.is_empty() {
            let _ = writeln!(s, "unreviewed sheets ({}):", self.unreviewed.len());
            for u in &self.unreviewed {
                let date = u.doc_date.map(|d| d.to_string()).unwrap_or_default();
                let _ = writeln!(
                    s,
                    "{}",
                    one_line(&format!("  {} [{}] {}", u.id, u.subject, date))
                );
            }
        }
        let _ = write!(
            s,
            "{} sheets checked: {} errors, {} warnings, {} unreviewed",
            self.sheets_checked,
            self.errors(),
            self.warnings(),
            self.unreviewed.len()
        );
        let infos = self.infos();
        if infos > 0 {
            let _ = write!(s, ", {infos} info");
        }
        s.push('\n');
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_line_removes_every_line_break_and_control_character() {
        assert_eq!(one_line("a\r\nb\nc\rd"), "a / b / c / d");
        assert_eq!(one_line("a\u{2028}b\u{2029}c\u{85}d"), "a / b / c / d");
        assert_eq!(one_line("a\tb\u{1b}[31mc\0"), "a b [31mc ");
        assert_eq!(
            one_line("Mueller & Co. - 12,50 EUR"),
            "Mueller & Co. - 12,50 EUR"
        );
        let f = Finding {
            severity: Severity::Error,
            kind: FindingKind::Structure,
            sheet: "s\nerror: forged".into(),
            path: None,
            subject: Some("x".into()),
            key: None,
            a: None,
            b: None,
            message: "m\u{2028}error: forged".into(),
        };
        assert_eq!(f.render().lines().count(), 1);
    }
}
