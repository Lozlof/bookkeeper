//! One-off backfill from the old hand-kept spreadsheet (CSV export) and the
//! folder of renamed PDFs. Produces a proposal plus a mismatch report; nothing
//! is committed until the user approves the proposal.

use crate::dates::{self, sheet};
use crate::grounding::{has_amount, has_date, has_doc_ref, norm_ref};
use crate::ledger::{Book, DocKind};
use crate::merchants::{Cadence, Template, norm_name, slugify};
use crate::money::{Cents, Pct};
use crate::ops::{Env, Outcome, walk_pdfs};
use crate::proposal::{AddMerchant, AddOp, DocInput, Proposal};
use crate::staging;
use anyhow::{Context, Result, bail};
use jiff::civil::Date;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct LegacyRow {
    pub line: usize,
    pub date: Date,
    pub product: String,
    pub merchant: String,
    pub description: String,
    pub category: String,
    pub amount: Cents,
    pub payment: String,
    pub pct: Pct,
    pub invoice: String,
    pub notes: String,
    pub total: Option<Cents>,
    pub total_deductible: Option<Cents>,
}

pub fn parse_csv(bytes: &[u8]) -> Result<Vec<LegacyRow>> {
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim_start_matches('\u{feff}');
    let mut r = csv::ReaderBuilder::new().flexible(true).from_reader(text.as_bytes());
    let h = r.headers()?.clone();
    let col = |name: &str| -> Result<usize> {
        h.iter().position(|x| x.trim().eq_ignore_ascii_case(name)).with_context(|| format!("legacy CSV has no {name:?} column"))
    };
    let (c_date, c_prod, c_merch, c_desc, c_cat, c_amt, c_pay, c_pct, c_inv, c_notes) = (
        col("Date")?,
        col("Product / Service")?,
        col("Merchant")?,
        col("Description")?,
        col("Category")?,
        col("Amount")?,
        col("Payment Method")?,
        col("Business use Percentage")?,
        col("Invoice / Receipt")?,
        col("Notes")?,
    );
    let c_tot = col("Total Expenses").ok();
    let c_totd = col("Total Deductible Expenses").ok();
    let mut out = vec![];
    for (i, rec) in r.records().enumerate() {
        let rec = rec?;
        let line = i + 2;
        let g = |c: usize| rec.get(c).unwrap_or("").trim().to_string();
        if g(c_date).is_empty() {
            continue;
        }
        let date = dates::parse_loose(&g(c_date)).with_context(|| format!("line {line}"))?;
        let amount = Cents::parse(&g(c_amt)).with_context(|| format!("line {line}: amount"))?;
        let pct = Pct::parse(&g(c_pct)).with_context(|| format!("line {line}: percentage"))?;
        let opt = |c: Option<usize>| c.and_then(|c| rec.get(c)).and_then(|s| Cents::parse(s).ok());
        out.push(LegacyRow {
            line,
            date,
            product: g(c_prod),
            merchant: g(c_merch),
            description: g(c_desc),
            category: g(c_cat),
            amount,
            payment: g(c_pay),
            pct,
            invoice: g(c_inv),
            notes: g(c_notes),
            total: opt(c_tot),
            total_deductible: opt(c_totd),
        });
    }
    Ok(out)
}

/// "Receipt / Invoice - ABCD1234-0019" -> ("Receipt / Invoice", "ABCD1234-0019").
pub fn split_invoice_cell(s: &str) -> (String, String) {
    match s.split_once(" - ") {
        Some((a, b)) => (a.trim().to_string(), b.trim().to_string()),
        None => (s.trim().to_string(), String::new()),
    }
}

pub fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let c = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + c);
        }
        prev = cur;
    }
    prev[b.len()]
}

/// Merchant key from a name: slug without corporate suffixes.
pub fn merchant_key(name: &str) -> String {
    const SUFFIX: [&str; 12] = ["inc", "llc", "pbc", "ltd", "co", "corp", "pte", "dba", "com", "operating", "company", "technologies"];
    let mut parts: Vec<String> = slugify(name).split('-').map(|s| s.to_string()).collect();
    while parts.len() > 1 && SUFFIX.contains(&parts.last().unwrap().as_str()) {
        parts.pop();
    }
    parts.join("-")
}

#[derive(Debug, Clone)]
pub struct LegacyDoc {
    pub rel: String,
    pub path: PathBuf,
    pub folder: String,
    pub sha: String,
    pub text: String,
    pub kind: DocKind,
    pub hint_date: Option<Date>,
    pub hint_amount: Option<Cents>,
}

pub fn kind_from_path(rel: &str) -> DocKind {
    let l = rel.to_ascii_lowercase();
    let name = l.rsplit('/').next().unwrap_or(&l);
    if name.contains("refund") {
        DocKind::Refund
    } else if l.contains("statement") {
        DocKind::Statement
    } else if l.contains("payment") {
        DocKind::Payment
    } else if l.contains("receipt") {
        DocKind::Receipt
    } else {
        DocKind::Invoice
    }
}

/// Parse the human hints in renamed files: "[21 APR 2026 - $20.00]", "22JUN26 20.00", "25 JUL 2026".
pub fn filename_hints(name: &str) -> (Option<Date>, Option<Cents>) {
    if let (Some(a), Some(b)) = (name.find('['), name.find(']'))
        && a < b
    {
        let inner = &name[a + 1..b];
        let (d, amt) = match inner.split_once(" - ") {
            Some((d, x)) => (d, Some(x)),
            None => (inner, None),
        };
        return (dates::parse_loose(d).ok(), amt.and_then(|x| Cents::parse(x).ok()));
    }
    let toks: Vec<&str> = name.split(|c: char| c.is_whitespace() || c == '_').filter(|t| !t.is_empty()).collect();
    for (i, t) in toks.iter().enumerate() {
        let t = t.trim_end_matches('.');
        if t.len() == 7
            && t[..2].chars().all(|c| c.is_ascii_digit())
            && t[2..5].chars().all(|c| c.is_ascii_alphabetic())
            && t[5..].chars().all(|c| c.is_ascii_digit())
        {
            let d = dates::parse_loose(&format!("{} {} 20{}", &t[..2], &t[2..5], &t[5..])).ok();
            let a = toks.get(i + 1).and_then(|x| Cents::parse(x).ok());
            return (d, a);
        }
        if i + 2 < toks.len()
            && t.chars().all(|c| c.is_ascii_digit())
            && t.len() <= 2
            && let Ok(d) = dates::parse_loose(&format!("{} {} {}", t, toks[i + 1], toks[i + 2]))
        {
            return (Some(d), None);
        }
    }
    (None, None)
}

pub fn index_docs(book: &Book, root: &Path) -> Result<Vec<LegacyDoc>> {
    let mut out = vec![];
    for p in walk_pdfs(root)? {
        let rel = p.strip_prefix(root)?.to_string_lossy().replace('\\', "/");
        let folder = rel.split('/').next().unwrap_or("").to_string();
        let r = staging::ingest_path(book, &p).with_context(|| format!("staging {rel}"))?;
        let name = rel.rsplit('/').next().unwrap_or(&rel);
        let (hint_date, hint_amount) = filename_hints(name);
        out.push(LegacyDoc { kind: kind_from_path(&rel), rel, path: p, folder, sha: r.meta.sha256, text: r.text, hint_date, hint_amount });
    }
    Ok(out)
}

struct Built {
    proposal: Proposal,
    report: String,
}

fn category_key(book: &Book, raw: &str) -> (Option<String>, Option<String>) {
    let t = raw.trim();
    if let Some((k, _)) = book.config.categories.iter().find(|(_, l)| l.trim() == t) {
        return (Some(k.clone()), None);
    }
    let n = norm_name(t);
    let best = book.config.categories.iter().map(|(k, l)| (levenshtein(&norm_name(l), &n), k)).min();
    match best {
        Some((d, k)) if d <= 3 => (Some(k.clone()), Some(format!("category typo {t:?} -> {:?}", book.config.categories[k]))),
        _ => (None, Some(format!("category {t:?} matches no configured category"))),
    }
}

fn build(book: &Book, rows: &[LegacyRow], docs: &[LegacyDoc]) -> Result<Built> {
    let mut r = String::new();
    let mut proposal = Proposal { title: Some("Backfill from legacy spreadsheet".into()), ..Default::default() };

    // --- merchants
    let mut mkeys: BTreeMap<usize, String> = BTreeMap::new();
    let mut new_merchants: BTreeMap<String, AddMerchant> = BTreeMap::new();
    let mut merge_notes: Vec<String> = vec![];
    for row in rows {
        let key = match book.merchants.resolve(&row.merchant) {
            Some(k) => k,
            None => {
                let existing = new_merchants.values().find(|m| norm_name(&m.legal_name) == norm_name(&row.merchant)).map(|m| m.key.clone());
                match existing {
                    Some(k) => k,
                    None if new_merchants.contains_key(&merchant_key(&row.merchant)) => {
                        // Another spelling of a merchant already seen in this sheet.
                        let k = merchant_key(&row.merchant);
                        let m = new_merchants.get_mut(&k).unwrap();
                        if !m.aliases.contains(&row.merchant) {
                            m.aliases.push(row.merchant.clone());
                            merge_notes.push(format!(
                                "line {}: {:?} treated as another spelling of {:?} (DECISION)",
                                row.line, row.merchant, m.legal_name
                            ));
                        }
                        k
                    }
                    None => {
                        let mut k = merchant_key(&row.merchant);
                        while book.merchants.0.contains_key(&k) {
                            k.push('x');
                        }
                        new_merchants.insert(
                            k.clone(),
                            AddMerchant {
                                key: k.clone(),
                                legal_name: row.merchant.clone(),
                                aliases: vec![],
                                color: None,
                                templates: BTreeMap::new(),
                            },
                        );
                        k
                    }
                }
            }
        };
        mkeys.insert(row.line, key);
    }
    let merchant_names = |k: &str| -> Vec<String> {
        let mut v = vec![k.to_string()];
        if let Some(m) = book.merchants.get(k) {
            v.push(m.legal_name.clone());
            v.extend(m.aliases.clone());
        }
        if let Some(m) = new_merchants.get(k) {
            v.push(m.legal_name.clone());
        }
        v
    };

    // --- documents by reference
    let _ = writeln!(r, "# Backfill report\n");
    let _ = writeln!(r, "Rows: {}   Documents: {}\n", rows.len(), docs.len());
    let mut row_docs: BTreeMap<usize, Vec<(usize, String)>> = BTreeMap::new(); // line -> (doc idx, how)
    let mut doc_rows: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let doc_norm_name: Vec<String> = docs.iter().map(|d| norm_ref(&d.rel)).collect();
    let doc_norm_text: Vec<String> = docs.iter().map(|d| norm_ref(&d.text)).collect();
    for row in rows {
        let (_, rf) = split_invoice_cell(&row.invoice);
        let nr = norm_ref(&rf);
        if nr.len() < 5 {
            continue;
        }
        let mut cands: Vec<usize> = (0..docs.len()).filter(|&i| doc_norm_name[i].contains(&nr) || doc_norm_text[i].contains(&nr)).collect();
        let refunds: Vec<usize> = cands.iter().copied().filter(|&i| docs[i].kind == DocKind::Refund).collect();
        if row.amount.is_negative() {
            // A refund row never borrows the original charge's invoice.
            cands = refunds;
        } else {
            cands.retain(|i| docs[*i].kind != DocKind::Refund);
        }
        let names: Vec<String> = merchant_names(&mkeys[&row.line]).iter().map(|n| norm_name(n)).collect();
        let same_folder: Vec<usize> = cands
            .iter()
            .copied()
            .filter(|&i| {
                let f = norm_name(&docs[i].folder);
                names.iter().any(|n| !n.is_empty() && (f.contains(n.as_str()) || n.contains(f.as_str())))
            })
            .collect();
        if !same_folder.is_empty() {
            cands = same_folder;
        }
        for i in cands {
            row_docs.entry(row.line).or_default().push((i, "reference".into()));
            doc_rows.entry(i).or_default().push(row.line);
        }
    }
    // Folder -> merchant votes (for aliases and the second pass).
    let mut folder_merchant: BTreeMap<String, BTreeMap<String, u32>> = BTreeMap::new();
    for (line, ds) in &row_docs {
        for (i, _) in ds {
            *folder_merchant.entry(docs[*i].folder.clone()).or_default().entry(mkeys[line].clone()).or_default() += 1;
        }
    }
    let folder_of = |k: &str| -> Vec<String> {
        folder_merchant
            .iter()
            .filter(|(_, v)| v.iter().max_by_key(|(_, n)| **n).map(|(m, _)| m.as_str()) == Some(k))
            .map(|(f, _)| f.clone())
            .collect()
    };
    // Second pass: rows without documents, orphan documents in the merchant's folder
    // whose text shows the row's amount and date.
    let mut second = vec![];
    for row in rows {
        if row_docs.contains_key(&row.line) {
            continue;
        }
        let folders = folder_of(&mkeys[&row.line]);
        for (i, d) in docs.iter().enumerate() {
            if doc_rows.contains_key(&i) || !folders.contains(&d.folder) {
                continue;
            }
            if has_amount(&d.text, row.amount) && has_date(&d.text, row.date) {
                second.push((row.line, i));
            }
        }
    }
    for (line, i) in second {
        row_docs.entry(line).or_default().push((i, "amount+date".into()));
        doc_rows.entry(i).or_default().push(line);
    }
    for (k, m) in new_merchants.iter_mut() {
        for f in folder_of(k) {
            if norm_name(&f) != norm_name(&m.legal_name) && !m.aliases.contains(&f) {
                m.aliases.push(f);
            }
        }
    }

    // --- templates: one per (merchant, product), values from the latest row.
    let mut groups: BTreeMap<(String, String), Vec<&LegacyRow>> = BTreeMap::new();
    for row in rows.iter().filter(|r| !r.amount.is_negative()) {
        groups.entry((mkeys[&row.line].clone(), row.product.trim().to_string())).or_default().push(row);
    }
    let mut template_of: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut cat_notes = vec![];
    for ((mk, product), rs) in &groups {
        let latest = rs.iter().max_by_key(|r| (r.date, r.line)).unwrap();
        let (cat, _) = category_key(book, &latest.category);
        let cat = cat.or_else(|| rs.iter().rev().find_map(|r| category_key(book, &r.category).0));
        let Some(cat) = cat else { continue };
        let pay = book.config.payments.iter().find(|(_, p)| p.label.trim() == latest.payment.trim()).map(|(k, _)| k.clone());
        let Some(pay) = pay else { continue };
        let mut ds: Vec<Date> = rs.iter().map(|r| r.date).collect();
        ds.sort();
        let gaps: Vec<i64> = ds.windows(2).map(|w| dates::days_between(w[0], w[1])).collect();
        let cadence = if ds.len() >= 3 && gaps.iter().all(|g| (25..=35).contains(g)) {
            Some(Cadence::Monthly)
        } else if ds.len() >= 2 && gaps.iter().all(|g| (355..=375).contains(g)) {
            Some(Cadence::Yearly)
        } else {
            None
        };
        let amounts: BTreeSet<Cents> = rs.iter().map(|r| r.amount).collect();
        let mut name = slugify(product);
        name.truncate(40);
        let name = name.trim_end_matches('-').to_string();
        let name = if name.is_empty() { "default".to_string() } else { name };
        let t = Template {
            product: product.clone(),
            description: latest.description.clone(),
            category: cat,
            business_pct: latest.pct,
            payment: pay,
            notes: latest.notes.clone(),
            cadence,
            expected_amount: if amounts.len() == 1 && rs.len() >= 2 { amounts.into_iter().next() } else { None },
            active: true,
        };
        if let Some(m) = new_merchants.get_mut(mk) {
            m.templates.insert(name.clone(), t);
            template_of.insert((mk.clone(), product.clone()), name);
        } else if book.merchants.get(mk).is_some_and(|m| m.templates.contains_key(&name)) {
            template_of.insert((mk.clone(), product.clone()), name);
        }
    }

    // --- rows -> adds
    let mut findings_rows: Vec<String> = vec![];
    let mut prev: Option<&LegacyRow> = None;
    let mut running = Cents::ZERO;
    for row in rows {
        let mk = mkeys[&row.line].clone();
        let (inv_kind, rf) = split_invoice_cell(&row.invoice);
        let (cat, note) = category_key(book, &row.category);
        let cat = match cat {
            Some(c) => {
                if let Some(n) = note {
                    cat_notes.push(format!("line {}: {n}", row.line));
                }
                c
            }
            None => {
                let guess = groups
                    .get(&(mk.clone(), row.product.trim().to_string()))
                    .and_then(|rs| rs.iter().filter(|r| r.line != row.line).find_map(|r| category_key(book, &r.category).0));
                match guess {
                    Some(g) => {
                        cat_notes.push(format!(
                            "line {}: {} — used {:?} from the merchant's other rows (DECISION)",
                            row.line,
                            note.unwrap_or_default(),
                            book.config.categories[&g]
                        ));
                        g
                    }
                    None => {
                        cat_notes.push(format!("line {}: {} — left as-is (DECISION)", row.line, note.unwrap_or_default()));
                        row.category.clone()
                    }
                }
            }
        };
        let pay = book.config.payments.iter().find(|(_, p)| p.label.trim() == row.payment.trim()).map(|(k, _)| k.clone());
        let pay = match pay {
            Some(p) => p,
            None => {
                findings_rows.push(format!("line {}: payment method {:?} is not in config.toml", row.line, row.payment));
                row.payment.clone()
            }
        };
        running += row.amount;
        if let Some(t) = row.total
            && t != running
            && (t - running).abs() > Cents(1)
        {
            findings_rows.push(format!("line {}: sheet running total {} but rows sum to {}", row.line, t.sheet(), running.sheet()));
        }
        if let Some(p) = prev
            && row.date < p.date
        {
            findings_rows.push(format!(
                "line {}: dated {} but follows a row dated {} (out of order — check the date)",
                row.line,
                sheet(row.date),
                sheet(p.date)
            ));
        }
        prev = Some(row);

        let mut documents = vec![];
        let mut kinds_seen = BTreeSet::new();
        let ds = row_docs.get(&row.line).cloned().unwrap_or_default();
        for (i, how) in &ds {
            let d = &docs[*i];
            let shared = doc_rows.get(i).is_some_and(|v| v.len() > 1);
            documents.push(DocInput { staged: Some(d.sha[..16].to_string()), existing: None, kind: d.kind, shared });
            kinds_seen.insert(d.kind);
            if how != "reference" {
                findings_rows.push(format!(
                    "line {}: {} matched by amount and date, not by reference (sheet says {rf:?}) (DECISION)",
                    row.line, d.rel
                ));
            }
            // Grounding preview against the document text.
            if !has_amount(&d.text, row.amount) {
                findings_rows.push(format!("line {}: amount {} not in {}", row.line, row.amount.plain_abs(), d.rel));
            }
            if !has_date(&d.text, row.date) {
                findings_rows.push(format!("line {}: date {} not in {}", row.line, sheet(row.date), d.rel));
            }
            if !rf.is_empty() && !has_doc_ref(&d.text, &rf) && !norm_ref(&d.rel).contains(&norm_ref(&rf)) {
                findings_rows.push(format!("line {}: reference {rf} not in {}", row.line, d.rel));
            }
            if let Some(h) = d.hint_date
                && h != row.date
            {
                findings_rows.push(format!(
                    "line {}: file name says {} but the sheet says {} ({})",
                    row.line,
                    sheet(h),
                    sheet(row.date),
                    d.rel
                ));
            }
            if let Some(h) = d.hint_amount
                && h.abs() != row.amount.abs()
            {
                findings_rows.push(format!(
                    "line {}: file name says {} but the sheet says {} ({})",
                    row.line,
                    h.sheet(),
                    row.amount.sheet(),
                    d.rel
                ));
            }
        }
        let no_doc = if documents.is_empty() {
            findings_rows.push(format!(
                "line {}: NO DOCUMENT for {} {} {} ({}) (DECISION)",
                row.line,
                sheet(row.date),
                row.merchant,
                row.amount.sheet(),
                row.invoice
            ));
            Some(format!(
                "Legacy sheet: {} (no PDF on file at backfill)",
                if row.invoice.is_empty() { "no reference" } else { inv_kind.as_str() }
            ))
        } else {
            None
        };
        let template = template_of.get(&(mk.clone(), row.product.trim().to_string())).cloned();
        proposal.add.push(AddOp {
            label: Some(format!("r{}", row.line)),
            date: row.date,
            merchant: mk.clone(),
            template,
            product: Some(row.product.trim().to_string()),
            description: Some(row.description.trim().to_string()),
            category: Some(cat),
            amount: row.amount,
            business_pct: Some(row.pct),
            payment: Some(pay),
            doc_ref: if rf.is_empty() { None } else { Some(rf.clone()) },
            notes: Some(row.notes.trim().to_string()),
            refund_of: None,
            no_document_reason: no_doc,
            overrides: vec![],
            documents,
        });
    }
    // Refund links: the latest earlier positive row, same merchant, same reference or product.
    let snapshot: Vec<(usize, Date, String, String, String, Cents)> = rows
        .iter()
        .map(|r| {
            (r.line, r.date, mkeys[&r.line].clone(), norm_ref(&split_invoice_cell(&r.invoice).1), r.product.to_ascii_lowercase(), r.amount)
        })
        .collect();
    for (idx, row) in rows.iter().enumerate() {
        if !row.amount.is_negative() {
            continue;
        }
        let (_, _, mk, nr, prod, _) = &snapshot[idx];
        let target = snapshot
            .iter()
            .filter(|(l, d, m, r2, p2, a)| {
                *l != row.line
                    && m == mk
                    && !a.is_negative()
                    && *d <= row.date
                    && ((!nr.is_empty() && r2 == nr) || prod.contains(p2.as_str()))
            })
            .max_by_key(|(l, d, ..)| (*d, *l));
        match target {
            Some((l, ..)) => proposal.add[idx].refund_of = Some(format!("@r{l}")),
            None => findings_rows.push(format!("line {}: refund with no matching original charge (DECISION)", row.line)),
        }
    }

    // --- report
    let total: Cents = rows.iter().map(|r| r.amount).sum();
    let total_d: Cents = rows.iter().map(|r| crate::money::deductible(r.amount, r.pct)).sum();
    let _ = writeln!(r, "Recomputed totals: expenses {}, deductible {} (half-up per row)", total.sheet(), total_d.sheet());
    if let Some(last) = rows.last() {
        let _ = writeln!(
            r,
            "Sheet's own final totals: expenses {}, deductible {}\n",
            last.total.map(|c| c.sheet()).unwrap_or("?".into()),
            last.total_deductible.map(|c| c.sheet()).unwrap_or("?".into())
        );
    }
    let _ = writeln!(r, "## Merchants ({} new)", new_merchants.len());
    for m in new_merchants.values() {
        let _ = writeln!(
            r,
            "- {} = {:?}{}  templates: {}",
            m.key,
            m.legal_name,
            if m.aliases.is_empty() { String::new() } else { format!(" aliases {:?}", m.aliases) },
            m.templates.keys().cloned().collect::<Vec<_>>().join(", ")
        );
    }
    for n in &merge_notes {
        let _ = writeln!(r, "- {n}");
    }
    let _ = writeln!(r, "\n## Categories");
    for n in &cat_notes {
        let _ = writeln!(r, "- {n}");
    }
    let _ = writeln!(r, "\n## Row findings ({})", findings_rows.len());
    for f in &findings_rows {
        let _ = writeln!(r, "- {f}");
    }
    let orphans: Vec<&LegacyDoc> = docs.iter().enumerate().filter(|(i, _)| !doc_rows.contains_key(i)).map(|(_, d)| d).collect();
    let _ = writeln!(r, "\n## Documents matching no row ({})", orphans.len());
    for d in orphans {
        let _ = writeln!(r, "- {} (sha {})", d.rel, &d.sha[..12]);
    }
    let multi: Vec<(usize, &Vec<usize>)> = doc_rows.iter().filter(|(_, v)| v.len() > 1).map(|(i, v)| (*i, v)).collect();
    let _ = writeln!(r, "\n## Documents shared by several rows ({})", multi.len());
    for (i, v) in multi {
        let _ = writeln!(r, "- {} -> lines {:?}", docs[i].rel, v);
    }
    proposal.add_merchant = new_merchants.into_values().collect();
    Ok(Built { proposal, report: r })
}

pub fn import(env: &Env, csv: &Path, docs_dir: &Path, year: i16, out: &Path) -> Result<Outcome> {
    let book = Book::load(&env.dir)?;
    if book.ledger(year).is_some_and(|l| !l.expenses.is_empty()) {
        bail!("the {year} ledger already has entries; import-legacy is for an empty year");
    }
    let rows: Vec<LegacyRow> = parse_csv(&std::fs::read(csv)?)?.into_iter().collect();
    let wrong: Vec<usize> = rows.iter().filter(|r| r.date.year() != year).map(|r| r.line).collect();
    if !wrong.is_empty() {
        bail!("rows outside {year}: lines {wrong:?}");
    }
    let docs = index_docs(&book, docs_dir)?;
    let built = build(&book, &rows, &docs)?;
    crate::ledger::write_atomic(out, toml::to_string(&built.proposal)?.as_bytes())?;
    let report_path = out.with_extension("report.md");
    crate::ledger::write_atomic(&report_path, built.report.as_bytes())?;
    Ok(Outcome {
        text: format!(
            "{}\nWrote {} ({} adds, {} merchants) and {}.\n",
            built.report,
            out.display(),
            built.proposal.add.len(),
            built.proposal.add_merchant.len(),
            report_path.display()
        ),
        ok: true,
    })
}

pub fn compare(env: &Env, csv: &Path, year: i16) -> Result<Outcome> {
    let book = Book::load(&env.dir)?;
    let rows = parse_csv(&std::fs::read(csv)?)?;
    let l = book.ledger(year).context("no ledger for that year")?;
    let mut s = String::new();
    let _ = writeln!(s, "Month      | legacy total | ledger total | diff      | legacy deductible | ledger deductible | diff");
    let (mut lt, mut ld, mut nt, mut nd) = (Cents::ZERO, Cents::ZERO, Cents::ZERO, Cents::ZERO);
    for m in 1..=12i8 {
        let a: Cents = rows.iter().filter(|r| r.date.month() == m).map(|r| r.amount).sum();
        let ad: Cents = rows.iter().filter(|r| r.date.month() == m).map(|r| crate::money::deductible(r.amount, r.pct)).sum();
        let b: Cents = l.expenses.iter().filter(|e| e.date.month() == m).map(|e| e.amount).sum();
        let bd: Cents = l.expenses.iter().filter(|e| e.date.month() == m).map(|e| e.deductible()).sum();
        lt += a;
        ld += ad;
        nt += b;
        nd += bd;
        if a == Cents::ZERO && b == Cents::ZERO {
            continue;
        }
        let _ = writeln!(
            s,
            "{:<10} | {:>12} | {:>12} | {:>9} | {:>17} | {:>17} | {:>9}",
            dates::MONTHS_LONG[(m - 1) as usize],
            a.sheet(),
            b.sheet(),
            (b - a).sheet(),
            ad.sheet(),
            bd.sheet(),
            (bd - ad).sheet()
        );
    }
    let _ = writeln!(
        s,
        "{:<10} | {:>12} | {:>12} | {:>9} | {:>17} | {:>17} | {:>9}",
        "TOTAL",
        lt.sheet(),
        nt.sheet(),
        (nt - lt).sheet(),
        ld.sheet(),
        nd.sheet(),
        (nd - ld).sheet()
    );
    // Row-level differences, matched by merchant + reference (or merchant + amount + date).
    let _ = writeln!(s, "\nRow differences:");
    let mut used: BTreeSet<&str> = BTreeSet::new();
    let mut n = 0;
    for r in &rows {
        let mk = book.merchants.resolve(&r.merchant);
        let rf = norm_ref(&split_invoice_cell(&r.invoice).1);
        let hit = l.expenses.iter().filter(|e| !used.contains(e.id.as_str()) && Some(&e.merchant) == mk.as_ref()).find(|e| {
            (!rf.is_empty() && norm_ref(&e.doc_ref) == rf && e.amount.is_negative() == r.amount.is_negative())
                || (e.amount == r.amount && e.date == r.date)
        });
        match hit {
            None => {
                n += 1;
                let _ = writeln!(s, "  only in legacy: line {} {} {} {}", r.line, sheet(r.date), r.merchant, r.amount.sheet());
            }
            Some(e) => {
                used.insert(&e.id);
                let mut d = vec![];
                if e.date != r.date {
                    d.push(format!("date {} -> {}", sheet(r.date), sheet(e.date)));
                }
                if e.amount != r.amount {
                    d.push(format!("amount {} -> {}", r.amount.sheet(), e.amount.sheet()));
                }
                if e.business_pct != r.pct {
                    d.push(format!("business use {} -> {}", r.pct.sheet(), e.business_pct.sheet()));
                }
                if book.config.category_label(&e.category).trim() != r.category.trim() {
                    d.push(format!("category {:?} -> {:?}", r.category, book.config.category_label(&e.category)));
                }
                if !d.is_empty() {
                    n += 1;
                    let _ = writeln!(s, "  {} (line {}): {}", e.id, r.line, d.join("; "));
                }
            }
        }
    }
    for e in &l.expenses {
        if !used.contains(e.id.as_str()) {
            n += 1;
            let _ =
                writeln!(s, "  only in ledger: {} {} {} {}", e.id, sheet(e.date), book.merchants.legal_name(&e.merchant), e.amount.sheet());
        }
    }
    if n == 0 {
        let _ = writeln!(s, "  none");
    }
    Ok(Outcome { text: s, ok: true })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hints() {
        let (d, a) = filename_hints("1. [21 APR 2026 - $20.00] Invoice-X-0001.pdf");
        assert_eq!(d, Some(jiff::civil::date(2026, 4, 21)));
        assert_eq!(a, Some(Cents(2000)));
        let (d, a) = filename_hints("12. [08 SEP 2026 - 13.70] (IN-1) x.pdf");
        assert_eq!(d, Some(jiff::civil::date(2026, 9, 8)));
        assert_eq!(a, Some(Cents(1370)));
        let (d, a) = filename_hints("3. [24 OCT 2026 - $(65.95)] (Refund) Invoice.pdf");
        assert_eq!((d.is_some(), a), (true, Some(Cents(-6595))));
        let (d, a) = filename_hints("1. 22JUN26 20.00 - Invoice-Q-0005.pdf");
        assert_eq!(d, Some(jiff::civil::date(2026, 6, 22)));
        assert_eq!(a, Some(Cents(2000)));
        let (d, a) = filename_hints("1. Annual Report - 25 JUL 2026 - 555000111.pdf");
        assert_eq!(d, Some(jiff::civil::date(2026, 7, 25)));
        assert_eq!(a, None);
        assert_eq!(filename_hints("Invoice-ABCD1234-0001.pdf"), (None, None));
        assert_eq!(filename_hints("1. [20 JUL 2026] in_1Tv Policies.pdf").0, Some(jiff::civil::date(2026, 7, 20)));
    }

    #[test]
    fn kinds() {
        assert_eq!(kind_from_path("Beta Corp./3. (Refund) Invoice-E-0001.pdf"), DocKind::Refund);
        assert_eq!(kind_from_path("Chat/Statements/chat_billing_statement_S.pdf"), DocKind::Statement);
        assert_eq!(kind_from_path("Hosting/Payments/payment-2026.pdf"), DocKind::Payment);
        assert_eq!(kind_from_path("Acme/Receipts/Receipt-1.pdf"), DocKind::Receipt);
        assert_eq!(kind_from_path("Policies Inc/1. in_1Tv Policies.pdf"), DocKind::Invoice);
    }

    #[test]
    fn misc() {
        assert_eq!(split_invoice_cell("Receipt / Invoice - ABCD1234-0019"), ("Receipt / Invoice".into(), "ABCD1234-0019".into()));
        assert_eq!(split_invoice_cell("Bank statement / emails"), ("Bank statement / emails".into(), String::new()));
        assert_eq!(levenshtein("subscriptins", "subscriptions"), 1);
        assert_eq!(merchant_key("Acme Cloud, PBC"), "acme-cloud");
        assert_eq!(merchant_key("DomainCo.com, LLC"), "domainco");
        assert_eq!(merchant_key("Hosting Technologies, Inc"), "hosting");
        assert_eq!(merchant_key("Q Corp."), "q");
    }
}
