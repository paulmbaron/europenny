# Prior art for europenny: what others do better, and what to take

Research date: 2026-12-18. Every claim about a project cites a page that was opened during this research. Repository activity, licence and latest release come from the GitHub REST API (`repos/<owner>/<name>` and `releases/latest`), queried the same day; "pushed" is the last push to any branch. Where a page could not be opened or did not say something, this is stated. Claims that rest only on search-result snippets are marked "(snippet only)".

A survey, not a specification: it records where ideas in `docs/COVERAGE.md`, `docs/STATEMENTS.md` and `docs/SESSIONS.md` come from, and which ideas were looked at and left out. Check a claim against its link before building on it.

---

## 1. Is there something that already does what we are building?

**No. Nothing found combines the four things europenny is built on, and none of the candidates is worth adopting as a base.** The four: (a) no model inside the tool; (b) a checked, all-or-nothing write of a session's draft into plain files; (c) facts with source and firmness, compared across documents of one subject; (d) a bank layer that knows how far its data reaches.

The nearest projects, each covering one slice:

- **basic-memory** comes closest in form: markdown files with YAML frontmatter, a local SQLite index kept in sync, an MCP server and a Claude Code plugin with session-start briefings. It has optional schemas: a note can be validated against one on request (`bm schema validate`), with warnings by default and errors in a strict mode (https://docs.basicmemory.com/concepts/schema-system, read 2026-12-21; an earlier version of this page wrongly said it had no schema checking). Its documentation describes no check of one note against another, and no provenance or staleness model for a fact (https://github.com/basicmachines-co/basic-memory). It is AGPL-3.0, so code reuse into an MIT project is out.
- **Letta Code MemFS** is git-backed markdown memory with frontmatter. Root files go into the system prompt every turn, and subfolders are loaded on demand through a `MEMORY.md` index (https://docs.letta.com/letta-code/memfs). It is memory the agent writes for itself, with no verification layer.
- **Graphiti/Zep** has the best model of facts that change over time and full provenance from fact to source episode, but an LLM does extraction, deduplication and contradiction detection inside the library (https://github.com/getzep/graphiti, https://arxiv.org/html/2501.13956). That is the opposite of our principle.
- **paperless-ngx / Docspell** are the best document stores (matching rules, due dates, untouched originals). They are server applications that hold metadata in their own database rather than in the person's files, and they have no fact or contradiction model (https://raw.githubusercontent.com/paperless-ngx/paperless-ngx/dev/docs/usage.md, https://docspell.org/docs/).
- **hledger / Beancount / rustledger** are the best on bank completeness and import (balance assertions, rules files, deduplication). They are double-entry bookkeeping systems, which is more ledger than a person needs for "did my rent go out". rustledger is Rust and ships an MCP server, but it is GPL-3.0 and cannot be linked into MIT europenny (https://github.com/rustledger/rustledger).

What this means for us:
- Continue. Adopting any of these would cost at least one of: no model inside, plain files in the person's folder, or the MIT licence.
- Two cheap options are worth keeping open:
  - an optional export of the booking store as an hledger or Beancount journal, so a person who wants Fava or hledger reports gets them for free;
  - keeping the CSV profile semantics close to hledger's rules so profiles are easy to explain (idea 5).
- The design docs already in the repo (`docs/PERSONA.md`, `docs/SESSIONS.md`, `docs/STATEMENTS.md`) go further than any project surveyed on three points: a session-written import profile checked by dry run, quotes as the only admissible source for a decision, and an explicit "not balance-checked" state. None of the surveyed projects does these.

---

## 2. Ideas to take, ranked

### Idea 1. Coverage as intervals between proven balance anchors, with Beancount's date semantics

- **The idea.** Store "the data is complete" as explicit balance anchors per account: a date, a balance and the statement that proves it. Then derive coverage as the intervals between two consecutive anchors whose arithmetic closes. A missing-payment finding may only be raised inside a proven interval. Outside one, the answer is "not covered", never "not found".
- **Where it comes from.**
  - Beancount's `balance` directive asserts an account's units "at the beginning of its date, so transactions on that date are not yet counted". A `pad` directive inserts a flagged `P` padding entry that makes the next assertion succeed (https://beancount.github.io/docs/beancount_language_syntax/).
  - GnuCash reconciles against a statement with three inputs: statement date, a starting balance that is "fixed from last reconciliation", and an ending balance. It is done when "Difference" reaches zero (https://code.gnucash.org/docs/C/gnucash-manual/acct-reconcile.html).
  - Commercial precedent: Dext "compares the opening and closing balances and dates of your uploaded bank statements to find periods where transaction history is missing" and raises an alert with "Add documents" or "Dismiss" (https://help.dext.com/en/articles/702328-how-to-detect-missing-bank-data-in-dext).
- **How they implement it.**
  - Beancount: a dated directive in the plain-text journal, checked after sorting.
  - GnuCash: the reconcile dialog state.
  - Dext's exact matching rules are not published.
- **What it changes in europenny.**
  - `STATEMENTS.md` already checks opening plus bookings against closing, and continuity with the previous statement. Make the result a stored object: `anchor {account, date, balance, source, semantics: start_of_day | end_of_day}`.
  - Add a derived `coverage` per account: a list of proven intervals plus gaps. Every finding and every per-payment coverage line cites the interval it stands in.
  - The bank layer's "statement of how far the data reaches" becomes a computed list instead of a sentence.
  - Fix the day semantics explicitly. A printed closing balance "as of 31.12." is end of day; Beancount's convention is start of day. Mixing them produces off-by-one gaps.
- **Cost and risk.**
  - Small: one table and one derivation.
  - Risk: banks print balances with different cut-offs (value date versus booking date). The anchor must record which date the statement uses, or false gaps appear.

### Idea 2. Split "acknowledged" into separate states, each reachable by exactly one path (GnuCash reconcile states)

- **The idea.** The review found that acknowledging a finding carried several meanings. GnuCash solves the same problem for bookings with a status field whose strongest value can only be set by the formal process, never by a click.
- **Where it comes from.** GnuCash's R field (https://code.gnucash.org/docs/C/gnucash-manual/trans-stts.html):
  - `n` "the default status when a transaction is created";
  - `c` "Cleared. Status may be assigned either manually or by an import process";
  - `y` "Yes, reconciled. This status is solely assigned by the reconciliation process";
  - `v` "Voided".
- **Two neighbours that keep "skip once" apart from "done".**
  - Actual Budget offers per schedule occurrence the separate actions post, skip, complete and delete (https://actualbudget.org/docs/schedules).
  - Docspell's due-items reminder drops items that carry a "Done" tag, and caps how far back overdue items are listed (https://docspell.org/docs/webapp/notification/).
- **What it changes in europenny.** Replace a single "acknowledged" with explicit finding states. Suggested set:
  - `seen`: the person saw it; nothing changes;
  - `explained`: a reason was given, with a quote, and the finding stays in history;
  - `resolved_by_evidence`: set only by the tool, when a booking or document closes it;
  - `not_applicable`: never again for this series;
  - `skip_once`: this occurrence only.
- Only the tool can set `resolved_by_evidence`, mirroring `y`. A finding in `seen` or `explained` stays visible to `facts check` in the JSON output.
- **Cost and risk.** Low code cost, plus a migration of existing acknowledgements to `seen`. Risk: too many states for a person to understand. The user-facing wording should collapse them to "handled" versus "open", with the precise state in JSON.

### Idea 3. Two timelines per standing fact, and a reason on every supersession (Graphiti/Zep plus Wikidata ranks)

- **The idea.** Today `supersedes` says one sheet replaces another. It does not say whether the world changed (the rent rose from 1 January) or the earlier record was wrong (the old sheet misread the rent). These need different treatment. A change keeps the old value as true history. A correction marks the old value as never having been true.
- **Where it comes from.**
  - Graphiti's `EntityEdge` has these fields (https://github.com/getzep/graphiti/blob/main/graphiti_core/edges.py):
    - `valid_at` "when the fact became true";
    - `invalid_at` "when the fact stopped being true";
    - `expired_at` "when Graphiti marked the edge as invalidated (transaction time)";
    - `created_at`;
    - `episodes`, a list of source episode ids.
  - Its code notes that "soft deadlines do not count as invalid_at".
  - The Zep paper explains why: when a contradicting edge arrives, "the existing edge's t_invalid is set to the new edge's t_valid", and old facts are kept (https://arxiv.org/html/2501.13956).
  - Zep's own explainer (dated 2026-10-29) covers changes and late-arriving facts. By its own content it does not describe how to handle a fact entered by mistake (https://www.getzep.com/blog/context-graphs-two-timelines-every-fact/).
  - Wikidata handles exactly that gap. "The deprecated rank is used for statements that are known to include errors", with a "reason for deprecated rank" (P2241). Correct historical values instead get start time and end time qualifiers and are not deprecated (https://www.wikidata.org/wiki/Help:Ranking).
- **What it changes in europenny.**
  - Add an optional `effective` date to subject-scoped facts: valid time, distinct from `doc_date`, which is close to record time.
  - Add a `reason` to `supersedes`: `changed` (old value was true until `effective`) or `corrected` (old value was wrong).
  - The subject card can then answer "what was the rent in March 2026" correctly, and a corrected value never reappears in history.
  - A finding such as an amount change in a bank series can be checked against the fact's `effective` date. A payment that rose in January is expected if a sheet says the new rent is effective from January.
- **Cost and risk.** A schema change, but additive: old sheets read as `reason: changed` with no `effective`. Risk: sessions may guess `effective` wrongly. It should be a document-level fact with its own firmness, and `unknown` must be allowed.

### Idea 4. Deduplicate bookings with counted keys, so two identical genuine bookings survive (hledger import)

- **The idea.** `STATEMENTS.md` says "the same booking from a CSV and from a PDF statement is one booking". A naive key (date, amount, counterparty) silently merges two genuine identical bookings, such as two equal card payments at the same shop on one day. hledger counts occurrences of each key instead.
- **Where it comes from.** hledger's import command (https://raw.githubusercontent.com/simonmichael/hledger/master/hledger/Hledger/Cli/Commands/Import.md):
  - with `dedup uid %id`, a `.seen.FILE` holds one line per imported record (date and key);
  - "Keys are counted: if a key appears N times in `.seen.FILE`, the first N records with that key are skipped", and any further matches are new;
  - identical records are "imported once for each occurrence, whether they arrive together or in later downloads".
- **The fallback without IDs.** A date-overlap method keeps the latest imported date plus how many records on that date were already imported. It states its own assumptions: stable file name, stable dates, stable same-date order, and newest items carrying the newest dates (https://hackage-content.haskell.org/package/hledger-1.50/src/Hledger/Cli/Commands/Import.txt).
- **Neighbours.**
  - beangulp marks rather than drops: `deduplicate` sets `__duplicate__` metadata pointing at the existing entry, within a small date window (https://raw.githubusercontent.com/beancount/beangulp/master/beangulp/importer.py).
  - rustledger's fuzzy dedup requires the same date, the same amount, and at least 50 % of the shorter text's words in the longer one. Its config doc reads "Default: 0.5" (https://docs.rs/rustledger-ops/0.16.1/src/rustledger_ops/dedup.rs.html).
- **What it changes in europenny.**
  - Use the bank's transaction ID as the key when the profile has one.
  - Otherwise use (account, booking date, amount, normalised counterparty, normalised purpose) and count multiplicity per source. A CSV giving two identical rows and a PDF giving the same two rows yields two bookings, not one and not four.
  - A cross-source match that is only fuzzy (purpose text differs) is marked as a probable duplicate with a pointer, as beangulp does, and becomes a finding. It is never merged silently.
- **Cost and risk.** Moderate: store multiplicity per source, and test the cross-source case with synthetic fixtures. Risk: a bank that changes IDs between exports causes re-imports. hledger documents this ("If the bank changes an item's id, the item is imported again"), so the profile check should show "N rows already in store" before writing.

### Idea 5. A running-balance column in a CSV is a balance assertion on every row (hledger CSV rules)

- **The idea.** Many bank CSVs carry a balance after each booking. hledger turns that column into an assertion per row. A CSV import then gets the same proof of completeness as a PDF statement, and a missing row shows up at the exact place it is missing.
- **Where it comes from.** hledger CSV rules: "`balanceN` sets a balance assertion amount (or if the posting amount is left empty, a balance assignment) on posting N". Plain `balance` means `balance1`. The `balance-type` directive picks one of `=`, `=*`, `==`, `==*` (https://hledger.org/1.19/csv.html).
- **Related rules from the same file.**
  - `newest-first` is a hint for CSVs in reverse order where same-day order matters.
  - `include` shares rules between rules files.
  - `if` tables are a compact form of conditional field assignments.
- **What it changes in europenny.**
  - Add an optional `balance` column to the TOML profile. `profile_check` then reports "running balance consistent on all N rows" or "breaks after row 214: difference 12.50".
  - Every consistent stretch becomes a set of anchors for idea 1.
  - The profile should also declare row order (oldest first or newest first). Same-day rows cannot be checked otherwise.
- **Cost and risk.** Small. Risk: some banks put a balance that reflects value date and not booking order. Rounding or pending items can break it. hledger's docs warn that generated assertions may have to be removed in such cases (snippet only, from search results on the hledger CSV manual). Treat a break as a finding with the row, not as an import refusal.

### Idea 6. Derive notice deadlines from standing facts and roll them forward, with a lead time

- **The idea.** A notice deadline (Kündigungsfrist) should not be a stored date that goes stale. It should be computed from the subject's standing facts: end of term, notice period, renewal period. When it passes without notice, it rolls to the next term. Reminders get a lead time separate from the deadline.
- **Where it comes from.**
  - Noticewatch (WordPress plugin, version 0.4.2, last modified 2026-12-01, fewer than 10 installs) computes "End of the current term minus the notice period", counting months by calendar. Its example: three months before 31 May lands on the last day of February. When the deadline passes without notice it moves the term end forward by the renewal period and records that in the contract history. It has a reminder date N days before the deadline (https://wordpress.org/plugins/noticewatch/). The page calls it open source but names no licence.
  - Docspell has a `Due date` on every item and a "Due Items Task" whose "Remind Days" selects items due before today plus N days, with a cap for overdue items (https://docspell.org/docs/, https://docspell.org/docs/webapp/notification/).
  - paperless-ngx scheduled workflow triggers can fire on a date custom field with a positive or negative day offset (https://raw.githubusercontent.com/paperless-ngx/paperless-ngx/dev/docs/usage.md).
  - Firefly III subscriptions carry `end_date` and `extension_date`, but official and client docs describe `extension_date` differently (snippet only: https://docs.firefly-iii.org/api/models/billproperties/index.md returned 403 when opened).
- **What it changes in europenny.**
  - Add vocabulary keys `term_end`, `notice_period` (with unit), `renewal_period` and `minimum_term`, scope `subject`.
  - Add a derived deadline kind, `notice`, computed by the tool rather than written into `deadlines`, with the facts it was derived from shown as its evidence.
  - Add a `lead` on deadlines (days before) for the overview window.
- **Cost and risk.**
  - Moderate: German date arithmetic for periods follows §§ 187, 188 BGB (month-end handling). For consumer contracts, notice rules after the minimum term were changed by § 309 Nr. 9 BGB. These legal points are from general knowledge and were not verified in this research. They should be checked before coding, and the pack should carry the rule, not the engine.
  - Risk: a wrong derived deadline is worse than none. Show it with its inputs and firmness, and never as `document` level unless the document states the date.

### Idea 7. Concrete, published parameters for recurring-series detection and for matching an expected payment (Actual Budget)

- **The idea.** Actual's "Find schedules" is a small, rule-based detector with explicit parameters. It is a good reference to compare our series detection against, and its matching window for expected payments is documented.
- **Where it comes from.** The source is https://raw.githubusercontent.com/actualbudget/actual/master/packages/loot-core/src/server/schedules/find-schedules.ts. It tries a fixed set of patterns:
  - weekly, every two weeks, monthly by day (skipping days above 28), monthly last day, and monthly n-th weekday;
  - for each candidate, it generates the first 3 occurrences and requires a matching transaction within plus or minus 2 days of every one;
  - the payee must be exactly equal, and the amount must be within an approximation threshold (the helper's value is not in that file);
  - a score of `1 / (dayDiff + 1)` per occurrence ranks candidates, and the best per payee wins;
  - the start date is then walked backwards by the interval until no match remains.
- **Matching an expected payment.** A schedule matches a transaction within 2 days before or after the date. An "approximate" amount allows plus or minus 7.5 % (https://actualbudget.org/docs/schedules).
- **Firefly III.** It models subscriptions with a minimum and maximum amount, "used to predict how much you should expect to spend" (https://raw.githubusercontent.com/firefly-iii/docs/main/docs/docs/explanation/financial-concepts/subscriptions.md).
- **What it changes in europenny.**
  - Store each detected series as a first-class object: pattern, tolerance, amount band (min, max), start, last seen, next expected, and the bookings that formed it.
  - Make the detection parameters visible in the JSON, so "stopped series" and "amount change" findings can state why.
  - Walking the start backwards gives the "since when" figure for the persona brief.
- **Cost and risk.** Small if the current detector already does most of this. Risk: exact payee equality fails on banks that vary the counterparty text. Normalising with explicit rules (idea 8) helps.

### Idea 8. Keep the raw bank text immutable, and turn the person's corrections into explicit, ordered rules (Actual Budget rules)

- **The idea.** When the person renames a counterparty or assigns a category, Actual stores that as an editable rule instead of hidden learning. It always keeps the original bank text in a separate field, so rules can be re-run and audited.
- **Where it comes from.** Actual's rules (https://actualbudget.org/docs/budgeting/rules/):
  - rules run in stages `pre`, `default` and `post`;
  - within a stage they are ranked from least to most specific, so "the rule that runs last will always win out";
  - "the imported payee field keeps the original bank text";
  - renaming a payee offers an automatic `pre` rule, and categorising sets or updates a default-stage rule for that payee;
  - learning can be disabled per payee.
- **What it changes in europenny.**
  - Store bookings with `raw_counterparty` and `raw_purpose` exactly as imported, never edited.
  - Add a per-person rules file (TOML or YAML, versioned in git): conditions on raw fields, actions setting the normalised counterparty or category, applied at read time or re-applied on change.
  - The session proposes a rule when the person corrects a name. The tool checks it with a dry run showing how many bookings it would touch.
  - Series detection (idea 7) then runs on normalised names.
- **Cost and risk.** Moderate. Risk: rule sprawl. Ranking by specificity and a dry-run count keep it understandable.

### Idea 9. Put provenance of the filing itself on the commit (Datomic reified transactions, PROV vocabulary)

- **The idea.** Facts already carry a firmness level and a source. The act of filing has its own provenance: which session, which tool version, which draft hash, how much of the source was read. Datomic attaches such metadata to the transaction entity rather than to every fact; its example adds `:source/confidence` to transactions and filters by it (https://docs.datomic.com/reference/filters.html).
- **Where it comes from.** W3C PROV has standard names for the relations involved (https://www.w3.org/TR/prov-o/):
  - `prov:hadPrimarySource` "cites a preceding Entity produced by some agent with direct experience and knowledge about the topic";
  - `prov:wasQuotedFrom` "cites a potentially larger Entity ... from which a new Entity was created";
  - `wasInvalidatedBy` and `invalidatedAtTime` bound an entity's existence.
- **What it changes in europenny.**
  - Every all-or-nothing write ends in a git commit whose message carries structured trailers: `Europenny-Session:`, `Europenny-Tool:`, `Europenny-Draft-Sha256:`, `Europenny-Reading-Coverage:`, `Europenny-Profile:`. `git log` then answers "what did that session file, and what had it read".
  - Map the three levels onto PROV words in the docs: `document` is primary source, `user` is quotation (with the exact quote), `estimate` is derivation with named inputs. There is no need to implement PROV.
- **Cost and risk.** Small. Risk: trailers are only as honest as the session's reading-coverage claim. The tool can verify page counts for PDFs it can count, and should mark unverifiable claims as such.

### Idea 10. Every answer that lists things states what it did not look at (claude-mem progressive disclosure, Letta lazy folders)

- **The idea.** claude-mem starts a session with a compact index of past observations and three explicit retrieval layers, with a stated token cost per layer (https://github.com/thedotmack/claude-mem):
  - `search`, "about 50-100 tokens per result";
  - `timeline`;
  - `get_observations`, "about 500-1,000 tokens per result".
- Letta MemFS puts root files into the system prompt every turn. Directories with their own `MEMORY.md` "stay out of context until needed", listed by name in the root index (https://docs.letta.com/letta-code/memfs). Letta's `/doctor` audits "placement, duplication, and system-prompt token usage" (https://docs.letta.com/letta-code/memory).
- Neither project uses this to qualify a negative answer. Taking the pattern one step further does that.
- **What it changes in europenny.**
  - Every list or search result carries a footer: what was searched (sheets, index entries, bank interval), what was out of scope (areas not indexed, stale entries, accounts without coverage), and how much more exists ("12 shown of 31; 4 index entries stale; account X not covered after 2026-10-31").
  - An empty result is then never bare.
  - Add a `doctor` check that measures the size of the always-loaded server instructions against the 1,500 character cap in `PERSONA.md`.
- **Cost and risk.** Low to moderate: each tool needs to know its own scope. This is the most direct fix for the review's "nothing found where data was missing".

### Idea 11. A periodic integrity sweep that also reports orphans (paperless-ngx sanity checker)

- **The idea.** paperless-ngx checks "Corrupted original documents by comparing their checksum against what is stored in the database", the same for archive files, plus missing originals, missing archive files, missing thumbnails and permission problems. Orphaned files in the media directory "that no document references" are warnings. Originals "are always stored unmodified", and derived PDF/A archive copies are separate. Its exporter can `--compare-checksums` (https://raw.githubusercontent.com/paperless-ngx/paperless-ngx/dev/docs/administration.md).
- **What it changes in europenny.**
  - `facts check --verify-originals` exists.
  - Add the inverse direction: files in an `akten` folder that no sheet lists as an original, and index entries whose hash no longer matches.
  - Make the sweep part of the weekly check, with its date shown in `overview` ("originals last verified 2026-12-11").
- **Cost and risk.** Small. The orphan list must never delete; it reports only, per the repo rule on file-moving code.

### Idea 12. Dated role changes as events, and document discovery by folder plus date prefix (Beancount)

- **The idea.** Beancount's `event` directive "sets the value of a named variable from that date onward". It is meant for things like location, employer or residency (https://beancount.github.io/docs/beancount_language_syntax/). With `option "documents"`, files in folders that mirror the account tree are picked up "if their names begin with a YYYY-MM-DD date" (same page).
- **What it changes in europenny.**
  - The persona's `since` and `status` per role already cover the current state.
  - An append-only role history (role, value, from date, source) answers "who was the employer in 2024" for tax questions without overwriting the persona. The persona keeps the current view.
  - The index layer can infer a document date from a `YYYY-MM-DD` file name prefix as a cheap first guess, at `estimate` level.
- **Cost and risk.** Small. Risk: the persona file's size limits. The history belongs in its own file.

### Idea 13. A review inbox for anything distilled from a transcript, and superseded items hidden but retrievable

- **The idea.** Hestia's background note-taker "proposes durable facts, which go to a review inbox rather than live memory", where the person can keep, edit or discard each one (https://github.com/thefullnacho/hestia). mcp-memory-service marks older memories that a heuristic finds contradicted as superseded. They are "hidden from default retrieval but remain available for explicit lookup" (https://github.com/doobidoo/mcp-memory-service).
- **What it changes in europenny.** `SESSIONS.md` already applies direct statements and proposes contradictions. Hestia's stricter variant (everything goes to review) could be a per-person setting for the first weeks, until the person trusts the extraction. Superseded decisions should appear in `decisions` only on request, as the design already implies.
- **Cost and risk.** Small; mostly a setting. The risk is review fatigue, which is why it should not be the default.

---

## 3. Ideas considered and not to take

| Idea | Source | Why not |
|---|---|---|
| LLM-based extraction, deduplication and contradiction detection inside the store | Graphiti (https://github.com/getzep/graphiti: an LLM does extraction and deduplication and "defaults to using OpenAI"), mem0 ("Mem0 requires an LLM to function", https://github.com/mem0ai/mem0), Cognee's LLM stages (https://github.com/topoteretes/cognee) | Needs a model inside the tool. Take the data model (idea 3), not the mechanism |
| Append-only memories with contradiction resolved at retrieval time | mem0's April 2026 algorithm: "Single-pass ADD-only extraction - one LLM call, no UPDATE/DELETE"; "Memories accumulate; nothing is overwritten" (https://github.com/mem0ai/mem0) | Moves the decision about which value is true into a ranking step at query time. That is the opposite of surfacing contradictions to the person. Our checked supersession is stronger for paperwork |
| A graph database as the store | Graphiti (Neo4j, FalkorDB and others; Graphiti 1.0 adds embedded FalkorDB Lite, https://www.getzep.com/blog/graphiti-release-announcement/) | Gives up plain files the person can read and git can version |
| ML category or account prediction | smart_importer (scikit-learn SVC trained on existing entries, https://github.com/beancount/smart_importer), paperless-ngx "Auto" matching (a neural network retrained hourly, https://raw.githubusercontent.com/paperless-ngx/paperless-ngx/dev/docs/advanced_usage.md) | A model inside the tool, and Python. The session plus explicit rules (idea 8) does the same job visibly |
| Fuzzy text matching as the main document-matching method | paperless-ngx "Fuzzy match" with partial ratio (same page) | Fine for routing documents, too loose for facts. Useful only as a hint in a session's draft |
| Permanodes and signed mutation claims | Perkeep: a permanode is "the immutable root 'anchor' of mutable Perkeep objects", changed by signed claim blobs (https://perkeep.org/doc/schema/) | Elegant provenance, but state is derived from a blob store, not readable as files. Git already gives us an append-only history |
| Building the bank layer on rustledger or Beancount as the store | https://github.com/rustledger/rustledger (GPL-3.0), Beancount (GPL-2.0 per GitHub API) | Licence clash with MIT if linked. Double-entry is more than a person needs. An optional export is enough |
| Live bank access via GoCardless Bank Account Data | Actual's bank-sync docs mark GoCardless "not accepting new accounts" (https://actualbudget.org/docs/advanced/bank-sync) | Closed to new users per that page; also a network call and a third party in the loop. Enable Banking is listed there as the European alternative and was not examined |
| FinTS via python-fints | https://github.com/raphaelm/python-fints: "maintained, but with limited capacity"; LGPL-3.0; Python | Python is excluded by the repo rules, and maintenance is thin. If FinTS ever matters, look for a Rust crate. Not researched here |
| Observer model capturing the assistant's tool activity | claude-mem: "A second agent, the observer, turns that activity into short observations" (https://github.com/thedotmack/claude-mem) | A model call, and it treats the assistant's actions as a memory source. `SESSIONS.md` rightly admits only the person's typed words |
| Agent-written free-form memory files | Letta MemFS (https://docs.letta.com/letta-code/memfs), reference MCP memory server with free-string observations, no timestamps, no source field (https://github.com/modelcontextprotocol/servers/tree/main/src/memory) | No check, no firmness, no provenance. This is the "confidence exceeds evidence" failure in its pure form |
| Inline observation and relation syntax in note bodies | basic-memory: `- [category] text #tag (context)` and `- relation [[Target]]` (https://github.com/basicmachines-co/basic-memory) | Our facts live in YAML for checking. A second syntax in the body would be a second, unchecked fact channel. AGPL as well |
| Memory "decay" and scheduled forgetting | mcp-memory-service consolidation with "controlled forgetting" (https://github.com/doobidoo/mcp-memory-service) | Paperwork must not fade. A ten-year-old contract term is still the term. Staleness is a property of an index entry, not of a fact |
| Collective or multi-user models | Docspell collectives, Monica vaults | One person's folder. Not needed for that; a project shared by two people is planned, not built |

---

## 4. Per project

Dates: "pushed" and "release" come from the GitHub API on 2026-12-18.

**Graphiti (Zep)**
- **What it is.** A temporal knowledge graph for agent memory. Apache-2.0.
- **How alive.** Pushed 2026-12-18; release v1.0.1 on 2026-12-17; Graphiti 1.0 announced 2026-12-17 (https://www.getzep.com/blog/graphiti-release-announcement/).
- **Better than us.**
  - Two timelines per fact (`valid_at`/`invalid_at` and `created_at`/`expired_at`).
  - Facts link to their source episodes, and REST results now carry the supporting episode IDs.
  - It handles out-of-order arrival.
- **We do, it does not.**
  - No model inside.
  - Plain files.
  - Firmness levels.
  - Contradictions shown to the person instead of resolved by the newest write.
  - It does not model a mistaken entry as distinct from a change, per Zep's own explainer.
- **Also from Zep.** It argues that markdown memory lacks time, provenance and reconciliation (https://www.getzep.com/blog/markdown-is-not-agent-memory/, 2026-06-23). europenny's checked YAML plus git answers most of that critique, except valid time (idea 3).

**mem0**
- **What it is.** A memory layer for agents. Apache-2.0. Pushed 2026-12-16; latest release ts-v3.3.1 on 2026-09-25.
- **Better than us.** Scale and retrieval tuning. Reports LoCoMo 92.5 and LongMemEval 94.4, "reflect[ing] Mem0's managed platform", with the evaluation harness open-sourced (https://github.com/mem0ai/mem0).
- **We do, it does not.** Provenance, contradiction surfacing, no model.

**Letta / Letta Code**
- **What it is.** An agent framework with persistent memory. Apache-2.0. letta pushed 2026-10-18, release 0.16.8 on 2026-05-14. letta-code pushed 2026-12-18, release v0.34.105 on 2026-12-18.
- **Better than us.**
  - Memory blocks are always in context without a tool call, with `label`, `description`, `value`, `limit` and `read_only` (https://docs.letta.com/guides/agents/memory-blocks).
  - MemFS is git-backed markdown with lazy subfolders.
  - "Dreaming" runs background consolidation after N steps or on compaction (https://docs.letta.com/letta-code/memory).
- **We do, it does not.** Checking, provenance, firmness.
- **Note.** Our server-instructions approach for the persona brief is the same idea as Letta's always-in-context blocks.

**Cognee**
- **What it is.** A memory and knowledge-graph engine. Apache-2.0. Pushed 2026-12-18; release v1.6.17 on 2026-12-18.
- **Better than us.** Custom ontologies. A core that runs without an LLM key using a local GLiNER model for graph extraction (https://github.com/topoteretes/cognee).
- **We do, it does not.** Its README describes no temporal handling, provenance or contradiction mechanism.

**LangMem**
- **What it is.** Memory utilities for LangGraph. MIT. Pushed 2026-12-14; no GitHub release.
- **Better than us.** A clear conceptual split (https://langchain-ai.github.io/langmem/concepts/conceptual_guide/):
  - semantic, episodic and procedural memory;
  - "collections" versus "profiles", where a profile is "a single document representing current state";
  - hot-path versus background writing.
- **Note.** europenny's sheets are a collection and the persona is a profile, which matches LangMem's advice.
- **We do, it does not.** A concrete reconciliation logic. LangMem only says collections must delete, invalidate or consolidate.

**Reference MCP memory server**
- **What it is.** Part of modelcontextprotocol/servers. Licence "NOASSERTION" per the GitHub API. Pushed 2026-12-18; release v2.9.0.
- **Better than us.** Nothing in this area. It has atomic writes with a lock file.
- **We do, it does not.** Time, provenance and contradiction, none of which it has (https://github.com/modelcontextprotocol/servers/tree/main/src/memory).

**basic-memory**
- **What it is.** Markdown and SQLite knowledge base over MCP. AGPL-3.0. Pushed 2026-12-18; release v1.1.0 on 2026-12-06.
- **Better than us.** Polished editor integration. A `doctor` command for file-to-database consistency. A Claude Code plugin with session-start briefings (https://github.com/basicmachines-co/basic-memory).
- **We do, it does not.** Schema checks, firmness, contradiction, staleness, bank data.

**claude-mem**
- **What it is.** A Claude Code session-memory plugin. Apache-2.0. Pushed 2026-12-18; release v17.13.0 on 2026-12-16; about 123k stars.
- **Better than us.**
  - Hooks on every lifecycle event.
  - Progressive disclosure with stated token costs.
  - `<private>` blocks stripped before storage.
  - SQLite with FTS5 (https://github.com/thedotmack/claude-mem).
- **Weaker on privacy.** Anonymous telemetry is on by default.
- **We do, it does not.** No model, and only the person's own words as a source.

**mcp-memory-service**
- **What it is.** An MCP memory server with Claude Code and Codex hooks. Apache-2.0. Pushed 2026-12-18; release v13.5.0 on 2026-12-18.
- **Better than us.** Superseded items hidden but retrievable. A `contradicts` edge type. A `memory_harvest` tool that extracts decisions from transcripts (https://github.com/doobidoo/mcp-memory-service).
- **We do, it does not.** Its contradiction detection is "heuristic"; ours is a check against structured facts.

**Other Claude Code transcript-extraction projects (snippet only, not opened)**
- Somtum (Haiku at SessionEnd and PreCompact), longhand, recall (Ollama), session-indexer (re-mines transcripts on disk).
- All of them call a model, as far as the snippets say.
- session-indexer's idea of re-mining transcripts already on disk is the same as our `session sweep`.

**Obsidian MCP servers (snippet only)**
- cyanheads/obsidian-mcp-server (Apache-2.0, frontmatter editing via Obsidian's Local REST API plugin), markuspfundstein/mcp-obsidian, and the Local REST API plugin's own MCP endpoint.
- These are access layers to a vault with no checking layer. Not opened; nothing to take.

**paperless-ngx**
- **What it is.** Self-hosted document management. GPL-3.0. Pushed 2026-12-18; release v3.6.2 on 2026-12-17; 49k stars.
- **Better than us.**
  - Matching rules: Any, All, Exact, Regex, Fuzzy, Auto.
  - Workflows with scheduled date-offset triggers.
  - An audit log.
  - Untouched originals plus derived archives.
  - A checksum sanity checker.
  - Mail rules for intake.
  - Duplicates kept and flagged by default (usage.md, advanced_usage.md, administration.md, all linked above).
- **We do, it does not.** Facts with firmness, cross-document contradiction, bank cross-check. Its docs describe no deadline or reminder feature beyond scheduled workflow triggers.

**Docspell**
- **What it is.** Document management. AGPL-3.0. Pushed 2026-12-12; release v0.44.0 on 2026-12-12.
- **Better than us.**
  - A first-class `Due date` per item, with periodic due-item reminders over mail, Matrix, Gotify or HTTP.
  - A "concerning" field for the person or equipment a document is about.
  - "Direction" (incoming or outgoing).
  - It proposes candidates for correspondent, dates and due dates from the text and sets the most likely one (https://docspell.org/docs/).
- **We do, it does not.** The same as for paperless-ngx.

**Papermerge**
- **What it is.** Document management with versions, document types and custom fields. Apache-2.0. Pushed 2026-11-24; latest release 3.5.3 on 2025-08-18 (https://github.com/papermerge/papermerge-core).
- **Comparison.** Nothing beyond paperless-ngx for us.

**Mayan EDMS**
- **What it is.** Document management with workflows as state machines, "automatic state expiration", metadata types per document type, versions ("Nothing is lost"), duplicate scanning and signature verification (https://docs.mayan-edms.com/chapters/features.html).
- **Not verified.** Licence and activity were not checked; it is not on GitHub under a name queried here.
- **Worth noting.** State expiration is a deadline mechanism, but nothing to take beyond idea 6.

**Teedy**
- **What it is.** Lightweight document management with versioning, workflows, audit log, Dublin Core metadata and AES storage encryption. GPL-2.0. Pushed 2026-11-23; release v1.12 on 2026-11-23 (https://github.com/sismics/docs).
- **Not opened.** The docs site returned 503.

**hledger**
- **What it is.** Plain-text accounting. GPL-3.0. Pushed 2026-12-17; release 2.0 on 2026-12-02.
- **Better than us.**
  - CSV rules files with `if` tables and `include`.
  - Running-balance assertions from CSV.
  - Import with two documented dedup modes (counted keys in `.seen`, date-overlap in `.latest`) and stated assumptions.
  - `--catchup`.
  - Periodic transaction rules (`~ monthly`) and `--forecast` for expected payments (snippet only: https://hledger.org/budgeting-and-forecasting.html was not opened).
- **We do, it does not.** Documents, facts, findings phrased for a person.

**Beancount, Fava, beangulp, smart_importer**
- **Licence and activity.**
  - Beancount: GPL-2.0, pushed 2026-12-04, no GitHub release.
  - Fava: MIT, pushed 2026-12-13.
  - beangulp: GPL-2.0, pushed 2026-10-18.
  - smart_importer: MIT, pushed 2026-07-26, release v1.2 on 2025-10-17.
- **Better than us.**
  - Balance assertions with precise day semantics, and `pad`.
  - `document` and `note` directives.
  - `event` for dated variables.
  - The importer protocol `identify` / `account` / `date` / `filename` / `extract` / `deduplicate`, which marks duplicates rather than dropping them.
- **Not established here.** Fava's import and document features; the README page did not describe them.

**rustledger**
- **What it is.** A Rust reimplementation of Beancount. GPL-3.0. Pushed 2026-12-18; release v0.25.0 on 2026-12-06.
- **Better than us.**
  - CSV and OFX import with "duplicate detection, categorization, and balance reconciliation".
  - Sandboxed WASM importers.
  - An MCP server (https://github.com/rustledger/rustledger).
  - Its fuzzy dedup is readable Rust (idea 4).
- **The catch.** The closest technical neighbour for the bank layer, and the licence blocks reuse.

**ledger-cli**
- Licence "NOASSERTION" per the API. Pushed 2026-12-02; release v3.4.1 on 2025-10-26.
- Not researched beyond activity; hledger covers the same ground better documented.

**Firefly III**
- **What it is.** Self-hosted finance manager. AGPL-3.0. Pushed 2026-12-18; release v6.7.21 on 2026-12-17.
- **Better than us.** Subscriptions with min and max amount and repeat frequency (docs via GitHub raw, linked in idea 7).
- **Not opened.** The official docs site returned 403. Details of `extension_date` are unverified and contradictory across sources.

**Actual Budget**
- **What it is.** A local-first budgeting app. MIT. Pushed 2026-12-18; release v26.12.0 on 2026-12-01.
- **Better than us.**
  - Schedule discovery (an open, readable algorithm).
  - Schedule matching tolerances.
  - Staged, ranked rules learned from user corrections with the raw payee kept.
  - Import dedup by file ID, then fuzzy "around the same date, with the same amount, and with a similar payee", always favouring the imported over the manual entry (https://actualbudget.org/docs/transactions/importing).
- **We do, it does not.** Documents and facts.

**GnuCash**
- **What it is.** Desktop double-entry accounting. Licence "NOASSERTION" per the API. Pushed 2026-12-16; release 5.17 on 2026-09-27.
- **Better than us.** The reconcile states `n`/`c`/`y`/`v`, with `y` only through the reconcile process (idea 2).

**ofxtools**
- OFX parsing library. Licence "NOASSERTION" per the API. Pushed 2026-12-07; release 1.2.0 on 2026-12-04.
- Not researched further; Python.

**python-fints**
- LGPL-3.0. Pushed 2026-10-09; "maintained, but with limited capacity" (https://github.com/raphaelm/python-fints).

**aqbanking**
- Not researched (no page opened).

**HPI (karlicoss)**
- **What it is.** A Python package giving uniform access to one's personal data exports, read only from the filesystem, deliberately without a central database. MIT. Pushed 2026-12-11; release v0.9.20261116 on 2026-11-16 (https://github.com/karlicoss/HPI).
- **Not verified.** Its error-handling design (errors returned as values) could not be checked: `my/core/error.py` returned 404 at the path tried, and the README does not mention it.

**Dogsheep (dogsheep-beta)**
- **What it is.** A unified search index across several SQLite databases, configured by a YAML file of SQL queries per type, with display templates. Apache-2.0. Pushed and released 0.11.1 on 2026-12-01 (https://github.com/dogsheep/dogsheep-beta).
- **Comparison.** A clean example of an index defined declaratively over sources, similar in spirit to our index layer. Nothing more to take.

**Khoj**
- **What it is.** "Your AI second brain", self-hostable, answers from documents with any local or online LLM, scheduled automations. AGPL-3.0. Pushed 2026-12-18; latest release 2.0.0-beta.28 on 2026-03-26 (https://github.com/khoj-ai/khoj).
- **Comparison.** A model inside; no fact model. Nothing to take.

**Monica**
- **What it is.** A personal CRM with vaults, contacts, life events and reminders. AGPL-3.0. Pushed 2026-12-18; last release v4.1.2 on 2024-05-04, so active development without recent releases (https://github.com/monicahq/monica).
- **Comparison.** "Life events ... appear both in the journal and in the history of every person involved" is a nice pattern for multi-role events, but not needed.

**Perkeep**
- **What it is.** A personal storage system with permanodes and signed claims. Apache-2.0. Pushed 2026-11-16; release v0.12 on 2025-11-11.
- **Comparison.** See "not to take".

**Solid**
- Not researched (no page opened).

**Hestia**
- **What it is.** A local household records assistant: SQLite entities plus event log, markdown soft facts, and a review inbox for proposed facts. AGPL-3.0. Pushed 2026-12-11; 9 stars (https://github.com/thefullnacho/hestia).
- **Comparison.** Small, but the review-inbox pattern is right.

**homeclaw**
- **What it is.** A household assistant with per-person markdown memory topics and reminders. The README says MIT; the GitHub API reports no detected licence. Pushed 2026-06-10 (https://github.com/Jayphen/homeclaw).
- **Comparison.** No contract or deadline model.

**Noticewatch**
- **What it is.** A WordPress contract register with derived notice deadlines and roll-forward (idea 6). Version 0.4.2, modified 2026-12-01, fewer than 10 installs. Licence not named on the page.

**Expected-document trackers**
- No open-source project was found that models "papers a person in a role normally holds" or detects an expected document that has not arrived.
- A request for exactly this exists in the GNOME Paperwork tracker ("Tracker for all the documents to get regularly", https://gitlab.gnome.org/World/OpenPaperwork/paperwork/issues/622). It returned 406 when opened, so it is known only from the search result title.
- The persona's expectation model in `docs/PERSONA.md` appears to be new ground.

---

## 5. Our weakest point: confidence exceeding evidence, completeness, negative answers

The straight answer: **among the memory and document projects, none does this well, and most do worse than europenny already does.**

- **The memory projects.**
  - The reference MCP memory server stores free strings with no time or source.
  - mem0 accumulates and ranks.
  - Graphiti tracks validity, but has no notion of "how much of the source was read" and no completeness claim.
  - None of the memory READMEs opened describes a negative answer that states its scope.
- **The document managers.** They track whether files are intact (paperless-ngx checksums), but not whether the collection is complete.

The money tools are where completeness is taken seriously, and they offer three transferable mechanisms:

1. **Proof by arithmetic, at a stated instant.** Beancount balance assertions (start of day) and GnuCash reconciliation (statement date, starting balance carried from the last reconciliation, Difference must be zero). "Complete up to D" is a checked claim, not a sentence. This is idea 1, plus idea 5 for CSVs with a running balance.
2. **A status that only the proving process can set.** GnuCash `y` "is solely assigned by the reconciliation process". This is idea 2, and it directly answers the review's point that acknowledgement carried several meanings.
3. **Stated assumptions next to the mechanism.** hledger's import docs list exactly when its overlap detection works and when it fails (stable file names, dates and order), and offer `--dry-run` and `--catchup` for the failure case. europenny should state, per account and per finding type, the assumptions under which "no missing payment" is true.

What none of them does, and what europenny should do on its own:

- **Scoped negatives.** "Not found in sheets of subject X; index covers 84 % of the folder, 3 entries stale; bank data for account Y proven only to 2026-10-31" (idea 10).
- **Distinguish four answers.** "Not found" (searched with full coverage), "not covered" (no data for that period or area), "not read" (source exists, the reading coverage says the relevant part was not read), and "unknown" (stored as `unknown`). The reading-coverage work already planned is the input for "not read".
- **Coverage per expected payment.** For each series, the next expected date and whether a proven interval covers it, so "missing" is only said when the interval is proven.

Evaluation literature confirms the gap is real and common. Penalty-aware RAG evaluation found answer accuracy clustered at 97 to 98 % across systems, while "canary violation rates differ roughly sixfold, from 16.7% to 98.1%". Systems differ mainly in whether they answer when they should not (https://arxiv.org/abs/2608.26385). That paper measures false positives (answering when the answer is absent). The mirror image, false "nothing found", is not covered by any benchmark found; section 6 proposes how to measure it.

---

## 6. Evaluation methods for the four-configuration comparison

The four configurations to compare: (1) file search only; (2) plus bank and checked facts; (3) plus index; (4) plus persona.

### What the existing benchmarks offer, and their limits

- **LongMemEval** (MIT, ICLR 2025): 500 questions over five abilities: information extraction, multi-session reasoning, knowledge updates, temporal reasoning and abstention. Abstention questions are marked by a `_abs` suffix, and evaluation uses a GPT-4o judge (https://github.com/xiaowu0162/LongMemEval). Its categories are the right template for ours. Its content (chat histories) is not.
- **LoCoMo**: long conversations of about 300 turns, F1 scoring (https://snap-research.github.io/locomo/). Do not use as a yardstick:
  - an audit reports 6.4 % of the answer key wrong (99 of 1,540);
  - the gpt-4o-mini judge accepted 62.81 % of deliberately wrong but topically similar answers (https://dev.to/penfieldlabs/we-audited-locomo-64-of-the-answer-key-is-wrong-and-the-judge-accepts-up-to-63-of-intentionally-33lg; the auditor builds a competing product);
  - a second write-up shows the standard harness excludes the 446 adversarial questions and instructs the model to "COMMIT AND ANSWER", so it "is structurally incapable" of measuring abstention (https://dev.to/gde03/the-ai-memory-benchmark-everyone-quotes-forbids-saying-i-dont-know-o1n).
- **ConvoMem**: 75,336 questions including 18,323 on changing facts and 14,910 on abstention. It finds full-context approaches at 70 to 82 % beat a RAG memory (Mem0, 30 to 45 %) on histories under about 150 conversations (https://arxiv.org/html/2511.10523v1).
  - It also cites a result that simple filesystem operations reached 74 % on LoCoMo, from a Letta post dated 2025-08-12. The Letta post itself returned 403, so this rests on ConvoMem's citation and search snippets.
  - Relevance for us: **configuration 1 (file search only) may be a strong baseline**, and the comparison must be designed so that it can win.
- **MemoryAgentBench** (ICLR 2026, MIT): competencies Accurate Retrieval, Test-Time Learning, Long-Range Understanding and Selective Forgetting. Its FactConsolidation task sets later facts against earlier ones. All methods reached at most 7 % on multi-hop conflict questions (https://arxiv.org/html/2507.05257v3). This shows contradiction handling is where memory systems fail.
- **UAEval4RAG**: unanswerable-query taxonomy with "unanswered ratio" and "acceptable ratio" (https://arxiv.org/abs/2412.12300).
- **Penalty-aware scoring**: +1 correct, 0 abstain, -4 wrong, plus "knowledge-gap canaries" whose answers are verifiably absent from the knowledge base (https://arxiv.org/abs/2608.26385).
- **Discrimination score**: "adversarial-abstain minus false-abstain", which "cannot be gamed by refusing everything or nothing" (https://dev.to/gde03/the-ai-memory-benchmark-everyone-quotes-forbids-saying-i-dont-know-o1n; blog post, year not stated on the page).

### Proposed method

1. **Corpus.** One synthetic person (per repo rules, no real data):
   - about 150 to 300 documents across 8 to 12 roles;
   - two bank accounts with 18 to 24 months of bookings;
   - deliberate imperfections: a gap month without a statement, a PDF-only account, one superseded contract term, one corrected (mistaken) earlier value, two genuine identical bookings on one day, a document read only partly, stale index entries, and 20 or so chat transcripts containing decisions.
   - Ground truth is generated with the corpus, not written afterwards.
2. **Question set.** LongMemEval-style categories plus ours. Every answer should be checkable without an LLM judge: an amount, a date, yes/no, a list of IDs, or an explicit "cannot tell, because X".
   - extraction ("what is the notice period of the car lease");
   - multi-document ("total insurance premiums in 2026");
   - knowledge update ("current rent"; "rent in March 2026");
   - correction ("the value on the first sheet was wrong; what is right");
   - completeness ("did every rent payment arrive in 2026"), where the right answer for the gap month is "not covered", not "yes" or "no";
   - **present negatives**: questions whose answer exists but is hard to find (in a partly-read document, in an unindexed folder, in a PDF-only account). These measure false "nothing found";
   - **absent canaries**: questions whose answer verifiably does not exist (a policy the person never had). These measure fabrication;
   - decisions ("did I decide what to do about the landline"), answered only from transcripts;
   - proactivity: with the persona, does the assistant raise the one relevant open paper in its area and stay silent in others.
3. **Scoring.**
   - Report accuracy, the penalty-aware score (+1 / 0 / -4), and the discrimination score separately for absent canaries and present negatives:
     - false-negative rate: answered "nothing" when the answer exists;
     - fabrication rate: answered when it does not exist.
   - Add a **scope honesty** score: when the system says "not found" or "not covered", is the stated scope true?
   - Report tokens and tool calls per answer, because configuration 4's value includes answers obtained without a call.
4. **Design.**
   - Same model, same questions, same prompts across the four configurations; only the tools differ.
   - Paired comparison per question (McNemar's test on correct or incorrect) between adjacent configurations, so each layer's contribution is measured on the same items.
   - At least 3 runs per configuration with the spread reported. The LoCoMo critique's recommendation to "fully disclose ... judge model and prompt, number of runs, and standard deviation" applies.
   - With roughly 40 to 60 questions per category, paired tests detect differences of about 15 to 20 points. Smaller per-category samples were the criticism of LoCoMo and LongMemEval.
   - Where a judge is unavoidable (free-text explanations), validate it adversarially first: feed it deliberately wrong but plausible answers and require a rejection rate above an agreed bar before trusting it.
5. **Guard against flattering ourselves.**
   - Include questions where file search alone is the right tool (verbatim wording of a letter), so configuration 1 can win somewhere.
   - Freeze the question set before running configurations 2 to 4.
   - Count "cannot tell, because the data for October is not covered" as correct only when it is true.

---

## Not verified in this research

- Letta's filesystem LoCoMo result (page 403; known via ConvoMem's citation and search snippets).
- Firefly III official docs (403); `extension_date` semantics conflict across sources.
- Whether GoCardless closed signups, beyond Actual's statement "not accepting new accounts".
- HPI's errors-as-values design.
- Teedy docs (503).
- Mayan licence and activity.
- aqbanking and Solid (not opened).
- The hledger note that CSV-generated assertions may need removing on rounding mismatches (snippet only).
- hledger forecasting details (snippet only).
- Beangulp's effective dedup window: the docstring says 5 days, the code passes 2.
- German legal rules for notice periods (§§ 187, 188, § 309 Nr. 9 BGB) are from general knowledge, not checked here.
