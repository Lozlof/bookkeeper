//! The ledger: plain-text source of truth, one TOML file per year, plus card
//! transactions imported from statements. Written only by `bk`.

use crate::config::DataConfig;
use crate::merchants::Merchants;
use crate::money::{Cents, Pct, deductible};
use anyhow::{Context, Result, bail};
use jiff::civil::Date;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum DocKind {
    Invoice,
    Receipt,
    Statement,
    Payment,
    Refund,
    CardStatement,
    Other,
}

impl DocKind {
    pub fn as_str(self) -> &'static str {
        match self {
            DocKind::Invoice => "invoice",
            DocKind::Receipt => "receipt",
            DocKind::Statement => "statement",
            DocKind::Payment => "payment",
            DocKind::Refund => "refund",
            DocKind::CardStatement => "card-statement",
            DocKind::Other => "other",
        }
    }
    pub fn title(self) -> &'static str {
        match self {
            DocKind::Invoice => "Invoice",
            DocKind::Receipt => "Receipt",
            DocKind::Statement => "Statement",
            DocKind::Payment => "Payment",
            DocKind::Refund => "Refund",
            DocKind::CardStatement => "Card statement",
            DocKind::Other => "Document",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct DocLink {
    pub sha256: String,
    pub kind: DocKind,
    /// Object key, also the path relative to the data dir: `docs/2026/...pdf`.
    pub key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub original_name: String,
    /// Set when one document deliberately backs several entries.
    #[serde(default, skip_serializing_if = "is_false")]
    pub shared: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Override {
    pub check: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Amendment {
    #[serde(with = "crate::dates::serde_date")]
    pub date: Date,
    pub fields: Vec<String>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Expense {
    pub id: String,
    #[serde(with = "crate::dates::serde_date")]
    pub date: Date,
    pub merchant: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    pub product: String,
    pub description: String,
    pub category: String,
    pub amount: Cents,
    pub business_pct: Pct,
    pub payment: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub doc_ref: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refund_of: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_document_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overrides: Vec<Override>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub documents: Vec<DocLink>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub amendments: Vec<Amendment>,
}

impl Expense {
    pub fn deductible(&self) -> Cents {
        deductible(self.amount, self.business_pct)
    }
    pub fn overridden(&self, code: &str) -> Option<&Override> {
        self.overrides.iter().find(|o| o.check == code && !o.reason.trim().is_empty())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Ledger {
    pub year: i16,
    /// Next sequence number; ids are never reused, even after removals.
    pub next_id: u32,
    #[serde(default, rename = "expense", skip_serializing_if = "Vec::is_empty")]
    pub expenses: Vec<Expense>,
}

impl Ledger {
    pub fn new(year: i16) -> Ledger {
        Ledger { year, next_id: 1, expenses: vec![] }
    }

    pub fn sort(&mut self) {
        self.expenses.sort_by(|a, b| a.date.cmp(&b.date).then_with(|| a.id.cmp(&b.id)));
    }

    pub fn to_toml(&self) -> Result<String> {
        let mut l = self.clone();
        l.sort();
        Ok(toml::to_string(&l)?)
    }

    pub fn total(&self) -> Cents {
        self.expenses.iter().map(|e| e.amount).sum()
    }
    pub fn total_deductible(&self) -> Cents {
        self.expenses.iter().map(|e| e.deductible()).sum()
    }
}

pub fn format_id(year: i16, n: u32) -> String {
    format!("{year}-{n:04}")
}

pub fn id_year(id: &str) -> Option<i16> {
    id.split('-').next()?.parse().ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TxnStatus {
    Unmatched,
    Matched,
    Personal,
    Ignored,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Txn {
    pub id: String,
    pub account: String,
    #[serde(with = "crate::dates::serde_date")]
    pub date: Date,
    /// Charges positive, credits negative.
    pub amount: Cents,
    pub description: String,
    pub status: TxnStatus,
    /// Entries this charge pays for: usually one; several when one charge
    /// covers several invoices (their amounts must add up to the charge).
    /// Older files wrote a single `expense = "..."`; it still reads.
    #[serde(default, alias = "expense", deserialize_with = "one_or_many", skip_serializing_if = "Vec::is_empty")]
    pub expenses: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct StatementImport {
    pub account: String,
    pub file_sha256: String,
    #[serde(with = "crate::dates::serde_date")]
    pub from: Date,
    #[serde(with = "crate::dates::serde_date")]
    pub to: Date,
    pub rows: u32,
    /// Balances printed on a statement PDF, for continuity checks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opening: Option<Cents>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closing: Option<Cents>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub documents: Vec<DocLink>,
}

fn one_or_many<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
    }
    Ok(match OneOrMany::deserialize(d)? {
        OneOrMany::One(s) => vec![s],
        OneOrMany::Many(v) => v,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
pub struct Transactions {
    #[serde(default, rename = "import", skip_serializing_if = "Vec::is_empty")]
    pub imports: Vec<StatementImport>,
    #[serde(default, rename = "txn", skip_serializing_if = "Vec::is_empty")]
    pub txns: Vec<Txn>,
}

impl Transactions {
    pub fn sort(&mut self) {
        self.txns.sort_by(|a, b| a.date.cmp(&b.date).then_with(|| a.id.cmp(&b.id)));
        self.imports.sort_by(|a, b| a.account.cmp(&b.account).then(a.from.cmp(&b.from)).then(a.file_sha256.cmp(&b.file_sha256)));
    }
    pub fn to_toml(&self) -> Result<String> {
        let mut t = self.clone();
        t.sort();
        Ok(toml::to_string(&t)?)
    }
    /// Covered date ranges for an account.
    pub fn coverage(&self, account: &str) -> Vec<(Date, Date)> {
        self.imports.iter().filter(|i| i.account == account).map(|i| (i.from, i.to)).collect()
    }
}

/// Everything loaded from the data dir.
#[derive(Debug, Clone)]
pub struct Book {
    pub dir: PathBuf,
    pub config: DataConfig,
    pub merchants: Merchants,
    pub ledgers: BTreeMap<i16, Ledger>,
    pub txns: Transactions,
}

pub fn ledger_path(dir: &Path, year: i16) -> PathBuf {
    dir.join("ledger").join(format!("{year}.toml"))
}

pub fn txns_path(dir: &Path) -> PathBuf {
    dir.join("ledger").join("transactions.toml")
}

impl Book {
    pub fn load(dir: &Path) -> Result<Book> {
        let config = DataConfig::load(dir)?;
        let merchants = Merchants::load(dir)?;
        let mut ledgers = BTreeMap::new();
        let ldir = dir.join("ledger");
        if ldir.exists() {
            let mut names: Vec<_> =
                std::fs::read_dir(&ldir)?.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).collect();
            names.sort();
            for n in names {
                let Some(stem) = n.strip_suffix(".toml") else { continue };
                let Ok(year) = stem.parse::<i16>() else { continue };
                let p = ldir.join(&n);
                let s = std::fs::read_to_string(&p)?;
                let l: Ledger = toml::from_str(&s).with_context(|| format!("parsing {}", p.display()))?;
                if l.year != year {
                    bail!("{} declares year {}", p.display(), l.year);
                }
                ledgers.insert(year, l);
            }
        }
        let tp = txns_path(dir);
        let txns = if tp.exists() {
            toml::from_str(&std::fs::read_to_string(&tp)?).with_context(|| format!("parsing {}", tp.display()))?
        } else {
            Transactions::default()
        };
        Ok(Book { dir: dir.to_path_buf(), config, merchants, ledgers, txns })
    }

    pub fn ledger(&self, year: i16) -> Option<&Ledger> {
        self.ledgers.get(&year)
    }

    pub fn find(&self, id: &str) -> Option<&Expense> {
        let y = id_year(id)?;
        self.ledgers.get(&y)?.expenses.iter().find(|e| e.id == id)
    }

    pub fn all_expenses(&self) -> impl Iterator<Item = &Expense> {
        self.ledgers.values().flat_map(|l| l.expenses.iter())
    }

    /// sha256 -> first doc link with that hash (across all years and statement imports).
    pub fn doc_index(&self) -> BTreeMap<String, DocLink> {
        let mut m = BTreeMap::new();
        for e in self.all_expenses() {
            for d in &e.documents {
                m.entry(d.sha256.clone()).or_insert_with(|| d.clone());
            }
        }
        for i in &self.txns.imports {
            for d in &i.documents {
                m.entry(d.sha256.clone()).or_insert_with(|| d.clone());
            }
        }
        m
    }

    /// Serialized form of every tracked file (relative path -> contents).
    pub fn serialize_files(&self) -> Result<BTreeMap<String, String>> {
        let mut m = BTreeMap::new();
        m.insert("config.toml".to_string(), toml::to_string(&self.config)?);
        m.insert("merchants.toml".to_string(), self.merchants.to_toml()?);
        for (y, l) in &self.ledgers {
            m.insert(format!("ledger/{y}.toml"), l.to_toml()?);
        }
        if !self.txns.imports.is_empty() || !self.txns.txns.is_empty() {
            m.insert("ledger/transactions.toml".to_string(), self.txns.to_toml()?);
        }
        Ok(m)
    }
}

/// Hash of the tracked state files as they are on disk. A proposal's
/// fingerprint includes this, so a stale proposal can't be committed.
pub fn state_hash(dir: &Path) -> Result<String> {
    let mut files: Vec<PathBuf> = vec![dir.join("config.toml"), dir.join("merchants.toml")];
    let ldir = dir.join("ledger");
    if ldir.exists() {
        let mut v: Vec<PathBuf> = std::fs::read_dir(&ldir)?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "toml"))
            .collect();
        v.sort();
        files.extend(v);
    }
    let mut h = Sha256::new();
    for f in files {
        let rel = f.strip_prefix(dir).unwrap_or(&f).to_string_lossy().to_string();
        h.update(rel.as_bytes());
        h.update([0]);
        if f.exists() {
            h.update(std::fs::read(&f)?);
        }
        h.update([0]);
    }
    Ok(hex::encode(h.finalize()))
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Write a file atomically (temp file + rename).
pub fn write_atomic(path: &Path, contents: &[u8]) -> Result<()> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    let tmp = path.with_extension("tmp~");
    std::fs::write(&tmp, contents)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn sample() -> Ledger {
        let mut l = Ledger::new(2026);
        l.next_id = 3;
        l.expenses.push(Expense {
            id: "2026-0002".into(),
            date: date(2026, 2, 1),
            merchant: "acme".into(),
            template: Some("pro".into()),
            product: "Pro".into(),
            description: "Monthly".into(),
            category: "office.subscriptions".into(),
            amount: Cents(2000),
            business_pct: Pct(9000),
            payment: "card".into(),
            doc_ref: "INV-2".into(),
            notes: String::new(),
            refund_of: None,
            no_document_reason: None,
            overrides: vec![Override { check: "GROUND_DATE".into(), reason: "billing period".into() }],
            documents: vec![DocLink {
                sha256: "ab".repeat(32),
                kind: DocKind::Invoice,
                key: "docs/2026/acme/x.pdf".into(),
                original_name: "x.pdf".into(),
                shared: false,
            }],
            amendments: vec![],
        });
        let mut e1 = l.expenses[0].clone();
        e1.id = "2026-0001".into();
        e1.date = date(2026, 1, 1);
        e1.documents.clear();
        e1.overrides.clear();
        e1.no_document_reason = Some("bank statement only".into());
        l.expenses.push(e1);
        l
    }

    #[test]
    fn roundtrip_is_byte_stable_and_sorted() {
        let s1 = sample().to_toml().unwrap();
        let back: Ledger = toml::from_str(&s1).unwrap();
        assert_eq!(back.expenses[0].id, "2026-0001");
        let s2 = back.to_toml().unwrap();
        assert_eq!(s1, s2);
        assert!(s1.contains("amount = \"20.00\""));
        assert!(s1.contains("date = \"2026-01-01\"") || s1.contains("date = 2026-01-01"));
    }

    #[test]
    fn totals() {
        let l = sample();
        assert_eq!(l.total(), Cents(4000));
        assert_eq!(l.total_deductible(), Cents(3600));
    }
}
