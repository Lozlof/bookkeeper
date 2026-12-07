//! Opt-in check against the real bucket (touches only `selftest/`):
//!   cargo test --test live_r2 -- --ignored
//! Uses ~/.config/bookkeeper/r2.toml; prints only bk's own (scrubbed) output.

#[test]
#[ignore]
fn live_r2_selftest() {
    let o = assert_cmd::Command::cargo_bin("bk").unwrap().args(["r2", "selftest"]).env_remove("BOOKKEEPER_STORE").output().unwrap();
    let out = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "{out}");
    assert!(out.contains("delete (unlocked prefix): ok"), "{out}");
}
