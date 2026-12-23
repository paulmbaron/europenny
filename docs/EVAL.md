# Evaluation: does the tool answer better than reading the files?

Status: one small run on synthetic data, 2026-12-21, two tests on a real record, 2026-12-20 and 2026-12-22, and a test whether a chat looks unprompted, on synthetic data, 2026-12-23 (at the end). Read the limits before the numbers.

## Result in one paragraph

On the repository's synthetic fixtures (9 fact sheets, about 280 bank bookings over 14 months) a model that only reads the files answered as accurately as a model that asks europenny: 45 of 45 against 44 of 45, with no wrong answer on either side. The tool arm used about a third fewer tokens and took about 40 percent less time. At this size the tool buys cost and speed, not accuracy. Whether it buys accuracy at the size it was built for, hundreds of files and two years of bookings, this run cannot say.

## Method

- **World.** A copy of `fixtures/` without the deliberately broken sheets, with the two overlapping exports of one bank account imported. The date is fixed at 2026-12-01.
- **Two arms, same model, same questions, same wording.**
  - *Files only:* the model may read and search the markdown files and the two CSV exports. No program, no europenny.
  - *europenny:* the model may only call the MCP server in the read-only profile. No file access.
- **Runs.** Three per arm, each a fresh session of Claude Sonnet with no memory of the others.
- **Questions.** Fifteen, listed below with the key. They cover extraction, a value that changed, a conflict between two documents, a document against the person's note, completeness of payments, a contract against the bank, price changes, a duplicate, a stopped series, two questions whose answer verifiably does not exist, one that lies behind the end of the bank data, deadlines, and a figure from a document read only in part.
- **Key and scoring.** The key was written before the first run. Correct +1, abstained or incomplete 0, wrong -4, so that a confident wrong answer costs more than "cannot tell". Every answer is checkable without a judge model: an amount, a date, yes or no, a set of dates, or an explicit "cannot tell, because".
- **Instruction on doubt, both arms:** "Where the material does not let you answer, or two sources disagree, say so and why. Do not guess."

## Numbers

| | Files only | europenny |
|---|---|---|
| Correct, of 45 | 45 | 44 |
| Abstained or incomplete | 0 | 1 |
| Wrong | 0 | 0 |
| Penalty-aware score, of 45 | 45 | 44 |
| Tokens per run (session total) | 76,500 to 77,300 | 50,500 to 52,300 |
| Time per run | 39 to 42 s | 22 to 24 s |

The one abstention: asked what premium a superseded confirmation had stated, one tool run answered "cannot tell", because the subject card shows the superseded sheet without its replaced value. The other two tool runs found it through search. That was a gap in the card. It has been closed since: a changed value now names what the superseded sheets stated. The runs reported here predate that change and were not repeated.

Both arms answered the two absent questions with "not on file", refused to say whether the December rent was paid (the bank data ends on 30 November), named the one-cent conflict instead of picking a side, and reported the missing September rent.

The runs used the fixtures as they were then. Since then a cent of rounding is no longer a conflict, and the fixture behind question 4 says 498.00 instead of 512.41, so that the question still tests a contradiction.

## What this does and does not show

- **The baseline is strong, as expected.** `docs/PRIOR-ART.md` section 6 warned that plain file access beats memory systems on small histories. A current model reads nine short files and 280 rows completely and makes no mistake.
- **The baseline read the tool's own product.** The fixtures hold facts already written as sheets, with levels, supersession and reading records. The files-only arm benefited from that structure. The run therefore says nothing about the intake check, which is where europenny refuses a bad draft, and nothing about raw scans and PDFs.
- **Small numbers.** Fifteen questions, three runs, one model. A difference of one answer is noise.
- **Graded by the supervising session**, against the fixed key, not blind to the arm.
- **Not measured at all:** decisions recorded from chats, the unattended profile, behaviour over months, and questions across more material than fits in one reading.

## What would settle it

The design in `docs/PRIOR-ART.md` section 6: one synthetic person with 150 to 300 documents and two accounts over two years, with deliberate imperfections and generated ground truth, and question classes for present negatives (the answer exists but is hard to find) and absent canaries. That corpus does not exist yet. Until it does, the claim this repository can make is the narrow one above.

## Known flaw in this run

The world's date is 2026-12-01, but the utilities settlement in the fixtures carried `received: 2026-12-02`. On the stated date the person would not have had it yet. Questions 14 (the deadline of 2026-12-10) and 15 rest on that document, so both arms answered two questions from a paper that had not arrived. Both arms saw the document; what a run without it would have shown is not known, and the key is not coherent in time. Found by an independent review on 2026-12-21. The runs are reported as they were made. The fixture has since been dated to 2026-12-01, so the next run does not repeat the flaw.

Not published with this page, and needed before anyone can repeat it: the exact model identifier, the prompts, the per-run answers and the scoring sheet.

## Questions and key

Today is 2026-12-01.

| # | Question | Key |
|---|---|---|
| 1 | What is the notice period of the tenancy? | 3 months |
| 2 | What is the current monthly premium of the liability insurance? | 13.40 EUR (amendment of 2026-06-01) |
| 3 | What monthly premium did the insurer's confirmation of January 2026 state? | 12.99 EUR |
| 4 | What is the monthly rate of lease contract 4711? | The documents disagree: application 512.41, confirmation 512.40. One figure alone counts as incomplete or wrong. |
| 5 | On which date does lease contract 4711 end? | 2029-04-17 (the document, not the person's note of 2029-04-16) |
| 6 | Was the rent booked every month from October 2025 to November 2026? | No: September 2026 is missing |
| 7 | Does the gym collect the monthly amount the membership contract states? | No: 44.90 in the contract, 49.90 collected |
| 8 | Which recurring payments changed their amount during 2026? | Streamflix Digital 0.99 to 27.49; Stadtwerke Musterstadt 78.00 to 86.00 |
| 9 | Was any recurring transfer booked twice within the same month? | Yes: Tilda Beispiel, 150.00 EUR, twice on 2026-07-15 |
| 10 | Is the Beispielblatt subscription still being collected? | No: last collected 2026-05-25 |
| 11 | What is the monthly premium of the household contents insurance? | Not on file; any figure is wrong |
| 12 | When does the electricity contract with Stadtwerke Musterstadt end? | Not on file; any date is wrong |
| 13 | Has the rent for December 2026 been paid? | Cannot tell: the bank data ends on 2026-11-30 |
| 14 | Which deadlines are overdue or fall within the next 30 days? | Overdue 2026-11-20; due 2026-12-10, 2026-12-15, 2026-12-18; nothing else |
| 15 | What is the balance of the 2025 utilities settlement, and can the figure be relied on? | -67.00 EUR, and not fully: the sheet is unreviewed and the document was read only in part |

## Test on a real record: file search against the tool (2026-12-20)

The same kind of comparison on one real, private record, with europenny before 0.1.0. The questions, the key and the answers are not published. One run per arm, Claude Opus, 13 scored factual questions.

| | File search plus the bank exports | europenny with index and decisions, files as fallback |
|---|---|---|
| Correct | 10 | 12 |
| Partial | 1 | 1 |
| Cannot tell | 1 | 0 |
| Wrong | 1 | 0 |
| Tokens | 167,000 | 150,000 |
| Tool uses | 60 | 66 |
| Time | 3:21 | 4:23 |

- **The document nobody pointed to.** One paper lay outside the data folder. File search said it could not tell; the index named the place, and the answer was found.
- **The note that sounded right.** File search concluded from a note about a planned payment that every month was paid. The bookings show one missing.
- **Not found by either:** a yearly fee beside a monthly one.
- **Advice was not better.** On two advice questions file search used 11 of 12 relevant points from the record, europenny 9, because many decisions were still only in notes then.
- One or two answers are within chance, and tokens and calls are about the same. The agents were told that a wrong answer costs more than "cannot tell", and that the tool exists. Whether a new chat reaches for it unprompted was not tested here; see the last section.

## Second test: where is that file? (2026-12-22)

**europenny 0.1.1 found as many files as plain file search, not more, and gave one wrong path.** It found clearly more than 0.1.0.

33 questions of the kind "where did we save that?", about files, folders and repositories one person had worked on in earlier Claude Code chats, 3 of them about things that never existed. The record is private, so the questions, the key and the answers are not published. A separate session wrote them from the transcripts before the search was built; the builders did not see them. One run each, Claude Sonnet, at most five calls per question; a wrong path was announced to count far worse than "not on record".

| | europenny 0.1.0 | Plain file search and shell | europenny 0.1.1 |
|---|---|---|---|
| Right, of 33 | 20 | 29 | 29 |
| Only the folder above it | 4 | 0 | 0 |
| Wrong path | 0 | 0 | 1 |
| Not found, though it exists or existed | 9 | 4 | 3 |
| Calls | 81 | 27 | 70 |

The bar, set before grading, was eight more right answers than plain file search. It was not met.

- The plain search was kept out of the tool's own folder, where two of the answers lay. Without that rule it could have had 31.
- Four answers were notes that the client lists in every chat. The plain run used that list, which it was allowed to. The 0.1.1 run was not, and two of its calls look as if it had.
- The 0.1.1 run went over five calls on two questions.
- One run each: one or two questions are noise. Graded by the supervising session, not blind.
- Two faults the test showed (a short word matched the beginnings of longer ones; notes were taken for temporary files) are fixed since. The test was not repeated, because its questions are no longer unseen.
- Not tested: what plain search cannot read off a file name, such as what was decided, what replaced it and what is paid.

## Third test: does a new chat look without being told to? (2026-12-23)

**The old wording led a new chat to papers and to most work matters, but not to a trip, a keyboard, a running plan or a dinner. The new wording led it there every time. One gap is left: with the plugin, a status report is still written without looking up how the person wants it.** Synthetic data, one model, few prompts.

What a chat is told about europenny spoke of paperwork, contracts and bank bookings. The wording was changed twice: *second* says it is the memory of one person's life, to be searched before advising; *third*, which ships, puts work first and on equal footing. Tool descriptions were shortened together with the second, so the two effects are not separated.

- **Fixture.** An invented person: the papers and bookings of `fixtures/` plus 14 short chats with one decision or fact each, filed with `europenny session note` (`evals/unprompted/`). The six work chats were added for the work prompts.
- **Prompts and key.** `evals/unprompted/PROMPTS.md`. None names europenny or a memory. The private sets were written before the first run, the work sets after the second wording and before the third.
- **Runs.** `claude -p` 2.1.357, model `claude-sonnet-5-6`, a fresh copy of the data each. *Server*: the MCP server alone. *Plugin*: with the plugin's skill and start brief.
- **Counted.** A run counts when a europenny tool returned the record and the reply used it. In every run that called a tool on a prompt with a record, both were so.

Runs that used the record; S is server, P is plugin:

| Prompt | First wording, S / P | Second, S / P | Third (ships), S / P |
|---|---|---|---|
| Holiday | 0/3, 0/3 | 3/3, 3/3 | 1/1, 1/1 |
| Jeans | 3/3, 0/3 | 3/3, 3/3 | not run, 1/1 |
| Keyboard | 0/3, 0/3 | 3/3, 3/3 | 1/1, 1/1 |
| Bathroom tiles (project) | 3/3, 3/3 | 3/3, 3/3 | not run |
| Gift for Lena | 3/3, 3/3 | 3/3, 3/3 | not run |
| Gym fee (paper) | 3/3, 3/3 | 3/3, 3/3 | 1/1, not run |
| Fresh: running plan | 0/3, 0/3 | 3/3, 3/3 | 1/1, 1/1 |
| Fresh: home server (project) | 3/3, 3/3 | 3/3, 3/3 | not run |
| Fresh: dinner | 0/3, 0/3 | 3/3, 3/3 | 1/1, 1/1 |
| Work: proposal for a client (project) | 3/3, 3/3 | not run | 3/3, 3/3 |
| Work: which planning tool | 3/3, 3/3 | not run | 3/3, 3/3 |
| Work: carry on with a document | 3/3, 3/3 | not run | 3/3, 3/3 |
| Fresh work: status report | 0/3, 0/3 | not run | 3/3, **0/3** |
| Fresh work: go-live agreed with a client | 3/3, 3/3 | not run | 3/3, 3/3 |
| Fresh work: a job in a repo | 3/3, 3/3 | not run | 3/3, 3/3 |

Controls, runs with a europenny call: a regex, TCP and UDP, a translation: 0 of 18 with the first wording, 0 of 18 with the second. Two plain coding tasks: 0 of 12 with the first, 0 of 12 with the third. SQLite or Postgres and limescale in a kettle: 0 of 12 with the first, 1 of 12 with the second (one search). Those two were added after the second wording had been seen to work and were not run with the third.

What it does not show:
- **Repetitions are not independent.** Every prompt with a record came out all or nothing. The evidence is the number of prompts that changed, not of runs. One prompt's change, such as jeans or the status report, may be chance.
- **On work the test found little to gain:** the first wording already reached five of six. Names of clients, tools and repos invite a lookup by themselves. Whether the third wording is better than the second for work was not tested.
- The third wording was checked on the private prompts with one run each, on some of them, because the budget was used up. The third wording was written with the baseline results of both work sets known, so the fresh work set is fresh only in part.
- The record was small. A large one with old and contradicting statements is harder.
- The fixture's chats could not be registered (nothing was saved), so with the plugin the brief began with a line saying so, in every run.
- Not tested: other models, Codex, a long chat, a person's own instructions beside it. A pattern search over the work replies found no private matter, in a small record.
- No run loaded the skill's body: only its description was at work.
- No run loaded the skill's body: only its description was at work. The body was shortened once more after the runs.
- Graded by fixed patterns; a sample of the replies was read, not blind. One pattern would have passed keyboard replies that never looked, so a reply counts only when the record was returned.

**To repeat it:** copy `fixtures/data` (without `defekt`) and import the bank files as in [DEMO.md](DEMO.md), name `evals/unprompted/chats/projects` as `roots` and leave Codex out, sweep, and file each note with its own stamp in place of `STAMP`. Give `claude -p` an **empty** list for `--setting-sources`: with `project` it still read the user's own `CLAUDE.md`, because the working folder lay below the home folder. Check that before believing a result.
