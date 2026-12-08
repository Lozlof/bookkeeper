//! Configuration: app config (where the data lives), R2 credentials, and the
//! business config stored in the private data repo.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Directory holding `config.toml` and `r2.toml`.
/// `BOOKKEEPER_CONFIG_DIR` overrides `~/.config/bookkeeper` (tests always set it).
pub fn config_dir() -> PathBuf {
    if let Ok(d) = std::env::var("BOOKKEEPER_CONFIG_DIR") {
        return PathBuf::from(d);
    }
    home().join(".config").join("bookkeeper")
}

fn home() -> PathBuf {
    std::env::var("HOME").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("."))
}

pub fn expand_tilde(p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/") {
        home().join(rest)
    } else if p == "~" {
        home()
    } else {
        PathBuf::from(p)
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct AppConfig {
    #[serde(default)]
    pub data_dir: Option<String>,
    /// Push the data repo after each commit (default true).
    #[serde(default)]
    pub push: Option<bool>,
}

impl AppConfig {
    pub fn load() -> Result<AppConfig> {
        let p = config_dir().join("config.toml");
        if !p.exists() {
            return Ok(AppConfig::default());
        }
        let s = std::fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?;
        toml::from_str(&s).with_context(|| format!("parsing {}", p.display()))
    }

    /// `BOOKKEEPER_DATA` overrides the configured data dir.
    pub fn data_dir(&self) -> Result<PathBuf> {
        if let Ok(d) = std::env::var("BOOKKEEPER_DATA") {
            return Ok(PathBuf::from(d));
        }
        match &self.data_dir {
            Some(d) => Ok(expand_tilde(d)),
            None => bail!("no data dir configured: set data_dir in {}/config.toml or BOOKKEEPER_DATA", config_dir().display()),
        }
    }

    pub fn push(&self) -> bool {
        if std::env::var("BOOKKEEPER_NO_PUSH").is_ok() {
            return false;
        }
        self.push.unwrap_or(true)
    }
}

/// R2 credentials. The secret never leaves this struct except to sign requests.
#[derive(Clone, Deserialize)]
pub struct R2Config {
    pub account_id: String,
    pub access_key_id: String,
    pub secret_access_key: String,
    pub bucket: String,
    /// Override the endpoint (tests point this at a local fake S3).
    #[serde(default)]
    pub endpoint: Option<String>,
}

impl std::fmt::Debug for R2Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("R2Config").field("bucket", &self.bucket).finish_non_exhaustive()
    }
}

impl R2Config {
    pub fn load() -> Result<Option<R2Config>> {
        let p = config_dir().join("r2.toml");
        if !p.exists() {
            return Ok(None);
        }
        let s = std::fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?;
        // Never include file contents in errors.
        let c: R2Config = toml::from_str(&s).map_err(|_| anyhow::anyhow!("{} is not valid TOML (values must be quoted)", p.display()))?;
        Ok(Some(c))
    }

    pub fn endpoint(&self) -> String {
        self.endpoint.clone().unwrap_or_else(|| format!("https://{}.r2.cloudflarestorage.com", self.account_id))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReconcileMode {
    /// Every charge must match an entry and every entry a charge (business-only card).
    Strict,
    /// Every entry must match a charge; other charges may be personal.
    LedgerOnly,
    None,
}

/// How to read an account's transaction CSV export.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct CsvMapping {
    pub date: String,
    /// jiff strptime format, e.g. `%m/%d/%Y`.
    pub date_format: String,
    pub description: String,
    /// Single signed amount column...
    #[serde(default)]
    pub amount: Option<String>,
    /// ...or separate debit/credit columns.
    #[serde(default)]
    pub debit: Option<String>,
    #[serde(default)]
    pub credit: Option<String>,
    /// For a single amount column: true if charges are positive (Amex style).
    #[serde(default = "yes")]
    pub charges_positive: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Account {
    pub label: String,
    pub reconcile: ReconcileMode,
    #[serde(default)]
    pub csv: Option<CsvMapping>,
    /// Descriptions matching any of these (case-insensitive substring) are
    /// auto-ignored on import (card payments, autopay credits...).
    #[serde(default)]
    pub ignore_patterns: Vec<String>,
    /// Layout of the issuer's monthly statement PDF, for `bk statements import --pdf`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statement: Option<StatementFormat>,
    /// Last digits of the account number as printed on the statement. A PDF
    /// whose account number does not end with this is refused. Private data:
    /// lives only in the data repo's config.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_ending: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StatementFormat {
    /// American Express business card statement.
    Amex,
    /// Capital One credit card statement.
    CapitalOne,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct PaymentMethod {
    /// Exactly as shown in the sheet, e.g. "American Express Blue Business Cash - 00000".
    pub label: String,
    pub account: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Tolerances {
    #[serde(default = "default_window")]
    pub reconcile_window_days: i64,
    #[serde(default = "default_grace")]
    pub gap_grace_days: i64,
}

fn default_window() -> i64 {
    5
}
fn default_grace() -> i64 {
    7
}

impl Default for Tolerances {
    fn default() -> Self {
        Tolerances { reconcile_window_days: default_window(), gap_grace_days: default_grace() }
    }
}

/// `config.toml` in the private data repo.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct DataConfig {
    /// Used in export file names and sheet titles, e.g. "Example LLC".
    pub business_name: String,
    /// key -> exact sheet label.
    pub categories: BTreeMap<String, String>,
    pub accounts: BTreeMap<String, Account>,
    pub payments: BTreeMap<String, PaymentMethod>,
    #[serde(default)]
    pub tolerances: Tolerances,
}

impl DataConfig {
    pub fn load(data_dir: &Path) -> Result<DataConfig> {
        let p = data_dir.join("config.toml");
        let s = std::fs::read_to_string(&p).with_context(|| format!("reading {} (run `bk init`?)", p.display()))?;
        let c: DataConfig = toml::from_str(&s).with_context(|| format!("parsing {}", p.display()))?;
        c.validate()?;
        Ok(c)
    }

    pub fn validate(&self) -> Result<()> {
        for (k, p) in &self.payments {
            if !self.accounts.contains_key(&p.account) {
                bail!("payment {k:?} refers to unknown account {:?}", p.account);
            }
        }
        for (k, a) in &self.accounts {
            if let Some(m) = &a.csv
                && m.amount.is_none()
                && (m.debit.is_none() || m.credit.is_none())
            {
                bail!("account {k:?}: csv mapping needs `amount` or both `debit` and `credit`");
            }
        }
        Ok(())
    }

    pub fn category_label(&self, key: &str) -> String {
        self.categories.get(key).cloned().unwrap_or_else(|| format!("?{key}"))
    }

    pub fn payment_label(&self, key: &str) -> String {
        self.payments.get(key).map(|p| p.label.clone()).unwrap_or_else(|| format!("?{key}"))
    }

    pub fn payment_account(&self, key: &str) -> Option<&str> {
        self.payments.get(key).map(|p| p.account.as_str())
    }

    /// Starter config written by `bk init`. Placeholders only; real labels are filled in privately.
    pub fn starter(business_name: &str) -> DataConfig {
        let categories = [
            ("office.subscriptions", "(Office expenses) - subscriptions"),
            ("office.api_tokens", "(Office expenses) - API tokens"),
            ("office.cloud_compute", "(Office expenses) - Cloud Compute"),
            ("legal.llc_compliance", "(Legal and professional fees) - LLC compliance"),
            ("legal.notarization", "(Legal and professional fees) - notarization"),
            ("taxes.software_licenses", "(Taxes and licenses) - software licenses"),
            ("taxes.music_licenses", "(Taxes and licenses) - music licenses"),
            ("taxes.audio_licenses", "(Taxes and licenses) - audio licenses"),
        ]
        .into_iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
        let mut accounts = BTreeMap::new();
        accounts.insert(
            "card".to_string(),
            Account {
                label: "Business card".to_string(),
                reconcile: ReconcileMode::Strict,
                csv: Some(CsvMapping {
                    date: "Date".into(),
                    date_format: "%m/%d/%Y".into(),
                    description: "Description".into(),
                    amount: Some("Amount".into()),
                    debit: None,
                    credit: None,
                    charges_positive: true,
                }),
                ignore_patterns: vec!["PAYMENT RECEIVED".into(), "AUTOPAY".into()],
                statement: None,
                account_ending: None,
            },
        );
        let mut payments = BTreeMap::new();
        payments.insert("card".to_string(), PaymentMethod { label: "Business card - 0000".into(), account: "card".into() });
        DataConfig { business_name: business_name.to_string(), categories, accounts, payments, tolerances: Tolerances::default() }
    }
}
