//! Card statements: import transaction CSVs, then reconcile them with the ledger.

use crate::config::{Account, ReconcileMode};
use crate::dates;
use crate::ledger::{Book, DocKind, DocLink, StatementImport, Txn, TxnStatus, sha256_hex, txns_path, write_atomic};
use crate::money::Cents;
use crate::ops::{Env, Outcome};
use crate::proposal::{LinkTxn, MarkTxn, Proposal};
use crate::{gitops, staging, statement_pdf};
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

/// One file to import: its transactions, period and (for statement PDFs) balances.
struct Batch {
    name: String,
    file_sha256: String,
    from: Date,
    to: Date,
    opening: Option<Cents>,
    closing: Option<Cents>,
    raws: Vec<RawTxn>,
    /// Statement PDFs archived with this import: (bytes, original name).
    pdfs: Vec<(Vec<u8>, String)>,
}

pub struct ImportArgs<'a> {
    pub account: &'a str,
    pub csv: Option<&'a Path>,
    pub pdfs: &'a [PathBuf],
    pub range: Option<(Date, Date)>,
    pub dry_run: bool,
}

fn read_pdf(p: &Path) -> Result<(Vec<u8>, String)> {
    let b = std::fs::read(p).with_context(|| format!("reading {}", p.display()))?;
    if !staging::is_pdf(&b) {
        bail!("{} is not a PDF", p.display());
    }
    Ok((b, p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()))
}

/// Import card transactions, from the issuer's CSV export (with optional
/// statement PDFs archived alongside) or, for accounts with a `statement`
/// format, from the statement PDFs alone (one import per statement).
pub fn import(env: &Env, a: &ImportArgs) -> Result<Outcome> {
    let mut book = Book::load(&env.dir)?;
    if !a.dry_run {
        let dirty = gitops::dirty(&env.dir)?;
        if !dirty.is_empty() {
            bail!("LEDGER_DIRTY: uncommitted changes in the data repo: {dirty:?}");
        }
    }
    let account = a.account;
    let acct = book.config.accounts.get(account).with_context(|| format!("unknown account {account:?}"))?.clone();
    let known_files: BTreeSet<String> = book
        .txns
        .imports
        .iter()
        .flat_map(|i| std::iter::once(i.file_sha256.clone()).chain(i.documents.iter().map(|d| d.sha256.clone())))
        .collect();
    let mut s = String::new();
    let mut batches = vec![];
    match a.csv {
        Some(csv_path) => {
            let bytes = std::fs::read(csv_path)?;
            let file_sha = sha256_hex(&bytes);
            if known_files.contains(&file_sha) {
                return Ok(Outcome { text: format!("{} was already imported.\n", csv_path.display()), ok: true });
            }
            let raws = parse_csv(&acct, &bytes)?;
            if raws.is_empty() {
                bail!("no transactions in {}", csv_path.display());
            }
            let (from, to) =
                a.range.unwrap_or_else(|| (raws.iter().map(|t| t.date).min().unwrap(), raws.iter().map(|t| t.date).max().unwrap()));
            let pdfs = a.pdfs.iter().map(|p| read_pdf(p)).collect::<Result<Vec<_>>>()?;
            batches.push(Batch {
                name: csv_path.display().to_string(),
                file_sha256: file_sha,
                from,
                to,
                opening: None,
                closing: None,
                raws,
                pdfs,
            });
        }
        None => {
            let format = acct
                .statement
                .with_context(|| format!("account {account:?} has no `statement` format in config.toml; give a --csv export instead"))?;
            let ending =
                acct.account_ending.as_deref().with_context(|| format!("account {account:?} needs `account_ending` in config.toml"))?;
            if a.pdfs.is_empty() {
                bail!("give --csv or at least one --pdf");
            }
            if a.range.is_some() {
                bail!("--from/--to are only for CSV imports; a statement PDF carries its own period");
            }
            for p in a.pdfs {
                let (bytes, name) = read_pdf(p)?;
                let sha = sha256_hex(&bytes);
                if known_files.contains(&sha) || batches.iter().any(|b: &Batch| b.file_sha256 == sha) {
                    let _ = writeln!(s, "{name}: already imported, skipped.");
                    continue;
                }
                let text = staging::pdftotext(p)?;
                let st = statement_pdf::parse(format, &text, ending).with_context(|| format!("{name}: refused"))?;
                let raws = st.rows.iter().map(|r| RawTxn { date: r.date, amount: r.amount, description: r.description.clone() }).collect();
                batches.push(Batch {
                    name: name.clone(),
                    file_sha256: sha,
                    from: st.from,
                    to: st.to,
                    opening: Some(st.opening),
                    closing: Some(st.closing),
                    raws,
                    pdfs: vec![(bytes, name)],
                });
            }
        }
    }
    batches.sort_by_key(|b| b.from);
    // A statement PDF overlapping another import would bring the same charges
    // in twice under different descriptions or occurrence numbers. (Overlapping
    // CSV exports of one format are fine: their rows dedupe by id.)
    let mut periods: Vec<(Date, Date, String)> = book
        .txns
        .imports
        .iter()
        .filter(|i| i.account == account)
        .map(|i| (i.from, i.to, format!("the import {}..{}", i.from, i.to)))
        .collect();
    for b in &batches {
        if b.closing.is_none() {
            continue;
        }
        if let Some((_, _, what)) = periods.iter().find(|(f, t, _)| b.from <= *t && *f <= b.to) {
            bail!("{}: its period {}..{} overlaps {what}; nothing was imported", b.name, b.from, b.to);
        }
        periods.push((b.from, b.to, b.name.clone()));
    }

    let mut known: BTreeSet<String> = book.txns.txns.iter().map(|t| t.id.clone()).collect();
    let (mut added, mut dup, mut ignored) = (0, 0, 0);
    for b in &batches {
        let _ = writeln!(
            s,
            "{}: {}..{}{}, {} rows",
            b.name,
            b.from,
            b.to,
            match (b.opening, b.closing) {
                (Some(o), Some(c)) => format!(", balance {} -> {}", o.sheet(), c.sheet()),
                _ => String::new(),
            },
            b.raws.len()
        );
        for (raw, id) in b.raws.iter().zip(txn_ids(account, &b.raws)) {
            if !known.insert(id.clone()) {
                dup += 1;
                let _ = writeln!(s, "    known    {} {:>10} {}", raw.date, raw.amount.sheet(), raw.description);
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
            let _ = writeln!(
                s,
                "    {:<8} {} {:>10} {}",
                if status == TxnStatus::Ignored { "ignored" } else { "new" },
                raw.date,
                raw.amount.sheet(),
                raw.description
            );
            book.txns.txns.push(Txn {
                id,
                account: account.to_string(),
                date: raw.date,
                amount: raw.amount,
                description: raw.description.clone(),
                status,
                expenses: vec![],
                reason,
            });
            added += 1;
        }
        let mut documents = vec![];
        for (bytes, name) in &b.pdfs {
            let sha = sha256_hex(bytes);
            let key = format!("docs/statements/{account}/{}/{}_{}.pdf", b.to.year(), b.to, &sha[..12]);
            if !a.dry_run {
                write_atomic(&env.dir.join(&key), bytes)?;
            }
            documents.push(DocLink { sha256: sha, kind: DocKind::CardStatement, key, original_name: name.clone(), shared: false });
        }
        book.txns.imports.push(StatementImport {
            account: account.to_string(),
            file_sha256: b.file_sha256.clone(),
            from: b.from,
            to: b.to,
            rows: b.raws.len() as u32,
            opening: b.opening,
            closing: b.closing,
            documents,
        });
    }
    let _ = writeln!(s, "\n{added} new transactions ({ignored} auto-ignored), {dup} already known.");
    s.push_str(&continuity(&book, account));
    if a.dry_run {
        s.push_str("\nDry run: nothing was written.\n");
        return Ok(Outcome { text: s, ok: true });
    }
    if batches.is_empty() {
        s.push_str("Nothing to import.\n");
        return Ok(Outcome { text: s, ok: true });
    }
    write_atomic(&txns_path(&env.dir), book.txns.to_toml()?.as_bytes())?;
    let periods = batches.iter().map(|b| format!("{}..{}", b.from, b.to)).collect::<Vec<_>>().join(", ");
    let head = gitops::commit(
        &env.dir,
        &format!("bk: import {account} statements {periods}\n\n{added} new transactions ({ignored} auto-ignored), {dup} already known\n"),
    )?;
    let _ = writeln!(s, "Committed {head}.");
    let _ = write!(s, "{}", crate::ops::sync(env).map(|o| o.text).unwrap_or_else(|e| format!("WARNING: sync failed: {e}\n")));
    s.push_str("Next: `bk reconcile` to match transactions with ledger entries.\n");
    Ok(Outcome { text: s, ok: true })
}

/// Periods imported for an account, with the gaps between them and any
/// statement whose opening balance is not the previous closing balance.
pub fn continuity(book: &Book, account: &str) -> String {
    let mut imps: Vec<&StatementImport> = book.txns.imports.iter().filter(|i| i.account == account).collect();
    imps.sort_by_key(|i| i.from);
    let mut s = String::new();
    if imps.is_empty() {
        return s;
    }
    let _ = writeln!(s, "\nCoverage for {account}: {} to {} in {} import(s)", imps[0].from, imps.last().unwrap().to, imps.len());
    for w in imps.windows(2) {
        let (p, n) = (w[0], w[1]);
        let next_day = p.to.checked_add(jiff::Span::new().days(1)).unwrap_or(p.to);
        if n.from > next_day {
            let _ =
                writeln!(s, "  gap: nothing imported for {next_day}..{}", n.from.checked_sub(jiff::Span::new().days(1)).unwrap_or(n.from));
        } else if let (Some(c), Some(o)) = (p.closing, n.opening)
            && c != o
        {
            let _ = writeln!(
                s,
                "  WARNING: statement {}..{} opens at {} but the previous one closed at {}",
                n.from,
                n.to,
                o.sheet(),
                c.sheet()
            );
        }
    }
    s
}

/// Deterministic matching, in two passes.
///
/// 1. For each unlinked entry (date, id order): the unmatched transaction on
///    the same account with the same amount and the closest date within the
///    window (ties: earlier date, then id).
/// 2. For each transaction still unmatched (date, id order): the smallest
///    group of unlinked entries from one merchant, within the window, whose
///    amounts add up to the transaction (one charge paying several invoices).
pub fn propose_matches(book: &Book, account: Option<&str>) -> Vec<(String, Vec<String>)> {
    let window = book.config.tolerances.reconcile_window_days;
    let linked: BTreeSet<&str> = book.txns.txns.iter().flat_map(|t| t.expenses.iter().map(String::as_str)).collect();
    let mut used_t: BTreeSet<&str> = BTreeSet::new();
    let mut used_e: BTreeSet<&str> = BTreeSet::new();
    let mut entries: Vec<_> = book
        .all_expenses()
        .filter(|e| !linked.contains(e.id.as_str()))
        .filter_map(|e| book.config.payment_account(&e.payment).map(|a| (e, a)))
        .filter(|(_, a)| account.is_none_or(|x| x == *a))
        .collect();
    entries.sort_by(|a, b| a.0.date.cmp(&b.0.date).then(a.0.id.cmp(&b.0.id)));
    let open = |t: &Txn, acct: &str| t.status == TxnStatus::Unmatched && t.account == acct;
    let mut out = vec![];
    for (e, acct) in &entries {
        let best = book
            .txns
            .txns
            .iter()
            .filter(|t| open(t, acct) && t.amount == e.amount && !used_t.contains(t.id.as_str()))
            .map(|t| (dates::days_between(e.date, t.date).abs(), t.date, &t.id))
            .filter(|(d, _, _)| *d <= window)
            .min();
        if let Some((_, _, tid)) = best {
            used_t.insert(tid);
            used_e.insert(&e.id);
            out.push((tid.clone(), vec![e.id.clone()]));
        }
    }
    let mut txns: Vec<&Txn> = book
        .txns
        .txns
        .iter()
        .filter(|t| account.is_none_or(|a| a == t.account) && open(t, &t.account) && !used_t.contains(t.id.as_str()))
        .collect();
    txns.sort_by(|a, b| a.date.cmp(&b.date).then(a.id.cmp(&b.id)));
    for t in txns {
        let mut by_merchant: BTreeMap<&str, Vec<&crate::ledger::Expense>> = BTreeMap::new();
        for (e, acct) in &entries {
            if *acct == t.account
                && !used_e.contains(e.id.as_str())
                && e.amount.is_negative() == t.amount.is_negative()
                && dates::days_between(e.date, t.date).abs() <= window
            {
                by_merchant.entry(&e.merchant).or_default().push(e);
            }
        }
        let mut best: Option<Vec<&str>> = None;
        for cands in by_merchant.values_mut() {
            cands.sort_by_key(|e| (dates::days_between(e.date, t.date).abs(), e.id.clone()));
            cands.truncate(8);
            let n = cands.len();
            let mut found: Option<Vec<&str>> = None;
            for mask in 1u32..(1 << n) {
                let k = mask.count_ones() as usize;
                if k < 2 {
                    continue;
                }
                let pick: Vec<_> = (0..n).filter(|i| mask & (1 << i) != 0).map(|i| cands[i]).collect();
                if pick.iter().fold(Cents::ZERO, |a, e| a + e.amount) != t.amount {
                    continue;
                }
                let mut ids: Vec<&str> = pick.iter().map(|e| e.id.as_str()).collect();
                ids.sort();
                if found.as_ref().is_none_or(|f| (ids.len(), &ids) < (f.len(), f)) {
                    found = Some(ids);
                }
            }
            if let Some(f) = found
                && best.as_ref().is_none_or(|b| f.len() < b.len())
            {
                best = Some(f);
            }
        }
        if let Some(ids) = best {
            used_t.insert(&t.id);
            used_e.extend(ids.iter().copied());
            out.push((t.id.clone(), ids.iter().map(|s| s.to_string()).collect()));
        }
    }
    out
}

/// `mark_rest`: on a ledger_only account, also propose marking every
/// transaction left unmatched as personal, with this reason.
pub fn reconcile(env: &Env, account: Option<&str>, mark_rest: Option<&str>) -> Result<Outcome> {
    let book = Book::load(&env.dir)?;
    if let Some(reason) = mark_rest {
        let acct = account.context("marking the rest personal needs --account")?;
        let mode = book.config.accounts.get(acct).with_context(|| format!("unknown account {acct:?}"))?.reconcile;
        if mode != ReconcileMode::LedgerOnly {
            bail!("only ledger_only accounts may have their unmatched charges marked personal in bulk");
        }
        if reason.trim().is_empty() {
            bail!("give a reason");
        }
    }
    let matches = propose_matches(&book, account);
    let mut s = String::new();
    let matched_now: BTreeSet<&str> = matches.iter().map(|(t, _)| t.as_str()).collect();
    let linked_now: BTreeSet<&str> = matches.iter().flat_map(|(_, e)| e.iter().map(String::as_str)).collect();
    let _ = writeln!(s, "Proposed matches: {}", matches.len());
    for (t, es) in &matches {
        let tx = book.txns.txns.iter().find(|x| &x.id == t).unwrap();
        let _ = writeln!(s, "  {} {} {} {:?}", tx.account, tx.date, tx.amount.sheet(), tx.description);
        for e in es {
            let ex = book.find(e).unwrap();
            let _ = writeln!(s, "      <-> {} {} {} {}", ex.id, ex.date, ex.amount.sheet(), book.merchants.legal_name(&ex.merchant));
        }
    }
    let mut marks = vec![];
    let already: BTreeSet<&str> = book.txns.txns.iter().flat_map(|t| t.expenses.iter().map(String::as_str)).collect();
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
            .filter(|e| book.config.payment_account(&e.payment) == Some(key.as_str()) && e.amount != Cents::ZERO)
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
            if let Some(reason) = mark_rest {
                marks.push(MarkTxn { txn: t.id.clone(), status: TxnStatus::Personal, reason: reason.to_string() });
            }
        }
    }
    if !marks.is_empty() {
        let _ = writeln!(s, "\nProposed: mark the {} transactions above personal.", marks.len());
    }
    if !matches.is_empty() || !marks.is_empty() {
        let p = Proposal {
            title: Some(format!("Reconcile {}", account.unwrap_or("all accounts"))),
            link_txn: matches.iter().map(|(t, e)| LinkTxn::many(t, e)).collect(),
            mark_txn: marks,
            ..Default::default()
        };
        let path = env.dir.join("proposals").join(format!("{}-reconcile-{}.toml", dates::today(), account.unwrap_or("all")));
        write_atomic(&path, toml::to_string(&p)?.as_bytes())?;
        let _ = writeln!(s, "\nWrote {}. Add [[mark_txn]] entries for personal/ignored charges, then `bk check` it.", path.display());
    }
    Ok(Outcome { text: s, ok: true })
}
