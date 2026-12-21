# The persona: roles first

Status: design only, 2026-12-18. None of it is built: there is no `persona` file format, no persona tool or command, and the packs (`crates/europenny-facts/packs/`) hold vocabulary, not roles. What exists underneath is the index (`docs/INDEX.md`), the fact sheets, the bank series and, for decisions and projects, the session records (`docs/SESSIONS.md`). Installation is the plugin of `docs/SETUP.md`; there is no `setup` command. Milestones P1 and P2 at the end. The section "The page" below is a newer direction (2026-12-21, draft for the maintainer) and changes parts of this design.

## The page (direction of 2026-12-21, draft, not built)
**What use showed.** Notes that sessions keep by hand grow and contradict each other: every session appends, nothing retires a line. One page with the person's current facts, goals and decisions helps every chat, but nobody keeps such a page current by hand. So the page is produced through the tool, and it is only the top of three layers.

| Layer | Holds | A session sees it |
|---|---|---|
| The page | Who the person is now: roles, what they are working towards, the decisions that guide advice, active projects. A few lines per area, no amounts | In every chat, from the start |
| The area view | One area in full: its current decisions with their history, the cards of its subjects, its deadlines, findings and follow-ups | When the chat turns to that area |
| The evidence | Sheets, originals, index entries, bookings, the person's typed words, everything superseded | When a session checks or quotes |

**A model writes, the tool checks.** Choosing what matters and saying it in few words needs judgment, so a session writes the page, and the maintainer's rule is that it is the most capable model available. The tool still makes no model call (vision, principle 3). It takes the page the way it takes a fact sheet: as a draft that is checked.
- Every line names what it rests on: the id of a current decision, a fact of a subject, a project, a role. A line that names nothing, or something superseded, rejected or unknown, is refused, and the draft with it.
- The tool records which session and which model wrote the page and shows both on it. The configuration may name the models allowed to write it; a page from another model is kept as a proposal and not shown.
- After that the tool keeps the page honest without a model. When a record behind a line is superseded, or its project is done, the line is dropped or marked as behind, and the page says how many lines are behind. A rewrite is asked for only then.
- The page obeys the rules of the start brief: bounded in size, no amounts, no deadlines, no findings, no follow-ups. Those stay in the area view.

**Digging deeper.** Each line carries its handle (area, topic, subject key), so a session asks for the area view or the record behind a line in one call. For a client without the connector the tool also writes the page and one view per area as plain files inside the data folder, generated, never edited by hand.

**Working material.** Analyses, notes and drafts are indexed, not condensed. When a project is marked done, its material leaves the page and default search and stays retrievable.

**What this changes below.** Roles stay the frame, and expected papers stay as designed. The `brief` of the persona file becomes the page. The `decisions` and `unknown` blocks are not stored in a persona file: decisions live in the session records (`docs/SESSIONS.md`), with the person's words, and the page points to them.

**Open.** Which model identifiers count as allowed and who updates that list; whether an unattended run may write the page or only propose it; the size bounds; whether the area view is one tool or the existing ones behind one name.

## Why
The most useful tool can be traced to simple basics about the person. Someone who rents has a lease and a rent that leaves the account every month; someone who works has an employer, a contract and a payslip. A good personal assistant starts there and lets everything else hang off it.

Expectations exist so that
1. agents know what to look for during onboarding,
2. a new chat has a top-level idea of the person without hunting through clues,
3. expectations flow through the conversation naturally, the way a person's assistant would bring something up.

The idea was tried by hand on a real person's files, outside the repository, before anything was built: readers wrote role sheets from the folders and bank bookings, and another condensed them into one page. Two results decided the design:
- A paper an earlier session had called missing was found within minutes once a reader started from the role it belongs to and went looking for it, in a place outside the data folder. Starting from the role finds what a search over the documents on file misses.
- The page that worked had a fixed shape: a brief, a table of roles, and per role the standing terms, the rhythm, the expected papers each with a state, and at most two things worth raising. That shape is the schema below.

## What the persona is, and is not
The persona is a frame, not a store of facts. It says which roles the person has, which subjects belong to each role, which papers a person in that role normally holds and what is known about each of them. Terms, amounts, dates and deadlines are never written into it: they are read from the fact sheets, the index entries and the bank at the moment a tool answers. Checked beats indexed; the persona states nothing of its own.

Two things are stored in it because they exist nowhere else: the state of each expectation, and the decisions and open questions that belong to the person and not to one document.

## The file
`_europenny/persona.md`, markdown with YAML frontmatter, written through a check like every other file.

```yaml
person:
  name: Anna Beispiel
  born: 1990-04-02          # optional
  country: DE               # selects the pack
  place: Musterstadt        # optional
brief: >                    # at most 900 characters: who the person is and what carries their life now
  Anna rents a flat in Musterstadt and works at Musterwerk AG since 2024. ...
roles:
  - role: tenant            # a pack role or any other word
    label: Flat, Lindenstr. 5
    counterparty: Vermietung Lindenhof GbR
    since: 2021-09-15       # optional
    status: active          # active, ended, planned, dormant
    area: wohnen            # the vault, or a named area outside the vaults; follow-ups are shown only there
    subjects: [lease-lindenhof]          # subject keys of sheets and entries
    open_first: wohnen/LEDGER.md         # the one file to read for this role, optional
    expectations:
      - paper: mietvertrag               # a pack paper key or free text
        state: partly                    # on_file, partly, open, asked, not_applicable, declined
        file: wohnen/akten/2021-09-15-lindenhof-mietvertrag.md   # sheet, entry or path, when there is one
        asked: 2026-11-20                # when the person was last asked
        note: hands over the original when found
decisions:                  # made by the person; a session does not reopen them
  - what: Keeps the landline contract until the move
    date: 2026-11-02
    source: finanzen/BUDGET.md
handling:                   # pointers to where the person's rules live, never copies
  - rule: answers in short lines with the source named
    where: standing instructions
unknown:                    # questions worth asking once, at a fitting moment
  - question: When is the next rent step?
    role: tenant
    asked:                  # date, once asked
    answer:                 # short, once answered; a longer answer goes into the file where it belongs
```

Limits: at most 30 roles, 12 expectations per role, 40 decisions, 30 open questions, 24 KB. The persona is the most sensitive single file in the data folder. It never leaves it and never enters this repository. For a health role it names the role, the practices and the papers, and nothing clinical.

## Roles and expectations come from the pack
A pack defines roles next to its subject types and keys:

```toml
[roles.tenant]
meaning = "Rents the home they live in"
subject_types = ["lease"]
signals = ["a monthly outgoing payment with rent in the purpose or category", "a lease sheet or entry"]
ask = ["Do you rent or own your home?", "Is anyone else named in the lease?"]

[[roles.tenant.papers]]
key = "mietvertrag"
name = "Mietvertrag"
why = "states the rent, what it includes, the deposit and the notice period"
cadence = "once"
look_for = ["a scan or photos of the signed lease", "the landlord's first mail"]

[[roles.tenant.papers]]
key = "betriebskostenabrechnung"
name = "Betriebskostenabrechnung"
why = "the yearly settlement of the advance; the landlord has twelve months after the period"
cadence = "yearly"
usual_months = [9, 10, 11, 12]
```

The German pack starts with common roles: tenant, owner-occupier, employee, former employee, self-employed, founder or partner in a company, car lessee, car owner, borrower, account and card holder, insured person, taxpayer, patient, partner or spouse, parent, student, subscriber and member, utility customer, shareholder. A role outside the pack is allowed and simply has no expected papers until the person or a session adds some.

Templates are wrong at the edges (a graduated rent, employee shares, a dormant partnership). Therefore an expectation is a prompt and never an error: nothing in `facts check` or any exit code depends on it, and `not_applicable` is a first-class answer.

## How the three purposes are served
**1. Onboarding.** `persona_propose` reads the bank series, the sheets and the index and proposes roles by rule, each with its evidence ("monthly 900.00 to a private person, purpose Miete: tenant"). No model call. The session confirms the roles with the person in a short conversation, using the pack's `ask` questions, at most six. Then it hunts per role with the pack's `look_for` lists: the data folder first, then the places the person named for onboarding (`[onboarding] places = [...]` in the configuration, read-only, outside the data folder: a documents folder, a cloud folder, downloads), then mail per counterparty when mail is connected, then one question to the person. What it finds goes through the intake (a formal document) or the index (anything else), and the expectation gets its state.

**2. A new chat.** `overview` opens with the persona: the brief, then one line per active role with its instance. No amounts: the overview is loaded into every chat, including chats about something else, so pay, rent and loan figures stay on the role's own card and are read when the session is about that area. A few hundred tokens. A session that reads only this already behaves sensibly.

The part that is in every chat says who the person is and holds no follow-ups. A single page was corrected after one day of use: someone doing tax research does not want to be reminded of job follow-ups. So the persona is cut in two. The overview (brief and role lines) is everywhere. Everything that asks something of the person (open papers, open questions, points worth raising, records to repair) belongs to a role, each role belongs to an area (a vault, or a named area outside the vaults), and it is shown only when that area is the topic: on the role card, on the cards of the role's subjects, and in `overview` called with `area`. `overview` without `area` lists deadlines as before, because a date is a fact about the calendar; it lists no follow-ups.

A tool that has to be called is a tool that is sometimes not called, so the brief must not depend on a call. The server composes its instructions at start from the persona: the brief and one line per active role, names of roles and counterparties only, no amounts, capped at 1,500 characters. A client loads server instructions into every chat in which the server is connected, so the top-level idea of the person is there before the first message. The installation would also write the same block, between markers it owns, into the person's standing instructions file when they agree, for chats in which the server is not connected. Amounts, dates and what is live stay behind `overview`, which reads them fresh.

**3. Natural flow.** The role card (`persona` with `role`) carries at most two "worth raising" lines, chosen by rule: an expected paper in state `open` whose usual month is now or whose absence blocks a live deadline, a stale or differing record on the role's subject, a deadline inside the window. The engagement rules are part of the server instructions and the skill:
- raise at most one such point in a conversation, and only when its area is the topic; a point from another area is never raised, however timely, unless the person asks what is open;
- keep the persona current, in the same turn: when the person states a fact or a decision, a paper arrives or a question is answered, record it (`expectation_set`, or `persona_write` for a role that starts, ends or changes its counterparty). The server instructions say this in every chat, so upkeep does not depend on the person's own instruction file;
- say it the way an assistant would, with the reason it matters to the person;
- record the answer at once (`expectation_set`): `asked` with the date and the person's words, or `on_file`, `not_applicable`, `declined`;
- never list gaps unasked, and never ask twice. An expectation in state `asked`, `not_applicable` or `declined` is not raised again unless the person brings it up.

## Tools
| Tool | Does |
|---|---|
| `persona` | Without arguments: brief and role lines. With `role`: the role card, with terms and rhythm read live from sheets, entries and the bank, expected papers with their states, at most two points worth raising, the files to open |
| `persona_propose` | Candidate roles with evidence, by rule; also which expected papers already match a sheet or an entry |
| `persona_check`, `persona_write` | Check and write the whole persona draft, all or nothing, under the write lock, with a journal line |
| `expectation_set` | Change the state of one expectation, or record the answer to one open question, without rewriting the file by hand |

Profiles: full offers all; unattended offers `persona`, `persona_propose` and `expectation_set` limited to the states `on_file` and `partly` (an unattended run can find a paper, it cannot have asked the person); read-only offers `persona`.

CLI: `europenny persona show|propose|check|write|set`, each with `--json`.

## Acceptance
Case 8, for the architecture file: a session told the person a paper was not on file and advised from memory. With the persona, the role the paper belongs to names it as an expected paper, the hunt finds it or the person is asked once, and the answer is recorded. Synthetic tests: role proposal from a synthetic history, live terms on the role card, the two-line cap and its ranking, state changes, that an `asked` expectation is not raised again, limits, refusal of clinical keys under a health role in the pack test.

## Milestones
| | Contents | Crates |
|---|---|---|
| P1 | Persona model, check, write, `expectation_set`; roles and papers in the packs; `persona_propose`; `persona` and the persona block of `overview` | facts, intake, bank, mcp, cli |
| P2 | Onboarding in the skill and the plugin (roles first, then the hunt), the onboarding places, the engagement rules in the server instructions | cli, mcp, skills, docs |
