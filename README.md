# europenny

A local-first personal advisor backend, written in Rust. It turns your paperwork (mail, photographed letters, PDFs, bank exports) into checked facts with a known source and serves them to an AI session over MCP, so the session can act as your secretary and advisor without re-reading documents.

**Status:** early. Done: fact sheets with an integrity check and deadlines; a vocabulary of standard fact names with freeform always allowed; bank CSV import with recurring-payment detection and findings; an MCP server with compact subject cards and a bank cross-check; document intake with all-or-nothing filing and recovery; a drop folder pull, a run log, a digest and an unattended server profile (`docs/UNATTENDED.md`). Next: a card-statement import, mail, then an embedding index.

## Use
```
europenny facts check <data-dir> [--user-alias NAME]
europenny facts subjects <data-dir>
europenny facts card <data-dir> <subject>
europenny facts deadlines <data-dir> --within 30
europenny facts vocab [subject-type] [--data <data-dir>]

europenny bank profile-install <repository>/profiles/<folder> --data <data-dir>
europenny bank import <export.csv> --profile <name> --db <store.db>
europenny bank recurring --db <store.db>
europenny bank findings --db <store.db>
europenny bank counterparty <text> --db <store.db>
europenny bank answer <finding-id> <seen|explained|skip_once|not_applicable> --db <store.db> [--words "<what the person said>"]
europenny bank close-account <last-4> --from YYYY-MM-DD --words "<what the person said>" --db <store.db>
europenny bank reopen-account <last-4> --words "<what the person said>" --db <store.db>

europenny intake list --data <data-dir>
europenny intake suggest --data <data-dir> --counterparty "<sender>" [--ref <number>] [--db <store.db>]
europenny intake check <draft.md|-> --data <data-dir> [--original eingang/<file> ...] [--db <store.db>]
europenny intake write <draft.md|-> --data <data-dir> --original eingang/<file> ... [--max-original-mb 250]
europenny intake recover --data <data-dir>
europenny intake review <id> --data <data-dir> [--date YYYY-MM-DD | --undo]
europenny intake review --all-clean --data <data-dir> --until <cut-off>
europenny intake done <id> --data <data-dir> --date YYYY-MM-DD --what "<text>"
europenny intake drop-init <folder> --data <data-dir> [--label <name>] [--create] [--adopt-existing]
europenny intake pull --data <data-dir> [--from <drop-folder>] [--keep-duplicates] [--dry-run] [--max-files N]
europenny intake note eingang/<file> "<why it could not be filed>" --data <data-dir>

europenny index guide
europenny index todo --data <data-dir> [--root <folder>] [--limit 40] [--verify]
europenny index check <entry.md|-> --data <data-dir>
europenny index write <entry.md|-> --data <data-dir>
europenny index stat <path> --data <data-dir>
europenny index prune --data <data-dir>

europenny digest --data <data-dir> [--since last|YYYY-MM-DD] [--mark-read --until <cut-off>] [--db <store.db>]

europenny mcp serve --data <data-dir> [--db <store.db>] [--profile full|read-only|unattended] [--run-limit 20] [--max-original-mb 250]
```
Every reporting command takes `--json`. `facts vocab` shows the standard subject types, document types and fact keys (with aliases), extensible per data folder in `_europenny/vocab.toml`; keys and types outside it are allowed (`docs/SCHEMA.md`, "Vocabulary"). The MCP server and its tools are described in `crates/europenny-mcp/README.md`, the intake in `crates/europenny-intake/README.md`. A drop folder for `pull` is set up only with `europenny intake drop-init`, which refuses system, profile, network and repository folders, writes a marker into the folder and adds it to `<data-dir>/_europenny/europenny.toml`; a pull refuses any folder without that marker; every writing command appends a line to `<data-dir>/_europenny/journal.jsonl`. The index (`docs/INDEX.md`) gives every knowledge file of the data folder that is not a fact sheet one entry under `<data-dir>/_europenny/index/`: what it is, its subjects, the facts and deadlines it states, bound to the file by a hash. A session takes the file's stamp with `index stat` (MCP `index_stat`) before reading it, drafts the entry with that stamp as `source_sha256`, and `index check` and `index write` (and the MCP tools `index_check`, `index_write`) check and write it; the file itself is only read. `index todo` says how much is covered, what is stale and what is left; `index prune` lists entries whose file is gone and never deletes anything; an orphan stays and is shown as gone. Which top-level folders are indexed is set with `[index] roots` and `exclude` in `<data-dir>/_europenny/europenny.toml` (default: every top-level folder except the inbox and hidden ones). The unattended inbox run (pull, file, digest, review only what the person approved, up to the cut-off of the digest they saw) runs against a server started with `--profile unattended` and is described in `docs/UNATTENDED.md`.

## Configuration
The data folder's settings live in `<data-dir>/_europenny/europenny.toml`; every table is optional.

```toml
[index]
roots = ["auto", "wohnen"]     # top-level folders indexed; default: all but the inbox and hidden ones
exclude = ["auto/alt"]

[person]
alias = ["Anna"]               # names that stand for the `user` level in facts

[sessions]
roots = ["/home/me/.client/projects"]  # transcript roots the session tools read
archive = true                 # the default: keep the person's typed messages in _europenny/sessions/raw/
```
`[sessions] archive` is on by default: every registered session's typed messages are kept in `_europenny/sessions/raw/<id>.jsonl` (everything the person typed, secrets included; wrapped pastes only as their length; up to 900 characters of the assistant's text per turn, which can repeat part of a pasted document or a tool result), so that what was decided survives the client deleting old transcripts. The archive goes wherever the data folder goes, backups and version control included. `europenny session forget <id>` removes one session's copy; `archive = false` keeps none (`docs/SESSIONS.md`).
`[person] alias` lists the names a sheet or index entry may write as a fact's `level` when the person said it (`level: Anna`); each counts as `user`. `--user-alias NAME` (on the `facts`, `intake` and `index` commands) overrides it for one run. Without the table only `user` is a person's level, and a misspelled level is a load issue that names this setting (`docs/SCHEMA.md`, "Fact"). Drop folders add their own entries with `intake drop-init`.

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
- `skills/europenny/`: a Claude Code skill for intake and the weekly check
- `fixtures/`: synthetic test data

## Build
```
cargo build --release
cargo test --workspace
```

## Privacy
This repository holds no personal data. Your documents live in your own data folder, which europenny reads locally.

## License
MIT
