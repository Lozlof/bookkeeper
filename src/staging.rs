//! Document ingestion: fingerprint, stage, extract text with `pdftotext`.

use crate::ledger::{Book, sha256_hex, write_atomic};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StagedMeta {
    pub sha256: String,
    pub original_name: String,
    pub size: u64,
    pub pages: u32,
}

#[derive(Debug, Clone)]
pub struct Staged {
    pub meta: StagedMeta,
    pub pdf: PathBuf,
}

pub fn staging_dir(dir: &Path) -> PathBuf {
    dir.join("staging")
}

fn cache_dir(dir: &Path) -> PathBuf {
    dir.join("cache").join("text")
}

/// Extract text from a PDF with `pdftotext -layout`.
pub fn pdftotext(path: &Path) -> Result<String> {
    let out = Command::new("pdftotext")
        .arg("-layout")
        .arg("-enc")
        .arg("UTF-8")
        .arg(path)
        .arg("-")
        .output()
        .context("running pdftotext (install poppler-utils)")?;
    if !out.status.success() {
        bail!("pdftotext failed on {}: {}", path.display(), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// Text of a document by hash, cached under `cache/text/<sha>.txt`.
pub fn text_for(dir: &Path, sha: &str, pdf: &Path) -> Result<String> {
    let cache = cache_dir(dir).join(format!("{sha}.txt"));
    if cache.exists() {
        return Ok(std::fs::read_to_string(&cache)?);
    }
    let t = pdftotext(pdf)?;
    write_atomic(&cache, t.as_bytes())?;
    Ok(t)
}

pub fn is_pdf(bytes: &[u8]) -> bool {
    bytes.len() > 5 && bytes[..1024.min(bytes.len())].windows(5).any(|w| w == b"%PDF-")
}

#[derive(Debug)]
pub struct IngestResult {
    pub meta: StagedMeta,
    pub text: String,
    /// Where this exact file already lives, if anywhere.
    pub duplicate_of: Option<String>,
}

/// Stage one file. Re-staging identical bytes is a no-op and is reported.
pub fn ingest_bytes(book: &Book, bytes: &[u8], original_name: &str) -> Result<IngestResult> {
    if !is_pdf(bytes) {
        bail!("{original_name}: not a PDF (print emails to PDF first)");
    }
    let dir = &book.dir;
    let sha = sha256_hex(bytes);
    let sdir = staging_dir(dir);
    std::fs::create_dir_all(&sdir)?;
    let pdf = sdir.join(format!("{sha}.pdf"));
    let meta_path = sdir.join(format!("{sha}.toml"));
    let mut duplicate_of = None;
    if let Some(link) = book.doc_index().get(&sha) {
        duplicate_of = Some(format!("already in ledger as {}", link.key));
        for e in book.all_expenses() {
            if e.documents.iter().any(|d| d.sha256 == sha) {
                duplicate_of = Some(format!("already in ledger: {} ({})", e.id, link.key));
                break;
            }
        }
    } else if pdf.exists() {
        duplicate_of = Some("already staged".to_string());
    }
    if !pdf.exists() {
        write_atomic(&pdf, bytes)?;
    }
    let text = text_for(dir, &sha, &pdf)?;
    let pages = text.matches('\x0c').count().max(1) as u32;
    let meta = if meta_path.exists() {
        toml::from_str(&std::fs::read_to_string(&meta_path)?)?
    } else {
        let m = StagedMeta { sha256: sha.clone(), original_name: original_name.to_string(), size: bytes.len() as u64, pages };
        write_atomic(&meta_path, toml::to_string(&m)?.as_bytes())?;
        m
    };
    Ok(IngestResult { meta, text, duplicate_of })
}

pub fn ingest_path(book: &Book, path: &Path) -> Result<IngestResult> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    ingest_bytes(book, &bytes, &name)
}

/// All staged documents, by sha.
pub fn list_staged(dir: &Path) -> Result<BTreeMap<String, Staged>> {
    let mut m = BTreeMap::new();
    let sdir = staging_dir(dir);
    if !sdir.exists() {
        return Ok(m);
    }
    for e in std::fs::read_dir(&sdir)? {
        let p = e?.path();
        if p.extension().is_some_and(|x| x == "toml") {
            let meta: StagedMeta = toml::from_str(&std::fs::read_to_string(&p)?).with_context(|| format!("parsing {}", p.display()))?;
            let pdf = sdir.join(format!("{}.pdf", meta.sha256));
            if pdf.exists() {
                m.insert(meta.sha256.clone(), Staged { meta, pdf });
            }
        }
    }
    Ok(m)
}

/// Resolve a (possibly abbreviated, >= 8 hex chars) hash against a set of candidates.
pub fn resolve_prefix<'a, I: IntoIterator<Item = &'a String>>(prefix: &str, candidates: I) -> Result<Option<String>> {
    let p = prefix.trim().to_ascii_lowercase();
    if p.len() < 8 {
        bail!("document hash prefix {prefix:?} is too short (need at least 8 hex chars)");
    }
    let hits: Vec<&String> = candidates.into_iter().filter(|c| c.starts_with(&p)).collect();
    match hits.len() {
        0 => Ok(None),
        1 => Ok(Some(hits[0].clone())),
        _ => bail!("document hash prefix {prefix:?} is ambiguous"),
    }
}

/// Remove a staged document after it has been committed.
pub fn unstage(dir: &Path, sha: &str) -> Result<()> {
    let sdir = staging_dir(dir);
    for ext in ["pdf", "toml"] {
        let p = sdir.join(format!("{sha}.{ext}"));
        if p.exists() {
            std::fs::remove_file(p)?;
        }
    }
    Ok(())
}
