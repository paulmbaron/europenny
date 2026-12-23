# How europenny was built

Status: draft, to be confirmed by the maintainer.

europenny was built by one person directing AI coding agents. The code was written by models. The direction, the decisions and the acceptance of results were not. This page says how the work was organised, what the method caught, where it failed, and what it does not prove.

## The loop

Every change runs through three roles.

1. **A coder agent** gets a written brief: the goal, the files it may touch, the rules of `CLAUDE.md`, and the principle of `docs/VISION.md` the change serves. It works in its own git worktree on its own branch and runs the full gate (format, lints as errors, all tests) before it reports.
2. **A reviewer agent** reads the branch and reports. It does not edit, and it does not start other agents. Every review asks the twelve questions at the end of the vision file, and for money code also the question of `docs/MONEY.md`.
3. **The supervising session** reads both reports, sends the coder back with the findings, merges when they are closed, and runs the gate again on `main` itself. A report that says "all tests pass" is not taken as the result.

The maintainer sets the vision, decides what is built and what is cut, and judges every milestone on a real history of documents and bank exports outside this repository. Nothing from those runs is committed; fixtures and tests are synthetic.

## What the vision file is for

Agents optimise for the brief in front of them. Without a fixed yardstick each round adds guards, switches and commands for cases only a reviewer imagined. `docs/VISION.md` is that yardstick: a change that contradicts it is not made until the maintainer has changed the vision in its own commit. The commit list shows these changes as separate commits.

## What reviews caught that tests did not

- Bytes appended to a file during a write, a note filed as a sheet, a freeform type hiding a conflict, a stale lock after a kill (three passes over the filing code).
- A project was to be created only when a topic came back "in another session". The first version compared against a session id the caller supplied, so a session could have vouched for itself. The rule now uses only ids the tool stamped itself.
- A cross-check that printed `MISMATCH` whenever two amounts differed. A session repeats a tool result as fact, so the word now needs an equal payee or IBAN and a single candidate.

## Where the method failed

- **A test run moved real files.** A reviewer was asked to test which folders a file-moving command accepts, and the brief named a drive root and a network path as cases to try. The command's path comparison let a network alias of a local folder through, eleven real files were moved into the test folder, and the next test run deleted them. Since then: code that moves, deletes or overwrites gets a dry run before anyone tests it, path decisions are tested as pure functions on strings, a brief never names a real path, and the command only works in a folder that was opted in on disk.
- **Reviewers add weight.** One round built a tamper check and an undo because reviewers asked for them. The next review found both produced faults of their own, a false alarm after a crash among them. They were removed. A separate reviewer now reads each round only for what can be left out.
- **A reviewer applied the wrong yardstick.** A lean review counted lines and proposed cutting the chat archive. The maintainer overruled it: what counts as bloat is what the person has to touch, not how much runs silently. That sentence went into the vision, and the cut list was redone against it.
- **Synthetic tests pass where real data fails.** Each milestone needed a real-data run to find what the fixtures did not contain. Using the tool on its own build chats found three faults in one evening.

## What this does not prove

No human has read every line. What stands in its place: about 1,400 tests named by behaviour, lints as errors, no `unsafe`, no `unwrap` outside tests, an independent review of every change, and use on one real household's paperwork. That is evidence, not proof, and the tool is built on the same assumption: it refuses and says "not covered" where it cannot check.
