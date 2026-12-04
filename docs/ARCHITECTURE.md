# kontor: architecture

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
  _kontor/OPEN-ITEMS.md       deadlines and open items across vaults
  _kontor/kontor.toml         configuration
  _kontor/kontor.db           derived store, never committed
```

## Crates
| Crate | Milestone | Job |
|---|---|---|
| `kontor-facts` | M1 | Parse and validate fact sheets, find contradictions, list deadlines |
| `kontor-bank` | M1 | Import bank CSV through profiles, store transactions, detect recurring series, produce findings |
| `kontor-cli` | M1 | The `kontor` binary |
| `kontor-mcp` | M2 | MCP server over facts, subjects and books |
| `kontor-index` | M2 | Keyword and embedding search over fact sheets and evidence |
| `kontor-intake` | M3 | Inbox watcher, photo and PDF reading through T2, fact sheet drafting |
| `kontor-mail` | M4 | Mail connectors and the T0/T1 triage |
| `kontor-pack-de` | M4 | German pack |

## Acceptance cases
The yardstick while building: would this have helped the first user? Each case below happened and must be caught by the tool.

1. A rent paid by manual transfer was skipped for a month and nobody noticed for four weeks. `kontor bank findings` must report a missing expected payment.
2. A trial subscription at 1.00 rolled into 34.99 a month. Findings must report the amount change on a recurring series.
3. A lease application said 635.11 a month and the bank's later confirmation said 635.10. `kontor facts check` must report the conflict unless the later sheet supersedes the earlier one.
4. Notes said a contract ends on the 16th and the provider's letter says the 17th. A `document` fact must beat a `user` or `estimate` fact on the same key, and the check must say so.
5. A lease settlement claimed 15 rents were paid. The bank store must be able to answer how many bookings went to that counterparty and their sum.
6. A cancellation deadline was missed. `kontor facts deadlines` must list what is due within a window and what is overdue.

Status after M1: all six are covered by tests on synthetic data, and cases 1, 2 and 5 were confirmed on a real two-year history outside the repository. Case 2 turned out to have a different shape in reality: a trial billed by card at irregular dates (1.00 several times, then 34.99), which no schedule fits. That is why `unusual_charge` exists next to `amount_change`.

## Lessons from M1
- **Who initiates a payment decides how loud a gap is.** A transfer the person makes themselves (rent) that is missing is an alert. A debit the creditor stopped collecting is a prompt to confirm a cancellation. A missing salary is an alert.
- **Obligations and habits are different things.** Variable card spending never alerts.
- **A finding must be dismissable.** Findings have stable ids and can be acknowledged; old ones move to a history view.
- **Bank type labels matter.** A profile must map every label a bank uses; unknown labels are reported at import.
- **Silent loss is the failure to design against.** Both crates keep data and report a problem whenever something does not parse.
- **Subject cards are still too large** for the "few hundred tokens" goal. M2 needs a compact card format.
