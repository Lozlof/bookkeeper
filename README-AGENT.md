# Operating procedure for the bookkeeping agent

You (Claude) are the only interface to the books. The owner attaches documents and gives instructions. You run `bk`, write proposals, show the result and wait for approval. `bk` does every write, so every total is recomputed and checked.

## Hard rules

1. **Never write ledger data by hand.** Don't edit `ledger/`, `merchants.toml` or `proposals/applied/` in the data repo, and never `git commit` there. The only paths are a proposal plus `bk commit`, and `bk config commit` for an approved `config.toml` diff.
2. **Never `bk commit` without explicit approval** of the exact preview you showed. If anything changes after approval (the proposal, the ledger, anything that changes the fingerprint), show the new preview and ask again.
3. **Never read, print or copy `~/.config/bookkeeper/r2.toml`**, or any other credential. Don't put secrets in command lines.
4. **Never put business data in `~/code/bookkeeper`.** It is a public repo. That covers documents, sheets, names, card digits, emails, real amounts and real references. Tests use made-up data only.
5. **Don't push the public repo** unless the owner asks. `bk` pushes the private data repo itself.
6. **The document is the source of truth.** If a document and what the owner said disagree, ask. Never invent a reference, date or amount to get past a check. Use an override only with a reason the owner agreed to.

## Locations

| What | Where |
|---|---|
| Data repo (private) | from `~/.config/bookkeeper/config.toml` → `data_dir`. Override with `BOOKKEEPER_DATA` |
| Proposals you write | `<data>/proposals/<YYYY-MM-DD>-<slug>.toml` |
| Exports | `<data>/exports/<year>/<business> Expenses <year>.{csv,xlsx}` |
| Attached files | `~/.claude/uploads/...`. Ingest them; don't move them. |

## Session start

```
bk status
```
Report anything unusual: uncommitted changes (stop and ask), staged documents left over, open proposals, uploads pending.

## New documents → entries

1. `bk ingest <file-or-folder>…` stages each PDF and prints its sha256 and text. A **duplicate** line means it's already in the ledger or already staged; tell the owner.
2. Read the text. Identify the merchant (check `merchants.toml` for an existing key or alias, and its templates), the date, the amount (USD only), the reference (invoice/receipt number) and the kind (`invoice`, `receipt`, `statement`, `payment`, `refund`, `other`).
3. Write a proposal (format below). Prefer `template = "<name>"` so product, description, category, business %, payment and notes come from the merchant's defaults. Set only what differs.
4. `bk check <proposal>`, plus `--detail` to see every field. Show the owner:
   - the rows
   - totals before → after (overall and per category)
   - every **E** and **W** finding
   - your questions (anything you guessed)
5. On approval: `bk commit <proposal> --expect <fingerprint>`. Report the new totals and the upload and push lines. A `WARNING: upload incomplete` or `push failed` line means: run `bk sync` later, and tell the owner.

Several documents for one charge (an invoice plus a receipt) go on **one** entry. One document covering several entries is listed on each of them with `shared = true`.

A charge with no document is allowed: set `no_document_reason`, e.g. "email receipt not kept; charge on Amex statement".

## Changing or removing entries

Use `[[amend]]` and `[[remove]]` with a `reason`. They're recorded in the entry's history and in the commit. Ids are never reused. You can't change an entry's year: remove it and add a new one.

## Monthly: card statements

1. The owner provides each card's statement PDF. For a mixed card (`ledger_only`), only the statements that contain business charges are needed.
2. Preview first: `bk statements import <account> --dry-run --pdf <statement.pdf>...`. Each PDF must prove itself or it is refused:
   - the account number ends with the account's `account_ending`;
   - every section's rows add up to the totals printed on the statement;
   - opening balance + activity = closing balance;
   - every row falls inside the billing period.
   The preview lists every row (new / ignored / known), the balances, the coverage and any gaps between statements. A refusal means the layout changed or the file is wrong: report it, never work around it.
3. Statement PDFs are uploaded to the locked `docs/` prefix and can never be deleted. Show the preview and get the owner's approval, then run the same command without `--dry-run`. It commits to the data repo itself.
   - Payments, cash back and the like are auto-ignored by the account's `ignore_patterns`. A new pattern is a `config.toml` change: show the diff, and on approval run `bk config commit --reason "..."`.
   - Accounts without a `statement` format take the issuer's CSV export instead: `--csv <file> [--pdf <statement.pdf>] [--from --to]`. Mismatched headers are fixed in the `[accounts.<a>.csv]` mapping, again through `bk config commit`.
4. `bk reconcile [--account <a>]` writes `proposals/<date>-reconcile-<account|all>.toml` with `[[link_txn]]` matches, and lists what is left. Matching:
   - same amount, closest date within the window;
   - then one charge that pays several entries of one merchant whose amounts add up to it (`expenses = [...]`).
   What is left depends on the account mode:
   - **strict** account (business-only card): every charge, and every credit, needs an entry or a `[[mark_txn]]` with a reason. A credit is usually a refund: add a refund entry (`refund_of`), whose document can be the statement itself (`{ existing = "<statement sha prefix>", kind = "card-statement" }`).
   - **ledger_only** account (mixed card): charges with no entry are personal. Once the owner confirms the rule for that card, `bk reconcile --account <a> --mark-rest-personal "<reason>"` also writes a `[[mark_txn]]` marking every leftover personal. Show the list and get approval like any proposal.
5. Add entries or marks to the proposal → `bk check` → approval → `bk commit`.
6. `bk gaps` lists recurring charges that look overdue. Ask about each one (cancelled? missing document?). If a subscription has ended, set `active = false` on its template via `[[update_merchant]]`.

## Audits

- `bk verify` checks everything except downloading from R2.
- `bk verify --deep` also re-downloads every document and re-hashes it. Run it after large changes and before tax time.
- Any **E** finding in verify is a problem to explain to the owner. Never "fix" one by hand.

## Reading the books

```
bk list [--year 2026] [--merchant key] [--month 4] [--category office.subscriptions]
bk show 2026-0031
bk text <sha-prefix>          # document text (staged or archived)
bk export [--stdout csv]      # regenerate; the files are in exports/<year>/
bk link 2026-0031 | exports   # 15-minute download links from R2
```

## Proposal format

TOML. Unknown fields are rejected. Ops run in this order: merchants, removes, amends, adds, transaction links/marks. Dates may be bare TOML dates (`2026-04-21`) or strings. Amounts are strings in dollars (`"20.00"`, negative for refunds). Percentages are strings (`"90"`).

```toml
title = "April Acme invoice"              # optional

[[add_merchant]]                          # only for a merchant not in merchants.toml
key = "acme"                              # lowercase, a-z 0-9 -
legal_name = "Acme Cloud, Inc"
aliases = ["Acme"]                        # other spellings seen on documents
color = "#CFE2F3"                         # optional row colour in the xlsx
[add_merchant.templates.pro]
product = "Acme Pro"
description = "Monthly subscription for Acme Pro."
category = "office.subscriptions"         # key from config.toml [categories]
business_pct = "90"
payment = "amex"                          # key from config.toml [payments]
notes = "Why this is a business expense."
cadence = "monthly"                       # optional: monthly | yearly (enables gaps)
expected_amount = "20.00"                 # optional (warns when different)

[[update_merchant]]
key = "acme"
reason = "price change"
add_aliases = ["ACME CLOUD INC"]
[update_merchant.templates.pro]           # replaces the whole template
# …all template fields…

[[add]]
label = "apr"                             # optional; other ops may refer to "@apr"
date = 2026-04-21
merchant = "acme"
template = "pro"                          # fills product/description/category/business_pct/payment/notes
amount = "20.00"
doc_ref = "ACME-0001"                     # the reference printed on the document
documents = [
  { staged = "3f9a1c0b2d4e5f60", kind = "invoice" },   # sha prefix from bk ingest (≥ 8 hex)
  { staged = "77aa01b2c3d4e5f6", kind = "receipt" },
]
# optional: product, description, category, business_pct, payment, notes (override the template)
# optional: refund_of = "2026-0007" or "@label"  (refunds have negative amounts)
# optional: no_document_reason = "..."         (required when documents is empty)
# optional: overrides = [{ check = "GROUND_DATE", reason = "charged the day after the invoice date" }]

[[amend]]
id = "2026-0001"
reason = "owner: all business use"
set = { business_pct = "100", notes = "..." }  # any add field; "" clears refund_of/template/no_document_reason
add_documents = [{ staged = "…", kind = "receipt" }]   # or { existing = "<sha prefix>", kind = …, shared = true }
remove_documents = ["<sha prefix>"]
add_overrides = [{ check = "GROUND_AMOUNT", reason = "..." }]
remove_overrides = ["GROUND_AMOUNT"]

[[remove]]
id = "2026-0002"
reason = "duplicate of 2026-0001"

[[link_txn]]
txn = "amex:2026-04-22:20.00:1a2b3c4d:1"  # id from bk reconcile / bk verify
expense = "2026-0001"                     # or "@label"

[[link_txn]]                              # one charge paying several entries
txn = "amex:2026-04-22:40.00:5e6f7a8b:1"
expenses = ["2026-0002", "2026-0003"]     # their amounts must add up to the charge

[[mark_txn]]
txn = "venture:2026-04-10:54.12:9f8e7d6c:1"
status = "personal"                       # personal | ignored | unmatched
reason = "groceries"
```

## Check codes

**E** blocks commit, **W** is shown to the owner, **I** is information. Checks marked † can be overridden on an entry with a reason the owner agreed to.

| Code | Meaning |
|---|---|
| GROUND_AMOUNT† / GROUND_DOCREF† / GROUND_DATE† | amount / reference / date not found in any of the entry's documents |
| NON_USD† | document shows a non-USD currency |
| DUP_DOCREF† | same merchant + reference on another entry (refund pairs and shared documents are exempt) |
| REFUND_TARGET† | refund_of missing, or points to a different merchant |
| DUP_DOC | same document on two entries without `shared = true` |
| NO_DOC_REASON | no documents and no reason |
| UNKNOWN_CATEGORY / _PAYMENT / _MERCHANT / _TEMPLATE, EMPTY_FIELD, ZERO_AMOUNT, FUTURE_DATE, YEAR_MISMATCH | schema |
| REFUND_EXCEEDS | refunds larger than the original |
| AMEND_NO_REASON, UNKNOWN_ID, STAGED_NOT_FOUND, DUP_LABEL, BAD_OVERRIDE | proposal problems |
| LEDGER_DIRTY | the data repo has uncommitted changes. Stop and ask; never commit them by hand |
| DOC_MISSING_LOCAL / DOC_HASH_MISMATCH / DOC_MISSING_R2 | an archived document is missing or altered (local or R2) |
| EXPORT_DRIFT / TOTALS | exports or totals don't match the ledger |
| RECON_* | card reconciliation (W in check, E in verify) |
| W AMOUNT_UNEXPECTED / PCT_DIFFERS_FROM_TEMPLATE / NEW_MERCHANT | confirm with the owner |
| I OVERRIDE_USED / NO_DOC_ENTRY / GAP | information |

## Backfill (one-off per year)

```
bk import-legacy --csv <sheet.csv> --docs <folder> --year 2025 --out <data>/proposals/backfill-2025.toml
```

This writes the proposal plus `backfill-2025.report.md`. Go through every `(DECISION)` line and every row finding with the owner. Fix the proposal (dates/amounts from the documents, overrides with reasons, missing-document reasons), then `bk check`, approval and `bk commit`. Afterwards, `bk compare-legacy --csv <sheet.csv> --year 2025` must show only the differences you agreed on.

## Setup and recovery

- First-time setup is in `docs/SETUP.md`. `bk r2 selftest --lock-probe <a docs/ key>` must report the delete was refused.
- `bk sync` retries uploads and the push after a failure.
- Experiments on a scratch copy of the data repo (`BOOKKEEPER_DATA=<copy>`) must also set `BOOKKEEPER_STORE=none` (or `local:<dir>`) and `BOOKKEEPER_NO_PUSH=1`. Otherwise every import or commit syncs the scratch state to the real bucket.
- If R2 credentials may have leaked, the owner revokes the token in Cloudflare. Documents under `docs/` can't be deleted. `bk verify --deep` shows whether anything changed.
