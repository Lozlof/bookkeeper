//! Proposals: the only way the ledger changes. Written by the agent, validated
//! by `bk check`, applied by `bk commit` after the user approves.

use crate::ledger::{DocKind, Override, TxnStatus, sha256_hex, state_hash};
use crate::merchants::Template;
use crate::money::{Cents, Pct};
use anyhow::{Context, Result};
use jiff::civil::Date;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add_merchant: Vec<AddMerchant>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub update_merchant: Vec<UpdateMerchant>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add: Vec<AddOp>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub amend: Vec<AmendOp>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove: Vec<RemoveOp>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub link_txn: Vec<LinkTxn>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mark_txn: Vec<MarkTxn>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AddMerchant {
    pub key: String,
    pub legal_name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub templates: BTreeMap<String, Template>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UpdateMerchant {
    pub key: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legal_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add_aliases: Vec<String>,
    /// Inserted or replaced by name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub templates: BTreeMap<String, Template>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct DocInput {
    /// Hash (or >= 8-char prefix) of a staged document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged: Option<String>,
    /// Hash (or prefix) of a document already in the ledger (implies shared).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing: Option<String>,
    pub kind: DocKind,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AddOp {
    /// Local name so other ops in the same proposal can refer to this entry as `@label`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(with = "crate::dates::serde_date")]
    pub date: Date,
    pub merchant: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub product: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    pub amount: Cents,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub business_pct: Option<Pct>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refund_of: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_document_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overrides: Vec<Override>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub documents: Vec<DocInput>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AmendSet {
    #[serde(default, skip_serializing_if = "Option::is_none", with = "crate::dates::serde_opt_date")]
    pub date: Option<Date>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merchant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub product: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<Cents>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub business_pct: Option<Pct>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// Empty string clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refund_of: Option<String>,
    /// Empty string clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_document_reason: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AmendOp {
    pub id: String,
    pub reason: String,
    #[serde(default)]
    pub set: AmendSet,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add_documents: Vec<DocInput>,
    /// Hashes (or prefixes) of documents to detach (the files stay archived).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove_documents: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add_overrides: Vec<Override>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove_overrides: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RemoveOp {
    pub id: String,
    pub reason: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LinkTxn {
    pub txn: String,
    /// Expense id or `@label` of an add in the same proposal...
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expense: Option<String>,
    /// ...or several, when one charge pays for several entries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expenses: Vec<String>,
}

impl LinkTxn {
    pub fn one(txn: &str, expense: &str) -> LinkTxn {
        LinkTxn { txn: txn.to_string(), expense: Some(expense.to_string()), expenses: vec![] }
    }
    pub fn many(txn: &str, expenses: &[String]) -> LinkTxn {
        if expenses.len() == 1 {
            return LinkTxn::one(txn, &expenses[0]);
        }
        LinkTxn { txn: txn.to_string(), expense: None, expenses: expenses.to_vec() }
    }
    /// The linked refs, or None if not exactly one of `expense`/`expenses` is given.
    pub fn targets(&self) -> Option<Vec<String>> {
        match (&self.expense, self.expenses.is_empty()) {
            (Some(e), true) => Some(vec![e.clone()]),
            (None, false) => Some(self.expenses.clone()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MarkTxn {
    pub txn: String,
    pub status: TxnStatus,
    #[serde(default)]
    pub reason: String,
}

impl Proposal {
    pub fn parse(s: &str) -> Result<Proposal> {
        toml::from_str(s).context("parsing proposal")
    }

    pub fn is_empty(&self) -> bool {
        self.add_merchant.is_empty()
            && self.update_merchant.is_empty()
            && self.add.is_empty()
            && self.amend.is_empty()
            && self.remove.is_empty()
            && self.link_txn.is_empty()
            && self.mark_txn.is_empty()
    }
}

/// 12-hex fingerprint binding the exact proposal bytes to the current ledger state.
pub fn fingerprint(data_dir: &Path, proposal_bytes: &[u8]) -> Result<String> {
    let mut buf = proposal_bytes.to_vec();
    buf.push(0);
    buf.extend_from_slice(state_hash(data_dir)?.as_bytes());
    Ok(sha256_hex(&buf)[..12].to_string())
}
