//! Backfill from a synthetic legacy sheet that reproduces each kind of quirk
//! found in the real one (all names, numbers and references are made up).

mod support;

use support::T;

const HEADER: &str = "Date,Product / Service,Merchant,Description,Category,Amount,Payment Method,Business use Percentage,Deductible Amount,Invoice / Receipt,Notes,Total Expenses,Total Deductible Expenses";
const CARD: &str = "Test Business Card - 0000";

fn sheet(line7_date: &str, line9_ref: &str) -> String {
    let rows = [
        format!(
            "10 Jan 2026,Registered agent,Zen Filings INC,Yearly registered agent.,(Legal and professional fees) - LLC compliance,$125.00,{CARD},100.00%,$125.00,Invoice - ZF-7701,Required.,$125.00,$125.00"
        ),
        format!(
            "15 Jan 2026,Acme Pro,\"Acme Cloud, Inc\",Monthly plan.,(Office expenses) - subscriptions,$20.00,{CARD},90.00%,$18.00,Invoice / Receipt - AC-1001,Hosting.,$145.00,$143.00"
        ),
        format!(
            "20 Jan 2026,Registered agent - refund,Zen Filings,Partial refund.,(Legal and professional fees) - LLC compliance,$(25.00),{CARD},100.00%,$(25.00),Refund - ZF-7701,Overcharged.,$120.00,$118.00"
        ),
        format!(
            "15 Feb 2026,Acme Pro,\"Acme Cloud, Inc\",Monthly plan.,(Office expenses) - subscriptins,$20.00,{CARD},90.00%,$18.00,Invoice / Receipt - AC-1002,Hosting.,$140.00,$136.00"
        ),
        format!(
            "3 Mar 2026,Beta Suite,Beta Tools LLC,Yearly license.,Yearly license for Beta Suite, $1,004.51 ,{CARD},80.00%,$803.61,Invoice - BT-0009,Design tools.,\"$1,145.51\",$939.61"
        ),
        format!(
            "{line7_date},Acme Pro,\"Acme Cloud, Inc\",Monthly plan.,(Office expenses) - subscriptions,$20.00,{CARD},90.00%,$18.00,Invoice / Receipt - AC-1003,Hosting.,\"$1,164.51\",$957.61"
        ),
        format!(
            "3 Apr 2026,Beta Suite,Beta Tools LLC,Yearly license.,(Taxes and licenses) - software licenses,\"$1,004.51\",{CARD},80.00%,$803.61,Invoice - BT-0010,Design tools.,\"$2,169.02\",\"$1,761.22\""
        ),
        format!(
            "15 Apr 2026,Acme Pro,\"Acme Cloud, Inc\",Monthly plan.,(Office expenses) - subscriptions,$20.00,{CARD},90.00%,$18.00,Invoice / Receipt - {line9_ref},Hosting.,\"$2,189.02\",\"$1,779.22\""
        ),
        format!(
            "15 May 2026,Acme Pro,\"Acme Cloud, Inc\",Monthly plan.,(Office expenses) - subscriptions,$20.00,{CARD},90.00%,$18.00,Invoice / Receipt - AC-1005,Hosting.,\"$2,209.02\",\"$1,797.22\""
        ),
    ];
    // The quirky row 6 has an unquoted " $1,004.51 " that splits into two cells; keep it quoted instead
    // (the real export quotes thousands) but leave the padding.
    let rows: Vec<String> = rows.iter().map(|r| r.replace(", $1,004.51 ,", ",\" $1,004.51 \",")).collect();
    format!("{HEADER}\n{}\n,,,,,,,,,,,,\n,,,,,,,,,,,,\n", rows.join("\n"))
}

fn docs(t: &T) -> std::path::PathBuf {
    let root = t.tmp.path().join("legacy-docs");
    let put = |rel: &str, lines: &[&str]| {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, support::pdf::make_pdf(lines)).unwrap();
    };
    put("ZenFilings/Invoices/ZF-7701.pdf", &["Zen Filings Inc", "Invoice ZF-7701", "January 10, 2026", "Total $125.00"]);
    put("AcmeCloud/Invoices/AC-1001.pdf", &["Invoice AC-1001", "Date of issue January 15, 2026", "Amount due $20.00 USD"]);
    put("AcmeCloud/Invoices/AC-1002.pdf", &["Invoice AC-1002", "Date of issue February 15, 2026", "Amount due $20.00 USD"]);
    put(
        "AcmeCloud/Invoices/Acme Invoice AC-1003 [18 MAR 2026 - $20.00].pdf",
        &["Invoice AC-1003", "Date of issue March 18, 2026", "Amount due $20.00 USD"],
    );
    put("AcmeCloud/Invoices/april.pdf", &["Invoice AC-1004", "Date of issue April 15, 2026", "Amount due $20.00 USD"]);
    put("AcmeCloud/Receipts/unrelated.pdf", &["Receipt AC-2000", "June 15, 2026", "Paid $20.00"]);
    put("Beta/BT-0009.pdf", &["Beta Tools LLC", "Invoice BT-0009", "2026-03-03", "Total USD 1,004.51"]);
    put("Beta/BT-0010.pdf", &["Beta Tools LLC", "Invoice BT-0010", "04/03/2026", "Total $1,004.51"]);
    root
}

#[test]
fn backfill_report_proposal_commit_and_compare() {
    let t = T::new();
    let root = docs(&t);
    let csv = t.tmp.path().join("legacy.csv");
    std::fs::write(&csv, sheet("15 Mar 2026", "AC-WRONG")).unwrap();
    let out_p = t.data.join("proposals/backfill.toml");
    let args = |csv: &std::path::Path| {
        vec![
            "import-legacy".to_string(),
            "--csv".into(),
            csv.to_str().unwrap().into(),
            "--docs".into(),
            root.to_str().unwrap().into(),
            "--year".into(),
            "2026".into(),
            "--out".into(),
            out_p.to_str().unwrap().into(),
        ]
    };
    let a = args(&csv);
    let out = t.ok(&a.iter().map(|s| s.as_str()).collect::<Vec<_>>());
    let report = t.read("proposals/backfill.report.md");
    assert!(out.contains("(9 adds, 3 merchants)"), "{out}");
    for needle in [
        "Rows: 9   Documents: 8",
        "Recomputed totals: expenses $2,209.02, deductible $1,797.22 (half-up per row)",
        "Sheet's own final totals: expenses $2,209.02, deductible $1,797.22",
        "## Merchants (3 new)",
        "- acme-cloud = \"Acme Cloud, Inc\" aliases [\"AcmeCloud\"]  templates: acme-pro",
        "- zen-filings = \"Zen Filings INC\"",
        "line 4: \"Zen Filings\" treated as another spelling of \"Zen Filings INC\" (DECISION)",
        "line 5: category typo \"(Office expenses) - subscriptins\" -> \"(Office expenses) - subscriptions\"",
        "line 6: category \"Yearly license for Beta Suite\" matches no configured category — used \"(Taxes and licenses) - software licenses\" from the merchant's other rows (DECISION)",
        "line 6: sheet running total $1,145.51 but rows sum to $1,144.51",
        "line 7: date 15 Mar 2026 not in AcmeCloud/Invoices/Acme Invoice AC-1003 [18 MAR 2026 - $20.00].pdf",
        "line 7: file name says 18 Mar 2026 but the sheet says 15 Mar 2026",
        "line 9: AcmeCloud/Invoices/april.pdf matched by amount and date, not by reference (sheet says \"AC-WRONG\") (DECISION)",
        "line 9: reference AC-WRONG not in AcmeCloud/Invoices/april.pdf",
        "line 4: NO DOCUMENT for 20 Jan 2026 Zen Filings $(25.00) (Refund - ZF-7701) (DECISION)",
        "line 10: NO DOCUMENT for 15 May 2026 Acme Cloud, Inc $20.00",
        "## Documents matching no row (1)\n- AcmeCloud/Receipts/unrelated.pdf",
    ] {
        assert!(report.contains(needle), "missing {needle:?} in report:\n{report}");
    }
    assert!(!report.contains("refund with no matching original charge"), "{report}");

    // The raw proposal is blocked exactly where the sheet disagrees with the documents.
    let p = out_p.to_str().unwrap();
    let (code, out) = t.run(&["check", p]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("E GROUND_DATE 2026-0006") && out.contains("E GROUND_DOCREF 2026-0008"), "{out}");
    assert_eq!(out.matches("\n  E ").count(), 2, "{out}");

    // Decisions applied to the sheet data (date from the PDF, reference from the PDF); rebuild.
    let fixed = t.tmp.path().join("legacy-fixed.csv");
    std::fs::write(&fixed, sheet("18 Mar 2026", "AC-1004")).unwrap();
    let a = args(&fixed);
    t.ok(&a.iter().map(|s| s.as_str()).collect::<Vec<_>>());
    let out = t.ok(&["check", p]);
    assert!(out.contains("Totals 2026: expenses $0.00 -> $2,209.02 (+$2,209.02), deductible $0.00 -> $1,797.22 (+$1,797.22)"), "{out}");
    let fp = T::fingerprint(&out);
    t.ok(&["commit", p, "--expect", &fp]);
    assert!(t.ok(&["verify"]).contains("VERIFIED"));
    let show = t.ok(&["show", "2026-0003"]);
    assert!(show.contains("Refund of:         2026-0001") && show.contains("No document:       Legacy sheet: Refund"), "{show}");
    let merchants = t.read("merchants.toml");
    assert!(merchants.contains("cadence = \"monthly\"") && merchants.contains("expected_amount = \"20.00\""), "{merchants}");

    // Compare with the original sheet: only the deliberate fixes differ.
    let out = t.ok(&["compare-legacy", "--csv", csv.to_str().unwrap(), "--year", "2026"]);
    assert!(
        out.contains("TOTAL      |    $2,209.02 |    $2,209.02 |     $0.00 |         $1,797.22 |         $1,797.22 |     $0.00"),
        "{out}"
    );
    assert!(out.contains("2026-0006 (line 7): date 15 Mar 2026 -> 18 Mar 2026"), "{out}");
    assert!(out.contains("(line 5): category \"(Office expenses) - subscriptins\" -> \"(Office expenses) - subscriptions\""), "{out}");
    assert!(out.contains("(line 6): category \"Yearly license for Beta Suite\""), "{out}");
    assert!(!out.contains("only in"), "{out}");

    // A second import into a non-empty year is refused.
    let a = args(&fixed);
    let (code, out) = t.run(&a.iter().map(|s| s.as_str()).collect::<Vec<_>>());
    assert_eq!(code, 2);
    assert!(out.contains("already has entries"), "{out}");
}

#[test]
fn rows_outside_year_are_refused() {
    let t = T::new();
    let root = docs(&t);
    let csv = t.tmp.path().join("legacy.csv");
    std::fs::write(&csv, sheet("15 Mar 2025", "AC-1004")).unwrap();
    let out_p = t.data.join("proposals/b.toml");
    let (code, out) = t.run(&[
        "import-legacy",
        "--csv",
        csv.to_str().unwrap(),
        "--docs",
        root.to_str().unwrap(),
        "--year",
        "2026",
        "--out",
        out_p.to_str().unwrap(),
    ]);
    assert_eq!(code, 2);
    assert!(out.contains("rows outside 2026: lines [7]"), "{out}");
}
