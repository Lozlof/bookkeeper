# Manual setup

These are the steps the owner does by hand. Everything else is done by the agent through `bk`.

Do **sections 1–3 now**, while phase 1 is being built. Section 4 happens after each phase lands. Section 5 is the ongoing routine.

Everything runs as your normal user. The data and credentials live in your home directory, **outside `~/code`**, so tooling in other repos doesn't pick them up by accident.

Never paste secrets (R2 keys) into a Claude session. Write them straight into the files named below.

---

## 1. Private data repo (~5 min)

```bash
# 1.1 create an empty private repo (no README), e.g. bookkeeper-data
gh repo create bookkeeper-data --private

# 1.2 clone it outside ~/code (any path works; bk reads it from config)
git clone git@github.com:<your-github-user>/bookkeeper-data.git ~/<somewhere>/bookkeeper-data
```

---

## 2. Cloudflare R2 (~10 min)

Dashboard labels may differ slightly from the names below.

1. **Create the bucket.** R2 → Create bucket, e.g. `bookkeeper-docs`. Use automatic location and the Standard storage class.
2. **Keep public access off.** Don't enable the `r2.dev` URL or a custom domain.
3. **Add a bucket lock.** Bucket → Settings → Bucket lock rules → Add rule:
   - name: `docs-forever`
   - prefix: `docs/`
   - retention: **indefinite**

   Don't lock the whole bucket. `exports/` and `ledger/` must stay writable so they can be regenerated.
4. **Create an API token.** R2 → Manage API tokens → Create API token:
   - permission: **Object Read & Write**
   - scope: **only** `bookkeeper-docs`
   - if your server has a static IP and the form offers client IP filtering, restrict the token to that IP

   Copy the **Access Key ID**, the **Secret Access Key** (it's shown only once) and your **Account ID**.
5. **Store the credentials.** Don't paste them into Claude.
   ```bash
   mkdir -p -m 700 ~/.config/bookkeeper
   install -m 600 /dev/null ~/.config/bookkeeper/r2.toml
   nano ~/.config/bookkeeper/r2.toml
   ```
   ```toml
   account_id        = "..."
   access_key_id     = "..."
   secret_access_key = "..."
   bucket            = "bookkeeper-docs"
   ```

---

## 3. Gather the backfill bundle (~30–45 min)

Do this from wherever you use the Proton / Amex / Capital One websites.

1. **Proton Drive:** download `Invoices and Reciepts/2026` as-is, without renaming anything. Download `2025` as well.
2. **Proton Sheets:** open the 2026 expense sheet → File → Download → **XLSX** and **CSV**.
3. **Missing documents:** download any invoices that are in the sheet but missing from Drive (the backfill report lists them) from the vendor's billing page.
4. **New, unrecorded documents** (anything charged since the last sheet entry, e.g. early-December renewals): put them in a separate `new/` folder. They'll be the first entries added through the new process.
5. **Amex Blue Business Cash:** export transactions as **CSV** for 1 Jan 2026 → today, plus the monthly **statement PDFs**.
6. **Capital One Venture:** export transactions as **CSV** for the same range, plus the statement PDFs. Virtual-card charges may appear on the statement under the main card number, not the virtual card's last 4. That's fine, because matching is done per account.
7. Arrange the files like this and zip the top folder:
   ```
   backfill/
     documents/2026/...      (Proton download, untouched)
     documents/2025/...
     documents/new/...
     sheet/                  (xlsx + csv)
     statements/amex/        (csv + pdfs)
     statements/venture/     (csv + pdfs)
   ```
8. **Copy it to the server**, outside `~/code`:
   ```bash
   scp backfill.zip <server>:<data dir>/inbox/    # inbox/ is gitignored in the data repo
   ```

---

## 4. After each phase lands

### 4.1 Phase 1 (core + backfill)
- Answer the agent's questions about the backfill mismatch report.
- Approve the backfill proposal.
- Import the generated xlsx into Proton Sheets once and compare it with the old sheet.
- Add the `documents/new/` items through the normal flow. This is the first end-to-end test.
- Delete `<data dir>/inbox/backfill.zip` and anything left over in `~/.claude/uploads/`.

### 4.2 Phase 2 (R2)
- Nothing manual, unless section 2 was skipped. The agent shows that a delete under `docs/` is refused.

### 4.3 Phase 3 (statements)
- Review the Venture charges with no matching entry and mark each one personal or business. This happens once per charge.

---

## 5. Ongoing routine

| When | What |
|---|---|
| Each expense | Save the invoice/receipt PDF (print email-only receipts to PDF) → attach it in Claude → review the proposal → approve. |
| Monthly, after statements close | Download the business card's statement PDF, and the mixed card's when it has business charges → give them to Claude for reconciliation. |
| When you want a graphical view | Ask for the xlsx → import it into Proton Sheets or another viewer. |
| If the server may be compromised | Revoke the R2 token. Documents under `docs/` can't be deleted; `bk verify` compares the local copy, R2 and the ledger to detect tampering. |
