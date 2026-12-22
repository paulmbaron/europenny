# europenny-mcp

The MCP server of europenny: an AI session reads checked facts, the index, bank findings and recorded decisions through it instead of reading documents, and files new documents through it. Answers are compact plain text; every tool also takes `format: "json"`. The server speaks MCP over stdin and stdout through the official Rust SDK (`rmcp`, pinned) and makes no network call.

## Run

```
europenny mcp serve --data <data-dir> [--profile full|read-only|unattended]
```

`europenny mcp serve --help` lists the other options (`--db`, `--run-limit`, `--max-original-mb`, ...). Registering the server with a client: `docs/SETUP.md`.

## Profiles

`PROFILE_TABLE` in `src/tools.rs` classes every tool for the read-only and the unattended profile; the full profile offers every tool that is offered at all. A tool outside the profile is missing from `tools/list` and refused by name if called. Five statement tools (`HELD_BACK`) are listed by no profile until statements have balance anchors (`docs/STATEMENTS.md`). A test checks that every tool is in the table exactly once. The profiles in words: `docs/UNATTENDED.md`.

## Where things are described

| Topic | Where |
|---|---|
| What each tool does and takes | its `description` and `input_schema` in `src/tools.rs`, `src/intake.rs`, `src/index.rs`, `src/files.rs`, `src/bank_tools.rs`, `src/sessions.rs` |
| The server instructions every client receives | `INSTRUCTIONS` in `src/tools.rs` |
| The subject card and the bank cross-check (`agrees`, `MISMATCH`, `differs`, `not compared`) | module docs of `src/card.rs` |
| The four answers (not found, not covered, not read, unknown) and the scope line | `src/answer.rs`, `docs/COVERAGE.md` |
| Search: what can be found, the ranking, the lines shown | `src/items.rs`, `src/rank.rs`, `src/search.rs` |
| Index tools | `docs/INDEX.md` |
| Bank import, profiles, statements | `docs/MONEY.md`, `docs/STATEMENTS.md` |
| Session and project tools | `docs/SESSIONS.md` |
| Opening the bank store read-only, upgrades with a backup copy | `crates/europenny-bank/src/store.rs`, `docs/SCHEMA.md` ("Bank store") |

Limits that hold for every tool: string arguments are capped (`MAX_ARG_CHARS` and friends in `src/tools.rs`), a text answer longer than about 8,000 characters is cut at a line with `... N more; narrow with <argument>`, JSON is never cut, and every value from a sheet or the bank is printed on one line. Bad arguments and unreadable data come back as tool results flagged as errors; the server does not exit. A missing data folder does not stop it: every tool then names the folder.

## Library use

`call_tool(&ctx, name, args)` runs one tool. `Ctx` carries the `Settings`, the date treated as today, the timestamp for answers and a `BankCache` that keeps bookings, series and findings while the store file is unchanged. Handlers never read the clock; `serve_stdio` does, once per call, and `EuropennyServer` holds the one cache all calls share. `tool_definitions`, `listed_tool_definitions(profile)` and `offer(profile, name)` expose the tool list and the profile table.

## Tests

```
cargo test -p europenny-mcp
cargo test -p europenny-mcp --test timing -- --nocapture
```

The unit tests call the tools on temporary copies of `fixtures/` and on synthetic stores. `tests/grown.rs` checks that outputs stay the same and fast on a grown synthetic folder (400 sheets, 1,200 inbox files); `tests/timing.rs` times every bank-backed tool on about 2,200 synthetic bookings. `crates/europenny-cli/tests/mcp_stdio.rs` talks to the real binary over stdio.
