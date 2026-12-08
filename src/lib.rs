//! bookkeeper: agent-driven, deterministic expense bookkeeping.
//!
//! The ledger (plain TOML in a private git repo) is the source of truth.
//! Documents are fingerprinted and stored in an object store with a
//! retention lock. Spreadsheets are generated, never edited.

pub mod apply;
pub mod checks;
pub mod config;
pub mod dates;
pub mod export;
pub mod gaps;
pub mod gitops;
pub mod grounding;
pub mod ledger;
pub mod legacy;
pub mod merchants;
pub mod money;
pub mod ops;
pub mod proposal;
pub mod render;
pub mod staging;
pub mod statement_pdf;
pub mod statements;
pub mod store;
