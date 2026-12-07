//! Exact money and percentage arithmetic. No floating point anywhere.

use anyhow::{Result, bail};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::ops::{Add, AddAssign, Neg, Sub};

/// An amount of US dollars in whole cents. Negative values are refunds/credits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Cents(pub i64);

impl Cents {
    pub const ZERO: Cents = Cents(0);

    /// Parse the many spellings found in invoices and spreadsheets:
    /// `20`, `20.5`, `20.00`, `$20.00`, ` $1,004.51 `, `-25.00`, `$(25.00)`, `(25.00)`, `$-25`.
    pub fn parse(input: &str) -> Result<Cents> {
        let mut s: String = input.trim().chars().filter(|c| !c.is_whitespace()).collect();
        if s.is_empty() {
            bail!("empty amount");
        }
        let mut negative = false;
        if s.starts_with('-') {
            negative = true;
            s.remove(0);
        }
        if let Some(rest) = s.strip_prefix('$') {
            s = rest.to_string();
        } else if let Some(rest) = s.strip_prefix("USD") {
            s = rest.to_string();
        }
        if s.starts_with('-') {
            negative = !negative;
            s.remove(0);
        }
        if s.starts_with('(') && s.ends_with(')') {
            negative = !negative;
            s = s[1..s.len() - 1].to_string();
            if let Some(rest) = s.strip_prefix('$') {
                s = rest.to_string();
            }
        }
        let s = s.replace(',', "");
        if s.is_empty() || s == "-" {
            bail!("not an amount: {input:?}");
        }
        let (whole, frac) = match s.split_once('.') {
            Some((w, f)) => (w, f),
            None => (s.as_str(), ""),
        };
        if whole.is_empty() && frac.is_empty() {
            bail!("not an amount: {input:?}");
        }
        if !whole.chars().all(|c| c.is_ascii_digit()) || !frac.chars().all(|c| c.is_ascii_digit()) {
            bail!("not an amount: {input:?}");
        }
        if frac.len() > 2 {
            bail!("amount has more than 2 decimal places: {input:?}");
        }
        let whole: i64 = if whole.is_empty() { 0 } else { whole.parse()? };
        let frac_cents: i64 = match frac.len() {
            0 => 0,
            1 => frac.parse::<i64>()? * 10,
            _ => frac.parse()?,
        };
        let v =
            whole.checked_mul(100).and_then(|w| w.checked_add(frac_cents)).ok_or_else(|| anyhow::anyhow!("amount too large: {input:?}"))?;
        Ok(Cents(if negative { -v } else { v }))
    }

    pub fn abs(self) -> Cents {
        Cents(self.0.abs())
    }

    pub fn is_negative(self) -> bool {
        self.0 < 0
    }

    /// `-25.00`, `1004.51` (canonical storage form).
    pub fn plain(self) -> String {
        let sign = if self.0 < 0 { "-" } else { "" };
        let a = self.0.unsigned_abs();
        format!("{sign}{}.{:02}", a / 100, a % 100)
    }

    /// `1004.51` without sign (used for grounding and file names).
    pub fn plain_abs(self) -> String {
        self.abs().plain()
    }

    /// Spreadsheet style: `$1,004.51`, negatives as `$(25.00)`.
    pub fn sheet(self) -> String {
        let a = self.0.unsigned_abs();
        let body = format!("{}.{:02}", group_thousands(a / 100), a % 100);
        if self.0 < 0 { format!("$({body})") } else { format!("${body}") }
    }

    /// Value as f64 for spreadsheet cells only (never used for arithmetic).
    pub fn as_f64(self) -> f64 {
        self.0 as f64 / 100.0
    }
}

fn group_thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

impl fmt::Display for Cents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.plain())
    }
}

impl Add for Cents {
    type Output = Cents;
    fn add(self, o: Cents) -> Cents {
        Cents(self.0 + o.0)
    }
}
impl AddAssign for Cents {
    fn add_assign(&mut self, o: Cents) {
        self.0 += o.0;
    }
}
impl Sub for Cents {
    type Output = Cents;
    fn sub(self, o: Cents) -> Cents {
        Cents(self.0 - o.0)
    }
}
impl Neg for Cents {
    type Output = Cents;
    fn neg(self) -> Cents {
        Cents(-self.0)
    }
}
impl std::iter::Sum for Cents {
    fn sum<I: Iterator<Item = Cents>>(iter: I) -> Cents {
        iter.fold(Cents::ZERO, |a, b| a + b)
    }
}

impl Serialize for Cents {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.plain())
    }
}
impl<'de> Deserialize<'de> for Cents {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Cents::parse(&s).map_err(serde::de::Error::custom)
    }
}

/// A percentage in basis points (1% = 100 bp). `90` → 9000, `87.5` → 8750.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pct(pub u32);

impl Pct {
    pub const FULL: Pct = Pct(10_000);

    pub fn parse(input: &str) -> Result<Pct> {
        let s = input.trim().trim_end_matches('%').trim();
        let (whole, frac) = match s.split_once('.') {
            Some((w, f)) => (w, f.trim_end_matches('0')),
            None => (s, ""),
        };
        if whole.is_empty() || !whole.chars().all(|c| c.is_ascii_digit()) || !frac.chars().all(|c| c.is_ascii_digit()) {
            bail!("not a percentage: {input:?}");
        }
        if frac.len() > 2 {
            bail!("percentage has more than 2 decimal places: {input:?}");
        }
        let w: u32 = whole.parse()?;
        let f: u32 = match frac.len() {
            0 => 0,
            1 => frac.parse::<u32>()? * 10,
            _ => frac.parse()?,
        };
        let bp = w * 100 + f;
        if bp > 10_000 {
            bail!("percentage over 100: {input:?}");
        }
        Ok(Pct(bp))
    }

    /// Canonical storage: `90`, `87.5`, `33.33`.
    pub fn plain(self) -> String {
        let w = self.0 / 100;
        let f = self.0 % 100;
        if f == 0 {
            w.to_string()
        } else if f.is_multiple_of(10) {
            format!("{w}.{}", f / 10)
        } else {
            format!("{w}.{f:02}")
        }
    }

    /// Spreadsheet style: `90.00%`.
    pub fn sheet(self) -> String {
        format!("{}.{:02}%", self.0 / 100, self.0 % 100)
    }

    pub fn as_fraction_f64(self) -> f64 {
        self.0 as f64 / 10_000.0
    }
}

impl fmt::Display for Pct {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}%", self.plain())
    }
}

impl Serialize for Pct {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.plain())
    }
}
impl<'de> Deserialize<'de> for Pct {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Pct::parse(&s).map_err(serde::de::Error::custom)
    }
}

/// Deductible portion of `amount`, rounded half away from zero to the cent.
pub fn deductible(amount: Cents, pct: Pct) -> Cents {
    let x = amount.0 as i128 * pct.0 as i128;
    let q = x / 10_000;
    let r = x % 10_000;
    let adj = if r.abs() * 2 >= 10_000 { x.signum() } else { 0 };
    Cents((q + adj) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_spreadsheet_spellings() {
        for (s, v) in [
            ("20", 2000),
            ("20.5", 2050),
            ("20.00", 2000),
            ("$20.00", 2000),
            (" $1,004.51 ", 100451),
            ("-25.00", -2500),
            ("$(25.00)", -2500),
            ("(25.00)", -2500),
            ("$-25", -2500),
            ("$25", 2500),
            ("USD 12.99", 1299),
            (".99", 99),
            ("$(65.95)", -6595),
        ] {
            assert_eq!(Cents::parse(s).unwrap(), Cents(v), "{s}");
        }
        for bad in ["", "$-", "abc", "1.234", "12.3.4", "$ -  "] {
            assert!(Cents::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn formats() {
        assert_eq!(Cents(100451).sheet(), "$1,004.51");
        assert_eq!(Cents(-2500).sheet(), "$(25.00)");
        assert_eq!(Cents(5).sheet(), "$0.05");
        assert_eq!(Cents(123456789).sheet(), "$1,234,567.89");
        assert_eq!(Cents(-2500).plain(), "-25.00");
        assert_eq!(Cents(-5).plain(), "-0.05");
        assert_eq!(Cents(2000).plain_abs(), "20.00");
    }

    #[test]
    fn pct_roundtrip() {
        for (s, bp, plain, sheet) in [
            ("90", 9000, "90", "90.00%"),
            ("80.00%", 8000, "80", "80.00%"),
            ("87.5", 8750, "87.5", "87.50%"),
            ("33.33", 3333, "33.33", "33.33%"),
            ("100", 10000, "100", "100.00%"),
            ("0", 0, "0", "0.00%"),
        ] {
            let p = Pct::parse(s).unwrap();
            assert_eq!(p.0, bp);
            assert_eq!(p.plain(), plain);
            assert_eq!(p.sheet(), sheet);
        }
        assert!(Pct::parse("101").is_err());
        assert!(Pct::parse("12.345").is_err());
        assert!(Pct::parse("x").is_err());
    }

    #[test]
    fn deductible_rounds_half_away_from_zero() {
        // 18.85 * 75% = 14.1375 -> 14.14
        assert_eq!(deductible(Cents(1885), Pct(7500)), Cents(1414));
        assert_eq!(deductible(Cents(2000), Pct(9000)), Cents(1800));
        assert_eq!(deductible(Cents(-2500), Pct(10000)), Cents(-2500));
        // 0.05 * 50% = 0.025 -> 0.03 ; -0.025 -> -0.03
        assert_eq!(deductible(Cents(5), Pct(5000)), Cents(3));
        assert_eq!(deductible(Cents(-5), Pct(5000)), Cents(-3));
        // 0.03 * 50% = 0.015 -> 0.02; 0.01 * 33.33% = 0.003333 -> 0
        assert_eq!(deductible(Cents(3), Pct(5000)), Cents(2));
        assert_eq!(deductible(Cents(1), Pct(3333)), Cents(0));
    }

    #[test]
    fn serde_as_strings() {
        #[derive(Serialize, Deserialize, PartialEq, Debug)]
        struct T {
            a: Cents,
            p: Pct,
        }
        let t = T { a: Cents(-2500), p: Pct(8750) };
        let s = toml::to_string(&t).unwrap();
        assert_eq!(s, "a = \"-25.00\"\np = \"87.5\"\n");
        assert_eq!(toml::from_str::<T>(&s).unwrap(), t);
    }
}
