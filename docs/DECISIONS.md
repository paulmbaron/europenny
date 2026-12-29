# Design decisions

The decisions that shape europenny, each with the alternative that was on the table, the reason, and what it costs. The principles they serve are in `docs/VISION.md`; the lessons they came from are in `docs/ARCHITECTURE.md`.

## No model and no network inside the tool
**Instead of:** a store that extracts, deduplicates and resolves contradictions with a model, as Graphiti and mem0 do (`docs/PRIOR-ART.md`, section 3).
**Why:** whichever model drives the session, the folder must stay consistent. A rule can be tested and gives the same answer twice; a model call inside the tool would need a key, a provider and the network, and its mistakes could not be told from the session's. So the session reads and understands, the tool checks and keeps.
**Cost:** the tool cannot read a document. A fact at level `document` is the session's claim about the paper; europenny checks it against other sheets, the bank, the hash of the original and, for a PDF, the page count, never against the words on the page.

## europenny starts the catching up, the person's own assistant does it
**Instead of:** a nightly job as the only way, a background service, or a model call inside the tool.
**Why:** few computers are on at night, so a scheduled run never came. europenny itself still calls no model and has no network access; it starts a script of the person's when a chat starts. The yes to that lies in the person's state folder on this computer, and so do the script, its prompt and its server settings: a folder that is copied, synced or shared must never start a program on another machine, and whoever can write into it must not choose what is run on this one. Nothing in the data folder is executed. The first version kept the files there and compared their hashes; a file planted before the yes was vouched for, and one swapped after the look was run. The yes to past chats lies there too, as it is about one person's chats. A chat that talks to another endpoint or is signed in elsewhere than the one it was switched on from starts nothing, so a project's settings never decide where the record is read.
**Cost:** a few files outside the data folder, to be made again on each computer, and a run that begins while the person works, on the same plan. At most one per interval, none when nothing waits.

## Fact sheets as markdown files; SQLite only for bank bookings
**Instead of:** one database for everything, or a graph database.
**Why:** what the person owns (sheets, index entries, decisions, projects) must stay readable without the tool and versioned with git. Bookings, coverage and held rows are the tool's working state: nobody reads them as text, and SQLite gives transactions, schema migrations and read-only opening for free.
**Cost:** the tool has to make file writes safe itself: the write lock, a new file renamed into place, the run log. An analytical database was also considered and left out: it would not replace the bank rules, and it would add a large native build.

## Money as integer minor units
**Instead of:** floating point, or amounts kept as text.
**Why:** a contract and its booking are compared to the cent, and a booking's id is a hash over its fields. Bookings hold `i64` minor units with a currency code; values on fact sheets are exact decimals. Floats appear only in search scores.
**Cost:** every source has to state its currency and decimal separator; a profile without them is refused. A fact with more than two decimals is not compared with the bank.

## MISMATCH only under a strict rule
**Instead of:** the first version, which printed `MISMATCH` whenever a fact and a booking differed.
**Why:** a session repeats a tool result as fact, and bank payee names rarely equal the letterhead. An equal amount is evidence for a link; an unequal amount is a claim only when the link is unambiguous: equal payee name or IBAN, and this subject the only candidate. Everything else reads `differs`, `possible match` or `not compared`, with the reason (`crates/europenny-mcp/src/card.rs`).
**Cost:** some real differences are reported only as leads, and a payee the bank abbreviates is linked only through reference numbers in the purpose. A missed check is cheap; a false one is not.

## Filing all or nothing, with a manifest and an OS lock
**Instead of:** copy the originals, then write the sheet, and clean up by hand after a failure; a lock file with a process id.
**Why:** the caller is a model and may be careless or killed. The write plans everything first, records a manifest, stages the inbox files, copies and hashes, and commits; recovery touches only what a manifest lists. The lock is held by the operating system (`File::try_lock`), so a killed process never leaves a stale lock. Review passes found what tests had not: bytes appended during a write and a stale lock after a kill.
**Cost:** a staging folder, a manifest format and a recovery path to maintain, and Rust 1.89 or newer. A crash at some points leaves a leftover (an empty reserved target, staged copies); the next write runs recovery first and repairs it from the manifest.

## About forty MCP tools, not five
**Instead of:** a few general tools such as read, write and query.
**Why:** each tool is one row of `PROFILE_TABLE` in `crates/europenny-mcp/src/tools.rs`, classed for the read-only and the unattended profile. Splitting check from write lets a profile offer the check without the write: read-only offers `sheet_check` and `profile_check` but not `sheet_write` or `profile_write`; unattended offers `profile_check` but never `profile_write`. A general write tool could not be split that way. The code has 48 tools; five are held back and listed by no profile, so a session sees at most 43.
**Cost:** a large surface for a session to learn. The server instructions and the guide tools (`intake_guide`, `index_guide`, `statement_guide`, `session_guide`) carry it, and the tool list itself costs context: about 49,000 characters in the full profile for a client that loads every schema at the start. Claude Code, and Codex with a model that has tool search, defer the schemas and load them on demand (looked up on 2026-12-23).

## Profiles enforced by the server, not by instructions
**Instead of:** telling an unattended session in its prompt what not to do.
**Why:** a test run once moved real files through a path check everyone thought was safe. Instructions are not a boundary either. A tool the profile does not offer is missing from the tool list and refused by name if called; the writing arguments of a tool offered for reading only (the digest's `mark_read`) are refused too.
**Cost:** three fixed profiles, not a policy language. The hard rules in `docs/UNATTENDED.md` still repeat what the server enforces, so the session does not try.

## Approval is bound to what was shown
**Instead of:** "review all clean sheets" and "mark the digest read" acting on the state at the moment of the call.
**Why:** an unattended run may file a sheet a minute after the person read the digest. Bulk review and mark-read take the cut-off printed in the digest the person saw, with a hash over the listed sheets; anything filed later, or changed since, is not approved.
**Cost:** the person (or the session for them) has to pass the cut-off back.

## Decisions recorded only with a checked quote
**Instead of:** the session summarising what was decided, or a second model watching the chat.
**Why:** the assistant's text is never a source. A record needs whole sentences of a message the person typed, checked against the transcript at its position; a question is never a decision. The sentences around the quote are stored with a digest of the whole message: when a re-read finds the same quote among other words, it is a new version, not the same record. Every new record is listed in the next digest for the person to reject (`docs/SESSIONS.md`).
**Cost:** rules on text cannot see irony, reported speech or a condition in the next sentence; the digest is the net. Doubtful cases become proposals that wait for the person. A note that replaces a record which another session has replaced meanwhile is refused with the current one, so the writer has to look again. The transcript format belongs to the client and may change.

## The session judges what was meant, the tool checks what was said
**Instead of:** lists of English and German words that decided whether a question asks for a yes and whether a sentence ends a piece of work.
**Why:** lists cannot read. "We shipped the fast path" was refused as an end because "fast" is German for "almost", while "We have not shipped it" passed. In use they held back statements that stood and missed ones that did not. So the session judges and says when it is not sure (`propose`). The tool keeps what it can prove: whole sentences, typed by the person, at that message.
**Live or later** is part of the decision. While a chat is live, its last line at most five minutes old, the person is there and can correct a wrong record at once, so nothing is held back for a question. In a chat read later, and in an unattended run, nobody is: there a question of at most three words makes the statement a proposal. That rule counts words and knows none.
**Cost:** it is as good as the session. A longer question that asks for agreement in an old chat passes unless the session doubts it, and a wrong end of a strand stands until somebody undoes it. The answer names the words and the way back, and every record is in the next digest. Lists remain only for where a sentence ends and where a closing question may be cut off, as a wrong cut would change the quote.

## What the person hands over goes in, unasked, and stays where it lies
**Instead of:** recording decisions only, and asking whether a document should be kept; taking in every file a chat reads; or copying what is handed over into the data folder.
**Why:** a person gave a chat the PDF of a current policy by its path. The chat wrote one number from it into a ledger, and the PDF stayed in the downloads folder, unknown to every later chat. A document somebody bothers to show is probably important, also when nothing is decided over it. What they need is not a second copy but that europenny remembers what it says and where it lies, so the index describes it there and only reads it. A formal paper still gets a sheet with a copy of its original, as a sheet has to stand by itself. It needs the person's chat: an unattended run neither writes nor sees what lies outside. What a chat reads of its own choice stays out, or the record would fill with its searching. The question pulls a chat to its answer, so the assistant is reminded at the one moment that works: with the message that names the document. What a chat left out all the same is named, as a statement and for 30 days, until it is described or somebody says why not; not at the start of other chats, which cannot do anything about it. The proof that a document read before was not changed since rests on the transcript and the file's own times, not on the chat's word.
**Cost:** when the file is deleted or moved, only the entry is left, and it says so. Whether something is worth keeping is the chat's judgement; one that ignores the rule leaves a line in `index_todo` and the overview, not an entry. In Claude Code every message waits for a small program (with a record of 30,000 files 13 ms, 55 ms when it names a document); Codex runs no hook, so there only the skill reminds. Pictures are not named, a photo of a letter among them. Nothing from before the update is named: `recent_work` has it.

## Keyword search with in-house ranking, no embedding index
**Instead of:** an embedding index or a vector database.
**Why:** embeddings would put a model into the tool, and nothing so far needed one. Search is keyword search over sheets, index entries, bookings, decisions and archived chat words, ranked together by one function in the crate (`crates/europenny-mcp/src/rank.rs`, as BM25, with the name and the words typed beside an item counting more than its text): deterministic, umlauts folded, and a word is found inside a German compound.
**Cost:** the tool knows no synonym and no other language ("Umzug" does not find "relocation"). The session does: it gives up to four wordings in one call (the person's word, a document's word, the other language), and what holds only a part of the words is named as nearest, never as an answer.

## Bank formats as data, outside the core
**Instead of:** a parser per bank compiled into the tool, which is how it started: one bank's CSV layout was built in.
**Why:** the next person has another bank. A profile is a TOML file; a session can probe a new export, draft a profile and dry-run it before anything is stored, and every source gives the same import report (`docs/MONEY.md`). Contributed profiles live in `profiles/` with a synthetic sample and its expected output.
**Cost:** one contributed profile ships. A new bank costs a session some work once. Statements read from PDF or paper are built and tested but held back until balance anchors make them checkable (`docs/STATEMENTS.md`).

## A project needs two sessions or the person's word
**Instead of:** letting a session create a project whenever a topic looks large.
**Why:** a list of projects that a session fills on a hunch is noise. A project is created only with decision records from two different sessions, or a checked quote in which the person calls it a project. The first version compared against a session id the caller supplied, so a session could vouch for itself; now only ids the tool stamped count.
**Cost:** an undertaking mentioned once is noted in its area and waits. Synonyms between project names are not caught.

## Strands on log lines, no tree of tasks
**Instead of:** a tree under each project (engagement, workstream, task), a task list with statuses, or a store of open items of its own.
**Why:** a tree has to be filed and moved, and nobody does that for a week. A strand is a name on a log line that the assistant writes anyway; its state is folded from the notes on every read, each line as old as the message it rests on, so there is no second place to keep right. The view over all projects is a fixed order by agreed day, who waits and silence, with no score. Only the person's quoted words end a strand or make a day bind; nothing closes by itself.
**Cost:** it is as good as the lines the chats write: a chat that notes nothing leaves a strand standing, and an ended one stays in view until the person says so. The rules check that the person said the quoted words, not that they mean an end or a commitment. Strands have no order or dependency among them, and names that mean the same in other words are not caught. A chat still running 0.1.1 refuses to note once a strand is on record, until it is restarted; nothing is lost, the chat stays in the queue.

## What was built and removed again
- **A tamper check and an undo,** built because reviewers asked. The next review found faults of their own, a false alarm after a crash among them. Removed; a separate reviewer now reads each round only for what can be left out (`docs/BUILD-METHOD.md`).
- **The compiled-in bank profile,** replaced by installed profiles and `profile-install`.
- **A path comparison as the drop folder's safety boundary,** replaced by an opt-in marker written on disk after a network alias of a local folder passed the comparison.
- **A one-time renumbering of archived chats,** replaced by a sweep that archives again any session an older parser version took in.
