# europenny: rules for anyone coding here

- Read `docs/VISION.md` first. It says what the tool is for and what it must never become; every change names the principle it serves, and a change that contradicts it is not made until the maintainer has changed the vision in its own commit.
- Read `docs/ARCHITECTURE.md` and `docs/SCHEMA.md` before changing code. The acceptance cases in the architecture file are the yardstick: would this have helped the first user?
- **No personal data in this repository, ever.** Fixtures and tests are synthetic: invented names, banks, amounts, IBANs. Never read from, copy from or reference a real data folder, mailbox or bank export. Real-data runs happen outside the repo and their output is never committed.
- **Rust only.** No Python, no Node at build or run time. Stable toolchain, edition 2024. The two shell scripts `install.sh` and `install.ps1` are the installer, not build or run time, and the only exception.
- **Offline by default.** Nothing in M1 or M2 makes a network call. Model and mail access arrive later behind traits and explicit configuration.
- Libraries return typed errors (`thiserror`); the CLI uses `anyhow`. No `unwrap` or `expect` outside tests. No `unsafe`.
- Money is integer minor units (`i64` cents) plus a currency code. Never floats for money.
- Every public function has a test. Before handing work over: `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, all clean.
- Check a crate's current version and maintenance status on crates.io before adding it. Prefer few, well-maintained dependencies. `serde_yaml` is deprecated: do not use it.
- Human-readable output is plain text; every command that reports also takes `--json`.
- No en or em dashes in docs, comments or output. Use " - " or rephrase.
- **Code that moves, deletes or overwrites files** gets a dry-run mode before anyone tests it. Tests and manual runs name only paths inside a temporary directory the test created. Which paths the code accepts or refuses is tested as a pure decision on strings, never by pointing the real command at a drive root, a system folder, a user profile or a network path. This rule exists because a review run once destroyed real files.

## Working method
- Work runs as coder, then reviewer, then the supervising session. A coder works only in the crates named in its brief, on its own branch, and commits there. A reviewer reads and reports; it does not edit. Every review asks the twelve questions of `docs/VISION.md` and reports each one that the change fails, and for money code also the question of `docs/MONEY.md` (f).
- Agents do not start other agents.
- On Windows the toolchain is at `%USERPROFILE%\.cargo\bin`. In Git Bash: `export PATH="$HOME/.cargo/bin:$PATH"`.
