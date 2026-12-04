# kontor-mcp

An MCP server over kontor's fact sheets and bank store. An AI session that acts as a person's secretary and advisor reads checked facts and bank findings through it instead of reading documents. Answers are compact plain text, a few hundred tokens each; every tool also takes `format: "json"`.

The server speaks MCP over stdio through the official Rust SDK (`rmcp`, pinned to 3.12.1). Nothing but protocol messages is written to stdout. It makes no network calls.

## Run

```
kontor mcp serve --data <data-dir> [--db <path>] [--sheets-dir akten] [--user-alias NAME ...]
```

- `--db` defaults to `<data>/_kontor/kontor.db`. A missing store is not an error: the bank tools say that no bank data has been imported. The server never creates the store.
- A missing data folder stops the server at start with a message on stderr (exit code 2).
- The data folder and the store are read again on every call, so the session always sees the current state. `as_of` defaults to the system date.

## Register in an MCP client

Claude Code:
```
claude mcp add kontor -- kontor mcp serve --data /path/to/data
```

Clients that take a JSON configuration (for example Claude Desktop):
```json
{
  "mcpServers": {
    "kontor": {
      "command": "C:\\Tools\\kontor.exe",
      "args": ["mcp", "serve", "--data", "D:\\Daten"]
    }
  }
}
```

## Tools

All tools are read-only except `ack_finding`. Bad arguments, unknown subjects and unreadable data come back as tool results flagged as errors, with a message the session can act on; the server does not exit.

| Tool | Arguments | Returns |
|---|---|---|
| `overview` | `as_of` | Subjects, sheets, unreviewed sheets, unresolved conflicts, sheets with load issues; overdue and due-in-30-days deadlines with the next three; bank: latest booking, latest import, number of obligations, current findings by severity and the top five |
| `subjects` | `filter` | One line per subject: key, counterparty, sheet count, open deadlines, conflicts, issues |
| `subject` | `subject`, `as_of` | The subject card (below) |
| `deadlines` | `within_days` (30), `as_of` | Overdue and upcoming deadlines with subject and sheet, and a warning when sheets may be missing deadlines |
| `findings` | `include_history`, `min_severity`, `as_of` | Current bank findings with their short ids |
| `recurring` | `class`, `direction`, `filter` | One line per series: counterparty, cadence, amount, class, who initiates, last and next date; two-booking candidates |
| `counterparty` | `text`, `from`, `to`, `limit` (12) | Count and sum per direction, then the most recent bookings |
| `search` | `query`, `limit` (8) | Keyword hits in sheets (title, counterparty, subject, refs, facts, notes, body) and bank payees. All words must match within one item; ranked by hits, then recency |
| `ack_finding` | `id` (or a unique prefix of at least 4 characters), `note` | Acknowledges a bank finding. Only to be called after the person confirmed the item is dealt with |

Every tool also takes `format` (`text` or `json`). Unknown argument names are rejected with the name in the message.

## The subject card

```
lease-4711 | Beispiel Leasing GmbH | refs: contract_no=BL-4711, plate=XX-AB 123
2026-03-02-beispiel-leasing-antrag:
  down_payment = 0.00 EUR
  mileage_per_year = 13100-17099 km [est: Band derived from last three service records]
  term_months = 36 months
2026-03-20-beispiel-leasing-bestaetigung:
  end_date = 2029-04-17 (beats user 2029-04-16)
  monthly_rate = 635.10 EUR DISPUTED vs 635.11 EUR (2026-03-02-beispiel-leasing-antrag)
  residual_value = 14250.00 EUR
deadlines:
  2026-11-20 OVERDUE 14d: Early cancellation window closes - Decide on early return and write to Beispiel Leasing
  2026-12-18 in 14d: Mileage declaration due - Send odometer photo
bank: no recurring series matches Beispiel Leasing GmbH or the refs; not checked: monthly_rate
```

- First line: subject, counterparties, refs.
- Facts are grouped by the sheet they come from. The sheet id is given once per group; the document date is added only when it differs from the date in the id. A group header carries `[UNREVIEWED]` for a draft sheet and the status when it is not `open`. Sheets that hold no current fact are listed on one `other sheets:` line.
- A fact line is `key = value unit`. The level is shown only when it is not `document`: `[user]`, `[est: <note, shortened>]`, or `[level?]` when the sheet gave none. `(beats user 2029-04-16)` names a lower-level value the fact overrides. `DISPUTED vs <value> (<sheet>)` gives the competing values of an unresolved equal-level conflict. `unknown` is shown as `unknown`; `(later: unknown in <sheet>)` marks a value a newer sheet no longer knows.
- `deadlines:` lists all open deadlines with `OVERDUE 14d`, `TODAY` or `in 6d`, and `[sheet closed]` or `[sheet superseded]` when the sheet is not open.
- `issues:` lists load and structure problems of the subject's sheets.
- `bank` cross-checks the card against the bookings (the bank is ground truth for money):

```
bank (bookings to 2026-11-30):
  Beispiel Fitness GmbH: monthly -49.90 EUR, collected by the payee, last 2026-11-02, next 2026-12-01
    MISMATCH: monthly_fee 44.90 on the card, booked 49.90 EUR
```

### How the bank cross-check decides

A recurring series belongs to the subject when, in this order:
1. its counterparty has the same normalized name as a counterparty of the subject (case, umlauts, punctuation and legal forms such as GmbH ignored; no partial names, so "Beispiel GmbH" never claims "Beispiel Fitness GmbH");
2. a ref of the subject is an IBAN equal to the series IBAN;
3. a ref with at least five letters or digits, one of them a digit, appears as whole tokens in the purpose text of the series' latest booking (`matched by ref customer_no in purpose`).

A fact counts as a regular payment when its value is a number with a currency unit and its key holds a payment word (`rate`, `premium`, `rent`, `instalment`, `advance`, `subscription`, `beitrag`, `miete`, `abschlag`) or a cadence word (`monthly`, `yearly`, `quarterly`, `weekly`), and no one-off word (`deposit`, `down`, `balance`, `residual`, `total`, `refund`, `interest`). A cadence word limits the comparison to series of that cadence. Amounts are compared exactly, in minor units, by absolute value:

- `agrees`: a fact, or the sum of all payment facts (rent plus utilities advance), equals the booked amount;
- `booked ... matches the competing ...`: only a disputed fact's competing value equals it;
- `MISMATCH ... matches an earlier booking`: the fact is a price the series had before;
- `MISMATCH`: no fact equals it; both numbers are given;
- `variable amount; not compared`.

No series, no claim: a payment fact without a matching series is listed as `not checked`.

## Server instructions

The `instructions` field of the initialize result tells the session what the data is, how the three levels rank, that disputed, unreviewed and unknown values and bank mismatches must be reported as such, which tool to use when, and that bank data is only as fresh as the last import. The text is `kontor_mcp::INSTRUCTIONS`.

## Library use

The handlers are plain functions: `kontor_mcp::call_tool(&ctx, name, args)` with a `Ctx` that carries the settings, the date to treat as today and the acknowledgement timestamp. They never read the clock; `serve_stdio` does, once per call.
