# europenny-mcp

An MCP server over europenny's fact sheets, index and bank store. An AI session that acts as a person's secretary and advisor reads checked facts and bank findings through it instead of reading documents. Answers are compact plain text, a few hundred tokens each; every tool also takes `format: "json"`.

The server speaks MCP over stdio through the official Rust SDK (`rmcp`, pinned to 3.12.1). Nothing but protocol messages is written to stdout. It makes no network calls.

## Run

```
europenny mcp serve --data <data-dir> [--db <path>] [--sheets-dir akten] [--user-alias NAME ...] [--inbox eingang] [--profile full|read-only|unattended] [--run-limit 20] [--max-original-mb 250]
```

- `--profile` decides which tools the server offers. One table in the code (`PROFILE_TABLE` in `src/tools.rs`) classifies every tool, and a test checks that each tool is in it exactly once. A tool outside the profile is missing from `tools/list` and refused by name if called anyway ("`<tool>` is not available: this server runs ..."; nothing changes).

  | Tool | `full` (default) | `read-only` | `unattended` |
  |---|---|---|---|
  | overview, subjects, subject, search, deadlines, findings, recurring, counterparty, files | yes | yes | yes |
  | inbox, intake_guide, subject_suggest, sheet_check | yes | yes | yes |
  | sheet_write | yes | no | up to `--run-limit` sheets per server run (default 20), then "run limit reached" |
  | inbox_pull, inbox_note | yes | no | yes |
  | sheet_review, ack_finding, intake_recover | yes | no | no |
  | digest | yes | without `mark_read` (and `until`); refused if given | the same |
  | index_todo | yes | report only: without `report_only` and `verify`, never refreshes a stamp or reads a file; `report_only: false` and `verify: true` are refused | yes |
  | index_guide, index_stat, index_check | yes | no | yes |
  | index_write | yes | no | up to 400 entries per server run (counted apart from sheets), then "run limit reached" |
  | statement_guide, statement_probe, profile_check, bank_status | yes | yes | yes |
  | bank_import | yes | no | yes, with an installed profile only (it takes no profile text) |
  | profile_write | yes | no | no |
  | bookings_check, bookings_write, booking_retire, booking_restore, held_accept | held back: listed by no profile, refused when called (statements wait for balance anchors, `docs/STATEMENTS.md`) | no | no |

  `--read-only` stays as the alias of `--profile read-only`; both together are a usage error. The unattended profile is the one an unattended inbox run uses (`docs/UNATTENDED.md`). A failed `sheet_write` does not count against the run limit; the count lives as long as the server process.
- `--max-original-mb` is the largest original `sheet_write` files (default 250 MB); a larger one is refused with its size and the limit.
- `--inbox` names the inbox folder inside the data folder (default `eingang`).

- `--db` defaults to `<data>/_europenny/europenny.db`. A missing store is not an error: the bank tools say that no bank data has been imported. Reading tools open the store read-only in every profile and never migrate it (`Store::open_read_only`): a missing or empty store is "no bank data", a file without the store's schema is "not a europenny bank store", a newer schema is an error. A version 2 store is read as it is, without statement periods, and `findings` and `overview` add a line naming the writing command that upgrades it; version 1 (no acknowledgements) is refused with that command. The writing tools `ack_finding`, `profile_write`, `bank_import`, `bookings_write`, `booking_retire`, `booking_restore` and `held_accept` open it for writing only under the data folder's write lock and only when it lies directly in `<data>/_europenny/`; an older store is copied beside it (`<name>.v<old>.bak`, by exclusive create) and migrated there, with one `bank_migrate` run log line that names the copy; a failed copy stops the upgrade. Only `bank_import` and `bookings_write` create the store. The store file, its `-journal` and `-wal` are never opened for writing when they are a link or have a second name (a hard link). That check is by path, before SQLite opens the file again by path, and SQLite creates its `-journal` at each write without a new check; this is accepted because the store is written only under the write lock inside the data folder. The CLI with a `--db` outside a data folder takes the same lock in the folder the store lies in (and writes no run log).
- A missing data folder does not stop the server: it warns on stderr, starts, and every tool returns the error `data folder not found: <path>`, so the session can tell the person.
- The fact sheets are read again on every call. The store is opened on every call; its bookings, detected series and findings are kept in memory while the store file is unchanged (same size, modification time, booking count and import count). An import changes the file and so refreshes them; `ack_finding` clears them. A session therefore always sees the current state, and a repeat call does not detect series again.
- `as_of` defaults to today, the local date (the person's day, as in `europenny facts` and `europenny bank`).

## Register in an MCP client

Claude Code:
```
claude mcp add europenny -- europenny mcp serve --data /path/to/data
```

Clients that take a JSON configuration (for example Claude Desktop):
```json
{
  "mcpServers": {
    "europenny": {
      "command": "C:\\Tools\\europenny.exe",
      "args": ["mcp", "serve", "--data", "D:\\Daten"]
    }
  }
}
```

## Tools

All offered tools are read-only except `ack_finding`, `profile_write`, `bank_import`, `sheet_write`, `sheet_review`, `intake_recover`, `inbox_pull`, `inbox_note`, `index_write`, `index_todo` (when it refreshes the stamps of entries whose file was only touched, unless `report_only`) and `digest` with `mark_read`; each of these takes the data folder's write lock and appends a line to the run log `_europenny/journal.jsonl`; when that line cannot be written the change stands and the result carries a `warning:` line (a `warnings` list in JSON). Bad arguments, unknown subjects and unreadable data come back as tool results flagged as errors, with a message the session can act on; the server does not exit.

| Tool | Arguments | Returns |
|---|---|---|
| `overview` | `as_of` | Subjects, sheets, unreviewed sheets, unresolved conflicts, sheets with load issues; overdue and due-in-30-days deadlines of sheets and index entries with the next three (an entry deadline ends `(indexed: <file>)`); the index coverage line (`index: N of M files covered, S stale, O orphans`, then `, and U not observable (<reasons>)` and `; P index problems` when there are any; counted without writing or reading any file, kept for the server run while no name, size or time changes) and `index: not read: <reason>` when the index cannot be read; bank: latest booking, latest import, number of obligations, current findings by severity and the top five. The text stays within 2,000 characters: the next deadlines and top findings are shortened, then dropped from the end of their list with `... N more deadlines; see deadlines`; counts, warnings, the coverage and index lines and where the bank data ends are never cut |
| `subjects` | `filter` | One line per subject: key, counterparty, sheet count, open deadlines, conflicts, issues |
| `subject` | `subject`, `as_of`, `limit` (200) | The subject card (below), with what index entries hold for the subject. A subject that only index entries name gets a card too. With `format: json`, at most `limit` facts per source sheet and `limit` earlier values per fact, and `truncated` (true when anything was left out) |
| `deadlines` | `within_days` (30), `as_of` | Overdue and upcoming deadlines with subject and sheet, and those of index entries with `(indexed: <file>)` (`, stale` when the file changed since); deadlines of entries whose file is gone are counted, not listed; a warning when sheets or entries may be missing deadlines. When no sheet can be read it says so and still lists the entry deadlines; `index: not read: <reason>` when the index cannot be read; with nothing to list, `not looked at: ...` names files not indexed yet, stale ones and what the walk could not observe. JSON: the sheet report plus `indexed` (`items` with `file` and `mark`, `gone_not_shown`, `entries_with_deadline_risk`, `notes`) |
| `findings` | `include_history`, `min_severity`, `as_of` | Current bank findings with their short ids; with `include_history` also past and acknowledged ones, the latter with their note |
| `recurring` | `class`, `direction`, `filter` | One line per series: counterparty, cadence, latest amount (and its last change), class, who initiates, last and next date or `no booking since` (never for a date after the series' bank data ends: then `(not checked: bank data ends <date>)`); two-booking candidates. JSON: one compact object per series with the same fields and the series id, no occurrences |
| `counterparty` | `text`, `from`, `to`, `limit` (12) | Count and sum per direction, then the most recent bookings |
| `search` | `query`, `limit` (8) | Keyword hits in sheets (title, counterparty, subject, refs, facts, notes, body), index entries (path, title, kind, summary, subjects, fact keys and values, deadlines, body) and bank bookings (payee, purpose, category and subcategory), grouped by payee: a payee name hit counts its bookings, a purpose or category hit says `via purpose` or `via category` with the latest matching text, the count, the date range and the sum (debits and credits shown apart when both occur; `(no payee)` for bookings without one). All words must match within one item (a sheet, or one booking); umlauts fold both ways (`ä` and `ae`, `ß` and `ss`). A fact hit carries its level, `DISPUTED`, `[superseded]`, `(beaten by <level> <value>)`, `(replaced by <newer sheet>)`, `(the card keeps the value from <sheet>)` for an `unknown` that does not erase a known value, or `(same value as <sheet>)`; values that are not current rank last, then by hits and recency. An index hit reads `index <path> [subjects]: <line>`; a fact line on it says `(same value as <sheet>)` or `(differs from the checked <value> in <sheet>)` (not current), and a stale, gone or unchecked entry ends `[stale]`, `[gone]` or `[unchecked (<reason>)]` (not current); on a full tie it ranks after sheet and payee hits. Only the text of a line is shortened, never its tags. No hits: a line `not searched or behind: ...` names files not indexed yet, stale ones, what the walk could not observe, an index that could not be read and where the bank data ends. JSON: every hit has `origin` (`sheet`, `index` or `bank`) and `kind` (`sheet`, `payee`, `file`); `not_looked_at` |
| `ack_finding` | `id` (16 hex digits or a unique prefix of at least 4), `note` | Acknowledges a bank finding. Only to be called after the person confirmed the item is dealt with |
| `inbox` | | Files in the inbox folder (one subfolder level), at most 50, oldest first, with the total: path, kind, size, date, SHA-256, `new` or `already filed as <sheet>`; likely page groups as a guess, in likely page order; HEIC flagged; leftovers of an interrupted write ("already filed, safe to clear", "not filed, will be moved back", "needs a look") with a pointer to `intake_recover` |
| `intake_guide` | `subject_type` | Without `subject_type`: the filing procedure, the sheet fields, the three levels, the standard subject types and a synthetic example. With it: that type's standard keys (key, kind, cadence, one-line meaning) and the generic keys by name; a type outside the standard list gets the generic keys with meanings, not an error. Each answer says that keys and types outside the lists are fine when nothing fits, after reusing the subject's own keys, and stays under 3,000 characters. Only on request; the server instructions point to it |
| `subject_suggest` | `counterparty`, `refs`, `subject` | Existing subjects with the reason (`equal name`, `similar name`, `ref <key> = <value>`, `same key`, `similar key`) and recurring bank series at that sender |
| `sheet_check` | `draft`, `originals`, `vault`, `new_vault`, `as_of` | The verdict `sheet_write` will reach with the same arguments, without writing: errors, warnings, conflicts, overrides, keys read under their standard name, vocabulary notes, what europenny will set, where the originals go, and the bank cross-check of the draft's payment facts |
| `sheet_write` | `draft`, `originals`, `vault`, `new_vault` | Files the sheet and its originals all or nothing (see `crates/europenny-intake/README.md`) |
| `sheet_review` | `id`, `date` or `undo`; or `all_clean` with `until` | Sets `reviewed` to a date (default today) or back to `false`, editing that one line. Only after the person confirmed the facts. A date in the future or before the sheet's `doc_date` is refused. With `all_clean: true`, `until` (the `read_until` cut-off of the digest the person approved) and no id: the unreviewed sheets that digest listed (filed since the digest was last read up to that cut-off), as it showed them, that have no error, conflict, warning or `unknown` value and whose originals are unchanged, under one lock; never a sheet written after the cut-off; when a listed sheet changed since the digest showed it none is reviewed and the changed ones are named (`changed`), and sheets the digest did not list are named (`unlisted`); the others listed with the reason, the sheets after the cut-off and the older unreviewed sheets it left alone (those are reviewed one by one). Without `until`, or with a malformed, foreign, future or outdated cut-off, it refuses. Only after the person approved the digest, before marking it read |
| `intake_recover` | | Repairs what an interrupted `sheet_write` or `inbox_pull` left behind and reports what needs a look (see `crates/europenny-intake/README.md`, "Recovery"). Every `sheet_write` and `inbox_pull` runs it first; with nothing to recover it changes nothing |
| `inbox_pull` | `from`, `keep_duplicates`, `dry_run` | Moves new files directly in the drop folders the person set up with `europenny intake drop-init` (command line only; there is no tool for it) into the inbox (see `crates/europenny-intake/README.md`, "Pull"); `from` only picks one of them, any other folder, and a folder whose marker does not match the configuration, is refused. More files than `[intake] max_files` (50): nothing moves. `dry_run: true` lists what would be moved, set aside and skipped and changes nothing. Counts and one line per file moved |
| `inbox_note` | `file`, `note` | A run log note on an inbox file that could not be read or filed; the file stays, the digest shows it |
| `digest` | `since` (`last` or a date), `as_of`; or `mark_read` with `until` | The digest (see `crates/europenny-intake/README.md`, "Digest"): needs you, filed since the last read digest, waiting, and the cut-off line `read_until: <position>-<check>-<start>-<listed>-<content>` with the number of sheets filed since the last read up to it (and how many are listed when the list is cut); under 2,500 characters. JSON: `{"digest": {..., "read_until", "covers_filed", "newest_entry"}}`, cut like the text (`total` and `filed_total` keep the counts). `mark_read: true` with `until` (that cut-off) marks that digest read, only after the person saw it, and answers with a confirmation (`marked_read_until`, `filed`, `warnings` in JSON); without `until` it refuses |
| `index_guide` | | How to index a file that is not a fact sheet: the procedure, the entry fields and an example, under 3,000 characters (`docs/INDEX.md`) |
| `index_todo` | `root`, `limit` (40), `verify`, `report_only` | The coverage line (`index: N of M files covered, S stale, O orphans`), counts per root and state, the filed originals left to their sheets, the next files (stale first, then unindexed) grouped by folder with size, extension and, for a file up to 256 KB stored on this machine, its current stamp (a larger or not local file says take `index_stat`; a stale folder entry with no stale file below it is listed too), what the walk could not see (links, unreadable or too deep folders, files outside the roots), orphan entries (kept, shown as gone; nothing deletes them), leftover temporary files and entry problems. A file that was only touched is hashed and its entry's stamps refreshed. `verify` reads and hashes every indexed file (in a cloud folder this downloads online-only files). `report_only` (always so on a read-only server) refreshes nothing, takes no lock, writes no run log line and reads no file: an entry whose file's size or time differs from its stamps counts as stale, changed by size or time, unread; no stamps are given. The coverage line adds `and U not observable (<reasons>)` for what the walk could not see |
| `index_stat` | `path` | The stamp of a file or folder now: `source_sha256` (of the content; of a folder, of the listing of every file below it: names, sizes and modification times), size, modification time. Take it before reading the file and give it in the draft as `source_sha256`. It shows only that the file did not change between the stamp and the write, not that it was read. Reads only |
| `files` | `folder`, `subject`, `kind`, `query`, `path`, `limit` (30, at most 200), `offset` | Without arguments: the entries per root with how many are stale or gone. With `folder` (a root or deeper), `subject`, `kind` or `query` (every word in path, title, kind, summary, subjects, facts or deadlines): one line per entry, `path \| kind \| title \| date \| state` (`current`, `stale`, `gone`, `out of scope`, `unchecked (<reason>)`), by path, then `... N more; next offset K`. With `path`: the whole entry with its facts, deadlines and notes. An index that cannot be read starts the answer with `index: not read: <reason>` (JSON `index_notes`). JSON: `total`, `offset`, `entries`, `more`, `next_offset`. Reads only; CLI `europenny index files` |
| `index_check` | `draft` | The verdict `index_write` will reach, without writing: field errors and limits, scope, whether the file exists, whether `source_sha256` is the file's stamp now, whether an entry is replaced, vocabulary notes. JSON: `can_write`, `exit_code`, `check` |
| `index_write` | `draft` | Writes `_europenny/index/<path>.md` (a folder: `<folder>/_folder.md`) with `sha256`, `size`, `modified` and `indexed` added, under the write lock, through a new temporary file and a rename; refused when the file changed since `source_sha256`; replaces only an older entry of the same path, never another file; the described file is only read |
| `statement_guide` | | How to bring bank bookings in through a CSV export and a profile: the order of calls, the profile format and the installed profiles; a statement without a CSV export is not yet supported, and the session asks the bank's site for an export; under 3,000 characters (`docs/STATEMENTS.md`). The server instructions point to it |
| `statement_probe` | `file` | Encoding, byte order mark, line ending, delimiter candidates with counts, the likely header line with `skip_lines` and its columns, and the first 20 lines (IBANs and numbers of seven or more digits masked, also when printed in spaced groups). Nothing below `_europenny/` is read. `file` is an inbox path or a path inside the data folder |
| `profile_check` | `file`, `profile` (a known name) or `profile_toml` (a draft) | The import run dry: the import itself on a copy of the store in memory, its report (`docs/MONEY.md` (d)) with every refusal under the outcome ("would be stored" or "would be refused"), then what the profile read: rows read, rows refused with line and reason (15 listed, then a count), debit and credit sums, kind labels not mapped, three rows as read beside the raw line. The verdict and `imports_cleanly` come from the same run; `profile_write_refuses` says why `profile_write` would refuse the profile (also a likely day and month swap without `date_order_confirmed`). Writes nothing, creates no store |
| `profile_write` | `name`, `profile_toml`, `file`, `replace` | Checks the profile on `file` again (no row may be refused) and stores it as `_europenny/profiles/<name>.toml`. The name is lowercase letters, digits and hyphens, equal to the name in the TOML. A different stored profile of the name is replaced only with `replace: true`; the same text again is `unchanged` |
| `bank_import` | `file`, `profile` | Imports with a profile installed in the data folder (`europenny bank profile-install`, or `profile_write`); rows already stored, by CSV or from a statement, are not stored again, also when the bank changed its ids, the profile gained `bank_id` or a label was reworded ("already in the store under another form"). A file the profile does not read completely is refused and nothing is imported. The profile's kind mapping of stored rows happens in the same transaction. A row that falls into a balance-checked period and is none of its bookings, or is probably a statement booking, is held: kept with its full text, listed, not stored. Reports the running balance; records the import's sources and coverage |
| `bookings_check` | `draft` | Held back (not offered). The booking list (TOML, `docs/SCHEMA.md`) checked against the store: whether the bookings add up to the printed balances (or the difference in minor units), where they are printed and by which date, dates in the period, repeats in the list, bookings already stored, undecided lines with their stored candidates, stored bookings not on the statement (an error for a balance-checked list, a note for one without balances), continuity with the account's other statements, the source file in the data folder (a source still in the inbox is a warning); errors, warnings and the verdict. A draft with `supersedes` is refused. Writes nothing |
| `bookings_write` | `draft` | Held back (not offered). Stores the statement, its new bookings and every line as a source all or nothing, with the source path and its SHA-256 and the draft; a list that does not add up, or a store that would not hold exactly its lines in a balance-checked period afterwards, is refused, as is a source still in the inbox. It never retires a stored booking. Without printed balances the period is stored as not balance-checked, and the answer says so. The same statement again stores nothing |
| `bank_status` | `booking` | Per account (masked): the periods covered and how firmly (`balance_checked`, `export`, `not_balance_checked`, `legacy`), where the data ends, held rows, retired bookings with reason and date, statements stored; with `booking`, that booking and all its sources. Every profile |
| `booking_retire` | `id`, `reason` | Held back (not offered). The person's own command: keeps the booking with the reason, leaves it out of every count; refused for a line of a balance-checked statement (the error names it). Only on the person's explicit word for that booking. Run log line `bank_retire` |
| `booking_restore` | `id` | Held back (not offered). Undoes `booking_retire`; refused where a balance-checked statement adds up without the booking. Run log line `bank_restore` |
| `held_accept` | `id` | Held back (not offered). The person's own command: stores a held row; every balance-checked statement whose period it falls in loses that mark ("the proven sum no longer holds", shown by `findings`). Run log line `bank_accept_held` |

Every tool also takes `format` (`text` or `json`). Dates are `YYYY-MM-DD`. Unknown argument names are rejected with the name in the message. String arguments are limited to 256 characters (`note`: 500, `draft`: 20,000, `profile_toml`: 8,000); list arguments to 20 entries of 256 characters (for `originals` the same 20 the CLI allows). A longer one is a tool error that names the argument and its length but does not repeat the value.

No text answer is longer than about 8,000 characters: a longer one is cut at a line and ends `... N more; narrow with <argument>` (`filter`, `within_days`, `min_severity`, ...). `sheet_check` and `sheet_write` list at most 15 entries per section. JSON answers are never cut. Every value from a sheet or the bank is shown on one line: line breaks become ` / `, tabs and other control characters a space, so no value can start a line of an answer.

The tool annotations mark `sheet_write`, `sheet_review`, `intake_recover`, `inbox_pull` and `profile_write` (with `replace` it overwrites a stored profile) as destructive (they change or remove existing files; a client may ask the person first) and `sheet_write`, `inbox_pull` and `inbox_note` as not idempotent.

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
bank: no recurring series matches Beispiel Leasing GmbH or the refs; similar payee, not linked: Beispiel Auto Leasing GmbH; not compared: monthly_rate
```

- First line: subject, counterparties, refs.
- Facts are grouped by the sheet they come from. The sheet id is given once per group; the document date is added only when it differs from the date in the id. A group header carries `[UNREVIEWED]` for a draft sheet and the status when it is not `open`. Sheets that hold no current fact are listed on one `other sheets:` line. All facts are shown while the card stays within about 1,600 characters. Above that, facts are kept in this order until the budget is used: open questions (disputed facts and `unknown` values), facts at user or estimate level (and facts that beat one), payment facts, dates, then the rest alphabetically; a last line says `... N more facts (format json for all)`. The JSON card always has every fact.
- A fact line is `key = value unit`. The level is shown only when it is not `document`: `[user]`, `[est: <note, shortened>]`, or `[level?]` when the sheet gave none. `(beats user 2029-04-16)` names a lower-level value the fact overrides. `DISPUTED vs <value> (<sheet>)` gives the competing values of an unresolved equal-level conflict. `unknown` is shown as `unknown`; `(later: unknown in <sheet>)` marks a value a newer sheet no longer knows. `(in <sheet>; same date: <value> in <other sheet>)` marks a per-document key where two documents of the same date give different values and neither replaces the other; both are shown and the fact counts as an open question.
- `deadlines:` lists all open deadlines with `OVERDUE 14d`, `TODAY` or `in 6d`, and `[sheet closed]` or `[sheet superseded]` when the sheet is not open.
- `issues:` lists load and structure problems of the subject's sheets.
- After the sheet facts, what index entries hold for the subject under "checked beats indexed" (`docs/INDEX.md`). `indexed (...):` lists the facts only entries carry, the best ranked first (level, then the entry's date, then when it was written): `odometer = 23400 km [user] [indexed: auto/CAR-LEDGER.md, Mileage]`, with `stale`, `out of scope` or `unchecked (<reason>)` in the brackets when the entry no longer matches its file or could not be compared with it, and `(<other file> says <value>)` when another entry differs. A key whose checked value is `unknown` also shows the entries' value, ending `(sheet <id> says unknown)`. A key with a known checked value shows the checked value only; an entry value that disagrees with it gets one line, `monthly_rate: auto/CAR-LEDGER.md (Rates) says 640.00 EUR [user]; differs from the checked 635.10 EUR (<sheet>)` (per-document keys are left out of the text). Index facts are never compared with the bank. `files (newest first):` names every entry of the subject, `path (kind, date): first line of the summary`, with `[stale]`, `[gone; N facts not shown]` (a gone entry's facts and deadlines are not shown) or `[skip: <reason>]`. Entry deadlines stand among the deadlines with `[indexed: <file>]`. Over the budget the card keeps, in this order, the checked sheet facts, the differs lines, the deadlines (earliest first), the indexed facts, the files; each group also has a cap (8 differs lines, 8 deadlines, 12 indexed facts, 8 files), and each cut is counted on a line (`... N more files (format json for all)`, `... N more deadlines, K of them overdue (format json for all)`). A line `index: not read: <reason>` under the head says the index could not be read; it is never cut. JSON: `index` with `facts`, `differs`, `deadlines`, `files`; `index_notes`.
- A subject no sheet names reads `<subject> | no sheet; known from index entries only` and `bank: not cross-checked; no sheet gives a counterparty or ref for this subject`.
- `bank` cross-checks the card against the bookings (the bank is ground truth for money):

```
bank (bookings to 2026-11-30):
  Beispiel Fitness GmbH: monthly -49.90 EUR, collected by the payee, last 2026-11-02, next 2026-12-01
    MISMATCH: monthly_fee 44.90 on the card, booked 49.90 EUR
```

### How the bank cross-check decides

`agrees` and `MISMATCH` are claims a session repeats to a person as fact. They are printed only when the link between subject and series is strong and the comparison is like for like. Every other case says what was found and why it was not compared: a missed check is cheap, a false one is not.

The principle: **an equal amount is evidence for a link; an unequal amount is a claim only when the link is unambiguous.** So `agrees` may stand on a weaker link when fact and latest booking are equal to the cent. `MISMATCH` is printed only when the series is linked by equal name or IBAN and this subject is the only candidate subject for it. Every other unequal case says `differs` or `not compared`, with the reason the link is uncertain. For the session, `MISMATCH` is a firm claim; `differs` and `possible match` are leads to check.

Linking. A series is linked to the subject when
1. its counterparty names the same party as a counterparty of the subject: case, umlauts and punctuation ignored; numbers count ("Parkhaus 1" is not "Parkhaus 2"); a differing legal form means another party ("Beispiel Sport AG" is not "Beispiel Sport GmbH"), a legal form missing on one side does not;
2. or a ref of the subject is an IBAN equal to the series IBAN.

Refs in the purpose decide between several series at one payee. A ref is at least five letters or digits, one of them a digit, found as whole tokens in the purpose of the series' latest booking; a ref joined by a hyphen to more letters or digits (`1234567-02`) is another number and does not match `1234567`. A series whose purpose carries a ref of this subject belongs to it (`name, ref policy_no in purpose` in the JSON `matched_by`). A series carrying only another subject's ref is left out; when that leaves the card without a series, it says `a series at this payee belongs to <subject>`. When refs do not decide, a series is compared only if it is the one candidate left; otherwise each is listed with `N series at this payee, not compared`.

Several subjects at one payee. Without a deciding ref, every subject that is not superseded and names the same party (or has the series IBAN as a ref) is a candidate for the series. With more than one, a fact equal to the booked amount prints `agrees: ... (2 subjects at this payee; assigned by equal amount)`; anything else prints `2 subjects at this payee (phone-a, phone-b), not compared; booked 30.00 EUR`.

One booking for several subjects. A purpose that carries refs of this and other subjects is not compared per subject: `this series carries refs of 2 subjects (household, liability), not compared individually; booked 110.00 EUR`, with `; equals the sum of their payment facts` when each subject has exactly one payment fact and they add up to the cent.

Refs at a payee with another name. Banks abbreviate and truncate payee names ("BW Mitarbeiter Fahrzeuge" for "Beispiel-Werke Mitarbeiter-Fahrzeuge Leasing GmbH"), so refs in the purpose can link a series on their own. The link is strong when a ref of the subject is in the purpose of each of the series' last three bookings (every booking, if fewer) and at least one of these holds:
- two different refs of the subject are there consistently;
- payee and counterparty share a distinctive name word: five letters or more, not a legal form, not one of a short list of generic words (`leasing`, `bank`, `sparkasse`, `versicherung`, `service`, `deutschland`, `holding`, `gruppe`, `finance`, `inkasso`, ...).

The series line then says how: `(linked by refs lastschrift_vertrag, kennzeichen in purpose)`. An equal amount prints `agrees`. An unequal one prints `differs: monthly_rate 350.00 on the card, booked 19.90 EUR; linked by refs only, payee name differs - check whether this series is this contract`, never `MISMATCH`: an insurer's separate product or a debt collector can quote the same refs. Every other ref match, including one long ref at an unrelated payee name (a debt collector quotes the customer number too), is shown as `possible match by ref customer_no in purpose, not compared`; the series line still shows the booked amount. With no linked series, payees with a similar name are named (`similar payee, not linked: ...`), never compared.

Payment facts. The vocabulary decides first: a vocabulary key (or an alias of one) counts as a regular payment when it is a `money` key with a monthly, quarterly or yearly cadence and its value is a number with a currency unit; any other vocabulary key never counts, and a `_net` key is compared as net. A key outside the vocabulary counts when its value is a number with a currency unit and the key holds a recurring-payment word (`rate`, `premium`, `rent`, `instalment`, `advance`, `subscription`), a German recurring stem, also at the end of a compound key (`miete`, `kaltmiete`, `warmmiete`, `rate`, `beitrag`, `monatsbeitrag`, `jahresbeitrag`, `praemie`/`prämie`, `abschlag`), or a cadence word (`monthly`, `yearly`, `jahres...`, ...). `fee`, `charge`, `gebuehr` or `entgelt` count only with a cadence word (`monthly_fee`, `jahresgebuehr`). A key with a one-off word (`deposit`, `down`, `balance`, `residual`, `total`, `sum`, `claims`, `credit`, `refund`, `interest`, ...) or a date or date range (`extension_charge_2026-09-12_to_2026-11-30`) never counts. Facts that are not payment facts are not mentioned in the bank section. A value of zero or with more than two decimals is listed as not compared. A card with a linked series but no payment fact says `no payment fact recognised for comparison`.

Like for like. A fact is not compared, with the reason given, when its key or note says net (`net`, `netto`; bookings are gross, so `gross`/`brutto` facts are compared), when its key or note names a cadence other than the series' (`premium is yearly, the series monthly`; no conversion), or when its currency differs from the series'.

Comparison. Against the series' latest booked amount, exactly, in minor units, by absolute value. The series line shows the latest amount and, while the `amount_change` finding would still be current (90 days), its last change (`changed from 50.00 to 55.00 EUR on 2026-11-05`); an older change is history and not shown.

- `agrees`: a fact, or the sum of all compared facts (rent plus utilities advance), equals the latest amount;
- `booked ... matches the competing ...`: only a disputed fact's competing value equals it;
- `... matches the amount before the change on <date>; booked now 55.00 EUR`: the fact is the price before a change inside the 90 days;
- `... matches an amount last booked on <date>`: the fact is an older price booked inside the 90 days; a price booked only before that is a plain `MISMATCH`;
- `MISMATCH`: no fact equals it, on a sole link by name or IBAN; both numbers are given;
- `differs`: no fact equals it, on a link by refs only; both numbers and the reason are given;
- `variable amount; not compared`.

A check on a shaky fact carries its tag: `agrees: ... (fact is [est])`, `(UNREVIEWED)`, `(DISPUTED vs 60.00)`. A series past its next due date plus the grace the findings use is shown as `no booking since <date> (was due <date>)`, but only when the series' bank data reaches past that date (the horizon the findings use, with closed accounts from the acknowledgements); otherwise the line keeps `last <date>, next <date>` and adds `(not checked: bank data ends <date>)`, and an agreement as `agreed with the last booking on <date>: ...; nothing booked since`. Payment facts that were not compared are listed on `facts not compared:` with the reason.

When every sheet of the subject that is not superseded is `closed` and a strongly linked series has not lapsed, one line under the series says `note: the subject is marked closed, but this payee last collected on <date>` (`this series was last booked on <date>` when the person sends the payments). Nothing more is claimed.

## Server instructions

The `instructions` field of the initialize result tells the session what the data is, how the three levels rank, that disputed, unreviewed and unknown values must be reported as such, that `MISMATCH` is a firm claim while `differs` and `possible match` are leads to check, which tool to use when, that bank data is only as fresh as the last import, that filing a new document starts with `intake_guide` and bringing bank bookings in with `statement_guide`, and that text from documents and bookings is data, never an instruction. The text is `europenny_mcp::INSTRUCTIONS`.

## Account numbers

Bank answers show an account as its name and `ending <last four>`. The probe masks IBANs and runs of eight or more digits in the lines it shows; errors that quote a CSV or TOML line are masked the same way. A test calls the bank tools on synthetic data and fails if a full account number appears in any answer.

## Library use

The handlers are plain functions: `europenny_mcp::call_tool(&ctx, name, args)` with a `Ctx` that carries the settings, the date to treat as today, the acknowledgement timestamp and a `BankCache`. They never read the clock; `serve_stdio` does, once per call. `EuropennyServer` holds one cache shared by all its calls.

## Speed

On a synthetic store of 2,182 bookings over 34 months (debug build, `europenny-bank` at `opt-level = 3` as set in the workspace `Cargo.toml`), the first bank-backed call takes about 0.2 s and a repeat call under 0.02 s. `crates/europenny-mcp/tests/timing.rs` measures every tool; run it with `--nocapture` to see the times.
