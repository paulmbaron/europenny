# Sessions: what was said is not lost

Status: design, 2026-12-18. Milestone D1. Serves principles 3, 4, 7 and 8 of `docs/VISION.md`.

## Why
The tool is only as good as the sessions that keep it current. Upkeep in the same turn stays the rule, but a rule that depends on every session remembering it fails some of the time, and what fails is exactly what file search cannot bring back: what the person decided. A session in which the person said "we will do it next year" and nobody recorded it leaves the next session to raise the question again.

So the end of a session becomes an event the tool knows about. Every session is registered; its resolutions are read later, newest first; and each area gets a running log of what was done.

## Three parts, and who does what
**1. Registering a session: a hook, no model.** At the end of a session and before a compaction the client runs `europenny session mark`, which reads the hook's JSON from stdin (session id, transcript path, working folder, reason) and adds or refreshes one line in the queue `_europenny/sessions/queue.jsonl`. It does nothing else and has to finish well inside the client's time budget for session-end hooks. A session-end hook is not guaranteed to run when a window is closed or a process is killed, so a second net exists: `europenny session sweep`, run by a session-start hook and by every digest run, lists the client's transcript folder and registers transcripts that are missing from the queue or have grown since they were marked. The sweep prints nothing into the new session.

**2. Reading a transcript: the tool, no model.** `europenny session digest <session>` turns a transcript into a compact text: the person's typed messages in full, each with its position; the assistant's last message of each turn, shortened; the files the session wrote; no tool output. The parser is tolerant and versioned: the transcript format is the client's and is not documented as stable, so a transcript it cannot read is reported as unreadable with the reason and stays in the queue. It is never skipped silently.

**3. Understanding it: a session.** A session (the next attended one when asked, or a scheduled headless run) takes the queue newest first, reads each digest from the end backwards and calls `session_note` once per session with:
- `resolutions`: decisions, facts and answers the person stated, each with the area, the exact quote, and the position of the message it comes from;
- `log`: one or two lines per area the session worked in: what was done, what was decided, what is open, which files changed;
- `nothing`: true when the session held nothing durable.

## Rules
- **Only the person's own typed words can become a decision or a fact.** `session_note` refuses a resolution whose quote is not found in a typed message of that transcript. The assistant's text is never a source. A resolution is stored at the level `user`, with the quote, the session id and the date.
- **Newest first, end before beginning.** A later statement overrides an earlier one. When a resolution from an older session contradicts one already recorded from a newer session, it is stored as superseded and changes nothing.
- **A direct statement is applied; a contradiction is proposed.** A resolution that adds to the record (a new decision, an answer to an open question, the state of an expected paper) is applied and listed in the next digest. One that contradicts a checked fact or a recorded decision is not applied: it becomes a proposal the person confirms. Nothing is overwritten silently.
- **Follow-ups stay in their area.** A resolution and a log line carry an area; they appear only on that area's card and log.
- **The queue is honest.** `overview` says how many sessions are registered but not yet read, and since when. An unread session is a place where the record may be behind.
- **No loop.** The run that reads the queue sets `EUROPENNY_SESSION_RUN`; `session mark` and `session sweep` do nothing when it is set, and the run's own transcript is never queued.
- **No file of the person is touched.** The tool reads transcripts and writes only below `_europenny/sessions/` and, through the existing checked writes, the decision records and the area logs.

## What is stored
```
_europenny/sessions/queue.jsonl          one line per session: id, transcript, cwd, ended, size, state (new, read, unreadable)
_europenny/sessions/notes/<id>.md        the note of one session: resolutions with quotes, log lines
<area>/SESSIONS.md                       the area's running log, newest first, one dated block per session
_europenny/decisions.md                  decisions per area: what, date, quote, session, state (current, superseded, proposed)
```
The area log is what people already keep by hand as a handover file. It is generated, append-only, and never edited by a session directly.

## Tools
| Tool | Does |
|---|---|
| `session mark`, `session sweep` (CLI only) | Register sessions; called by hooks |
| `session_queue` | Sessions not yet read, newest first, with size and date |
| `session_digest` | The compact text of one transcript |
| `session_note` | Check and store one session's resolutions and log lines; applies or proposes as the rules say |
| `decisions` | The decisions of an area, current first; proposals waiting for the person |
| `decision_confirm` | The person's yes or no to a proposal. Full profile only |

Profiles: unattended may read the queue and write notes; it applies direct statements and leaves every proposal open. Read-only reads decisions and logs.

## Setup
`europenny setup` offers to install the hooks and shows the exact lines it would add to the client's settings before it writes anything. Hooks are client-specific; everything behind them is not. For a client that can install a plugin with bundled hooks, server configuration and skill in one step, the plugin is the preferred packaging. Backfill of existing sessions is offered once: newest first, a stated number of sessions or days, stopping early when older sessions no longer change the record.

## Acceptance
Synthetic transcripts only. A decision stated in a typed message is recorded with its quote; the same sentence in the assistant's text is refused. A newer session overrides an older one whichever is read first. A contradiction with a checked fact becomes a proposal. A transcript in an unknown format stays queued and is reported. A session-end hook that never ran is caught by the sweep. The run that reads the queue does not queue itself. `overview` reports unread sessions.
