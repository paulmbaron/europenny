# Use europenny with Gemini CLI, opencode, pi, Cursor and Copilot CLI

For Claude Code see [SETUP.md](SETUP.md), for Codex [CODEX.md](CODEX.md). Every other assistant that can start a local MCP server needs two things: the server, and a pointer in the instructions it reads in every project.

**What works.** Looking things up, filing papers and importing bank data work through the tools. What does not work yet: europenny does not read the chats of these clients, so what you type there is not copied, and a decision made there is not recorded. Tell it to a Claude Code or Codex chat when it should last. Catching up in the background ([UNATTENDED.md](UNATTENDED.md)) starts with a chat in Claude Code, or with one in any client whose server has the full profile when Codex keeps its chats on this computer.

## 1. The server

Install the [program](SETUP.md) first. Use the same absolute folder in every client; `$HOME/papers` is an example. A typo can create a second, empty record.

| Client | Command in a terminal |
|---|---|
| Gemini CLI | `gemini mcp add -s user europenny europenny mcp serve --data "$HOME/papers"` |
| opencode | `opencode mcp add europenny -- europenny mcp serve --data "$HOME/papers"` |
| pi | `pi mcp add europenny -- europenny mcp serve --data "$HOME/papers"` |
| Copilot CLI | `copilot mcp add europenny -- europenny mcp serve --data "$HOME/papers"` |
| Cursor | no command; see below |

For questions only, add `--profile read-only` at the end; the folder must then exist already. `gemini mcp list`, `opencode mcp list` and `pi mcp list` show whether the server connects; `copilot mcp list` shows only that it is registered. Gemini CLI starts no server in a folder you have not marked as trusted.

Cursor reads `~/.cursor/mcp.json`. Add the entry to the servers already there, with the full path of your folder:

```json
{
  "mcpServers": {
    "europenny": {
      "command": "europenny",
      "args": ["mcp", "serve", "--data", "/home/you/papers"]
    }
  }
}
```

## 2. The pointer

```markdown
<!-- europenny -->
My decisions, preferences, projects, papers and the work of earlier chats, at work and at home, are kept in europenny (MCP server `europenny`). Look there before you ask me for them, search the disk for them, or advise, draft or plan for me. This chat cannot record a decision there: when I settle something that should last, remind me once to tell it to a Claude Code or Codex chat. If its tools are missing in a chat, say so.
<!-- /europenny -->
```

| Client | Where it goes |
|---|---|
| Gemini CLI | `~/.gemini/GEMINI.md` |
| opencode | `~/.config/opencode/AGENTS.md`, but see the note |
| pi | `~/.pi/agent/AGENTS.md` |
| Copilot CLI | `~/.copilot/copilot-instructions.md` |
| Cursor | Customize, then Rules, as a User Rule. For its terminal program, a file in `~/.grok/` |

**opencode and `CLAUDE.md`.** Without an `AGENTS.md` of its own, opencode reads `~/.claude/CLAUDE.md`. Creating the file ends that, and your other instructions there no longer reach it. If you use a `CLAUDE.md` with the block from [SETUP.md](SETUP.md), leave opencode as it is.

An assistant that does this for you follows the rules under "What the guided start covers" in [SETUP.md](SETUP.md): show the block, add it only on a yes, at the end, once.

## How far this is checked

On 2026-12-23, on Windows, with invented papers: Gemini CLI 0.74.1, opencode 1.19.5 and pi 1.11.0 connected to the server; Copilot CLI 1.0.129 registered it. Cursor and all places for the pointer are taken from each maker's documentation, not tried, and no question was put to a model. These clients change quickly; when a path is wrong, please open an issue.

## Taking it out

`gemini mcp remove -s user europenny`, `pi mcp remove europenny`, `copilot mcp remove europenny`; for opencode and Cursor delete the entry from the settings file. Then delete the block between the two marks.
