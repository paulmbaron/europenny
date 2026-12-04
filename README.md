# kontor

A local-first personal advisor backend, written in Rust. It turns your paperwork (mail, photographed letters, PDFs, bank exports) into checked facts with a known source and serves them to an AI session over MCP, so the session can act as your secretary and advisor without re-reading documents.

**Status:** early. Milestone 1 (fact sheets, integrity check, bank import, recurring payments, findings) is in progress.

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
