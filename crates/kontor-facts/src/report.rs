//! Findings and the check report.

use std::fmt::Write as _;

use chrono::NaiveDate;
use serde::Serialize;

use crate::model::{Level, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Warning,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    /// Missing field, id or vault mismatch, bad supersedes, duplicate key, estimate without note.
    Structure,
    /// Equal-level disagreement that needs a decision.
    Conflict,
    /// Different-level disagreement, resolved for the higher level.
    LevelResolved,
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
    fn render(&self) -> String {
        let unit = self
            .unit
            .as_deref()
            .map(|u| format!(" {u}"))
            .unwrap_or_default();
        format!("{} ({} {}{})", self.sheet, self.level, self.value, unit)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Finding {
    pub severity: Severity,
    pub kind: FindingKind,
    /// For structure findings the sheet path (or id if known); for conflicts the winning/first sheet id.
    pub sheet: String,
    pub subject: Option<String>,
    pub key: Option<String>,
    /// For level-resolved findings this is the winning side.
    pub a: Option<Side>,
    pub b: Option<Side>,
    pub message: String,
}

impl Finding {
    pub(crate) fn structure(
        sheet: &str,
        subject: Option<&str>,
        key: Option<&str>,
        msg: String,
    ) -> Self {
        Finding {
            severity: Severity::Error,
            kind: FindingKind::Structure,
            sheet: sheet.to_string(),
            subject: subject.map(str::to_string),
            key: key.map(str::to_string),
            a: None,
            b: None,
            message: msg,
        }
    }

    pub fn render(&self) -> String {
        let sev = match self.severity {
            Severity::Warning => "warning",
            Severity::Error => "error",
        };
        let mut s = format!("{sev}: ");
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
                let _ = write!(s, "{} - {}", self.sheet, self.message);
            }
        }
        s
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UnreviewedSheet {
    pub id: String,
    pub subject: String,
    pub doc_date: NaiveDate,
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

    /// 0 clean, 1 warnings only, 2 errors.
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
                let _ = writeln!(s, "  {} [{}] {}", u.id, u.subject, u.doc_date);
            }
        }
        let _ = writeln!(
            s,
            "{} sheets checked: {} errors, {} warnings, {} unreviewed",
            self.sheets_checked,
            self.errors(),
            self.warnings(),
            self.unreviewed.len()
        );
        s
    }
}
