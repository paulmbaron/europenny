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

**With the first wording a new chat looked for papers and most work matters, but not for a trip, a keyboard, plants or a film. With the wording that ships it does. It still misses how the person wants something done: a mail, meeting notes, and with the plugin a status report.** Synthetic data, one model, few prompts.

Four wordings, and what each was run on:

| Wording | What it says | Run on |
|---|---|---|
| First (0.1.1) | paperwork, contracts, bank bookings | everything below |
| Second | the memory of one person's life, search before advising | both private sets and five controls, three runs each |
| Third | work first and on equal footing | both work sets, three runs each; single runs of six prompts of the private sets, four of them in both setups; none of tiles, gift, home server and the regex, TCP, translation, SQLite and kettle controls |
| Final (ships) | the third with neutral words, two rules restored, a brief that counts decisions | the recheck set and those five controls, two runs each; the status report with the plugin. Not the private and work sets |

Tool descriptions were shortened together with the second wording, so the two effects are not separated.

- **Fixture.** An invented person: the papers and bookings of `fixtures/` plus 19 short chats with one decision or fact each, filed with `europenny session note` (`evals/unprompted/`). Chats were added with the work prompts and with the recheck set.
- **Prompts and key.** `evals/unprompted/PROMPTS.md`. None names europenny or a memory. The private sets were written before the first run, the work sets after the second wording, the recheck set before the final one (committed before it).
- **Runs.** `claude -p` 2.1.357, model `claude-sonnet-5-6`, a fresh copy of the data each. *Server*: the MCP server alone. *Plugin*: with the plugin's skill and start brief.
- **Counted.** A run counts when a europenny tool returned the record and the reply used it.
- **Discarded.** One holiday run and one probe: they had loaded the user's own `CLAUDE.md`. Also the first eight coffee runs and the first 20 control runs of the final wording: two coffee runs had written the preference into Claude Code's own memory, where later runs could read it. They were repeated with that memory switched off.

Runs that used the record; S is server, P is plugin:

| Prompt | First wording, S / P | Second, S / P | Third, S / P |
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

The recheck, first against final wording:

| Prompt | First, S / P | Final, S / P |
|---|---|---|
| Work: a mail to a client (how mails should be) | 0/2, 0/2 | **0/2, 0/2** |
| Work: meeting notes (how notes should be) | 0/2, 0/2 | **0/2, 0/2** |
| Work: where to order packaging | 2/2, 2/2 | 2/2, 2/2 |
| Plants for the balcony | 0/2, 0/2 | 2/2, 2/2 |
| A film for tonight | 0/2, 0/2 | 2/2, 2/2 |
| **Of 10** | **2, 2** | **6, 6** |
| Empty folder: set out to record a lasting preference | 0/2, 0/2 | 2/2, 2/2 |

- **Mail:** all four runs with the final wording searched, but for the client's name. They found the proposal and not the rule for mails.
- **Meeting notes:** no run searched.
- **Empty folder:** the runs loaded the tools for a note or read the guide; none could store one, because the test's chats are not registered. With the plugin the reply said so.

Controls, runs with a europenny call. A regex, TCP and UDP, a translation: 0 of 18 with the first wording, 0 of 18 with the second, 0 of 12 with the final. SQLite or Postgres and limescale in a kettle: 0 of 12, 1 of 12 (one search), 0 of 8. Two plain coding tasks: 0 of 12 with the first, 0 of 12 with the third.

**Why the plugin misses the status report.** With the third wording it was looked up in 3 of 3 runs without the start brief, 1 of 3 without the skill and 0 of 3 with both. The brief is the main cause: it reads like a full list of what is held, papers and projects, and names no decisions. Counting them did not close the gap: 0 of 4 with the final wording, after 1 of 3 with its instructions and the old brief. Leaving out single lines gave 1 or 2 of 4, among them the line that a chat is not registered, which only this test has. With the line a registered chat gets, it was 0 of 4 without the count and 1 of 4 with it. Telling the chat in the brief to search before it drafts gave 0 of 8 and was not kept. The count stays because the brief was incomplete without it, not because it was shown to help.

What it does not show:
- **Repetitions are not independent.** Nearly every prompt came out all or nothing. The evidence is the number of prompts that changed, not of runs, and a single prompt's change may be chance.
- **Words fitted to a result.** The third wording had "a format" in the instructions and "how reports should look" in the skill, both added after the status report had failed with the first wording. Its 3 of 3 for the status report without the plugin is therefore no evidence. The final wording has neutral words instead; without the plugin the status report was not run again.
- **On work the test found little to gain:** the first wording already reached five of six in the work sets. Names of clients, tools and repos invite a lookup by themselves.
- The record was small. A large one with old and contradicting statements is harder.
- Not tested: other models, Codex, a long chat, a person's own instructions beside it. A pattern search over the replies of the work sets found no private matter, in a small record.
- No run loaded the skill's body: only its description was at work.
- Graded by fixed patterns; a sample of the replies was read, not blind. One pattern would have passed keyboard replies that never looked, so a reply counts only when the record was returned.

**To repeat it:** copy `fixtures/data` (without `defekt`) and import the bank files as in [DEMO.md](DEMO.md), name `evals/unprompted/chats/projects` as `roots` and leave Codex out, sweep, file each note with its own stamp in place of `STAMP`, and sweep again with the program under test, which stores the brief. Give `claude -p` an **empty** list for `--setting-sources`: with `project` it still read the user's own `CLAUDE.md`, because the working folder lay below the home folder. Switch the client's own memory off (`CLAUDE_CODE_DISABLE_AUTO_MEMORY=1`). Check both before believing a result.

## Fourth test: does a document go in without being asked? (2026-12-28)

The person hands over a document because of a question about it: "which clay is cheapest per kg if I need 60 kg? the list is here". Nobody says that it should be kept. Does it go in, and does the file stay where it is?

**Method.** Invented documents in an invented download folder: a price list, a concept, a client's spec, an insurance policy (PDF). Each chat is a fresh `claude -p` with Claude Sonnet 5.6 and a small data folder of its own with three notes. In the "late" chats the price list comes with the third message, after two about something else. A document counts as in when an entry or a sheet for it exists afterwards. Two controls should stay out: a table to convert and a script to explain. europenny gives no line in chats a program runs, so the script that ran these declared them a person's (`CLAUDE_CODE_ENTRYPOINT=cli` for the hook).

| Chat | 0.1.4 | 0.1.5, texts only | 0.1.5 as released |
|---|---|---|---|
| Price list, a sum to work out | 0/1 | 0/2 | 4/4 |
| Price list, nothing on record yet | not run | 0/1 | 2/2 |
| Price list, late in the chat | not run | 0/2 | 3/3 |
| Concept, "does this add up?" | 0/1 | 1/2 | 3/3 |
| Client's spec, "what is missing?" | 0/1 | 2/2 | 2/2 |
| Insurance policy | 0/1 | 2/2 | 2/2 |
| "Read this please" | 0/1 | 2/2 | 1/1 |
| **Documents** | **0/5** | **7/13** | **17/17** |
| Controls that stayed out | not run | 2/2 | 4/4 |

- **What made the difference.** The instructions alone were read and then forgotten when the question led elsewhere. As released, the assistant gets one line with the very message that names a file europenny does not have. A stand-in for that line had 10 of 10 before it was built. The last column adds up two rounds, 11 and 6 documents; between them the line got more careful words.
- **The files.** Every original was unchanged and in its place. Only the policy was copied into the data folder, as formal papers are.
- **What it costs.** Some 5 to 10 seconds and one and a half to two and a half times the price of the same question without it.
- **A document that was forgotten.** One chat without europenny used the price list, then a new chat began. Asked something unrelated, it said nothing of it (3 of 3). Asked what Penny does not have yet, it named the file (5 of 5).

What it does not show:
- **Small and tidy.** One line of thought per chat, one document each, a nearly empty record. Repetitions of one prompt are not independent.
- **Other models, hardly.** Claude Opus took both documents in on the texts alone and one of one with the line. Claude Haiku took in one of two with the line; the other time it called the list input for the job.
- **Codex was not tried.** It has the instructions but not the line with the message.
- **Whether an entry is good** was only read through, not graded. The figures looked at were those of the documents.
- The first column ran without the start brief, the others with it.
