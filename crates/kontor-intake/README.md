# kontor-intake

Document intake for kontor. kontor makes no model and no network call: the session reads the document and drafts the fact sheet; this crate is the clerk and the checker. It lists the inbox, suggests the subject, checks the draft against the real fact base, files sheet and originals all or nothing, and makes the small edits that follow (review, deadline done).

The yardstick is a careless caller. Whatever it sends, the data folder stays consistent: no original is lost or overwritten, no sheet is written that `kontor facts check` would reject, nothing is written outside the data folder, and every refusal says what to do instead.

## Use

From the CLI (`kontor intake ...`, see the root README) or the MCP tools `inbox`, `intake_guide`, `subject_suggest`, `sheet_check`, `sheet_write`, `sheet_review`, `intake_recover` (see `crates/kontor-mcp/README.md`). `suggest` and `check` run the MCP handlers, so CLI and server print the same text.

| Function | Does |
|---|---|
| `list_inbox` | Files in `<data>/eingang/` and one subfolder level, without `README.md`, dotfiles and links: path, kind by extension (image, pdf, mail, text, other), size, modified time, SHA-256, `new` or `already filed as <sheet>` (the hash equals an `originals` entry). Page groups are a marked guess: the same name with a page or counter suffix (`brief-2`, `scan_003`, `Seite 2`, `brief (2)`), or photos modified within two minutes of each other; members are listed in likely page order. HEIC and HEIF carry "may need conversion before a model can read it" |
| `suggest_subjects` | Existing subjects for a sender and refs, each with its reasons, strongest first, at most five |
| `payee_series` | Recurring bank series at that sender: by equal name (strong), a ref in the latest purpose or a similar name (possible) |
| `check_draft` | The draft parsed by the facts crate's parser and added in memory to the loaded base; the integrity check runs on that base |
| `plan_write` | Everything a write would do and every reason it would refuse, without changing anything; `sheet_check` shows this plan |
| `write_sheet` | The write |
| `recover` | Repair or report what an interrupted write left behind |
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

0. **Lock and recovery.** A write (and `recover`) opens `<data>/.kontor-write.lock` and holds an exclusive OS lock on it for its whole run (`std::fs::File::try_lock`: `LockFileEx` with fail-immediately on Windows, `flock` on Unix). The operating system releases the lock when the handle closes, which includes the process being killed, so a crashed write never blocks the next one and a live one can never be taken over. A second write or `recover` while one runs is refused at once with "another kontor write is running" (naming the id when it is the same one, from `.kontor-write.holder`). Both files stay in the data folder and hold no sheet data; deleting the lock file while a write holds it could let two writers lock two different files. The write then runs the recovery below.
1. **Plan, reading only.** At most 20 originals (`MAX_ORIGINALS`, shared by CLI and MCP). Every original must be a regular file inside the inbox and at most 250 MB (`--max-original-mb` raises it; the refusal names size and limit); it is hashed in chunks. Targets are `<vault>/akten/<id>.<ext>`, or `<id>-1.<ext>`, `<id>-2.<ext>` in the given order for several. The extension is the original's in lowercase when it is 1 to 10 ASCII letters or digits, `.md.txt` for a `.md` original (the loader reads every `.md` in a sheets folder as a sheet), `.bin` otherwise; a name never ends in a dot. The text is prepared: `reviewed: false` (a draft that said otherwise is corrected and the correction reported), `source` set to the first original when empty, `originals` appended with file and SHA-256. Every other byte of the draft stays as written, line endings and BOM included. The prepared text is checked on the real base. Any structure error, an existing id or target, an unsafe path, a vault spelled in another case than on disk, or a leftover that recovery leaves for a person refuses the write; all reasons are listed at once, and only the real ones (an invalid id gives the id reason alone, a taken id one line).
2. **Staging folder and manifest.** `eingang/.kontor-staging-<id>/` is created with create-new (the inbox too when it is missing; an existing staging folder means another write of this id), and the manifest `kontor-manifest.json` is written into it through a temporary file, as everything else. Nothing is moved or created before it is in place. Then the vault folder (only with `new_vault`) and the sheets folder.
3. **Inbox.** The sources are renamed into the staging folder as `<n>-<name>`. From here on nobody can change what is filed, and a file another program holds open fails while everything is still undoable.
4. **Originals.** Each staged file is copied in chunks to a hidden temporary file next to its target while it is hashed; the hash must equal the one read in the plan, else "`<file>` changed after it was read; nothing was filed" and everything is undone. The copy is flushed, read back and hashed again, the target name reserved with create-new (never replacing a file) and the temporary file renamed onto the reservation.
5. **Sheet.** The same way.
6. **Commit.** Each staged file is hashed once more and deleted only when it still equals its filed copy; one that changed or cannot be read is kept and named in a warning. Then the manifest and the staging folder are removed.

The manifest (version 1; paths relative to the data folder with `/`):

```json
{
  "kontor_manifest": 1,
  "id": "2026-11-28-beispiel-fitness-beitrag",
  "sheet": "vertraege/akten/2026-11-28-beispiel-fitness-beitrag.md",
  "sheet_tmp": "vertraege/akten/.2026-11-28-beispiel-fitness-beitrag.md.kontor-tmp",
  "sheet_sha256": "<64 hex>",
  "originals": [
    {
      "source": "eingang/2026-11-28-fitness-brief.jpg",
      "staged": "1-2026-11-28-fitness-brief.jpg",
      "sha256": "<64 hex>",
      "size": 48213,
      "target": "vertraege/akten/2026-11-28-beispiel-fitness-beitrag-1.jpg",
      "tmp": "vertraege/akten/.2026-11-28-beispiel-fitness-beitrag-1.jpg.kontor-tmp"
    }
  ]
}
```

Recovery checks a manifest before it trusts it: unknown fields, another version, an id other than the folder's, a sheet that is not `<vault>/<sheets>/<id>.md`, a target not named `<id>.<ext>` or `<id>-<n>.<ext>` in that folder, temporary names other than `.<name>.kontor-tmp`, a source outside the inbox or inside a staging folder, a staged name other than `<n>-<file name>`, or a hash that is not 64 hex digits make it "not usable".

A failure in steps 2 to 5 undoes the steps done so far in reverse: written files and created folders are removed, staged files renamed back. Tests inject a failure at every step and compare a SHA-256 digest of the whole tree before and after; refused writes and a file changed between plan and write are checked the same way. Thirteen crash points (a panic that undoes nothing, as a kill would) each end, after recovery, byte-identical to the tree before the write or after a completed one; a test kills the real `kontor intake write` (paused with the test hook `KONTOR_TEST_PAUSE_AT=<point>`) and checks that a second write and `recover` are refused while it lives and that the next write recovers and files once it is dead.

What is not atomic on Windows, and how the next run repairs it:
- Between reserving a target and renaming the copy onto it, the target exists as an empty file for a moment. A crash there leaves an empty target and a hidden `.<name>.kontor-tmp`; the source is in the staging folder. Recovery moves it back and removes both, because the manifest lists them.
- A crash after step 5 leaves sheet, filed originals and the staged copies. Recovery clears the staging folder, because every staged file has the hash of its filed original.
- The undo itself can fail (a file locked by a virus scanner); the error then lists exactly what could not be undone, and recovery deals with what remains.

## Recovery

`recover` (CLI `kontor intake recover`, MCP `intake_recover`, a writing tool hidden by `--read-only`) takes the write lock and decides per leftover; every write runs it first. It acts only on paths a manifest lists, matched exactly; nothing is inferred from names or id prefixes.

| Leftover | Outcome |
|---|---|
| Staging folder with a usable manifest, sheet written | each staged file whose hash and whose filed copy's hash equal the manifest's is deleted, leftover temporary files that are empty or equal to the listed hash too ("already filed, safe to clear") |
| Staging folder with a usable manifest, no sheet | each staged file goes back to exactly the recorded inbox path (a subfolder is created again when needed); a listed target or temporary file is removed only when it is an empty reservation or when the source with the listed hash is back in the inbox, so never the only copy; an original of a loaded sheet is never removed ("not filed, will be moved back") |
| In such a folder: a file the manifest does not list, a source path taken again, a target with other content | left where it is and listed ("needs a look"); the rest is still repaired; a write of that id is refused until the folder is gone |
| Staging folder without a readable or usable manifest | untouched, listed with name, size and short hash of each file ("needs a look"); a write of that id is refused. An empty folder, or one with only the manifest's temporary file and empty reservation, is removed: the write stopped before it moved anything |
| Staging folder spelled differently (`.Kontor-Staging-...`), in an inbox subfolder, or not a folder | reported ("needs a look"), never touched |
| `.<name>.kontor-tmp` or an empty file in a sheets folder that no manifest names | reported ("needs a look"), never removed: it may be a person's file |

With nothing to recover nothing changes (tested with a digest of the whole tree; the lock and holder files are left out of that digest because every run opens them). `inbox` reports leftovers in the same terms and names `intake_recover`. Exit codes: 0 repaired or nothing there, 1 something needs a look.

## Inbox limits

`inbox` lists at most 50 files, oldest first, with the total and the number not listed; only the listed files are hashed, through a cache keyed by path, size and modification time that lives as long as the process (a long-running server hashes each file once).

## Path safety

- Ids: a plain file name of lowercase letters, digits, `-`, `_` and `.` (`valid_key`), at most 120 characters, not starting with `.`, `_` or `-`, no `..`, no trailing dot or space, not a Windows device name.
- Vaults: one plain folder name, at most 64 characters, not starting with `.`, `_` (kontor's own `_kontor` and hidden folders) or `$`, not the inbox, not a Windows device name or a name Windows uses itself (`System Volume Information`, `desktop.ini`, `thumbs.db`), no trailing dot or space, no `:`; it must exist unless `new_vault` is given, and a name that differs from a folder on disk only in case is refused with the spelling on disk.
- Source: a `source` entry that is a path (it has a `/`, `\` or `:` and no scheme) must stay inside the data folder, also through links; `mail:<id>` and other schemes pass, a `file:` URL does not (`bad_source`). An existing vault and its sheets folder must be real folders, not links or junctions, and must resolve (canonically) to a folder directly in the data folder.
- Originals: split into plain segments; an absolute path, a drive letter, a UNC or `\\?\` path, `..`, `.`, empty segments and `:` (alternate data streams) are refused. The file must not be a link, and its canonical path must lie inside the canonical inbox, so a junction or symlinked subfolder pointing elsewhere is refused.
- Tested spellings include `..`, `../outside`, `..\outside`, `/abs`, `C:\Windows`, `C:`, `\\server\share`, `\\?\C:\x`, `_kontor`, `.git`, `eingang`, `nul`, `vertraege/akten`, a file outside the data folder by absolute path, `eingang/../...`, a path into another vault, `file.jpg:stream`, and junctions for a vault, a sheets folder and an inbox subfolder. File symlinks need a Windows privilege; their test runs only where they can be created.

## Review and deadline edits

`review_sheet` changes only the value of `reviewed`; a quoted value stays quoted the same way, a comment after it stays. `mark_deadline_done` addresses one deadline by its date and a part of its `what` that only it has; it replaces an existing `done`, adds `, done: true` before the closing brace of a flow entry, or adds an indented line after a block entry whose last value is on one line. Anything else (a multi-line last value, an ambiguous text) is refused with the reason.

Each edit checks that every other line is byte-identical and that the parsed sheet differs only in that field, then replaces the file through a temporary file in the same folder. CRLF files keep CRLF, also on an added line. Marking reviewed is refused while the sheet has structure errors, and for a date in the future or before the sheet's `doc_date`; the reverse is not. Both report the conflicts that remain open on the sheet.

## Output

Every text renderer passes values through `kontor_facts::one_line`, so a value with a line break or control character never starts a line of output. The check and write texts list at most 15 entries per section, then "... N more <what>; format json for all"; JSON keeps everything.
