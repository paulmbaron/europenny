# europenny: architecture

## What it is
A local-first personal advisor backend. It reads a person's paperwork once (mail, letters photographed on a phone, PDFs, bank exports), turns it into checked facts with a known source, and serves those facts to an AI session over MCP. The session then acts as secretary and advisor: it knows the contracts, the deadlines and the money, and it answers from facts instead of from raw documents.

The first user is one person in Germany. The design keeps the plumbing general and puts country knowledge into packs.

## Principles
1. **Contribution must cost nothing.** A photo sent from the phone or a file dropped into a folder is the whole effort. Nobody learns a schema.
2. **Facts carry their source.** Every fact names its evidence and a level: `document` (read from the document), `user` (stated by the person), `estimate` (calculated or inferred). A higher level beats a lower one.
3. **Contradictions are surfaced, never accumulated.** Two documents that disagree are reported when the second is filed (the write goes through and says so) and stay an open conflict on the subject until one supersedes the other or the person decides.
4. **The bank is ground truth for money.** Extracted amounts are cross-checked against bookings, and the subject card says whether a payment fact agrees with what was booked.
5. **Rules in the tool, understanding in the session.** The tool works by rule and makes no model call. Reading a document, extracting from it and advising are the work of the AI session that drives the tool; the tool checks and keeps what the session hands over.
6. **Tight context.** The advising session pulls a subject card of a few hundred tokens, not documents.
7. **Local-first, private by default.** Data stays in the person's own folder. This repository never holds personal data.

## Layers
| Layer | Holds | Notes |
|---|---|---|
| Sources | Inbox folder (photos, PDFs, saved mails), drop folders pulled into it, bank CSV through profiles | Photo intake is first-class: in Germany much of the paperwork arrives on paper. Mail connectors are not built |
| Evidence | One immutable record per source item: content hash, kind, origin, date, pointer to the original | Originals are never modified |
| Facts | `subject.key = value` with unit, level and evidence pointer | Stored as fact sheets: markdown with YAML frontmatter, one per document, reviewable in git |
| Persona | The person's roles (tenant, employee, car lessee, ...), the subjects under each role and the papers a person in that role normally holds, each with a state | The frame a session starts from; it stores no facts of its own. Design only, not built: `docs/PERSONA.md` |
| Index | One entry per file or folder that is not a fact sheet: what it is, its subjects, the facts and deadlines it states, bound to the file by a hash | The first place a session asks; see `docs/INDEX.md`. Checked facts beat indexed ones |
| Subjects | A relationship or affair: employer, lease, insurance policy, subscription, utility, bank account, tax year | The subject card is what the session reads |
| Books | Normalized bank transactions, recurring series, findings | Derived store in SQLite; the booking, coverage and import report: `docs/MONEY.md`. An export as a Beancount or hledger journal is an option kept open (`docs/PRIOR-ART.md`), not built |
| Access | CLI and an MCP server | Tools: overview, subjects, subject card, search, deadlines, findings, bookings by counterparty, intake, index, sessions; which a server offers depends on its profile (`crates/europenny-mcp/src/tools.rs`, `PROFILE_TABLE`) |
| Packs | Country knowledge | Built as vocabulary only: standard subject types, document types and fact keys with aliases, `crates/europenny-facts/packs/core.toml` and `de.toml` (German terms). Deadline rules, tax categories and roles are not built |

## Who does what
| Who | Job |
|---|---|
| The tool, by rule, no model | Check drafts against the schema, the vocabulary, the originals and the bank; file all or nothing; detect recurring payments and findings; index, search and serve; say what it could not check |
| The session, whatever model drives it | Read documents and photos, draft fact sheets and index entries, read statements, summarise sessions, advise and converse |

The tool holds no model provider and no key. A run without a person is still a session: a client started headless against the unattended profile, by a scheduler or, once the person switched that on, by europenny when a chat starts; what it starts is the person's own script (`docs/UNATTENDED.md`).

## Bootstrap order
1. Bank export first. Recurring bookings give the list of counterparties with exact amounts.
2. Mail second, searched per counterparty. Mail adds what never shows as a payment: employment status, cancellations, deadlines.
3. Paper as it arrives, by photo.

## Data folder layout (defaults, configurable)
```
<data>/
  inbox/                      photos, PDFs, saved mails that wait (older folders: eingang/)
  <vault>/sheets/<id>.md      (older folders: akten/) fact sheets, originals next to them or referenced
  _europenny/OPEN-ITEMS.md       deadlines and open items across vaults
  _europenny/index/<path>.md     index entries, one per file or folder outside the sheets folders
  _europenny/outside/<hash>.md   index entries of files outside the data folder, which stay where they are
  _europenny/replaced/<id>-*.md   earlier versions of sheets corrected before their review; `entry-*.md`: index entries replaced whole or removed
  _europenny/europenny.toml         configuration
  _europenny/folders.json        the folder names, recorded at set-up
  _europenny/europenny.db           derived store, never committed
```

### What is kept as a file and what in the database
- **Records for the person are plain files:** fact sheets, index entries, decisions, the project registry, session notes. They are readable without the tool and versioned with git (vision principle 9). The price is that the tool has to make file writes safe itself: the write lock, the run log, a new file renamed into place.
- **The tool's own working state belongs in SQLite:** bookings, coverage, held rows, import records. Nobody is meant to read it as text, and the database gives transactions, an atomic schema upgrade and read-only opening without code of ours.
- New working state goes into the database from here on. The session queue is still a text file; it works and stays until there is a reason to touch it.
- No second engine. An analytical database would not replace the rules that make up the bank layer (which column is the amount, when two rows are one booking, what a balance proves), and it would add a large native build.

## Crates
| Crate | Milestone | Job |
|---|---|---|
| `europenny-facts` | M1 | Parse and validate fact sheets, find contradictions, list deadlines; the vocabulary packs; index entries |
| `europenny-bank` | M1 | Import bank CSV through profiles and statement booking lists into one booking template with one import report (`docs/MONEY.md`; no bank in the core), store transactions, detect recurring series, produce findings |
| `europenny-cli` | M1 | The `europenny` binary |
| `europenny-mcp` | M2 | MCP server over facts, subjects, books, intake, index and sessions; the subject card and the bank cross-check; search |
| `europenny-intake` | M3 | Inbox listing, subject suggestion, draft check, all-or-nothing filing with hashes, review, recovery. The reading model is the session; an unattended run is a headless session against the unattended profile |
| `europenny-sessions` | D1 | Register chat sessions (hook spool, sweep, clients without hooks found by the sweep), read the transcripts of each client (Claude Code, Codex) line by line into one form, check and store session notes; decisions with quotes, proposals, area logs (`docs/SESSIONS.md`) |

Not crates: mail connectors (attachments into the inbox, noise sorted out by rule) are not built and are decided when a user needs them. The German pack is not a crate of its own; its vocabulary is `crates/europenny-facts/packs/de.toml`, compiled into `europenny-facts`.

## Acceptance cases
The yardstick while building: would this have helped the first user? Each case below stands for a kind of situation in which a real person was let down, told here in generic form, and must be caught by the tool.

1. A rent paid by manual transfer was skipped for a month and nobody noticed for weeks. `europenny bank findings` must report a missing expected payment.
2. A trial subscription at a token amount rolled into a much higher monthly price. Findings must report the amount change on a recurring series.
3. A contract application stated one monthly rate and the later confirmation another. `europenny facts check` must report the conflict unless the later sheet supersedes the earlier one. A rate one cent apart is rounding: it must not be put to the person at all.
4. Notes said a contract ends on one day and the provider's letter says the next. A `document` fact must beat a `user` or `estimate` fact on the same key, and the check must say so.
5. A settlement claimed a number of payments had been made. The bank store must be able to answer how many bookings went to that counterparty and their sum.
6. A cancellation deadline was missed. `europenny facts deadlines` must list what is due within a window and what is overdue.
7. A set of everyday questions was answered once with the tools and once with plain file search, and file search won on coverage: a handful of sheets against hundreds of files, and only a fraction of the deadlines the files held. With the index built, each question must be answerable from the tools alone, opening a file only where a tool pointed to it. Details in `docs/INDEX.md`.
8. A session told the person that a paper was not on file and advised from memory, while the paper lay in a folder outside the data folder. Starting from the role it belongs to, the paper is expected: the hunt finds it, or the person is asked once and the answer is recorded. Details in `docs/PERSONA.md`.
9. A session could not find a file or repository that another session had worked on a few hours before, and searched the disk. `recent_work` must name its path, the chat and what was asked there, also while that chat is still running; `search` must do so once the chat is archived, and point to `recent_work` before. Details in `docs/SESSIONS.md`.
10. The person told one chat that a bill was paid. That chat updated a page, and every other chat went on calling two invoices overdue. The statement, noted once with what it settles, must close exactly those deadlines in every answer of every chat, with the quote on request; a third invoice of the same payee and date must stay open, and a later "no, that one is still open" must open it again.
11. A nightly run refreshed the index entries of changed files and wrote each one anew: half of the facts that still held were gone, and a plan was reworded into something done. An update must keep word for word what the draft does not name, take nothing out without a reason, and show every old value beside its new one before the write and in the run log.
12. The person gave a chat the PDF of a current policy by its path. The chat wrote one number from it into a ledger; the PDF stayed in the downloads folder, and no later chat knew of it. The chat must describe it in the same turn, where it lies, without a question and without reading it twice, also when the question is about something else: it is told with that message. When it does not, the answers of that chat, `index_todo` and the overview must say that a document handed over is not described yet.

Status after M1: all six are covered by tests on synthetic data, and cases 1, 2 and 5 were confirmed on a real history outside the repository. Case 2 turned out to have a different shape in reality: a trial billed by card at irregular dates (a token amount several times, then the full price), which no schedule fits. That is why `unusual_charge` exists next to `amount_change`.

## Lessons from M1
- **Who initiates a payment decides how loud a gap is.** A transfer the person makes themselves (rent) that is missing is an alert. A debit the creditor stopped collecting is a prompt to confirm a cancellation. A missing salary is an alert.
- **Obligations and habits are different things.** Variable card spending never alerts.
- **A finding must be dismissable.** Findings have stable ids and can be acknowledged; old ones move to a history view.
- **Bank type labels matter.** A profile must map every label a bank uses; unknown labels are reported at import.
- **Silent loss is the failure to design against.** Both crates keep data and report a problem whenever something does not parse.
- **Subject cards were too large** as JSON (about 8,000 characters for 18 facts). The M2 card is plain text and stays near 1,200.

## Lessons from M2
- **A tool result is repeated as fact.** The session trusts what the server prints, so the cross-check between a contract and the bank follows one rule: an equal amount is evidence for a link; an unequal amount is a claim only when the link is unambiguous. `MISMATCH` needs an equal payee name or IBAN and a single candidate subject. Everything else is worded as "differs" or "possible match".
- **Bank payee names rarely equal the letterhead.** Banks shorten and abbreviate. Reference numbers in the purpose text are what links a contract to its bookings in practice.
- **Synthetic tests pass where real data fails.** Each milestone so far needed a run on a real history outside the repository to find what the fixtures did not contain.
- **Speed is a correctness matter for a server.** Series detection was rewritten under a digest test over its full output and checked against the old code on random histories before it replaced it.
- **Search stays keyword search.** It covers sheets, index entries and bookings. An embedding index is not planned: it would put a model into the tool, and nothing so far has needed it.

## Lessons from M3
- **The session reads, europenny files.** No model and no network call sits inside the tool. Whatever model drives it, the folder must stay consistent, so every write is planned, checked and all-or-nothing.
- **Words need a standard as much as the format does.** The contradiction check only fires when two sheets use the same key. The vocabulary gives standard keys with aliases; freeform keys and types stay allowed, because a vocabulary is never complete.
- **An alias is a claim.** It silently decides which facts are compared. An alias may only mean exactly its key: no added cadence, no net or gross, no advance against total, no part against whole. When in doubt it is left out.
- **Standing terms and per-document figures are different facts.** A rate conflicts across documents; an invoice total never does. Without this every second monthly bill is a false conflict.
- **Recovery must not guess.** A write records a manifest before it moves anything, and recovery touches only what the manifest lists. The lock is held by the operating system, so a crash never blocks the next run.
- **Three review passes found what tests did not:** bytes appended during a write, a note filed as a sheet, a freeform type hiding a conflict, a stale lock after a kill.

## Lessons from the drop folder
- **A path comparison is not a safety boundary.** The first pull compared canonical paths to keep the drop folder apart from everything else; a network alias of a local folder passed, and a test run moved real files. The pull now only works in a folder that was opted in on disk with a marker and a token, that started empty, and that is not a network path, a root, a profile folder, a system folder, a sync root or a repository. It never enters subfolders, has a dry run, and holds back when a run would move more than 50 files.
- **Instructions are not a boundary either.** What an unattended session may do is decided by the server profile, which simply does not offer the tools for approving, dismissing or repairing.
- **Approval is tied to what was shown.** Bulk review and mark-read take the cut-off printed in the digest the person read, so nothing filed later is approved unseen.
