// Shared fixtures for integration tests. Everything here is synthetic.
#![allow(dead_code)]

pub mod fake_s3;
pub mod pdf;

use assert_cmd::Command;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

pub const TODAY: &str = "2026-12-07";

pub const CONFIG: &str = r#"business_name = "Test Co"

[categories]
"office.subscriptions" = "(Office expenses) - subscriptions"
"office.api_tokens" = "(Office expenses) - API tokens"
"office.cloud_compute" = "(Office expenses) - Cloud Compute"
"legal.llc_compliance" = "(Legal and professional fees) - LLC compliance"
"taxes.software_licenses" = "(Taxes and licenses) - software licenses"

[accounts.biz]
label = "Business card"
reconcile = "strict"
ignore_patterns = ["PAYMENT RECEIVED", "MOBILE PAYMENT"]
statement = "amex"
account_ending = "12345"
[accounts.biz.csv]
date = "Date"
date_format = "%m/%d/%Y"
description = "Description"
amount = "Amount"

[accounts.mixed]
label = "Mixed card"
reconcile = "ledger_only"
ignore_patterns = ["MOBILE PYMT", "CASH BACK REWARD"]
statement = "capital_one"
account_ending = "9876"
[accounts.mixed.csv]
date = "Transaction Date"
date_format = "%Y-%m-%d"
description = "Description"
debit = "Debit"
credit = "Credit"

[payments.biz]
label = "Test Business Card - 0000"
account = "biz"

[payments.mixed]
label = "Test Mixed Virtual Card - 1111"
account = "mixed"
"#;

pub struct T {
    pub tmp: TempDir,
    pub data: PathBuf,
    pub cfg: PathBuf,
    pub store: Option<PathBuf>,
    pub r2_endpoint: Option<String>,
}

impl T {
    pub fn new() -> T {
        Self::build(false)
    }

    /// With a local directory acting as the remote store (docs/ locked).
    pub fn with_store() -> T {
        Self::build(true)
    }

    fn build(store: bool) -> T {
        let tmp = TempDir::new().unwrap();
        let data = tmp.path().join("data");
        let cfg = tmp.path().join("cfg");
        std::fs::create_dir_all(&cfg).unwrap();
        let store = store.then(|| tmp.path().join("store"));
        let t = T { tmp, data, cfg, store, r2_endpoint: None };
        t.bk(&["init", "--dir", t.data.to_str().unwrap(), "--business-name", "Test Co"]).assert().success();
        std::fs::write(t.data.join("config.toml"), CONFIG).unwrap();
        t.bk(&["config", "commit", "--reason", "test config"]).assert().success();
        t
    }

    pub fn use_r2(&mut self, endpoint: &str) {
        std::fs::write(
            self.cfg.join("r2.toml"),
            format!("account_id = \"acct\"\naccess_key_id = \"AKIDTEST\"\nsecret_access_key = \"SECRETVALUE123\"\nbucket = \"testbucket\"\nendpoint = \"{endpoint}\"\n"),
        )
        .unwrap();
        self.r2_endpoint = Some(endpoint.to_string());
    }

    pub fn bk(&self, args: &[&str]) -> Command {
        let mut c = Command::cargo_bin("bk").unwrap();
        c.args(args)
            .env("BOOKKEEPER_CONFIG_DIR", &self.cfg)
            .env("BOOKKEEPER_DATA", &self.data)
            .env("BOOKKEEPER_TODAY", TODAY)
            .env("BOOKKEEPER_NO_PUSH", "1")
            .env_remove("BOOKKEEPER_STORE");
        if let Some(s) = &self.store {
            c.env("BOOKKEEPER_STORE", format!("local:{}", s.display()));
        }
        c
    }

    /// Run bk, return (exit code, stdout+stderr).
    pub fn run(&self, args: &[&str]) -> (i32, String) {
        let o = self.bk(args).output().unwrap();
        let mut s = String::from_utf8_lossy(&o.stdout).to_string();
        s.push_str(&String::from_utf8_lossy(&o.stderr));
        (o.status.code().unwrap_or(-1), s)
    }

    pub fn ok(&self, args: &[&str]) -> String {
        let (code, out) = self.run(args);
        assert_eq!(code, 0, "bk {args:?} failed:\n{out}");
        out
    }

    pub fn pdf(&self, name: &str, lines: &[&str]) -> PathBuf {
        let dir = self.tmp.path().join("in");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, pdf::make_pdf(lines)).unwrap();
        p
    }

    /// Ingest and return the 16-char staged prefix.
    pub fn ingest(&self, p: &Path) -> String {
        let out = self.ok(&["ingest", "--brief", p.to_str().unwrap()]);
        let line = out.lines().find(|l| l.starts_with("sha256:")).unwrap();
        line.split_whitespace().nth(1).unwrap()[..16].to_string()
    }

    pub fn proposal(&self, name: &str, body: &str) -> PathBuf {
        let p = self.data.join("proposals").join(name);
        std::fs::write(&p, body).unwrap();
        p
    }

    pub fn fingerprint(out: &str) -> String {
        out.lines().find_map(|l| l.strip_prefix("Fingerprint: ")).expect("fingerprint").trim().to_string()
    }

    /// check + commit; panics unless both succeed.
    pub fn apply(&self, name: &str, body: &str) -> String {
        let p = self.proposal(name, body);
        let ps = p.to_str().unwrap().to_string();
        let out = self.ok(&["check", &ps]);
        let fp = Self::fingerprint(&out);
        self.ok(&["commit", &ps, "--expect", &fp])
    }

    pub fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.data.join(rel)).unwrap()
    }
}

/// Standard merchant used by many tests.
pub const ACME: &str = r##"
[[add_merchant]]
key = "acme"
legal_name = "Acme Cloud, Inc"
aliases = ["Acme Cloud Incorporated"]
color = "#CFE2F3"
[add_merchant.templates.pro]
product = "Acme Pro"
description = "Monthly subscription for Acme Pro."
category = "office.subscriptions"
business_pct = "90"
payment = "biz"
notes = "Hosting for the product."
cadence = "monthly"
expected_amount = "20.00"
"##;

pub fn acme_invoice(t: &T, n: u32, date_long: &str, amount: &str) -> PathBuf {
    t.pdf(
        &format!("acme-{n}.pdf"),
        &[
            "Acme Cloud, Inc",
            &format!("Invoice number ACME-{n:04}"),
            &format!("Date of issue {date_long}"),
            "Acme Pro subscription",
            &format!("Amount due ${amount} USD"),
        ],
    )
}
