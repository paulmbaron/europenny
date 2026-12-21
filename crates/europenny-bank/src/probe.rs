//! A first look at a file before a profile exists: its first lines as
//! text, the encoding, the delimiter candidates and the likely header.
//! Nothing else is interpreted; the session writes the profile.
//!
//! Account and card numbers are never shown in full: every IBAN and every
//! number of seven or more digits (in one run or in groups with single
//! spaces) in the shown lines keeps only its last four
//! characters ([`mask_numbers`]).

use serde::Serialize;

use crate::encoding::{Encoding, decode_single_byte};

/// Lines shown at most.
pub const PROBE_LINES: usize = 20;
/// Characters shown of one line at most.
pub const PROBE_LINE_CHARS: usize = 300;
/// Lines examined for delimiters and the header.
const SCAN_LINES: usize = 60;
/// The delimiters looked for.
const DELIMITERS: [char; 4] = [';', ',', '\t', '|'];

/// How often one delimiter splits the examined lines.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DelimiterCandidate {
    /// The delimiter.
    pub delimiter: char,
    /// Examined lines it splits into two or more fields (outside quotes).
    pub lines_with: usize,
    /// The most common number of fields among those lines.
    pub modal_fields: usize,
    /// Lines with exactly that number of fields.
    pub lines_at_modal: usize,
}

/// What [`probe`] sees in a file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Probe {
    /// `utf-8`, `utf-16le`, `utf-16be` or `windows-1252` (a file that is
    /// not UTF-8; ISO-8859-1 reads the same for letters).
    pub encoding: String,
    /// A byte order mark starts the file.
    pub bom: bool,
    /// The `encoding` a profile needs; none for UTF-16, which a profile
    /// cannot read (export again as CSV in UTF-8 or ANSI).
    pub profile_encoding: Option<Encoding>,
    /// `crlf`, `lf`, `cr` or `none`.
    pub line_ending: String,
    /// Lines in the file.
    pub total_lines: usize,
    /// The first lines, numbers masked, each cut at [`PROBE_LINE_CHARS`].
    pub lines: Vec<String>,
    /// Delimiter candidates, most consistent first.
    pub delimiters: Vec<DelimiterCandidate>,
    /// The most consistent delimiter, when any splits the lines.
    pub likely_delimiter: Option<char>,
    /// The likely header line (1-based).
    pub header_line: Option<usize>,
    /// `skip_lines` for a profile: lines before the header.
    pub skip_lines: Option<usize>,
    /// The column names of the header line.
    pub columns: Vec<String>,
}

/// The file's text and what was detected about its encoding.
fn decode(bytes: &[u8]) -> (String, String, bool, Option<Encoding>) {
    if let Some(rest) = bytes.strip_prefix(b"\xef\xbb\xbf") {
        let text = String::from_utf8_lossy(rest).into_owned();
        return (text, "utf-8".into(), true, Some(Encoding::Utf8));
    }
    let utf16 = |rest: &[u8], le: bool| -> String {
        let units = rest.as_chunks::<2>().0.iter().map(|c| {
            if le {
                u16::from_le_bytes(*c)
            } else {
                u16::from_be_bytes(*c)
            }
        });
        char::decode_utf16(units)
            .map(|r| r.unwrap_or('\u{fffd}'))
            .collect()
    };
    if let Some(rest) = bytes.strip_prefix(b"\xff\xfe") {
        return (utf16(rest, true), "utf-16le".into(), true, None);
    }
    if let Some(rest) = bytes.strip_prefix(b"\xfe\xff") {
        return (utf16(rest, false), "utf-16be".into(), true, None);
    }
    match std::str::from_utf8(bytes) {
        Ok(t) => (t.to_string(), "utf-8".into(), false, Some(Encoding::Utf8)),
        Err(_) => (
            decode_single_byte(bytes, Encoding::Windows1252),
            "windows-1252".into(),
            false,
            Some(Encoding::Windows1252),
        ),
    }
}

/// The fields of `line` split at `delimiter` outside double quotes, with
/// the quotes removed and surrounding space trimmed.
fn split_fields(line: &str, delimiter: char) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut in_quote = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if in_quote && chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            '"' => in_quote = !in_quote,
            c if c == delimiter && !in_quote => fields.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    fields.push(cur);
    fields.into_iter().map(|f| f.trim().to_string()).collect()
}

/// Every IBAN and every number of seven or more digits (in one run or in
/// groups with single spaces) keeps only its last
/// four characters: `DE00123456780012345678` becomes `****5678`.
pub fn mask_numbers(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let boundary = i == 0 || !chars[i - 1].is_alphanumeric();
        if boundary && let Some((end, kept)) = number_at(&chars, i) {
            out.push_str("****");
            out.extend(kept.iter());
            i = end;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// A maskable number starting at `i`: its end and its last four
/// characters.
fn number_at(chars: &[char], i: usize) -> Option<(usize, Vec<char>)> {
    let at = |k: usize| chars.get(k).copied();
    let is_iban_start = at(i).is_some_and(|c| c.is_ascii_uppercase())
        && at(i + 1).is_some_and(|c| c.is_ascii_uppercase())
        && at(i + 2).is_some_and(|c| c.is_ascii_digit())
        && at(i + 3).is_some_and(|c| c.is_ascii_digit());
    if is_iban_start {
        // Groups of capital letters and digits, single spaces between
        // them; a group with a small letter (a word after the IBAN) or one
        // that would make it longer than 34 characters ends it.
        let group_at = |k: usize| -> Vec<char> {
            let mut g = Vec::new();
            while let Some(c) = at(k + g.len()) {
                if c.is_ascii_alphanumeric() {
                    g.push(c);
                } else {
                    break;
                }
            }
            g
        };
        let mut body = group_at(i);
        let mut j = i + body.len();
        while at(j) == Some(' ') {
            let g = group_at(j + 1);
            if g.is_empty() || g.iter().any(char::is_ascii_lowercase) || body.len() + g.len() > 34 {
                break;
            }
            j += 1 + g.len();
            body.extend(g);
        }
        let ends_word = !at(j).is_some_and(char::is_alphanumeric);
        if (15..=34).contains(&body.len()) && ends_word {
            let kept = body[body.len() - 4..].to_vec();
            return Some((j, kept));
        }
    }
    // Digits, in one run or in groups with single spaces between them (an
    // account number printed as `0099 8877 66`).
    let mut j = i;
    let mut end = i;
    let mut digits: Vec<char> = Vec::new();
    loop {
        let start = j;
        while at(j).is_some_and(|c| c.is_ascii_digit()) {
            digits.push(chars[j]);
            j += 1;
        }
        if j == start {
            break;
        }
        end = j;
        if at(j) == Some(' ') && at(j + 1).is_some_and(|c| c.is_ascii_digit()) {
            j += 1;
        } else {
            break;
        }
    }
    let ends_word = !at(end).is_some_and(char::is_alphanumeric);
    if digits.len() >= MASKED_DIGITS && ends_word {
        return Some((end, digits[digits.len() - 4..].to_vec()));
    }
    None
}

/// From this many digits on, a number is masked: account numbers have
/// seven or more.
const MASKED_DIGITS: usize = 7;

/// Look at a file: see [`Probe`]. Never fails; an empty file gives an
/// empty probe.
pub fn probe(bytes: &[u8]) -> Probe {
    let (text, encoding, bom, profile_encoding) = decode(bytes);
    let line_ending = if text.contains("\r\n") {
        "crlf"
    } else if text.contains('\n') {
        "lf"
    } else if text.contains('\r') {
        "cr"
    } else {
        "none"
    };
    let all: Vec<&str> = text.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let all: Vec<&str> = match all.last() {
        Some(&"") => all[..all.len() - 1].to_vec(),
        _ => all,
    };
    let lines: Vec<String> = all
        .iter()
        .take(PROBE_LINES)
        .map(|l| {
            let masked = mask_numbers(l);
            if masked.chars().count() > PROBE_LINE_CHARS {
                let cut: String = masked.chars().take(PROBE_LINE_CHARS).collect();
                format!("{cut}...")
            } else {
                masked
            }
        })
        .collect();
    let scan: Vec<&str> = all.iter().take(SCAN_LINES).copied().collect();
    let mut delimiters: Vec<DelimiterCandidate> = DELIMITERS
        .iter()
        .map(|&d| {
            let counts: Vec<usize> = scan
                .iter()
                .map(|l| split_fields(l, d).len())
                .filter(|n| *n > 1)
                .collect();
            let mut modal = 0;
            let mut at_modal = 0;
            for &n in &counts {
                let c = counts.iter().filter(|m| **m == n).count();
                if c > at_modal || (c == at_modal && n > modal) {
                    modal = n;
                    at_modal = c;
                }
            }
            DelimiterCandidate {
                delimiter: d,
                lines_with: counts.len(),
                modal_fields: modal,
                lines_at_modal: at_modal,
            }
        })
        .filter(|c| c.lines_with > 0)
        .collect();
    delimiters.sort_by(|a, b| {
        (b.lines_at_modal, b.modal_fields).cmp(&(a.lines_at_modal, a.modal_fields))
    });
    let likely = delimiters.first().cloned();
    let header = likely.as_ref().and_then(|c| {
        scan.iter().position(|l| {
            let f = split_fields(l, c.delimiter);
            let with_digit = f
                .iter()
                .filter(|x| x.chars().any(|ch| ch.is_ascii_digit()))
                .count();
            let named = f.iter().filter(|x| !x.is_empty()).count();
            f.len() == c.modal_fields && with_digit * 2 < f.len() && named * 2 > f.len()
        })
    });
    let columns = match (&likely, header) {
        (Some(c), Some(h)) => split_fields(scan[h], c.delimiter)
            .into_iter()
            .map(|f| mask_numbers(&f))
            .collect(),
        _ => Vec::new(),
    };
    Probe {
        encoding,
        bom,
        profile_encoding,
        line_ending: line_ending.to_string(),
        total_lines: all.len(),
        lines,
        delimiters,
        likely_delimiter: likely.map(|c| c.delimiter),
        header_line: header.map(|h| h + 1),
        skip_lines: header,
        columns,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_ibans_and_long_numbers() {
        assert_eq!(
            mask_numbers("Konto DE00 1234 5678 0012 3456 78 Giro"),
            "Konto ****5678 Giro"
        );
        assert_eq!(mask_numbers("DE00123456780012345678;x"), "****5678;x");
        assert_eq!(
            mask_numbers("Kontonummer 1234567890"),
            "Kontonummer ****7890"
        );
        // Seven digits are an account number too; dates and amounts stay.
        assert_eq!(
            mask_numbers("01.10.2026;-1.234,56;Ref 1234567"),
            "01.10.2026;-1.234,56;Ref ****4567"
        );
        assert_eq!(mask_numbers("Ref 123456;x"), "Ref 123456;x");
        // Spaced groups: one number.
        assert_eq!(
            mask_numbers("Konto 0099 8877 66;Giro"),
            "Konto ****7766;Giro"
        );
        assert_eq!(mask_numbers("Kto. 123 4567"), "Kto. ****4567");
        assert_eq!(mask_numbers("Whg 3 Haus 12"), "Whg 3 Haus 12");
        assert_eq!(mask_numbers("AB12345678X"), "AB12345678X");
        assert_eq!(mask_numbers("DE12 short"), "DE12 short");
    }

    #[test]
    fn semicolon_export_with_preamble_in_windows_1252() {
        let bytes = b"Kontoauszug Beispielbank\r\nKonto;DE00123456780012345678\r\n\r\nBuchungstag;Valuta;Empf\xe4nger;Verwendungszweck;Betrag\r\n01.10.2026;01.10.2026;Beispiel Fitness;Beitrag;-49,90\r\n02.10.2026;02.10.2026;\"Laden; Musterstadt\";Einkauf;-12,00\r\n";
        let p = probe(bytes);
        assert_eq!(p.encoding, "windows-1252");
        assert_eq!(p.profile_encoding, Some(Encoding::Windows1252));
        assert!(!p.bom);
        assert_eq!(p.line_ending, "crlf");
        assert_eq!(p.total_lines, 6);
        assert_eq!(p.likely_delimiter, Some(';'));
        assert_eq!(p.header_line, Some(4));
        assert_eq!(p.skip_lines, Some(3));
        assert_eq!(
            p.columns,
            [
                "Buchungstag",
                "Valuta",
                "Empfänger",
                "Verwendungszweck",
                "Betrag"
            ]
        );
        assert_eq!(p.lines[1], "Konto;****5678");
        assert!(!p.lines.join("\n").contains("12345678001"));
        let semi = &p.delimiters[0];
        assert_eq!((semi.modal_fields, semi.lines_at_modal), (5, 3));
    }

    #[test]
    fn utf8_bom_comma_and_utf16() {
        let p = probe("\u{feff}Date,Amount,Name\n2026-10-01,-1.00,Shop\n".as_bytes());
        assert_eq!((p.encoding.as_str(), p.bom), ("utf-8", true));
        assert_eq!(p.likely_delimiter, Some(','));
        assert_eq!(p.header_line, Some(1));
        assert_eq!(p.line_ending, "lf");
        let mut le = vec![0xff, 0xfe];
        for u in "a;b\n1;2\n".encode_utf16() {
            le.extend_from_slice(&u.to_le_bytes());
        }
        let p = probe(&le);
        assert_eq!(p.encoding, "utf-16le");
        assert_eq!(p.profile_encoding, None);
        assert_eq!(p.lines, ["a;b", "1;2"]);
        let empty = probe(b"");
        assert_eq!(empty.total_lines, 0);
        assert!(empty.likely_delimiter.is_none() && empty.columns.is_empty());
        let one = probe(b"just text");
        assert_eq!((one.line_ending.as_str(), one.header_line), ("none", None));
    }

    #[test]
    fn long_lines_are_cut_and_many_lines_capped() {
        let long = "x".repeat(400);
        let text = format!("{long}\n").repeat(30);
        let p = probe(text.as_bytes());
        assert_eq!(p.lines.len(), PROBE_LINES);
        assert_eq!(p.lines[0].chars().count(), PROBE_LINE_CHARS + 3);
        assert_eq!(p.total_lines, 30);
    }

    #[test]
    fn fields_split_outside_quotes() {
        assert_eq!(
            split_fields("a;\"b;c\";\"d\"\"e\"", ';'),
            ["a", "b;c", "d\"e"]
        );
    }
}
