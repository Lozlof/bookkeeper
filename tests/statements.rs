//! Card statement import and reconciliation (synthetic statements only).

mod support;

use support::{ACME, T, acme_invoice};

fn add(t: &T, n: u32, iso: &str, long: &str, payment: &str) {
    let inv = acme_invoice(t, n, long, "20.00");
    let a = t.ingest(&inv);
    t.apply(
        &format!("add{n}.toml"),
        &format!(
            "[[add]]\ndate = {iso}\nmerchant = \"acme\"\ntemplate = \"pro\"\namount = \"20.00\"\npayment = \"{payment}\"\ndoc_ref = \"ACME-{n:04}\"\ndocuments = [{{ staged = \"{a}\", kind = \"invoice\" }}]\n"
        ),
    );
}

fn csv(t: &T, name: &str, body: &str) -> String {
    let p = t.tmp.path().join(name);
    std::fs::write(&p, body).unwrap();
    p.to_str().unwrap().to_string()
}

fn txn_id(out: &str, needle: &str) -> String {
    out.lines()
        .find(|l| l.contains(needle))
        .unwrap_or_else(|| panic!("{needle} not in:\n{out}"))
        .split_whitespace()
        .next()
        .unwrap()
        .to_string()
}

#[test]
fn strict_account_two_way_reconciliation() {
    let t = T::new();
    t.apply("m.toml", ACME);
    add(&t, 1, "2026-04-21", "April 21, 2026", "biz");
    add(&t, 2, "2026-05-21", "May 21, 2026", "biz");

    // BOM, a payment row (auto-ignored), a charge posted a day late, and an unknown charge.
    let c1 = csv(
        &t,
        "biz-1.csv",
        "\u{feff}Date,Description,Amount\n04/22/2026,ACME CLOUD INC,20.00\n05/01/2026,PAYMENT RECEIVED - THANK YOU,-40.00\n05/10/2026,SOME SHOP,12.00\n",
    );
    let out = t.ok(&["statements", "import", "biz", "--csv", &c1, "--from", "2026-04-01", "--to", "2026-05-15"]);
    assert!(
        out.contains("biz-1.csv: 2026-04-01..2026-05-15, 3 rows") && out.contains("3 new transactions (1 auto-ignored), 0 already known."),
        "{out}"
    );
    // Same file again.
    assert!(t.ok(&["statements", "import", "biz", "--csv", &c1]).contains("was already imported"));
    // Overlapping second statement: the 05/10 row is already known.
    let c2 = csv(&t, "biz-2.csv", "Date,Description,Amount\n05/10/2026,SOME SHOP,12.00\n05/21/2026,ACME CLOUD INC,20.00\n");
    let out = t.ok(&["statements", "import", "biz", "--csv", &c2, "--from", "2026-05-10", "--to", "2026-06-10"]);
    assert!(out.contains("1 new transactions (0 auto-ignored), 1 already known."), "{out}");

    // Before reconciling: verify flags both directions as errors.
    let (code, out) = t.run(&["verify"]);
    assert_eq!(code, 1);
    assert!(out.contains("E RECON_UNMATCHED_TXN") && out.contains("E RECON_UNMATCHED_EXPENSE 2026-0001"), "{out}");

    let out = t.ok(&["reconcile", "--account", "biz"]);
    assert!(out.contains("Proposed matches: 2"), "{out}");
    assert!(out.contains("Transactions with no entry (need an entry or a mark_txn): 1"), "{out}");
    let shop = txn_id(&out, "SOME SHOP");
    assert!(shop.starts_with("biz:2026-05-10:12.00:"), "{shop}");
    let p = t.data.join("proposals/2026-12-07-reconcile-biz.toml");
    let mut body = std::fs::read_to_string(&p).unwrap();
    assert_eq!(body.matches("[[link_txn]]").count(), 2, "{body}");

    // A mark without a reason is refused.
    std::fs::write(&p, format!("{body}\n[[mark_txn]]\ntxn = \"{shop}\"\nstatus = \"personal\"\n")).unwrap();
    let (code, out) = t.run(&["check", p.to_str().unwrap()]);
    assert_eq!(code, 1);
    assert!(out.contains("E RECON_NO_REASON"), "{out}");

    body.push_str(&format!("\n[[mark_txn]]\ntxn = \"{shop}\"\nstatus = \"personal\"\nreason = \"used the wrong card; repaid\"\n"));
    std::fs::write(&p, &body).unwrap();
    let out = t.ok(&["check", p.to_str().unwrap()]);
    let fp = T::fingerprint(&out);
    t.ok(&["commit", p.to_str().unwrap(), "--expect", &fp]);
    let v = t.ok(&["verify"]);
    assert!(v.contains("Result: VERIFIED"), "{v}");
    let tx = t.read("ledger/transactions.toml");
    assert!(tx.contains("status = \"personal\"") && tx.contains("expenses = [\"2026-0002\"]"), "{tx}");

    // Reconcile again: nothing left to do.
    let out = t.ok(&["reconcile"]);
    assert!(out.contains("Proposed matches: 0") && out.contains("Transactions with no entry (need an entry or a mark_txn): 0"), "{out}");

    // A wrong link (amount differs) is refused.
    add(&t, 3, "2026-06-01", "June 1, 2026", "biz");
    let c3 = csv(&t, "biz-3.csv", "Date,Description,Amount\n06/01/2026,ACME CLOUD INC,21.00\n");
    let out = t.ok(&["statements", "import", "biz", "--csv", &c3]);
    assert!(out.contains("1 new transactions"), "{out}");
    let out = t.run(&["verify"]).1;
    let id = out.split_whitespace().find(|w| w.starts_with("biz:2026-06-01:")).unwrap_or_else(|| panic!("{out}")).to_string();
    let p = t.proposal("bad-link.toml", &format!("[[link_txn]]\ntxn = \"{id}\"\nexpense = \"2026-0003\"\n"));
    let (code, out) = t.run(&["check", p.to_str().unwrap()]);
    assert_eq!(code, 1);
    assert!(out.contains("E RECON_BAD_LINK 2026-0003"), "{out}");
}

#[test]
fn ledger_only_account_with_debit_credit_columns() {
    let t = T::new();
    t.apply("m.toml", ACME);
    add(&t, 1, "2026-03-03", "March 3, 2026", "mixed");
    add(&t, 2, "2026-03-20", "March 20, 2026", "mixed");
    let c = csv(
        &t,
        "mixed.csv",
        "Transaction Date,Posted Date,Description,Debit,Credit\n2026-03-04,2026-03-05,ACME CLOUD,20.00,\n2026-03-10,2026-03-11,GROCERY STORE,54.12,\n2026-03-15,2026-03-15,REFUND SHOP,,5.00\n",
    );
    let out = t.ok(&["statements", "import", "mixed", "--csv", &c, "--from", "2026-03-01", "--to", "2026-03-31"]);
    assert!(out.contains("3 new transactions"), "{out}");
    let tx = t.read("ledger/transactions.toml");
    assert!(tx.contains("amount = \"-5.00\"") && tx.contains("amount = \"54.12\""), "{tx}");

    // Personal charges don't block; the 20 Mar entry has no transaction and does.
    let (code, out) = t.run(&["verify"]);
    assert_eq!(code, 1);
    assert!(!out.contains("RECON_UNMATCHED_TXN"), "{out}");
    assert!(out.contains("E RECON_UNMATCHED_EXPENSE 2026-0002") && out.contains("E RECON_UNMATCHED_EXPENSE 2026-0001"), "{out}");
    let out = t.ok(&["reconcile"]);
    assert!(out.contains("Proposed matches: 1") && out.contains("probably personal; mark them"), "{out}");
    assert!(out.contains("Entries with no transaction: 1") && out.contains("2026-0002"), "{out}");
    // During check (not verify) these are warnings, so an unrelated commit is not blocked.
    let p = t.data.join("proposals/2026-12-07-reconcile-all.toml");
    let out = t.ok(&["check", p.to_str().unwrap()]);
    assert!(out.contains("Result: OK"), "{out}");
}

#[test]
fn import_errors() {
    let t = T::new();
    let c = csv(&t, "bad.csv", "Date,Desc,Amount\n04/22/2026,X,1.00\n");
    let (code, out) = t.run(&["statements", "import", "biz", "--csv", &c]);
    assert_eq!(code, 2);
    assert!(out.contains("column \"Description\" not found"), "{out}");
    let c = csv(&t, "bad2.csv", "Date,Description,Amount\n2026-04-22,X,1.00\n");
    let (_, out) = t.run(&["statements", "import", "biz", "--csv", &c]);
    assert!(out.contains("does not match \"%m/%d/%Y\""), "{out}");
    let (_, out) = t.run(&["statements", "import", "nope", "--csv", &c]);
    assert!(out.contains("unknown account \"nope\""), "{out}");
    // Statement PDFs are archived as card-statement documents.
    let good = csv(&t, "good.csv", "Date,Description,Amount\n04/22/2026,X,1.00\n");
    let pdf = t.pdf("stmt.pdf", &["Statement closing 04/30/2026", "New balance $1.00"]);
    let out = t.ok(&["statements", "import", "biz", "--csv", &good, "--pdf", pdf.to_str().unwrap()]);
    assert!(out.contains("1 new transactions"), "{out}");
    let tx = t.read("ledger/transactions.toml");
    assert!(tx.contains("kind = \"card-statement\"") && tx.contains("docs/statements/biz/2026/"), "{tx}");
    assert!(!t.ok(&["status"]).contains("UNCOMMITTED"), "data repo should be committed");
}
