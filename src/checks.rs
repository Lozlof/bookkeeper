//! Deterministic checks. Each finding has a stable code so the agent and the
//! user can refer to it, and so overrides can name exactly what they waive.

use crate::export;
use crate::grounding::{foreign_currency, has_amount, has_date, has_doc_ref, norm_ref};
use crate::ledger::{Book, Expense, TxnStatus, id_year, sha256_hex};
use crate::money::Cents;
use crate::staging::{Staged, text_for};
use jiff::civil::Date;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

impl Severity {
    pub fn letter(self) -> &'static str {
        match self {
            Severity::Error => "E",
            Severity::Warning => "W",
            Severity::Info => "I",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Finding {
    pub severity: Severity,
    pub entry: Option<String>,
    pub code: String,
    pub msg: String,
}

impl Finding {
    pub fn new(severity: Severity, code: &str, entry: Option<&str>, msg: impl Into<String>) -> Finding {
        Finding { severity, code: code.to_string(), entry: entry.map(|s| s.to_string()), msg: msg.into() }
    }
    pub fn error(code: &str, entry: Option<&str>, msg: impl Into<String>) -> Finding {
        Finding::new(Severity::Error, code, entry, msg)
    }
    pub fn warn(code: &str, entry: Option<&str>, msg: impl Into<String>) -> Finding {
        Finding::new(Severity::Warning, code, entry, msg)
    }
    pub fn info(code: &str, entry: Option<&str>, msg: impl Into<String>) -> Finding {
        Finding::new(Severity::Info, code, entry, msg)
    }
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.entry {
            Some(e) => write!(f, "{} {} {}: {}", self.severity.letter(), self.code, e, self.msg),
            None => write!(f, "{} {}: {}", self.severity.letter(), self.code, self.msg),
        }
    }
}

/// Codes that an entry may waive with `overrides = [{ check, reason }]`.
pub const OVERRIDABLE: [&str; 6] = ["GROUND_AMOUNT", "GROUND_DOCREF", "GROUND_DATE", "NON_USD", "DUP_DOCREF", "REFUND_TARGET"];

pub fn count(fs: &[Finding], s: Severity) -> usize {
    fs.iter().filter(|f| f.severity == s).count()
}

/// Finds document files and their text: staged copies first, then the archive.
pub struct Docs<'a> {
    pub dir: &'a Path,
    pub staged: &'a BTreeMap<String, Staged>,
    hashes: RefCell<HashMap<PathBuf, Option<String>>>,
    texts: RefCell<HashMap<String, Option<String>>>,
}

impl<'a> Docs<'a> {
    pub fn new(dir: &'a Path, staged: &'a BTreeMap<String, Staged>) -> Docs<'a> {
        Docs { dir, staged, hashes: RefCell::new(HashMap::new()), texts: RefCell::new(HashMap::new()) }
    }

    pub fn path(&self, sha: &str, key: &str) -> PathBuf {
        let archived = self.dir.join(key);
        if !archived.exists()
            && let Some(s) = self.staged.get(sha)
        {
            return s.pdf.clone();
        }
        archived
    }

    pub fn file_sha(&self, p: &Path) -> Option<String> {
        if let Some(h) = self.hashes.borrow().get(p) {
            return h.clone();
        }
        let h = std::fs::read(p).ok().map(|b| sha256_hex(&b));
        self.hashes.borrow_mut().insert(p.to_path_buf(), h.clone());
        h
    }

    pub fn text(&self, sha: &str, key: &str) -> Option<String> {
        if let Some(t) = self.texts.borrow().get(sha) {
            return t.clone();
        }
        let p = self.path(sha, key);
        let t = if p.exists() { text_for(self.dir, sha, &p).ok() } else { None };
        self.texts.borrow_mut().insert(sha.to_string(), t.clone());
        t
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Validating a proposal: reconciliation gaps are warnings.
    Check,
    /// Full audit: reconciliation gaps are errors.
    Verify,
}

pub struct Opts<'a> {
    pub mode: Mode,
    pub today: Date,
    /// Entries touched by the proposal; per-entry warnings are limited to these.
    pub focus: Option<&'a BTreeSet<String>>,
}

fn push(out: &mut Vec<Finding>, e: &Expense, f: Finding) {
    if f.severity == Severity::Error
        && OVERRIDABLE.contains(&f.code.as_str())
        && let Some(o) = e.overridden(&f.code)
    {
        out.push(Finding::info("OVERRIDE_USED", f.entry.as_deref(), format!("{} waived ({}): {}", f.code, o.reason, f.msg)));
        return;
    }
    out.push(f);
}

pub fn run(book: &Book, docs: &Docs, opts: &Opts) -> Vec<Finding> {
    let mut out = vec![];
    let in_focus = |id: &str| opts.focus.is_none_or(|f| f.contains(id));

    let mut ids: BTreeMap<&str, u32> = BTreeMap::new();
    let mut sha_refs: BTreeMap<&str, Vec<(&str, bool)>> = BTreeMap::new();
    let mut docref_refs: BTreeMap<(String, String), Vec<&Expense>> = BTreeMap::new();
    let mut refunds: BTreeMap<&str, Cents> = BTreeMap::new();

    for (year, l) in &book.ledgers {
        if l.year != *year {
            out.push(Finding::error("YEAR_MISMATCH", None, format!("ledger file {year} declares year {}", l.year)));
        }
        let max_seq = l.expenses.iter().filter_map(|e| e.id.split_once('-').and_then(|(_, n)| n.parse::<u32>().ok())).max().unwrap_or(0);
        if l.next_id <= max_seq {
            out.push(Finding::error("DUP_ID", None, format!("ledger {year}: next_id {} would reuse an existing id", l.next_id)));
        }
        for e in &l.expenses {
            let id = e.id.as_str();
            *ids.entry(id).or_default() += 1;
            let eid = Some(id);
            if id_year(id) != Some(*year) || e.date.year() != *year {
                push(&mut out, e, Finding::error("YEAR_MISMATCH", eid, format!("dated {} but stored in the {year} ledger", e.date)));
            }
            if e.date > opts.today {
                out.push(Finding::error("FUTURE_DATE", eid, format!("date {} is after today ({})", e.date, opts.today)));
            }
            if !book.config.categories.contains_key(&e.category) {
                out.push(Finding::error("UNKNOWN_CATEGORY", eid, format!("category {:?} is not in config.toml", e.category)));
            }
            if !book.config.payments.contains_key(&e.payment) {
                out.push(Finding::error("UNKNOWN_PAYMENT", eid, format!("payment {:?} is not in config.toml", e.payment)));
            }
            let merchant = book.merchants.get(&e.merchant);
            if merchant.is_none() {
                out.push(Finding::error("UNKNOWN_MERCHANT", eid, format!("merchant {:?} is not in merchants.toml", e.merchant)));
            }
            for (field, v) in [("product", &e.product), ("description", &e.description)] {
                if v.trim().is_empty() {
                    out.push(Finding::error("EMPTY_FIELD", eid, format!("{field} is empty")));
                }
            }
            if e.amount == Cents::ZERO {
                out.push(Finding::warn("ZERO_AMOUNT", eid, "amount is zero"));
            }
            if let Some(t) = &e.template {
                match merchant.and_then(|m| m.templates.get(t)) {
                    None => {
                        out.push(Finding::error("UNKNOWN_TEMPLATE", eid, format!("template {t:?} not found for merchant {}", e.merchant)))
                    }
                    Some(tp) if in_focus(id) => {
                        if let Some(x) = tp.expected_amount
                            && x != e.amount
                            && !e.amount.is_negative()
                        {
                            out.push(Finding::warn(
                                "AMOUNT_UNEXPECTED",
                                eid,
                                format!("amount {} differs from the usual {} for {t}", e.amount.sheet(), x.sheet()),
                            ));
                        }
                        if tp.business_pct != e.business_pct {
                            out.push(Finding::warn(
                                "PCT_DIFFERS_FROM_TEMPLATE",
                                eid,
                                format!("business use {} differs from the template's {}", e.business_pct.sheet(), tp.business_pct.sheet()),
                            ));
                        }
                    }
                    _ => {}
                }
            }

            // Documents
            if e.documents.is_empty() {
                match &e.no_document_reason {
                    Some(r) if !r.trim().is_empty() => out.push(Finding::info("NO_DOC_ENTRY", eid, format!("no document: {r}"))),
                    _ => out.push(Finding::error("NO_DOC_REASON", eid, "no documents and no `no_document_reason`")),
                }
            }
            for d in &e.documents {
                sha_refs.entry(d.sha256.as_str()).or_default().push((id, d.shared));
                let p = docs.path(&d.sha256, &d.key);
                if !p.exists() {
                    out.push(Finding::error("DOC_MISSING_LOCAL", eid, format!("{} not found locally", d.key)));
                } else if docs.file_sha(&p).as_deref() != Some(d.sha256.as_str()) {
                    out.push(Finding::error("DOC_HASH_MISMATCH", eid, format!("{} does not match its recorded sha256", d.key)));
                }
            }
            if !e.doc_ref.trim().is_empty() {
                docref_refs.entry((e.merchant.clone(), norm_ref(&e.doc_ref))).or_default().push(e);
            }

            // Grounding
            if !e.documents.is_empty() {
                let texts: Vec<String> = e.documents.iter().filter_map(|d| docs.text(&d.sha256, &d.key)).collect();
                if !texts.is_empty() {
                    if !texts.iter().any(|t| has_amount(t, e.amount)) {
                        push(
                            &mut out,
                            e,
                            Finding::error("GROUND_AMOUNT", eid, format!("amount {} not found in any document", e.amount.plain_abs())),
                        );
                    }
                    if !e.doc_ref.trim().is_empty() && !texts.iter().any(|t| has_doc_ref(t, &e.doc_ref)) {
                        push(
                            &mut out,
                            e,
                            Finding::error("GROUND_DOCREF", eid, format!("reference {:?} not found in any document", e.doc_ref)),
                        );
                    }
                    if !texts.iter().any(|t| has_date(t, e.date)) {
                        push(&mut out, e, Finding::error("GROUND_DATE", eid, format!("date {} not found in any document", e.date)));
                    }
                    if let Some(c) = texts.iter().find_map(|t| foreign_currency(t)) {
                        push(&mut out, e, Finding::error("NON_USD", eid, format!("document shows {c} and no USD amount")));
                    }
                }
            }

            // Refunds
            if let Some(r) = &e.refund_of {
                match book.find(r) {
                    None => push(&mut out, e, Finding::error("REFUND_TARGET", eid, format!("refund_of {r} does not exist"))),
                    Some(t) if t.merchant != e.merchant => {
                        push(&mut out, e, Finding::error("REFUND_TARGET", eid, format!("refund_of {r} is a different merchant")))
                    }
                    Some(_) if !e.amount.is_negative() => {
                        out.push(Finding::error("REFUND_TARGET", eid, "a refund must have a negative amount"))
                    }
                    Some(_) => *refunds.entry(r.as_str()).or_default() += e.amount.abs(),
                }
            } else if e.amount.is_negative() && in_focus(id) {
                out.push(Finding::warn("REFUND_UNLINKED", eid, "negative amount without refund_of"));
            }

            if in_focus(id) || opts.mode == Mode::Verify {
                for o in &e.overrides {
                    if !OVERRIDABLE.contains(&o.check.as_str()) {
                        out.push(Finding::error("BAD_OVERRIDE", eid, format!("{} cannot be overridden", o.check)));
                    } else if o.reason.trim().is_empty() {
                        out.push(Finding::error("BAD_OVERRIDE", eid, format!("override of {} needs a reason", o.check)));
                    }
                }
            }
        }
    }

    for (id, n) in ids {
        if n > 1 {
            out.push(Finding::error("DUP_ID", Some(id), format!("id used {n} times")));
        }
    }
    for (sha, refs) in sha_refs {
        let distinct: BTreeSet<&str> = refs.iter().map(|r| r.0).collect();
        if distinct.len() > 1 && !refs.iter().all(|r| r.1) {
            let list = distinct.into_iter().collect::<Vec<_>>().join(", ");
            out.push(Finding::error(
                "DUP_DOC",
                None,
                format!("document {} is attached to {list}; mark every reference `shared = true` if intended", &sha[..12]),
            ));
        }
    }
    for ((_m, r), es) in docref_refs {
        if es.len() < 2 {
            continue;
        }
        for (i, a) in es.iter().enumerate() {
            for b in &es[i + 1..] {
                let related = a.refund_of.as_deref() == Some(b.id.as_str())
                    || b.refund_of.as_deref() == Some(a.id.as_str())
                    || a.documents.iter().any(|d| d.shared && b.documents.iter().any(|x| x.sha256 == d.sha256));
                if !related {
                    push(&mut out, b, Finding::error("DUP_DOCREF", Some(&b.id), format!("reference {r} is also used by {}", a.id)));
                }
            }
        }
    }
    for (target, refunded) in refunds {
        if let Some(t) = book.find(target)
            && refunded > t.amount
        {
            out.push(Finding::error(
                "REFUND_EXCEEDS",
                Some(target),
                format!("refunds {} exceed the charge {}", refunded.sheet(), t.amount.sheet()),
            ));
        }
    }

    // Totals, computed three independent ways.
    for &year in book.ledgers.keys() {
        let l = &book.ledgers[&year];
        let rows = export::rows(book, year);
        let s = export::summary(book, year);
        let last = rows.last().map(|r| (r.total, r.total_deductible)).unwrap_or_default();
        let direct = (l.total(), l.total_deductible());
        let by_cat: (Cents, Cents) = (s.by_category.values().map(|b| b.total).sum(), s.by_category.values().map(|b| b.deductible).sum());
        if last != direct || by_cat != direct || s.total.count as usize != l.expenses.len() {
            out.push(Finding::error(
                "TOTALS",
                None,
                format!("{year}: totals disagree (rows {last:?}, ledger {direct:?}, categories {by_cat:?})"),
            ));
        }
    }

    out.extend(reconciliation(book, opts));
    out.sort();
    out.dedup();
    out
}

fn reconciliation(book: &Book, opts: &Opts) -> Vec<Finding> {
    let mut out = vec![];
    let sev = if opts.mode == Mode::Verify { crate::checks::Severity::Error } else { crate::checks::Severity::Warning };
    let window = book.config.tolerances.reconcile_window_days;
    let mut linked: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for t in &book.txns.txns {
        if !book.config.accounts.contains_key(&t.account) {
            out.push(Finding::error("UNKNOWN_ACCOUNT", None, format!("transaction {} has unknown account {}", t.id, t.account)));
            continue;
        }
        match t.status {
            TxnStatus::Matched => {
                if t.expenses.is_empty() {
                    out.push(Finding::error("RECON_BAD_LINK", None, format!("transaction {} is matched to nothing", t.id)));
                    continue;
                }
                let mut sum = Cents::ZERO;
                let mut complete = true;
                for eid in &t.expenses {
                    linked.entry(eid).or_default().push(&t.id);
                    let Some(e) = book.find(eid) else {
                        out.push(Finding::error(
                            "RECON_BAD_LINK",
                            Some(eid),
                            format!("transaction {} is matched to a missing entry", t.id),
                        ));
                        complete = false;
                        continue;
                    };
                    sum += e.amount;
                    if book.config.payment_account(&e.payment) != Some(t.account.as_str()) {
                        out.push(Finding::error(
                            "RECON_BAD_LINK",
                            Some(eid),
                            format!("transaction {} is on {}, but the entry was paid with {}", t.id, t.account, e.payment),
                        ));
                    }
                    if crate::dates::days_between(e.date, t.date).abs() > window {
                        out.push(Finding::warn(
                            "RECON_DATE_GAP",
                            Some(eid),
                            format!("transaction {} posted {} vs entry {}", t.id, t.date, e.date),
                        ));
                    }
                }
                if complete && sum != t.amount {
                    let what = if t.expenses.len() == 1 {
                        "the entry is".to_string()
                    } else {
                        format!("its {} entries add up to", t.expenses.len())
                    };
                    out.push(Finding::error(
                        "RECON_BAD_LINK",
                        Some(&t.expenses[0]),
                        format!("transaction {} is {} but {what} {}", t.id, t.amount.sheet(), sum.sheet()),
                    ));
                }
            }
            TxnStatus::Personal | TxnStatus::Ignored => {
                if t.reason.as_deref().is_none_or(|r| r.trim().is_empty()) {
                    out.push(Finding::error(
                        "RECON_NO_REASON",
                        None,
                        format!("transaction {} marked {:?} without a reason", t.id, t.status),
                    ));
                }
            }
            TxnStatus::Unmatched => {
                let strict = book.config.accounts.get(&t.account).is_some_and(|a| a.reconcile == crate::config::ReconcileMode::Strict);
                if strict && t.amount != Cents::ZERO {
                    let what = if t.amount > Cents::ZERO { "has no entry" } else { "is a credit with no refund entry (or mark it)" };
                    out.push(Finding::new(
                        sev,
                        "RECON_UNMATCHED_TXN",
                        None,
                        format!("{} {} {:?} {what}", t.id, t.amount.sheet(), t.description),
                    ));
                }
            }
        }
    }
    for (eid, ts) in &linked {
        if ts.len() > 1 {
            out.push(Finding::error("RECON_DOUBLE_LINK", Some(eid), format!("matched by several transactions: {}", ts.join(", "))));
        }
    }
    for e in book.all_expenses() {
        let Some(acct) = book.config.payment_account(&e.payment) else { continue };
        let mode = book.config.accounts.get(acct).map(|a| a.reconcile);
        if mode == Some(crate::config::ReconcileMode::None) || e.amount == Cents::ZERO {
            continue;
        }
        let covered = book.txns.coverage(acct).iter().any(|(a, b)| e.date >= *a && e.date <= *b);
        if covered && !linked.contains_key(e.id.as_str()) {
            out.push(Finding::new(
                sev,
                "RECON_UNMATCHED_EXPENSE",
                Some(&e.id),
                format!("no {acct} transaction matched (statement covers {})", e.date),
            ));
        }
    }
    out
}
