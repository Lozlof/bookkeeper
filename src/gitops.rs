//! Minimal git plumbing for the private data repo.

use anyhow::{Context, Result, bail};
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().context("running git")?;
    if !out.status.success() {
        bail!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

pub fn is_repo(dir: &Path) -> bool {
    dir.join(".git").exists()
}

pub fn init(dir: &Path) -> Result<()> {
    git(dir, &["init", "-q", "-b", "main"])?;
    Ok(())
}

/// Paths bk owns. Changes here that bk did not commit mean someone edited by hand.
pub const TRACKED: [&str; 4] = ["config.toml", "merchants.toml", "ledger", "proposals/applied"];

/// Uncommitted changes to tracked state (modified, deleted or untracked).
pub fn dirty(dir: &Path) -> Result<Vec<String>> {
    if !is_repo(dir) {
        return Ok(vec![]);
    }
    let mut args = vec!["status", "--porcelain", "--untracked-files=all", "--"];
    args.extend(TRACKED);
    let s = git(dir, &args)?;
    Ok(s.lines().map(|l| l.to_string()).filter(|l| !l.trim().is_empty()).collect())
}

pub fn head(dir: &Path) -> String {
    git(dir, &["rev-parse", "--short=12", "HEAD"]).map(|s| s.trim().to_string()).unwrap_or_else(|_| "(no commits)".to_string())
}

pub fn commit(dir: &Path, message: &str) -> Result<String> {
    let mut args = vec!["add", "-A", "--"];
    args.extend(TRACKED.iter().copied().filter(|p| dir.join(p).exists()));
    if dir.join(".gitignore").exists() {
        args.push(".gitignore");
    }
    git(dir, &args)?;
    let staged = git(dir, &["diff", "--cached", "--name-only"])?;
    if staged.trim().is_empty() {
        return Ok(head(dir));
    }
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=bookkeeper", "-c", "user.email=bookkeeper@localhost", "commit", "-q", "-F", "-"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut c| {
            use std::io::Write;
            c.stdin.take().unwrap().write_all(message.as_bytes())?;
            c.wait_with_output()
        })
        .context("running git commit")?;
    if !out.status.success() {
        bail!("git commit failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(head(dir))
}

pub fn has_remote(dir: &Path) -> bool {
    git(dir, &["remote"]).map(|s| !s.trim().is_empty()).unwrap_or(false)
}

pub fn push(dir: &Path) -> Result<()> {
    git(dir, &["push", "-q", "-u", "origin", "HEAD"])?;
    Ok(())
}
