//! Read card statement PDFs (text from `pdftotext -layout`).
//!
//! A statement is accepted only if it proves itself: the rows of each
//! section add up to the totals printed on the statement, the printed
//! balances satisfy `opening + credits + charges + fees + interest = closing`,
//! every row falls inside the billing period, and the account number ends
//! with the `account_ending` configured for the account. Anything else is a
//! hard refusal: a layout change must never import partial data silently.

use crate::config::StatementFormat;
use crate::money::Cents;
use anyhow::{Context, Result, bail};
use jiff::civil::Date;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Section {
    /// Payments, refunds, rewards and other credits (negative amounts).
    Credits,
    /// Purchases (positive; a returned payment also lands here).
    Charges,
    Fees,
    Interest,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub section: Section,
    pub date: Date,
    /// Charges positive, credits negative.
    pub amount: Cents,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Statement {
    pub from: Date,
    pub to: Date,
    pub opening: Cents,
    pub closing: Cents,
    pub rows: Vec<Row>,
}

impl Statement {
    pub fn total(&self, s: Section) -> Cents {
        self.rows.iter().filter(|r| r.section == s).fold(Cents::ZERO, |a, r| a + r.amount)
    }
}

/// Totals printed on the statement, one per section.
#[derive(Debug, Default)]
struct Printed {
    opening: Option<Cents>,
    closing: Option<Cents>,
    credits: Vec<Cents>,
    charges: Vec<Cents>,
    fees: Vec<Cents>,
    interest: Vec<Cents>,
}

pub fn parse(format: StatementFormat, text: &str, account_ending: &str) -> Result<Statement> {
    let ending: String = account_ending.chars().filter(char::is_ascii_digit).collect();
    if ending.len() < 4 {
        bail!("`account_ending` in config.toml must have at least 4 digits");
    }
    let numbers = match format {
        StatementFormat::Amex => numbers_after(text, "Account Ending"),
        StatementFormat::CapitalOne => numbers_after(text, "ending in"),
    };
    if numbers.is_empty() {
        bail!("no account number found; is this a {format:?} statement?");
    }
    if !numbers.iter().all(|n| n.ends_with(&ending)) {
        bail!("the account number on this statement does not end with the configured `account_ending`");
    }
    let (from, to, rows, printed) = match format {
        StatementFormat::Amex => amex(text)?,
        StatementFormat::CapitalOne => capital_one(text)?,
    };
    let days = crate::dates::days_between(from, to) + 1;
    if !(20..=40).contains(&days) {
        bail!("billing period {from}..{to} is {days} days long; expected about a month");
    }
    let mut st = Statement {
        from,
        to,
        opening: printed.opening.context("opening (previous) balance not found")?,
        closing: printed.closing.context("closing (new) balance not found")?,
        rows,
    };
    // Fees and interest are often printed as undated lines ("Interest Charge
    // on Purchases $1.23"). With no dated rows, the section total becomes one
    // row on the closing date.
    for (sec, vals, label) in
        [(Section::Fees, &printed.fees, "FEES FOR THIS PERIOD"), (Section::Interest, &printed.interest, "INTEREST CHARGED")]
    {
        let total = *vals.first().with_context(|| format!("{sec:?} total not found"))?;
        if total != Cents::ZERO && !st.rows.iter().any(|r| r.section == sec) {
            st.rows.push(Row { section: sec, date: to, amount: total, description: label.to_string() });
        }
    }
    for (sec, vals) in [
        (Section::Credits, &printed.credits),
        (Section::Charges, &printed.charges),
        (Section::Fees, &printed.fees),
        (Section::Interest, &printed.interest),
    ] {
        let rows = st.total(sec);
        if vals.is_empty() {
            bail!("{sec:?} total not found on the statement");
        }
        if let Some(v) = vals.iter().find(|v| **v != rows) {
            bail!("{sec:?}: the rows add up to {} but the statement prints {}", rows.sheet(), v.sheet());
        }
    }
    let sum = st.opening + st.total(Section::Credits) + st.total(Section::Charges) + st.total(Section::Fees) + st.total(Section::Interest);
    if sum != st.closing {
        bail!(
            "balances do not add up: opening {} + activity = {}, but the closing balance is {}",
            st.opening.sheet(),
            sum.sheet(),
            st.closing.sheet()
        );
    }
    let earliest = from.checked_sub(jiff::Span::new().days(7))?;
    if let Some(r) = st.rows.iter().find(|r| r.date < earliest || r.date > to) {
        bail!("row dated {} ({}) is outside the billing period {from}..{to}", r.date, r.description);
    }
    st.rows.sort_by(|a, b| a.date.cmp(&b.date).then(a.section.cmp(&b.section)));
    Ok(st)
}

// ---------------------------------------------------------------- Amex

fn amex(text: &str) -> Result<(Date, Date, Vec<Row>, Printed)> {
    let close = first_after(text, "Closing Date").context("no `Closing Date`")?;
    let to = mdy(close.split_whitespace().next().unwrap_or("")).context("cannot read the closing date")?;
    let days: i64 = first_after(text, "Days in Billing Period:")
        .and_then(|s| s.split_whitespace().next().map(str::to_string))
        .and_then(|s| s.parse().ok())
        .context("no `Days in Billing Period`")?;
    let from = to.checked_sub(jiff::Span::new().days(days - 1))?;
    let p = Printed {
        opening: value_after(text, "Previous Balance"),
        closing: value_after(text, "New Balance"),
        credits: [value_after(text, "Payments/Credits"), value_after(text, "Total Payments and Credits")].into_iter().flatten().collect(),
        charges: [value_after(text, "New Charges"), value_after(text, "Total New Charges")].into_iter().flatten().collect(),
        fees: [value_after(text, "Fees"), value_after(text, "Total Fees for this Period")].into_iter().flatten().collect(),
        interest: [value_after(text, "Interest Charged"), value_after(text, "Total Interest Charged for this Period")]
            .into_iter()
            .flatten()
            .collect(),
    };
    let mut sec = None;
    let mut rows = vec![];
    for line in text.lines() {
        let s = line.trim();
        if s == "Payments and Credits" {
            sec = Some(Section::Credits);
        } else if s.starts_with("New Charges") && !s.contains('$') {
            sec = Some(Section::Charges);
        } else if s == "Fees" {
            sec = Some(Section::Fees);
        } else if s == "Interest Charged" {
            sec = Some(Section::Interest);
        } else if s.starts_with("About Trailing Interest") || s.contains("Year-to-Date") {
            sec = None;
        }
        let Some((date, rest)) = s.get(..8).and_then(mdy).map(|d| (d, &s[8..])) else { continue };
        let rest = rest.strip_prefix('*').unwrap_or(rest);
        if !rest.starts_with(char::is_whitespace) {
            continue;
        }
        let Some((amount, desc)) = trailing_amount(rest) else { continue };
        let Some(section) = sec else { bail!("a dated row ({date}) appears outside the statement's sections; has the layout changed?") };
        rows.push(Row { section, date, amount, description: collapse(desc)? });
    }
    Ok((from, to, rows, p))
}

/// `MM/DD/YY` → date (20YY).
fn mdy(s: &str) -> Option<Date> {
    let b = s.as_bytes();
    if b.len() != 8 || b[2] != b'/' || b[5] != b'/' {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r).filter(|x| x.bytes().all(|c| c.is_ascii_digit()))?.parse::<i8>().ok();
    Date::new(2000 + i16::from(n(6..8)?), n(0..2)?, n(3..5)?).ok()
}

// ---------------------------------------------------------- Capital One

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

fn capital_one(text: &str) -> Result<(Date, Date, Vec<Row>, Printed)> {
    let mut periods: Vec<(Date, Date)> = vec![];
    for line in text.lines() {
        if let Some(i) = line.find(" days in Billing Cycle") {
            let head = line[..i].trim();
            let Some((range, _days)) = head.rsplit_once('|') else { continue };
            let Some((a, b)) = range.split_once(" - ") else { continue };
            let p = (
                long_date(a.trim()).context("cannot read the billing cycle")?,
                long_date(b.trim()).context("cannot read the billing cycle")?,
            );
            if !periods.contains(&p) {
                periods.push(p);
            }
        }
    }
    let [(from, to)] = periods[..] else { bail!("expected exactly one billing cycle, found {}", periods.len()) };
    let both = |a: &str, b: &str| -> Option<Cents> { Some(value_after(text, a)? + value_after(text, b)?) };
    let p = Printed {
        opening: value_after(text, "Previous Balance"),
        closing: value_after(text, "New Balance"),
        credits: both("Payments", "Other Credits").into_iter().collect(),
        charges: [value_after(text, "Transactions"), value_after(text, "Total Transactions for This Period")]
            .into_iter()
            .flatten()
            .collect(),
        fees: [value_after(text, "Fees Charged"), value_after(text, "Total Fees for This Period")].into_iter().flatten().collect(),
        interest: [value_after(text, "Interest Charged"), value_after(text, "Total Interest for This Period")]
            .into_iter()
            .flatten()
            .collect(),
    };
    if value_after(text, "Cash Advances").is_some_and(|c| c != Cents::ZERO) {
        bail!("this statement has cash advances, which bk does not import");
    }
    let year_of = |month: i8| if from.year() == to.year() || month >= from.month() { from.year() } else { to.year() };
    let mut sec = None;
    let mut rows = vec![];
    for line in text.lines() {
        let s = line.trim();
        if s.contains("Payments, Credits and Adjustments") {
            sec = Some(Section::Credits);
        } else if s.ends_with(": Transactions") {
            sec = Some(Section::Charges);
        } else if s == "Fees" {
            sec = Some(Section::Fees);
        } else if s == "Interest Charged" {
            sec = Some(Section::Interest);
        } else if s.contains("Year-to-Date") {
            sec = None;
        }
        let mut it = s.split_whitespace();
        let (Some(tm), Some(td), Some(pm), Some(pd)) = (it.next(), it.next(), it.next(), it.next()) else { continue };
        let (Some(tm), Some(pm)) = (month_num(tm), month_num(pm)) else { continue };
        let (Ok(td), Ok(pd)) = (td.parse::<i8>(), pd.parse::<i8>()) else { continue };
        // Text after the two dates: skip four whitespace-separated tokens.
        let mut rest = s;
        for _ in 0..4 {
            rest = rest.trim_start();
            rest = &rest[rest.find(char::is_whitespace).unwrap_or(rest.len())..];
        }
        let Some((amount, desc)) = trailing_amount(rest) else { continue };
        let Some(section) = sec else { bail!("a dated row appears outside the statement's sections; has the layout changed?") };
        let post = Date::new(year_of(pm), pm, pd).context("bad posting date")?;
        if post < from || post > to {
            bail!("row posted {post} ({}) is outside the billing cycle {from}..{to}", desc.trim());
        }
        let ty = if tm > pm { post.year() - 1 } else { post.year() };
        let date = Date::new(ty, tm, td).context("bad transaction date")?;
        rows.push(Row { section, date, amount, description: collapse(desc)? });
    }
    Ok((from, to, rows, p))
}

fn month_num(s: &str) -> Option<i8> {
    MONTHS.iter().position(|m| *m == s).map(|i| i as i8 + 1)
}

/// `Apr 07, 2026` → date.
fn long_date(s: &str) -> Option<Date> {
    let mut it = s.split_whitespace();
    let m = month_num(it.next()?)?;
    let d: i8 = it.next()?.trim_end_matches(',').parse().ok()?;
    let y: i16 = it.next()?.parse().ok()?;
    Date::new(y, m, d).ok()
}

// --------------------------------------------------------------- helpers

/// A signed amount token at the start of `s`: `$1,234.56`, `-$5.00`,
/// `+$5.00`, `- $5.00`, `= $5.00`, `= - $5.00`. Returns the value and the
/// number of bytes consumed.
fn leading_amount(s: &str) -> Option<(Cents, usize)> {
    let b = s.as_bytes();
    let mut i = 0;
    let mut negative = false;
    while i < b.len() && matches!(b[i], b' ' | b'+' | b'-' | b'=') {
        negative ^= b[i] == b'-';
        i += 1;
    }
    if b.get(i) != Some(&b'$') {
        return None;
    }
    i += 1;
    let start = i;
    while i < b.len() && (b[i].is_ascii_digit() || b[i] == b',') {
        i += 1;
    }
    if i == start || !b[start].is_ascii_digit() || b.get(i) != Some(&b'.') {
        return None;
    }
    let cents = b.get(i + 1..i + 3)?;
    if !cents.iter().all(u8::is_ascii_digit) || b.get(i + 3).is_some_and(u8::is_ascii_digit) {
        return None;
    }
    let v = Cents::parse(&s[start..i + 3]).ok()?;
    Some((if negative { -v } else { v }, i + 3))
}

/// A line ending in an amount: the value and the text before it.
fn trailing_amount(line: &str) -> Option<(Cents, &str)> {
    let line = line.trim_end();
    let dollar = line.rfind('$')?;
    // Walk back over the sign characters that belong to the amount.
    let mut start = dollar;
    while start > 0 && matches!(line.as_bytes()[start - 1], b'-' | b'+' | b' ') {
        start -= 1;
    }
    // Keep the separating whitespace out of the token but the sign in it.
    while start < dollar && line.as_bytes()[start] == b' ' {
        start += 1;
    }
    let (v, used) = leading_amount(&line[start..])?;
    if start + used != line.len() {
        return None;
    }
    let before = &line[..start];
    if !before.is_empty() && !before.ends_with(' ') {
        return None;
    }
    Some((v, before))
}

/// The first amount printed right after `label` (label at a word start).
fn value_after(text: &str, label: &str) -> Option<Cents> {
    let mut from = 0;
    while let Some(i) = text[from..].find(label) {
        let at = from + i;
        from = at + label.len();
        let word_start = at == 0 || text[..at].ends_with(char::is_whitespace);
        if !word_start {
            continue;
        }
        let rest = &text[from..];
        let rest = rest.split('\n').next().unwrap_or("");
        if !rest.starts_with(' ') {
            continue;
        }
        if let Some((v, used)) = leading_amount(rest)
            && rest[used..].chars().next().is_none_or(char::is_whitespace)
        {
            return Some(v);
        }
    }
    None
}

/// The rest of the first line after `label`.
fn first_after(text: &str, label: &str) -> Option<String> {
    let i = text.find(label)?;
    Some(text[i + label.len()..].split('\n').next()?.trim().to_string())
}

/// Digit strings printed after each occurrence of `label` (dashes removed).
fn numbers_after(text: &str, label: &str) -> Vec<String> {
    text.match_indices(label)
        .filter_map(|(i, _)| {
            let rest = text[i + label.len()..].trim_start_matches(' ');
            let tok: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '-').filter(char::is_ascii_digit).collect();
            (!tok.is_empty()).then_some(tok)
        })
        .collect()
}

fn collapse(s: &str) -> Result<String> {
    let d = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if d.is_empty() {
        bail!("a row has no description");
    }
    Ok(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(s: &str) -> Cents {
        Cents::parse(s).unwrap()
    }

    #[test]
    fn amounts() {
        assert_eq!(leading_amount("$1,234.56 x"), Some((c("1234.56"), 9)));
        assert_eq!(leading_amount("-$5.00").map(|x| x.0), Some(c("-5.00")));
        assert_eq!(leading_amount("+$5.00").map(|x| x.0), Some(c("5.00")));
        assert_eq!(leading_amount("- $5.00").map(|x| x.0), Some(c("-5.00")));
        assert_eq!(leading_amount("= $5.00").map(|x| x.0), Some(c("5.00")));
        assert_eq!(leading_amount("= - $5.00").map(|x| x.0), Some(c("-5.00")));
        assert_eq!(leading_amount("$5.0"), None);
        assert_eq!(leading_amount("$5.000"), None);
        assert_eq!(leading_amount("$,5.00"), None);
        assert_eq!(trailing_amount("SHOP  CITY   - $44.00"), Some((c("-44.00"), "SHOP  CITY   ")));
        assert_eq!(trailing_amount("SHOP    -$9.88"), Some((c("-9.88"), "SHOP    ")));
        assert_eq!(trailing_amount("SHOP    $9.88"), Some((c("9.88"), "SHOP    ")));
        assert_eq!(trailing_amount("SHOP    $9.88 x"), None);
        assert_eq!(trailing_amount("SHOP$9.88"), None);
    }

    #[test]
    fn labels() {
        let t = "Total Fees for this Period   $1.00\n   Fees      +$0.00\nX New Balance = - $3.10\n";
        assert_eq!(value_after(t, "Fees"), Some(Cents::ZERO));
        assert_eq!(value_after(t, "Total Fees for this Period"), Some(c("1.00")));
        assert_eq!(value_after(t, "New Balance"), Some(c("-3.10")));
        assert_eq!(numbers_after("Account Ending 1-23456 and Account Ending 1-23456", "Account Ending"), vec!["123456", "123456"]);
        assert_eq!(mdy("02/29/28"), Date::new(2028, 2, 29).ok());
        assert_eq!(mdy("02/30/28"), None);
        assert_eq!(long_date("Dec 07, 2025"), Date::new(2025, 12, 7).ok());
    }
}
