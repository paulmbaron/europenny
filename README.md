# europenny

Your AI assistant reads your paperwork. europenny checks what it writes down, files it with its source and says when two records disagree.

A local MCP server and CLI in Rust, with no network access and no model inside. It keeps one person's contracts and letters as plain markdown fact sheets, each fact with its source and how firm it is, and their bank bookings in a local SQLite store. The assistant reads the documents; europenny checks each draft against the person's other documents and the bank, binds it to the hashed originals, files it all or nothing, and answers "not covered" instead of "nothing found" when it cannot see.

## What it catches

Everything below runs on the synthetic data in `fixtures/` (invented people, banks and amounts). From the repository root, with `europenny` on PATH:

```
demo=$(mktemp -d)
cp -r fixtures/. "$demo" && cd "$demo"
rm -r data/defekt       # sheets broken on purpose for the tests
europenny bank import bank/musterbank-west-2025-10-to-2026-08.csv --profile bank/profiles/musterbank-west.toml --data data
europenny bank import bank/musterbank-west-2026-07-to-2026-11.csv --profile bank/profiles/musterbank-west.toml --data data
```

Each import prints one report: rows read and refused, the overlap with what is stored (the second file repeats two months of the first; 38 rows are recognised as already stored) and how firm the coverage is.

**A skipped payment and a trial that grew.**

```
$ europenny bank findings --data data --as-of 2026-12-01
Findings as of 2026-12-01: 4 (3 not shown: 3 in history; --all shows them)
...
481325e5  WARNING  missing_payment   Vermietung Lindenhof GbR: the monthly payment expected around 2026-09-02 was never booked; payments resumed on 2026-10-02. Checked on account Girokonto: exported, not balance-proven.
316b4639  WARNING  amount_change     Streamflix Digital Ltd: the monthly payment changed from 0.99 EUR to 27.49 EUR on 2026-10-12.
...
```

**A one-cent difference between two documents.** The leasing application says 512.41 a month, the confirmation 512.40. Both are read from a document, neither replaces the other, so the check stops and asks:

```
$ europenny facts check data
error: [lease-4711] monthly_rate: 2026-03-02-beispiel-leasing-antrag (document 512.41 EUR) vs 2026-03-20-beispiel-leasing-bestaetigung (document 512.40 EUR) - different values; same level (document), no supersession; needs a decision
...
$ europenny facts card data lease-4711
...
  end_date = 2029-04-17 [document; 2026-03-20-beispiel-leasing-bestaetigung; 2026-03-20]
  monthly_rate = 512.40 EUR [document; 2026-03-20-beispiel-leasing-bestaetigung; 2026-03-20; DISPUTED]
      competing: monthly_rate = 512.41 EUR [document; 2026-03-02-beispiel-leasing-antrag]
...
```

The end date shows the other rule: the person's notes said 2029-04-16, the letter says 2029-04-17, and the document wins.

**A contract against the bank.** The subject card an assistant gets over MCP compares payment facts with the booked amounts. One request by hand:

```
$ printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"demo","version":"0"}}}' \
  '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"subject","arguments":{"subject":"gym-beispiel-fitness","as_of":"2026-12-01"}}}' \
  | europenny mcp serve --data data | tail -n 1
```

The reply's text field, line breaks restored:

```
gym-beispiel-fitness | Beispiel Fitness GmbH
2025-09-20-beispiel-fitness-mitgliedschaft:
  monthly_fee = 44.90 EUR
  ...
bank (bookings to 2026-11-30):
  Beispiel Fitness GmbH: monthly -49.90 EUR, collected by the payee, last 2026-11-02, next 2026-12-01
    MISMATCH: monthly_fee 44.90 on the card, booked 49.90 EUR
scope: subject gym-beispiel-fitness: 1 sheet, 0 index entries; 1 source with no reading record ...
```

`MISMATCH` is printed only when the payee name or IBAN links the series to this one subject. The lease card in the same data says `similar payee, not linked: Beispiel Auto Leasing GmbH; not compared: monthly_rate` instead of guessing.

**Deadlines, and what stands behind the answer.**

```
$ europenny facts deadlines data --as-of 2026-12-01
deadlines as of 2026-12-01: 1 overdue, 3 due within 30 days
2026-11-20 OVERDUE 11d [lease-4711] Early cancellation window closes - Decide on early return and write to Beispiel Leasing (sheet 2026-03-20-beispiel-leasing-bestaetigung)
...
scope: all areas: 9 sheets, 0 index entries; not looked at: 5 files not indexed yet; ... 1 source read in part (2026-11-30-beispiel-hausverwaltung-nebenkosten (page 1 of 2)), 7 sources with no reading record ...: their deadlines are not known
```

The scope line is the point: a deadline list that does not say what it did not read looks complete.

## Quickstart

1. Put `europenny` on PATH: a release download, or `cargo install --locked --git https://github.com/pmb0ss/europenny europenny-cli` (Rust 1.89 or newer and a C compiler).
2. In Claude Code: `claude plugin marketplace add pmb0ss/europenny`, then `claude plugin install europenny@europenny`, and name your data folder. A new folder is fine.

From then on every chat registers itself and starts knowing what the record holds. europenny keeps a copy of what you type in Claude Code chats from that moment on, inside your data folder; `docs/SETUP.md` says how to turn that off and how to take the tool out again.

Details, other MCP clients and the data folder layout: `docs/SETUP.md`. Every command describes itself with `europenny --help` and `europenny <command> --help`; every reporting command takes `--json`.

## How it works

- **The session reads, europenny files.** The assistant reads a photo or PDF and drafts a fact sheet. europenny checks the draft (schema, vocabulary, contradictions with the subject's other sheets, payment facts against the bank, the page count of a PDF against what the draft says was read), then moves the originals and writes the sheet all or nothing, under an OS file lock, with a manifest that recovery follows after a crash.
- **Facts carry a source and a level.** `document` beats `user` (the person said so) beats `estimate`. Two different values at the same level are a conflict until a later sheet supersedes one or the person decides.
- **The bank decides for money.** CSV exports come in through a profile per bank layout (TOML, data, not code). europenny finds recurring series and reports missed payments, price changes, new series, duplicates and returned debits, and says where the bank data ends instead of calling a payment missing that it cannot check.
- **Decisions only with the person's words.** A decision read from a chat is recorded only with an exact quote of a message the person typed, checked against the transcript. To keep those words after the client deletes old transcripts, europenny archives what the person typed in every registered chat into the data folder, secrets included; `[sessions] archive = false` turns that off (`docs/SESSIONS.md`).
- **Attended and unattended runs.** `europenny mcp serve --profile full|read-only|unattended` decides which tools the server offers at all. An overnight run gets no tool to approve sheets, answer findings or repair leftovers (`docs/UNATTENDED.md`).
- **No model, no network.** The dependency tables of `crates/*/Cargo.toml` hold no HTTP client and no model SDK; the MCP server speaks over stdin and stdout only.

## What it does not prove

- A fact marked `document` is the session's claim about the document. europenny compares it with other documents and the bank; it cannot read the document itself.
- A new sheet stays unreviewed until the person approves it.
- The persona layer in `docs/PERSONA.md` is a design. Of it only the start brief exists: each new chat is told what the record holds and what is behind, without amounts or deadlines.
- One bank profile ships (`profiles/de-c24`). A session can write a profile for another bank's CSV export; bank statements as PDF or paper are built but not offered to sessions yet (`docs/STATEMENTS.md`).
- Reading chats relies on the Claude Code transcript format, which is internal to the client and may change. A transcript the parser cannot read is reported, never skipped silently.

## Read on

- `docs/VISION.md`: what the tool is for and what it must never become
- `docs/DECISIONS.md`: the design decisions, the alternatives, what they cost
- `docs/ARCHITECTURE.md`: layers, crates, acceptance cases, lessons
- `docs/SCHEMA.md`: the fact sheet format and the integrity rules
- `docs/SETUP.md`: installation and configuration
- `docs/BUILD-METHOD.md`: how it was built with coder and reviewer agents
- `docs/README.md`: every other document, with its status

Build and test: `cargo build --release`, `cargo test --workspace`.

This repository holds no personal data. Licence: MIT.
