# europenny-intake

Document intake for europenny. europenny makes no model and no network call: the session reads the document and drafts the fact sheet; this crate is the clerk and the checker. It lists the inbox, suggests the subject, checks the draft against the real fact base, files sheet and originals all or nothing, and makes the small edits that follow (review, deadline done).

The yardstick is a careless caller. Whatever it sends, the data folder stays consistent: no original is lost or overwritten, no sheet is written that `europenny facts check` would reject, nothing is written outside the data folder, and every refusal says what to do instead.

## Use

From the CLI (`europenny intake ...` and `europenny digest`, see the root README) or the MCP tools `inbox`, `inbox_pull`, `inbox_note`, `intake_guide`, `subject_suggest`, `sheet_check`, `sheet_write`, `sheet_review`, `intake_recover`, `digest` (see `crates/europenny-mcp/README.md`). `suggest`, `check` and `digest` run the MCP handlers, so CLI and server print the same text. The unattended flow built on these is described in `docs/UNATTENDED.md`.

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
| `review_all_clean` | `reviewed` (today) on the clean sheets of the digest whose cut-off is given (filed since the digest was last read up to it; optionally older ones too); the others listed with the reason |
| `mark_deadline_done` | `done: true` (or `false`) on one deadline |
| `drop_init` | Set a folder up as a drop folder: check, preview, marker, configuration |
| `drop_path_refusal` | The text rules for drop folders, on path strings only |
| `pull`, `pull_configured` | Move new files from a set up drop folder into the inbox, or list what would move (dry run) |
| `load_drop_config` | The `[intake]` table of `<data>/_europenny/europenny.toml` |
| `read_journal`, `read_journal_since`, `JournalLock` | The run log: read it (from a position); append under the write lock (for the bank side) |
| `note_inbox_file` | A run log note on an inbox file that could not be read or filed |
| `digest`, `mark_read` | The digest with its cut-off; advance its "last read" marker to a given cut-off |

The name matching is `europenny_facts::matching`, shared with the MCP server's bank cross-check: case, umlauts, punctuation and a missing legal form are ignored; digits and differing legal forms count; a similar name is never called equal; a ref matches only as a whole and only with five letters or digits including a digit.

## What the draft check reports

- Structure errors and warnings exactly as `europenny facts check` gives them for that file (the draft is checked at its future path).
- Conflicts: equal level, different value, no supersession. They do not block the write; the person decides.
- Facts the draft beats (a higher level) and facts that beat it; other effects (`unknown` after a known value, a unit on one side only).
- Existing conflicts the draft settles by superseding a sheet.
- The vocabulary (`docs/SCHEMA.md`): keys read under their standard name (`read_as`; the sheet keeps them as written), warnings for an alias, a kind mismatch or a subject type that disagrees with the subject's other sheets, and notes for keys outside the vocabulary, a freeform `type` or `subject_type` and possible duplicates under two names. Notes are information only: they never refuse a write or change the exit code.
- Problems: no or bad id, an id or file that exists, no or bad vault, a new vault (a warning; writing needs `new_vault`), `originals` in the draft (europenny fills it), a claimed review date, a new subject key while a similar subject exists (with the suggestions), another sender than the subject's other sheets, superseding a sheet of another subject, deadlines in the past.

Exit codes of `europenny intake check`: 0 clean, 1 something to put to the person, 2 the write would refuse. The code comes from the same plan the printed text shows; the data folder is read once.

## The write

0. **Lock and recovery.** Every writing operation (a write, `recover`, a review or deadline edit, the bulk review, a pull, a run log note, the digest marker, a bank import or acknowledgement on a store in `<data>/_europenny/`) opens `<data>/.europenny-write.lock` and holds an exclusive OS lock on it for its whole run (`std::fs::File::try_lock`: `LockFileEx` on Windows, `flock` on Unix). The operating system releases the lock when the handle closes, which includes the process being killed, so a crashed write never blocks the next one and a live one can never be taken over. A second writer waits up to 2 seconds, then is refused with "another europenny write is running" (naming the id when it is the same one, from `.europenny-write.holder`) and the hint to wait, not to fix the draft. On Windows the lock file is opened without delete sharing, so it cannot be deleted or renamed while held; on other systems the writer checks before recovery acts and before it commits that the path still names the file it locked (device and inode) and stops cleanly otherwise. Both files stay in the data folder and hold no sheet data. The write then runs the recovery below.
1. **Plan, reading only.** At most 20 originals (`MAX_ORIGINALS`, shared by CLI and MCP). Every original must be a regular file inside the inbox and at most 250 MB (`--max-original-mb` raises it; the refusal names size and limit); it is hashed in chunks. Targets are `<vault>/akten/<id>.<ext>`, or `<id>-1.<ext>`, `<id>-2.<ext>` in the given order for several. The extension is the original's in lowercase when it is 1 to 10 ASCII letters or digits, `.md.txt` for a `.md` original (the loader reads every `.md` in a sheets folder as a sheet), `.bin` otherwise; a name never ends in a dot. The text is prepared: `reviewed: false` (a draft that said otherwise is corrected and the correction reported), `source` set to the first original when empty, `originals` appended with file and SHA-256. Every other byte of the draft stays as written, line endings and BOM included. The prepared text is checked on the real base. Any structure error, an existing id or target, an unsafe path, a vault spelled in another case than on disk, or a leftover that recovery leaves for a person refuses the write; all reasons are listed at once, and only the real ones (an invalid id gives the id reason alone, a taken id one line).
2. **Staging folder and manifest.** `eingang/.europenny-staging-<id>/` is created with create-new (the inbox too when it is missing; an existing staging folder means another write of this id), and the manifest `europenny-manifest.json` is written into it through a temporary file, as everything else. Nothing is moved or created before it is in place. Then the vault folder (only with `new_vault`) and the sheets folder.
3. **Inbox.** The sources are renamed into the staging folder as `<n>-<name>`. From here on nobody can change what is filed, and a file another program holds open fails while everything is still undoable.
4. **Originals.** Each staged file is copied in chunks to a hidden temporary file next to its target while it is hashed; the hash must equal the one read in the plan, else "`<file>` changed after it was read; nothing was filed" and everything is undone. The copy is flushed, read back and hashed again, the target name reserved with create-new (never replacing a file) and the temporary file renamed onto the reservation.
5. **Sheet.** The same way.
6. **Commit.** Each staged file is hashed once more and deleted only when it still equals its filed copy; one that changed or cannot be read is kept and named in a warning. Then the manifest and the staging folder are removed.

The manifest (version 1; paths relative to the data folder with `/`):

```json
{
  "europenny_manifest": 1,
  "id": "2026-11-28-beispiel-fitness-beitrag",
  "sheet": "vertraege/akten/2026-11-28-beispiel-fitness-beitrag.md",
  "sheet_tmp": "vertraege/akten/.2026-11-28-beispiel-fitness-beitrag.md.europenny-tmp",
  "sheet_sha256": "<64 hex>",
  "originals": [
    {
      "source": "eingang/2026-11-28-fitness-brief.jpg",
      "staged": "1-2026-11-28-fitness-brief.jpg",
      "sha256": "<64 hex>",
      "size": 48213,
      "target": "vertraege/akten/2026-11-28-beispiel-fitness-beitrag-1.jpg",
      "tmp": "vertraege/akten/.2026-11-28-beispiel-fitness-beitrag-1.jpg.europenny-tmp"
    }
  ]
}
```

Recovery checks a manifest before it trusts it: unknown fields, another version, an id other than the folder's, a sheet that is not `<vault>/<sheets>/<id>.md`, a target not named `<id>.<ext>` or `<id>-<n>.<ext>` in that folder, temporary names other than `.<name>.europenny-tmp`, a source outside the inbox or inside a staging folder, a staged name other than `<n>-<file name>`, or a hash that is not 64 hex digits make it "not usable".

A failure in steps 2 to 5 undoes the steps done so far in reverse: written files and created folders are removed, staged files renamed back. Tests inject a failure at every step and compare a SHA-256 digest of the whole tree before and after; refused writes and a file changed between plan and write are checked the same way. Thirteen crash points (a panic that undoes nothing, as a kill would) each end, after recovery, byte-identical to the tree before the write or after a completed one; a test kills the real `europenny intake write` (paused with the test hook `EUROPENNY_TEST_PAUSE_AT=<point>`) and checks that a second write and `recover` are refused while it lives and that the next write recovers and files once it is dead.

What is not atomic on Windows, and how the next run repairs it:
- Between reserving a target and renaming the copy onto it, the target exists as an empty file for a moment. A crash there leaves an empty target and a hidden `.<name>.europenny-tmp`; the source is in the staging folder. Recovery moves it back and removes both, because the manifest lists them.
- A crash after step 5 leaves sheet, filed originals and the staged copies. Recovery clears the staging folder, because every staged file has the hash of its filed original.
- The undo itself can fail (a file locked by a virus scanner); the error then lists exactly what could not be undone, and recovery deals with what remains.

## Recovery

`recover` (CLI `europenny intake recover`, MCP `intake_recover`, a writing tool hidden by `--read-only`) takes the write lock and decides per leftover; every write runs it first. It acts only on paths a manifest lists, matched exactly; nothing is inferred from names or id prefixes.

| Leftover | Outcome |
|---|---|
| Staging folder with a usable manifest, sheet written | each staged file whose hash and whose filed copy's hash equal the manifest's is deleted, leftover temporary files that are empty or equal to the listed hash too ("already filed, safe to clear") |
| Staging folder with a usable manifest, no sheet | each staged file goes back to exactly the recorded inbox path (a subfolder is created again when needed); a listed target or temporary file is removed only when it is an empty reservation or when the source with the listed hash is back in the inbox, so never the only copy; an original of a loaded sheet is never removed ("not filed, will be moved back") |
| In such a folder: a file the manifest does not list, a source path taken again, a target with other content | left where it is and listed ("needs a look"); the rest is still repaired; a write of that id is refused until the folder is gone |
| Staging folder without a readable or usable manifest | untouched, listed with name, size and short hash of each file ("needs a look"); a write of that id is refused. An empty folder, or one with only the manifest's temporary file and empty reservation, is removed: the write stopped before it moved anything |
| Staging folder spelled differently (`.Europenny-Staging-...`), in an inbox subfolder, or not a folder | reported ("needs a look"), never touched |
| `.<name>.europenny-tmp` or an empty file in a sheets folder that no manifest names | reported ("needs a look"), never removed: it may be a person's file; an empty file a loaded sheet lists as its original is not reported |
| Manifest larger than 1 MB | not read ("needs a look") |
| `.europenny-pull-*` folder of an interrupted pull | each file finished or rolled back, see "Pull" ("an interrupted pull, settled file by file") |

A file moved back goes only into a real folder: every folder from the inbox down is checked not to be a link or junction (missing ones are created one by one) and the canonical folder must lie inside the canonical inbox; otherwise the file stays staged and is reported. The undo of a failed write checks the same before it renames a file back. With nothing to recover nothing changes (tested with a digest of the whole tree; the lock and holder files, the run log and the digest marker are left out of that digest). `inbox` reports leftovers in the same terms and names `intake_recover`; while another process holds the lock it names a staging folder "a write is running" instead. Exit codes: 0 repaired or nothing there, 1 something needs a look.

## Pull

`pull` (CLI `europenny intake pull`, MCP `inbox_pull`, a writing tool hidden by `--read-only`) moves new files from a drop folder into the inbox.

### Setting a drop folder up

A folder is a drop folder only when it holds the marker `.europenny-drop` that europenny wrote and the configuration names it with the marker's token. `europenny intake drop-init <folder> --data <dir> [--label <name>] [--create] [--adopt-existing]` (command line only; there is no MCP tool) checks the folder against the rules below, lists what a pull would take from it now (counts and the first ten names), writes the marker and appends the entry to `<data>/_europenny/europenny.toml`; if the configuration cannot take it, the marker goes again. It refuses a folder that is already set up, a folder with a marker the configuration does not name (copied, or left from an earlier setup) and a taken label.

A dedicated, initially empty folder is the intended use. A folder holding anything a pull would not take (a subfolder other than `_europenny-duplicates`, a hidden, system, temporary, empty, unsupported or too large file, a link) is refused with the list of what is in the way, unless `--adopt-existing` is given; then those entries stay where they are and the answer lists them. Files a pull would take, files still changing and placeholders left for later do not count. `--create` creates a missing folder: the text rules first, then only the last segment in an existing parent that is no link; when a later rule refuses the folder, it is removed again.

The marker (JSON, at most 4 KB):

```json
{
  "europenny_drop": 1,
  "created": "2026-12-04T21:29:41.512345Z",
  "data_dir": "D:/Daten/europenny",
  "folder": "D:/Scans",
  "token": "<32 hex>"
}
```

`data_dir` and `folder` are canonical, shown without `\\?\`; the token is 128 bits from the standard library's randomly seeded hasher (it marks an opt-in, it is no secret). The configuration:

```toml
[intake]
max_placeholders = 25
max_files = 50

[[intake.drop]]
path = "D:/Scans"
label = "scans"
token = "<32 hex>"
```

The old `drop_folders = [...]` list is refused with the hint to run `drop-init`.

Every pull (the CLI's `--from` included, which must name a set up folder) and every recovery that would delete a source checks again: the folder against the rules, then the marker: present, a regular file, not a link, parsable, version 1, the token equal to the configuration's, `data_dir` this data folder, `folder` this folder. Any difference refuses the pull with the reason; nothing moves.

### What can never be a drop folder

Refused at `drop-init` and at every pull:

- a network or device path: anything given starting with `\\` or `//` (`\\server\share`, `\\localhost\c$\...`, `\\?\...`, `\\.\...`), and any folder whose canonical form is one (a mapped network drive);
- a drive root (`C:\`, `D:`);
- the folder of all profiles (`<drive>:\Users`, `Documents and Settings`, `/home`, `/Users`) and every profile root below it, and `%USERPROFILE%` and `%PUBLIC%` wherever they lie;
- the well-known folders directly in a profile root (`Desktop`, `Documents`, `Dokumente`, `Downloads`, `Pictures`, `Bilder`, `Music`, `Musik`, `Videos`, `Favorites`, `Contacts`, `Links`, `Saved Games`, `Searches`) and any folder there whose name starts with `OneDrive`, `Dropbox`, `iCloud` or `Google Drive` (the sync root itself; a dedicated subfolder below it is fine), for every profile under a profiles folder and for `%USERPROFILE%` (`$HOME`) wherever it lies; and the folder holding `%USERPROFILE%` when that is not in a standard `Users` folder;
- `Windows`, `Program Files`, `Program Files (x86)`, `ProgramData`, `Windows.old`, `Recovery`, `$Recycle.Bin`, `System Volume Information`, `$WinREAgent`, `PerfLogs`, `Boot` and `EFI` as first folder on any drive, the folders `%SystemRoot%`, `%ProgramFiles%`, `%ProgramData%` and the like name, `%APPDATA%`, `%LOCALAPPDATA%`, `%USERPROFILE%\AppData` and `<drive>:\Users\<name>\AppData` of every profile, with everything below them;
- the data folder, anything inside it and anything containing it;
- a repository working tree: a `.git` in the folder or any parent;
- a folder that is, or lies under, a link or junction;
- a relative path, a path with `..`, a missing folder, a file.

The text rules (`drop_path_refusal`) are a pure function of the path as given, its canonical form and the data folder, with no file system access; a network path is refused on its spelling before anything is opened, and a configured one is compared with others as text only. The rules that need the disk follow: links among the parents, then containment again by file identity (on Windows the volume serial number with the 128-bit file id where the file system has one, the 64-bit file index otherwise; device and inode elsewhere): the folder and each of its parents is compared with the data folder and the system folders, and the data folder and its parents with the folder, so two spellings of one folder can never be judged different.

The machine folders come from the environment (`SystemRoot`, `ProgramFiles`, `ProgramData`, `APPDATA`, `LOCALAPPDATA`, `USERPROFILE`, `SystemDrive`; `HOME` elsewhere). When one of them is not set, the checks that need it cannot be applied, and every pull says so in a warning.

### What a pull takes

- Read: regular files directly in the drop folder. Subfolders are never entered; `_europenny-duplicates` is the only folder europenny creates there. Links and junctions are listed as skipped, never followed. The marker is never listed.
- Skipped and left in place: `~$*`, `.*`, `*.tmp`, `*.part`, `*.crdownload`, `*.partial`; files with the hidden or system attribute; empty files; unsupported kinds (by extension, as `inbox` classifies them); files larger than the original limit; files modified in the last 20 seconds, whose size or modification time changed between two looks a second apart, that changed during the copy or that another program holds open for writing. Cloud placeholders (OneDrive "online only": offline or recall attributes) are downloaded at most `max_placeholders` per run; the rest are counted for the next run.
- Duplicates: a file whose SHA-256 equals an inbox file, a sheet's original or a file moved earlier in the same run is not copied. It is moved to `<drop>/_europenny-duplicates/` (a counter on a taken name, never over a file), or left with `keep_duplicates`. The move has the guard of a normal move: the file is opened so no other program can write to it, hashed through that handle, and moved aside only while it still has the hash it was planned with and its name still names the opened file. A file overwritten after planning is not set aside: it is skipped as changing and the next pull takes it as the new document it is.
- Every other file goes to `<inbox>/<yyyy-mm-dd>-<name>`: the date is the file's modification date (local), today's date when that time is before 2000 or more than a day ahead, and none is added when the name already starts with a date; characters Windows refuses become `_`, leading spaces and trailing dots and spaces go, the stem is cut at 100 characters, the extension lowercased; `-2`, `-3` on a taken name; umlauts, spaces and emoji stay. The date prefix also keeps a device name (`con.pdf`) from being one.
- Only the file's main content is copied: alternate data streams (NTFS), extended attributes and the file's own permissions are not carried over.

**Dry run.** `--dry-run` (MCP `dry_run: true`) plans exactly as a pull does, hashing included, and lists every file that would be moved (with its inbox name), set aside as a duplicate and skipped (with the reason). It takes no lock, runs no recovery and changes nothing.

**File limit.** When a pull would move more files than the limit (moves into the inbox plus duplicates set aside; 50, or `[intake] max_files`), it moves nothing, lists the first ten and says how to go on; exit code 1. The count comes from a plan made before the lock is taken, so a held back pull creates neither the inbox nor the lock files. Only the command line raises the limit for one run (`--max-files N`); over MCP the limit comes from the configuration alone. With several drop folders the limit counts for the whole run.

### How a file is moved

The drop folder's identity is taken when it is validated at the start. Under the write lock, after recovery, the folder and marker are checked again, the identity must be the same, and the pull writes the manifest `europenny-manifest.json` into a new `<inbox>/.europenny-pull-<time>-<pid>/` before it copies anything: per file the absolute source, the target, SHA-256 and size. Per file:

1. open the source so that no other program can write to it while europenny holds it (Windows: sharing for read and delete only; a link is opened as itself); a file another program has open for writing is left for the next run;
2. copy from that handle into `<n>.part` while hashing (the hash must equal the one read before), rename to `<n>`, check the lock;
3. place it at the target with a hard link (never over a file; where the file system has no links, a reserved empty file that the staged copy replaces), read the target back and compare the hash;
4. delete the source only while the drop folder still has the identity it was validated with, and only when its name still names the very file that was copied (the open handle's volume and 64-bit file index, and the 128-bit file id the name had when it was opened) with the same size and modification time; elsewhere than on Windows its content is hashed again too. Any difference keeps the source with a warning, and the next pull takes it again (or sets it aside as a duplicate). When the drop folder's identity changed, the pull stops there: nothing more is moved, deleted or set aside;
5. remove the staged name.

An open handle's own 128-bit id needs a system call that only unsafe code can make, which europenny does not contain; the 128-bit id of a path comes from the `file-id` crate. On NTFS the 64-bit index is the full id; on ReFS it is part of it, which is why the name's 128-bit id is checked too.

At every moment each file is present with its hash in the drop folder, the inbox or the staging folder; tests crash the pull at each of the seven points and check exactly that, then that recovery leaves each file once, in the drop folder or the inbox, and that the next pull finishes. Tests also write to the source after the copy, and rename it away and put a new file in its place: nothing is lost either way.

Recovery settles a pull's folder file by file: a target with the manifest's hash means finished (the source is deleted when it still has that hash, the staged copies go); otherwise a source with the hash means rolled back (the staged copies go); otherwise a complete staged copy is placed at the target. A copy is removed only while another copy with the hash exists. A source is first resolved to its real on-disk name (its canonical path); a manifest that names it by another spelling (a case variant, a trailing dot or space, a short 8.3 alias) gets nothing deleted. Every rule then runs on the real name and path: a source is looked at and deleted only when it is a regular file directly in a drop folder whose marker matches the configuration (by file identity), that a pull would take: never a hidden, system, temporary or unsupported file, a link, the marker or anything in a subfolder, and never a network path. Right before it deletes, recovery checks that the drop folder still has the identity it had when recovery validated it, then opens the source as the pull does, hashes it through that handle and applies the same check as step 4. A source it may not touch stays, with the reason in the report. A manifest with a target that is not a plain inbox name, a hash that is not 64 hex digits, a relative source, or a staging folder holding files it does not name is left untouched ("needs a look").

Output: counts per reason and one line per file moved, per duplicate and per failure (a dry run: every file); paths as configured, never with `\\?\`; JSON has every skipped path. Exit code 1 when a copy failed, a source was kept, the pull was held back, a run log line was not written or recovery left something.

## Run log

Every writing operation appends one JSON line to `<data>/_europenny/journal.jsonl` while it holds the lock: `drop_init`, `pull`, `sheet_write` (outcome `ok`, `ok_with_warnings` or `failed`), `review`, `review_all_clean` (one line per sheet), `deadline_done`, `recover` (when it found something), `bank_import`, `bank_ack`, `bank_unack` and `bank_migrate` (an older store brought up to date by one of those writers; all for a store at `<data>/_europenny/`, a store elsewhere has no data folder to log into), `inbox_note`, `digest_mark_read`. A refusal, a dry run or a held back pull writes no line. When a line cannot be written, the operation stands and its answer carries a `warning:` line (text and JSON, over MCP too).

```json
{"time":"2026-12-04T21:29:41.512345Z","op":"sheet_write","ids":["2026-11-26-beispiel-tv-bestaetigung"],"paths":["vertraege/akten/2026-11-26-beispiel-tv-bestaetigung.md","eingang/2026-11-28-bestaetigung-tv.pdf -> vertraege/akten/2026-11-26-beispiel-tv-bestaetigung.pdf"],"hashes":["<64 hex>","<64 hex>"],"outcome":"ok","detail":"subject streaming-beispiel-tv; 0 conflicts, 0 warnings"}
```

`time` is UTC with microseconds and sorts as text; `ids`, `paths` and `hashes` are left out when empty; `paths` are relative to the data folder, a drop folder's file as `<label>:<file name>` (`scans:brief.pdf -> eingang/2026-11-28-brief.pdf`, a duplicate `scans:x.pdf -> scans:_europenny-duplicates/x.pdf`), a bank export by its file name; no absolute path is written. `hashes` are in the same order. The file is only appended to, one write call per line; a torn last line (a crash in mid-append) is skipped and counted when read, and the next append starts on a new line.

## Digest

`digest` (CLI `europenny digest`, MCP `digest`) is one page, aimed at under 2,500 characters: each list shows at most five lines with "N more" (fewer when the page would be longer).

- **Needs you** (the current state, shown until settled): conflicts with key, both values and both sheets; unreviewed sheets with warnings or errors; originals not read or filed (a changed or missing filed original, an inbox file with a run log note); leftovers to recover; deadlines overdue or due within 14 days on sheets not closed or superseded (the `digest` tool and command replace this section with the MCP deadline list over every area, sheets and index entries, and add its scope line: `Digest::set_deadlines`); bank findings at warning or alert that are new (current, and not answered or open again after a change, which the line names), and first, when bank data ends before payments expected since, the same "bank data ends ..." line as the findings, the overview and the subject card.
- **Filed**: one line per sheet the run log shows written since the marker: date, counterparty, subject, title and up to three facts, amounts first, then dates, by the vocabulary's kind; `unknown` values are left out.
- **Waiting**: files in the inbox, unreviewed sheets.

Every digest ends with its cut-off: `read_until: <position>-<check>-<start>-<listed>-<content> (N sheets filed since the last read; ...)`, for example `read_until: 18342-3fa9c2d1-17920-3-9b1c0e2a`. The position is the byte where the digest stopped reading the run log (always after a whole line); the check is the first 8 hex digits of the SHA-256 of the up to 4 KB before it, so a typed, guessed or stale cut-off, one from another data folder and one after the log was replaced do not match. The start is where the digest began reading (the end of the digest last read), `listed` how many of the sheets filed from there, in run log order, its filed list showed, and `content` the first 8 hex digits of the SHA-256 over one `id<TAB>stamp` line per listed sheet, the stamp being the SHA-256 of the sheet's text with `reviewed` set to false. The bulk review takes only the listed sheets, and only when that check still holds under the lock (each sheet is compared again as it is marked); `mark_read` uses only the position and its check and also takes the two-part cut-off of older digests. JSON carries `read_until` and `covers_filed` (the sheets filed since the last read up to the cut-off) and `newest_entry` (the newest run log time it covered).

`--mark-read --until <cut-off>` (MCP `mark_read: true` with `until`; refused by the read-only and unattended profiles) marks read exactly the digest the person saw: the marker moves to that cut-off, never to "now", so a sheet filed after it still shows in the next digest. Without `--until` it refuses and says where to get one; a malformed cut-off, one beyond the end of the run log, one that does not match it and one older than the digest last marked read are refused with nothing changed. Marking read answers with a confirmation, not a new digest.

`--since last` (the default) uses `<data>/_europenny/digest-read.json`, which only marking read advances: to the newest run log entry up to the cut-off, the cut-off's byte position, and the inbox notes still open then. The next digest reads the run log from that position on, so a long log costs nothing (a position past the end or in mid-line, after the log was replaced, reads it from the start); the carried notes show until their file leaves the inbox. `--since <date>` reads the whole log and lists what was written from that date on. JSON (`--json`, MCP `format: json`) is cut like the text: each section keeps `total` and at most as many `lines` as the text shows, `filed` likewise with `filed_total`.

## Bulk review

`review_all_clean` (CLI `europenny intake review --all-clean --until <cut-off>`, MCP `sheet_review` with `all_clean: true` and `until`) takes the lock once, checks the cut-off as marking read does, loads and checks the base once, and considers only the unreviewed sheets the run log shows filed since the digest was last read up to that cut-off (all that europenny filed up to it when none was read yet): the ones the person saw. A sheet written after the cut-off is never touched, also when it was written a second time; the answer lists those separately. An unreviewed sheet filed before the last read digest is not in any digest list it can bind to, so it is reviewed one by one (`review_sheet`), never in bulk. Without `until` it refuses. Of those it marks reviewed (today) each sheet without a structure error, warning, conflict, `unknown` value or a document date after today, and whose originals are all present with the SHA-256 the sheet records; information findings do not count. Each sheet is edited as `review_sheet` edits it, with one run log line. The answer lists the sheets in scope it left with every reason, and the unreviewed sheets outside the scope (the first ten names and the count). Call it only after the person approved the digest that lists these sheets, and before marking that digest read.

## Inbox limits

`inbox` lists at most 50 files, oldest first, with the total and the number not listed; only the listed files are hashed, through a cache keyed by path, size and modification time that lives as long as the process (a long-running server hashes each file once).

## Path safety

- Ids: a plain file name of lowercase letters, digits, `-`, `_` and `.` (`valid_key`), at most 120 characters, not starting with `.`, `_` or `-`, no `..`, no trailing dot or space, not a Windows device name.
- Vaults: one plain folder name, at most 64 characters, not starting with `.`, `_` (europenny's own `_europenny` and hidden folders) or `$`, not the inbox, not a Windows device name or a name Windows uses itself (`System Volume Information`, `desktop.ini`, `thumbs.db`), no trailing dot or space, no `:`; it must exist unless `new_vault` is given, and a name that differs from a folder on disk only in case is refused with the spelling on disk.
- Source: a `source` entry that is a path (it has a `/`, `\` or `:` and no scheme) must stay inside the data folder, also through links; `mail:<id>` and other schemes pass, a `file:` URL does not (`bad_source`). An existing vault and its sheets folder must be real folders, not links or junctions, and must resolve (canonically) to a folder directly in the data folder.
- Originals: split into plain segments; an absolute path, a drive letter, a UNC or `\\?\` path, `..`, `.`, empty segments and `:` (alternate data streams) are refused. The file must not be a link, and its canonical path must lie inside the canonical inbox, so a junction or symlinked subfolder pointing elsewhere is refused.
- Tested spellings include `..`, `../outside`, `..\outside`, `/abs`, `C:\Windows`, `C:`, `\\server\share`, `\\?\C:\x`, `_europenny`, `.git`, `eingang`, `nul`, `vertraege/akten`, a file outside the data folder by absolute path, `eingang/../...`, a path into another vault, `file.jpg:stream`, and junctions for a vault, a sheets folder and an inbox subfolder. File symlinks need a Windows privilege; their test runs only where they can be created.

## Review and deadline edits

`review_sheet` changes only the value of `reviewed`; a quoted value stays quoted the same way, a comment after it stays. `mark_deadline_done` addresses one deadline by its date and a part of its `what` that only it has; it replaces an existing `done`, adds `, done: true` before the closing brace of a flow entry, or adds an indented line after a block entry whose last value is on one line. Anything else (a multi-line last value, an ambiguous text) is refused with the reason.

Each edit checks that every other line is byte-identical and that the parsed sheet differs only in that field, then replaces the file through a temporary file in the same folder. CRLF files keep CRLF, also on an added line. Marking reviewed is refused while the sheet has structure errors, and for a date in the future or before the sheet's `doc_date`; the reverse is not. Both report the conflicts that remain open on the sheet.

## Output

Every text renderer passes values through `europenny_facts::one_line`, so a value with a line break or control character never starts a line of output. The check and write texts list at most 15 entries per section, then "... N more <what>; format json for all"; JSON keeps everything.
