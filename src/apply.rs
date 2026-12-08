//! Apply a proposal to a book in memory (pure: no files are touched).

use crate::checks::Finding;
use crate::ledger::{Amendment, Book, DocKind, DocLink, Expense, Ledger, TxnStatus, format_id};
use crate::merchants::{Merchant, parse_color, slugify, validate_key};
use crate::proposal::{AddOp, DocInput, Proposal};
use crate::staging::{Staged, resolve_prefix};
use jiff::civil::Date;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

pub struct Ctx<'a> {
    pub today: Date,
    pub staged: &'a BTreeMap<String, Staged>,
}

/// A staged file that will be archived under `key` on commit.
#[derive(Debug, Clone, PartialEq)]
pub struct NewDoc {
    pub sha256: String,
    pub key: String,
    pub src: PathBuf,
}

#[derive(Debug)]
pub struct Applied {
    pub book: Book,
    pub findings: Vec<Finding>,
    pub added: Vec<String>,
    pub amended: Vec<(String, String)>,
    pub removed: Vec<(Expense, String)>,
    pub new_docs: Vec<NewDoc>,
    pub touched: BTreeSet<String>,
    pub merchant_changes: Vec<String>,
    pub txn_changes: Vec<String>,
}

struct DocAlloc<'a> {
    ctx: &'a Ctx<'a>,
    existing: BTreeMap<String, DocLink>,
    used_keys: BTreeSet<String>,
    new: BTreeMap<String, NewDoc>,
}

impl<'a> DocAlloc<'a> {
    fn resolve(&mut self, input: &DocInput, e: &Expense, findings: &mut Vec<Finding>, who: &str) -> Option<DocLink> {
        let shared = input.shared;
        match (&input.staged, &input.existing) {
            (Some(p), None) => {
                let mut cands: Vec<String> = self.ctx.staged.keys().cloned().collect();
                cands.extend(self.existing.keys().cloned());
                let sha = match resolve_prefix(p, &cands) {
                    Ok(Some(s)) => s,
                    Ok(None) => {
                        findings.push(Finding::error("STAGED_NOT_FOUND", Some(who), format!("no staged document {p}")));
                        return None;
                    }
                    Err(err) => {
                        findings.push(Finding::error("STAGED_NOT_FOUND", Some(who), err.to_string()));
                        return None;
                    }
                };
                if let Some(link) = self.existing.get(&sha) {
                    return Some(DocLink { kind: input.kind, shared, ..link.clone() });
                }
                if let Some(nd) = self.new.get(&sha) {
                    let original = self.ctx.staged.get(&sha).map(|s| s.meta.original_name.clone()).unwrap_or_default();
                    return Some(DocLink { sha256: sha, kind: input.kind, key: nd.key.clone(), original_name: original, shared });
                }
                let staged = self.ctx.staged.get(&sha)?;
                let key = self.alloc_key(e, input.kind);
                self.new.insert(sha.clone(), NewDoc { sha256: sha.clone(), key: key.clone(), src: staged.pdf.clone() });
                Some(DocLink { sha256: sha, kind: input.kind, key, original_name: staged.meta.original_name.clone(), shared })
            }
            (None, Some(p)) => match resolve_prefix(p, self.existing.keys()) {
                Ok(Some(sha)) => {
                    let link = &self.existing[&sha];
                    Some(DocLink { kind: input.kind, shared: true, ..link.clone() })
                }
                Ok(None) => {
                    findings.push(Finding::error("STAGED_NOT_FOUND", Some(who), format!("no document {p} in the ledger")));
                    None
                }
                Err(err) => {
                    findings.push(Finding::error("STAGED_NOT_FOUND", Some(who), err.to_string()));
                    None
                }
            },
            _ => {
                findings.push(Finding::error("BAD_DOC_INPUT", Some(who), "give exactly one of `staged` or `existing`"));
                None
            }
        }
    }

    fn alloc_key(&mut self, e: &Expense, kind: DocKind) -> String {
        let r = if e.doc_ref.trim().is_empty() { "noref".to_string() } else { slugify(&e.doc_ref) };
        let base = format!("docs/{}/{}/{}_{}_{}_{}", e.date.year(), slugify(&e.merchant), e.date, e.amount.plain(), r, kind.as_str());
        let mut key = format!("{base}.pdf");
        let mut n = 2;
        while self.used_keys.contains(&key) {
            key = format!("{base}-{n}.pdf");
            n += 1;
        }
        self.used_keys.insert(key.clone());
        key
    }
}

fn fill_add(book: &Book, op: &AddOp, who: &str, findings: &mut Vec<Finding>) -> Option<Expense> {
    let tpl = match (&op.template, book.merchants.get(&op.merchant)) {
        (Some(t), Some(m)) => match m.templates.get(t) {
            Some(tp) => Some(tp.clone()),
            None => {
                findings.push(Finding::error("UNKNOWN_TEMPLATE", Some(who), format!("merchant {} has no template {t:?}", op.merchant)));
                return None;
            }
        },
        (Some(_), None) | (None, None) if book.merchants.get(&op.merchant).is_none() => {
            findings.push(Finding::error(
                "UNKNOWN_MERCHANT",
                Some(who),
                format!("merchant {:?} is not in merchants.toml (add it with [[add_merchant]])", op.merchant),
            ));
            return None;
        }
        _ => None,
    };
    let pick = |v: &Option<String>, t: Option<&String>, field: &str, findings: &mut Vec<Finding>| -> Option<String> {
        match v.clone().or_else(|| t.cloned()) {
            Some(s) => Some(s),
            None => {
                findings.push(Finding::error("EMPTY_FIELD", Some(who), format!("{field} is required (or use a template)")));
                None
            }
        }
    };
    let product = pick(&op.product, tpl.as_ref().map(|t| &t.product), "product", findings);
    let description = pick(&op.description, tpl.as_ref().map(|t| &t.description), "description", findings);
    let category = pick(&op.category, tpl.as_ref().map(|t| &t.category), "category", findings);
    let payment = pick(&op.payment, tpl.as_ref().map(|t| &t.payment), "payment", findings);
    let pct = op.business_pct.or(tpl.as_ref().map(|t| t.business_pct));
    if pct.is_none() {
        findings.push(Finding::error("EMPTY_FIELD", Some(who), "business_pct is required (or use a template)"));
    }
    Some(Expense {
        id: String::new(),
        date: op.date,
        merchant: op.merchant.clone(),
        template: op.template.clone(),
        product: product?,
        description: description?,
        category: category?,
        amount: op.amount,
        business_pct: pct?,
        payment: payment?,
        doc_ref: op.doc_ref.clone().unwrap_or_default(),
        notes: op.notes.clone().or(tpl.as_ref().map(|t| t.notes.clone())).unwrap_or_default(),
        refund_of: None,
        no_document_reason: op.no_document_reason.clone().filter(|s| !s.trim().is_empty()),
        overrides: op.overrides.clone(),
        documents: vec![],
        amendments: vec![],
    })
}

pub fn apply(book: &Book, p: &Proposal, ctx: &Ctx) -> Applied {
    let mut b = book.clone();
    let mut findings = vec![];
    let mut touched = BTreeSet::new();
    let mut merchant_changes = vec![];
    let mut txn_changes = vec![];

    // Merchants
    for m in &p.add_merchant {
        if let Err(e) = validate_key(&m.key) {
            findings.push(Finding::error("BAD_MERCHANT", Some(&m.key), e.to_string()));
            continue;
        }
        if b.merchants.0.contains_key(&m.key) {
            findings.push(Finding::error("BAD_MERCHANT", Some(&m.key), "merchant already exists (use [[update_merchant]])"));
            continue;
        }
        if let Some(c) = &m.color
            && parse_color(c).is_err()
        {
            findings.push(Finding::error("BAD_MERCHANT", Some(&m.key), format!("bad colour {c:?}")));
        }
        findings.push(Finding::warn("NEW_MERCHANT", Some(&m.key), format!("adds merchant {:?}", m.legal_name)));
        b.merchants.0.insert(
            m.key.clone(),
            Merchant {
                legal_name: m.legal_name.clone(),
                aliases: m.aliases.clone(),
                color: m.color.clone(),
                templates: m.templates.clone(),
            },
        );
        merchant_changes.push(format!("add merchant {} ({})", m.key, m.legal_name));
    }
    for u in &p.update_merchant {
        if u.reason.trim().is_empty() {
            findings.push(Finding::error("AMEND_NO_REASON", Some(&u.key), "update_merchant needs a reason"));
        }
        let Some(m) = b.merchants.0.get_mut(&u.key) else {
            findings.push(Finding::error("UNKNOWN_MERCHANT", Some(&u.key), "no such merchant"));
            continue;
        };
        if let Some(n) = &u.legal_name {
            m.legal_name = n.clone();
        }
        if let Some(c) = &u.color {
            if parse_color(c).is_err() {
                findings.push(Finding::error("BAD_MERCHANT", Some(&u.key), format!("bad colour {c:?}")));
            }
            m.color = Some(c.clone());
        }
        for a in &u.add_aliases {
            if !m.aliases.contains(a) {
                m.aliases.push(a.clone());
            }
        }
        for (k, t) in &u.templates {
            m.templates.insert(k.clone(), t.clone());
        }
        merchant_changes.push(format!("update merchant {}: {}", u.key, u.reason));
    }
    for (key, m) in &b.merchants.0 {
        for (tn, t) in &m.templates {
            if !b.config.categories.contains_key(&t.category) {
                findings.push(Finding::error("UNKNOWN_CATEGORY", Some(key), format!("template {tn}: category {:?}", t.category)));
            }
            if !b.config.payments.contains_key(&t.payment) {
                findings.push(Finding::error("UNKNOWN_PAYMENT", Some(key), format!("template {tn}: payment {:?}", t.payment)));
            }
        }
    }

    let existing = b.doc_index();
    let used_keys: BTreeSet<String> = existing.values().map(|d| d.key.clone()).collect();
    let mut alloc = DocAlloc { ctx, existing, used_keys, new: BTreeMap::new() };

    // Removals
    let mut removed = vec![];
    for r in &p.remove {
        if r.reason.trim().is_empty() {
            findings.push(Finding::error("AMEND_NO_REASON", Some(&r.id), "remove needs a reason"));
            continue;
        }
        let Some(year) = crate::ledger::id_year(&r.id) else {
            findings.push(Finding::error("UNKNOWN_ID", Some(&r.id), "bad id"));
            continue;
        };
        let Some(l) = b.ledgers.get_mut(&year) else {
            findings.push(Finding::error("UNKNOWN_ID", Some(&r.id), "no such entry"));
            continue;
        };
        match l.expenses.iter().position(|e| e.id == r.id) {
            Some(i) => {
                let e = l.expenses.remove(i);
                for t in b.txns.txns.iter_mut().filter(|t| t.expenses.contains(&r.id)) {
                    t.status = TxnStatus::Unmatched;
                    t.expenses.clear();
                    txn_changes.push(format!("{} unmatched (entry {} removed)", t.id, r.id));
                }
                removed.push((e, r.reason.clone()));
            }
            None => findings.push(Finding::error("UNKNOWN_ID", Some(&r.id), "no such entry")),
        }
    }

    // Amendments
    let mut amended = vec![];
    for a in &p.amend {
        let who = a.id.as_str();
        if a.reason.trim().is_empty() {
            findings.push(Finding::error("AMEND_NO_REASON", Some(who), "amend needs a reason"));
            continue;
        }
        let year = crate::ledger::id_year(who).unwrap_or(0);
        let Some(pos) = b.ledgers.get(&year).and_then(|l| l.expenses.iter().position(|e| e.id == a.id)) else {
            findings.push(Finding::error("UNKNOWN_ID", Some(who), "no such entry"));
            continue;
        };
        let mut e = b.ledgers[&year].expenses[pos].clone();
        let mut fields = vec![];
        let s = &a.set;
        macro_rules! set {
            ($f:ident) => {
                if let Some(v) = &s.$f {
                    if e.$f != *v {
                        e.$f = v.clone();
                        fields.push(stringify!($f).to_string());
                    }
                }
            };
        }
        set!(date);
        set!(merchant);
        set!(product);
        set!(description);
        set!(category);
        set!(amount);
        set!(business_pct);
        set!(payment);
        set!(doc_ref);
        set!(notes);
        if let Some(t) = &s.template {
            e.template = if t.is_empty() { None } else { Some(t.clone()) };
            fields.push("template".into());
        }
        if let Some(r) = &s.refund_of {
            e.refund_of = if r.is_empty() { None } else { Some(r.clone()) };
            fields.push("refund_of".into());
        }
        if let Some(r) = &s.no_document_reason {
            e.no_document_reason = if r.trim().is_empty() { None } else { Some(r.clone()) };
            fields.push("no_document_reason".into());
        }
        if e.date.year() != year {
            findings.push(Finding::error(
                "YEAR_MISMATCH",
                Some(who),
                "an amendment cannot move an entry to another year; remove and re-add it",
            ));
            continue;
        }
        for p in &a.remove_documents {
            let shas: Vec<String> = e.documents.iter().map(|d| d.sha256.clone()).collect();
            match resolve_prefix(p, &shas) {
                Ok(Some(sha)) => {
                    e.documents.retain(|d| d.sha256 != sha);
                    fields.push(format!("documents(-{})", &sha[..8]));
                }
                _ => findings.push(Finding::error("STAGED_NOT_FOUND", Some(who), format!("entry has no document {p}"))),
            }
        }
        for d in &a.add_documents {
            if let Some(link) = alloc.resolve(d, &e, &mut findings, who) {
                fields.push(format!("documents(+{})", &link.sha256[..8]));
                e.documents.push(link);
            }
        }
        for c in &a.remove_overrides {
            e.overrides.retain(|o| &o.check != c);
            fields.push(format!("overrides(-{c})"));
        }
        for o in &a.add_overrides {
            e.overrides.retain(|x| x.check != o.check);
            e.overrides.push(o.clone());
            fields.push(format!("overrides(+{})", o.check));
        }
        if fields.is_empty() {
            findings.push(Finding::warn("NO_CHANGE", Some(who), "amendment changes nothing"));
            continue;
        }
        e.amendments.push(Amendment { date: ctx.today, fields: fields.clone(), reason: a.reason.clone() });
        b.ledgers.get_mut(&year).unwrap().expenses[pos] = e;
        touched.insert(a.id.clone());
        amended.push((a.id.clone(), format!("{} ({})", fields.join(", "), a.reason)));
    }

    // Additions: ids are assigned in (date, proposal order) order.
    let mut order: Vec<usize> = (0..p.add.len()).collect();
    order.sort_by_key(|&i| (p.add[i].date, i));
    let mut labels: BTreeMap<String, String> = BTreeMap::new();
    let mut pending: Vec<(usize, Expense)> = vec![];
    for i in order {
        let op = &p.add[i];
        let who = op.label.clone().map(|l| format!("@{l}")).unwrap_or_else(|| format!("add#{}", i + 1));
        let Some(mut e) = fill_add(&b, op, &who, &mut findings) else { continue };
        let year = e.date.year();
        let l = b.ledgers.entry(year).or_insert_with(|| Ledger::new(year));
        e.id = format_id(year, l.next_id);
        l.next_id += 1;
        if let Some(lbl) = &op.label
            && labels.insert(lbl.clone(), e.id.clone()).is_some()
        {
            findings.push(Finding::error("DUP_LABEL", Some(&who), "label used twice"));
        }
        for d in &op.documents {
            if let Some(link) = alloc.resolve(d, &e, &mut findings, &who) {
                e.documents.push(link);
            }
        }
        pending.push((i, e));
    }
    let resolve_ref = |r: &str, labels: &BTreeMap<String, String>| -> Option<String> {
        match r.strip_prefix('@') {
            Some(l) => labels.get(l).cloned(),
            None => Some(r.to_string()),
        }
    };
    let mut added = vec![];
    for (i, mut e) in pending {
        if let Some(r) = &p.add[i].refund_of {
            match resolve_ref(r, &labels) {
                Some(id) => e.refund_of = Some(id),
                None => findings.push(Finding::error("REFUND_TARGET", Some(&e.id), format!("unknown label {r}"))),
            }
        }
        touched.insert(e.id.clone());
        added.push(e.id.clone());
        b.ledgers.get_mut(&e.date.year()).unwrap().expenses.push(e);
    }
    for l in b.ledgers.values_mut() {
        l.sort();
    }

    // Transactions
    for lt in &p.link_txn {
        let Some(refs) = lt.targets() else {
            findings.push(Finding::error("RECON_BAD_LINK", None, format!("{}: give exactly one of `expense` or `expenses`", lt.txn)));
            continue;
        };
        let mut eids = vec![];
        for r in &refs {
            match resolve_ref(r, &labels) {
                Some(id) if !eids.contains(&id) => eids.push(id),
                Some(id) => findings.push(Finding::error("RECON_BAD_LINK", Some(&id), format!("{}: listed twice", lt.txn))),
                None => findings.push(Finding::error("RECON_BAD_LINK", None, format!("unknown label {r}"))),
            }
        }
        if eids.len() != refs.len() {
            continue;
        }
        match b.txns.txns.iter_mut().find(|t| t.id == lt.txn) {
            None => findings.push(Finding::error("UNKNOWN_TXN", None, format!("no transaction {}", lt.txn))),
            Some(t) => {
                t.status = TxnStatus::Matched;
                t.expenses = eids.clone();
                t.reason = None;
                touched.extend(eids.iter().cloned());
                txn_changes.push(format!("{} matched to {}", lt.txn, eids.join(" + ")));
            }
        }
    }
    for mt in &p.mark_txn {
        if mt.status == TxnStatus::Matched {
            findings.push(Finding::error("BAD_TXN_STATUS", None, format!("{}: use [[link_txn]] to match", mt.txn)));
            continue;
        }
        if mt.status != TxnStatus::Unmatched && mt.reason.trim().is_empty() {
            findings.push(Finding::error("RECON_NO_REASON", None, format!("{}: marking needs a reason", mt.txn)));
            continue;
        }
        match b.txns.txns.iter_mut().find(|t| t.id == mt.txn) {
            None => findings.push(Finding::error("UNKNOWN_TXN", None, format!("no transaction {}", mt.txn))),
            Some(t) => {
                t.status = mt.status;
                t.expenses.clear();
                t.reason = if mt.reason.trim().is_empty() { None } else { Some(mt.reason.clone()) };
                txn_changes.push(format!("{} marked {:?}: {}", mt.txn, mt.status, mt.reason));
            }
        }
    }

    if p.is_empty() {
        findings.push(Finding::error("EMPTY_PROPOSAL", None, "the proposal contains no operations"));
    }

    let new_docs = alloc.new.into_values().collect();
    Applied { book: b, findings, added, amended, removed, new_docs, touched, merchant_changes, txn_changes }
}
