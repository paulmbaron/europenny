# The documents

Status as checked against the code at the time of writing: built, built in part, or design only.

## Read first

| Document | What it is | Status |
|---|---|---|
| `VISION.md` | What the tool is for, what it must never become, the twelve review questions | Draft by the maintainer; the yardstick for every change |
| `ARCHITECTURE.md` | Layers, crates, the acceptance cases, lessons from each milestone | Built, except the rows marked not built (mail, persona, packs beyond vocabulary) |
| `SCHEMA.md` | The fact sheet format, integrity rules, vocabulary, index entry, bank store, booking list, session files | Built |
| `CODEX.md` | Using europenny with Codex: connecting, what is copied, what carries over | Codex guide |
| `CLIENTS.md` | Using europenny with Gemini CLI, opencode, pi, Cursor and Copilot CLI | Client guide; says what was tried |
| `DEMO.md` | A walkthrough by hand on the invented data in `fixtures/` | Shows the built commands |
| `SETUP.md` | Installing the binary and the plugin, the data folder, configuration | Installation and update guide |
| `BUILD-METHOD.md` | How it was built with coder and reviewer agents, what the method caught and where it failed | Draft account |
| `DECISIONS.md` | The design decisions, the alternatives, what they cost | Describes the code as built |
| `EVAL.md` | The tool against plain file reading on the synthetic fixtures: method, numbers, limits | One small run; no accuracy gain at this size |

## Design papers

Each was written before its milestone and updated as it landed. Where a paper and the code disagree, the code is right.

| Document | What it is | Status |
|---|---|---|
| `COVERAGE.md` | "Silence means checked": the four answers, reading records, proven bank coverage, finding states | Built |
| `INDEX.md` | One entry per knowledge file that is not a fact sheet, and how cards, search and deadlines use them | Built in part: the `index_differs` finding and the bank check of index facts are not built; there is no `setup` command |
| `MONEY.md` | The booking every source is brought into, coverage and proof, the import report, what a profile may hold | Built |
| `PERSONA.md` | Roles first: the person's roles, expected papers, onboarding | Design; of it only the start brief is built (`SESSIONS.md`) |
| `SESSIONS.md` | Registering chats, the archive of typed words, decisions with quotes, projects | Built; past chats are read on request |
| `STATEMENTS.md` | Bank data from any bank: a CSV export through a session-written profile, or a booking list read from a statement | Built; the statement booking list is held back from sessions |
| `UNATTENDED.md` | The overnight inbox run, its hard rules, drop folders, housekeeping in the background or at night, the server profiles | Built |
| `NIGHTLY-PROMPT.md` | The prompt of the housekeeping run | Used as it stands |
| `PRIOR-ART.md` | Survey of related projects: what was taken, what was left out, and why | Research, not a specification |

Per crate: `crates/europenny-mcp/README.md`, `crates/europenny-intake/README.md`, `crates/europenny-bank/README.md`. Bank profiles: `profiles/README.md`.
