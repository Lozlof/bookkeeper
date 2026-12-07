//! "Grounding": the amount, invoice number and date claimed for an entry must
//! literally appear in the text of at least one of its documents.

use crate::dates::grounding_variants;
use crate::money::Cents;
use jiff::civil::Date;

/// Uppercase alphanumerics only. `QZX7T4LM-0005` == `qzx7t4lm0005`.
pub fn norm_ref(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_uppercase()).collect()
}

/// Lowercase with whitespace collapsed to single spaces.
pub fn norm_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut space = false;
    for c in s.chars() {
        if c.is_whitespace() {
            if !space && !out.is_empty() {
                out.push(' ');
            }
            space = true;
        } else {
            out.extend(c.to_lowercase());
            space = false;
        }
    }
    out
}

/// Remove thousands separators between digits: `1,004.51` -> `1004.51`.
fn strip_thousands(s: &str) -> String {
    let b: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    for i in 0..b.len() {
        if b[i] == ',' && i > 0 && i + 1 < b.len() && b[i - 1].is_ascii_digit() && b[i + 1].is_ascii_digit() {
            continue;
        }
        out.push(b[i]);
    }
    out
}

pub fn has_amount(text: &str, amount: Cents) -> bool {
    let t = strip_thousands(text);
    let needle = amount.plain_abs();
    let bytes = t.as_bytes();
    let mut start = 0;
    while let Some(pos) = t[start..].find(&needle) {
        let i = start + pos;
        let j = i + needle.len();
        let before_ok = i == 0 || !(bytes[i - 1].is_ascii_digit() || bytes[i - 1] == b'.');
        let after_ok = j >= bytes.len() || !bytes[j].is_ascii_digit();
        if before_ok && after_ok {
            return true;
        }
        start = i + 1;
    }
    // Whole-dollar amounts written without cents, only with a currency sign: "$80".
    if amount.0 % 100 == 0 {
        let whole = format!("${}", amount.0.abs() / 100);
        let mut start = 0;
        while let Some(pos) = t[start..].find(&whole) {
            let j = start + pos + whole.len();
            let next = bytes.get(j).copied();
            let after_ok = match next {
                None => true,
                Some(c) if c.is_ascii_digit() => false,
                Some(b'.') => !bytes.get(j + 1).is_some_and(|c| c.is_ascii_digit()),
                _ => true,
            };
            if after_ok {
                return true;
            }
            start += pos + 1;
        }
    }
    false
}

pub fn has_doc_ref(text: &str, doc_ref: &str) -> bool {
    let r = norm_ref(doc_ref);
    !r.is_empty() && norm_ref(text).contains(&r)
}

pub fn has_date(text: &str, date: Date) -> bool {
    let t = norm_text(text);
    grounding_variants(date).iter().any(|v| t.contains(v.as_str()))
}

const FOREIGN: [&str; 12] = ["€", "£", "¥", "₹", " eur ", " gbp ", " cny ", " rmb ", " inr ", " sgd ", " cad ", " aud "];

/// A non-USD currency marker, if the text has one and no USD marker at all.
pub fn foreign_currency(text: &str) -> Option<String> {
    let t = format!(" {} ", norm_text(text).replace(|c: char| c.is_ascii_punctuation() && c != '$', " "));
    let has_usd = text.contains('$') || t.contains(" usd ");
    if has_usd {
        return None;
    }
    FOREIGN.iter().find(|m| t.contains(*m)).map(|m| m.trim().to_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    #[test]
    fn amounts() {
        assert!(has_amount("Total: $20.00", Cents(2000)));
        assert!(has_amount("Amount due USD 1,004.51", Cents(100451)));
        assert!(has_amount("Refund -$65.95", Cents(-6595)));
        assert!(has_amount("Total $80 paid", Cents(8000)));
        assert!(!has_amount("Total $120.00", Cents(2000)));
        assert!(!has_amount("Total $20.001", Cents(2000)));
        assert!(!has_amount("Total $2.00", Cents(2000)));
        assert!(!has_amount("Total $800", Cents(8000)));
        assert!(!has_amount("Total $80.50", Cents(8000)));
    }

    #[test]
    fn doc_refs() {
        assert!(has_doc_ref("Invoice number QZX7T4LM-0005", "QZX7T4LM0005"));
        assert!(has_doc_ref("Invoice number QZX7T4LM0005", "qzx7t4lm-0005"));
        assert!(!has_doc_ref("Invoice number QZX7T4LM-0006", "QZX7T4LM-0005"));
        assert!(!has_doc_ref("anything", ""));
    }

    #[test]
    fn dates() {
        let d = date(2026, 4, 21);
        assert!(has_date("Date paid April 21, 2026", d));
        assert!(has_date("Date of issue   Apr  21,   2026", d));
        assert!(has_date("2026-04-21", d));
        assert!(has_date("04/21/2026", d));
        assert!(has_date("21 Apr 2026", d));
        assert!(has_date("21APR26", d));
        assert!(!has_date("April 22, 2026", d));
    }

    #[test]
    fn currency() {
        assert_eq!(foreign_currency("Total €20.00"), Some("€".into()));
        assert_eq!(foreign_currency("Total 20.00 EUR"), Some("EUR".into()));
        assert_eq!(foreign_currency("Total $20.00 (EUR 18.40)"), None);
        assert_eq!(foreign_currency("Total 20.00 USD"), None);
    }
}
