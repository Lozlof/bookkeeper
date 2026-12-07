# bookkeeper

`bk` is a small, deterministic expense-bookkeeping CLI built for one small business, run by an AI agent (Claude) on the owner's behalf.

- The owner hands over invoices and receipts as PDFs.
- The agent reads them and writes a **proposal**.
- `bk check` validates it against the documents and shows the resulting rows and totals.
- After the owner approves, `bk commit` files the documents and updates the ledger.

Specifically, `bk commit`:
- archives the documents (write-once, content-addressed, mirrored to a locked Cloudflare R2 prefix);
- updates a plain-TOML ledger in a private git repo;
- regenerates CSV/XLSX exports.

Main properties:
- **Grounded entries.** Every amount, date and reference must appear in the attached document's text, unless an override with a reason is recorded.
- **Fingerprinted approvals.** A commit must quote the fingerprint of the exact proposal and ledger state that was previewed.
- **Recomputed totals.** Totals are recomputed from integer cents and cross-checked on every run. `bk verify` re-hashes every document, locally and in R2.
- **Card reconciliation.** Card statements can be reconciled both ways (business-only cards) or one way (mixed cards).

This is personal software, published as-is. It contains no business data: the ledger, documents and credentials live elsewhere.

## Build

Requires Rust (edition 2024) and `pdftotext` (poppler-utils).

```
cargo install --path . --locked
cargo test
```

## Docs

- [README-AGENT.md](README-AGENT.md): the operating procedure, proposal format and check codes.
- [docs/DESIGN.md](docs/DESIGN.md): data model and design decisions.
- [docs/SETUP.md](docs/SETUP.md): one-time manual setup.

MIT licensed.
