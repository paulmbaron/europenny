# kontor

A local-first personal advisor backend, written in Rust. It turns your paperwork (mail, photographed letters, PDFs, bank exports) into checked facts with a known source and serves them to an AI session over MCP, so the session can act as your secretary and advisor without re-reading documents.

**Status:** early. Done: fact sheets with an integrity check and deadlines; bank CSV import with recurring-payment detection, findings and acknowledgements; an MCP server that serves compact subject cards, cross-checks payment facts against the bank and searches by keyword (`crates/kontor-mcp/README.md`); document intake, where the session reads and kontor checks the draft and files sheet and originals all or nothing (`crates/kontor-intake/README.md`). Next: mail, then an embedding index next to the keyword search.

## Use
```
kontor facts check <data-dir> [--user-alias NAME]
kontor facts subjects <data-dir>
kontor facts card <data-dir> <subject>
kontor facts deadlines <data-dir> --within 30
kontor facts vocab [subject-type] [--data <data-dir>]

kontor bank import <export.csv> --profile c24 --db <store.db>
kontor bank recurring --db <store.db>
kontor bank findings --db <store.db>
kontor bank counterparty <text> --db <store.db>
kontor bank ack <finding-id> --db <store.db> --note "dealt with"

kontor intake list --data <data-dir>
kontor intake suggest --data <data-dir> --counterparty "<sender>" [--ref <number>] [--db <store.db>]
kontor intake check <draft.md|-> --data <data-dir> [--original eingang/<file> ...] [--db <store.db>]
kontor intake write <draft.md|-> --data <data-dir> --original eingang/<file> ... [--max-original-mb 250]
kontor intake recover --data <data-dir>
kontor intake review <id> --data <data-dir> [--date YYYY-MM-DD | --undo]
kontor intake done <id> --data <data-dir> --date YYYY-MM-DD --what "<text>"

kontor mcp serve --data <data-dir> [--db <store.db>] [--read-only] [--max-original-mb 250]
```
Every reporting command takes `--json`. `facts vocab` shows the standard subject types, document types and fact keys (with aliases), extensible per data folder in `_kontor/vocab.toml`; keys and types outside it are allowed (`docs/SCHEMA.md`, "Vocabulary"). The MCP server and its tools are described in `crates/kontor-mcp/README.md`, the intake in `crates/kontor-intake/README.md`.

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
- `skills/kontor/`: a Claude Code skill for intake and the weekly check
- `fixtures/`: synthetic test data

## Build
```
cargo build --release
cargo test --workspace
```

## Privacy
This repository holds no personal data. Your documents live in your own data folder, which kontor reads locally.

## License
MIT
