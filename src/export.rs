//! Generated views of the ledger: sheet rows, CSV, summaries. Never edited by hand.

pub mod xlsx;

use crate::dates;
use crate::ledger::{Book, Expense};
use crate::money::{Cents, Pct};
use anyhow::Result;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const HEADERS: [&str; 15] = [
    "Date",
    "Product / Service",
    "Merchant",
    "Description",
    "Category",
    "Amount",
    "Payment Method",
    "Business use Percentage",
    "Deductible Amount",
    "Invoice / Receipt",
    "Notes",
    "Total Expenses",
    "Total Deductible Expenses",
    "ID",
    "Documents",
];

#[derive(Debug, Clone, PartialEq)]
pub struct SheetRow {
    pub id: String,
    pub date: jiff::civil::Date,
    pub merchant_key: String,
    pub product: String,
    pub merchant: String,
    pub description: String,
    pub category: String,
    pub amount: Cents,
    pub payment: String,
    pub pct: Pct,
    pub deductible: Cents,
    pub invoice_receipt: String,
    pub notes: String,
    pub total: Cents,
    pub total_deductible: Cents,
    pub documents: String,
}

pub fn invoice_receipt_cell(e: &Expense) -> String {
    let mut kinds: Vec<&str> = vec![];
    for d in &e.documents {
        let t = d.kind.title();
        if !kinds.contains(&t) {
            kinds.push(t);
        }
    }
    let prefix = if kinds.is_empty() { "No document".to_string() } else { kinds.join(" / ") };
    if e.doc_ref.is_empty() { prefix } else { format!("{prefix} - {}", e.doc_ref) }
}

/// Rows in sheet order (date, then id) with running totals.
pub fn rows(book: &Book, year: i16) -> Vec<SheetRow> {
    let Some(l) = book.ledger(year) else { return vec![] };
    let mut l = l.clone();
    l.sort();
    let mut total = Cents::ZERO;
    let mut total_d = Cents::ZERO;
    l.expenses
        .iter()
        .map(|e| {
            let d = e.deductible();
            total += e.amount;
            total_d += d;
            SheetRow {
                id: e.id.clone(),
                date: e.date,
                merchant_key: e.merchant.clone(),
                product: e.product.clone(),
                merchant: book.merchants.legal_name(&e.merchant),
                description: e.description.clone(),
                category: book.config.category_label(&e.category),
                amount: e.amount,
                payment: book.config.payment_label(&e.payment),
                pct: e.business_pct,
                deductible: d,
                invoice_receipt: invoice_receipt_cell(e),
                notes: e.notes.clone(),
                total,
                total_deductible: total_d,
                documents: e.documents.iter().map(|d| d.key.as_str()).collect::<Vec<_>>().join("; "),
            }
        })
        .collect()
}

pub fn csv_string(book: &Book, year: i16) -> Result<String> {
    let mut w = csv::WriterBuilder::new().terminator(csv::Terminator::CRLF).from_writer(vec![]);
    w.write_record(HEADERS)?;
    for r in rows(book, year) {
        w.write_record([
            dates::sheet(r.date),
            r.product,
            r.merchant,
            r.description,
            r.category,
            r.amount.sheet(),
            r.payment,
            r.pct.sheet(),
            r.deductible.sheet(),
            r.invoice_receipt,
            r.notes,
            r.total.sheet(),
            r.total_deductible.sheet(),
            r.id,
            r.documents,
        ])?;
    }
    Ok(String::from_utf8(w.into_inner()?)?)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Bucket {
    pub count: u32,
    pub total: Cents,
    pub deductible: Cents,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Summary {
    pub by_category: BTreeMap<String, Bucket>,
    pub by_month: BTreeMap<i8, Bucket>,
    pub by_merchant: BTreeMap<String, Bucket>,
    pub total: Bucket,
}

pub fn summary(book: &Book, year: i16) -> Summary {
    let mut s = Summary::default();
    if let Some(l) = book.ledger(year) {
        for e in &l.expenses {
            let d = e.deductible();
            for b in [
                s.by_category.entry(book.config.category_label(&e.category)).or_default(),
                s.by_month.entry(e.date.month()).or_default(),
                s.by_merchant.entry(book.merchants.legal_name(&e.merchant)).or_default(),
            ] {
                b.count += 1;
                b.total += e.amount;
                b.deductible += d;
            }
            s.total.count += 1;
            s.total.total += e.amount;
            s.total.deductible += d;
        }
    }
    s
}

pub fn export_dir(dir: &Path, year: i16) -> PathBuf {
    dir.join("exports").join(year.to_string())
}

pub fn export_basename(book: &Book, year: i16) -> String {
    format!("{} Expenses {year}", book.config.business_name)
}

pub fn csv_path(book: &Book, year: i16) -> PathBuf {
    export_dir(&book.dir, year).join(format!("{}.csv", export_basename(book, year)))
}

pub fn xlsx_path(book: &Book, year: i16) -> PathBuf {
    export_dir(&book.dir, year).join(format!("{}.xlsx", export_basename(book, year)))
}

/// Write CSV and XLSX for every year. Returns written paths.
pub fn write_all(book: &Book, info: &xlsx::Info) -> Result<Vec<PathBuf>> {
    let mut out = vec![];
    for &year in book.ledgers.keys() {
        let c = csv_path(book, year);
        crate::ledger::write_atomic(&c, csv_string(book, year)?.as_bytes())?;
        out.push(c);
        let x = xlsx_path(book, year);
        let bytes = xlsx::build(book, year, info)?;
        crate::ledger::write_atomic(&x, &bytes)?;
        out.push(x);
    }
    Ok(out)
}
