# Bank statements from any bank

Status: design, 2026-12-18. Milestone B1. Serves principle 3 of `docs/VISION.md`: the session reads, the tool checks and keeps.

## Why
The bank store had one built-in CSV profile and a command line import. A second user has another bank, and an account that only issues PDF statements stayed invisible to every finding. The tool must not grow a parser per bank. A session can read any statement; the tool has to be able to check what the session hands over.

## Two ways in, both through a check
**1. A CSV export of any bank: the session writes the profile.** Profiles are TOML files already (`crates/moneypenny-bank/src/profile.rs`). New: `statement_probe` shows the session the first lines of a file as text, the detected delimiter, encoding and header candidates, and nothing else. The session drafts a profile. `profile_check` runs the import dry: rows parsed, rows refused with the reason and line number, date range, sum of debits and credits, the labels in the kind column that the profile does not map, and how many rows already exist in the store. `profile_write` stores the profile under `_moneypenny/profiles/<name>.toml`; `bank_import` then imports with it. The next export of that bank needs no session work.

**2. Anything else (a PDF statement, a screenshot, a paper statement photographed): the session writes the bookings.** The session reads the statement and drafts a booking list: account label, statement period, opening and closing balance as printed, then one line per booking with date, amount in minor units, counterparty, purpose and kind. `bookings_check` verifies what can be verified without understanding the document: opening balance plus the bookings equals the closing balance, every date lies in the period, no duplicate inside the draft, overlap with bookings already stored, continuity with the previous statement of that account (its closing balance is this one's opening balance). A draft that does not add up is refused, with the difference. `bookings_write` stores it with the statement file as source and the level `document`; the file itself is filed like any original.

A statement without printed balances cannot be proven complete. It is accepted with a warning that stays on the account ("not balance-checked"), and findings that depend on completeness (a missing payment) are not raised from it.

## Rules
- No format knowledge in the tool beyond the profile fields. No model call.
- An account is named by the person or the session; its number is never shown in full.
- Imports stay idempotent: the same booking from a CSV and from a PDF statement is one booking.
- Profiles full, unattended and read-only: probe and checks everywhere; writes not in read-only; unattended imports only with a profile that already exists.

## Acceptance
Synthetic fixtures only: three invented banks with different delimiters, date formats and sign conventions imported through session-written profiles; a statement draft that balances, one that is off by one booking, one that overlaps a CSV import; continuity across two statements.
