# europenny: vision

Status: draft, to be confirmed by the maintainer. Once confirmed, only the maintainer changes this file.

This is the document every contribution refers to and every review checks against. `docs/ARCHITECTURE.md` says how the tool is built; this file says what it is for and what it must never become. Where the two disagree, this file wins and the other is corrected.

## In one sentence
The memory of a personal assistant for one person's life, not only their papers and money: it knows who the person is, what they are working on, what they decided, and where every paper is and what it says, so that any AI session starts from there and not from zero.

## The picture
A good personal assistant does not start from documents. They start from the person. This person rents a flat, so there is a lease, a rent that leaves the account every month and a utility statement once a year. This person has a job, so there is a contract, a payslip and a tax certificate in February. Everything else hangs off these few simple basics, and whatever cannot be traced back to them does not belong in the tool.

Beside the standing roles there is what the person is working on for a while: a move, a job change, an engagement, a wedding, something they are building. A project has a goal, a state and an end. It is the whole undertaking, and it holds the strings of work that serve its goal: a job hunt holds the reworked CV and the ledger of applications; an engagement holds the ring and, later, the choice of the hotel. A single purchase or document that serves a larger goal is a part of that project, not a project of its own. A project spans more than one session. What comes up once is noted in its area, or in the general place when it belongs to no role, and becomes a project when it comes back in another session or when the person says it is one. Everything else would be noise in the list of projects. What was decided in it, what was done and what is open belong to it, the way follow-ups belong to their area, and a project that is finished or parked falls silent. Decisions that belong nowhere, such as how the person wants to be worked with, have one general place.

A good assistant is proactive. When they see that something the person is doing has become an undertaking, because it came back in a second session or the person said so, they set up what it needs themselves, the project, its goal, where its files are, what was already decided, and say so in one line. They do not ask first and they do not wait to be told. Asking is for what would contradict or remove something the person already has on record.

The person sets it up once and forgets it. After that the tool works in the background: it registers the chats, reads what is new, files what arrives and keeps the record current, without being asked. Nobody should have to run a command, learn a concept or remember a step for the tool to pay off, and what the tool does need from the person it collects in one place and asks once. The gain shows on the other side: each later session knows more of the person's context, and can advise and act further on its own. How much machinery that takes is the tool's concern, not the person's; what counts as bloat is what the person has to touch.

The assistant is on the person's side. They know what was decided and do not reopen it, remember what was already asked and do not ask twice, and bring something up when it fits the conversation, with the reason it matters.

europenny gives an AI session that footing. The session does the reading, the thinking and the talking. The tool keeps, checks and finds.

## Principles
Each principle ends with the question a reviewer asks of a change.

1. **The person first.** Roles, then the subjects under each role, then the papers and facts under each subject. *Does the change hang off a role or a subject the person would recognise, or does it add a structure of its own?*
2. **Contribution costs nothing.** A photo, a dropped file or a sentence in a chat is the whole effort. Nobody learns a schema or fills in a form. *What does the person have to do, know or remember for this to work?*
3. **The session reads, the tool checks and keeps.** The tool makes no model call and understands no document. Whatever a session can read can go in: a statement from any bank in any format, a photographed letter, a mail. The tool does not need to know the format; it needs to be able to check the result. *Does the change put understanding into the tool where a check would do? Does it let a session store something the tool cannot check?*
4. **Every fact has a source and a firmness.** Stated by the document, stated by the person, or estimated, in that order. A value that cannot be read is unknown, never guessed. Contradictions are shown, not accumulated, and for money the bank decides. A difference that changes nothing, such as a cent of rounding, is settled quietly and stays traceable; whether two wordings mean the same is for the session to judge, and the tool tells it that they differ. *Can every value this change shows be traced to a file and a level? What happens when two sources disagree?*
5. **Silence means checked.** When the tool reports nothing, nothing was found. What it could not check (bank data that ends, pages nobody read, folders nobody indexed) it says. *Is there a case where this output is quiet because data is missing?*
6. **Present without being called.** The top-level picture of the person is in every session before the first message. A tool that has to be called is sometimes not called. It stays small: a few hundred tokens. *Does a new chat have this without a call, and what does it cost in a chat about something else?*
7. **It speaks when it fits.** Follow-ups belong to their area and appear only there: someone doing tax research is not reminded of job matters. One point at a time, never a gap list unasked, never a question twice, never a decision reopened. How something was solved in another project may be offered once, when the same problem starts here. Another project's follow-ups may not. *Could this change make a session raise one area's matter in another's conversation, or ask what was already answered?*
8. **Sessions keep it current.** When the person states a fact or a decision, a paper arrives or a question is answered, the session records it in the same turn. The server says so in every chat; upkeep does not depend on the person's own setup. *When the person says something new, where does it end up, and what tells the session to put it there?*
9. **The person's own files, on their own machine.** Plain markdown in their folder, readable without the tool, versioned with git. Offline by default. No account, no telemetry. This repository never holds personal data. *Would the data still be usable if the tool vanished tomorrow?*
10. **Papers are never harmed.** Originals are not modified. Nothing outside the tool's own folder is deleted, moved or overwritten, and every command that removes something has a dry run. Inside its own folder, a sheet the person has not reviewed yet may be corrected; the old version is kept. *Can this change delete, move or overwrite a file the person owns, on any path, through any link?*
11. **A first-time user gets the same.** Nothing a new person receives may depend on what an earlier user set up by hand. Country knowledge lives in packs; the plumbing is general. *How does a new person with another bank, in another country, get this in their first ten minutes?*
12. **Small and plain.** Rust only, apart from the two install scripts, few dependencies, plain text output with a structured twin. A simple concept carried through beats a feature. *Which principle does this serve, and what could be removed instead?*

## What it is not
- Not an advisor. Advice, judgement and conversation are the session's work.
- Not a task manager. A project carries its goal, its decisions, a log of what was done, and its few open strands: what is next, whose turn it is, and a date only when one was agreed with someone. It has no task list, assignment, priorities or planning of its own.
- Not accounting or budgeting software, and not a document management system with its own viewer.
- Not a service. Nothing is hosted, nothing phones home.
- Not an agent of the person towards others. It never sends, pays, cancels or signs.
- Not a health record. For health it keeps invoices, insurer letters and where the papers are, and nothing clinical.

## How to use this file
- **Contributing:** say in the change which principle it serves. A change that serves none is a feature looking for a reason.
- **Reviewing:** ask the twelve questions. A change that fails one is reworked, or the vision is changed first, in its own commit, by the maintainer, with the reason.
- **Measuring:** the acceptance cases in `docs/ARCHITECTURE.md` are real situations in which the first user was let down. A change is worth making when it would have helped there, and when the second user gets it without asking.
