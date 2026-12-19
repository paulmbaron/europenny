# europenny-bank

The bank side of europenny: bank exports read through CSV profiles, booking lists read from statements, the SQLite transaction store, recurring series and findings. The bank is ground truth for money. Money is `i64` minor units with a currency code; nothing here reads the clock or the network.

## Reading bookings

- **CSV through a profile** (`profile.rs`, `csv_import.rs`). A profile is TOML: delimiter, encoding (`utf-8`, `windows-1252`, `iso-8859-1`), lines before the header, date pattern, amount format and sign, column names, bank labels to kinds (`docs/SCHEMA.md`). No bank is compiled in (`docs/MONEY.md`): a profile is a file, or installed in the data folder (`profile_store.rs`: `<data>/_europenny/profiles/<name>.toml`, names checked by `profile_name_problem`, a pure function). `parse_csv` refuses a file at its first bad row; `parse_csv_lenient` collects bad rows with their line numbers.
- **Probe** (`probe.rs`). What a file looks like before there is a profile: encoding and BOM, line ending, delimiter candidates, the likely header line and its columns, the first lines with IBANs and long digit runs masked (`mask_numbers`).
- **Profile check** (`profile_check.rs`). `check_profile` runs an import dry: rows read and refused, dates, sums, unmapped labels, accounts, sample rows, and with a store what is already there.
- **Statement booking lists** (`statement.rs`). A list a session read from a PDF, screenshot or paper statement, as TOML (`docs/SCHEMA.md`). `check_statement` checks that the bookings add up to the printed balances, the period, repeats, the account (by `account_id`, never by name), bookings already stored (paired by date and amount for a balance-checked list, carefully by text otherwise; `matching.rs`), undecided lines, stored bookings the statement does not show, `same_as`, and continuity with the account's other statements. What it cannot catch is in the module docs.
- **One booking from two sources** (`matching.rs`). Counted keys decide when two bookings are one; the wider rule only lists candidates for the person to decide. Its weak spots are in the module docs and in `docs/STATEMENTS.md`.
- **Running balance** (`running.rs`). With a `balance` column and a declared row order, each row is checked against the one before; consistent stretches prove the days inside them.

## The store

`Store` (`store.rs`) holds bookings, imports, acknowledgements, statements, booking sources, held rows and coverage. `Store::open` creates and migrates and is for writing commands only; it refuses a store file or journal that is a link or has a second name (`links.rs`). `Store::open_read_only` changes nothing and reads an older store as it is; schema versions and migrations are in `docs/SCHEMA.md`. `import` and `import_with_profile` deduplicate by content, then against other imports by bank id or counted (date, amount, currency, payee), skip rows that are stored statement bookings, and hold rows that fall into a balance-checked period without pairing or are probably a statement booking; `write_statement` stores a booking list all or nothing after checking it again inside the transaction, and for a balance-checked list refuses it when the store's live bookings of the period are not exactly its lines. A statement never retires a booking: `retire`, `restore` and `accept_held` are the person's commands, `status`, `booking` and `status_lines` report. The cases that could lose or double a booking have one test each in `store_scenarios.rs`. Callers that write hold the write lock (the CLI and the MCP tools take it).

**Coverage** (`coverage.rs`): per account and import, the period a source covers and how firmly (`balance_checked`, `export`, `not_balance_checked`). `Store::coverage(account)` gives the merged intervals with the firmest source over each, `Store::covered_on(account, date)` whether a day is covered and by what. Imports from before schema 3 have none. The findings do not read it yet.

## Series and findings

`detect_series` (`recurring.rs`) finds recurring series; `findings` and `findings_with` (`findings.rs`) report missed payments, stopped series, amount and schedule changes, unusual charges, duplicates, returned debits and accounts whose data lags. `findings_with` and `data_horizon_with` take the store's `unchecked_periods`: statements stored without printed balances, inside which missing and stopped payments are not reported and which end an account's data horizon the day before they start. Without such periods the results are as before; `tests/golden.rs` guards that.

## Tests

Synthetic data only: `fixtures/bank/` (exports of four invented banks, Musterbank West, Nord and Sued and Harbour, with their profiles) and `fixtures/statements/` (booking lists). `tests/three_banks.rs` reads each bank through its profile and runs the statements against one store; `tests/one_report.rs` holds the golden import report of both ways in. Contributed profiles of real banks are in the repository's `profiles/` folder, outside the crates.
