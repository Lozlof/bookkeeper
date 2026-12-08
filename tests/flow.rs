//! End-to-end tests of the ingest -> check -> commit -> verify flow, using
//! synthetic PDFs in a temporary data repo.

mod support;

use support::{ACME, T, acme_invoice};

fn first_add(t: &T) -> String {
    let inv = acme_invoice(t, 1, "April 21, 2026", "20.00");
    let rec = t.pdf("acme-1-receipt.pdf", &["Receipt", "Invoice ACME-0001", "Paid Apr 21, 2026", "Total $20.00"]);
    let a = t.ingest(&inv);
    let b = t.ingest(&rec);
    format!(
        r#"{ACME}
[[add]]
date = 2026-04-21
merchant = "acme"
template = "pro"
amount = "20.00"
doc_ref = "ACME-0001"
documents = [{{ staged = "{a}", kind = "invoice" }}, {{ staged = "{b}", kind = "receipt" }}]
"#
    )
}

#[test]
fn full_flow_commit_verify_export() {
    let t = T::new();
    let body = first_add(&t);
    let p = t.proposal("p1.toml", &body);
    let out = t.ok(&["check", p.to_str().unwrap()]);
    assert!(
        out.contains("2026-0001 | 21 Apr 2026 | Acme Cloud, Inc | Acme Pro | (Office expenses) - subscriptions | $20.00 | 90.00% | $18.00"),
        "{out}"
    );
    assert!(out.contains("Totals 2026: expenses $0.00 -> $20.00 (+$20.00), deductible $0.00 -> $18.00 (+$18.00)"), "{out}");
    assert!(out.contains("W NEW_MERCHANT acme"), "{out}");
    assert!(out.contains("Result: OK"), "{out}");
    let fp = T::fingerprint(&out);
    let out = t.ok(&["commit", p.to_str().unwrap(), "--expect", &fp]);
    assert!(out.contains("Totals 2026: expenses $20.00, deductible $18.00 (1 entries)"), "{out}");
    assert!(!p.exists(), "proposal should move to applied/");

    // Archived under a deterministic key; staging emptied.
    let key = "docs/2026/acme/2026-04-21_20.00_acme-0001_invoice.pdf";
    assert!(t.data.join(key).exists());
    assert!(t.ok(&["status"]).contains("Staged documents: 0"));

    let v = t.ok(&["verify"]);
    assert!(v.contains("Result: VERIFIED"), "{v}");

    let csv = t.read("exports/2026/Test Co Expenses 2026.csv");
    let expected = "Date,Product / Service,Merchant,Description,Category,Amount,Payment Method,Business use Percentage,Deductible Amount,Invoice / Receipt,Notes,Total Expenses,Total Deductible Expenses,ID,Documents\r\n\
21 Apr 2026,Acme Pro,\"Acme Cloud, Inc\",Monthly subscription for Acme Pro.,(Office expenses) - subscriptions,$20.00,Test Business Card - 0000,90.00%,$18.00,Invoice / Receipt - ACME-0001,Hosting for the product.,$20.00,$18.00,2026-0001,docs/2026/acme/2026-04-21_20.00_acme-0001_invoice.pdf; docs/2026/acme/2026-04-21_20.00_acme-0001_receipt.pdf\r\n";
    assert_eq!(csv, expected);

    let show = t.ok(&["show", "2026-0001"]);
    assert!(show.contains("Template:          pro"));
    let list = t.ok(&["list", "--merchant", "acme"]);
    assert!(list.contains("1 entries, total $20.00"));

    // The data repo has exactly the expected commits and a clean tree.
    let log = std::process::Command::new("git").args(["-C", t.data.to_str().unwrap(), "log", "--format=%s"]).output().unwrap();
    let log = String::from_utf8_lossy(&log.stdout);
    assert!(log.starts_with("bk: add 1, merchants 1\n"), "{log}");
}

#[test]
fn fingerprint_binds_proposal_and_ledger_state() {
    let t = T::new();
    let body = first_add(&t);
    let p = t.proposal("p1.toml", &body);
    let ps = p.to_str().unwrap();
    let fp = T::fingerprint(&t.ok(&["check", ps]));
    // Wrong fingerprint.
    let (code, out) = t.run(&["commit", ps, "--expect", "000000000000"]);
    assert_eq!(code, 2);
    assert!(out.contains("FINGERPRINT_MISMATCH"), "{out}");
    // Proposal edited after approval.
    std::fs::write(&p, format!("{body}\n# edited after approval\n")).unwrap();
    let (code, out) = t.run(&["commit", ps, "--expect", &fp]);
    assert_eq!(code, 2, "{out}");
    assert!(out.contains("FINGERPRINT_MISMATCH"));
}

#[test]
fn stale_proposal_after_other_commit() {
    let t = T::new();
    t.apply("m.toml", ACME);
    let inv = acme_invoice(&t, 2, "May 21, 2026", "20.00");
    let a = t.ingest(&inv);
    let body = format!(
        "[[add]]\ndate = 2026-05-21\nmerchant = \"acme\"\ntemplate = \"pro\"\namount = \"20.00\"\ndoc_ref = \"ACME-0002\"\ndocuments = [{{ staged = \"{a}\", kind = \"invoice\" }}]\n"
    );
    let p = t.proposal("p.toml", &body);
    let fp = T::fingerprint(&t.ok(&["check", p.to_str().unwrap()]));
    // Something else is committed in between.
    t.apply("other.toml", "[[update_merchant]]\nkey = \"acme\"\nreason = \"colour\"\ncolor = \"#FFF2CC\"\n");
    let (code, out) = t.run(&["commit", p.to_str().unwrap(), "--expect", &fp]);
    assert_eq!(code, 2);
    assert!(out.contains("FINGERPRINT_MISMATCH"), "{out}");
}

#[test]
fn grounding_blocks_and_override_unblocks() {
    let t = T::new();
    t.apply("m.toml", ACME);
    let inv = acme_invoice(&t, 3, "June 21, 2026", "25.00");
    let a = t.ingest(&inv);
    let bad = format!(
        "[[add]]\ndate = 2026-06-22\nmerchant = \"acme\"\ntemplate = \"pro\"\namount = \"20.00\"\ndoc_ref = \"ACME-0099\"\ndocuments = [{{ staged = \"{a}\", kind = \"invoice\" }}]\n"
    );
    let p = t.proposal("g.toml", &bad);
    let (code, out) = t.run(&["check", p.to_str().unwrap()]);
    assert_eq!(code, 1, "{out}");
    for c in ["E GROUND_AMOUNT 2026-0001", "E GROUND_DOCREF 2026-0001", "E GROUND_DATE 2026-0001", "Result: BLOCKED"] {
        assert!(out.contains(c), "missing {c}:\n{out}");
    }
    // Commit refuses even with the right fingerprint.
    let fp = T::fingerprint(&out);
    let (code, out) = t.run(&["commit", p.to_str().unwrap(), "--expect", &fp]);
    assert_eq!(code, 1);
    assert!(out.contains("Commit refused"));

    // Correct the amount/ref; waive the date with a reason; the dash-less ref still grounds.
    let fixed = format!(
        "[[add]]\ndate = 2026-06-22\nmerchant = \"acme\"\ntemplate = \"pro\"\namount = \"25.00\"\ndoc_ref = \"ACME0003\"\noverrides = [{{ check = \"GROUND_DATE\", reason = \"charged the day after the invoice date\" }}]\ndocuments = [{{ staged = \"{a}\", kind = \"invoice\" }}]\n"
    );
    std::fs::write(&p, fixed).unwrap();
    let out = t.ok(&["check", p.to_str().unwrap()]);
    assert!(out.contains("I OVERRIDE_USED 2026-0001: GROUND_DATE waived (charged the day after the invoice date)"), "{out}");
    assert!(out.contains("W AMOUNT_UNEXPECTED 2026-0001"), "{out}");

    // An empty override reason is rejected.
    let noreason = std::fs::read_to_string(&p).unwrap().replace("charged the day after the invoice date", " ");
    std::fs::write(&p, noreason).unwrap();
    let (code, out) = t.run(&["check", p.to_str().unwrap()]);
    assert_eq!(code, 1);
    assert!(out.contains("E BAD_OVERRIDE") && out.contains("E GROUND_DATE"), "{out}");
}

#[test]
fn tampering_is_detected() {
    let t = T::new();
    t.apply("p1.toml", &first_add(&t));
    assert!(t.ok(&["verify"]).contains("VERIFIED"));
    // Hand edit of the ledger.
    let lp = t.data.join("ledger/2026.toml");
    let orig = std::fs::read_to_string(&lp).unwrap();
    std::fs::write(&lp, orig.replace("amount = \"20.00\"", "amount = \"21.00\"")).unwrap();
    let (code, out) = t.run(&["verify"]);
    assert_eq!(code, 1);
    assert!(out.contains("E LEDGER_DIRTY") && out.contains("E EXPORT_DRIFT") && out.contains("E GROUND_AMOUNT"), "{out}");
    // A new proposal can't be committed while the ledger is dirty.
    let p = t.proposal("x.toml", "[[update_merchant]]\nkey = \"acme\"\nreason = \"r\"\ncolor = \"#FFFFFF\"\n");
    let (code, out) = t.run(&["check", p.to_str().unwrap()]);
    assert_eq!(code, 1);
    assert!(out.contains("E LEDGER_DIRTY"));
    std::fs::write(&lp, orig).unwrap();
    assert!(t.ok(&["verify"]).contains("VERIFIED"));
    // Altered archived document.
    let doc = t.data.join("docs/2026/acme/2026-04-21_20.00_acme-0001_invoice.pdf");
    let mut bytes = std::fs::read(&doc).unwrap();
    bytes.extend_from_slice(b"\n%tampered\n");
    std::fs::write(&doc, bytes).unwrap();
    let (code, out) = t.run(&["verify"]);
    assert_eq!(code, 1);
    assert!(out.contains("E DOC_HASH_MISMATCH 2026-0001"), "{out}");
    std::fs::remove_file(&doc).unwrap();
    let (_, out) = t.run(&["verify"]);
    assert!(out.contains("E DOC_MISSING_LOCAL 2026-0001"), "{out}");
}

#[test]
fn amend_remove_and_ids_never_reused() {
    let t = T::new();
    t.apply("p1.toml", &first_add(&t));
    // Amend without a reason is rejected.
    let p = t.proposal("a.toml", "[[amend]]\nid = \"2026-0001\"\nreason = \"\"\nset = { notes = \"x\" }\n");
    let (code, out) = t.run(&["check", p.to_str().unwrap()]);
    assert_eq!(code, 1);
    assert!(out.contains("E AMEND_NO_REASON"));
    // With a reason.
    let out = t.apply(
        "a2.toml",
        "[[amend]]\nid = \"2026-0001\"\nreason = \"user clarified use\"\nset = { business_pct = \"100\", notes = \"All business.\" }\n",
    );
    assert!(out.contains("Totals 2026: expenses $20.00, deductible $20.00"), "{out}");
    let show = t.ok(&["show", "2026-0001"]);
    assert!(show.contains("Amended 2026-12-07:     business_pct, notes — user clarified use"), "{show}");
    // Remove, then add: the id is not reused.
    t.apply("r.toml", "[[remove]]\nid = \"2026-0001\"\nreason = \"duplicate\"\n");
    let inv = acme_invoice(&t, 5, "August 21, 2026", "20.00");
    let a = t.ingest(&inv);
    t.apply(
        "n.toml",
        &format!(
            "[[add]]\ndate = 2026-08-21\nmerchant = \"acme\"\ntemplate = \"pro\"\namount = \"20.00\"\ndoc_ref = \"ACME-0005\"\ndocuments = [{{ staged = \"{a}\", kind = \"invoice\" }}]\n"
        ),
    );
    let list = t.ok(&["list"]);
    assert!(list.contains("2026-0002 |") && !list.contains("2026-0001 |"), "{list}");
    // Moving an entry to another year is refused.
    let p = t.proposal("y.toml", "[[amend]]\nid = \"2026-0002\"\nreason = \"typo\"\nset = { date = 2025-08-21 }\n");
    let (_, out) = t.run(&["check", p.to_str().unwrap()]);
    assert!(out.contains("E YEAR_MISMATCH"), "{out}");
}

#[test]
fn duplicates_shared_documents_and_missing_documents() {
    let t = T::new();
    t.apply("p1.toml", &first_add(&t));
    // Re-ingesting the same file is reported.
    let inv = acme_invoice(&t, 1, "April 21, 2026", "20.00");
    let out = t.ok(&["ingest", "--brief", inv.to_str().unwrap()]);
    assert!(out.contains("duplicate — already in ledger: 2026-0001"), "{out}");

    // One invoice for two line items: must be marked shared.
    let both = t.pdf("bundle.pdf", &["Invoice BUNDLE-77", "Date 2026-02-15", "Plan $199.00", "Agent $49.00", "Total 248.00"]);
    let s = t.ingest(&both);
    let mk = |shared: bool| {
        format!(
            "[[add]]\ndate = 2026-02-15\nmerchant = \"acme\"\nproduct = \"Plan\"\ndescription = \"Yearly plan\"\ncategory = \"office.subscriptions\"\namount = \"199.00\"\nbusiness_pct = \"100\"\npayment = \"biz\"\ndoc_ref = \"BUNDLE-77\"\ndocuments = [{{ staged = \"{s}\", kind = \"invoice\", shared = {shared} }}]\n\n[[add]]\ndate = 2026-02-15\nmerchant = \"acme\"\nproduct = \"Agent\"\ndescription = \"Yearly agent\"\ncategory = \"office.subscriptions\"\namount = \"49.00\"\nbusiness_pct = \"100\"\npayment = \"biz\"\ndoc_ref = \"BUNDLE-77\"\ndocuments = [{{ staged = \"{s}\", kind = \"invoice\", shared = {shared} }}]\n"
        )
    };
    let p = t.proposal("s.toml", &mk(false));
    let (code, out) = t.run(&["check", p.to_str().unwrap()]);
    assert_eq!(code, 1);
    assert!(out.contains("E DUP_DOC") && out.contains("E DUP_DOCREF"), "{out}");
    std::fs::remove_file(&p).unwrap();
    let out = t.apply("s2.toml", &mk(true));
    assert!(out.contains("Totals 2026: expenses $268.00"), "{out}");
    assert_eq!(std::fs::read_dir(t.data.join("docs/2026/acme")).unwrap().count(), 3, "shared doc archived once");

    // No document and no reason.
    let p = t.proposal("n.toml", "[[add]]\ndate = 2026-01-20\nmerchant = \"acme\"\ntemplate = \"pro\"\namount = \"20.00\"\n");
    let (code, out) = t.run(&["check", p.to_str().unwrap()]);
    assert_eq!(code, 1);
    assert!(out.contains("E NO_DOC_REASON"), "{out}");
    std::fs::write(&p, "[[add]]\ndate = 2026-01-20\nmerchant = \"acme\"\ntemplate = \"pro\"\namount = \"20.00\"\nno_document_reason = \"charge visible on the bank statement only\"\n").unwrap();
    let out = t.ok(&["check", p.to_str().unwrap()]);
    assert!(out.contains("I NO_DOC_ENTRY"), "{out}");
}

#[test]
fn refunds_link_and_cannot_exceed() {
    let t = T::new();
    t.apply("m.toml", ACME);
    let inv = t.pdf("y.pdf", &["Invoice YR-1", "August 7, 2026", "Total $84.00"]);
    let rf = t.pdf("yr.pdf", &["Credit note YR-1", "October 24, 2026", "Refund -$65.95"]);
    let (a, b) = (t.ingest(&inv), t.ingest(&rf));
    let mk = |amt: &str| {
        format!(
            "[[add]]\nlabel = \"yearly\"\ndate = 2026-08-07\nmerchant = \"acme\"\nproduct = \"Yearly\"\ndescription = \"Yearly plan\"\ncategory = \"office.subscriptions\"\namount = \"84.00\"\nbusiness_pct = \"100\"\npayment = \"biz\"\ndoc_ref = \"YR-1\"\ndocuments = [{{ staged = \"{a}\", kind = \"invoice\" }}]\n\n[[add]]\ndate = 2026-10-24\nmerchant = \"acme\"\nproduct = \"Yearly - refunded\"\ndescription = \"Refund\"\ncategory = \"office.subscriptions\"\namount = \"{amt}\"\nbusiness_pct = \"100\"\npayment = \"biz\"\ndoc_ref = \"YR-1\"\nrefund_of = \"@yearly\"\noverrides = [{{ check = \"GROUND_AMOUNT\", reason = \"test\" }}]\ndocuments = [{{ staged = \"{b}\", kind = \"refund\" }}]\n"
        )
    };
    let p = t.proposal("r.toml", &mk("-99.00"));
    let (code, out) = t.run(&["check", p.to_str().unwrap()]);
    assert_eq!(code, 1);
    assert!(out.contains("E REFUND_EXCEEDS 2026-0001"), "{out}");
    std::fs::remove_file(&p).unwrap();
    let out = t.apply("r2.toml", &mk("-65.95").replace("overrides = [{ check = \"GROUND_AMOUNT\", reason = \"test\" }]\n", ""));
    assert!(out.contains("Totals 2026: expenses $18.05"), "{out}");
    assert!(t.ok(&["show", "2026-0002"]).contains("Refund of:         2026-0001"));
}

#[test]
fn schema_errors() {
    let t = T::new();
    t.apply("m.toml", ACME);
    let p = t.proposal(
        "bad.toml",
        "[[add]]\ndate = 2027-01-01\nmerchant = \"nobody\"\nproduct = \"x\"\ndescription = \"x\"\ncategory = \"nope\"\namount = \"1.00\"\nbusiness_pct = \"100\"\npayment = \"cash\"\nno_document_reason = \"r\"\n\n[[add]]\ndate = 2027-01-02\nmerchant = \"acme\"\nproduct = \"x\"\ndescription = \"x\"\ncategory = \"nope\"\namount = \"1.00\"\nbusiness_pct = \"100\"\npayment = \"cash\"\nno_document_reason = \"r\"\n",
    );
    let (code, out) = t.run(&["check", p.to_str().unwrap()]);
    assert_eq!(code, 1);
    for c in ["E UNKNOWN_MERCHANT", "E UNKNOWN_CATEGORY", "E UNKNOWN_PAYMENT", "E FUTURE_DATE"] {
        assert!(out.contains(c), "missing {c}:\n{out}");
    }
    // Typos in field names are rejected outright.
    let p = t.proposal("typo.toml", "[[add]]\ndate = 2026-01-01\nmerchnt = \"acme\"\namount = \"1\"\n");
    let (code, out) = t.run(&["check", p.to_str().unwrap()]);
    assert_eq!(code, 2);
    assert!(out.contains("unknown field `merchnt`"), "{out}");
}

#[test]
fn gaps_and_xlsx() {
    let t = T::new();
    t.apply("p1.toml", &first_add(&t));
    let out = t.ok(&["gaps"]);
    assert!(out.contains("Acme Cloud, Inc / Acme Pro: last charge 21 Apr 2026, next expected around 21 May 2026"), "{out}");
    // Deactivating the template silences it.
    let tpl = "[[update_merchant]]\nkey = \"acme\"\nreason = \"cancelled\"\n[update_merchant.templates.pro]\nproduct = \"Acme Pro\"\ndescription = \"Monthly subscription for Acme Pro.\"\ncategory = \"office.subscriptions\"\nbusiness_pct = \"90\"\npayment = \"biz\"\ncadence = \"monthly\"\nactive = false\n";
    t.apply("cancel.toml", tpl);
    assert!(t.ok(&["gaps"]).contains("No overdue recurring charges."));

    use calamine::{DataType, Reader, Xlsx, open_workbook};
    let path = t.data.join("exports/2026/Test Co Expenses 2026.xlsx");
    let mut wb: Xlsx<_> = open_workbook(&path).unwrap();
    assert_eq!(wb.sheet_names(), vec!["Expenses 2026".to_string(), "Summary".into(), "Info".into()]);
    let r = wb.worksheet_range("Expenses 2026").unwrap();
    assert_eq!(r.get_value((0, 0)).unwrap().to_string(), "Date");
    assert_eq!(r.get_value((1, 2)).unwrap().to_string(), "Acme Cloud, Inc");
    assert_eq!(r.get_value((1, 5)).unwrap().get_float(), Some(20.0));
    assert_eq!(r.get_value((1, 8)).unwrap().get_float(), Some(18.0));
    assert_eq!(r.get_value((1, 12)).unwrap().get_float(), Some(18.0));
    let s = wb.worksheet_range("Summary").unwrap();
    let cells: Vec<String> = s.cells().map(|(_, _, v)| v.to_string()).collect();
    assert!(cells.contains(&"(Office expenses) - subscriptions".to_string()));
    assert!(cells.contains(&"April".to_string()));

    // stdout export matches the file byte for byte (CSV).
    let o = t.bk(&["export", "--stdout", "csv"]).output().unwrap();
    assert_eq!(String::from_utf8(o.stdout).unwrap(), t.read("exports/2026/Test Co Expenses 2026.csv"));
}

#[test]
fn config_commit_only_commits_config() {
    let t = T::new();
    t.apply("p1.toml", &first_add(&t));
    let lp = t.data.join("ledger/2026.toml");
    let orig = std::fs::read_to_string(&lp).unwrap();
    std::fs::write(&lp, orig.replace("20.00", "21.00")).unwrap();
    let cfg = t.read("config.toml").replace("Business card\"", "Biz card\"");
    std::fs::write(t.data.join("config.toml"), cfg).unwrap();
    let (code, out) = t.run(&["config", "commit", "--reason", "rename"]);
    assert_eq!(code, 2);
    assert!(out.contains("only config.toml may be changed by hand"), "{out}");
    std::fs::write(&lp, orig).unwrap();
    let out = t.ok(&["config", "commit", "--reason", "rename"]);
    assert!(out.contains("Committed config change"), "{out}");
}

#[test]
fn commit_with_relative_path_archives_and_removes_draft() {
    let t = T::new();
    let p = t.proposal("rel.toml", ACME);
    let fp = T::fingerprint(&t.ok(&["check", p.to_str().unwrap()]));
    let o = t.bk(&["commit", "proposals/rel.toml", "--expect", &fp]).current_dir(&t.data).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(!p.exists(), "draft should be removed after commit");
    let applied: Vec<_> = std::fs::read_dir(t.data.join("proposals/applied")).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert!(applied.iter().any(|n| n.to_string_lossy().ends_with("-rel.toml")), "{applied:?}");
}
