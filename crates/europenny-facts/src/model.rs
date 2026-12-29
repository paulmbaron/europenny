//! Typed model of a fact sheet. See docs/SCHEMA.md.

use std::collections::BTreeMap;
use std::fmt;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// Where a fact comes from. A higher rank beats a lower one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum Level {
    Document,
    User,
    Estimate,
    /// The sheet gave no level or one that is not recognised. Ranks below `estimate`;
    /// the sheet carries a structure error. The fact is kept so disagreements still surface.
    Unknown,
}

impl Level {
    /// Higher is stronger: document 3, user 2, estimate 1, unknown 0.
    pub fn rank(self) -> u8 {
        match self {
            Level::Document => 3,
            Level::User => 2,
            Level::Estimate => 1,
            Level::Unknown => 0,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Level::Document => "document",
            Level::User => "user",
            Level::Estimate => "estimate",
            Level::Unknown => "unknown",
        }
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A scalar fact value. Numbers are exact decimals built from the text as written;
/// `512.4` equals `512.40`. Serialised as `{"kind": "...", "value": "..."}`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "lowercase")]
#[non_exhaustive]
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

/// Whether a fact is a standing term of the relationship or true only for
/// one document. See "Integrity rules" in docs/SCHEMA.md.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Scope {
    /// A standing term (rate, end date, notice period): compared across sheets.
    #[default]
    Subject,
    /// True only for this document or its period (an invoice total, a meter
    /// reading, a payslip amount): never compared across sheets.
    Document,
}

impl Scope {
    /// Case-insensitive.
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "subject" => Some(Scope::Subject),
            "document" => Some(Scope::Document),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Subject => "subject",
            Scope::Document => "document",
        }
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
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
    /// The scope the sheet gives this fact; `None` means: as the vocabulary says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<Scope>,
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
#[non_exhaustive]
pub enum Status {
    Open,
    Closed,
    Superseded,
}

impl Status {
    /// Case-insensitive.
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "open" => Self::Open,
            "closed" => Self::Closed,
            "superseded" => Self::Superseded,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Status::Open => "open",
            Status::Closed => "closed",
            Status::Superseded => "superseded",
        }
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The person's approval: `false` (draft) or the date of review.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(untagged)]
#[non_exhaustive]
pub enum Reviewed {
    Draft(bool),
    On(NaiveDate),
}

impl Reviewed {
    pub fn is_reviewed(&self) -> bool {
        matches!(self, Reviewed::On(_))
    }
}

/// An original filed with a sheet: its path relative to the data folder (forward
/// slashes) and the SHA-256 of its content at filing time, 64 lowercase hex digits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Original {
    pub file: String,
    pub sha256: String,
}

/// One sheet. Sheets load leniently: a bad header field is reported as an issue and
/// left empty (`None`, empty string or empty list); the facts and deadlines stay.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Sheet {
    pub id: String,
    pub title: String,
    pub vault: String,
    /// The document type as written, trimmed and lowercased. Any value is
    /// allowed; the vocabulary reads aliases and reports values outside the
    /// standard list as information.
    #[serde(rename = "type")]
    pub doc_type: Option<String>,
    pub subject: String,
    /// The kind of matter (`lease`, `rent`, ...), trimmed and lowercased; optional.
    /// Decides which keys and aliases of the vocabulary apply.
    pub subject_type: Option<String>,
    pub counterparty: String,
    pub doc_date: Option<NaiveDate>,
    pub received: Option<NaiveDate>,
    pub source: Vec<String>,
    /// Originals filed with the sheet, with their hashes. Empty when none are listed.
    pub originals: Vec<Original>,
    pub pages_seen: Option<String>,
    /// How much of the document was read, as written; `None` for a sheet
    /// stored before the field existed (see [`Sheet::coverage`]).
    pub read: Option<crate::coverage::ReadRecord>,
    /// Identifiers are always text, never numbers.
    pub refs: BTreeMap<String, String>,
    pub status: Option<Status>,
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

impl Sheet {
    /// How much of the document the sheet rests on: its `read` field, else
    /// its `pages_seen` read by the mapping of
    /// [`crate::coverage::Coverage::from_pages_seen`], else no record. A
    /// stored sheet is interpreted, never rewritten.
    pub fn coverage(&self) -> crate::coverage::Coverage {
        use crate::coverage::Coverage;
        match (&self.read, &self.pages_seen) {
            (Some(r), _) => Coverage::from_record(r),
            (None, Some(p)) => Coverage::from_pages_seen(p),
            (None, None) => Coverage::not_recorded(),
        }
    }

    /// The top-level folder the sheet lies in: its area.
    pub fn area(&self) -> &str {
        self.path.split('/').next().unwrap_or_default()
    }
}

/// Parse settings: where sheets live and which names stand for the `user` level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    sheets_dir: String,
    user_aliases: Vec<String>,
    outside: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            sheets_dir: "akten".to_string(),
            user_aliases: Vec::new(),
            outside: false,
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

    /// Whether the index entries of files outside the data folder are read:
    /// not unless asked for, as a run without the person never does.
    pub fn with_outside(mut self, on: bool) -> Self {
        self.outside = on;
        self
    }

    pub fn outside(&self) -> bool {
        self.outside
    }

    pub fn sheets_dir(&self) -> &str {
        &self.sheets_dir
    }

    pub fn user_aliases(&self) -> &[String] {
        &self.user_aliases
    }

    /// The names for the `user` level: those already given (a command line
    /// flag overrides the setting), else `[person] alias` of the data
    /// folder's `_europenny/europenny.toml` (see [`person_aliases`]).
    pub fn with_aliases_of(mut self, data_dir: &std::path::Path) -> Self {
        if self.user_aliases.is_empty() {
            self.user_aliases = person_aliases(data_dir);
        }
        self
    }
}

/// The data folder's settings file, relative to the data folder.
pub const SETTINGS_FILE: &str = "_europenny/europenny.toml";

/// The names the person set in `[person] alias = ["Anna"]` of
/// `_europenny/europenny.toml`: a fact whose level is one of them counts as
/// `user`. Empty when the file or the table is missing; also when the file
/// does not parse, in which case the index and the drop folders refuse it
/// with the reason, and every unknown level names this setting.
pub fn person_aliases(data_dir: &std::path::Path) -> Vec<String> {
    #[derive(Deserialize)]
    struct Person {
        #[serde(default)]
        alias: Vec<String>,
    }
    #[derive(Deserialize)]
    struct File {
        #[serde(default)]
        person: Option<Person>,
    }
    let path = SETTINGS_FILE
        .split('/')
        .fold(data_dir.to_path_buf(), |p, s| p.join(s));
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| toml::from_str::<File>(&t).ok())
        .and_then(|f| f.person)
        .map(|p| {
            p.alias
                .into_iter()
                .map(|a| a.trim().to_string())
                .filter(|a| !a.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `[person] alias` of the data folder; a flag given first overrides it.
    #[test]
    fn person_aliases_come_from_the_settings_file() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(person_aliases(tmp.path()).is_empty());
        std::fs::create_dir_all(tmp.path().join("_europenny")).unwrap();
        let file = tmp.path().join("_europenny/europenny.toml");
        std::fs::write(
            &file,
            "[index]\nroots = [\"auto\"]\n\n[person]\nalias = [\"Anna\", \" \"]\n",
        )
        .unwrap();
        assert_eq!(person_aliases(tmp.path()), ["Anna"]);
        let cfg = Config::default().with_aliases_of(tmp.path());
        assert_eq!(cfg.user_aliases(), ["Anna"]);
        let flag = Config::default()
            .with_user_alias("Ben")
            .with_aliases_of(tmp.path());
        assert_eq!(flag.user_aliases(), ["Ben"]);
        std::fs::write(&file, "[person\n").unwrap();
        assert!(person_aliases(tmp.path()).is_empty());
    }
}
