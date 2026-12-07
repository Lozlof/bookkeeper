//! Date parsing/formatting helpers.

use anyhow::{Result, anyhow};
use jiff::civil::Date;

pub const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
pub const MONTHS_LONG: [&str; 12] =
    ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

/// Spreadsheet style: `01 Jan 2026`.
pub fn sheet(d: Date) -> String {
    format!("{:02} {} {}", d.day(), MONTHS[(d.month() - 1) as usize], d.year())
}

/// ISO `2026-01-01`.
pub fn iso(d: Date) -> String {
    d.to_string()
}

pub fn parse_iso(s: &str) -> Result<Date> {
    s.trim().parse::<Date>().map_err(|e| anyhow!("bad date {s:?}: {e}"))
}

fn month_from_name(s: &str) -> Option<i8> {
    let l = s.to_ascii_lowercase();
    if l.len() < 3 || !l.is_ascii() {
        return None;
    }
    for (i, m) in MONTHS_LONG.iter().enumerate() {
        let ml = m.to_ascii_lowercase();
        if ml == l || ml[..3] == l[..3] && (l.len() == 3 || l == "sept") {
            return Some(i as i8 + 1);
        }
    }
    None
}

/// Parse the dates used by the legacy sheet and by humans:
/// `01 Jan 2026`, `3 Jun 2026`, `2026-01-03`, `01/03/2026` (US m/d/y), `Jan 3, 2026`.
pub fn parse_loose(input: &str) -> Result<Date> {
    let s = input.trim();
    if let Ok(d) = s.parse::<Date>() {
        return Ok(d);
    }
    let cleaned = s.replace(',', " ");
    let parts: Vec<&str> = cleaned.split_whitespace().collect();
    let mk = |y: &str, m: i8, d: &str| -> Option<Date> {
        let y: i16 = y.parse().ok()?;
        let d: i8 = d.parse().ok()?;
        Date::new(y, m, d).ok()
    };
    if parts.len() == 3 {
        // 01 Jan 2026
        if let Some(m) = month_from_name(parts[1])
            && let Some(d) = mk(parts[2], m, parts[0])
        {
            return Ok(d);
        }
        // Jan 01 2026
        if let Some(m) = month_from_name(parts[0])
            && let Some(d) = mk(parts[2], m, parts[1])
        {
            return Ok(d);
        }
    }
    if parts.len() == 1 && s.contains('/') {
        let p: Vec<&str> = s.split('/').collect();
        if p.len() == 3
            && let (Ok(m), true) = (p[0].parse::<i8>(), p[2].len() == 4)
            && let Some(d) = mk(p[2], m, p[1])
        {
            return Ok(d);
        }
    }
    Err(anyhow!("unrecognised date {input:?}"))
}

/// Lowercased spellings of `d` that may appear in an invoice's text.
pub fn grounding_variants(d: Date) -> Vec<String> {
    let y = d.year();
    let yy = y % 100;
    let m = d.month();
    let day = d.day();
    let mon = MONTHS[(m - 1) as usize];
    let month = MONTHS_LONG[(m - 1) as usize];
    let mut v = vec![
        format!("{y}-{m:02}-{day:02}"),
        format!("{y}/{m:02}/{day:02}"),
        format!("{m:02}/{day:02}/{y}"),
        format!("{m}/{day}/{y}"),
        format!("{day:02}/{m:02}/{y}"),
        format!("{day}/{m}/{y}"),
        format!("{m:02}/{day:02}/{yy:02}"),
        format!("{m}/{day}/{yy:02}"),
        format!("{day:02}.{m:02}.{y}"),
        format!("{mon} {day}, {y}"),
        format!("{mon} {day:02}, {y}"),
        format!("{mon} {day} {y}"),
        format!("{month} {day}, {y}"),
        format!("{month} {day:02}, {y}"),
        format!("{month} {day} {y}"),
        format!("{day} {mon} {y}"),
        format!("{day:02} {mon} {y}"),
        format!("{day} {month} {y}"),
        format!("{day:02} {month} {y}"),
        format!("{day} {mon}, {y}"),
        format!("{day:02}{mon}{yy:02}"),
        format!("{mon}. {day}, {y}"),
    ];
    if m == 9 {
        v.push(format!("sept {day}, {y}"));
        v.push(format!("sept. {day}, {y}"));
    }
    let mut v: Vec<String> = v.into_iter().map(|s| s.to_ascii_lowercase()).collect();
    v.sort();
    v.dedup();
    v
}

/// Today's date. `BOOKKEEPER_TODAY=YYYY-MM-DD` overrides it (tests, reproducible runs).
pub fn today() -> Date {
    if let Ok(s) = std::env::var("BOOKKEEPER_TODAY")
        && let Ok(d) = s.parse::<Date>()
    {
        return d;
    }
    jiff::ZonedDateTime::now().date()
}

/// Month-number difference helper: add `n` months, clamping the day.
pub fn add_months(d: Date, n: i32) -> Date {
    let total = d.year() as i32 * 12 + (d.month() as i32 - 1) + n;
    let y = (total.div_euclid(12)) as i16;
    let m = (total.rem_euclid(12) + 1) as i8;
    let first = Date::new(y, m, 1).expect("valid month");
    let last = first.last_of_month().day();
    Date::new(y, m, d.day().min(last)).expect("valid day")
}

/// Signed number of days from `a` to `b`.
pub fn days_between(a: Date, b: Date) -> i64 {
    let secs = b.duration_since(a).as_secs();
    secs / 86_400
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    #[test]
    fn sheet_format() {
        assert_eq!(sheet(date(2026, 1, 1)), "01 Jan 2026");
        assert_eq!(sheet(date(2026, 11, 29)), "29 Nov 2026");
    }

    #[test]
    fn loose_parsing() {
        assert_eq!(parse_loose("01 Jan 2026").unwrap(), date(2026, 1, 1));
        assert_eq!(parse_loose("3 Jun 2026").unwrap(), date(2026, 6, 3));
        assert_eq!(parse_loose(" 2026-07-30 ").unwrap(), date(2026, 7, 30));
        assert_eq!(parse_loose("07/30/2026").unwrap(), date(2026, 7, 30));
        assert_eq!(parse_loose("Jul 30, 2026").unwrap(), date(2026, 7, 30));
        assert_eq!(parse_loose("30 September 2026").unwrap(), date(2026, 9, 30));
        assert_eq!(parse_loose("30 Sept 2026").unwrap(), date(2026, 9, 30));
        assert!(parse_loose("31 Feb 2026").is_err());
        assert!(parse_loose("hello").is_err());
    }

    #[test]
    fn variants_cover_common_invoice_formats() {
        let v = grounding_variants(date(2026, 4, 1));
        for want in ["2026-04-01", "04/01/2026", "4/1/2026", "apr 1, 2026", "april 1, 2026", "01 apr 2026", "1 april 2026", "01apr26"] {
            assert!(v.contains(&want.to_string()), "{want} missing");
        }
    }

    #[test]
    fn month_math() {
        assert_eq!(add_months(date(2026, 1, 31), 1), date(2026, 2, 28));
        assert_eq!(add_months(date(2026, 12, 15), 1), date(2027, 1, 15));
        assert_eq!(add_months(date(2026, 3, 1), -3), date(2025, 12, 1));
        assert_eq!(days_between(date(2026, 1, 1), date(2026, 1, 6)), 5);
        assert_eq!(days_between(date(2026, 1, 6), date(2026, 1, 1)), -5);
    }
}

fn from_toml_value<E: serde::de::Error>(v: toml::Value) -> Result<Date, E> {
    match v {
        toml::Value::String(s) => parse_iso(&s).map_err(E::custom),
        toml::Value::Datetime(dt) => match (dt.date, dt.time, dt.offset) {
            (Some(d), None, None) => jiff::civil::Date::new(d.year as i16, d.month as i8, d.day as i8).map_err(E::custom),
            _ => Err(E::custom(format!("expected a plain date like 2026-04-21, got {dt}"))),
        },
        other => Err(E::custom(format!("expected a date like 2026-04-21, got {other}"))),
    }
}

/// Serde adapter: accepts `2026-04-21` (TOML date) or `"2026-04-21"`; writes a string.
pub mod serde_date {
    use jiff::civil::Date;
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(d: &Date, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&super::iso(*d))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Date, D::Error> {
        super::from_toml_value(toml::Value::deserialize(d)?)
    }
}

/// Like [`serde_date`] for `Option<Date>` (use with `#[serde(default)]`).
pub mod serde_opt_date {
    use jiff::civil::Date;
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(d: &Option<Date>, s: S) -> Result<S::Ok, S::Error> {
        match d {
            Some(d) => s.serialize_str(&super::iso(*d)),
            None => s.serialize_none(),
        }
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Date>, D::Error> {
        Option::<toml::Value>::deserialize(d)?.map(super::from_toml_value).transpose()
    }
}
