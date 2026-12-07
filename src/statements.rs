//! Card statements: import transaction CSVs, then reconcile them with the ledger.

use crate::config::{Account, ReconcileMode};
use crate::dates;
use crate::ledger::{Book, DocKind, DocLink, StatementImport, Txn, TxnStatus, sha256_hex, txns_path, write_atomic};
use crate::money::Cents;
use crate::ops::{Env, Outcome};
use crate::proposal::{LinkTxn, Proposal};
use crate::{gitops, staging};
use anyhow::{Context, Result, bail};
use jiff::civil::Date;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct RawTxn {
    pub date: Date,
    pub amount: Cents,
    pub description: String,
}

pub fn parse_csv(account: &Account, bytes: &[u8]) -> Result<Vec<RawTxn>> {
    let m = account.csv.as_ref().context("this account has no `csv` mapping in config.toml")?;
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim_start_matches('\u{feff}');
    let mut r = csv::ReaderBuilder::new().flexible(true).trim(csv::Trim::All).from_reader(text.as_bytes());
    let headers = r.headers()?.clone();
    let col = |name: &str| -> Result<usize> {
        headers
            .iter()
            .position(|h| h.eq_ignore_ascii_case(name))
            .with_context(|| format!("column {name:?} not found; headers are {:?}", headers.iter().collect::<Vec<_>>()))
    };
    let dc = col(&m.date)?;
    let desc = col(&m.description)?;
    let amt = m.amount.as_deref().map(col).transpose()?;
    let deb = m.debit.as_deref().map(col).transpose()?;
    let cred = m.credit.as_deref().map(col).transpose()?;
    let mut out = vec![];
    for (i, rec) in r.records().enumerate() {
        let rec = rec?;
        let d = rec.get(dc).unwrap_or("").trim();
        if d.is_empty() {
            continue;
        }
        let date =
            Date::strptime(&m.date_format, d).with_context(|| format!("row {}: date {d:?} does not match {:?}", i + 2, m.date_format))?;
        let get = |c: Option<usize>| -> Result<Option<Cents>> {
            match c.and_then(|c| rec.get(c)).map(str::trim).filter(|s| !s.is_empty()) {
                Some(s) => Ok(Some(Cents::parse(s).with_context(|| format!("row {}: amount {s:?}", i + 2))?)),
                None => Ok(None),
            }
        };
        let amount = if amt.is_some() {
            let a = get(amt)?.with_context(|| format!("row {}: empty amount", i + 2))?;
            if m.charges_positive { a } else { -a }
        } else {
            match (get(deb)?, get(cred)?) {
                (Some(d), _) if d != Cents::ZERO => d.abs(),
                (_, Some(c)) => -c.abs(),
                (Some(d), None) => d,
                (None, None) => bail!("row {}: no debit or credit", i + 2),
            }
        };
        out.push(RawTxn { date, amount, description: rec.get(desc).unwrap_or("").trim().to_string() });
    }
    Ok(out)
}

pub fn txn_ids(account: &str, raws: &[RawTxn]) -> Vec<String> {
    let mut seen: BTreeMap<String, u32> = BTreeMap::new();
    raws.iter()
        .map(|t| {
            let norm: String = t.description.to_ascii_uppercase().split_whitespace().collect::<Vec<_>>().join(" ");
            let base = format!("{account}:{}:{}:{}", t.date, t.amount.plain(), &sha256_hex(norm.as_bytes())[..8]);
            let n = seen.entry(base.clone()).or_default();
            *n += 1;
            format!("{base}:{n}")
        })
        .collect()
}

pub fn import(env: &Env, account: &str, csv_path: &Path, pdfs: &[PathBuf], range: Option<(Date, Date)>) -> Result<Outcome> {
    let mut book = Book::load(&env.dir)?;
    let dirty = gitops::dirty(&env.dir)?;
    if !dirty.is_empty() {
        bail!("LEDGER_DIRTY: uncommitted changes in the data repo: {dirty:?}");
    }
    let acct = book.config.accounts.get(account).with_context(|| format!("unknown account {account:?}"))?.clone();
    let bytes = std::fs::read(csv_path)?;
    let file_sha = sha256_hex(&bytes);
    if book.txns.imports.iter().any(|i| i.file_sha256 == file_sha) {
        return Ok(Outcome { text: format!("{} was already imported.\n", csv_path.display()), ok: true });
    }
    let raws = parse_csv(&acct, &bytes)?;
    if raws.is_empty() {
        bail!("no transactions in {}", csv_path.display());
    }
    let ids = txn_ids(account, &raws);
    let (from, to) = range.unwrap_or_else(|| (raws.iter().map(|t| t.date).min().unwrap(), raws.iter().map(|t| t.date).max().unwrap()));
    let existing: BTreeSet<String> = book.txns.txns.iter().map(|t| t.id.clone()).collect();
    let (mut added, mut dup, mut ignored) = (0, 0, 0);
    for (raw, id) in raws.iter().zip(ids) {
        if existing.contains(&id) {
            dup += 1;
            continue;
        }
        let up = raw.description.to_ascii_uppercase();
        let pat = acct.ignore_patterns.iter().find(|p| up.contains(&p.to_ascii_uppercase()));
        let (status, reason) = match pat {
            Some(p) => {
                ignored += 1;
                (TxnStatus::Ignored, Some(format!("auto: description matches {p:?}")))
            }
            None => (TxnStatus::Unmatched, None),
        };
        book.txns.txns.push(Txn {
            id,
            account: account.to_string(),
            date: raw.date,
            amount: raw.amount,
            description: raw.description.clone(),
            status,
            expense: None,
            reason,
        });
        added += 1;
    }
    let mut documents = vec![];
    for p in pdfs {
        let b = std::fs::read(p)?;
        if !staging::is_pdf(&b) {
            bail!("{} is not a PDF", p.display());
        }
        let sha = sha256_hex(&b);
        let key = format!("docs/statements/{account}/{}/{}_{}.pdf", to.year(), to, &sha[..12]);
        write_atomic(&env.dir.join(&key), &b)?;
        documents.push(DocLink {
            sha256: sha,
            kind: DocKind::CardStatement,
            key,
            original_name: p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
            shared: false,
        });
    }
    book.txns.imports.push(StatementImport {
        account: account.to_string(),
        file_sha256: file_sha,
        from,
        to,
        rows: raws.len() as u32,
        documents,
    });
    write_atomic(&txns_path(&env.dir), book.txns.to_toml()?.as_bytes())?;
    let head = gitops::commit(
        &env.dir,
        &format!("bk: import {account} statement {from}..{to}\n\n{added} new transactions ({ignored} auto-ignored), {dup} already known\n"),
    )?;
    let mut s =
        format!("Imported {added} transactions ({ignored} auto-ignored, {dup} already known) for {account} {from}..{to}. Commit {head}.\n");
    let book = Book::load(&env.dir)?;
    let _ = write!(s, "{}", crate::ops::sync(env).map(|o| o.text).unwrap_or_else(|e| format!("WARNING: sync failed: {e}\n")));
    let _ = book;
    s.push_str("Next: `bk reconcile` to match transactions with ledger entries.\n");
    Ok(Outcome { text: s, ok: true })
}

/// Deterministic greedy matching: for each unlinked entry (date, id order),
/// the unmatched transaction on the same account with the same amount and the
/// closest date within the window (ties: earlier date, then id).
pub fn propose_matches(book: &Book, account: Option<&str>) -> Vec<(String, String)> {
    let window = book.config.tolerances.reconcile_window_days;
    let linked: BTreeSet<&str> = book.txns.txns.iter().filter_map(|t| t.expense.as_deref()).collect();
    let mut used: BTreeSet<&str> = BTreeSet::new();
    let mut entries: Vec<_> = book.all_expenses().filter(|e| !linked.contains(e.id.as_str())).collect();
    entries.sort_by(|a, b| a.date.cmp(&b.date).then(a.id.cmp(&b.id)));
    let mut out = vec![];
    for e in entries {
        let Some(acct) = book.config.payment_account(&e.payment) else { continue };
        if account.is_some_and(|a| a != acct) {
            continue;
        }
        let best = book
            .txns
            .txns
            .iter()
            .filter(|t| t.status == TxnStatus::Unmatched && t.account == acct && t.amount == e.amount && !used.contains(t.id.as_str()))
            .map(|t| (dates::days_between(e.date, t.date).abs(), t.date, &t.id))
            .filter(|(d, _, _)| *d <= window)
            .min();
        if let Some((_, _, tid)) = best {
            used.insert(tid);
            out.push((tid.clone(), e.id.clone()));
        }
    }
    out
}

pub fn reconcile(env: &Env, account: Option<&str>) -> Result<Outcome> {
    let book = Book::load(&env.dir)?;
    let matches = propose_matches(&book, account);
    let mut s = String::new();
    let matched_now: BTreeSet<&str> = matches.iter().map(|(t, _)| t.as_str()).collect();
    let linked_now: BTreeSet<&str> = matches.iter().map(|(_, e)| e.as_str()).collect();
    let _ = writeln!(s, "Proposed matches: {}", matches.len());
    for (t, e) in &matches {
        let tx = book.txns.txns.iter().find(|x| &x.id == t).unwrap();
        let ex = book.find(e).unwrap();
        let _ = writeln!(
            s,
            "  {} {} {} {:?}  <->  {} {} {}",
            tx.account,
            tx.date,
            tx.amount.sheet(),
            tx.description,
            ex.id,
            ex.date,
            book.merchants.legal_name(&ex.merchant)
        );
    }
    let already: BTreeSet<&str> = book.txns.txns.iter().filter_map(|t| t.expense.as_deref()).collect();
    for (key, acct) in &book.config.accounts {
        if account.is_some_and(|a| a != key) || acct.reconcile == ReconcileMode::None {
            continue;
        }
        let cov = book.txns.coverage(key);
        if cov.is_empty() {
            continue;
        }
        let _ = writeln!(
            s,
            "\nAccount {key} ({:?}), statements cover {}",
            acct.reconcile,
            cov.iter().map(|(a, b)| format!("{a}..{b}")).collect::<Vec<_>>().join(", ")
        );
        let unmatched_e: Vec<_> = book
            .all_expenses()
            .filter(|e| book.config.payment_account(&e.payment) == Some(key.as_str()) && e.amount > Cents::ZERO)
            .filter(|e| cov.iter().any(|(a, b)| e.date >= *a && e.date <= *b))
            .filter(|e| !already.contains(e.id.as_str()) && !linked_now.contains(e.id.as_str()))
            .collect();
        let _ = writeln!(s, "  Entries with no transaction: {}", unmatched_e.len());
        for e in unmatched_e {
            let _ = writeln!(s, "    {} {} {} {}", e.id, e.date, e.amount.sheet(), book.merchants.legal_name(&e.merchant));
        }
        let unmatched_t: Vec<_> = book
            .txns
            .txns
            .iter()
            .filter(|t| &t.account == key && t.status == TxnStatus::Unmatched && !matched_now.contains(t.id.as_str()))
            .collect();
        let label = if acct.reconcile == ReconcileMode::Strict { "need an entry or a mark_txn" } else { "probably personal; mark them" };
        let _ = writeln!(s, "  Transactions with no entry ({label}): {}", unmatched_t.len());
        for t in unmatched_t {
            let _ = writeln!(s, "    {}  {} {} {:?}", t.id, t.date, t.amount.sheet(), t.description);
        }
    }
    if !matches.is_empty() {
        let p = Proposal {
            title: Some(format!("Reconcile {}", account.unwrap_or("all accounts"))),
            link_txn: matches.iter().map(|(t, e)| LinkTxn { txn: t.clone(), expense: e.clone() }).collect(),
            ..Default::default()
        };
        let path = env.dir.join("proposals").join(format!("{}-reconcile-{}.toml", dates::today(), account.unwrap_or("all")));
        write_atomic(&path, toml::to_string(&p)?.as_bytes())?;
        let _ = writeln!(s, "\nWrote {}. Add [[mark_txn]] entries for personal/ignored charges, then `bk check` it.", path.display());
    }
    Ok(Outcome { text: s, ok: true })
}
