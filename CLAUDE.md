# CLAUDE.md

This repo is **public**. It holds the code of `bk`, a small-business bookkeeping CLI. The books themselves live in a separate private data repo.

- **Doing bookkeeping** (documents, entries, statements, exports): follow [README-AGENT.md](README-AGENT.md) exactly. Its hard rules override everything else.
- **Changing the code:**
  - Run `cargo fmt`, `cargo clippy --all-targets -- -D warnings` and `cargo test` before every commit. Integration tests need `pdftotext` (poppler).
  - Tests use **synthetic data only**. Never copy real documents, names, amounts, references, card digits or emails into this repo, including tests, docs, examples and commit messages.
  - The pre-commit hook (`git config core.hooksPath .githooks`) blocks data files and denylisted strings. Never bypass it (`--no-verify`).
  - Commit only when asked. Never push without the owner's OK.
- Design notes: [docs/DESIGN.md](docs/DESIGN.md). Owner setup: [docs/SETUP.md](docs/SETUP.md).
