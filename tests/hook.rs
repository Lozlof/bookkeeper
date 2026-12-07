//! The public repo's pre-commit hook blocks data files and denylisted strings.

use std::path::Path;
use std::process::Command;

fn git(dir: &Path, cfg: &Path, args: &[&str]) -> (bool, String) {
    let o = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@localhost", "-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .env("BOOKKEEPER_CONFIG_DIR", cfg)
        .output()
        .unwrap();
    (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

#[test]
fn pre_commit_hook() {
    let tmp = tempfile::TempDir::new().unwrap();
    let repo = tmp.path().join("repo");
    let cfg = tmp.path().join("cfg");
    std::fs::create_dir_all(repo.join(".githooks")).unwrap();
    std::fs::create_dir_all(repo.join("tests/golden")).unwrap();
    std::fs::create_dir_all(&cfg).unwrap();
    let hook = Path::new(env!("CARGO_MANIFEST_DIR")).join(".githooks/pre-commit");
    std::fs::copy(&hook, repo.join(".githooks/pre-commit")).unwrap();
    assert!(git(&repo, &cfg, &["init", "-q"]).0);
    assert!(git(&repo, &cfg, &["config", "core.hooksPath", ".githooks"]).0);

    // A PDF is refused.
    std::fs::write(repo.join("invoice.PDF"), b"%PDF-1.4").unwrap();
    git(&repo, &cfg, &["add", "-f", "invoice.PDF"]);
    let (ok, out) = git(&repo, &cfg, &["commit", "-q", "-m", "x"]);
    assert!(!ok && out.contains("refusing to commit invoice.PDF"), "{out}");
    git(&repo, &cfg, &["rm", "-q", "--cached", "invoice.PDF"]);

    // Golden CSVs are allowed.
    std::fs::write(repo.join("tests/golden/x.csv"), "a,b\n").unwrap();
    git(&repo, &cfg, &["add", "-f", "tests/golden/x.csv"]);
    let (ok, out) = git(&repo, &cfg, &["commit", "-q", "-m", "golden"]);
    assert!(ok, "{out}");

    // Denylisted text is refused, without echoing it.
    std::fs::write(cfg.join("denylist"), "# comment\n\nSecretCardDigits-9999\n").unwrap();
    std::fs::write(repo.join("notes.md"), "paid with secretcarddigits-9999\n").unwrap();
    git(&repo, &cfg, &["add", "notes.md"]);
    let (ok, out) = git(&repo, &cfg, &["commit", "-q", "-m", "y"]);
    assert!(!ok && out.contains("match the private denylist"), "{out}");
    assert!(!out.to_lowercase().contains("secretcarddigits"), "{out}");

    // Clean text passes.
    std::fs::write(repo.join("notes.md"), "nothing private here\n").unwrap();
    git(&repo, &cfg, &["add", "notes.md"]);
    let (ok, out) = git(&repo, &cfg, &["commit", "-q", "-m", "z"]);
    assert!(ok, "{out}");
}
