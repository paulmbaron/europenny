# moneypenny: architecture

## What it is
A local-first personal advisor backend. It reads a person's paperwork once (mail, letters photographed on a phone, PDFs, bank exports), turns it into checked facts with a known source, and serves those facts to an AI session over MCP. The session then acts as secretary and advisor: it knows the contracts, the deadlines and the money, and it answers from facts instead of from raw documents.

The first user is one person in Germany. The design keeps the plumbing general and puts country knowledge into packs.

## Principles
1. **Contribution must cost nothing.** A photo sent from the phone or a granted mailbox is the whole effort. Nobody learns a schema.
2. **Facts carry their source.** Every fact names its evidence and a level: `document` (read from the document), `user` (stated by the person), `estimate` (calculated or inferred). A higher level beats a lower one.
3. **Contradictions are surfaced, never accumulated.** Two documents that disagree stop the intake until one supersedes the other or the person decides.
4. **The bank is ground truth for money.** Extracted amounts are cross-checked against bookings. A fact that matches a booking is trusted more.
5. **Cheap work goes to cheap tiers.** Rules first, a small model to classify, a mid model to extract, a strong model only to advise.
6. **Tight context.** The advising session pulls a subject card of a few hundred tokens, not documents.
7. **Local-first, private by default.** Data stays in the person's own folder. This repository never holds personal data.

## Layers
| Layer | Holds | Notes |
|---|---|---|
| Sources | Connectors: inbox folder (photos, PDFs), bank CSV profiles, mail (IMAP, Microsoft Graph, Gmail) | Photo intake is first-class: in Germany much of the paperwork arrives on paper |
| Evidence | One immutable record per source item: content hash, kind, origin, date, pointer to the original | Originals are never modified |
| Facts | `subject.key = value` with unit, level and evidence pointer | Stored as fact sheets: markdown with YAML frontmatter, one per document, reviewable in git |
| Persona | The person's roles (tenant, employee, car lessee, ...), the subjects under each role and the papers a person in that role normally holds, each with a state | The frame a session starts from; it stores no facts of its own. See `docs/PERSONA.md` |
| Index | One entry per file or folder that is not a fact sheet: what it is, its subjects, the facts and deadlines it states, bound to the file by a hash | The first place a session asks; see `docs/INDEX.md`. Checked facts beat indexed ones |
| Subjects | A relationship or affair: employer, lease, insurance policy, subscription, utility, bank account, tax year | The subject card is what the session reads |
| Books | Normalized bank transactions, recurring series, findings; Beancount export for rustledger | Derived store in SQLite |
| Access | CLI and an MCP server | Tools: list subjects, get subject card, search evidence, deadlines, open items, transactions |
| Packs | Country knowledge: document types, deadline rules, tax categories | German pack first |

## Pipeline tiers
| Tier | Who | Job |
|---|---|---|
| T0 | Rules, no model | Drop newsletters and noise by sender and headers; match counterparties known from bank bookings |
| T1 | Cheapest model | Classify what remains: relevant or not, document type, subject |
| T2 | Mid model | Extract facts and deadlines into a fact sheet, with evidence pointers; read photos |
| T3 | Strong model, the advising session | Advice, judgement, conversation |

The model provider sits behind a trait. The person brings their own key.

## Bootstrap order
1. Bank export first. Recurring bookings give the list of counterparties with exact amounts.
2. Mail second, searched per counterparty. Mail adds what never shows as a payment: employment status, cancellations, deadlines.
3. Paper as it arrives, by photo.

## Data folder layout (defaults, configurable)
```
<data>/
  eingang/                    inbox for photos, PDFs, saved mails
  <vault>/akten/<id>.md       fact sheets, originals next to them or referenced
  _moneypenny/OPEN-ITEMS.md       deadlines and open items across vaults
  _moneypenny/index/<path>.md     index entries, one per file or folder outside the sheets folders
  _moneypenny/moneypenny.toml         configuration
  _moneypenny/moneypenny.db           derived store, never committed
```

## Crates
| Crate | Milestone | Job |
|---|---|---|
| `moneypenny-facts` | M1 | Parse and validate fact sheets, find contradictions, list deadlines |
| `moneypenny-bank` | M1 | Import bank CSV through profiles, store transactions, detect recurring series, produce findings |
| `moneypenny-cli` | M1 | The `moneypenny` binary |
| `moneypenny-mcp` | M2 | MCP server over facts, subjects and books |
| `moneypenny-index` | later | Embedding index over document bodies and mail, next to the keyword search in `moneypenny-mcp`. Not the index of `docs/INDEX.md`, which lives in `moneypenny-facts` and `moneypenny-intake` and needs no model |
| `moneypenny-intake` | M3 | Inbox listing, subject suggestion, draft check, all-or-nothing filing with hashes, review, recovery. The reading model is the session; a provider trait for unattended runs comes later |
| `moneypenny-mail` | M4 | Mail connectors and the T0/T1 triage |
| `moneypenny-pack-de` | M4 | German pack |

## Acceptance cases
The yardstick while building: would this have helped the first user? Each case below happened and must be caught by the tool.

1. A rent paid by manual transfer was skipped for a month and nobody noticed for four weeks. `moneypenny bank findings` must report a missing expected payment.
2. A trial subscription at 1.00 rolled into 34.99 a month. Findings must report the amount change on a recurring series.
3. A lease application said 635.11 a month and the bank's later confirmation said 635.10. `moneypenny facts check` must report the conflict unless the later sheet supersedes the earlier one.
4. Notes said a contract ends on the 16th and the provider's letter says the 17th. A `document` fact must beat a `user` or `estimate` fact on the same key, and the check must say so.
5. A lease settlement claimed 15 rents were paid. The bank store must be able to answer how many bookings went to that counterparty and their sum.
6. A cancellation deadline was missed. `moneypenny facts deadlines` must list what is due within a window and what is overdue.
7. Eight everyday questions were answered once with the tools and once with plain file search, and file search won on coverage: 3 sheets against about 600 files, one deadline found where the files held twelve. With the index built, each question must be answerable from the tools alone, opening a file only where a tool pointed to it. Details in `docs/INDEX.md`.
8. A session told the person that no lease was on file and advised on a dispute with the landlord from memory. The lease lay as two photos in an old folder outside the data folder. Starting from the role "tenant", the lease is an expected paper: the hunt finds it, or the person is asked once and the answer is recorded. Details in `docs/PERSONA.md`.

Status after M1: all six are covered by tests on synthetic data, and cases 1, 2 and 5 were confirmed on a real two-year history outside the repository. Case 2 turned out to have a different shape in reality: a trial billed by card at irregular dates (1.00 several times, then 34.99), which no schedule fits. That is why `unusual_charge` exists next to `amount_change`.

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
- **Search stays keyword-only until there is unstructured text to search.** Embeddings arrive with document bodies and mail.

## Lessons from M3
- **The session reads, moneypenny files.** No model and no network call sits inside the tool. Whatever model drives it, the folder must stay consistent, so every write is planned, checked and all-or-nothing.
- **Words need a standard as much as the format does.** The contradiction check only fires when two sheets use the same key. The vocabulary gives standard keys with aliases; freeform keys and types stay allowed, because a vocabulary is never complete.
- **An alias is a claim.** It silently decides which facts are compared. An alias may only mean exactly its key: no added cadence, no net or gross, no advance against total, no part against whole. When in doubt it is left out.
- **Standing terms and per-document figures are different facts.** A rate conflicts across documents; an invoice total never does. Without this every second monthly bill is a false conflict.
- **Recovery must not guess.** A write records a manifest before it moves anything, and recovery touches only what the manifest lists. The lock is held by the operating system, so a crash never blocks the next run.
- **Three review passes found what tests did not:** bytes appended during a write, a note filed as a sheet, a freeform type hiding a conflict, a stale lock after a kill.

## Lessons from the drop folder
- **A path comparison is not a safety boundary.** The first pull compared canonical paths to keep the drop folder apart from everything else; a network alias of a local folder passed, and a test run moved real files. The pull now only works in a folder that was opted in on disk with a marker and a token, that started empty, and that is not a network path, a root, a profile folder, a system folder, a sync root or a repository. It never enters subfolders, has a dry run, and holds back when a run would move more than 50 files.
- **Instructions are not a boundary either.** What an unattended session may do is decided by the server profile, which simply does not offer the tools for approving, dismissing or repairing.
- **Approval is tied to what was shown.** Bulk review and mark-read take the cut-off printed in the digest the person read, so nothing filed later is approved unseen.
