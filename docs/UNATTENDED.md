# Unattended inbox run

A session runs on a schedule (overnight, say) with nobody to ask. It files what it can, leaves the rest, and ends with a digest the person reads later. kontor does the moving, checking and logging; the session reads the documents.

## The flow

1. **Pull.** `inbox_pull` (CLI `kontor intake pull`) moves new files from the drop folders configured in `<data>/_kontor/kontor.toml` into the inbox. Files still being written, temporary downloads, unsupported kinds, links and duplicates are left (duplicates go to `<drop>/_kontor-duplicates/`). An interrupted pull is finished or rolled back by the next run.
2. **File.** For each inbox file the session follows the intake procedure (`intake_guide`): read it, `subject_suggest`, draft, `sheet_check`, `sheet_write`. It asks nothing: a value it cannot read is `unknown`; a document it cannot read or file stays in the inbox with an `inbox_note` saying why.
3. **Digest.** `digest` (CLI `kontor digest`) is the run's result: what needs the person, what was filed since the last digest they read, what waits. It stays under 2,500 characters.

Every step that changes something takes the data folder's write lock and appends a line to `<data>/_kontor/journal.jsonl` (time, operation, ids, paths, hashes, outcome), so a run can be traced afterwards.

## What stays manual

- **Review.** No sheet is marked reviewed in the run. After the person read the digest and agreed, `sheet_review` with `all_clean: true` (CLI `kontor intake review --all-clean`) reviews the sheets without an error, conflict, warning or `unknown` value; every other sheet is reviewed one by one, after the person decided.
- **Conflicts, warnings, `unknown` values.** The digest lists them; the person decides, the session then writes a superseding sheet or reviews.
- **Leftovers that need a look**, files left in the inbox with a note, and bank findings at warning or alert.
- **Marking the digest read.** `digest` with `mark_read: true` (CLI `--mark-read`) only after the person saw it; until then the same sheets show as filed.
- **Committing** the data folder, open items and ledgers, as in the normal intake.
- **Configuration.** Which folders are drop folders is set in `kontor.toml` by the person; the MCP server never takes a folder from a tool argument.

## Running it

Start the MCP server read-write (`kontor mcp serve --data <data-dir>`) and give the session the skill's mode 3 ("unattended inbox run"). A read-only server (`--read-only`) can show the digest but cannot pull, file, note or mark it read.
