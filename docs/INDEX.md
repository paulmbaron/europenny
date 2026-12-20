# The index: a first layer over every knowledge file

Status: design, 2026-12-18; I1 (entries, stat, check, write, todo, prune report, guide) and I2 (reading: card, `files`, search, deadlines, overview) implemented, except the `index_differs` finding of `facts check` (rule 4) and the bank cross-check of index payment facts (rule 6). Milestones I1 to I4 at the end. Where this file and the code disagree after a milestone lands, fix this file in the same commit.

## Why
Fact sheets are checked and trustworthy, and there are few of them: a sheet costs a careful intake of one formal document. A person's knowledge mostly sits elsewhere: ledgers kept in prose, notes, drafts, research folders, PDFs and photos that were never taken in.

A comparison on a real person's data, outside the repository, made this concrete. Eight everyday questions were answered twice, once with europenny's tools and once with plain file search. europenny held a handful of sheets against hundreds of files. It was about half as expensive in tokens and it lost on coverage: it found a fraction of the deadlines the files held, and a note with an outdated amount contradicted the bank without anything saying so. A session that learns the tool is usually empty stops asking it.

The index closes that gap. It makes europenny the first place a session asks, for everything the person has on file, and it says where each answer comes from.

## What an index entry is
An index entry describes one file, or one folder, of the data folder that is not a fact sheet: where it is, what it is, which subjects it concerns, and the facts and deadlines it states. The file stays where it is and stays the truth. The entry is derived from it, bound to its content by a hash, and flagged as stale when the file changes.

| | Fact sheet | Index entry |
|---|---|---|
| Describes | One formal document | Any file or folder |
| Original | Moved into the sheets folder | Left in place, never touched |
| Trust | Checked at intake, reviewed by the person | Read by a session, not reviewed |
| Conflicts | An equal-level conflict is an error | Never an error, only a note |
| Goes out of date | Only through a newer sheet | Whenever the file changes: flagged stale |
| Count | Tens | Hundreds |

The session reads the file and drafts the entry; europenny checks and writes it. No model call and no network call sits inside the tool, as everywhere else.

## Which files are in scope
- **Index roots.** `[index] roots = ["auto", "finanzen"]` in `_europenny/europenny.toml` names the top-level folders to index. Without that setting the roots are every top-level folder of the data folder whose name does not start with `.` or `_` and that is not the inbox. `_europenny/OPEN-ITEMS.md` is always in scope.
- **Excluded always:** the sheets folder of every vault (sheets and their filed originals are the fact layer), hidden files and folders, the index itself, the derived store, lock and temporary files.
- **Excluded by setting:** `[index] exclude = ["career/archive/**"]`, glob patterns relative to the data folder: `*` and `?` within one name, `**` for any number of folders, case-insensitive. A pattern that matches a folder excludes everything below it.
- **Excluded by default:** `desktop.ini`, `Thumbs.db`, `.DS_Store`, Office lock files `~$*`, `*.tmp`, `*.crdownload` (any case), and files and folders with the Windows hidden or system attribute. Files a sheet lists under `originals` outside a sheets folder are left to their sheets and counted on their own line ("N filed originals, covered by their sheets").
- Every other regular file under a root is in scope, whatever its type. Links are not followed: the walk does not enter them, and a path with a link anywhere on it is refused. A path that leads outside the data folder is refused with the same rules the intake uses; a path must also be spelled as on disk, so one file never gets two entries.
- A root must be one plain top-level folder name, not hidden, not the inbox, and a folder of the data folder spelled exactly as on disk (not a link). A `europenny.toml` that does not parse, has an unknown field in `[index]`, names a bad root or pattern, or a root that is missing or spelled in another case on disk is refused with the reason (naming the spelling on disk); the other tables of the file are left to their readers.
- What the walk cannot see is never dropped silently: `index todo` names, with counts and the first paths, links and junctions, unreadable files and folders, folders nested deeper than 32 levels (a file counts the folders it lies in, a folder counts itself, and the walk, the check and the loader use the same count, so an entry that can be written can be read), files and folders with the hidden or system attribute, files at the top of the data folder, top-level folders outside the roots, and entries whose file was not reached by the walk and is not confirmed gone (behind a link, below an unreadable folder). They are not part of the counts.
- Which paths are in scope is decided on the text of the path alone (`IndexScope::refusal`), and tested that way.

## The entry file
One markdown file per entry with YAML frontmatter, reviewable in git like a sheet. The body is optional prose.

Location: `_europenny/index/<path>.md` for a file (`auto/CAR-LEDGER.md` gives `_europenny/index/auto/CAR-LEDGER.md.md`) and `_europenny/index/<folder>/_folder.md` for a folder. One entry per path, so finding the entry of a file is a path computation and coverage is a set difference. The location decides which path an entry describes: a `path` field that names another file is an error of the entry. A file named `_folder` cannot have an entry (its entry would be the folder entry). The full field list is in `docs/SCHEMA.md`, "Index entry".

| Field | Required | Meaning |
|---|---|---|
| `path` | yes | The file, relative to the data folder, forward slashes. A folder entry ends with `/` |
| `kind` | yes | What the file is. Standard: `ledger`, `note`, `draft`, `letter`, `contract`, `invoice`, `statement`, `research`, `export`, `photo`, `data`, `other`. Any other value is allowed |
| `title` | yes | Short human title |
| `summary` | yes | One paragraph, at most 500 characters: what the file holds and when a session should open it |
| `subjects` | no | Subject keys the file concerns. Reuse the keys of existing sheets and entries |
| `doc_date` | no | The date the content speaks for: the date on a document, the last dated line of a ledger |
| `skip` | no | A reason. The entry declares the file not worth reading again (a duplicate, generated output, a superseded draft). Such an entry has no facts and no deadlines and counts as covered |
| `source_sha256` | yes | The stamp of the file (a folder: of its listing) taken with `index stat` or `index_stat` before the file was read. Check and write refuse a draft without it, and one whose stamp is no longer the file's. This shows only that the file did not change between the stamp and the write, not that the session read it or read that version; a folder's stamp covers the names, sizes and modification times of the files below it, not their content. Kept in the written entry |
| `generated_by` | no | Who drafted the entry |
| `facts` | no | See below |
| `deadlines` | no | As in a sheet, plus an optional `subject` |
| `sha256`, `size`, `modified`, `indexed` | written by europenny | Content hash, size and modification time of the file when the entry was written, and the time of writing (UTC, to the second). A draft that carries them is refused |

A fact in an entry has the sheet's fields (`key`, `value`, `unit`, `level`, `note`, `scope`) and two more:

| Field | Required | Meaning |
|---|---|---|
| `subject` | yes, unless the entry names exactly one subject | The subject the fact belongs to | A fact key may occur once per subject within one entry.
| `where` | no | Where in the file it stands: a heading, a page, a line. Short |

Levels mean what they mean in a sheet. `document`: the file is itself the issuer's document and states the value. `user`: the person's own statement in a note. `estimate`: calculated, inferred, or written down by an assistant without a named source; the note names the inputs.

A folder entry (`path` ends with `/`) covers every file below the folder that has no entry of its own and is not below a deeper folder entry. It is for a folder that is one thing: a research dump, a set of exports, the pages of one scan. Its stamp is taken over every in-scope file below the folder, whatever entries those files or the folders between have (files below a deeper folder entry count too): the sorted list of their relative paths, sizes and modification times (one `<path><TAB><size><TAB><modified>` line each); its `size` is the sum of their sizes and its `modified` the newest of their times. So adding, removing, resizing or modifying any file below the folder makes the folder entry stale, and writing or removing an entry below it never does: the stamp depends on the files, not on the index. Which files the folder entry covers (for the counts) still excludes files with an entry of their own and files below a deeper folder entry. `--verify` does not change how a folder entry is checked, as there is no content hash per covered file.

Limits keep an entry a pointer and not a copy: at most 60 facts, at most 30 deadlines, at most 16 KB for the file. The 16 KB hold for the written file, stamps included; the check therefore refuses a draft that leaves less than 170 bytes for the stamp lines (`too_large`). A ledger with more than that gets the facts a later question would ask for (amounts, dates, identifiers, parties, decisions, the current state) and a summary that says the rest is in the file.

## Checked beats indexed
Index facts take part in the subject's picture and never in its integrity.

1. An index fact never produces an error, never blocks an intake and never changes an exit code of `facts check`.
2. On the card, a sheet fact wins over an index fact for the same key, whatever the levels. Among index facts the higher level wins, then the newer `doc_date`, then the newer `indexed` time.
3. A key that only entries carry appears on the card marked with its file: `[indexed: auto/CAR-LEDGER.md]`, plus `stale` when the entry is stale, or `unchecked (<reason>)` when it could not be compared with its file. The level flags stay as for sheets. A sheet value `unknown` hides no entry value: the entries' winner is shown beside it, `(sheet <id> says unknown)`.
4. When an index fact differs from the winning sheet fact (same key after aliases, standing scope), the card adds one line naming the file and its value (a per-document key is in the JSON only). Planned, not yet built: `facts check` gives an info finding `index_differs`. When two entries differ and no sheet has the key, the card shows the winner and names the other file. Nothing is hidden and nothing is escalated.
5. The vocabulary applies as for sheets: aliases are read as their key, kinds are checked as warnings of the entry check, unknown keys are fine. Document-scoped keys follow integrity rule 13.
6. Planned, not yet built: the bank cross-check runs on index payment facts as on sheet facts, and its wording for them never goes beyond "differs" or "possible match". `MISMATCH` stays reserved for sheets. Until then the card says index facts are not compared with the bank.
7. Deadlines from entries are listed with sheet deadlines, each with its source. A deadline in a stale entry is still listed, marked stale. A deadline of an entry whose file is gone is not listed; `deadlines` counts them.
8. An entry whose file is gone keeps its line in the card's `files` block, marked gone, and none of its facts or deadlines are shown.

## Coverage and staleness
Every in-scope file is in one state: `indexed` (entry present, content unchanged), `stale` (entry present, content changed; also every file covered by a stale folder entry, and a `skip` entry whose file changed), `covered` (by a folder entry), `skipped` (its entry or folder entry says `skip`), or `unindexed`. An entry is an `orphan` only when its file is confirmed gone: every folder above it is a plain folder (not a link or junction, not a file) that could be read, and the name is not found in it. An entry whose file lies behind a link or below a folder that cannot be read "cannot be observed": it is named among what the walk could not see and is never an orphan. A file below the index that does not load as an entry (no frontmatter, no `path`) is never an orphan either; it is listed among the entry problems. An orphan serves nothing, stays on disk and is shown as "file gone"; nothing deletes it. An entry of a file that still exists but has left the scope (a changed root or exclude) is listed apart and kept. An entry without `sha256` counts as stale, also without `--verify`.

- **Every read:** a file entry whose file has the stamped `size` and `modified` (both equal, to the second) is unchanged. When either differs the file is hashed (one file) and compared with `sha256`: A file whose `modified` lies within 2 seconds of `indexed` is always hashed, as it may have changed in the same second as the write. a different hash is `stale`; the same hash means the file was only touched (copied, unpacked, restored by git, a clock that ran ahead), it counts as indexed, and `index todo` refreshes the entry's `size`, `modified` and `indexed` under the write lock, after hashing the file again there (run log line `index_restamp`; when the lock is busy, or the file changed meanwhile, that waits for the next run). A change that keeps size and modification time exactly is not seen without `--verify`.
- **`--verify`:** every indexed file is read and hashed, whatever its stamps say. It reads every file in full, so in a cloud-synced folder it downloads online-only files.
- **One entry at a time:** `EntryChecker` gives `unchanged`, `changed`, `gone`, `out_of_scope` or `unchecked` for a single entry (a folder entry walks only its folder), for the handful of entries a card or a deadline list shows; it never writes. It looks at every name on the path without following links, as the walk does: a link or junction anywhere on the path, a path that cannot be read, or a folder where a file was indexed (or the reverse) is `unchecked` with the reason, never `changed`. When the index settings cannot be read, no entry is compared and each is `unchecked (index settings cannot be read)`.
- `index todo` gives the counts per state and root, then the next files to do: stale first, then unindexed, grouped by folder, each with size, extension and, for a file up to 256 KB stored on this machine, its current stamp (the `source_sha256` its draft gives back; a larger file, or one the file system marks as not stored here (a cloud placeholder), is not read by `index todo` and shows "none, take index_stat") (default 40, `--limit`; in report-only mode no stamp is given and no file is read); a stale folder entry that no file below it shows as stale (every file has an entry of its own, or none is left) is listed as its own item and counted in the stale number of the first line, then the filed originals line, what the walk could not see ("not covered"), orphans, entries out of scope, leftover temporary files of interrupted writes, and entries that did not load or have problems. `--root`, `--limit`, `--verify`, `--json`. "covered" in its first line counts every file with an entry of its own or a folder entry, stale ones included; the open items file counts under the root `_europenny`.
- `overview` carries one line: `index: 412 of 597 files covered, 12 stale (3 changed by size or time, not read), 3 orphans, and 200 not observable (200 links not followed)`, then `; N index problems` when entries did not load. It comes from `index todo` in report-only mode, kept for the server run while no name, size or modification time below the data folder changes (a listing, no file read).
- `index todo --report-only` (MCP `report_only: true`) writes nothing, reads no file and gives no stamps: an entry whose file's size or time differs from the stamps counts as stale, "changed since indexing by size or time", even when the file was only touched; a run without `--report-only` reads it and refreshes the stamps. With `--verify` it reads every file and lists how many entries it would have refreshed.
- A stale entry keeps serving its facts, marked stale: an old pointer is better than none, as long as it says it is old.
- `index prune` reports and never deletes: the orphan entries, the entries that cannot be observed, the leftover temporary files of interrupted writes, and for each orphan the topmost folder above it that is gone with how many entries it holds (moved, renamed, not synced, offline: put the folder back rather than removing entries). It refuses at once when `_europenny` or `_europenny/index` is a link or junction, or the index resolves anywhere but `<data>/_europenny/index`; the loader reads nothing through such a link either (one error finding, no entries). No code path of the index deletes an entry: the person removes an entry file by hand once its file will not come back, and git keeps the history. It is a CLI command only and writes no run log line.

A first layer that cannot say how complete it is will not be trusted, so the coverage numbers are part of the product, not a diagnostic.

## Writing
`index stat <path>` and the MCP tool `index_stat` give the stamp of a file or folder now (`source_sha256`, size, modification time; for a folder the number of files below it); they only read. A session takes the stamp before it reads the file and puts it into the draft. `index check <draft|->` and `index write <draft|->`, and the MCP tools `index_check` and `index_write`, take one entry draft.

- The check validates the fields, the limits, that the path is in scope and exists (a file for a file entry, a folder for a folder entry), that the entry location is free of clashes (a file entry and a folder entry for the same name, or an entry of another spelling of the path), and runs the vocabulary notes. It refuses a draft for a sheet or a filed original (anything in a sheets folder, and any file a sheet lists under `originals`): those belong to the fact layer. A file a sheet names as its `source` gets a warning: index only what the sheet does not hold. Only a file at the location that loads as an entry and names the draft's path is replaced (a path that differs only in case is the same file's); anything else there, a note, a file without frontmatter or `path`, an entry of another path, a file that cannot be read or is not UTF-8, is refused with the reason and not overwritten. The draft's `source_sha256` must be the file's stamp now. Problems carry stable codes (`stamp_given`, `source_unstamped`, `source_changed`, `location_not_entry`, `too_large`, `out_of_scope`, `fact_layer`, `missing`, `spelling`, `link`, `not_a_file`, `not_a_folder`, `location_taken`, `location_unreadable`, `described_by_sheet`).
- The write runs the check before it takes the data folder's write lock, so a refused draft does not even create the lock file. Under the lock it runs the check again, takes the file's size and modification time and then hashes it (for a folder: its listing), refuses when that stamp is not the draft's `source_sha256`, appends `sha256`, `size`, `modified` and `indexed` to the header, reads the result back, and writes it through a new hidden temporary file in the same folder, created exclusively, and a rename, so the write never reaches the content of another file (a hard link at the location keeps its content). An existing entry for the same path is replaced; git keeps the history. The run log gets a line `index_write`. A folder or entry file below the index whose name differs from the path only in case is renamed to the new spelling first when the data folder no longer holds the old spelling (the person renamed `Auto` to `auto`), so the entries below it keep describing their files (they carry a warning until written again). When the data folder holds both spellings (a case-sensitive file system), the old one stays and the new one is made beside it; on a file system that cannot keep the two apart the write is refused. The decision is a pure function of the two folder listings; the write refuses when the location would not read back as the draft's path.
- The source file is opened read-only. Nothing outside `_europenny/` is created, changed or removed by any index command.
- Exit codes as for the intake: 0 written, 1 written with warnings to put to the person, 2 refused. `index check` gives the same codes for its verdict.

`index_guide` (MCP) and `index guide` (CLI) give the procedure, the fields and one example in under 3,000 characters.

The upkeep rule for sessions, stated in the server instructions and the skill: a session that creates or changes a knowledge file in the data folder writes or refreshes its entry before it ends, and a session that learns a durable fact puts it in the file where it belongs and refreshes that file's entry.

## Reading
Every reading tool compares the entries it shows with their files (`EntryChecker`, one entry at a time) and marks each `current`, `stale`, `gone`, `out of scope` or `unchecked (<reason>)`; none of them writes. When the index cannot be read, the card, `deadlines`, `files`, `search` and `overview` say `index: not read: <reason>`, so an unreadable index never looks like an empty one. Every `search` and `deadlines` answer ends with a scope line (`docs/COVERAGE.md`): the files not indexed yet, the stale ones, entries whose file is gone, what the walk could not observe, for `search` where the bank data ends, and the sources not read in full by their `read` record (a folder entry counts as a pointer for its files; its deadlines are never complete; an entry or sheet without a record counts as not read). An empty answer says `not found`, `not covered`, `not read` or `unknown`, in the order of `docs/COVERAGE.md`, "Precedence". `index todo` lists the file entries without a reading record ("no reading record: N entries; refresh with index_write (stat, read, write)"); nothing rewrites them on its own.

- `search` gains hits of kind `file` (`index <path> [subjects]: <line>`): it matches the entry's path, title, kind, summary, subjects, fact keys and values, deadline texts and body. A fact line says `(same value as <sheet>)` or `(differs from the checked <value> in <sheet>)`, the latter not current; a stale or gone entry is not current and says so. Hits of all origins are ranked together; every hit names its origin (`sheet`, `index`, `bank`) in JSON. Bank hits also match the booking purpose and the category, not only the payee.
- `subject` merges index facts into the card under the rules above and adds a `files` block: the entries that name the subject, newest first, each with path, kind, date and the first line of the summary. That block is the pointer layer: it tells the session which file to open for more. A subject that only entries name gets a card with no bank cross-check.
- `deadlines` and `overview` include entry deadlines, marked `(indexed: <file>)`; when no sheet can be read, `deadlines` says so and still lists the entry deadlines. `overview` has the coverage line and stays within 2,000 characters: it cuts the lists (next deadlines, top findings) from the end with `... N more`, never a count, a warning, the coverage line or where the bank data ends.
- `files` is new (MCP, and `europenny index files` on the command line): without arguments, the roots with their entry counts and how many are stale or gone; with `folder` (a root or any folder below), `subject`, `kind` or `query`, the matching entries as one line each, `path | kind | title | date | state`, at most `limit` (30, up to 200) from `offset`, with `... N more; next offset K`; with `path`, the whole entry.
- Text budgets hold: over its budget a card keeps, in this order, the checked sheet facts, the `differs` lines, the deadlines (earliest first), the indexed facts, the files; each group also has a cap (8 `differs` lines, 8 deadlines, 12 indexed facts, 8 files) and every cut is counted (`... N more deadlines, K of them overdue`). In a snippet or a line only values, summaries and `where` are shortened; marks and tags are kept whole.
- The card's `lapsed` and next-payment lines use the horizon of the findings: a payment due after the series' bank data ends is never called lapsed; the line says where the data ends.

## Tools and profiles
- Full profile: `index_guide`, `index_todo`, `index_stat`, `index_check`, `index_write`, `files`, in addition to the other tools.
- Unattended profile: the same six. `index_write` stops after 400 entries in one server run and says so; the count is its own, apart from the sheet run limit, and a refused write does not count.
- Read-only profile: `files`, and `index_todo` in report-only mode only (its schema has no `report_only` and no `verify`; `report_only: false` and `verify: true` are refused, the latter because it reads every file). Not `index_guide`, `index_stat`, `index_check` or `index_write`. A read-only server never changes the index.

## Setup for a new person
What the first user has must be what the next user gets from the repository alone.

- **Server instructions.** The `instructions` text every MCP client receives names the topics (contracts, leases, rent, insurance, memberships, subscriptions, bills, tax papers, bank bookings, deadlines, and any file in the data folder), says "ask europenny first, then open the file it points to", and carries the upkeep rule. A client with no skill and no standing instructions still behaves correctly.
- **`europenny setup --data DIR [--user-alias NAME] [--root NAME ...] [--out DIR]`** prepares a data folder: it creates `_europenny/` and the inbox when missing and writes `europenny.toml` with the index roots when there is none (an existing file is never changed; the command prints the lines to add). It then writes the agent files to `--out` (default `<data>/_europenny/agent/`):
  - `SKILL.md`, the skill from `skills/europenny/SKILL.md` with the data folder and repository paths filled in,
  - `CLAUDE-snippet.md`, the lines for the person's standing instructions,
  - `mcp.md`, the registration command for Claude Code and the JSON block for other MCP clients.
  It ends by printing the three steps that remain for the person: copy the skill, add the snippet, register the server. It writes nothing outside the data folder and the `--out` folder.
- **The skill** covers lookups ("ask europenny first"), intake, index upkeep, the first indexing run of an existing folder, and the weekly check, which now includes `index_todo`.
- `README.md` gets a quick start built on `setup`.

## Found in the same comparison
Four faults in the tools, all fixed (checked against the code with I2):
1. `search` ignored the booking purpose, so a rent paid with the purpose "Miete" under a private person's name was reported as not on file. Fixed: bank hits match purpose and category (`via purpose`).
2. `missing_payment` was raised for due dates after the newest booking in the store. A payment cannot be missing in a period the store has no data for. Fixed in the findings (per-series horizon); since I2 the card and `recurring` use the same horizon.
3. A month without a booking inside a running monthly series was reported for one payee and not for two others of the same shape. Fixed: a gap is reported whoever initiates the payment; the severity rule is in the findings table of the bank crate.
4. The card projected a next debit for a subject whose sheets are all closed. Fixed: a closed subject's series shows no next date.

## Acceptance
Case 7, added to the architecture file: the eight questions (first debit and amount of a new lease, the result of a lease settlement, current pay terms, the ten largest recurring debits, the total paid to one insurer in a year, anything odd in the bookings, all insurance contracts with their yearly cost, deadlines of the next 30 days). With the index built, each must be answerable from europenny's tools alone, opening a file only where the tool pointed to it, with no deadline missing that a file holds, at no more than half the tokens of plain file search.

Synthetic tests cover the mechanics: merge order, the stale mark after a file changes, folder coverage, the coverage counts, `index_differs`, budgets, refusal of out-of-scope paths.

## Milestones
| | Contents | Crates |
|---|---|---|
| I1 | Entry model, stat, check, write, todo, prune report, guide; CLI `index`; MCP `index_guide`, `index_todo`, `index_stat`, `index_check`, `index_write` | facts, intake, cli, mcp |
| I2 | Reading: card merge, `files`, search, deadlines, overview; the four faults | mcp, facts, bank, cli |
| I3 | `setup`, server instructions, skill, README | cli, mcp, skills, docs |
| I4 | First indexing run on real data outside the repository; the eight questions again | none |
