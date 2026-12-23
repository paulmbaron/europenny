# europenny-intake

Document intake for europenny: the clerk and the checker. The session reads the document and drafts the fact sheet; this crate lists the inbox, suggests the subject, checks the draft against the real fact base, files sheet and originals all or nothing, and makes the small edits that follow. It also holds the drop folder pull, the run log, the digest, the write lock and the index writes. No model call and no network call.

The yardstick is a careless caller. Whatever it sends, the data folder stays consistent: no original is lost or overwritten, no sheet is written that `europenny facts check` would reject, nothing is written outside the data folder, and every refusal says what to do instead.

## Entry points

| Function | Does | Rules in |
|---|---|---|
| `list_inbox` | The inbox with kind, size, date, SHA-256, `new` or `already filed as <sheet>`, guessed page groups | `src/inbox.rs` |
| `suggest_subjects`, `payee_series` | Existing subjects for a sender and refs; bank series at that sender | `src/suggest.rs` |
| `check_draft`, `plan_write` | The draft checked on the loaded base; everything a write would do and every reason it would refuse, without writing | `src/draft.rs`, `src/write.rs` |
| `write_sheet` | File the sheet and its originals all or nothing: plan, staging folder with a manifest, copy and hash, commit; or correct a sheet still unreviewed, keeping the old version | `src/write.rs`, `src/correct.rs` |
| `recover` | Repair what an interrupted write or pull left behind, touching only what a manifest lists | `src/recover.rs` |
| `review_sheet`, `review_all_clean`, `mark_deadline_done` | One-field edits of a filed sheet; bulk review bound to the digest's cut-off | `src/review.rs`, `docs/UNATTENDED.md` |
| `drop_init`, `drop_path_refusal`, `pull`, `pull_configured` | Opt a folder in as a drop folder; the path rules as a pure function; move new files into the inbox | `src/drop.rs`, `src/pull.rs`, `docs/UNATTENDED.md` |
| `digest`, `mark_read` | One page of what needs the person, what was filed, what waits; mark read up to a given cut-off | `src/digest.rs`, `docs/UNATTENDED.md` |
| `read_journal`, `note_inbox_file`, `JournalLock` | The run log `_europenny/journal.jsonl`: read it, note an inbox file, append under the lock | `src/journal.rs` |
| `check_entry`, `write_entry`, `index_stat`, `index_todo`, `prune_index` | Index entries: check, write, stamp, coverage, orphans | `src/index_write.rs`, `src/index_scope.rs`, `docs/INDEX.md` |
| `count_pages`, `read_problems` | PDF page count and the reading-record checks of a draft | `src/pdf.rs`, `src/read_check.rs`, `docs/COVERAGE.md` |

Every writing operation takes the data folder's write lock (`src/lock.rs`: an OS lock through `File::try_lock`, released when the process dies) and appends one line to the run log. Paths a session sends are checked as text first and then resolved; links are refused (`src/safety.rs`).

The CLI commands (`europenny intake ...`, `europenny digest`, `europenny index ...`) and the MCP tools (`inbox`, `sheet_check`, `sheet_write`, `inbox_pull`, `digest`, ...) call these functions; `europenny intake --help` lists the commands.

## Tests

```
cargo test -p europenny-intake
```

Every test works in a temporary folder it created, on copies of `fixtures/`. The write is tested by injecting a failure at every step and comparing a digest of the whole tree before and after; crash points are tested the same way after recovery. Which paths are refused is tested on strings (`drop_path_refusal`, `safety.rs`), never by pointing the real command at a system folder. `crates/europenny-cli/tests/killed_write.rs` kills a real `europenny intake write` mid-way and checks that the next write recovers.
