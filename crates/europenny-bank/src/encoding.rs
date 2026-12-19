//! Text encodings of bank exports: UTF-8, Windows-1252 and ISO-8859-1.
//!
//! Many banks still export in Windows-1252. A profile names the encoding;
//! the probe guesses it. Decoding never fails for the two single-byte
//! encodings: every byte maps to one character (Windows-1252's five unused
//! bytes map to the control character of the same number, as browsers do).

use serde::{Deserialize, Serialize};

/// The encoding a profile reads a file in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub enum Encoding {
    /// UTF-8, with or without a byte order mark.
    #[default]
    #[serde(rename = "utf-8")]
    Utf8,
    /// Windows-1252 (Western European, the usual "ANSI" export).
    #[serde(rename = "windows-1252")]
    Windows1252,
    /// ISO-8859-1 (Latin-1).
    #[serde(rename = "iso-8859-1")]
    Latin1,
}

impl Encoding {
    /// The name as written in a profile.
    pub fn as_str(self) -> &'static str {
        match self {
            Encoding::Utf8 => "utf-8",
            Encoding::Windows1252 => "windows-1252",
            Encoding::Latin1 => "iso-8859-1",
        }
    }
}

/// Windows-1252 bytes 0x80 to 0x9F; the rest equals ISO-8859-1.
const CP1252_HIGH: [char; 32] = [
    '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}',
    '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
];

/// Decode a single-byte encoding. For UTF-8 use `std::str::from_utf8`.
pub fn decode_single_byte(bytes: &[u8], encoding: Encoding) -> String {
    bytes
        .iter()
        .map(|&b| match (encoding, b) {
            (Encoding::Windows1252, 0x80..=0x9F) => CP1252_HIGH[usize::from(b - 0x80)],
            _ => char::from(b),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_byte_decoding() {
        // "Überweisung 12,50 €" in Windows-1252.
        let bytes = b"\xdcberweisung 12,50 \x80";
        assert_eq!(
            decode_single_byte(bytes, Encoding::Windows1252),
            "Überweisung 12,50 €"
        );
        assert_eq!(
            decode_single_byte(bytes, Encoding::Latin1),
            "Überweisung 12,50 \u{80}"
        );
        assert_eq!(decode_single_byte(b"\x81", Encoding::Windows1252), "\u{81}");
        assert_eq!(Encoding::default(), Encoding::Utf8);
        assert_eq!(Encoding::Windows1252.as_str(), "windows-1252");
        assert_eq!(Encoding::Utf8.as_str(), "utf-8");
        assert_eq!(Encoding::Latin1.as_str(), "iso-8859-1");
    }
}
