//! Merchant registry (`merchants.toml`): legal names, aliases, colours and
//! per-product templates that pre-fill recurring expenses.

use crate::money::{Cents, Pct};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Cadence {
    Monthly,
    Yearly,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Template {
    pub product: String,
    pub description: String,
    pub category: String,
    pub business_pct: Pct,
    pub payment: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cadence: Option<Cadence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_amount: Option<Cents>,
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub active: bool,
}

fn yes() -> bool {
    true
}
fn is_true(b: &bool) -> bool {
    *b
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Merchant {
    pub legal_name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    /// Row colour in the xlsx, `#RRGGBB`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub templates: BTreeMap<String, Template>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(transparent)]
pub struct Merchants(pub BTreeMap<String, Merchant>);

impl Merchants {
    pub fn load(data_dir: &Path) -> Result<Merchants> {
        let p = data_dir.join("merchants.toml");
        if !p.exists() {
            return Ok(Merchants::default());
        }
        let s = std::fs::read_to_string(&p)?;
        let m: Merchants = toml::from_str(&s).with_context(|| format!("parsing {}", p.display()))?;
        for (k, v) in &m.0 {
            validate_key(k)?;
            if let Some(c) = &v.color {
                parse_color(c).with_context(|| format!("merchant {k}"))?;
            }
        }
        Ok(m)
    }

    pub fn to_toml(&self) -> Result<String> {
        Ok(toml::to_string(self)?)
    }

    pub fn get(&self, key: &str) -> Option<&Merchant> {
        self.0.get(key)
    }

    pub fn legal_name(&self, key: &str) -> String {
        self.0.get(key).map(|m| m.legal_name.clone()).unwrap_or_else(|| format!("?{key}"))
    }

    /// Find a merchant key by legal name, alias or key, ignoring case and punctuation.
    pub fn resolve(&self, name: &str) -> Option<String> {
        let n = norm_name(name);
        if n.is_empty() {
            return None;
        }
        for (k, m) in &self.0 {
            if norm_name(k) == n || norm_name(&m.legal_name) == n || m.aliases.iter().any(|a| norm_name(a) == n) {
                return Some(k.clone());
            }
        }
        None
    }
}

/// Lowercase alphanumerics only: "Zen Filings INC" == "Zen Filings Inc".
pub fn norm_name(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(|c| c.to_lowercase()).collect()
}

/// Keys and slugs: lowercase, `a-z0-9-`.
pub fn slugify(s: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

pub fn validate_key(k: &str) -> Result<()> {
    if k.is_empty() || slugify(k) != k {
        bail!("invalid key {k:?}: use lowercase letters, digits and dashes");
    }
    Ok(())
}

pub fn parse_color(c: &str) -> Result<u32> {
    let h = c.strip_prefix('#').unwrap_or(c);
    if h.len() != 6 {
        bail!("colour must be #RRGGBB, got {c:?}");
    }
    Ok(u32::from_str_radix(h, 16)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_and_norm() {
        assert_eq!(slugify("Acme Cloud, PBC"), "acme-cloud-pbc");
        assert_eq!(slugify("  MailBox, LLC (Box1) "), "mailbox-llc-box1");
        assert_eq!(slugify("QZX7T4LM-0001"), "qzx7t4lm-0001");
        assert_eq!(norm_name("Zen Filings INC"), norm_name("Zen Filings Inc"));
        assert!(validate_key("acme").is_ok());
        assert!(validate_key("Acme").is_err());
    }

    #[test]
    fn resolve_by_alias() {
        let mut m = Merchants::default();
        m.0.insert(
            "domainco".into(),
            Merchant {
                legal_name: "DomainCo.com, LLC".into(),
                aliases: vec!["DomainCo Operating Company, LLC".into()],
                color: None,
                templates: BTreeMap::new(),
            },
        );
        assert_eq!(m.resolve("domainco operating company llc"), Some("domainco".into()));
        assert_eq!(m.resolve("DomainCo.com, LLC"), Some("domainco".into()));
        assert_eq!(m.resolve("Other"), None);
    }
}
