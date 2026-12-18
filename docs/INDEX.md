# The index: a first layer over every knowledge file

Status: design, 2026-12-18. Milestones I1 to I4 at the end. Where this file and the code disagree after a milestone lands, fix this file in the same commit.

## Why
Fact sheets are checked and trustworthy, and there are few of them: a sheet costs a careful intake of one formal document. A person's knowledge mostly sits elsewhere: ledgers kept in prose, notes, drafts, research folders, PDFs and photos that were never taken in.

A comparison on the first user's data made this concrete. Eight everyday questions were answered twice, once with moneypenny's tools and once with plain file search. moneypenny held 3 sheets against about 600 files. It was half as expensive in tokens and it lost on coverage: one deadline found where the files held twelve, and a note with an outdated amount contradicted the bank without anything saying so. A session that learns the tool is usually empty stops asking it.

The index closes that gap. It makes moneypenny the first place a session asks, for everything the person has on file, and it says where each answer comes from.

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

The session reads the file and drafts the entry; moneypenny checks and writes it. No model call and no network call sits inside the tool, as everywhere else.

## Which files are in scope
- **Index roots.** `[index] roots = ["auto", "finanzen"]` in `_moneypenny/moneypenny.toml` names the top-level folders to index. Without that setting the roots are every top-level folder of the data folder whose name does not start with `.` or `_` and that is not the inbox. `_moneypenny/OPEN-ITEMS.md` is always in scope.
- **Excluded always:** the sheets folder of every vault (sheets and their filed originals are the fact layer), hidden files and folders, the index itself, the derived store, lock and temporary files.
- **Excluded by setting:** `[index] exclude = ["career/archive/**"]`, glob patterns relative to the data folder.
- Every other regular file under a root is in scope, whatever its type. Links are not followed. A path that leads outside the data folder is refused with the same rules the intake uses.

## The entry file
One markdown file per entry with YAML frontmatter, reviewable in git like a sheet. The body is optional prose.

Location: `_moneypenny/index/<path>.md` for a file (`auto/CAR-LEDGER.md` gives `_moneypenny/index/auto/CAR-LEDGER.md.md`) and `_moneypenny/index/<folder>/_folder.md` for a folder. One entry per path, so finding the entry of a file is a path computation and coverage is a set difference.

| Field | Required | Meaning |
|---|---|---|
| `path` | yes | The file, relative to the data folder, forward slashes. A folder entry ends with `/` |
| `kind` | yes | What the file is. Standard: `ledger`, `note`, `draft`, `letter`, `contract`, `invoice`, `statement`, `research`, `export`, `photo`, `data`, `other`. Any other value is allowed |
| `title` | yes | Short human title |
| `summary` | yes | One paragraph, at most 500 characters: what the file holds and when a session should open it |
| `subjects` | no | Subject keys the file concerns. Reuse the keys of existing sheets and entries |
| `doc_date` | no | The date the content speaks for: the date on a document, the last dated line of a ledger |
| `skip` | no | A reason. The entry declares the file not worth reading again (a duplicate, generated output, a superseded draft). Such an entry has no facts and no deadlines and counts as covered |
| `generated_by` | no | Who drafted the entry |
| `facts` | no | See below |
| `deadlines` | no | As in a sheet, plus an optional `subject` |
| `sha256`, `size`, `indexed` | written by moneypenny | Content hash and size of the file when the entry was written, and the time of writing (UTC, to the second). A draft that carries them is refused |

A fact in an entry has the sheet's fields (`key`, `value`, `unit`, `level`, `note`, `scope`) and two more:

| Field | Required | Meaning |
|---|---|---|
| `subject` | yes, unless the entry names exactly one subject | The subject the fact belongs to |
| `where` | no | Where in the file it stands: a heading, a page, a line. Short |

Levels mean what they mean in a sheet. `document`: the file is itself the issuer's document and states the value. `user`: the person's own statement in a note. `estimate`: calculated, inferred, or written down by an assistant without a named source; the note names the inputs.

A folder entry (`path` ends with `/`) covers every file below the folder that has no entry of its own and is not below a deeper folder entry. It is for a folder that is one thing: a research dump, a set of exports, the pages of one scan. Its hash is taken over the sorted list of the covered files' relative paths and sizes, so adding, removing or resizing a file makes it stale.

Limits keep an entry a pointer and not a copy: at most 60 facts, at most 30 deadlines, at most 16 KB for the file. A ledger with more than that gets the facts a later question would ask for (amounts, dates, identifiers, parties, decisions, the current state) and a summary that says the rest is in the file.

## Checked beats indexed
Index facts take part in the subject's picture and never in its integrity.

1. An index fact never produces an error, never blocks an intake and never changes an exit code of `facts check`.
2. On the card, a sheet fact wins over an index fact for the same key, whatever the levels. Among index facts the higher level wins, then the newer `doc_date`, then the newer `indexed` time.
3. A key that only entries carry appears on the card marked with its file: `[indexed: auto/CAR-LEDGER.md]`, plus `stale` when the entry is stale. The level flags stay as for sheets.
4. When an index fact differs from the winning sheet fact (same key after aliases, standing scope), `facts check` gives an info finding `index_differs` and the card adds one line naming the file and its value. When two entries differ and no sheet has the key, the card shows the winner and names the other file. Nothing is hidden and nothing is escalated.
5. The vocabulary applies as for sheets: aliases are read as their key, kinds are checked as warnings of the entry check, unknown keys are fine. Document-scoped keys follow integrity rule 13.
6. The bank cross-check runs on index payment facts as on sheet facts, and its wording for them never goes beyond "differs" or "possible match". `MISMATCH` stays reserved for sheets.
7. Deadlines from entries are listed with sheet deadlines, each with its source. A deadline in a stale entry is still listed, marked stale.

## Coverage and staleness
Every in-scope file is in one state: `indexed` (entry present, content unchanged), `stale` (entry present, content changed), `covered` (by a folder entry), `skipped`, or `unindexed`. An entry whose file is gone is an `orphan`: it serves nothing and is listed.

- **Cheap check, used by every read:** the file's size against the entry's `size`, and its modification time against `indexed`. Either one off means "stale".
- **Full check, on request (`--verify`):** the content hash. It can clear a stale mark that only a touched timestamp caused, and it finds a change the cheap check missed.
- `index todo` gives the counts per state and root, then the next files to do: stale first, then unindexed, grouped by folder, each with size and extension. `--root`, `--limit`, `--verify`, `--json`.
- `overview` carries one line: `index: 412 of 597 files covered, 12 stale, 3 orphans`.
- A stale entry keeps serving its facts, marked stale: an old pointer is better than none, as long as it says it is old.
- `index prune` removes orphan entries. It only ever deletes files below `_moneypenny/index/`, shows what it would do by default and acts with `--apply`. It is a CLI command only.

A first layer that cannot say how complete it is will not be trusted, so the coverage numbers are part of the product, not a diagnostic.

## Writing
`index check <draft|->` and `index write <draft|->`, and the MCP tools `index_check` and `index_write`, take one entry draft.

- The check validates the fields, the limits, that the path is in scope and exists, that the entry location is free of clashes (a file entry and a folder entry for the same name), and runs the vocabulary notes. It refuses a draft for a sheet or a filed original: those belong to the fact layer.
- The write runs the check, hashes the file, and writes the entry under the data folder's write lock through a temporary file and a rename. An existing entry for the same path is replaced; git keeps the history. A line goes to the journal.
- The source file is opened read-only. Nothing outside `_moneypenny/` is created, changed or removed by any index command.
- Exit codes as for the intake: 0 written, 1 written with warnings to put to the person, 2 refused.

`index_guide` (MCP) and `index guide` (CLI) give the procedure, the fields and one example in under 3,000 characters.

The upkeep rule for sessions, stated in the server instructions and the skill: a session that creates or changes a knowledge file in the data folder writes or refreshes its entry before it ends, and a session that learns a durable fact puts it in the file where it belongs and refreshes that file's entry.

## Reading
- `search` gains hits of kind `file`: it matches the entry's path, title, summary, kind, subjects, fact keys and values, and deadline texts. Bank hits also match the booking purpose and the category, not only the payee.
- `subject` merges index facts into the card under the rules above and adds a `files` block: the entries that name the subject, newest first, each with path, kind and the first line of the summary. That block is the pointer layer: it tells the session which file to open for more.
- `deadlines` and `overview` include the index.
- `files` is new: without arguments, the roots with their counts; with `subject`, `root`, `kind` or `query`, the matching entries as one line each; with `path`, the whole entry.
- Text budgets hold: a card stays within its budget by dropping the oldest `files` lines and the lowest-ranked index facts first, and says how many it dropped.

## Tools and profiles
- Full profile: `index_guide`, `index_todo`, `index_check`, `index_write`, `files`, in addition to today's tools.
- Unattended profile: the same five. `index_write` stops after 400 entries in one server run and says so.
- Read-only profile: `files`.

## Setup for a new person
What the first user has must be what the next user gets from the repository alone.

- **Server instructions.** The `instructions` text every MCP client receives names the topics (contracts, leases, rent, insurance, memberships, subscriptions, bills, tax papers, bank bookings, deadlines, and any file in the data folder), says "ask moneypenny first, then open the file it points to", and carries the upkeep rule. A client with no skill and no standing instructions still behaves correctly.
- **`moneypenny setup --data DIR [--user-alias NAME] [--root NAME ...] [--out DIR]`** prepares a data folder: it creates `_moneypenny/` and the inbox when missing and writes `moneypenny.toml` with the index roots when there is none (an existing file is never changed; the command prints the lines to add). It then writes the agent files to `--out` (default `<data>/_moneypenny/agent/`):
  - `SKILL.md`, the skill from `skills/moneypenny/SKILL.md` with the data folder and repository paths filled in,
  - `CLAUDE-snippet.md`, the lines for the person's standing instructions,
  - `mcp.md`, the registration command for Claude Code and the JSON block for other MCP clients.
  It ends by printing the three steps that remain for the person: copy the skill, add the snippet, register the server. It writes nothing outside the data folder and the `--out` folder.
- **The skill** covers lookups ("ask moneypenny first"), intake, index upkeep, the first indexing run of an existing folder, and the weekly check, which now includes `index_todo`.
- `README.md` gets a quick start built on `setup`.

## Found in the same comparison
Four faults in today's tools, fixed with this work:
1. `search` ignored the booking purpose, so a rent paid with the purpose "Miete" under a private person's name was reported as not on file.
2. `missing_payment` was raised for due dates after the newest booking in the store. A payment cannot be missing in a period the store has no data for.
3. A month without a booking inside a running monthly series was reported for one payee and not for two others of the same shape. Find the rule that separates them; report all, or document why not.
4. The card projected a next debit for a subject whose sheets are all closed.

## Acceptance
Case 7, added to the architecture file: the eight questions (first debit and amount of a new lease, the result of a lease settlement, current pay terms, the ten largest recurring debits, the total paid to one insurer in a year, anything odd in the bookings, all insurance contracts with their yearly cost, deadlines of the next 30 days). With the index built, each must be answerable from moneypenny's tools alone, opening a file only where the tool pointed to it, with no deadline missing that a file holds, at no more than half the tokens of plain file search.

Synthetic tests cover the mechanics: merge order, the stale mark after a file changes, folder coverage, the coverage counts, `index_differs`, budgets, refusal of out-of-scope paths.

## Milestones
| | Contents | Crates |
|---|---|---|
| I1 | Entry model, check, write, todo, prune, guide; CLI `index`; MCP `index_guide`, `index_todo`, `index_check`, `index_write` | facts, intake, cli, mcp |
| I2 | Reading: card merge, `files`, search, deadlines, overview; the four faults | mcp, facts, bank, cli |
| I3 | `setup`, server instructions, skill, README | cli, mcp, skills, docs |
| I4 | First indexing run on real data outside the repository; the eight questions again | none |
