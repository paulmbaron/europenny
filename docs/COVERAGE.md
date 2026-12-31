# Silence means checked

Status: design, 2026-12-18. Milestone C1. Built 2026-12-20: step 1 below (the `read` field, PDF page counting, the four answers and the scope line for `search`, `deadlines`, the card, the overview, the digest and `facts deadlines`; field rules in `docs/SCHEMA.md`, "Reading record"). Steps 2 to 4 (bank) are built too: anchors and proven intervals (`crates/europenny-bank/src/anchors.rs`, running-balance columns in profiles), one assessment of every expected payment (`assess.rs`) and the finding states with the account-closed statement (`answers.rs`); the as-built rules are in `docs/MONEY.md` (c). Serves principle 5 of `docs/VISION.md`, and 4. It follows an outside review of `main` that reproduced, with synthetic probes, a string of cases in which the tool reported more than it knew. Sources of the borrowed ideas are in `docs/PRIOR-ART.md`.

## The fault this milestone removes
A valid schema, a matching hash, a booking somewhere, an acknowledged finding and a folder entry each establish something. Each was given a stronger meaning elsewhere: an entry with a matching hash was read as "everything in the file is known", a digest without findings as "nothing is wrong" although the bank data had ended three months earlier, an acknowledgement as "this account is closed". The repair is not a set of patches. It is one rule applied everywhere: an answer carries the extent of what it rests on.

## Four answers, never one
Every tool that can come back empty distinguishes:

| Answer | Means |
|---|---|
| not found | Looked everywhere in scope, with full coverage, and it is not there |
| not covered | No data for that period, account or area: an account without proven data for the date, a folder outside the index roots, an area nobody indexed |
| not read | The source exists, and its record says the relevant part was not read |
| unknown | Stored as `unknown`: someone looked and could not tell |

A list or search result ends with a scope line: what was searched, what was out of scope, how much more exists. An empty result is never bare. `search` also names there what it could not cover of the chats: chats not archived, sessions unread or with unread parts, sessions gone before read, sessions not archived yet. These lines do not change which of the four answers an empty search gives: the papers and the bank decide it.

### Precedence
When several answers apply to an empty result, the first that applies is given, on every surface (`search`, `deadlines`, the subject card, the overview, the digest):

1. **not covered**, when nothing at all in scope holds data (an area folder with no sheet and no entry);
2. **unknown**, when a value in scope is stored as `unknown`;
3. **not read**, when a source in scope was read in part, is a pointer, was not read for deadlines, or has no reading record (written before reading was recorded);
4. **not covered**, when anything in scope cannot be vouched for: files not indexed yet, entries stale or whose file is gone, files the walk could not observe, an index or a coverage walk that could not be read. One function gives this list for every surface, counted per area in the scope line;
5. **not found**, only when none of these applies.

An area or subject that does not exist is none of the four: the answer is `no such area` or `no such subject`, with the closest names (JSON `closest`). Asked for a key no fact has while close ones exist, `subject` answers `no fact of that name` with those facts (JSON `no_such_key`, `coverage.near`); without a close one the answer is one of the four, with the first names on file (`coverage.keys_on_file`). Areas match in any case; an area folder that exists but holds no data is `not covered`.

## Reading coverage
Sheets and index entries record how much of their source was read. It is a field, not a remark in a summary.

```yaml
read:
  extent: full            # full, partial, pointer (not read for content)
  parts: "pages 1-10 of 15"   # for partial: what was read
  deadlines: checked      # checked, not_checked: was the source read for dates and deadlines
```
- The existing `pages_seen` of a sheet is read as this field, strictly (`docs/SCHEMA.md`, "Reading record"). A stored sheet or entry with neither counts as not read and is never rewritten on its own; `index todo` lists such entries ("no reading record: N entries; refresh with index_write (stat, read, write)"). A draft without `read` is refused; a sheet is `full` or `partial`, never `pointer`.
- A folder entry is `pointer` for the files it covers unless it says otherwise; its deadlines are never taken as complete.
- An entry at the limit of 30 deadlines or 60 facts must say whether more exist (`more: true`); the check asks. `more: false` is the reader's statement and shown as such; on a partial or pointer read of a file whose pages the tool counted it is refused.
- `deadlines`, `overview` and the cards count what stands behind them: "3 due in 30 days; 2 sources read in part, 14 files indexed as pointers only: their deadlines are not known".
- For a PDF the tool can count the pages; `full` must name every page (an all-phrase, or pages 1 to N) or it is refused, and without page information on a file of more than one page the check asks for it. One document inside a merged scan is `partial` with its pages. The counter gives a number only when it read every object it needed (`crates/europenny-intake/src/pdf.rs`); a count it cannot determine is a note, never a guess; photos are not counted.
- `deadlines` without an area answers the counts per area and asks for an area or `all_areas`; the overview shows the counts per area and only the one nearest deadline.
- The digest and `europenny facts deadlines` take every area from the same deadline list as `deadlines` (sheets and index entries) and end with its scope line.

## Bank: coverage is proven, per account and per payment
Borrowed from plain-text accounting (balance assertions) and from reconciliation in desktop accounting software.

- **Anchors.** A statement's printed opening and closing balance, and each row of a CSV with a running-balance column, is an anchor: account, date, balance, source, and whether the balance is as of the start or the end of that day. The stretch between two anchors whose arithmetic closes over the stored bookings is a proven interval. Everything else is unproven: a CSV without balances is "exported", a stretch nobody imported is a gap, an old store without coverage rows is "legacy".
- **Each expected payment is judged on its own.** For every expected date of a series the tool looks for the payment on all accounts, and separately asks whether the absence is supported: was the account the series runs on, and every other account it has ever been paid from, proven or at least exported over that date? Only then is the payment "missing". Otherwise it is "cannot be checked", with the account and the date its data ends. An amount "outstanding" never includes a payment that cannot be checked.
- **An account with several currencies gets no missing-payment warning.** Covered days are recorded per account, not per currency, so when an account holds more than one (its live bookings and its stored statements count) no payment on it is reported as missing or stopped, in any currency. Such a payment reads "cannot be checked" with that reason, or with what is missing: the data ends, a gap (both true of every currency), or balances that do not close (in the currency named), and wherever the account's covered days are shown the tool says that they do not tell the currencies apart.
- **One allocation.** Extra payments are matched to gaps once, each extra payment to at most one gap, and gap findings and duplicate findings are both derived from that one allocation. A gap that is not expected (skipped once, set not applicable, its account closed) takes no extra payment, so the extra one stays a duplicate finding. The allocation is worked out afresh from the bookings and the answers at every assessment, so adding or removing an answer gives the same result whichever came first.
- **One assessment.** Findings, the digest, the overview and the subject cards read the same computed assessment, coverage included. No surface computes its own view of whether a payment lapsed.

## What the person's answer to a finding means
"Acknowledged" is replaced by states that each mean one thing:

| State | Set by | Effect |
|---|---|---|
| seen | the person | Nothing changes except that it is no longer new |
| explained | the person, with their words | Stays in history with the reason; closes this occurrence only |
| skip once | the person | This occurrence is not expected; the series continues |
| not applicable | the person | Never again for this series |
| resolved by evidence | the tool only | A booking or a document closes it; names the evidence |

- "This account is closed" is a statement about an account, recorded on the account with a date and the person's words. It is not an answer to a finding.
- A finding that becomes more severe after it was answered (a warning that a new import confirms as a missed payment) is open again, and says what changed.
- An older open gap is never hidden by the answer to a newer one.
- Existing acknowledgements migrate to `seen`. That makes old findings visible again where the old meaning was stronger; the first run after the migration says so.

## Bulk steps and unattended runs
An approval covers exactly what was shown: the items listed, each bound to a content hash, and nothing that was cut from the list. This is fixed for bulk review in the safety milestone; the same rule holds for every later bulk step.

## Acceptance
The outside review's probes, turned into tests that assert the safe result: rent on an account whose export ended early; one extra payment and two gaps; an uncertain warning answered before the import that confirms it; two gaps of which the newer is answered; a stale account answered with "will import later"; nine transfers ending in September asked about in December; a sheet read one page of five. Plus: each of the four answers reachable and distinct in text and JSON for search, deadlines, the card and the overview, and the precedence above tested on each of them.

## Order of work
1. Reading coverage on sheets and entries, and the scope line on every empty or capped answer.
2. Anchors and proven intervals on top of the statement import's coverage table; running-balance columns in profiles.
3. Per-payment assessment, the single allocation, the shared assessment for all four surfaces.
4. Finding states and the account-closed statement, with the migration.
