//! Command implementations. Each returns its output text; `main` prints it and
//! sets the exit code. Side effects happen only in `init`, `ingest`, `commit`,
//! `sync`, `export`, `statements import`, `config commit` and `r2 selftest`.

use crate::apply::{self, Applied};
use crate::checks::{self, Docs, Finding, Mode, Opts, Severity, count};
use crate::config::{AppConfig, DataConfig};
use crate::dates;
use crate::export::{self, xlsx};
use crate::gitops;
use crate::ledger::{Book, ledger_path, sha256_hex, txns_path, write_atomic};
use crate::proposal::{Proposal, fingerprint};
use crate::render;
use crate::staging::{self, list_staged};
use crate::store::{self, DocStore, put_if_absent};
use anyhow::{Context, Result, bail};
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub struct Outcome {
    pub text: String,
    pub ok: bool,
}

impl Outcome {
    fn ok(text: String) -> Outcome {
        Outcome { text, ok: true }
    }
}

pub struct Env {
    pub app: AppConfig,
    pub dir: PathBuf,
}

impl Env {
    pub fn load() -> Result<Env> {
        let app = AppConfig::load()?;
        let dir = app.data_dir()?;
        Ok(Env { app, dir })
    }
}

pub const GITIGNORE: &str = "inbox/\ndocs/\nstaging/\nexports/\ncache/\n*.zip\n*.pdf\n*.xlsx\n*.csv\n*.tmp~\n";

pub fn init(dir: &Path, business_name: &str) -> Result<Outcome> {
    std::fs::create_dir_all(dir)?;
    if dir.join("config.toml").exists() || dir.join("ledger").exists() {
        bail!("{} already contains a bookkeeper data repo", dir.display());
    }
    if !gitops::is_repo(dir) {
        gitops::init(dir)?;
    }
    let gi = dir.join(".gitignore");
    let mut existing = std::fs::read_to_string(&gi).unwrap_or_default();
    for line in GITIGNORE.lines() {
        if !existing.lines().any(|l| l.trim() == line) {
            existing.push_str(line);
            existing.push('\n');
        }
    }
    std::fs::write(&gi, existing)?;
    let cfg = DataConfig::starter(business_name);
    write_atomic(&dir.join("config.toml"), toml::to_string(&cfg)?.as_bytes())?;
    write_atomic(&dir.join("merchants.toml"), b"")?;
    std::fs::create_dir_all(dir.join("ledger"))?;
    std::fs::create_dir_all(dir.join("proposals").join("applied"))?;
    write_atomic(&dir.join("proposals").join("applied").join(".keep"), b"")?;
    for d in ["docs", "staging", "exports", "inbox", "cache"] {
        std::fs::create_dir_all(dir.join(d))?;
    }
    let head = gitops::commit(dir, "bk init")?;
    Ok(Outcome::ok(format!(
        "Initialised {} (commit {head}).\nNext: edit config.toml (categories, accounts, payment labels), then `bk config commit --reason ...`.\n",
        dir.display()
    )))
}

pub fn status(env: &Env) -> Result<Outcome> {
    let book = Book::load(&env.dir)?;
    let mut s = String::new();
    let dirty = gitops::dirty(&env.dir)?;
    let _ = writeln!(s, "Data dir:   {}", env.dir.display());
    let _ = writeln!(s, "Ledger:     commit {}{}", gitops::head(&env.dir), if dirty.is_empty() { "" } else { " (UNCOMMITTED CHANGES)" });
    for l in &dirty {
        let _ = writeln!(s, "  {l}");
    }
    for (y, l) in &book.ledgers {
        let _ = writeln!(
            s,
            "Year {y}:  {} entries, expenses {}, deductible {}",
            l.expenses.len(),
            l.total().sheet(),
            l.total_deductible().sheet()
        );
    }
    let staged = list_staged(&env.dir)?;
    let _ = writeln!(s, "Staged documents: {}", staged.len());
    for st in staged.values() {
        let _ = writeln!(s, "  {} {}", &st.meta.sha256[..12], st.meta.original_name);
    }
    let pending = pending_proposals(&env.dir)?;
    let _ = writeln!(s, "Open proposals: {}", pending.len());
    for p in pending {
        let _ = writeln!(s, "  {}", p.display());
    }
    match store::open()? {
        None => {
            let _ = writeln!(s, "Remote store: none configured");
        }
        Some(st) => match st.list("docs/") {
            Ok(objs) => {
                let have: std::collections::BTreeSet<String> = objs.into_iter().map(|o| o.key).collect();
                let missing: Vec<String> = book.doc_index().values().map(|d| d.key.clone()).filter(|k| !have.contains(k)).collect();
                let _ = writeln!(s, "Remote store: {} ({} documents, {} not uploaded)", st.name(), have.len(), missing.len());
            }
            Err(e) => {
                let _ = writeln!(s, "Remote store: {} unreachable: {e}", st.name());
            }
        },
    }
    if !book.txns.txns.is_empty() {
        use crate::ledger::TxnStatus;
        let n = |st: TxnStatus| book.txns.txns.iter().filter(|t| t.status == st).count();
        let _ = writeln!(
            s,
            "Card transactions: {} matched, {} unmatched, {} personal, {} ignored",
            n(TxnStatus::Matched),
            n(TxnStatus::Unmatched),
            n(TxnStatus::Personal),
            n(TxnStatus::Ignored)
        );
    }
    Ok(Outcome::ok(s))
}

pub fn pending_proposals(dir: &Path) -> Result<Vec<PathBuf>> {
    let pdir = dir.join("proposals");
    let mut v = vec![];
    if pdir.exists() {
        for e in std::fs::read_dir(&pdir)? {
            let p = e?.path();
            if p.is_file() && p.extension().is_some_and(|x| x == "toml") {
                v.push(p);
            }
        }
    }
    v.sort();
    Ok(v)
}

pub fn ingest(env: &Env, paths: &[PathBuf], brief: bool) -> Result<Outcome> {
    let book = Book::load(&env.dir)?;
    let mut s = String::new();
    let mut files = vec![];
    for p in paths {
        if p.is_dir() {
            let mut v: Vec<PathBuf> = walk_pdfs(p)?;
            v.sort();
            files.extend(v);
        } else {
            files.push(p.clone());
        }
    }
    for p in files {
        let r = staging::ingest_path(&book, &p)?;
        let _ = writeln!(s, "=== {} ===", r.meta.original_name);
        let _ = writeln!(s, "sha256:  {}", r.meta.sha256);
        let _ = writeln!(s, "staged:  {} (use `staged = \"{}\"`)", &r.meta.sha256[..12], &r.meta.sha256[..12]);
        let _ = writeln!(s, "pages:   {}  size: {} bytes", r.meta.pages, r.meta.size);
        if let Some(d) = &r.duplicate_of {
            let _ = writeln!(s, "NOTE:    duplicate — {d}");
        }
        if !brief {
            let _ = writeln!(s, "--- text ---");
            let _ = writeln!(s, "{}", r.text.replace('\x0c', "\n--- page break ---\n").trim_end());
        }
        let _ = writeln!(s);
    }
    Ok(Outcome::ok(s))
}

pub fn walk_pdfs(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir)? {
        let p = e?.path();
        if p.is_dir() {
            out.extend(walk_pdfs(&p)?);
        } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("pdf")) {
            out.push(p);
        }
    }
    out.sort();
    Ok(out)
}

pub fn text(env: &Env, prefix: &str) -> Result<Outcome> {
    let book = Book::load(&env.dir)?;
    let staged = list_staged(&env.dir)?;
    let idx = book.doc_index();
    let mut cands: Vec<String> = staged.keys().cloned().collect();
    cands.extend(idx.keys().cloned());
    cands.sort();
    cands.dedup();
    let sha = staging::resolve_prefix(prefix, &cands)?.with_context(|| format!("no document {prefix}"))?;
    let docs = Docs::new(&env.dir, &staged);
    let key = idx.get(&sha).map(|d| d.key.clone()).unwrap_or_default();
    let t = docs.text(&sha, &key).context("document file not found")?;
    Ok(Outcome::ok(t))
}

struct Checked {
    before: Book,
    applied: Applied,
    findings: Vec<Finding>,
    fp: String,
    bytes: Vec<u8>,
}

fn run_check(env: &Env, proposal: &Path) -> Result<Checked> {
    let bytes = std::fs::read(proposal).with_context(|| format!("reading {}", proposal.display()))?;
    let p = Proposal::parse(std::str::from_utf8(&bytes)?)?;
    let before = Book::load(&env.dir)?;
    let staged = list_staged(&env.dir)?;
    let today = dates::today();
    let applied = apply::apply(&before, &p, &apply::Ctx { today, staged: &staged });
    let docs = Docs::new(&env.dir, &staged);
    let mut findings = applied.findings.clone();
    findings.extend(checks::run(&applied.book, &docs, &Opts { mode: Mode::Check, today, focus: Some(&applied.touched) }));
    for l in gitops::dirty(&env.dir)? {
        findings.push(Finding::error("LEDGER_DIRTY", None, format!("uncommitted change in the data repo: {l}")));
    }
    findings.sort();
    findings.dedup();
    let fp = fingerprint(&env.dir, &bytes)?;
    Ok(Checked { before, applied, findings, fp, bytes })
}

pub fn check(env: &Env, proposal: &Path, detailed: bool) -> Result<Outcome> {
    let c = run_check(env, proposal)?;
    let mut s = render::preview(&c.before, &c.applied, &c.findings, &proposal.display().to_string(), &c.fp, detailed);
    let ok = count(&c.findings, Severity::Error) == 0;
    if ok {
        let _ = writeln!(s, "\nResult: OK. After the user approves, run:\n  bk commit {} --expect {}", proposal.display(), c.fp);
    } else {
        let _ = writeln!(s, "\nResult: BLOCKED by errors. Fix the proposal (or add an override with a reason) and re-run `bk check`.");
    }
    Ok(Outcome { text: s, ok })
}

fn info_for(dir: &Path, status: &str) -> xlsx::Info {
    xlsx::Info { ledger_commit: gitops::head(dir), generated: jiff::Timestamp::now().to_string(), verify_status: status.to_string() }
}

pub fn commit(env: &Env, proposal: &Path, expect: &str) -> Result<Outcome> {
    let c = run_check(env, proposal)?;
    if c.fp != expect.trim() {
        bail!(
            "FINGERPRINT_MISMATCH: the proposal or the ledger changed since it was checked (now {}, expected {expect}). Re-run `bk check` and get approval again.",
            c.fp
        );
    }
    let errors: Vec<&Finding> = c.findings.iter().filter(|f| f.severity == Severity::Error).collect();
    if !errors.is_empty() {
        let mut s = String::from("Commit refused:\n");
        for f in errors {
            let _ = writeln!(s, "  {f}");
        }
        return Ok(Outcome { text: s, ok: false });
    }
    let dir = &env.dir;
    let mut s = String::new();
    // 1. Archive new documents (verified copy).
    for d in &c.applied.new_docs {
        let bytes = std::fs::read(&d.src)?;
        if sha256_hex(&bytes) != d.sha256 {
            bail!("staged file {} changed on disk", d.src.display());
        }
        let dest = dir.join(&d.key);
        if dest.exists() && sha256_hex(&std::fs::read(&dest)?) != d.sha256 {
            bail!("{} already exists with different content", dest.display());
        }
        write_atomic(&dest, &bytes)?;
    }
    // 2. Ledger state.
    let b = &c.applied.book;
    for (path, contents) in b.serialize_files()? {
        let p = dir.join(&path);
        let old = std::fs::read_to_string(&p).unwrap_or_default();
        if old != contents {
            write_atomic(&p, contents.as_bytes())?;
        }
    }
    for y in c.before.ledgers.keys() {
        if !b.ledgers.contains_key(y) {
            let _ = std::fs::remove_file(ledger_path(dir, *y));
        }
    }
    let _ = txns_path(dir);
    // 3. Keep the approved proposal as an audit record.
    let stamp = jiff::Timestamp::now().strftime("%Y%m%dT%H%M%SZ").to_string();
    let name = proposal.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "proposal.toml".into());
    let applied_path = dir.join("proposals").join("applied").join(format!("{stamp}-{}-{name}", c.fp));
    write_atomic(&applied_path, &c.bytes)?;
    // Drafts in proposals/ are removed once archived (paths compared canonically,
    // so a relative path given from inside the data repo works too).
    let drafts = std::fs::canonicalize(dir.join("proposals")).ok();
    let parent = std::fs::canonicalize(proposal).ok().and_then(|p| p.parent().map(Path::to_path_buf));
    if drafts.is_some() && parent == drafts {
        let _ = std::fs::remove_file(proposal);
    }
    // 4. Git commit.
    let mut msg = c.applied_summary();
    let _ = write!(msg, "\nProposal-Fingerprint: {}\n", c.fp);
    let head = gitops::commit(dir, &msg)?;
    let _ = writeln!(s, "Committed ledger change {head} (fingerprint {}).", c.fp);
    let _ = write!(s, "{}", msg.lines().take(1).collect::<Vec<_>>().join("\n"));
    let _ = writeln!(s);
    for d in &c.applied.new_docs {
        staging::unstage(dir, &d.sha256)?;
    }
    // 5. Exports.
    let book = Book::load(dir)?;
    let written = export::write_all(&book, &info_for(dir, "checked at commit"))?;
    for y in book.ledgers.keys() {
        let l = &book.ledgers[y];
        let _ = writeln!(
            s,
            "Totals {y}: expenses {}, deductible {} ({} entries)",
            l.total().sheet(),
            l.total_deductible().sheet(),
            l.expenses.len()
        );
    }
    let _ = writeln!(s, "Exports: {}", written.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", "));
    // 6. Remote store + push (recoverable with `bk sync`).
    let _ = write!(s, "{}", sync_inner(env, &book)?);
    Ok(Outcome::ok(s))
}

impl Checked {
    fn applied_summary(&self) -> String {
        let a = &self.applied;
        let mut m = String::new();
        let mut parts = vec![];
        if !a.added.is_empty() {
            parts.push(format!("add {}", a.added.len()));
        }
        if !a.amended.is_empty() {
            parts.push(format!("amend {}", a.amended.len()));
        }
        if !a.removed.is_empty() {
            parts.push(format!("remove {}", a.removed.len()));
        }
        if !a.merchant_changes.is_empty() {
            parts.push(format!("merchants {}", a.merchant_changes.len()));
        }
        if !a.txn_changes.is_empty() {
            parts.push(format!("transactions {}", a.txn_changes.len()));
        }
        let _ = writeln!(m, "bk: {}", parts.join(", "));
        let _ = writeln!(m);
        for id in &a.added {
            if let Some(e) = a.book.find(id) {
                let _ = writeln!(m, "+ {}", render::row_line(&a.book, e));
            }
        }
        for (id, what) in &a.amended {
            let _ = writeln!(m, "~ {id}: {what}");
        }
        for (e, r) in &a.removed {
            let _ = writeln!(m, "- {} ({r})", e.id);
        }
        for x in &a.merchant_changes {
            let _ = writeln!(m, "* {x}");
        }
        for x in &a.txn_changes {
            let _ = writeln!(m, "* {x}");
        }
        m
    }
}

/// Upload missing documents, the ledger and exports; push the data repo.
fn sync_inner(env: &Env, book: &Book) -> Result<String> {
    let mut s = String::new();
    match store::open()? {
        None => {
            let _ = writeln!(s, "Remote store: none configured (documents kept locally only).");
        }
        Some(st) => {
            let r = upload_all(st.as_ref(), book);
            match r {
                Ok((up, skipped)) => {
                    let _ = writeln!(s, "Remote store: uploaded {up}, already present {skipped} ({}).", st.name());
                }
                Err(e) => {
                    let _ = writeln!(s, "WARNING: upload incomplete: {e}. Run `bk sync` to retry.");
                }
            }
        }
    }
    if env.app.push() && gitops::has_remote(&env.dir) {
        match gitops::push(&env.dir) {
            Ok(()) => {
                let _ = writeln!(s, "Pushed the data repo.");
            }
            Err(e) => {
                let _ = writeln!(s, "WARNING: push failed: {e}. Run `bk sync` to retry.");
            }
        }
    }
    Ok(s)
}

fn upload_all(st: &dyn DocStore, book: &Book) -> Result<(usize, usize)> {
    let (mut up, mut skipped) = (0, 0);
    let present: std::collections::BTreeMap<String, u64> = st.list("docs/")?.into_iter().map(|o| (o.key, o.size)).collect();
    for d in book.doc_index().values() {
        let p = book.dir.join(&d.key);
        let bytes = std::fs::read(&p).with_context(|| format!("reading {}", p.display()))?;
        if sha256_hex(&bytes) != d.sha256 {
            bail!("{} does not match its recorded hash; not uploading", d.key);
        }
        if present.get(&d.key) == Some(&(bytes.len() as u64)) {
            skipped += 1;
            continue;
        }
        if put_if_absent(st, &d.key, &bytes, &d.sha256)? {
            up += 1;
        } else {
            skipped += 1;
        }
    }
    for (path, contents) in book.serialize_files()? {
        if path.starts_with("ledger/") || path == "merchants.toml" || path == "config.toml" {
            let key = if path.starts_with("ledger/") { path.clone() } else { format!("ledger/{path}") };
            st.put(&key, contents.as_bytes(), &sha256_hex(contents.as_bytes()), store::content_type(&key))?;
        }
    }
    for &y in book.ledgers.keys() {
        for p in [export::csv_path(book, y), export::xlsx_path(book, y)] {
            if p.exists() {
                let bytes = std::fs::read(&p)?;
                let key = format!("exports/{y}/{}", p.file_name().unwrap().to_string_lossy());
                st.put(&key, &bytes, &sha256_hex(&bytes), store::content_type(&key))?;
            }
        }
    }
    Ok((up, skipped))
}

pub fn sync(env: &Env) -> Result<Outcome> {
    let book = Book::load(&env.dir)?;
    Ok(Outcome::ok(sync_inner(env, &book)?))
}

pub fn verify(env: &Env, deep: bool) -> Result<Outcome> {
    let book = Book::load(&env.dir)?;
    let staged = list_staged(&env.dir)?;
    let docs = Docs::new(&env.dir, &staged);
    let today = dates::today();
    let mut fs = checks::run(&book, &docs, &Opts { mode: Mode::Verify, today, focus: None });
    for l in gitops::dirty(&env.dir)? {
        fs.push(Finding::error("LEDGER_DIRTY", None, format!("uncommitted change in the data repo: {l}")));
    }
    // Exports must match a fresh render.
    for &y in book.ledgers.keys() {
        let p = export::csv_path(&book, y);
        if p.exists() {
            if std::fs::read_to_string(&p)? != export::csv_string(&book, y)? {
                fs.push(Finding::error("EXPORT_DRIFT", None, format!("{} differs from the ledger; run `bk export`", p.display())));
            }
        } else {
            fs.push(Finding::warn("EXPORT_MISSING", None, format!("{} not generated yet; run `bk export`", p.display())));
        }
    }
    fs.extend(crate::gaps::gaps(&book, today));
    let mut remote = String::new();
    match store::open()? {
        None => remote.push_str("Remote store: none configured\n"),
        Some(st) => {
            let objs: std::collections::BTreeMap<String, u64> = st.list("docs/")?.into_iter().map(|o| (o.key, o.size)).collect();
            let idx = book.doc_index();
            for d in idx.values() {
                let local = std::fs::metadata(book.dir.join(&d.key)).map(|m| m.len()).ok();
                match objs.get(&d.key) {
                    None => fs.push(Finding::error("DOC_MISSING_R2", None, format!("{} is not in {}", d.key, st.name()))),
                    Some(size) if Some(*size) != local => {
                        fs.push(Finding::error("DOC_HASH_MISMATCH", None, format!("{} size differs in {}", d.key, st.name())))
                    }
                    Some(_) if deep => {
                        let bytes = st.get(&d.key)?;
                        if sha256_hex(&bytes) != d.sha256 {
                            fs.push(Finding::error(
                                "DOC_HASH_MISMATCH",
                                None,
                                format!("{} in {} does not match its hash", d.key, st.name()),
                            ));
                        }
                    }
                    _ => {}
                }
            }
            let _ = writeln!(
                remote,
                "Remote store: {} — {} objects under docs/, {} referenced{}",
                st.name(),
                objs.len(),
                idx.len(),
                if deep { " (deep: all downloaded and hashed)" } else { "" }
            );
        }
    }
    fs.sort();
    fs.dedup();
    let mut s = String::new();
    let _ = writeln!(s, "Ledger commit {}", gitops::head(&env.dir));
    for (y, l) in &book.ledgers {
        let _ = writeln!(
            s,
            "Year {y}: {} entries, expenses {}, deductible {}",
            l.expenses.len(),
            l.total().sheet(),
            l.total_deductible().sheet()
        );
    }
    s.push_str(&remote);
    let _ = write!(s, "{}", render::findings_block(&fs, None));
    let ok = count(&fs, Severity::Error) == 0;
    let _ = writeln!(s, "\nResult: {}", if ok { "VERIFIED" } else { "PROBLEMS FOUND" });
    Ok(Outcome { text: s, ok })
}

pub struct ListFilter {
    pub year: Option<i16>,
    pub merchant: Option<String>,
    pub month: Option<i8>,
    pub category: Option<String>,
}

pub fn list(env: &Env, f: &ListFilter) -> Result<Outcome> {
    let book = Book::load(&env.dir)?;
    let mut s = String::new();
    let mut n = 0;
    let mut total = crate::money::Cents::ZERO;
    for (y, l) in &book.ledgers {
        if f.year.is_some_and(|fy| fy != *y) {
            continue;
        }
        for e in &l.expenses {
            if f.merchant.as_ref().is_some_and(|m| &e.merchant != m)
                || f.month.is_some_and(|m| e.date.month() != m)
                || f.category.as_ref().is_some_and(|c| &e.category != c)
            {
                continue;
            }
            let _ = writeln!(s, "{}", render::row_line(&book, e));
            n += 1;
            total += e.amount;
        }
    }
    let _ = writeln!(s, "{n} entries, total {}", total.sheet());
    Ok(Outcome::ok(s))
}

pub fn show(env: &Env, id: &str) -> Result<Outcome> {
    let book = Book::load(&env.dir)?;
    let e = book.find(id).with_context(|| format!("no entry {id}"))?;
    let mut s = render::detail(&book, e);
    for t in book.txns.txns.iter().filter(|t| t.expenses.iter().any(|e| e == id)) {
        let _ = writeln!(s, "  Card transaction:  {} {} {} {}", t.id, t.date, t.amount.sheet(), t.description);
    }
    Ok(Outcome::ok(s))
}

pub fn export_cmd(env: &Env, stdout: Option<&str>, year: Option<i16>) -> Result<(Outcome, Option<Vec<u8>>)> {
    let book = Book::load(&env.dir)?;
    if let Some(fmt) = stdout {
        let y = year.or_else(|| book.ledgers.keys().last().copied()).context("no ledger years")?;
        let bytes = match fmt {
            "csv" => export::csv_string(&book, y)?.into_bytes(),
            "xlsx" => xlsx::build(&book, y, &info_for(&env.dir, "not verified (stdout export)"))?,
            _ => bail!("--stdout takes csv or xlsx"),
        };
        return Ok((Outcome::ok(String::new()), Some(bytes)));
    }
    let written = export::write_all(&book, &info_for(&env.dir, "generated by `bk export`"))?;
    let mut s = String::new();
    for p in written {
        let _ = writeln!(s, "wrote {}", p.display());
    }
    Ok((Outcome::ok(s), None))
}

pub fn link(env: &Env, target: &str, ttl: Duration) -> Result<Outcome> {
    let st = store::open()?.context("no remote store configured")?;
    let book = Book::load(&env.dir)?;
    let keys: Vec<String> = if let Some(e) = book.find(target) {
        e.documents.iter().map(|d| d.key.clone()).collect()
    } else if target == "exports" {
        let y = book.ledgers.keys().last().copied().context("no ledger")?;
        vec![
            format!("exports/{y}/{}.xlsx", export::export_basename(&book, y)),
            format!("exports/{y}/{}.csv", export::export_basename(&book, y)),
        ]
    } else {
        vec![target.to_string()]
    };
    let mut s = String::new();
    for k in keys {
        let _ = writeln!(s, "{k}\n  {}", st.presign_get(&k, ttl)?);
    }
    let _ = writeln!(s, "(links expire in {} minutes)", ttl.as_secs() / 60);
    Ok(Outcome::ok(s))
}

pub fn r2_selftest(env: &Env, lock_probe: Option<&str>) -> Result<Outcome> {
    let st = store::open()?.context("no remote store configured")?;
    let mut s = String::new();
    let key = format!("selftest/probe-{}.txt", jiff::Timestamp::now().as_second());
    let body = format!("bookkeeper selftest {key}");
    let sha = sha256_hex(body.as_bytes());
    st.list("selftest/")?;
    let _ = writeln!(s, "list: ok");
    st.put(&key, body.as_bytes(), &sha, "text/plain")?;
    let _ = writeln!(s, "put {key}: ok");
    let h = st.head(&key)?.context("object missing after put")?;
    if h.sha256.as_deref() != Some(sha.as_str()) {
        bail!("head: sha256 metadata missing or wrong");
    }
    let _ = writeln!(s, "head: ok (sha256 metadata present)");
    if st.get(&key)? != body.as_bytes() {
        bail!("get: content differs");
    }
    let _ = writeln!(s, "get: ok");
    st.delete(&key)?;
    if st.head(&key)?.is_some() {
        bail!("delete: object still present");
    }
    let _ = writeln!(s, "delete (unlocked prefix): ok");
    let mut ok = true;
    if let Some(k) = lock_probe {
        if !k.starts_with("docs/") {
            bail!("--lock-probe must name a key under docs/");
        }
        let book = Book::load(&env.dir)?;
        let d = book.doc_index().into_values().find(|d| d.key == k).context("lock probe key is not a ledger document")?;
        let local = std::fs::read(book.dir.join(&d.key))?;
        if st.head(k)?.is_none() {
            bail!("{k} is not uploaded yet");
        }
        match st.delete(k) {
            Err(e) => {
                let _ = writeln!(s, "lock probe: delete of {k} refused as expected ({e})");
            }
            Ok(()) => {
                ok = false;
                let still = st.head(k)?.is_some();
                if !still {
                    st.put(k, &local, &d.sha256, "application/pdf")?;
                }
                let _ = writeln!(
                    s,
                    "LOCK PROBE FAILED: delete of {k} was accepted{}. Re-uploaded from the local copy. Check the bucket lock rule for prefix docs/.",
                    if still { " (object still present)" } else { "" }
                );
            }
        }
    }
    Ok(Outcome { text: s, ok })
}

/// Commit hand-made config.toml changes after the user approved the diff.
pub fn config_commit(env: &Env, reason: &str) -> Result<Outcome> {
    if reason.trim().is_empty() {
        bail!("--reason is required");
    }
    let dirty = gitops::dirty(&env.dir)?;
    let others: Vec<&String> = dirty.iter().filter(|l| !l.trim_end().ends_with("config.toml") || l.contains("ledger/")).collect();
    if !others.is_empty() {
        bail!("only config.toml may be changed by hand; other uncommitted changes: {others:?}");
    }
    if dirty.is_empty() {
        return Ok(Outcome::ok("config.toml has no uncommitted changes.\n".into()));
    }
    let book = Book::load(&env.dir)?; // validates config
    let staged = list_staged(&env.dir)?;
    let docs = Docs::new(&env.dir, &staged);
    let fs = checks::run(&book, &docs, &Opts { mode: Mode::Check, today: dates::today(), focus: Some(&Default::default()) });
    let errors: Vec<&Finding> = fs.iter().filter(|f| f.severity == Severity::Error).collect();
    if !errors.is_empty() {
        let mut s = "Config change refused; the ledger would not verify:\n".to_string();
        for f in errors {
            let _ = writeln!(s, "  {f}");
        }
        return Ok(Outcome { text: s, ok: false });
    }
    let head = gitops::commit(&env.dir, &format!("bk: config change\n\n{reason}\n"))?;
    let written = export::write_all(&book, &info_for(&env.dir, "checked at config commit"))?;
    Ok(Outcome::ok(format!("Committed config change {head}. Regenerated {} export file(s).\n{}", written.len(), sync_inner(env, &book)?)))
}
