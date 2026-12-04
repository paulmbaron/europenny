# kontor-intake

Document intake for kontor. kontor makes no model and no network call: the session reads the document and drafts the fact sheet; this crate is the clerk and the checker. It lists the inbox, suggests the subject, checks the draft against the real fact base, files sheet and originals all or nothing, and makes the small edits that follow (review, deadline done).

The yardstick is a careless caller. Whatever it sends, the data folder stays consistent: no original is lost or overwritten, no sheet is written that `kontor facts check` would reject, nothing is written outside the data folder, and every refusal says what to do instead.

## Use

From the CLI (`kontor intake ...`, see the root README) or the MCP tools `inbox`, `intake_guide`, `subject_suggest`, `sheet_check`, `sheet_write`, `sheet_review` (see `crates/kontor-mcp/README.md`). `suggest` and `check` run the MCP handlers, so CLI and server print the same text.

| Function | Does |
|---|---|
| `list_inbox` | Files in `<data>/eingang/` and one subfolder level, without `README.md`, dotfiles and links: path, kind by extension (image, pdf, mail, text, other), size, modified time, SHA-256, `new` or `already filed as <sheet>` (the hash equals an `originals` entry). Page groups are a marked guess: the same name with a page or counter suffix (`brief-2`, `scan_003`, `Seite 2`, `brief (2)`), or photos modified within two minutes of each other; members are listed in likely page order. HEIC and HEIF carry "may need conversion before a model can read it" |
| `suggest_subjects` | Existing subjects for a sender and refs, each with its reasons, strongest first, at most five |
| `payee_series` | Recurring bank series at that sender: by equal name (strong), a ref in the latest purpose or a similar name (possible) |
| `check_draft` | The draft parsed by the facts crate's parser and added in memory to the loaded base; the integrity check runs on that base |
| `plan_write` | Everything a write would do and every reason it would refuse, without changing anything; `sheet_check` shows this plan |
| `write_sheet` | The write |
| `review_sheet` | `reviewed` to a date or back to `false` |
| `mark_deadline_done` | `done: true` (or `false`) on one deadline |

The name matching is `kontor_facts::matching`, shared with the MCP server's bank cross-check: case, umlauts, punctuation and a missing legal form are ignored; digits and differing legal forms count; a similar name is never called equal; a ref matches only as a whole and only with five letters or digits including a digit.

## What the draft check reports

- Structure errors and warnings exactly as `kontor facts check` gives them for that file (the draft is checked at its future path).
- Conflicts: equal level, different value, no supersession. They do not block the write; the person decides.
- Facts the draft beats (a higher level) and facts that beat it; other effects (`unknown` after a known value, a unit on one side only).
- Existing conflicts the draft settles by superseding a sheet.
- The vocabulary (`docs/SCHEMA.md`): keys read under their standard name (`read_as`; the sheet keeps them as written), warnings for an alias, a kind mismatch or a subject type that disagrees with the subject's other sheets, and notes for keys outside the vocabulary, a freeform `type` or `subject_type` and possible duplicates under two names. Notes are information only: they never refuse a write or change the exit code.
- Problems: no or bad id, an id or file that exists, no or bad vault, a new vault (a warning; writing needs `new_vault`), `originals` in the draft (kontor fills it), a claimed review date, a new subject key while a similar subject exists (with the suggestions), another sender than the subject's other sheets, superseding a sheet of another subject, deadlines in the past.

Exit codes of `kontor intake check`: 0 clean, 1 something to put to the person, 2 the write would refuse. The code comes from the same plan the printed text shows; the data folder is read once.

## The write

1. **Plan, reading only.** Every original must be a regular file inside the inbox; it is read and hashed. Targets are `<vault>/akten/<id>.<ext>`, or `<id>-1.<ext>`, `<id>-2.<ext>` in the given order for several. The text is prepared: `reviewed: false` (a draft that said otherwise is corrected and the correction reported), `source` set to the first original when empty, `originals` appended with file and SHA-256. Every other byte of the draft stays as written, line endings and BOM included. The prepared text is checked on the real base. Any structure error, an existing id or target, an unsafe path or a leftover staging folder refuses the write; all reasons are listed at once.
2. **Folders.** The vault folder only with `new_vault`, then the sheets folder.
3. **Originals.** Each is written to a hidden temporary file next to its target, flushed, read back and hashed; the hash must equal the source's. The target name is then reserved with create-new, which never replaces a file, and the temporary file renamed onto the reservation.
4. **Sheet.** The same way.
5. **Inbox.** The sources are renamed into `eingang/.kontor-staging-<id>/`. A file another program holds open fails here, while everything is still undoable.
6. **Commit.** The staging folder is deleted.

A failure in steps 2 to 5 undoes the steps done so far in reverse: inbox files are renamed back, written files and created folders removed. Tests inject a failure at every step and compare a SHA-256 digest of the whole tree before and after; refused writes are checked the same way.

What is not atomic on Windows:
- Between reserving a target and renaming the copy onto it, the target exists as an empty file for a moment. A crash there leaves an empty target and a hidden `.<name>.kontor-tmp` next to it; the inbox file is still in place, so nothing is lost, and the next write refuses because the target exists.
- A crash after step 5 leaves the filed originals and the sheet in place and the inbox copies in `eingang/.kontor-staging-<id>/`. `inbox` names the leftover folder, and a write with that id refuses until it is cleared. A failure to delete in step 6 is reported as a warning, not undone.
- The undo itself can fail (a file locked by a virus scanner); the error then lists exactly what could not be undone.

## Path safety

- Ids: a plain file name of lowercase letters, digits, `-`, `_` and `.` (`valid_key`), at most 120 characters, not starting with `.`, `_` or `-`, no `..`, no trailing dot or space, not a Windows device name.
- Vaults: one plain folder name, at most 64 characters, not starting with `.` or `_` (kontor's own `_kontor` and hidden folders), not the inbox, not a Windows device name, no trailing dot or space, no `:`; it must exist unless `new_vault` is given. An existing vault and its sheets folder must be real folders, not links or junctions, and must resolve (canonically) to a folder directly in the data folder.
- Originals: split into plain segments; an absolute path, a drive letter, a UNC or `\\?\` path, `..`, `.`, empty segments and `:` (alternate data streams) are refused. The file must not be a link, and its canonical path must lie inside the canonical inbox, so a junction or symlinked subfolder pointing elsewhere is refused.
- Tested spellings include `..`, `../outside`, `..\outside`, `/abs`, `C:\Windows`, `C:`, `\\server\share`, `\\?\C:\x`, `_kontor`, `.git`, `eingang`, `nul`, `vertraege/akten`, a file outside the data folder by absolute path, `eingang/../...`, a path into another vault, `file.jpg:stream`, and junctions for a vault, a sheets folder and an inbox subfolder. File symlinks need a Windows privilege; their test runs only where they can be created.

## Review and deadline edits

`review_sheet` changes only the value of `reviewed`; a quoted value stays quoted the same way, a comment after it stays. `mark_deadline_done` addresses one deadline by its date and a part of its `what` that only it has; it replaces an existing `done`, adds `, done: true` before the closing brace of a flow entry, or adds an indented line after a block entry whose last value is on one line. Anything else (a multi-line last value, an ambiguous text) is refused with the reason.

Each edit checks that every other line is byte-identical and that the parsed sheet differs only in that field, then replaces the file through a temporary file in the same folder. Marking reviewed is refused while the sheet has structure errors; the reverse is not. Both report the conflicts that remain open on the sheet.
