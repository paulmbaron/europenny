# europenny: for Codex and other coding agents

The rules of this repository are in `CLAUDE.md`, and what the tool is for is in `docs/VISION.md`. Read both before changing or reviewing code; they apply to every agent. This file adds only what a reviewer of a pull request should look for.

## Code Review Rules

### The principles, in every review

- Hold every change against `docs/VISION.md`, whatever its size: read it first, then ask the question at the end of each of its twelve principles, and for money code also the one in `docs/MONEY.md` (f). Working code that fails a principle is still a finding.
- Report each principle the change fails as P1, so that it is posted: its number, the situation in which a person or a session would notice, and what would satisfy it. Do not list principles that hold.
- Flag a change that contradicts the vision without the maintainer having changed `docs/VISION.md` in a commit of its own.

The sections below name where a failed principle does the most harm; they do not replace the twelve questions.

### The person's files

- Flag any path on which the code can delete, move, overwrite or modify a file the person owns outside the tool's own folder, also through a link, a network alias, a short Windows name or a relative path. Flag a command that removes something and has no dry run.
  Safe path: which paths are accepted is a pure decision on strings with its own tests; originals are only read or copied.

### Money

- Flag floats for money, amounts of different currencies added or compared, and code that assumes two decimals for every currency.
  Safe path: integer minor units with the currency code beside them.
- Flag anything about one bank in the core, or a change that makes two sources report differently.
  Safe path: what one bank does lives in its profile.

### What the tool claims

- Flag output that is silent, or reads as settled, although data is missing, unread or contradictory, and a value shown without its source and level. A session repeats the tool's answer to the person as fact.
  Safe path: say what could not be checked; an unreadable value is unknown, never guessed.

### Privacy

- Flag personal data that looks real (names, IBANs, amounts, paths of a user's machine) in code, tests, fixtures or docs, and any network call or model call.
  Safe path: invented fixtures; the tool works offline.

### What not to flag

- Formatting, lints and failing tests: CI checks them on three systems.
- Missing guards, switches or undo steps for a case nobody can reach. Name the input that leads to the fault, or leave it out; every addition has to serve a principle of `docs/VISION.md`.
