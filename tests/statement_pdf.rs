//! Statement PDFs: parsing, self-checks, import, split matches, credits and
//! bulk personal marking. Every statement here is synthetic.

mod support;

use bookkeeper::config::StatementFormat;
use bookkeeper::money::Cents;
use bookkeeper::statement_pdf::{Section, parse};
use jiff::civil::Date;
use support::{ACME, T, acme_invoice};

/// `left` padded so `amount` ends at column 100, like a statement's amount column.
fn row(left: &str, amount: &str) -> String {
    format!("{left:<width$}{amount}", width = 100 - amount.len())
}

fn d(y: i16, m: i8, day: i8) -> Date {
    Date::new(y, m, day).unwrap()
}

fn c(s: &str) -> Cents {
    Cents::parse(s).unwrap()
}

struct Amex {
    close: &'static str,
    days: u32,
    ending: &'static str,
    prev: &'static str,
    credits: &'static str,
    charges: &'static str,
    interest: &'static str,
    new: &'static str,
    credit_rows: Vec<(&'static str, &'static str, &'static str)>,
    charge_rows: Vec<(&'static str, &'static str, &'static str)>,
}

impl Amex {
    /// April: opening 10.00, a payment and an Acme refund, two Acme charges, interest.
    fn april() -> Amex {
        Amex {
            close: "04/30/26",
            days: 30,
            ending: "9-12345",
            prev: "$10.00",
            credits: "-$30.00",
            charges: "$60.00",
            interest: "$1.50",
            new: "$41.50",
            credit_rows: vec![("04/10/26*", "MOBILE PAYMENT - THANK YOU", "-$10.00"), ("04/23/26", "ACME CLOUD", "-$20.00")],
            charge_rows: vec![
                ("04/02/26", "ACME CLOUD                 SPRINGFIELD    ZZ", "$20.00"),
                ("04/21/26", "ACME CLOUD                 SPRINGFIELD    ZZ", "$40.00"),
            ],
        }
    }

    fn may() -> Amex {
        Amex {
            close: "05/31/26",
            days: 31,
            ending: "9-12345",
            prev: "$41.50",
            credits: "-$41.50",
            charges: "$12.00",
            interest: "$0.00",
            new: "$12.00",
            credit_rows: vec![("05/03/26*", "MOBILE PAYMENT - THANK YOU", "-$41.50")],
            charge_rows: vec![("05/10/26", "SOME SHOP                  SPRINGFIELD    ZZ", "$12.00")],
        }
    }

    fn lines(&self) -> Vec<String> {
        let plus = |s: &str| if s.starts_with('-') { s.to_string() } else { format!("+{s}") };
        let mut v = vec![
            format!("Example Business Card            Closing Date {}  Next Closing Date 12/31/26", self.close),
            format!("Account Ending {}", self.ending),
            row("New Balance", self.new),
            row("                                          Previous Balance", self.prev),
            row("Make your payment by the due date.        Payments/Credits", self.credits),
            row("                                          New Charges", &plus(self.charges)),
            row("                                          Fees", "+$0.00"),
            row("                                          Interest Charged", &plus(self.interest)),
            row("                                          New Balance", self.new),
            format!("                                          Days in Billing Period: {}", self.days),
            " Payments and Credits".into(),
            " Summary".into(),
            row("Total Payments and Credits", self.credits),
            " Detail        *Indicates posting date".into(),
            row("Payments", "Amount"),
        ];
        for (dt, desc, amt) in &self.credit_rows {
            v.push(row(&format!("{dt:<10}     {desc}"), amt));
            v.push("               EXAMPLE SECOND LINE".into());
        }
        v.extend([" New Charges".into(), " Summary".into(), row("Total New Charges", self.charges), " Detail".into(), row("", "Amount")]);
        for (dt, desc, amt) in &self.charge_rows {
            v.push(row(&format!("{dt:<10}     {desc}"), amt));
            v.push("               +10000000000".into());
        }
        v.extend([
            " Fees".into(),
            row("Total Fees for this Period", "$0.00"),
            " Interest Charged".into(),
            row("Interest Charge on Purchases", self.interest),
            row("Total Interest Charged for this Period", self.interest),
            " 2026 Fees and Interest Totals Year-to-Date".into(),
            row(" Total Fees in 2026", "$0.00"),
        ]);
        v
    }

    fn text(&self) -> String {
        self.lines().join("\n") + "\n"
    }
}

/// A Capital One style statement spanning the new year.
fn capone_text(prev: &str, cash_adv: &str, ending: &str) -> String {
    let lines = [
        format!("Example Rewards Card | Visa Signature ending in {ending}"),
        "Dec 10, 2025 - Jan 09, 2026 | 31 days in Billing Cycle".into(),
        "Account Summary".into(),
        row("Previous Balance", prev),
        row("Payments", "- $15.00"),
        row("Other Credits", "- $2.00"),
        row("Transactions", "+ $60.00"),
        row("Cash Advances", cash_adv),
        row("Fees Charged", "+ $0.00"),
        row("Interest Charged", "+ $0.00"),
        row("New Balance", "= $38.00"),
        "Previous Balance          Earned This Period".into(),
        format!("TEST HOLDER #{ending}: Payments, Credits and Adjustments"),
        row("Trans Date      Post Date          Description", "Amount"),
        row("Dec 20          Dec 20             EXAMPLE MOBILE PYMT", "- $15.00"),
        row("Jan 3           Jan 3              CREDIT-CASH BACK REWARD", "- $2.00"),
        format!("TEST HOLDER #{ending}: Transactions"),
        row("Trans Date      Post Date          Description", "Amount"),
        row("Dec 9           Dec 10             ACME CLOUD 555-0100 ZZ", "$20.00"),
        row("Dec 28          Dec 29             GROCERY STORE", "$40.00"),
        row(&format!("TEST HOLDER #{ending}: Total Transactions"), "$60.00"),
        row("Total Transactions for This Period", "$60.00"),
        "                    Fees".into(),
        row("Total Fees for This Period", "$0.00"),
        "                    Interest Charged".into(),
        row("Interest Charge on Purchases", "$0.00"),
        row("Total Interest for This Period", "$0.00"),
        "                    Totals Year-to-Date".into(),
    ];
    lines.join("\n") + "\n"
}

#[test]
fn amex_layout_parses_and_proves_itself() {
    let st = parse(StatementFormat::Amex, &Amex::april().text(), "12345").unwrap();
    assert_eq!((st.from, st.to), (d(2026, 4, 1), d(2026, 4, 30)));
    assert_eq!((st.opening, st.closing), (c("10.00"), c("41.50")));
    let got: Vec<_> = st.rows.iter().map(|r| (r.section, r.date, r.amount, r.description.as_str())).collect();
    assert_eq!(
        got,
        vec![
            (Section::Charges, d(2026, 4, 2), c("20.00"), "ACME CLOUD SPRINGFIELD ZZ"),
            (Section::Credits, d(2026, 4, 10), c("-10.00"), "MOBILE PAYMENT - THANK YOU"),
            (Section::Charges, d(2026, 4, 21), c("40.00"), "ACME CLOUD SPRINGFIELD ZZ"),
            (Section::Credits, d(2026, 4, 23), c("-20.00"), "ACME CLOUD"),
            // Undated interest becomes one row on the closing date.
            (Section::Interest, d(2026, 4, 30), c("1.50"), "INTEREST CHARGED"),
        ]
    );
}

#[test]
fn amex_refusals() {
    let err = |a: Amex, ending: &str| format!("{:#}", parse(StatementFormat::Amex, &a.text(), ending).unwrap_err());

    assert!(err(Amex::april(), "54321").contains("does not end with the configured"));
    assert!(err(Amex::april(), "123").contains("at least 4 digits"));
    let mut a = Amex::april();
    a.ending = "9-99999";
    assert!(err(a, "12345").contains("does not end with the configured"));

    // A row the parser missed or misread: the section no longer adds up.
    let mut a = Amex::april();
    a.charge_rows[1].2 = "$41.00";
    assert!(err(a, "12345").contains("Charges: the rows add up to $61.00 but the statement prints $60.00"));
    let mut a = Amex::april();
    a.credit_rows.pop();
    assert!(err(a, "12345").contains("Credits: the rows add up to $(10.00)"));

    // Totals agree with the rows but the balances do not chain.
    let mut a = Amex::april();
    a.new = "$41.00";
    assert!(err(a, "12345").contains("balances do not add up"));

    // A row dated after the closing date.
    let mut a = Amex::april();
    a.charge_rows[0].0 = "05/02/26";
    assert!(err(a, "12345").contains("outside the billing period"));

    // Missing period length.
    let text = Amex::april().text().replace("Days in Billing Period", "Days in period");
    assert!(format!("{:#}", parse(StatementFormat::Amex, &text, "12345").unwrap_err()).contains("Days in Billing Period"));

    // A dated row before any section: the layout changed.
    let text = format!("04/05/26      STRAY ROW          $1.00\n{}", Amex::april().text());
    assert!(format!("{:#}", parse(StatementFormat::Amex, &text, "12345").unwrap_err()).contains("outside the statement's sections"));
}

#[test]
fn capital_one_layout_across_new_year() {
    let st = parse(StatementFormat::CapitalOne, &capone_text("- $5.00", "+ $0.00", "9876"), "9876").unwrap();
    assert_eq!((st.from, st.to), (d(2025, 12, 10), d(2026, 1, 9)));
    assert_eq!((st.opening, st.closing), (c("-5.00"), c("38.00")));
    let got: Vec<_> = st.rows.iter().map(|r| (r.section, r.date, r.amount, r.description.as_str())).collect();
    assert_eq!(
        got,
        vec![
            // Bought the day before the cycle opened, posted on its first day.
            (Section::Charges, d(2025, 12, 9), c("20.00"), "ACME CLOUD 555-0100 ZZ"),
            (Section::Credits, d(2025, 12, 20), c("-15.00"), "EXAMPLE MOBILE PYMT"),
            (Section::Charges, d(2025, 12, 28), c("40.00"), "GROCERY STORE"),
            (Section::Credits, d(2026, 1, 3), c("-2.00"), "CREDIT-CASH BACK REWARD"),
        ]
    );
    // A positive previous balance does not add up with these rows.
    let e = parse(StatementFormat::CapitalOne, &capone_text("$5.00", "+ $0.00", "9876"), "9876").unwrap_err();
    assert!(format!("{e:#}").contains("balances do not add up"), "{e:#}");
    let e = parse(StatementFormat::CapitalOne, &capone_text("- $5.00", "+ $3.00", "9876"), "9876").unwrap_err();
    assert!(format!("{e:#}").contains("cash advances"), "{e:#}");
    let e = parse(StatementFormat::CapitalOne, &capone_text("- $5.00", "+ $0.00", "1111"), "9876").unwrap_err();
    assert!(format!("{e:#}").contains("does not end with the configured"), "{e:#}");
    let text = capone_text("- $5.00", "+ $0.00", "9876").replace("Dec 28          Dec 29 ", "Jan 28          Jan 29 ");
    let e = parse(StatementFormat::CapitalOne, &text, "9876").unwrap_err();
    assert!(format!("{e:#}").contains("outside the billing cycle"), "{e:#}");
}

fn write_pdf(t: &T, name: &str, lines: &[String]) -> String {
    let p = t.tmp.path().join(name);
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    std::fs::write(&p, support::pdf::make_pdf_mono(&refs)).unwrap();
    p.to_str().unwrap().to_string()
}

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

#[test]
fn strict_account_from_statement_pdfs() {
    let t = T::new();
    t.apply("m.toml", ACME);
    add(&t, 1, "2026-04-02", "April 2, 2026", "biz");
    add(&t, 2, "2026-04-21", "April 21, 2026", "biz");
    add(&t, 3, "2026-04-21", "April 21, 2026", "biz");
    let april = write_pdf(&t, "april.pdf", &Amex::april().lines());
    let may = write_pdf(&t, "may.pdf", &Amex::may().lines());

    // Dry run: full report, nothing written.
    let out = t.ok(&["statements", "import", "biz", "--dry-run", "--pdf", &april, &may]);
    assert!(out.contains("april.pdf: 2026-04-01..2026-04-30, balance $10.00 -> $41.50, 5 rows"), "{out}");
    assert!(out.contains("may.pdf: 2026-05-01..2026-05-31, balance $41.50 -> $12.00, 2 rows"), "{out}");
    assert!(out.contains("ignored  2026-04-10   $(10.00) MOBILE PAYMENT - THANK YOU"), "{out}");
    assert!(out.contains("7 new transactions (2 auto-ignored), 0 already known."), "{out}");
    assert!(out.contains("Coverage for biz: 2026-04-01 to 2026-05-31 in 2 import(s)") && !out.contains("gap:"), "{out}");
    assert!(out.contains("Dry run: nothing was written."), "{out}");
    assert!(!t.data.join("ledger/transactions.toml").exists());

    let out = t.ok(&["statements", "import", "biz", "--pdf", &april]);
    assert!(out.contains("5 new transactions (1 auto-ignored)") && out.contains("Committed"), "{out}");
    let tx = t.read("ledger/transactions.toml");
    assert!(tx.contains("opening = \"10.00\"") && tx.contains("closing = \"41.50\"") && tx.contains("kind = \"card-statement\""), "{tx}");
    // The same file again is skipped; a statement overlapping April is refused.
    assert!(t.ok(&["statements", "import", "biz", "--pdf", &april]).contains("april.pdf: already imported, skipped."));
    let mut mid = Amex::may();
    mid.close = "04/15/26";
    mid.days = 30;
    mid.charge_rows[0].0 = "04/10/26";
    mid.credit_rows[0].0 = "04/03/26";
    let mid = write_pdf(&t, "mid.pdf", &mid.lines());
    let (code, out) = t.run(&["statements", "import", "biz", "--pdf", &mid]);
    assert_ne!(code, 0);
    assert!(out.contains("overlaps the import 2026-04-01..2026-04-30"), "{out}");
    // A wrong account number is refused before anything is written.
    let mut other = Amex::may();
    other.ending = "9-55555";
    let other = write_pdf(&t, "other.pdf", &other.lines());
    let (code, out) = t.run(&["statements", "import", "biz", "--pdf", &other]);
    assert_ne!(code, 0);
    assert!(out.contains("other.pdf: refused") && out.contains("does not end with the configured"), "{out}");
    // A gap in coverage is reported.
    let mut july = Amex::may();
    july.close = "07/31/26";
    july.prev = "$12.00";
    july.new = "$12.00";
    july.credits = "-$12.00";
    july.credit_rows[0] = ("07/03/26", "MOBILE PAYMENT - THANK YOU", "-$12.00");
    july.charge_rows[0].0 = "07/10/26";
    let july = write_pdf(&t, "july.pdf", &july.lines());
    let out = t.ok(&["statements", "import", "biz", "--dry-run", "--pdf", &july]);
    assert!(out.contains("gap: nothing imported for 2026-05-01..2026-06-30"), "{out}");

    // The April credit is an Acme refund; its only document is the statement.
    let stmt_sha = bookkeeper::ledger::sha256_hex(&std::fs::read(&april).unwrap());
    t.apply(
        "refund.toml",
        &format!(
            "[[add]]\ndate = 2026-04-23\nmerchant = \"acme\"\ntemplate = \"pro\"\namount = \"-20.00\"\npayment = \"biz\"\ndoc_ref = \"ACME-0001\"\nrefund_of = \"2026-0001\"\noverrides = [{{ check = \"GROUND_DOCREF\", reason = \"the refund appears only on the card statement\" }}]\ndocuments = [{{ existing = \"{}\", kind = \"card-statement\" }}]\n",
            &stmt_sha[..16]
        ),
    );

    // Unmatched in both directions, including the refund credit.
    let (code, out) = t.run(&["verify"]);
    assert_eq!(code, 1);
    assert!(out.contains("is a credit with no refund entry"), "{out}");

    // One charge paying two invoices is proposed as a split.
    let out = t.ok(&["reconcile", "--account", "biz"]);
    assert!(out.contains("Proposed matches: 3"), "{out}");
    assert!(out.contains("Transactions with no entry (need an entry or a mark_txn): 1") && out.contains("INTEREST CHARGED"), "{out}");
    let p = t.data.join("proposals/2026-12-07-reconcile-biz.toml");
    let body = std::fs::read_to_string(&p).unwrap();
    assert!(
        body.contains("expenses = [\n    \"2026-0002\",\n    \"2026-0003\",\n]")
            || body.contains("expenses = [\"2026-0002\", \"2026-0003\"]"),
        "{body}"
    );
    // Bulk personal marking is for ledger_only accounts only.
    let (code, out) = t.run(&["reconcile", "--account", "biz", "--mark-rest-personal", "x"]);
    assert_ne!(code, 0);
    assert!(out.contains("only ledger_only accounts"), "{out}");

    let interest = out_txn(&t.ok(&["reconcile", "--account", "biz"]), "INTEREST CHARGED");
    let body = format!("{body}\n[[mark_txn]]\ntxn = \"{interest}\"\nstatus = \"ignored\"\nreason = \"card interest: not deducted here\"\n");
    std::fs::write(&p, &body).unwrap();
    let out = t.ok(&["check", p.to_str().unwrap()]);
    let fp = T::fingerprint(&out);
    t.ok(&["commit", p.to_str().unwrap(), "--expect", &fp]);
    let v = t.ok(&["verify"]);
    assert!(v.contains("Result: VERIFIED"), "{v}");
    let show = t.ok(&["show", "2026-0003"]);
    assert!(show.contains("Card transaction:") && show.contains("$40.00"), "{show}");

    // A split whose parts do not add up is refused.
    let tx = t.read("ledger/transactions.toml");
    let id40 = tx.lines().find(|l| l.contains("id = \"biz:2026-04-21:40.00")).unwrap().split('"').nth(1).unwrap().to_string();
    let bad = t.proposal("bad.toml", &format!("[[link_txn]]\ntxn = \"{id40}\"\nexpenses = [\"2026-0002\"]\n"));
    let (code, out) = t.run(&["check", bad.to_str().unwrap()]);
    assert_eq!(code, 1);
    assert!(out.contains("is $40.00 but the entry is $20.00"), "{out}");
    let bad = t.proposal("bad2.toml", &format!("[[link_txn]]\ntxn = \"{id40}\"\nexpense = \"2026-0002\"\nexpenses = [\"2026-0003\"]\n"));
    let (code, out) = t.run(&["check", bad.to_str().unwrap()]);
    assert_eq!(code, 1);
    assert!(out.contains("give exactly one of `expense` or `expenses`"), "{out}");
}

fn out_txn(out: &str, needle: &str) -> String {
    out.lines()
        .find(|l| l.contains(needle))
        .unwrap_or_else(|| panic!("{needle} not in:\n{out}"))
        .split_whitespace()
        .next()
        .unwrap()
        .to_string()
}

#[test]
fn ledger_only_account_marks_the_rest_personal() {
    let t = T::new();
    t.apply("m.toml", ACME);
    add(&t, 1, "2026-03-04", "March 4, 2026", "mixed");
    let text = capone_text("- $5.00", "+ $0.00", "9876")
        .replace("Dec 10, 2025 - Jan 09, 2026", "Mar 05, 2026 - Apr 04, 2026")
        .replace("Dec 20          Dec 20 ", "Mar 20          Mar 20 ")
        .replace("Jan 3           Jan 3  ", "Apr 3           Apr 3  ")
        .replace("Dec 9           Dec 10 ", "Mar 4           Mar 5  ")
        .replace("Dec 28          Dec 29 ", "Mar 28          Mar 29 ");
    let lines: Vec<String> = text.lines().map(str::to_string).collect();
    let pdf = write_pdf(&t, "capone.pdf", &lines);
    let out = t.ok(&["statements", "import", "mixed", "--pdf", &pdf]);
    assert!(out.contains("capone.pdf: 2026-03-05..2026-04-04, balance $(5.00) -> $38.00, 4 rows"), "{out}");
    assert!(out.contains("4 new transactions (2 auto-ignored)"), "{out}");

    let (code, out) = t.run(&["reconcile", "--mark-rest-personal", "x"]);
    assert_ne!(code, 0);
    assert!(out.contains("needs --account"), "{out}");
    let out = t.ok(&["reconcile", "--account", "mixed", "--mark-rest-personal", "personal charge: no business receipt"]);
    assert!(out.contains("Proposed matches: 1") && out.contains("Proposed: mark the 1 transactions above personal."), "{out}");
    let p = t.data.join("proposals/2026-12-07-reconcile-mixed.toml");
    let body = std::fs::read_to_string(&p).unwrap();
    assert!(body.contains("status = \"personal\"") && !body.contains("GROCERY"), "{body}");
    let out = t.ok(&["check", p.to_str().unwrap()]);
    let fp = T::fingerprint(&out);
    t.ok(&["commit", p.to_str().unwrap(), "--expect", &fp]);
    let tx = t.read("ledger/transactions.toml");
    assert!(tx.contains("reason = \"personal charge: no business receipt\"") && tx.contains("expenses = [\"2026-0001\"]"), "{tx}");
    let v = t.ok(&["verify"]);
    assert!(v.contains("Result: VERIFIED"), "{v}");
    let out = t.ok(&["reconcile", "--account", "mixed"]);
    assert!(out.contains("Proposed matches: 0") && out.contains("(probably personal; mark them): 0"), "{out}");
}

/// Ledgers written before split links used `expense = "<id>"`; they still load.
#[test]
fn old_single_expense_links_still_read() {
    let toml = "[[txn]]\nid = \"a:1\"\naccount = \"biz\"\ndate = \"2026-04-02\"\namount = \"20.00\"\ndescription = \"X\"\nstatus = \"matched\"\nexpense = \"2026-0001\"\n";
    let t: bookkeeper::ledger::Transactions = toml::from_str(toml).unwrap();
    assert_eq!(t.txns[0].expenses, vec!["2026-0001".to_string()]);
    assert!(t.to_toml().unwrap().contains("expenses = [\"2026-0001\"]"));
}
