# Design

## Goals

1. **Totals are always right.** Money is integer cents (`i64`), percentages are basis points, and the deductible amount is rounded half-up per row. Every total is recomputed from the rows on every `check`, `commit`, `export` and `verify`.
2. **Every entry is grounded in a document.** Its amount, date and reference must appear in the text of an attached PDF (`pdftotext -layout`), unless an override with a reason is recorded on the entry.
3. **Nothing changes without approval.** The agent writes a proposal. `bk check` shows its exact effect and a fingerprint. `bk commit` applies it only if the fingerprint still matches, i.e. the proposal bytes and the ledger state are unchanged.
4. **Tampering shows up.** Documents are content-addressed (sha256), stored write-once under a bucket-locked prefix, and re-hashed by `bk verify`. The ledger is a git repo, so a hand edit appears as `LEDGER_DIRTY`.
5. **Any agent session can run it.** All state is in files. The output is plain text with stable check codes. The procedure is in `README-AGENT.md`.

## Pieces

```
            ingest                      check (pure)                       commit
PDFs ──► staging/<sha>.pdf ──► proposal.toml ──► apply() + checks ──► fingerprint ──► archive docs
         cache/text/<sha>.txt                    preview + findings                  write ledger
                                                                                     git commit
                                                                                     exports (csv, xlsx)
                                                                                     upload (R2) + push
```

- `apply` is a pure function: (book, proposal) → (new book, findings, new documents). `check` and `commit` run the same code.
- `checks::run` validates a whole book: schema, documents, grounding, duplicates, refunds, totals and reconciliation. `verify` adds repo cleanliness, export drift and the remote store.
- Commit order is chosen so that a failure leaves a recoverable state:
  1. copy documents (hash-verified),
  2. write files atomically,
  3. git commit,
  4. exports,
  5. upload and push.

  Anything after the git commit can be retried with `bk sync`.

## Data repo (private)

```
config.toml          categories (key → sheet label), accounts (+ CSV mapping, reconcile mode), payments, tolerances
merchants.toml       key → legal name, aliases, colour, templates (product defaults, cadence, expected amount, active)
ledger/<year>.toml   expenses, sorted by (date, id); ids "<year>-NNNN", never reused
ledger/transactions.toml   imported card transactions + status (unmatched / matched / personal / ignored)
proposals/applied/   every committed proposal (audit trail)
docs/ staging/ cache/ exports/ inbox/   gitignored; docs/ mirrored to R2
```

Document keys are `docs/<year>/<merchant>/<date>_<amount>_<ref-slug>_<kind>[-n].pdf`. A key never changes once written. The ledger links entries to documents by sha256 and key.

## Remote store

Cloudflare R2 (S3 API) uses presigned requests (rusty-s3 + ureq), path-style, region `auto`.
- Each object carries `x-amz-meta-sha256`.
- `docs/` is under an indefinite bucket lock, so objects there can't be overwritten or deleted. `bk r2 selftest --lock-probe` proves this. If a probe delete ever succeeds, it re-uploads the object.
- `ledger/` and `exports/` are overwritten on each sync.
- Errors report only the S3 error code. URLs and signatures are never printed.

## Reconciliation

Transactions get deterministic ids: `account:date:amount:sha8(description):occurrence`. Re-importing an overlapping statement is therefore idempotent.

Matching is greedy and deterministic:
- Entries are taken in (date, id) order.
- An entry matches a transaction on the same account with the same amount, choosing the closest date within the window (default ±5 days).

Account modes:
- `strict`: every charge needs an entry and every entry inside a statement period needs a charge.
- `ledger_only`: only entries are checked; the card also carries personal charges.
- `none`: no reconciliation.

## Not in scope (yet)

Income, non-USD currencies, multi-user access and a GUI. The xlsx is generated for viewing only; its values are written as numbers, not formulas, so they match the CSV to the cent.

## Testing

All tests use synthetic data:
- A minimal PDF writer (`tests/support/pdf.rs`) produces real PDFs for `pdftotext`.
- An in-process fake S3 (`tests/support/fake_s3.rs`) simulates the bucket lock and records requests, so tests can assert that secrets never appear.
- The integration tests drive the real `bk` binary in temporary data repos. They cover the whole flow, tampering, reconciliation, the legacy backfill and the public repo's pre-commit hook.
