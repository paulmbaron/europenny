//! Typed model of a fact sheet. See docs/SCHEMA.md.

use std::collections::BTreeMap;
use std::fmt;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::Serialize;

/// Where a fact comes from. A higher rank beats a lower one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Document,
    User,
    Estimate,
}

impl Level {
    /// Higher is stronger: document 3, user 2, estimate 1.
    pub fn rank(self) -> u8 {
        match self {
            Level::Document => 3,
            Level::User => 2,
            Level::Estimate => 1,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Level::Document => "document",
            Level::User => "user",
            Level::Estimate => "estimate",
        }
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A scalar fact value. Numbers are exact decimals; `635.1` equals `635.10`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "lowercase")]
pub enum Value {
    Number(Decimal),
    Text(String),
    Date(NaiveDate),
    Bool(bool),
}

impl Value {
    /// The string `unknown` never conflicts with anything.
    pub fn is_unknown(&self) -> bool {
        matches!(self, Value::Text(s) if s.eq_ignore_ascii_case("unknown"))
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Number(d) => write!(f, "{d}"),
            Value::Text(s) => f.write_str(s),
            Value::Date(d) => write!(f, "{d}"),
            Value::Bool(b) => write!(f, "{b}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Fact {
    pub key: String,
    #[serde(flatten)]
    pub value: Value,
    pub unit: Option<String>,
    pub level: Level,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Deadline {
    pub date: NaiveDate,
    pub what: String,
    pub action: Option<String>,
    pub done: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SheetType {
    Contract,
    Confirmation,
    Invoice,
    Settlement,
    Notice,
    Policy,
    Tariff,
    Payslip,
    Statement,
    Tax,
    Letter,
}

impl SheetType {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "contract" => Self::Contract,
            "confirmation" => Self::Confirmation,
            "invoice" => Self::Invoice,
            "settlement" => Self::Settlement,
            "notice" => Self::Notice,
            "policy" => Self::Policy,
            "tariff" => Self::Tariff,
            "payslip" => Self::Payslip,
            "statement" => Self::Statement,
            "tax" => Self::Tax,
            "letter" => Self::Letter,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Open,
    Closed,
    Superseded,
}

impl Status {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "open" => Self::Open,
            "closed" => Self::Closed,
            "superseded" => Self::Superseded,
            _ => return None,
        })
    }
}

/// The person's approval: `false` (draft) or the date of review.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Reviewed {
    Draft(bool),
    On(NaiveDate),
}

impl Reviewed {
    pub fn is_reviewed(&self) -> bool {
        matches!(self, Reviewed::On(_))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Sheet {
    pub id: String,
    pub title: String,
    pub vault: String,
    #[serde(rename = "type")]
    pub doc_type: SheetType,
    pub subject: String,
    pub counterparty: String,
    pub doc_date: NaiveDate,
    pub received: Option<NaiveDate>,
    pub source: Vec<String>,
    pub pages_seen: Option<String>,
    pub refs: BTreeMap<String, String>,
    pub status: Status,
    pub supersedes: Vec<String>,
    pub reviewed: Reviewed,
    pub generated_by: Option<String>,
    pub tax: Option<String>,
    pub facts: Vec<Fact>,
    pub deadlines: Vec<Deadline>,
    #[serde(skip)]
    pub body: String,
    /// Path relative to the data folder, with forward slashes.
    pub path: String,
}

/// Parse settings: where sheets live and which names stand for the `user` level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub sheets_dir: String,
    pub user_aliases: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            sheets_dir: "akten".to_string(),
            user_aliases: Vec::new(),
        }
    }
}

impl Config {
    pub fn with_sheets_dir(mut self, dir: &str) -> Self {
        self.sheets_dir = dir.to_string();
        self
    }

    pub fn with_user_alias(mut self, alias: &str) -> Self {
        self.user_aliases.push(alias.to_string());
        self
    }
}
