# Use europenny with Codex

A decision typed in Claude Code can guide the next Codex chat, and one typed in Codex the next Claude Code chat. A letter filed in one appears on the same subject card in the other. Both use the same local folder; each starts its own copy of the program.

**What it remembers.** Potentially everything you type in local Codex chats, in every project, once europenny runs on the computer, also when you installed it only for Claude Code. The copy lies in your europenny folder, on your computer, and europenny sends it nowhere; [SETUP.md](SETUP.md), "What is kept", has the details. To leave Codex out (none of its chats is then opened, listed or searched), put this into `_europenny/europenny.toml` in that folder:

```toml
[sessions]
leave_out = ["codex"]
```

`archive = false` in the same place keeps no copy of any chat.

## Connect once

Use local Codex with the [europenny binary](SETUP.md) on your PATH. Skip the Claude Code plugin if you only use Codex.

Choose the folder before running the command. If you already use Claude Code, use the **exact same absolute path** as its plugin's `data_dir`. The example uses `$HOME/papers`. A typo in full mode can create a second, empty record.

For reading and filing, including imports and changes to the record, run this in a terminal or PowerShell:

```sh
codex mcp add europenny -- europenny mcp serve --data "$HOME/papers" --profile full
```

For questions only, use this line instead. Read-only mode leaves the folder untouched, so it needs an existing record and collects no chats:

```sh
codex mcp add europenny -- europenny mcp serve --data "$HOME/papers" --profile read-only
```

If your Codex home is not `~/.codex`, add `--env CODEX_HOME="$CODEX_HOME"` before the two dashes: Codex does not hand that variable to the server by itself.

This registers the server for all projects. Both profiles can return private information, including excerpts from chats in the folder. What a tool returns in a conversation goes to that client's model.

Then open a new chat and say "set up Penny": Codex asks europenny how far things are, also whether this registration names the right folder, and takes you through the rest. This needs the full profile.

Check the registration with `codex mcp get europenny`. If the desktop app cannot find the program, use the absolute path of the executable in place of the second `europenny`. Restart Codex, open a fresh chat and ask for a read:

> Use europenny's overview. Tell me which areas are covered and whether any sources are behind. Change nothing.

If the record looks empty, compare the configured paths before filing anything. Remove a wrong registration with `codex mcp remove europenny`, then add the correct one.

## Teach Codex when to look

Codex runs no europenny hook, so a pointer in your own instructions matters more here than in Claude Code. Codex reads `AGENTS.md` in its home folder (normally `~/.codex/AGENTS.md`) in every project. Add this block at the end, or ask Codex to; the rules for an assistant that does it are under "What the guided start covers" in [SETUP.md](SETUP.md):

```markdown
<!-- europenny -->
My decisions, preferences, projects, papers and the work of earlier chats, at work and at home, are kept in europenny (MCP server `europenny`). Look there before you ask me for them, search the disk for them, or advise, draft or plan for me. What I decide or tell you about myself belongs there, in the way its tools describe. Before you write to your own memory: what matters only once its subject comes up belongs in europenny, a wish about how it is done too. Your own memory takes only what must hold in every chat before any lookup, and technical facts about the machine or a repo. Never both. If its tools are missing in a chat, say so.
<!-- /europenny -->
```

The optional [europenny skill](../codex/skills/europenny/SKILL.md) helps Codex find the relevant project, tell a proposal from a decision and check how current the evidence is. The server works without it. Copy the folder `codex/skills/europenny` of this repository into your Codex home under `skills/` (normally `~/.codex/skills/europenny/SKILL.md`), or ask Codex:

> Use $skill-installer to install https://github.com/paulmbaron/europenny/tree/main/codex/skills/europenny

Restart Codex. Try a question about a subject already on file:

> $europenny What did I decide about returning the car early? Check the latest offer against my condition. Cite the decision and the offer, and flag anything still unreviewed.

## How your Codex chats are read

- **Found, not configured.** A sweep looks for `sessions` and `archived_sessions` in the Codex home (`CODEX_HOME`, else `~/.codex`). When they are there it remembers the folder and the time. Codex's own files are only ever read.
- **When.** Codex runs no europenny hook. A sweep runs beside the server when Codex has connected to it with the full profile, unless one ran in the last ten minutes, and with every Claude Code chat if you use the plugin. What you type after that is taken in when any open chat with the full profile, in Codex or Claude Code, next looks something up (at most once a second); that answer already has it, or says that it may be missing. A second lookup within the same second can miss the newest words without saying so. Nothing runs in between. `europenny session sweep --data <folder> --report` runs one now. If you switched on that europenny catches up in the background ([UNATTENDED.md](UNATTENDED.md)), a chat in Codex starts that run too; the run itself is a session of Claude Code, which has to be installed and signed in.
- **From when.** What you typed before europenny first found Codex is not read until you say so. Say how many days back you want ("read my chats of the last 30 days"), or run `europenny setup --data <folder> --past-days 30`. This works without Claude Code too. To have everything read, however old, name the folder: `roots = ["C:/Users/you/.codex/sessions"]` under `[sessions]`. Naming roots switches the learning of Claude Code's folders off, so name those as well; they are then read whole too.
- **Only what you typed can be quoted.** It is taken from what Codex marks as user input. The context an editor adds before your request, the quoted question before an answer, and tagged blocks are not your words. Turns an automation started are left out and counted, and so are turns copied from the chat a fork came from. Threads started by a subagent, by `codex exec` or by another program are not read. A decision quoted from a message of more than 1,000 characters waits for your yes, because Codex does not mark a paste; a shorter paste cannot be told from typing.
- **What you take back does not count.** When you set a chat back, the words of those turns are no longer shown, found or quoted, also when they were copied before. They stay in the copy on your disk until you delete it with `europenny session forget`, which covers every file of the chat, also one it goes on in later. A decision already noted from them stays: say so if it no longer holds.

## How a chat knows itself

Codex names the thread and the turn beside every tool call (`_meta.threadId` and `x-codex-turn-metadata.turn_id`); the model does not write them. europenny uses them only to find the file: session `current` is the one transcript of that thread that holds the turn. The quote is then checked in that file like any other. When no file or more than one fits, when Codex is left out, or when a subagent or `codex exec` runs the thread, the call is refused with the reason, and nothing is guessed. A chat Codex keeps no file of cannot be noted.

Codex sends the thread since [April 2026](https://github.com/openai/codex/pull/18093) (first release 0.123.0). An older Codex cannot note its own chat; the copy and a later session still work. The field is not documented as stable, and [a proposal](https://github.com/openai/codex/pull/31328) to stop sending it to servers you add yourself is open: europenny would then say that the client did not name the chat.

## What carries over

| | In Codex |
|---|---|
| Look up a project, decision, paper, payment or deadline | Yes. Read again when another client is working on the record. |
| File a letter, index a document, import a statement | Yes, with the full profile. |
| What you decide in a Codex chat | Noted by that chat in the same turn, with your exact words (`session_digest` and `session_note` with session `current`), and seen by every other open chat at its next lookup. What it does not note is copied, and a later session in either client notes it. |
| Files a chat wrote, by an edit or a command, folders, published pages (`recent_work`) | Yes. Not what its subagents wrote. |
| A brief when a chat starts | In the server's instructions, as the last sweep stored it (full profile). The names of your areas and active projects go into every Codex chat with it. How much of it the model sees is up to Codex; ask for the overview when in doubt. |
| Registering at the start, before a compaction and at the end | No hooks: sweeps do it. |
| A chat Codex has compressed (`.jsonl.zst`, after some days) | Yes, as the same chat: nothing is read twice, and notes stay valid. |
| Codex in the cloud, or on another computer | No. |

## When Codex changes

The format of Codex's files is internal to it. europenny reads the two shapes found in the public source of openai/codex as of 2026-12-22 (commit `faa74c6`). A file it cannot read is listed as unreadable with the reason, in `overview` too, and so is a chat of which no message can be taken as yours; a line of a kind it does not know is counted, and the chat's digest says so.

## Disconnect

Run `codex mcp remove europenny`, and remove the skill's folder and the block in `AGENTS.md` from your Codex home if you added them. Restart Codex. As long as europenny runs for another client, Codex chats are still read: set `leave_out` as above to stop that. The folder with your papers stays; `europenny session forget <session> --data <folder>` deletes the copy of one chat.

See the [Codex MCP guide](https://developers.openai.com/codex/mcp/) and [skills guide](https://developers.openai.com/codex/skills/) for client configuration.
