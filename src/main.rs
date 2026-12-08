use anyhow::{Context, Result};
use bookkeeper::config::{AppConfig, config_dir};
use bookkeeper::ops::{self, Env, ListFilter, Outcome};
use bookkeeper::{dates, gaps, legacy, statements};
use clap::{Parser, Subcommand};
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

/// bk — deterministic, agent-driven bookkeeping. See README-AGENT.md.
#[derive(Parser)]
#[command(name = "bk", version, about)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Create the data repo layout (and remember its location).
    Init {
        #[arg(long)]
        dir: Option<PathBuf>,
        #[arg(long, default_value = "My Business")]
        business_name: String,
    },
    /// Ledger state, staged documents, open proposals, remote store.
    Status,
    /// Stage PDFs (files or folders) and print their text.
    Ingest {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Do not print document text.
        #[arg(long)]
        brief: bool,
    },
    /// Print the extracted text of a staged or archived document.
    Text { sha: String },
    /// Validate a proposal and preview its effect.
    Check {
        proposal: PathBuf,
        /// Show every field of added entries.
        #[arg(long)]
        detail: bool,
    },
    /// Apply an approved proposal (fingerprint from `bk check` required).
    Commit {
        proposal: PathBuf,
        #[arg(long)]
        expect: String,
    },
    /// Full audit of ledger, documents, exports and remote store.
    Verify {
        /// Download every document from the remote store and re-hash it.
        #[arg(long)]
        deep: bool,
    },
    /// List entries.
    List {
        #[arg(long)]
        year: Option<i16>,
        #[arg(long)]
        merchant: Option<String>,
        #[arg(long)]
        month: Option<i8>,
        #[arg(long)]
        category: Option<String>,
    },
    /// Show one entry in full.
    Show { id: String },
    /// Regenerate CSV/XLSX exports (or write one to stdout).
    Export {
        #[arg(long)]
        stdout: Option<String>,
        #[arg(long)]
        year: Option<i16>,
    },
    /// Upload anything missing to the remote store and push the data repo.
    Sync,
    /// Temporary download link(s) for an entry's documents, a key, or `exports`.
    Link {
        target: String,
        #[arg(long, default_value_t = 15)]
        ttl_minutes: u64,
    },
    /// Remote store checks.
    R2 {
        #[command(subcommand)]
        cmd: R2Cmd,
    },
    /// Build a backfill proposal from the old spreadsheet CSV and PDF folder.
    ImportLegacy {
        #[arg(long)]
        csv: PathBuf,
        #[arg(long)]
        docs: PathBuf,
        #[arg(long)]
        year: i16,
        #[arg(long)]
        out: PathBuf,
    },
    /// Compare the ledger with the old spreadsheet, month by month.
    CompareLegacy {
        #[arg(long)]
        csv: PathBuf,
        #[arg(long)]
        year: i16,
    },
    /// Card statements.
    Statements {
        #[command(subcommand)]
        cmd: StmtCmd,
    },
    /// Propose matches between card transactions and entries.
    Reconcile {
        #[arg(long)]
        account: Option<String>,
        /// ledger_only accounts: also propose marking every charge left
        /// unmatched as personal, with this reason.
        #[arg(long, value_name = "REASON")]
        mark_rest_personal: Option<String>,
    },
    /// Recurring charges that look overdue.
    Gaps,
    /// Commit an approved hand edit of config.toml.
    Config {
        #[command(subcommand)]
        cmd: ConfigCmd,
    },
}

#[derive(Subcommand)]
enum R2Cmd {
    /// list/put/get/delete under selftest/; optionally prove a docs/ key cannot be deleted.
    Selftest {
        #[arg(long)]
        lock_probe: Option<String>,
    },
}

#[derive(Subcommand)]
enum StmtCmd {
    /// Import card transactions: statement PDFs (accounts with a `statement`
    /// format; each PDF must reconcile to its own totals), or a CSV export
    /// with optional PDFs archived alongside.
    Import {
        account: String,
        #[arg(long)]
        csv: Option<PathBuf>,
        #[arg(long, num_args = 1..)]
        pdf: Vec<PathBuf>,
        /// Parse and report; write nothing.
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        from: Option<String>,
        #[arg(long)]
        to: Option<String>,
    },
}

#[derive(Subcommand)]
enum ConfigCmd {
    Commit {
        #[arg(long)]
        reason: String,
    },
}

fn run(cli: Cli) -> Result<Outcome> {
    if let Cmd::Init { dir, business_name } = &cli.cmd {
        let mut app = AppConfig::load()?;
        let dir = match dir {
            Some(d) => d.clone(),
            None => app.data_dir()?,
        };
        let out = ops::init(&dir, business_name)?;
        if app.data_dir.is_none() && std::env::var("BOOKKEEPER_DATA").is_err() {
            app.data_dir = Some(std::fs::canonicalize(&dir)?.display().to_string());
            let p = config_dir().join("config.toml");
            std::fs::create_dir_all(config_dir())?;
            std::fs::write(&p, toml::to_string(&app)?)?;
        }
        return Ok(out);
    }
    let env = Env::load()?;
    match cli.cmd {
        Cmd::Init { .. } => unreachable!(),
        Cmd::Status => ops::status(&env),
        Cmd::Ingest { paths, brief } => ops::ingest(&env, &paths, brief),
        Cmd::Text { sha } => ops::text(&env, &sha),
        Cmd::Check { proposal, detail } => ops::check(&env, &proposal, detail),
        Cmd::Commit { proposal, expect } => ops::commit(&env, &proposal, &expect),
        Cmd::Verify { deep } => ops::verify(&env, deep),
        Cmd::List { year, merchant, month, category } => ops::list(&env, &ListFilter { year, merchant, month, category }),
        Cmd::Show { id } => ops::show(&env, &id),
        Cmd::Export { stdout, year } => {
            let (o, bytes) = ops::export_cmd(&env, stdout.as_deref(), year)?;
            if let Some(b) = bytes {
                std::io::stdout().write_all(&b)?;
            }
            Ok(o)
        }
        Cmd::Sync => ops::sync(&env),
        Cmd::Link { target, ttl_minutes } => ops::link(&env, &target, Duration::from_secs(ttl_minutes.clamp(1, 7 * 24 * 60) * 60)),
        Cmd::R2 { cmd: R2Cmd::Selftest { lock_probe } } => ops::r2_selftest(&env, lock_probe.as_deref()),
        Cmd::ImportLegacy { csv, docs, year, out } => legacy::import(&env, &csv, &docs, year, &out),
        Cmd::CompareLegacy { csv, year } => legacy::compare(&env, &csv, year),
        Cmd::Statements { cmd: StmtCmd::Import { account, csv, pdf, dry_run, from, to } } => {
            let range = match (from, to) {
                (Some(a), Some(b)) => Some((dates::parse_iso(&a)?, dates::parse_iso(&b)?)),
                (None, None) => None,
                _ => anyhow::bail!("give both --from and --to, or neither"),
            };
            statements::import(&env, &statements::ImportArgs { account: &account, csv: csv.as_deref(), pdfs: &pdf, range, dry_run })
        }
        Cmd::Reconcile { account, mark_rest_personal } => statements::reconcile(&env, account.as_deref(), mark_rest_personal.as_deref()),
        Cmd::Gaps => {
            let book = bookkeeper::ledger::Book::load(&env.dir)?;
            let g = gaps::gaps(&book, dates::today());
            let mut s = String::new();
            for f in &g {
                s.push_str(&format!("{}\n", f.msg));
            }
            if g.is_empty() {
                s.push_str("No overdue recurring charges.\n");
            }
            Ok(Outcome { text: s, ok: true })
        }
        Cmd::Config { cmd: ConfigCmd::Commit { reason } } => ops::config_commit(&env, &reason),
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli).context("bk") {
        Ok(o) => {
            print!("{}", o.text);
            if o.ok { ExitCode::SUCCESS } else { ExitCode::from(1) }
        }
        Err(e) => {
            eprintln!("error: {:#}", e);
            ExitCode::from(2)
        }
    }
}
