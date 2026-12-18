# moneypenny

A local-first personal advisor backend, written in Rust. It turns your paperwork (mail, photographed letters, PDFs, bank exports) into checked facts with a known source and serves them to an AI session over MCP, so the session can act as your secretary and advisor without re-reading documents.

**Status:** early. Done: fact sheets with an integrity check and deadlines; a vocabulary of standard fact names with freeform always allowed; bank CSV import with recurring-payment detection and findings; an MCP server with compact subject cards and a bank cross-check; document intake with all-or-nothing filing and recovery; a drop folder pull, a run log, a digest and an unattended server profile (`docs/UNATTENDED.md`). Next: a card-statement import, mail, then an embedding index.

## Use
```
moneypenny facts check <data-dir> [--user-alias NAME]
moneypenny facts subjects <data-dir>
moneypenny facts card <data-dir> <subject>
moneypenny facts deadlines <data-dir> --within 30
moneypenny facts vocab [subject-type] [--data <data-dir>]

moneypenny bank import <export.csv> --profile c24 --db <store.db>
moneypenny bank recurring --db <store.db>
moneypenny bank findings --db <store.db>
moneypenny bank counterparty <text> --db <store.db>
moneypenny bank ack <finding-id> --db <store.db> --note "dealt with"

moneypenny intake list --data <data-dir>
moneypenny intake suggest --data <data-dir> --counterparty "<sender>" [--ref <number>] [--db <store.db>]
moneypenny intake check <draft.md|-> --data <data-dir> [--original eingang/<file> ...] [--db <store.db>]
moneypenny intake write <draft.md|-> --data <data-dir> --original eingang/<file> ... [--max-original-mb 250]
moneypenny intake recover --data <data-dir>
moneypenny intake review <id> --data <data-dir> [--date YYYY-MM-DD | --undo]
moneypenny intake review --all-clean --data <data-dir> --until <cut-off> [--include-older]
moneypenny intake done <id> --data <data-dir> --date YYYY-MM-DD --what "<text>"
moneypenny intake drop-init <folder> --data <data-dir> [--label <name>] [--create] [--adopt-existing]
moneypenny intake pull --data <data-dir> [--from <drop-folder>] [--keep-duplicates] [--dry-run] [--max-files N]
moneypenny intake note eingang/<file> "<why it could not be filed>" --data <data-dir>

moneypenny index guide
moneypenny index todo --data <data-dir> [--root <folder>] [--limit 40] [--verify]
moneypenny index check <entry.md|-> --data <data-dir>
moneypenny index write <entry.md|-> --data <data-dir>
moneypenny index prune --data <data-dir> [--apply [--expect N]]

moneypenny digest --data <data-dir> [--since last|YYYY-MM-DD] [--mark-read --until <cut-off>] [--db <store.db>]

moneypenny mcp serve --data <data-dir> [--db <store.db>] [--profile full|read-only|unattended] [--run-limit 20] [--max-original-mb 250]
```
Every reporting command takes `--json`. `facts vocab` shows the standard subject types, document types and fact keys (with aliases), extensible per data folder in `_moneypenny/vocab.toml`; keys and types outside it are allowed (`docs/SCHEMA.md`, "Vocabulary"). The MCP server and its tools are described in `crates/moneypenny-mcp/README.md`, the intake in `crates/moneypenny-intake/README.md`. A drop folder for `pull` is set up only with `moneypenny intake drop-init`, which refuses system, profile, network and repository folders, writes a marker into the folder and adds it to `<data-dir>/_moneypenny/moneypenny.toml`; a pull refuses any folder without that marker; every writing command appends a line to `<data-dir>/_moneypenny/journal.jsonl`. The index (`docs/INDEX.md`) gives every knowledge file of the data folder that is not a fact sheet one entry under `<data-dir>/_moneypenny/index/`: what it is, its subjects, the facts and deadlines it states, bound to the file by a hash. A session drafts the entry, `index check` and `index write` (and the MCP tools `index_check`, `index_write`) check and write it; the file itself is only read. `index todo` says how much is covered, what is stale and what is left; `index prune` lists entries whose file is gone and removes them only with `--apply` (and, when a whole folder is gone or many entries would go, only with `--expect N`, the count the dry run showed). Which top-level folders are indexed is set with `[index] roots` and `exclude` in `<data-dir>/_moneypenny/moneypenny.toml` (default: every top-level folder except the inbox and hidden ones). The unattended inbox run (pull, file, digest, review only what the person approved, up to the cut-off of the digest they saw) runs against a server started with `--profile unattended` and is described in `docs/UNATTENDED.md`.

Findings the bank side reports: a payment that did not happen, a series that stopped, a price change, a single charge far above a merchant's usual amount, a new recurring charge, a duplicate, a returned direct debit and a moved payment day. Shopping habits are listed but never alert.

## Why
- Paperwork is read once and becomes a fact with a source and a confidence level.
- Contradictions between documents are surfaced instead of piling up.
- Bank bookings are the ground truth: missed payments, new recurring charges and price changes are reported.
- The advising session stays cheap and focused: it pulls a short subject card, not the documents.

## Layout
- `docs/ARCHITECTURE.md`: layers, tiers, milestones, acceptance cases
- `docs/SCHEMA.md`: the fact sheet format and the integrity rules
- `crates/`: the Rust workspace
- `skills/moneypenny/`: a Claude Code skill for intake and the weekly check
- `fixtures/`: synthetic test data

## Build
```
cargo build --release
cargo test --workspace
```

## Privacy
This repository holds no personal data. Your documents live in your own data folder, which moneypenny reads locally.

## License
MIT
