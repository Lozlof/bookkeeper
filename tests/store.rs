//! Remote store behaviour: local store (bucket stand-in) and the R2 client
//! against an in-process fake S3 server.

mod support;

use support::fake_s3::FakeS3;
use support::{ACME, T, acme_invoice};

const KEY: &str = "docs/2026/acme/2026-04-21_20.00_acme-0001_invoice.pdf";

fn add_one(t: &T) -> String {
    t.apply("m.toml", ACME);
    let inv = acme_invoice(t, 1, "April 21, 2026", "20.00");
    let a = t.ingest(&inv);
    t.apply(
        "p.toml",
        &format!(
            "[[add]]\ndate = 2026-04-21\nmerchant = \"acme\"\ntemplate = \"pro\"\namount = \"20.00\"\ndoc_ref = \"ACME-0001\"\ndocuments = [{{ staged = \"{a}\", kind = \"invoice\" }}]\n"
        ),
    )
}

#[test]
fn local_store_upload_verify_and_lock() {
    let t = T::with_store();
    let out = add_one(&t);
    assert!(out.contains("Remote store: uploaded"), "{out}");
    let store = t.store.clone().unwrap();
    assert!(store.join(KEY).exists());
    assert!(store.join("ledger/2026.toml").exists());
    assert!(store.join("exports/2026/Test Co Expenses 2026.xlsx").exists());
    // Re-sync uploads no documents again.
    let out = t.ok(&["sync"]);
    assert!(out.contains("Remote store: uploaded"), "{out}");
    let v = t.ok(&["verify", "--deep"]);
    assert!(v.contains("Result: VERIFIED"), "{v}");

    // Remote copy missing.
    std::fs::remove_file(store.join(KEY)).unwrap();
    let (code, out) = t.run(&["verify"]);
    assert_eq!(code, 1);
    assert!(out.contains("E DOC_MISSING_R2"), "{out}");
    t.ok(&["sync"]);
    assert!(store.join(KEY).exists());

    // Remote copy altered (same size) is only caught by --deep.
    let mut b = std::fs::read(store.join(KEY)).unwrap();
    let n = b.len();
    b[n - 2] ^= 1;
    std::fs::write(store.join(KEY), &b).unwrap();
    assert!(t.ok(&["verify"]).contains("VERIFIED"));
    let (code, out) = t.run(&["verify", "--deep"]);
    assert_eq!(code, 1);
    assert!(out.contains("does not match its hash"), "{out}");

    // Selftest + lock probe against the simulated lock.
    let out = t.ok(&["r2", "selftest", "--lock-probe", KEY]);
    assert!(out.contains("delete (unlocked prefix): ok"), "{out}");
    assert!(out.contains("refused as expected"), "{out}");
}

#[test]
fn upload_refuses_name_clash_with_different_content() {
    let t = T::with_store();
    let store = t.store.clone().unwrap();
    // Plant a different object at the key the next commit will use.
    std::fs::create_dir_all(store.join("docs/2026/acme")).unwrap();
    std::fs::write(store.join(KEY), b"something else").unwrap();
    std::fs::write(store.join(format!("{KEY}.sha256")), "0".repeat(64)).unwrap();
    let out = add_one(&t);
    assert!(out.contains("WARNING: upload incomplete") && out.contains("documents are immutable"), "{out}");
    let (code, out) = t.run(&["verify"]);
    assert_eq!(code, 1);
    assert!(out.contains("E DOC_HASH_MISMATCH"), "{out}");
}

#[test]
fn r2_client_against_fake_s3() {
    let s3 = FakeS3::start("testbucket");
    let mut t = T::new();
    t.use_r2(&s3.endpoint);
    let out = add_one(&t);
    assert!(out.contains("Remote store: uploaded") && out.contains("R2 bucket testbucket"), "{out}");
    {
        let st = s3.state.lock().unwrap();
        let (bytes, sha) = st.objects.get(KEY).expect("doc uploaded");
        assert_eq!(sha.as_deref().unwrap().len(), 64);
        assert!(bytes.starts_with(b"%PDF"));
        assert!(st.objects.contains_key("ledger/2026.toml"));
        assert!(st.objects.contains_key("exports/2026/Test Co Expenses 2026.csv"));
        // Every request was signed and none carried the secret.
        assert!(st.requests.iter().all(|r| r.contains("X-Amz-Signature=") && !r.contains("SECRETVALUE123")));
    }
    let n_before = s3.state.lock().unwrap().requests.iter().filter(|r| r.starts_with("PUT") && r.contains("docs/")).count();
    t.ok(&["sync"]);
    let n_after = s3.state.lock().unwrap().requests.iter().filter(|r| r.starts_with("PUT") && r.contains("docs/")).count();
    assert_eq!(n_before, n_after, "existing docs are not re-uploaded");

    let v = t.ok(&["verify", "--deep"]);
    assert!(v.contains("Result: VERIFIED"), "{v}");

    let out = t.ok(&["r2", "selftest", "--lock-probe", KEY]);
    assert!(out.contains("list: ok") && out.contains("head: ok") && out.contains("get: ok"), "{out}");
    assert!(out.contains("refused as expected (R2 DELETE"), "{out}");
    assert!(!out.contains("SECRETVALUE123") && !out.contains("X-Amz-Signature"), "{out}");
    assert!(s3.state.lock().unwrap().objects.keys().all(|k| !k.starts_with("selftest/")));

    let out = t.ok(&["link", "2026-0001", "--ttl-minutes", "5"]);
    assert!(out.contains(&format!("{}/testbucket/{KEY}?", s3.endpoint)), "{out}");
    assert!(out.contains("X-Amz-Expires=300") && !out.contains("SECRETVALUE123"), "{out}");
    assert!(out.contains("(links expire in 5 minutes)"));
}

#[test]
fn r2_errors_do_not_leak_urls_or_secrets() {
    // Nothing is listening on this port.
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", l.local_addr().unwrap());
    drop(l);
    let mut t = T::new();
    t.use_r2(&endpoint);
    let (code, out) = t.run(&["r2", "selftest"]);
    assert_eq!(code, 2, "{out}");
    assert!(out.contains("R2 request failed"), "{out}");
    assert!(!out.contains("SECRETVALUE123") && !out.contains("X-Amz-Signature") && !out.contains("AKIDTEST"), "{out}");

    // Wrong bucket permissions: only the S3 error code is shown.
    let s3 = FakeS3::start("otherbucket");
    t.use_r2(&s3.endpoint);
    let (code, out) = t.run(&["r2", "selftest"]);
    assert_eq!(code, 2, "{out}");
    assert!(!out.contains("SECRETVALUE123") && !out.contains("X-Amz-"), "{out}");
}

#[test]
fn r2_lock_probe_detects_missing_lock() {
    let s3 = FakeS3::start("testbucket");
    let mut t = T::new();
    t.use_r2(&s3.endpoint);
    add_one(&t);
    let (code, out) = t.run(&["r2", "selftest", "--lock-probe", "exports/2026/x.csv"]);
    assert_eq!(code, 2);
    assert!(out.contains("must name a key under docs/"), "{out}");
    let (code, out) = t.run(&["r2", "selftest", "--lock-probe", "docs/2026/acme/nope.pdf"]);
    assert_eq!(code, 2);
    assert!(out.contains("not a ledger document"), "{out}");

    // Lock rule missing: the probe's delete succeeds, so it fails loudly and restores the object.
    let original = s3.state.lock().unwrap().objects.get(KEY).unwrap().clone();
    s3.state.lock().unwrap().unlocked = true;
    let (code, out) = t.run(&["r2", "selftest", "--lock-probe", KEY]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("LOCK PROBE FAILED") && out.contains("Re-uploaded from the local copy"), "{out}");
    assert_eq!(s3.state.lock().unwrap().objects.get(KEY), Some(&original));
    s3.state.lock().unwrap().unlocked = false;
    assert!(t.ok(&["verify", "--deep"]).contains("VERIFIED"));
}

#[test]
fn local_store_lock_semantics() {
    use bookkeeper::store::{DocStore, LocalStore};
    let dir = tempfile::TempDir::new().unwrap();
    let open = LocalStore { root: dir.path().to_path_buf(), locked_prefix: None };
    open.put(KEY, b"x", "abc", "application/pdf").unwrap();
    open.delete(KEY).unwrap();
    assert!(open.head(KEY).unwrap().is_none());
    let locked = LocalStore { root: dir.path().to_path_buf(), locked_prefix: Some("docs/".into()) };
    locked.put(KEY, b"x", "abc", "application/pdf").unwrap();
    assert!(locked.delete(KEY).is_err());
    assert!(locked.put(KEY, b"y", "def", "application/pdf").is_err());
    assert!(locked.put("docs/../escape.pdf", b"y", "def", "application/pdf").is_err());
}

/// A scratch run that names its own store must never reach the configured
/// bucket, even when r2.toml exists.
#[test]
fn explicit_store_env_overrides_r2() {
    let s3 = FakeS3::start("testbucket");
    let mut t = T::new();
    t.use_r2(&s3.endpoint);
    let local = t.tmp.path().join("scratch-store");
    let out = t.bk(&["sync"]).env("BOOKKEEPER_STORE", format!("local:{}", local.display())).output().unwrap();
    assert!(out.status.success());
    let out = String::from_utf8_lossy(&out.stdout);
    assert!(out.contains("local") && !out.contains("R2 bucket"), "{out}");
    let out = t.bk(&["sync"]).env("BOOKKEEPER_STORE", "none").output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("none configured"));
    let out = t.bk(&["sync"]).env("BOOKKEEPER_STORE", "r2please").output().unwrap();
    assert!(!out.status.success());
    assert!(s3.state.lock().unwrap().requests.is_empty(), "the bucket was contacted");
}
