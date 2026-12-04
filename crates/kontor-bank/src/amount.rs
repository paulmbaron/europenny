//! Amount parsing into integer minor units, and formatting back.
//!
//! Amounts never pass through floating point. A string such as `"-1.234,56 €"`
//! becomes `-123456` minor units under a German format.

use serde::{Deserialize, Serialize};

use crate::error::{BankError, Result};

/// How the export marks debits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SignConvention {
    /// A negative amount is money leaving the account (the usual case).
    #[default]
    NegativeIsDebit,
    /// A positive amount is money leaving the account. Amounts are negated on import.
    PositiveIsDebit,
}

/// How amounts are written in an export.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AmountFormat {
    /// Decimal separator, for example `,`.
    #[serde(default = "default_decimal")]
    pub decimal_separator: char,
    /// Optional thousands separator, for example `.`. When set, groups after
    /// the first must have exactly three digits.
    #[serde(default)]
    pub thousands_separator: Option<char>,
    /// Currency markers stripped from the start or end, for example `€` or `EUR`.
    #[serde(default)]
    pub currency_symbols: Vec<String>,
    /// Digits after the decimal separator that make one major unit (2 for EUR).
    #[serde(default = "default_minor_digits")]
    pub minor_digits: u8,
    /// Which sign means debit.
    #[serde(default)]
    pub sign: SignConvention,
}

fn default_decimal() -> char {
    ','
}

fn default_minor_digits() -> u8 {
    2
}

impl Default for AmountFormat {
    fn default() -> Self {
        AmountFormat {
            decimal_separator: default_decimal(),
            thousands_separator: Some('.'),
            currency_symbols: vec!["€".to_string(), "EUR".to_string()],
            minor_digits: default_minor_digits(),
            sign: SignConvention::NegativeIsDebit,
        }
    }
}

impl AmountFormat {
    /// Reject formats that cannot be parsed unambiguously.
    pub fn validate(&self) -> Result<()> {
        if Some(self.decimal_separator) == self.thousands_separator {
            return Err(BankError::Profile(
                "decimal and thousands separator must differ".to_string(),
            ));
        }
        if self.decimal_separator.is_ascii_digit()
            || self.thousands_separator.is_some_and(|c| c.is_ascii_digit())
        {
            return Err(BankError::Profile(
                "separators cannot be digits".to_string(),
            ));
        }
        if self.minor_digits > 4 {
            return Err(BankError::Profile(
                "minor_digits must be 0 to 4".to_string(),
            ));
        }
        Ok(())
    }
}

fn strip_currency<'a>(mut s: &'a str, symbols: &[String]) -> &'a str {
    loop {
        let before = s;
        for sym in symbols.iter().filter(|sym| !sym.is_empty()) {
            if let Some(rest) = s.strip_suffix(sym.as_str()) {
                s = rest;
            }
            if let Some(rest) = s.strip_prefix(sym.as_str()) {
                s = rest;
            }
        }
        if s == before {
            return s;
        }
    }
}

/// Parse an amount into signed minor units, where a negative value is a debit.
pub fn parse_amount(input: &str, format: &AmountFormat) -> Result<i64> {
    let err = |reason: &str| BankError::Amount {
        input: input.to_string(),
        reason: reason.to_string(),
    };
    let compact: String = input.chars().filter(|c| !c.is_whitespace()).collect();
    let mut s = strip_currency(&compact, &format.currency_symbols);
    let mut negative = false;
    if let Some(rest) = s.strip_prefix(['-', '\u{2212}']) {
        negative = true;
        s = rest;
    } else if let Some(rest) = s.strip_prefix('+') {
        s = rest;
    } else if let Some(rest) = s.strip_suffix(['-', '\u{2212}']) {
        negative = true;
        s = rest;
    } else if let Some(rest) = s.strip_suffix('+') {
        s = rest;
    }
    let s = strip_currency(s, &format.currency_symbols);
    if s.is_empty() {
        return Err(err("no digits"));
    }

    let mut parts = s.split(format.decimal_separator);
    let int_part = parts.next().unwrap_or("");
    let frac_part = parts.next();
    if parts.next().is_some() {
        return Err(err("more than one decimal separator"));
    }

    let int_digits: String = match format.thousands_separator {
        Some(sep) if int_part.contains(sep) => {
            let groups: Vec<&str> = int_part.split(sep).collect();
            let first_ok = groups.first().is_some_and(|g| (1..=3).contains(&g.len()));
            let rest_ok = groups.iter().skip(1).all(|g| g.len() == 3);
            if !first_ok || !rest_ok {
                return Err(err("misplaced thousands separator"));
            }
            groups.concat()
        }
        _ => int_part.to_string(),
    };
    if !int_digits.chars().all(|c| c.is_ascii_digit()) {
        return Err(err("unexpected character"));
    }

    let digits = usize::from(format.minor_digits);
    let frac_digits = match frac_part {
        Some(f) if f.is_empty() || !f.chars().all(|c| c.is_ascii_digit()) => {
            return Err(err("bad digits after the decimal separator"));
        }
        Some(f) if f.len() > digits => {
            return Err(err("more decimal places than the currency has"));
        }
        Some(f) => format!("{f:0<digits$}"),
        None => "0".repeat(digits),
    };
    if int_digits.is_empty() && frac_part.is_none() {
        return Err(err("no digits"));
    }

    let all = format!("{int_digits}{frac_digits}");
    let magnitude: i64 = if all.is_empty() {
        0
    } else {
        all.parse().map_err(|_| err("amount too large"))?
    };
    let signed = if negative { -magnitude } else { magnitude };
    Ok(match format.sign {
        SignConvention::NegativeIsDebit => signed,
        SignConvention::PositiveIsDebit => -signed,
    })
}

/// Format minor units with a decimal point, for example `-87413` as `-874.13`.
pub fn format_minor(minor: i64, digits: u8) -> String {
    let sign = if minor < 0 { "-" } else { "" };
    let abs = minor.unsigned_abs();
    if digits == 0 {
        return format!("{sign}{abs}");
    }
    let scale = 10u64.pow(u32::from(digits));
    let width = usize::from(digits);
    format!("{sign}{}.{:0width$}", abs / scale, abs % scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn de() -> AmountFormat {
        AmountFormat::default()
    }

    #[test]
    fn parses_c24_amounts() {
        assert_eq!(parse_amount("-874,13 €", &de()).unwrap(), -87_413);
        assert_eq!(parse_amount("3499,00 €", &de()).unwrap(), 349_900);
        assert_eq!(parse_amount("-2374,13 €", &de()).unwrap(), -237_413);
        assert_eq!(parse_amount("-49,90\u{a0}€", &de()).unwrap(), -4_990);
        assert_eq!(parse_amount("1,00 €", &de()).unwrap(), 100);
    }

    #[test]
    fn parses_thousands_separator() {
        assert_eq!(parse_amount("1.234,56", &de()).unwrap(), 123_456);
        assert_eq!(
            parse_amount("-1.234.567,89 EUR", &de()).unwrap(),
            -123_456_789
        );
        assert_eq!(parse_amount("1.234", &de()).unwrap(), 123_400);
        assert!(parse_amount("12.34,00", &de()).is_err());
        assert!(parse_amount("1.2345,00", &de()).is_err());
    }

    #[test]
    fn parses_signs_and_short_fractions() {
        assert_eq!(parse_amount("+12,5", &de()).unwrap(), 1_250);
        assert_eq!(parse_amount("12,50-", &de()).unwrap(), -1_250);
        assert_eq!(parse_amount("€ -7", &de()).unwrap(), -700);
        assert_eq!(parse_amount("\u{2212}3,00", &de()).unwrap(), -300);
        assert_eq!(parse_amount(",50", &de()).unwrap(), 50);
        assert_eq!(parse_amount("0,00 €", &de()).unwrap(), 0);
    }

    #[test]
    fn rejects_bad_amounts() {
        for bad in [
            "",
            "€",
            "-",
            "abc",
            "1,2,3",
            "12,345",
            "12,",
            "1x,00",
            "12.50.1,00",
        ] {
            assert!(parse_amount(bad, &de()).is_err(), "{bad:?} should fail");
        }
        assert!(parse_amount("99999999999999999999,00", &de()).is_err());
    }

    #[test]
    fn point_decimal_format() {
        let fmt = AmountFormat {
            decimal_separator: '.',
            thousands_separator: Some(','),
            currency_symbols: vec![],
            minor_digits: 2,
            sign: SignConvention::PositiveIsDebit,
        };
        assert_eq!(parse_amount("1,234.56", &fmt).unwrap(), -123_456);
        assert_eq!(parse_amount("-10.00", &fmt).unwrap(), 1_000);
    }

    #[test]
    fn validate_rejects_ambiguous_format() {
        let mut fmt = de();
        assert!(fmt.validate().is_ok());
        fmt.thousands_separator = Some(',');
        assert!(fmt.validate().is_err());
        let mut fmt = de();
        fmt.minor_digits = 9;
        assert!(fmt.validate().is_err());
    }

    #[test]
    fn formats_minor_units() {
        assert_eq!(format_minor(-87_413, 2), "-874.13");
        assert_eq!(format_minor(5, 2), "0.05");
        assert_eq!(format_minor(0, 2), "0.00");
        assert_eq!(format_minor(349_900, 2), "3499.00");
        assert_eq!(format_minor(42, 0), "42");
        assert_eq!(format_minor(i64::MIN, 2), "-92233720368547758.08");
    }
}
