//! Human/agent-readable output: proposal previews, rows, findings.

use crate::apply::Applied;
use crate::checks::{Finding, Severity, count};
use crate::dates;
use crate::export::{invoice_receipt_cell, summary};
use crate::ledger::{Book, Expense};
use crate::money::Cents;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

pub fn row_line(book: &Book, e: &Expense) -> String {
    format!(
        "{} | {} | {} | {} | {} | {} | {} | {} | {} | {}",
        e.id,
        dates::sheet(e.date),
        book.merchants.legal_name(&e.merchant),
        e.product,
        book.config.category_label(&e.category),
        e.amount.sheet(),
        e.business_pct.sheet(),
        e.deductible().sheet(),
        book.config.payment_label(&e.payment),
        invoice_receipt_cell(e),
    )
}

pub fn detail(book: &Book, e: &Expense) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "{}", e.id);
    let _ = writeln!(s, "  Date:              {}", dates::sheet(e.date));
    let _ = writeln!(s, "  Merchant:          {} [{}]", book.merchants.legal_name(&e.merchant), e.merchant);
    if let Some(t) = &e.template {
        let _ = writeln!(s, "  Template:          {t}");
    }
    let _ = writeln!(s, "  Product / Service: {}", e.product);
    let _ = writeln!(s, "  Description:       {}", e.description);
    let _ = writeln!(s, "  Category:          {}", book.config.category_label(&e.category));
    let _ = writeln!(s, "  Amount:            {}", e.amount.sheet());
    let _ = writeln!(s, "  Business use:      {}", e.business_pct.sheet());
    let _ = writeln!(s, "  Deductible:        {}", e.deductible().sheet());
    let _ = writeln!(s, "  Payment method:    {}", book.config.payment_label(&e.payment));
    let _ = writeln!(s, "  Invoice / Receipt: {}", invoice_receipt_cell(e));
    let _ = writeln!(s, "  Notes:             {}", e.notes);
    if let Some(r) = &e.refund_of {
        let _ = writeln!(s, "  Refund of:         {r}");
    }
    if let Some(r) = &e.no_document_reason {
        let _ = writeln!(s, "  No document:       {r}");
    }
    for d in &e.documents {
        let shared = if d.shared { " (shared)" } else { "" };
        let _ = writeln!(s, "  Document:          {} {}{} sha256:{}", d.kind.as_str(), d.key, shared, &d.sha256[..12]);
    }
    for o in &e.overrides {
        let _ = writeln!(s, "  Override:          {} — {}", o.check, o.reason);
    }
    for a in &e.amendments {
        let _ = writeln!(s, "  Amended {}:     {} — {}", a.date, a.fields.join(", "), a.reason);
    }
    s
}

pub fn findings_block(fs: &[Finding], focus: Option<&BTreeSet<String>>) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "Findings: {} error(s), {} warning(s), {} info",
        count(fs, Severity::Error),
        count(fs, Severity::Warning),
        count(fs, Severity::Info)
    );
    let mut hidden: BTreeMap<&str, usize> = BTreeMap::new();
    for f in fs {
        let show = f.severity != Severity::Info || focus.is_none_or(|fo| f.entry.as_ref().is_some_and(|e| fo.contains(e)));
        if show {
            let _ = writeln!(s, "  {f}");
        } else {
            *hidden.entry(f.code.as_str()).or_default() += 1;
        }
    }
    for (c, n) in hidden {
        let _ = writeln!(s, "  I {c}: {n} more on other entries");
    }
    s
}

fn totals_line(year: i16, before: (Cents, Cents), after: (Cents, Cents)) -> String {
    let d = |a: Cents, b: Cents| {
        let x = b - a;
        if x.is_negative() { format!("-{}", x.abs().sheet()) } else { format!("+{}", x.sheet()) }
    };
    format!(
        "Totals {year}: expenses {} -> {} ({}), deductible {} -> {} ({})",
        before.0.sheet(),
        after.0.sheet(),
        d(before.0, after.0),
        before.1.sheet(),
        after.1.sheet(),
        d(before.1, after.1)
    )
}

pub fn preview(before: &Book, a: &Applied, findings: &[Finding], proposal: &str, fp: &str, detailed: bool) -> String {
    let after = &a.book;
    let mut s = String::new();
    let _ = writeln!(s, "Proposal:    {proposal}");
    let _ = writeln!(s, "Fingerprint: {fp}");
    let _ = writeln!(s);
    for m in &a.merchant_changes {
        let _ = writeln!(s, "MERCHANT {m}");
    }
    for (e, reason) in &a.removed {
        let _ = writeln!(s, "REMOVE {}  ({reason})", row_line(before, e));
    }
    for (id, what) in &a.amended {
        let _ = writeln!(s, "AMEND  {id}: {what}");
        if let (Some(old), Some(new)) = (before.find(id), after.find(id)) {
            let _ = writeln!(s, "  before: {}", row_line(before, old));
            let _ = writeln!(s, "  after:  {}", row_line(after, new));
        }
    }
    if !a.added.is_empty() {
        let _ = writeln!(s, "ADD {} entr{}:", a.added.len(), if a.added.len() == 1 { "y" } else { "ies" });
        for id in &a.added {
            if let Some(e) = after.find(id) {
                if detailed {
                    let _ = write!(s, "{}", detail(after, e));
                } else {
                    let _ = writeln!(s, "  {}", row_line(after, e));
                }
            }
        }
    }
    for t in &a.txn_changes {
        let _ = writeln!(s, "TXN    {t}");
    }
    if !a.new_docs.is_empty() {
        let _ = writeln!(s, "NEW DOCUMENTS ({}):", a.new_docs.len());
        for d in &a.new_docs {
            let _ = writeln!(s, "  {} <- staged {}", d.key, &d.sha256[..12]);
        }
    }
    let _ = writeln!(s);
    let years: BTreeSet<i16> = before.ledgers.keys().chain(after.ledgers.keys()).copied().collect();
    for y in years {
        let b = before.ledger(y).map(|l| (l.total(), l.total_deductible())).unwrap_or_default();
        let n = after.ledger(y).map(|l| (l.total(), l.total_deductible())).unwrap_or_default();
        if b != n || a.touched.iter().any(|id| id.starts_with(&y.to_string())) {
            let _ = writeln!(s, "{}", totals_line(y, b, n));
            let sb = summary(before, y);
            let sa = summary(after, y);
            let cats: BTreeSet<&String> = sb.by_category.keys().chain(sa.by_category.keys()).collect();
            for c in cats {
                let x = sb.by_category.get(c).map(|b| b.total).unwrap_or_default();
                let z = sa.by_category.get(c).map(|b| b.total).unwrap_or_default();
                if x != z {
                    let _ = writeln!(s, "  {c}: {} -> {}", x.sheet(), z.sheet());
                }
            }
        }
    }
    let _ = writeln!(s);
    let _ = write!(s, "{}", findings_block(findings, Some(&a.touched)));
    s
}
