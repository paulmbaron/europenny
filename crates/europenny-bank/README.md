# europenny-bank

The bank side of europenny: CSV exports read through profiles, booking lists read from statements, the SQLite store, recurring series, the assessment of every expected payment, and findings. Money is `i64` minor units with a currency code. Nothing here reads the clock or the network.

What a booking is, what coverage and proof mean and what every import reports: `docs/MONEY.md`. How the two ways in work: `docs/STATEMENTS.md`. The store's tables and migrations: `docs/SCHEMA.md`, "Bank store".

## Entry points

| Module | Holds |
|---|---|
| `profile.rs`, `csv_import.rs`, `profile_store.rs` | The profile format (TOML), `parse_csv` and `parse_csv_lenient`, installed profiles under `<data>/_europenny/profiles/`. No bank is compiled in |
| `probe.rs`, `profile_check.rs` | A first look at an unknown export (numbers masked); the dry run of an import with a profile |
| `statement.rs`, `matching.rs` | Booking lists read from a statement, checked against the printed balances and the store; when two bookings are one. Their weak spots are in the module docs |
| `running.rs`, `anchors.rs`, `coverage.rs` | Running-balance checks; balances as anchors and the proven intervals between them; coverage per account and source |
| `store.rs` | `Store::open` (writing commands only: creates, migrates with a backup copy, refuses a store file that is a link or has a second name) and `Store::open_read_only` (changes nothing); imports, statements, retire, restore, held rows, status |
| `recurring.rs`, `assess.rs`, `answers.rs`, `findings.rs` | `detect_series`; `assess`, the one judgement of every expected payment (paid, missing, cannot be checked, not expected, upcoming) that every surface reads; the person's answers to findings; the findings themselves |
| `report.rs` | The one import report of every source |

Callers that write hold the data folder's write lock; the CLI and the MCP tools take it.

## Tests

```
cargo test -p europenny-bank
EUROPENNY_GOLDEN_WRITE=1 cargo test -p europenny-bank --test golden
```

Synthetic data only: `fixtures/bank/` (exports of four invented banks with their profiles) and `fixtures/statements/` (booking lists). `tests/three_banks.rs` reads each bank through its profile and runs the statements against one store; `tests/one_report.rs` holds the golden import report of both ways in; `tests/golden.rs` guards the findings and series output against `tests/golden/*.txt` (the second command rewrites them; the diff shows what changed); `store_scenarios.rs` has one test per case that could lose or double a booking. Contributed profiles of real banks live in the repository's `profiles/` folder and are tested from the CLI crate.
