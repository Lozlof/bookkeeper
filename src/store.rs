//! Object storage for documents and exports: Cloudflare R2 (S3 API) or a local
//! directory (tests / offline). Keys under `docs/` are write-once.

use crate::config::R2Config;
use anyhow::{Result, anyhow, bail};
use rusty_s3::{Bucket, Credentials, S3Action, UrlStyle};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq)]
pub struct ObjMeta {
    pub size: u64,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ObjInfo {
    pub key: String,
    pub size: u64,
}

pub trait DocStore {
    fn name(&self) -> String;
    fn put(&self, key: &str, bytes: &[u8], sha256: &str, content_type: &str) -> Result<()>;
    fn head(&self, key: &str) -> Result<Option<ObjMeta>>;
    fn get(&self, key: &str) -> Result<Vec<u8>>;
    fn delete(&self, key: &str) -> Result<()>;
    fn list(&self, prefix: &str) -> Result<Vec<ObjInfo>>;
    fn presign_get(&self, key: &str, ttl: Duration) -> Result<String>;
}

pub fn content_type(key: &str) -> &'static str {
    if key.ends_with(".pdf") {
        "application/pdf"
    } else if key.ends_with(".csv") {
        "text/csv"
    } else if key.ends_with(".xlsx") {
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
    } else if key.ends_with(".toml") {
        "application/toml"
    } else {
        "application/octet-stream"
    }
}

/// Upload unless an identical object exists. An existing object with a
/// different hash under `docs/` is an error (documents are immutable).
pub fn put_if_absent(store: &dyn DocStore, key: &str, bytes: &[u8], sha256: &str) -> Result<bool> {
    if let Some(m) = store.head(key)? {
        if m.sha256.as_deref() == Some(sha256) || (m.sha256.is_none() && m.size == bytes.len() as u64) {
            return Ok(false);
        }
        if key.starts_with("docs/") {
            bail!("{key} already exists in {} with different content; documents are immutable", store.name());
        }
    }
    store.put(key, bytes, sha256, content_type(key))?;
    Ok(true)
}

/// A directory acting as a bucket (tests and offline use). `locked_prefix`
/// simulates an R2 bucket lock.
pub struct LocalStore {
    pub root: PathBuf,
    pub locked_prefix: Option<String>,
}

impl LocalStore {
    fn path(&self, key: &str) -> Result<PathBuf> {
        if key.split('/').any(|c| c == ".." || c.is_empty()) {
            bail!("bad key {key}");
        }
        Ok(self.root.join(key))
    }
    fn locked(&self, key: &str) -> bool {
        self.locked_prefix.as_deref().is_some_and(|p| key.starts_with(p))
    }
}

impl DocStore for LocalStore {
    fn name(&self) -> String {
        format!("local store {}", self.root.display())
    }
    fn put(&self, key: &str, bytes: &[u8], sha256: &str, _ct: &str) -> Result<()> {
        let p = self.path(key)?;
        if p.exists() && self.locked(key) {
            bail!("{key} is locked");
        }
        crate::ledger::write_atomic(&p, bytes)?;
        crate::ledger::write_atomic(
            &p.with_extension(format!("{}.sha256", p.extension().unwrap_or_default().to_string_lossy())),
            sha256.as_bytes(),
        )?;
        Ok(())
    }
    fn head(&self, key: &str) -> Result<Option<ObjMeta>> {
        let p = self.path(key)?;
        if !p.exists() {
            return Ok(None);
        }
        let side = p.with_extension(format!("{}.sha256", p.extension().unwrap_or_default().to_string_lossy()));
        Ok(Some(ObjMeta { size: std::fs::metadata(&p)?.len(), sha256: std::fs::read_to_string(side).ok() }))
    }
    fn get(&self, key: &str) -> Result<Vec<u8>> {
        Ok(std::fs::read(self.path(key)?)?)
    }
    fn delete(&self, key: &str) -> Result<()> {
        if self.locked(key) {
            bail!("delete refused: {key} is locked");
        }
        let p = self.path(key)?;
        if p.exists() {
            std::fs::remove_file(p)?;
        }
        Ok(())
    }
    fn list(&self, prefix: &str) -> Result<Vec<ObjInfo>> {
        let mut out = vec![];
        fn walk(dir: &std::path::Path, root: &std::path::Path, out: &mut Vec<ObjInfo>) -> Result<()> {
            if !dir.exists() {
                return Ok(());
            }
            for e in std::fs::read_dir(dir)? {
                let p = e?.path();
                if p.is_dir() {
                    walk(&p, root, out)?;
                } else if !p.to_string_lossy().ends_with(".sha256") {
                    let key = p.strip_prefix(root)?.to_string_lossy().replace('\\', "/");
                    out.push(ObjInfo { key, size: std::fs::metadata(&p)?.len() });
                }
            }
            Ok(())
        }
        walk(&self.root, &self.root, &mut out)?;
        out.retain(|o| o.key.starts_with(prefix));
        out.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(out)
    }
    fn presign_get(&self, key: &str, _ttl: Duration) -> Result<String> {
        Ok(format!("file://{}", self.path(key)?.display()))
    }
}

/// Cloudflare R2 via the S3 API (presigned requests, never logs credentials).
pub struct R2Store {
    bucket: Bucket,
    creds: Credentials,
    agent: ureq::Agent,
}

const SIGN_TTL: Duration = Duration::from_secs(600);

impl R2Store {
    pub fn new(cfg: &R2Config) -> Result<R2Store> {
        let endpoint = url::Url::parse(&cfg.endpoint()).map_err(|_| anyhow!("bad R2 endpoint"))?;
        let bucket = Bucket::new(endpoint, UrlStyle::Path, cfg.bucket.clone(), "auto").map_err(|e| anyhow!("bad bucket config: {e}"))?;
        let creds = Credentials::new(cfg.access_key_id.clone(), cfg.secret_access_key.clone());
        let agent: ureq::Agent =
            ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(60))).build().into();
        Ok(R2Store { bucket, creds, agent })
    }

    fn fail(&self, op: &str, key: &str, status: u16, body: &str) -> anyhow::Error {
        // Only the S3 error code is reported; URLs (which carry signatures) never are.
        let code = body.split("<Code>").nth(1).and_then(|s| s.split("</Code>").next()).unwrap_or("");
        anyhow!("R2 {op} {key}: HTTP {status} {code}")
    }
}

fn scrub(e: ureq::Error) -> anyhow::Error {
    // ureq errors may include the request URL; drop everything after '?'.
    let s = e.to_string();
    let s = match s.find('?') {
        Some(i) => format!("{}…", &s[..i]),
        None => s,
    };
    anyhow!("R2 request failed: {s}")
}

impl DocStore for R2Store {
    fn name(&self) -> String {
        format!("R2 bucket {}", self.bucket.name())
    }
    fn put(&self, key: &str, bytes: &[u8], sha256: &str, ct: &str) -> Result<()> {
        let mut a = self.bucket.put_object(Some(&self.creds), key);
        a.headers_mut().insert("x-amz-meta-sha256", sha256.to_string());
        a.headers_mut().insert("content-type", ct.to_string());
        let url = a.sign(SIGN_TTL);
        let mut resp =
            self.agent.put(url.as_str()).header("x-amz-meta-sha256", sha256).header("content-type", ct).send(bytes).map_err(scrub)?;
        let st = resp.status().as_u16();
        if !(200..300).contains(&st) {
            let body = resp.body_mut().read_to_string().unwrap_or_default();
            return Err(self.fail("PUT", key, st, &body));
        }
        Ok(())
    }
    fn head(&self, key: &str) -> Result<Option<ObjMeta>> {
        let url = self.bucket.head_object(Some(&self.creds), key).sign(SIGN_TTL);
        let resp = self.agent.head(url.as_str()).call().map_err(scrub)?;
        let st = resp.status().as_u16();
        if st == 404 {
            return Ok(None);
        }
        if !(200..300).contains(&st) {
            return Err(self.fail("HEAD", key, st, ""));
        }
        let h = resp.headers();
        let size = h.get("content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()).unwrap_or(0);
        let sha256 = h.get("x-amz-meta-sha256").and_then(|v| v.to_str().ok()).map(|s| s.to_string());
        Ok(Some(ObjMeta { size, sha256 }))
    }
    fn get(&self, key: &str) -> Result<Vec<u8>> {
        let url = self.bucket.get_object(Some(&self.creds), key).sign(SIGN_TTL);
        let mut resp = self.agent.get(url.as_str()).call().map_err(scrub)?;
        let st = resp.status().as_u16();
        if !(200..300).contains(&st) {
            let body = resp.body_mut().read_to_string().unwrap_or_default();
            return Err(self.fail("GET", key, st, &body));
        }
        resp.body_mut().with_config().limit(200 * 1024 * 1024).read_to_vec().map_err(scrub)
    }
    fn delete(&self, key: &str) -> Result<()> {
        let url = self.bucket.delete_object(Some(&self.creds), key).sign(SIGN_TTL);
        let mut resp = self.agent.delete(url.as_str()).call().map_err(scrub)?;
        let st = resp.status().as_u16();
        if !(200..300).contains(&st) {
            let body = resp.body_mut().read_to_string().unwrap_or_default();
            return Err(self.fail("DELETE", key, st, &body));
        }
        Ok(())
    }
    fn list(&self, prefix: &str) -> Result<Vec<ObjInfo>> {
        let mut out = vec![];
        let mut token: Option<String> = None;
        loop {
            let mut a = self.bucket.list_objects_v2(Some(&self.creds));
            a.with_prefix(prefix.to_string());
            if let Some(t) = &token {
                a.with_continuation_token(t.clone());
            }
            let url = a.sign(SIGN_TTL);
            let mut resp = self.agent.get(url.as_str()).call().map_err(scrub)?;
            let st = resp.status().as_u16();
            let body = resp.body_mut().read_to_string().map_err(scrub)?;
            if !(200..300).contains(&st) {
                return Err(self.fail("LIST", prefix, st, &body));
            }
            let parsed = rusty_s3::actions::ListObjectsV2::parse_response(&body).map_err(|e| anyhow!("bad list response: {e}"))?;
            for c in parsed.contents {
                out.push(ObjInfo { key: c.key, size: c.size.unwrap_or(0) });
            }
            match parsed.next_continuation_token {
                Some(t) => token = Some(t),
                None => break,
            }
        }
        out.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(out)
    }
    fn presign_get(&self, key: &str, ttl: Duration) -> Result<String> {
        Ok(self.bucket.get_object(Some(&self.creds), key).sign(ttl).to_string())
    }
}

/// The configured store. An explicit `BOOKKEEPER_STORE` always wins, so a
/// scratch or dry-run data dir can never reach the real bucket:
/// `local:<dir>` (a directory with the same lock rules) or `none`.
/// Otherwise R2 if `r2.toml` exists, else none.
pub fn open() -> Result<Option<Box<dyn DocStore>>> {
    if let Ok(s) = std::env::var("BOOKKEEPER_STORE") {
        if let Some(dir) = s.strip_prefix("local:").filter(|d| !d.is_empty()) {
            return Ok(Some(Box::new(LocalStore { root: PathBuf::from(dir), locked_prefix: Some("docs/".into()) })));
        }
        if s == "none" {
            return Ok(None);
        }
        bail!("BOOKKEEPER_STORE must be `local:<dir>` or `none`");
    }
    match R2Config::load()? {
        Some(c) => Ok(Some(Box::new(R2Store::new(&c)?))),
        None => Ok(None),
    }
}
