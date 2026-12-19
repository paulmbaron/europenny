//! Reading a bank CSV export through a [`Profile`].
//!
//! The whole file is parsed before anything is stored, so a bad row fails the
//! import as a whole and names its line. Rows may have fewer trailing fields
//! than the header; missing fields read as empty. Rows whose fields are all
//! empty are ignored.
//!
//! A quoted field may span lines (a purpose with a line break). A stray,
//! unclosed quote would instead swallow the following rows; so a record is
//! rejected when a quoted field continues past a line break onto a line that
//! on its own parses as a booking row (valid date and amount columns), or
//! when the file ends inside a quoted field. The error names the line where
//! the quote opened.

use std::borrow::Cow;

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::amount::parse_amount;
use crate::date::Date;
use crate::encoding::{Encoding, decode_single_byte};
use crate::error::{BankError, Result};
use crate::model::ParsedRow;
use crate::normalize::{collapse_ws, normalize_iban};
use crate::profile::Profile;

const BOM: &str = "\u{feff}";

/// Column positions resolved from the header row.
struct ColumnIndex {
    booking_date: usize,
    amount: usize,
    payee: usize,
    iban: Option<usize>,
    purpose: Option<usize>,
    kind: Option<usize>,
    account_id: Option<usize>,
    account_name: Option<usize>,
    category: Option<usize>,
    subcategory: Option<usize>,
    card_time: Option<usize>,
    balance: Option<usize>,
    value_date: Option<usize>,
    bank_id: Option<usize>,
    status: Option<usize>,
}

fn find_column(headers: &[String], name: &str) -> Option<usize> {
    let want = name.trim().to_lowercase();
    headers.iter().position(|h| h.trim().to_lowercase() == want)
}

impl ColumnIndex {
    fn resolve(headers: &[String], profile: &Profile) -> Result<ColumnIndex> {
        let required = |name: &str| {
            find_column(headers, name).ok_or_else(|| BankError::Csv {
                line: 1 + profile.skip_lines as u64,
                reason: format!(
                    "column {name:?} not found; header has {}",
                    headers.join(", ")
                ),
            })
        };
        let optional = |name: &Option<String>| -> Result<Option<usize>> {
            match name {
                None => Ok(None),
                Some(n) => required(n).map(Some),
            }
        };
        let c = &profile.columns;
        Ok(ColumnIndex {
            booking_date: required(&c.booking_date)?,
            amount: required(&c.amount)?,
            payee: required(&c.payee)?,
            iban: optional(&c.iban)?,
            purpose: optional(&c.purpose)?,
            kind: optional(&c.kind)?,
            account_id: optional(&c.account_id)?,
            account_name: optional(&c.account_name)?,
            category: optional(&c.category)?,
            subcategory: optional(&c.subcategory)?,
            card_time: optional(&c.card_time)?,
            balance: optional(&c.balance)?,
            value_date: optional(&c.value_date)?,
            bank_id: optional(&c.bank_id)?,
            status: optional(&profile.status_column)?,
        })
    }
}

impl ColumnIndex {
    /// The columns the profile maps.
    fn mapped(&self) -> Vec<usize> {
        [
            Some(self.booking_date),
            Some(self.amount),
            Some(self.payee),
            self.iban,
            self.purpose,
            self.kind,
            self.account_id,
            self.account_name,
            self.category,
            self.subcategory,
            self.card_time,
            self.balance,
            self.value_date,
            self.bank_id,
            self.status,
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

/// Inside one record, a quoted field that spans a line break is checked
/// against the physical line after the break: when that line parses as a
/// booking row of this profile (its date and amount columns are valid), the
/// quote was never meant to span lines and the record swallowed a booking.
/// A quote still open at the end of the record (the file ended inside a
/// quoted field) is rejected the same way. Only a quote at the start of a
/// field opens a quoted field, as in the CSV reader.
/// Returns the 0-based line within the record where that quote opened.
fn swallowed_row(raw: &str, profile: &Profile, cols: &ColumnIndex) -> Option<u64> {
    let quote = char::from(profile.quote_byte());
    let delimiter = char::from(profile.delimiter_byte());
    let mut in_quote = false;
    let mut field_start = true;
    let mut line = 0u64;
    let mut open_line = 0u64;
    let mut chars = raw.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if in_quote {
            if c == quote {
                if chars.peek().is_some_and(|(_, n)| *n == quote) {
                    chars.next();
                } else {
                    in_quote = false;
                }
            } else if c == '\n' {
                let next = raw.get(i + 1..).unwrap_or("");
                let next = next.split('\n').next().unwrap_or("").trim_end_matches('\r');
                if looks_like_row(next, profile, cols) {
                    return Some(open_line);
                }
                line += 1;
            }
            continue;
        }
        if c == quote && field_start {
            in_quote = true;
            open_line = line;
        }
        if c == '\n' {
            line += 1;
        }
        field_start = c == delimiter || c == '\n';
    }
    in_quote.then_some(open_line)
}

/// True when `line` on its own parses as a booking row of this profile.
fn looks_like_row(line: &str, profile: &Profile, cols: &ColumnIndex) -> bool {
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(profile.delimiter_byte())
        .quote(profile.quote_byte())
        .flexible(true)
        .has_headers(false)
        .from_reader(line.as_bytes());
    let mut record = csv::StringRecord::new();
    if !matches!(reader.read_record(&mut record), Ok(true)) {
        return false;
    }
    let field = |i: usize| record.get(i).unwrap_or("");
    Date::parse_with(field(cols.booking_date), &profile.date_format).is_ok()
        && parse_amount(field(cols.amount), &profile.amount).is_ok()
}

/// Line numbers for increasing byte offsets in linear time.
struct LineCounter {
    /// Byte offset counted so far.
    pos: usize,
    /// Line number at `pos`.
    line: u64,
    /// Line number at offset 0.
    first: u64,
}

impl LineCounter {
    fn new(first: u64) -> LineCounter {
        LineCounter {
            pos: 0,
            line: first,
            first,
        }
    }

    /// Line number of the byte at `at`. Offsets normally only grow; a
    /// smaller one restarts the count.
    fn line_at(&mut self, bytes: &[u8], at: usize) -> u64 {
        let at = at.min(bytes.len());
        if at < self.pos {
            self.pos = 0;
            self.line = self.first;
        }
        let newlines = bytes
            .get(self.pos..at)
            .unwrap_or_default()
            .iter()
            .filter(|b| **b == b'\n')
            .count();
        self.line += newlines as u64;
        self.pos = at;
        self.line
    }
}

fn non_empty(s: &str) -> Option<String> {
    let t = collapse_ws(s);
    if t.is_empty() { None } else { Some(t) }
}

/// A row the profile could not read, with its line and the reason.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RefusedRow {
    /// Line number in the file (1-based).
    pub line: u64,
    /// Why the row was refused.
    pub reason: String,
}

/// What a lenient read of an export gives: the rows that parse and the
/// rows that do not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CsvRead {
    /// Rows that parse, in file order.
    pub rows: Vec<ParsedRow>,
    /// Rows refused, in file order.
    pub refused: Vec<RefusedRow>,
    /// Rows whose account cell was empty and took the one account every
    /// other row of the file names.
    pub accounts_filled: usize,
    /// Rows the profile's status column marks as pending: not read.
    pub pending: usize,
    /// Columns the profile does not map whose values look like a status
    /// (few distinct values, one of them in most rows), for a note.
    pub status_like: Vec<String>,
}

/// Whether a column's values look like a booking status: from five
/// rows, two or three distinct non-empty values, the commonest in at least
/// four rows of five. A pure decision on the cells.
pub fn looks_like_status(values: &[&str]) -> bool {
    let cells: Vec<String> = values
        .iter()
        .map(|v| v.trim().to_lowercase())
        .filter(|v| !v.is_empty())
        .collect();
    if cells.len() < 5 || cells.len() * 5 < values.len() * 4 {
        return false;
    }
    let mut distinct = cells.clone();
    distinct.sort();
    distinct.dedup();
    let top = distinct
        .iter()
        .map(|d| cells.iter().filter(|c| *c == d).count())
        .max()
        .unwrap_or(0);
    (2..=3).contains(&distinct.len()) && top * 5 >= cells.len() * 4
}

/// [`parse_csv`] with what the read decided besides the rows (how many
/// empty account cells took the file's one account).
pub fn parse_csv_full(bytes: &[u8], profile: &Profile) -> Result<CsvRead> {
    read_csv(bytes, profile, false)
}

/// Parse a CSV export in the profile's encoding (UTF-8 unless the profile
/// says otherwise). The first row that does not parse fails the whole file.
pub fn parse_csv(bytes: &[u8], profile: &Profile) -> Result<Vec<ParsedRow>> {
    read_csv(bytes, profile, false).map(|r| r.rows)
}

/// Parse a CSV export as [`parse_csv`] does, but collect the rows whose
/// date or amount does not parse instead of failing on the first. What
/// breaks the file as a whole (encoding, header, a stray quote) is still
/// an error. Writes nothing; for checking a profile.
pub fn parse_csv_lenient(bytes: &[u8], profile: &Profile) -> Result<CsvRead> {
    read_csv(bytes, profile, true)
}

/// The text of an export in the profile's encoding.
fn decode<'a>(bytes: &'a [u8], profile: &Profile) -> Result<Cow<'a, str>> {
    if profile.encoding != Encoding::Utf8 {
        return Ok(Cow::Owned(decode_single_byte(bytes, profile.encoding)));
    }
    std::str::from_utf8(bytes).map(Cow::Borrowed).map_err(|e| {
        let valid = bytes.get(..e.valid_up_to()).unwrap_or_default();
        BankError::Csv {
            line: 1 + valid.iter().filter(|b| **b == b'\n').count() as u64,
            reason: format!(
                "not valid UTF-8 at byte {}; export the file as UTF-8",
                e.valid_up_to()
            ),
        }
    })
}

fn read_csv(bytes: &[u8], profile: &Profile, lenient: bool) -> Result<CsvRead> {
    let decoded = decode(bytes, profile)?;
    let text: &str = &decoded;
    let mut text = if profile.strip_bom {
        text.strip_prefix(BOM).unwrap_or(text)
    } else {
        text
    };
    if text.trim().is_empty() {
        return Err(BankError::EmptyFile);
    }
    for _ in 0..profile.skip_lines {
        text = text.split_once('\n').map_or("", |(_, rest)| rest);
    }

    let mut reader = csv::ReaderBuilder::new()
        .delimiter(profile.delimiter_byte())
        .quote(profile.quote_byte())
        .flexible(true)
        .has_headers(true)
        .from_reader(text.as_bytes());
    let line_offset = profile.skip_lines as u64;
    let headers: Vec<String> = reader
        .headers()
        .map_err(|e| BankError::Csv {
            line: line_offset + 1,
            reason: e.to_string(),
        })?
        .iter()
        .map(str::to_string)
        .collect();
    let cols = ColumnIndex::resolve(&headers, profile)?;

    // Line numbers come from byte offsets, counted as the reader advances.
    // With CRLF line ends the csv crate reports a record as starting at the
    // previous line's `\n`, so leading line-end bytes are skipped first.
    let bytes = text.as_bytes();
    let record_start = |byte: u64| -> usize {
        let mut i = usize::try_from(byte).unwrap_or(usize::MAX).min(bytes.len());
        while i < bytes.len() && matches!(bytes[i], b'\r' | b'\n') {
            i += 1;
        }
        i
    };
    let mut lines = LineCounter::new(line_offset + 1);
    let mut rows = Vec::new();
    let mut refused = Vec::new();
    let mut pending = 0usize;
    let mut cells: Vec<Vec<String>> = vec![Vec::new(); headers.len()];
    let pending_values: Vec<String> = profile
        .pending_values
        .iter()
        .map(|v| v.trim().to_lowercase())
        .collect();
    let mut record = csv::StringRecord::new();
    loop {
        let more = match reader.read_record(&mut record) {
            Ok(more) => more,
            Err(e) => {
                let at = e.position().map_or(lines.pos, |p| record_start(p.byte()));
                return Err(BankError::Csv {
                    line: lines.line_at(bytes, at),
                    reason: e.to_string(),
                });
            }
        };
        if !more {
            break;
        }
        let start = record_start(record.position().map_or(0, csv::Position::byte));
        let line = lines.line_at(bytes, start);
        let end = usize::try_from(reader.position().byte()).unwrap_or(0);
        let raw = bytes
            .get(start..end.max(start))
            .and_then(|b| std::str::from_utf8(b).ok())
            .unwrap_or("")
            .trim_end_matches(['\r', '\n'])
            .to_string();
        if let Some(open) = swallowed_row(&raw, profile, &cols) {
            return Err(BankError::Csv {
                line: line + open,
                reason: "a quoted field opened on this line is not closed before the next \
                         booking or the end of the file; check the export for a stray quote"
                    .to_string(),
            });
        }
        if record.iter().all(|f| f.trim().is_empty()) {
            continue;
        }
        let field = |i: usize| record.get(i).unwrap_or("");
        for (i, column) in cells.iter_mut().enumerate() {
            column.push(field(i).to_string());
        }
        if let Some(s) = cols.status
            && pending_values.contains(&field(s).trim().to_lowercase())
        {
            pending += 1;
            continue;
        }
        let opt = |i: Option<usize>| i.and_then(|i| non_empty(field(i)));
        let row_err = |e: BankError| BankError::Csv {
            line,
            reason: e.to_string(),
        };

        let parsed = Date::parse_with(field(cols.booking_date), &profile.date_format)
            .and_then(|d| parse_amount(field(cols.amount), &profile.amount).map(|a| (d, a)));
        let (booking_date, amount_minor) = match parsed {
            Ok(v) => v,
            Err(e) if lenient => {
                refused.push(RefusedRow {
                    line,
                    reason: e.to_string(),
                });
                continue;
            }
            Err(e) => return Err(row_err(e)),
        };
        let bank_id = opt(cols.bank_id);
        if cols.bank_id.is_some()
            && let Some(reason) = bank_id_problem(bank_id.as_deref())
        {
            if lenient {
                refused.push(RefusedRow { line, reason });
                continue;
            }
            return Err(BankError::Csv { line, reason });
        }
        let kind_raw = opt(cols.kind);
        // An empty cell is decided after the read: see below.
        let account = opt(cols.account_id)
            .or_else(|| profile.default_account.clone())
            .unwrap_or_default();
        rows.push(ParsedRow {
            line,
            account,
            account_name: opt(cols.account_name),
            booking_date,
            value_date: cols
                .value_date
                .and_then(|i| Date::parse_with(field(i), &profile.date_format).ok()),
            amount_minor,
            currency: profile.currency.clone(),
            payee: collapse_ws(field(cols.payee)),
            iban: cols.iban.and_then(|i| normalize_iban(field(i))),
            purpose: opt(cols.purpose),
            kind: profile.kind_for(kind_raw.as_deref()),
            kind_raw,
            category: opt(cols.category),
            subcategory: opt(cols.subcategory),
            card_time: opt(cols.card_time),
            balance_minor: cols
                .balance
                .and_then(|i| parse_amount(field(i), &profile.amount).ok()),
            bank_id,
            raw,
        });
    }
    // Empty account cells take the account when every other row of the
    // file names the same one; otherwise the rows cannot be placed.
    let empty: Vec<u64> = rows
        .iter()
        .filter(|r| r.account.is_empty())
        .map(|r| r.line)
        .collect();
    let mut accounts_filled = 0;
    if let Some(first) = empty.first() {
        let mut named: Vec<String> = rows
            .iter()
            .filter(|r| !r.account.is_empty())
            .map(|r| r.account.clone())
            .collect();
        named.sort();
        named.dedup();
        if let [only] = named.as_slice() {
            for r in rows.iter_mut().filter(|r| r.account.is_empty()) {
                r.account.clone_from(only);
            }
            accounts_filled = empty.len();
        } else {
            let reason = format!(
                "the account cell is empty on line(s) {} and the file names {} account(s), so the rows cannot be placed: fill the cells, or give default_account in the profile",
                empty
                    .iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
                    .join(", "),
                named.len()
            );
            if !lenient {
                return Err(BankError::Csv {
                    line: *first,
                    reason,
                });
            }
            for line in &empty {
                refused.push(RefusedRow {
                    line: *line,
                    reason: reason.clone(),
                });
            }
            rows.retain(|r| !r.account.is_empty());
            refused.sort_by_key(|r| r.line);
        }
    }
    // A bank id that names more than one booking of an account would make
    // every later row look stored: the file is refused, or in a check those
    // rows are refused, each with the value (masked) and the count.
    let repeats = repeated_bank_ids(&rows);
    if let Some(first) = repeats.first() {
        if !lenient {
            return Err(BankError::Csv {
                line: first.lines[0],
                reason: first.reason(),
            });
        }
        for r in &repeats {
            for line in &r.lines {
                refused.push(RefusedRow {
                    line: *line,
                    reason: r.reason(),
                });
            }
        }
        rows.retain(|row| !repeats.iter().any(|r| r.lines.contains(&row.line)));
        refused.sort_by_key(|r| r.line);
    }
    let mapped = cols.mapped();
    let status_like = headers
        .iter()
        .enumerate()
        .filter(|(i, _)| !mapped.contains(i))
        .filter(|(i, _)| {
            let v: Vec<&str> = cells[*i].iter().map(String::as_str).collect();
            looks_like_status(&v)
        })
        .map(|(_, h)| h.clone())
        .collect();
    Ok(CsvRead {
        rows,
        refused,
        accounts_filled,
        pending,
        status_like,
    })
}

/// Values banks put in an id column when they have no id: never an id of
/// one booking. Compared without case, spaces, hyphens, underscores,
/// slashes and dots.
const PLACEHOLDER_IDS: [&str; 10] = [
    "notprovided",
    "nonref",
    "none",
    "null",
    "na",
    "keine",
    "keineangabe",
    "unknown",
    "nichtangegeben",
    "undefined",
];

/// Why `id`, the value of a mapped bank id column, cannot identify a
/// booking: empty, or a placeholder such as `NOTPROVIDED`, `NONREF` or
/// only zeros. A pure decision on the string.
pub fn bank_id_problem(id: Option<&str>) -> Option<String> {
    let advice = "map no bank_id, or a column that names each booking once";
    let Some(id) = id.map(str::trim).filter(|s| !s.is_empty()) else {
        return Some(format!(
            "the bank id is empty; with bank_id mapped every row needs its own id: {advice}"
        ));
    };
    let plain: String = id
        .chars()
        .filter(|c| !matches!(c, ' ' | '-' | '_' | '/' | '.'))
        .flat_map(char::to_lowercase)
        .collect();
    let placeholder = plain.is_empty()
        || plain.chars().all(|c| c == '0')
        || PLACEHOLDER_IDS.contains(&plain.as_str());
    placeholder.then(|| {
        format!(
            "the bank id {:?} is a placeholder, not the id of one booking: {advice}",
            short_id(id)
        )
    })
}

/// A bank id as shown: numbers of seven or more digits masked, at most 24
/// characters.
fn short_id(id: &str) -> String {
    let masked = crate::probe::mask_numbers(id);
    if masked.chars().count() > 24 {
        let head: String = masked.chars().take(21).collect();
        format!("{head}...")
    } else {
        masked
    }
}

/// A bank id that more than one row of one account carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepeatedBankId {
    /// The account, masked.
    pub account: String,
    /// The id, masked.
    pub id: String,
    /// The lines that carry it, in file order.
    pub lines: Vec<u64>,
}

impl RepeatedBankId {
    /// The refusal, with the value and the count.
    pub fn reason(&self) -> String {
        format!(
            "the bank id {:?} appears {} times in account {} (lines {}); a bank id must name one booking: map no bank_id, or a column that names each booking once",
            self.id,
            self.lines.len(),
            self.account,
            self.lines
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        )
    }
}

/// Every bank id that more than one row of the same account carries, in
/// order of first appearance.
pub fn repeated_bank_ids(rows: &[ParsedRow]) -> Vec<RepeatedBankId> {
    let mut seen: Vec<(&str, &str, Vec<u64>)> = Vec::new();
    for r in rows {
        let Some(id) = r.bank_id.as_deref() else {
            continue;
        };
        match seen
            .iter_mut()
            .find(|(a, i, _)| *a == r.account.as_str() && *i == id)
        {
            Some((_, _, lines)) => lines.push(r.line),
            None => seen.push((&r.account, id, vec![r.line])),
        }
    }
    seen.into_iter()
        .filter(|(_, _, lines)| lines.len() > 1)
        .map(|(a, i, lines)| RepeatedBankId {
            account: crate::findings::masked_account(a),
            id: short_id(i),
            lines,
        })
        .collect()
}

impl ParsedRow {
    /// SHA-256 over the fields that identify a booking, as lowercase hex.
    ///
    /// Included: account, booking date, amount, currency, payee, IBAN,
    /// purpose, the bank's type label and the card timestamp, each with
    /// whitespace collapsed. Excluded: the bank's category columns and the
    /// account name, which a bank may change between exports.
    ///
    /// A row with the bank's own transaction id is identified by the
    /// account and that id alone: nothing else is compared.
    pub fn content_hash(&self) -> String {
        if let Some(id) = &self.bank_id {
            let digest = Sha256::digest(["bank-id", &self.account, id].join("\u{1f}").as_bytes());
            return digest.iter().map(|b| format!("{b:02x}")).collect();
        }
        let parts = [
            "v1",
            &self.account,
            &self.booking_date.to_string(),
            &self.amount_minor.to_string(),
            &self.currency,
            &self.payee,
            self.iban.as_deref().unwrap_or(""),
            self.purpose.as_deref().unwrap_or(""),
            self.kind_raw.as_deref().unwrap_or(""),
            self.card_time.as_deref().unwrap_or(""),
        ];
        let digest = Sha256::digest(parts.join("\u{1f}").as_bytes());
        digest.iter().map(|b| format!("{b:02x}")).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::TxKind;

    const HEADER: &str = "Vorgang,Datum,Kartenzeit,Betrag,Gegenseite,IBAN,BIC,Zweck,Notiz,Konto,Kontobezeichnung,Rubrik,Unterrubrik,Bargeld";

    fn west() -> Profile {
        crate::testutil::fixture_profile()
    }

    fn csv(rows: &[&str]) -> Vec<u8> {
        let mut s = format!("\u{feff}{HEADER}\r\n");
        for r in rows {
            s.push_str(r);
            s.push_str("\r\n");
        }
        s.into_bytes()
    }

    #[test]
    fn a_bank_id_alone_identifies_the_booking() {
        let data = csv(&[
            "SEPA-Lastschrift,01.10.2026,,\"-49,90 €\",Beispiel Fitness GmbH,DE00123456780000000001,TESTDEFFXXX,Beitrag,,1234567890,Girokonto,Freizeit,Sport,",
        ]);
        let row = parse_csv(&data, &west()).unwrap().remove(0);
        let plain = row.content_hash();
        let mut a = row.clone();
        a.bank_id = Some("TX-0001".into());
        let mut b = a.clone();
        b.payee = "BEISPIEL FITNESS".into();
        b.purpose = None;
        assert_ne!(a.content_hash(), plain);
        assert_eq!(a.content_hash(), b.content_hash());
        b.bank_id = Some("TX-0002".into());
        assert_ne!(a.content_hash(), b.content_hash());
    }

    #[test]
    fn parses_debit_row() {
        let data = csv(&[
            "SEPA-Lastschrift,01.10.2026,,\"-49,90 €\",Beispiel Fitness GmbH,DE00123456780000000001,TESTDEFFXXX,\"Ref. 111/222 BEITRAG 10.2026\",,1234567890,Girokonto,Freizeit,Sport,",
        ]);
        let rows = parse_csv(&data, &west()).unwrap();
        assert_eq!(rows.len(), 1);
        let r = &rows[0];
        assert_eq!(r.line, 2);
        assert_eq!(r.booking_date, Date::new(2026, 10, 1).unwrap());
        assert_eq!(r.amount_minor, -4_990);
        assert_eq!(r.currency, "EUR");
        assert_eq!(r.payee, "Beispiel Fitness GmbH");
        assert_eq!(r.iban.as_deref(), Some("DE00123456780000000001"));
        assert_eq!(r.purpose.as_deref(), Some("Ref. 111/222 BEITRAG 10.2026"));
        assert_eq!(r.kind, TxKind::DirectDebit);
        assert_eq!(r.kind_raw.as_deref(), Some("SEPA-Lastschrift"));
        assert_eq!(r.account, "1234567890");
        assert_eq!(r.account_name.as_deref(), Some("Girokonto"));
        assert_eq!(r.category.as_deref(), Some("Freizeit"));
        assert_eq!(r.subcategory.as_deref(), Some("Sport"));
        assert_eq!(r.card_time, None);
        assert!(r.raw.starts_with("SEPA-Lastschrift,01.10.2026"));
        assert!(r.raw.ends_with("Sport,"));
    }

    #[test]
    fn parses_card_row_with_short_trailing_fields() {
        let data = csv(&[
            "Kartenzahlung,03.10.2026,02.10.2026 18:42,\"-23,17 €\",Beispielmarkt Musterstadt,,,,,1234567890,Girokonto",
        ]);
        let rows = parse_csv(&data, &west()).unwrap();
        let r = &rows[0];
        assert_eq!(r.kind, TxKind::Card);
        assert_eq!(r.iban, None);
        assert_eq!(r.purpose, None);
        assert_eq!(r.card_time.as_deref(), Some("02.10.2026 18:42"));
        assert_eq!(r.category, None);
    }

    #[test]
    fn purpose_with_commas_slashes_and_colons() {
        let data = csv(&[
            "SEPA-Überweisung,30.09.2026,,\"-1150,00 €\",Vermietung Lindenhof GbR,DE00999900000000000002,TESTDEFFXXX,\"Miete 10/2026, Whg. 3: Lindenweg 7\",,1234567890,Girokonto,Wohnen,Miete,",
        ]);
        let rows = parse_csv(&data, &west()).unwrap();
        assert_eq!(
            rows[0].purpose.as_deref(),
            Some("Miete 10/2026, Whg. 3: Lindenweg 7")
        );
        assert_eq!(rows[0].amount_minor, -115_000);
        assert_eq!(rows[0].kind, TxKind::Transfer);
    }

    #[test]
    fn credit_with_thousands_separator() {
        let data = csv(&[
            "SEPA-Überweisung,28.09.2026,,\"3.245,10 €\",Musterwerk Technik GmbH,DE00999900000000000003,,Gehalt 09/2026,,1234567890,Girokonto,,,",
        ]);
        let rows = parse_csv(&data, &west()).unwrap();
        assert_eq!(rows[0].amount_minor, 324_510);
    }

    #[test]
    fn blank_rows_are_ignored_and_missing_bom_is_fine() {
        let text = format!(
            "{HEADER}\n,,,,,,,,,,,,,\nKartenzahlung,03.10.2026,,\"-1,00 €\",X,,,,,1234567890\n"
        );
        let rows = parse_csv(text.as_bytes(), &west()).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].line, 3);
        // Third review, item 5: an empty account cell is refused, never
        // the shared account "unknown".
        assert_eq!(rows[0].account, "1234567890");
        let empty = format!("{HEADER}\nKartenzahlung,03.10.2026,,\"-1,00 €\",X\n");
        let e = parse_csv(empty.as_bytes(), &west())
            .unwrap_err()
            .to_string();
        assert!(e.contains("account cell is empty on line(s) 2"), "{e}");
        // Verification round, item 5: with one account named by the other
        // rows, an empty cell takes it and is counted.
        let one = format!(
            "{HEADER}\nKartenzahlung,03.10.2026,,\"-1,00 €\",X,,,,,1234567890\nKartenzahlung,04.10.2026,,\"-2,00 €\",Y\n"
        );
        let read = parse_csv_full(one.as_bytes(), &west()).unwrap();
        assert_eq!(read.accounts_filled, 1);
        assert!(read.rows.iter().all(|r| r.account == "1234567890"));
        let two = format!(
            "{HEADER}\nKartenzahlung,03.10.2026,,\"-1,00 €\",X,,,,,1234567890\nKartenzahlung,04.10.2026,,\"-2,00 €\",Y,,,,,9876543210\nKartenzahlung,05.10.2026,,\"-3,00 €\",Z\n"
        );
        let e = parse_csv(two.as_bytes(), &west()).unwrap_err().to_string();
        assert!(e.contains("line(s) 4") && e.contains("2 account(s)"), "{e}");
        let lenient = parse_csv_lenient(two.as_bytes(), &west()).unwrap();
        assert_eq!((lenient.rows.len(), lenient.refused.len()), (2, 1));
    }

    #[test]
    fn bad_rows_name_their_line() {
        let data = csv(&[
            "Kartenzahlung,03.10.2026,,\"-1,00 €\",X,,,,,1234567890",
            "Kartenzahlung,32.10.2026,,\"-1,00 €\",X,,,,,1234567890",
        ]);
        match parse_csv(&data, &west()) {
            Err(BankError::Csv { line, reason }) => {
                assert_eq!(line, 3);
                assert!(reason.contains("32.10.2026"), "{reason}");
            }
            other => panic!("expected a CSV error, got {other:?}"),
        }
        let data = csv(&["Kartenzahlung,03.10.2026,,\"-1,0,0 €\",X,,,,,1234567890"]);
        assert!(parse_csv(&data, &west()).is_err());
    }

    #[test]
    fn error_in_a_late_row_names_the_right_line() {
        let good = "Kartenzahlung,03.10.2026,,\"-1,00 €\",X,,,,,1234567890";
        // A quoted purpose with a line break shifts every later line by one.
        let multiline =
            "SEPA-Lastschrift,02.10.2026,,\"-2,00 €\",Y,DE00123,,\"Zeile eins\nZeile zwei\",,1,G";
        let mut lines: Vec<&str> = vec![multiline];
        lines.extend(std::iter::repeat_n(good, 5_000));
        lines.push("Kartenzahlung,03.10.2026,,\"kaputt\",X,,,,,1234567890");
        lines.extend(std::iter::repeat_n(good, 10));
        match parse_csv(&csv(&lines), &west()) {
            // Header line 1, multiline record lines 2 and 3, then 5000 rows.
            Err(BankError::Csv { line, reason }) => {
                assert_eq!(line, 5_004, "{reason}");
            }
            other => panic!("expected a CSV error, got {other:?}"),
        }
        let ok = parse_csv(&csv(&lines[..4]), &west()).unwrap();
        assert_eq!(ok.iter().map(|r| r.line).collect::<Vec<_>>(), [2, 4, 5, 6]);
    }

    #[test]
    fn unclosed_quote_does_not_swallow_rows() {
        let lines = [
            "Kartenzahlung,03.10.2026,,\"-1,00 €\",Erster,,,,,1234567890",
            "Kartenzahlung,04.10.2026,,\"-2,00 €\",\"Zweiter ohne Ende",
            "Kartenzahlung,05.10.2026,,\"-3,00 €\",Dritter,,,,,1234567890",
            "Kartenzahlung,06.10.2026,,\"-4,00 €\",Vierter,,,,,1234567890",
        ];
        match parse_csv(&csv(&lines), &west()) {
            Err(BankError::Csv { line, reason }) => {
                assert_eq!(line, 3, "{reason}");
                assert!(reason.contains("not closed"), "{reason}");
            }
            other => panic!("expected a CSV error, got {other:?}"),
        }
        // The same on the last row, where the quote runs to the end of the file.
        let last = [
            "Kartenzahlung,03.10.2026,,\"-1,00 €\",Erster,,,,,1234567890",
            "Kartenzahlung,04.10.2026,,\"-2,00 €\",\"Letzter ohne Ende",
        ];
        match parse_csv(&csv(&last), &west()) {
            Err(BankError::Csv { line, reason }) => {
                assert_eq!(line, 3, "{reason}");
                assert!(reason.contains("not closed"), "{reason}");
            }
            other => panic!("expected a CSV error, got {other:?}"),
        }
        // A quote inside an unquoted field is a plain character.
        let inner = ["Kartenzahlung,03.10.2026,,\"-1,00 €\",Cafe 5\" Eck,,,,,1234567890"];
        assert_eq!(
            parse_csv(&csv(&inner), &west()).unwrap()[0].payee,
            "Cafe 5\" Eck"
        );
        // A real multi-line purpose that does not look like a row imports.
        let ok = [
            "Kartenzahlung,03.10.2026,,\"-1,00 €\",\"Zeile eins\n04.10.2026 Zeile zwei\",,,,,1234567890",
            "Kartenzahlung,05.10.2026,,\"-3,00 €\",Dritter,,,,,1234567890",
        ];
        assert_eq!(parse_csv(&csv(&ok), &west()).unwrap().len(), 2);
    }

    #[test]
    fn encoding_and_empty_file_errors() {
        let mut data = csv(&["Kartenzahlung,03.10.2026,,\"-1,00 €\",X,,,,,1234567890"]);
        data.extend_from_slice(b"Kartenzahlung,04.10.2026,,\"-1,00 \xff\",X\n");
        match parse_csv(&data, &west()) {
            Err(BankError::Csv { line, reason }) => {
                assert_eq!(line, 3);
                assert!(reason.contains("UTF-8"), "{reason}");
            }
            other => panic!("expected an encoding error, got {other:?}"),
        }
        for empty in [&b""[..], "\u{feff}".as_bytes(), b"\r\n \n"] {
            let err = parse_csv(empty, &west()).unwrap_err();
            assert!(matches!(err, BankError::EmptyFile), "{err:?}");
            assert_eq!(err.to_string(), "the file is empty");
        }
    }

    #[test]
    fn missing_column_and_bad_encoding() {
        let text = "Datum,Betrag\n01.10.2026,\"1,00\"\n";
        match parse_csv(text.as_bytes(), &west()) {
            Err(BankError::Csv { reason, .. }) => assert!(reason.contains("Datum")),
            other => panic!("expected missing column, got {other:?}"),
        }
        assert!(parse_csv(&[0xff, 0xfe, 0x00], &west()).is_err());
    }

    #[test]
    fn skip_lines_and_custom_profile() {
        let profile = Profile::from_toml_str(
            r#"
            name = "other"
            delimiter = ";"
            skip_lines = 2
            date_format = "yyyy-mm-dd"
            currency = "EUR"
            default_account = "DE00300000000012345678"
            [amount]
            decimal_separator = "."
            sign = "positive_is_debit"
            [columns]
            booking_date = "Date"
            amount = "Amount"
            payee = "Name"
            "#,
        )
        .unwrap();
        let text = "Export\nAccount: x\nDate;Amount;Name\n2026-10-01;12.50;Shop\n";
        let rows = parse_csv(text.as_bytes(), &profile).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].amount_minor, -1_250);
        assert_eq!(rows[0].account, "DE00300000000012345678");
        assert_eq!(rows[0].line, 4);
        assert_eq!(rows[0].raw, "2026-10-01;12.50;Shop");
    }

    #[test]
    fn lenient_read_collects_bad_rows() {
        let data = csv(&[
            "Kartenzahlung,03.10.2026,,\"-1,00 €\",X,,,,,1234567890",
            "Kartenzahlung,32.10.2026,,\"-1,00 €\",Y,,,,,1234567890",
            "Kartenzahlung,04.10.2026,,\"kaputt\",Z,,,,,1234567890",
            "Kartenzahlung,05.10.2026,,\"-3,00 €\",W,,,,,1234567890",
        ]);
        let read = parse_csv_lenient(&data, &west()).unwrap();
        assert_eq!(read.rows.len(), 2);
        assert_eq!(
            read.refused.iter().map(|r| r.line).collect::<Vec<_>>(),
            [3, 4]
        );
        assert!(read.refused[0].reason.contains("32.10.2026"));
        // The strict read fails on the first of them, as before.
        assert!(matches!(
            parse_csv(&data, &west()),
            Err(BankError::Csv { line: 3, .. })
        ));
        // File-level problems stay errors.
        assert!(parse_csv_lenient(b"", &west()).is_err());
        assert!(parse_csv_lenient(b"Datum,Betrag\n", &west()).is_err());
    }

    #[test]
    fn windows_1252_export_reads_through_its_profile() {
        let profile = Profile::from_toml_str(
            r#"
            name = "ansi"
            delimiter = ";"
            encoding = "windows-1252"
            date_format = "dd.mm.yyyy"
            currency = "EUR"
            default_account = "DE00300000000012345678"
            [amount]
            decimal_separator = ","
            [columns]
            booking_date = "Datum"
            amount = "Betrag"
            payee = "Empfänger"
            "#,
        )
        .unwrap();
        let bytes = b"Datum;Betrag;Empf\xe4nger\n01.10.2026;-12,50;M\xfcller \x80 Laden\n";
        let rows = parse_csv(bytes, &profile).unwrap();
        assert_eq!(rows[0].payee, "Müller € Laden");
        assert_eq!(rows[0].amount_minor, -1_250);
        // Read as UTF-8 the same bytes are refused with the hint.
        let mut utf8 = profile.clone();
        utf8.encoding = Encoding::Utf8;
        let err = parse_csv(bytes, &utf8).unwrap_err().to_string();
        assert!(err.contains("UTF-8"), "{err}");
    }

    #[test]
    fn content_hash_ignores_category_but_not_amount() {
        let data = csv(&[
            "SEPA-Lastschrift,01.10.2026,,\"-49,90 €\",Beispiel Fitness GmbH,DE00123456780000000001,TESTDEFFXXX,Beitrag,,1234567890,Girokonto,Freizeit,Sport,",
            "SEPA-Lastschrift,01.10.2026,,\"-49,90 €\",Beispiel Fitness GmbH,DE00123456780000000001,TESTDEFFXXX,Beitrag,,1234567890,Giro,Sonstiges,,",
            "SEPA-Lastschrift,01.10.2026,,\"-49,91 €\",Beispiel Fitness GmbH,DE00123456780000000001,TESTDEFFXXX,Beitrag,,1234567890,Girokonto,Freizeit,Sport,",
        ]);
        let rows = parse_csv(&data, &west()).unwrap();
        assert_eq!(rows[0].content_hash(), rows[1].content_hash());
        assert_ne!(rows[0].content_hash(), rows[2].content_hash());
        assert_eq!(rows[0].content_hash().len(), 64);
    }
}
