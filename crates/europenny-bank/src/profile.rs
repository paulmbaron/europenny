//! CSV profiles: one bank's export format, described in TOML.
//!
//! A profile names the delimiter, quote character, BOM handling, the header
//! names of the columns europenny reads, the date pattern and the amount format.
//! No bank is part of the core: profiles are data, stored in the data folder
//! (`<data>/_europenny/profiles/<name>.toml`, see `profile_store.rs`); the
//! repository's `profiles/` folder holds contributed examples.
//!
//! ```toml
//! name = "musterbank-west"
//! delimiter = ","
//! quote = '"'
//! strip_bom = true
//! encoding = "utf-8"             # or "windows-1252", "iso-8859-1"
//! skip_lines = 0                # lines before the header row
//! date_format = "dd.mm.yyyy"
//! currency = "EUR"
//! default_account = "DE00300000000012345678"  # IBAN or number; when there is no account column
//!
//! [amount]
//! decimal_separator = ","
//! thousands_separator = "."
//! currency_symbols = ["€", "EUR"]
//! minor_digits = 2
//! sign = "negative_is_debit"     # or "positive_is_debit"
//!
//! [columns]                      # header names; only the first three are required
//! booking_date = "Datum"
//! amount = "Betrag"
//! payee = "Gegenseite"
//! iban = "IBAN"
//! purpose = "Zweck"
//! kind = "Vorgang"
//! account_id = "Konto"
//! account_name = "Kontobezeichnung"
//! category = "Rubrik"
//! subcategory = "Unterrubrik"
//! card_time = "Kartenzeit"
//!
//! [kinds]                        # bank label to kind; unmapped labels become "other"
//! "SEPA-Lastschrift" = "direct_debit"
//! ```
//!
//! Optional, with a core default: `status_column` and `pending_values`
//! (rows not yet booked, never stored) and `redate_days` (how many days a
//! pending booking may move when it is booked, with the same payee; 7).
//!
//! Kinds and what they mean for analysis:
//!
//! | Kind | Meaning | Series | Initiator |
//! |---|---|---|---|
//! | `card` | card payment, in a shop or online | yes | creditor |
//! | `direct_debit` | SEPA direct debit | yes | creditor |
//! | `transfer` | transfer (outgoing or received) | yes | user (outgoing) |
//! | `standing_order` | standing order | yes | user |
//! | `credit` | incoming credit | yes | incoming |
//! | `interest` | interest | yes, never findings | incoming |
//! | `refund` | refund reversing card spending | never | - |
//! | `cash` | cash withdrawal or deposit | never | - |
//! | `returned_debit` | a direct debit that bounced | never; a `returned_debit` finding | - |
//! | `other` | unmapped label | yes, never alert-grade | unknown |
//!
//! An import lists the labels a profile did not map, with row counts, so a
//! profile can be extended.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::amount::AmountFormat;
use crate::date::Date;
use crate::encoding::Encoding;
use crate::error::{BankError, Result};
use crate::model::TxKind;

/// The default of [`Profile::redate_days`].
pub const DEFAULT_REDATE_DAYS: i64 = 7;

/// Header names of the columns europenny reads.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Columns {
    /// Booking date column (required).
    pub booking_date: String,
    /// Amount column (required).
    pub amount: String,
    /// Counterparty name column (required).
    pub payee: String,
    /// Counterparty IBAN.
    #[serde(default)]
    pub iban: Option<String>,
    /// Purpose text.
    #[serde(default)]
    pub purpose: Option<String>,
    /// The bank's transaction type label.
    #[serde(default)]
    pub kind: Option<String>,
    /// Own account identifier.
    #[serde(default)]
    pub account_id: Option<String>,
    /// Own account display name.
    #[serde(default)]
    pub account_name: Option<String>,
    /// Bank category.
    #[serde(default)]
    pub category: Option<String>,
    /// Bank subcategory.
    #[serde(default)]
    pub subcategory: Option<String>,
    /// Card use timestamp.
    #[serde(default)]
    pub card_time: Option<String>,
    /// The running balance after each booking. With `order` it checks
    /// every row ([`crate::check_running_balance`]).
    #[serde(default)]
    pub balance: Option<String>,
    /// The value date, in the profile's date format. A statement that
    /// balances by value date places the row by it.
    #[serde(default)]
    pub value_date: Option<String>,
    /// The bank's own transaction id. When mapped, it alone identifies a
    /// booking between exports; nothing else is compared.
    #[serde(default)]
    pub bank_id: Option<String>,
}

/// One bank's CSV export format.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// Profile name, for reports.
    pub name: String,
    /// Field delimiter, a single ASCII character.
    #[serde(default = "default_delimiter")]
    pub delimiter: char,
    /// Quote character, a single ASCII character.
    #[serde(default = "default_quote")]
    pub quote: char,
    /// Remove a leading UTF-8 byte order mark when present.
    #[serde(default = "default_true")]
    pub strip_bom: bool,
    /// Text encoding of the file: `utf-8` (default), `windows-1252` or
    /// `iso-8859-1`.
    #[serde(default)]
    pub encoding: Encoding,
    /// Lines to skip before the header row.
    #[serde(default)]
    pub skip_lines: usize,
    /// Date pattern built from `dd`, `mm`, `yyyy`, for example `dd.mm.yyyy`.
    pub date_format: String,
    /// Currency of all amounts in the export (ISO code): required, the
    /// core assumes no country.
    pub currency: String,
    /// Account used when the export has no account column or it is empty.
    #[serde(default)]
    pub default_account: Option<String>,
    /// Amount format.
    pub amount: AmountFormat,
    /// Column header names.
    pub columns: Columns,
    /// Mapping from the bank's type label to a kind.
    #[serde(default)]
    pub kinds: BTreeMap<String, TxKind>,
    /// The order of the rows in the file: `oldest_first` or
    /// `newest_first`. Needed to check a running balance; without it rows
    /// of one day cannot be put in order.
    #[serde(default)]
    pub order: Option<RowOrder>,
    /// A column that says whether a row is booked yet, with
    /// `pending_values`: rows whose cell is one of them are pending and
    /// never stored (they arrive when booked).
    #[serde(default)]
    pub status_column: Option<String>,
    /// The cell values of `status_column` that mean pending, compared
    /// case-insensitively after trimming.
    #[serde(default)]
    pub pending_values: Vec<String>,
    /// Days a pending booking may move when it is booked, with the same
    /// normalised payee (a probable re-date is held, not stored twice);
    /// [`DEFAULT_REDATE_DAYS`] when absent. A bank that books later can
    /// say more, at most 31.
    #[serde(default)]
    pub redate_days: Option<i64>,
    /// The session looked at the raw sample rows and confirmed the order
    /// of day and month although the dates read swapped would be far
    /// more plausible (days 1 to 12 of one month written month first):
    /// without it `profile_write` and `profile-install` refuse such a
    /// profile.
    #[serde(default)]
    pub date_order_confirmed: bool,
}

/// The order of the rows in an export.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RowOrder {
    /// The oldest booking first.
    OldestFirst,
    /// The newest booking first.
    NewestFirst,
}

impl RowOrder {
    /// The name in a profile.
    pub fn as_str(self) -> &'static str {
        match self {
            RowOrder::OldestFirst => "oldest_first",
            RowOrder::NewestFirst => "newest_first",
        }
    }
}

fn default_delimiter() -> char {
    ','
}

fn default_quote() -> char {
    '"'
}

fn default_true() -> bool {
    true
}

impl Profile {
    /// Parse and validate a profile from TOML text.
    pub fn from_toml_str(text: &str) -> Result<Profile> {
        let mut profile: Profile =
            toml::from_str(text).map_err(|e| BankError::Profile(e.to_string()))?;
        // The digits of a unit follow the currency: a profile that states
        // others is refused, one that states none takes the table's.
        let stated = toml::from_str::<toml::Table>(text)
            .ok()
            .and_then(|t| {
                t.get("amount")
                    .and_then(|a| a.get("minor_digits"))
                    .and_then(toml::Value::as_integer)
            })
            .map(|d| u8::try_from(d).unwrap_or(u8::MAX));
        match (
            crate::amount::currency_minor_digits(&profile.currency),
            stated,
        ) {
            (Some(t), Some(s)) if s != t => {
                return Err(BankError::Profile(format!(
                    "{}: minor_digits = {s} contradicts the currency {}, which has {t}; leave minor_digits out",
                    profile.name, profile.currency
                )));
            }
            (Some(t), _) => profile.amount.minor_digits = t,
            (None, None) => {
                return Err(BankError::Profile(format!(
                    "{}: the currency {} is not in europenny's table of minor units; say how many digits one unit has with minor_digits in [amount]",
                    profile.name, profile.currency
                )));
            }
            (None, Some(_)) => {}
        }
        profile.validate()?;
        Ok(profile)
    }

    /// Load a profile from a TOML file.
    pub fn load(path: &Path) -> Result<Profile> {
        let text = std::fs::read_to_string(path).map_err(|source| BankError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Profile::from_toml_str(&text)
    }

    /// [`Profile::redate_days`] or its default.
    pub fn redate_window(&self) -> i64 {
        self.redate_days.unwrap_or(DEFAULT_REDATE_DAYS)
    }

    /// Map the bank's type label to a kind; unknown or missing labels are `Other`.
    pub fn kind_for(&self, label: Option<&str>) -> TxKind {
        label
            .and_then(|l| self.kinds.get(l.trim()).copied())
            .unwrap_or(TxKind::Other)
    }

    fn validate(&self) -> Result<()> {
        let bad = |m: &str| Err(BankError::Profile(format!("{}: {m}", self.name)));
        if self.redate_days.is_some_and(|d| !(0..=31).contains(&d)) {
            return bad("redate_days is 0 to 31");
        }
        if self.status_column.is_some() != !self.pending_values.is_empty()
            || self.pending_values.iter().any(|v| v.trim().is_empty())
        {
            return bad(
                "status_column and pending_values go together, and no pending value is empty",
            );
        }
        if self.name.trim().is_empty() {
            return Err(BankError::Profile("profile name is empty".to_string()));
        }
        if !self.delimiter.is_ascii() || !self.quote.is_ascii() {
            return bad("delimiter and quote must be ASCII characters");
        }
        if self.delimiter == self.quote {
            return bad("delimiter and quote must differ");
        }
        if !Date::validate_pattern(&self.date_format) {
            return bad("date_format must contain dd, mm and yyyy");
        }
        let cur = &self.currency;
        if cur.len() != 3 || !cur.chars().all(|c| c.is_ascii_uppercase()) {
            return bad("currency must be a three-letter ISO code");
        }
        for (label, col) in [
            ("booking_date", &self.columns.booking_date),
            ("amount", &self.columns.amount),
            ("payee", &self.columns.payee),
        ] {
            if col.trim().is_empty() {
                return bad(&format!("column {label} is empty"));
            }
        }
        let has_column = self
            .columns
            .account_id
            .as_deref()
            .is_some_and(|c| !c.trim().is_empty());
        match &self.default_account {
            Some(a) => {
                if let Some(p) = crate::matching::default_account_problem(a) {
                    return bad(&p);
                }
            }
            None if !has_column => {
                return bad(
                    "no account: map an account_id column or give default_account (the IBAN or the account number); without one the rows of every bank would share one account",
                );
            }
            None => {}
        }
        self.amount.validate()
    }

    /// Delimiter as a byte for the CSV reader.
    pub(crate) fn delimiter_byte(&self) -> u8 {
        u8::try_from(u32::from(self.delimiter)).unwrap_or(b',')
    }

    /// Quote as a byte for the CSV reader.
    pub(crate) fn quote_byte(&self) -> u8 {
        u8::try_from(u32::from(self.quote)).unwrap_or(b'"')
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::amount::SignConvention;

    /// The invented fixture bank's profile (`fixtures/bank/profiles/`).
    #[test]
    fn a_comma_separated_profile_loads() {
        let p = crate::testutil::fixture_profile();
        assert_eq!(p.name, "musterbank-west");
        assert_eq!(p.delimiter, ',');
        assert!(p.strip_bom);
        assert_eq!(p.date_format, "dd.mm.yyyy");
        assert_eq!(p.amount.decimal_separator, ',');
        assert_eq!(p.amount.thousands_separator, Some('.'));
        assert_eq!(p.amount.sign, SignConvention::NegativeIsDebit);
        assert_eq!(p.columns.payee, "Gegenseite");
        for (label, kind) in [
            ("Kartenzahlung", TxKind::Card),
            ("Online-Kartenzahlung", TxKind::Card),
            ("SEPA-Lastschrift", TxKind::DirectDebit),
            ("Abbuchung", TxKind::DirectDebit),
            ("SEPA-Überweisung", TxKind::Transfer),
            ("Echtzeit-Überweisung", TxKind::Transfer),
            ("Gutschrift", TxKind::Credit),
            ("Rückerstattung", TxKind::Refund),
            ("Zinszahlung", TxKind::Interest),
            ("Bargeldabhebung", TxKind::Cash),
            ("Lastschriftrückgabe", TxKind::ReturnedDebit),
        ] {
            assert_eq!(p.kind_for(Some(label)), kind, "{label}");
        }
        assert_eq!(p.kinds.len(), 11);
        assert_eq!(p.kind_for(Some("Unbekannt")), TxKind::Other);
        assert_eq!(p.kind_for(None), TxKind::Other);
        assert_eq!(p.redate_window(), DEFAULT_REDATE_DAYS);
        let later = MINIMAL.replace("date_format", "redate_days = 10\ndate_format");
        assert_eq!(Profile::from_toml_str(&later).unwrap().redate_window(), 10);
        let silly = MINIMAL.replace("date_format", "redate_days = 90\ndate_format");
        assert!(Profile::from_toml_str(&silly).is_err());
        assert!(
            !Profile::from_toml_str(MINIMAL)
                .unwrap()
                .date_order_confirmed
        );
        let confirmed = MINIMAL.replace("date_format", "date_order_confirmed = true\ndate_format");
        assert!(
            Profile::from_toml_str(&confirmed)
                .unwrap()
                .date_order_confirmed
        );
    }

    const MINIMAL: &str = r#"
        name = "mini"
        delimiter = ";"
        date_format = "yyyy-mm-dd"
        currency = "EUR"
        default_account = "DE00300000000012345678"
        [amount]
        decimal_separator = "."
        [columns]
        booking_date = "Date"
        amount = "Amount"
        payee = "Name"
    "#;

    /// Third review, item 5: every profile names where the account comes
    /// from, and a default account is an IBAN or a number, never a label.
    #[test]
    fn a_profile_needs_an_account_and_a_default_is_no_label() {
        let none = MINIMAL.replace("default_account = \"DE00300000000012345678\"", "");
        let e = Profile::from_toml_str(&none).unwrap_err().to_string();
        assert!(e.contains("no account"), "{e}");
        let column = format!("{none}\naccount_id = \"Konto\"\n");
        assert!(Profile::from_toml_str(&column).is_ok());
        for label in ["giro", "Girokonto", "12345", "DE00 x"] {
            let p = MINIMAL.replace("DE00300000000012345678", label);
            let e = Profile::from_toml_str(&p).unwrap_err().to_string();
            assert!(e.contains("not a label"), "{label}: {e}");
        }
        for ok in ["123456", "DE00 3000 0000 0012 3456 78"] {
            let p = MINIMAL.replace("DE00300000000012345678", ok);
            assert!(Profile::from_toml_str(&p).is_ok(), "{ok}");
        }
    }

    /// Verification round, item 3: the digits of a unit follow the
    /// currency.
    /// Verification round 6, item 1a: a status column comes with its
    /// pending values.
    #[test]
    fn a_status_column_needs_pending_values() {
        let with = MINIMAL.replace(
            "date_format",
            "status_column = \"Status\"\npending_values = [\"Vorgemerkt\"]\ndate_format",
        );
        let p = Profile::from_toml_str(&with).unwrap();
        assert_eq!(p.status_column.as_deref(), Some("Status"));
        let alone = MINIMAL.replace("date_format", "status_column = \"Status\"\ndate_format");
        assert!(Profile::from_toml_str(&alone).is_err());
        let empty = with.replace("[\"Vorgemerkt\"]", "[\" \"]");
        assert!(Profile::from_toml_str(&empty).is_err());
    }

    #[test]
    fn minor_digits_are_tied_to_the_currency() {
        let four = MINIMAL.replace(
            "decimal_separator = \".\"",
            "decimal_separator = \".\"\n        minor_digits = 4",
        );
        let e = Profile::from_toml_str(&four).unwrap_err().to_string();
        assert!(e.contains("contradicts the currency EUR"), "{e}");
        let yen = MINIMAL.replace("currency = \"EUR\"", "currency = \"JPY\"");
        assert_eq!(Profile::from_toml_str(&yen).unwrap().amount.minor_digits, 0);
        let odd = MINIMAL.replace("currency = \"EUR\"", "currency = \"XYZ\"");
        assert!(Profile::from_toml_str(&odd).is_err());
        let said = odd.replace(
            "decimal_separator = \".\"",
            "decimal_separator = \".\"\n        minor_digits = 1",
        );
        assert_eq!(
            Profile::from_toml_str(&said).unwrap().amount.minor_digits,
            1
        );
    }

    /// Review of item 8: the core assumes no country; a profile states
    /// its currency and decimal separator, and the error names the field.
    #[test]
    fn currency_and_decimal_separator_are_required() {
        let e = Profile::from_toml_str(&MINIMAL.replace("currency = \"EUR\"", ""))
            .unwrap_err()
            .to_string();
        assert!(e.contains("missing field `currency`"), "{e}");
        let e = Profile::from_toml_str(&MINIMAL.replace("decimal_separator = \".\"", ""))
            .unwrap_err()
            .to_string();
        assert!(e.contains("missing field `decimal_separator`"), "{e}");
    }

    #[test]
    fn minimal_profile_uses_defaults() {
        let p = Profile::from_toml_str(MINIMAL).unwrap();
        assert_eq!(p.delimiter_byte(), b';');
        assert_eq!(p.quote_byte(), b'"');
        assert_eq!(p.currency, "EUR");
        assert_eq!(p.amount.thousands_separator, None);
        assert_eq!(p.amount.minor_digits, 2);
        assert!(p.columns.iban.is_none());
        assert!(p.kinds.is_empty());
    }

    #[test]
    fn invalid_profiles_are_rejected() {
        let cases = [
            MINIMAL.replace("yyyy-mm-dd", "yy-mm-dd"),
            MINIMAL.replace("\";\"", "\"\\\"\""),
            MINIMAL.replace("name = \"mini\"", "name = \"mini\"\ncurrency = \"euro\""),
            MINIMAL.replace("payee = \"Name\"", "payee = \" \""),
            MINIMAL.replace("payee = \"Name\"", "payee = \"Name\"\nbogus = \"x\""),
            MINIMAL.replace(
                "decimal_separator = \".\"",
                "decimal_separator = \".\"\nthousands_separator = \".\"",
            ),
            MINIMAL.replace("delimiter = \";\"", "delimiter = \"§\""),
            "not toml at all = = =".to_string(),
        ];
        for text in cases {
            assert!(Profile::from_toml_str(&text).is_err(), "accepted:\n{text}");
        }
    }

    #[test]
    fn load_from_file() {
        let guard = tempfile::tempdir().unwrap();
        let dir = guard.path();
        let path = dir.join("mini.toml");
        std::fs::write(&path, MINIMAL).unwrap();
        let p = Profile::load(&path).unwrap();
        assert_eq!(p.name, "mini");
        assert!(matches!(
            Profile::load(&dir.join("missing.toml")),
            Err(BankError::Io { .. })
        ));
    }
}
