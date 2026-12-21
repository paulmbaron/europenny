# Setting europenny up with Claude Code

Two steps, once.

## 1. The binary on your PATH
Either download the archive for your system from the [releases page](https://github.com/pmb0ss/europenny/releases), check it against `SHA256SUMS`, and put `europenny` (`europenny.exe` on Windows) into a folder on your PATH; or build it:

```
cargo install --locked --git https://github.com/pmb0ss/europenny europenny-cli
```

Building needs Rust 1.89 or newer and a C compiler (the bank store's SQLite is compiled in). `europenny --version` checks that it is found.

After an upgrade, restart the chats that are open: their server is still the older one, and it refuses a `decisions.md` with fields it does not know.

## 2. The plugin
```
claude plugin marketplace add pmb0ss/europenny
claude plugin install europenny@europenny
```

Claude Code asks one question: the data folder. Name the folder for your papers. A new folder is fine as long as the folder it sits in exists; europenny sets it up on first use, and the first chat says that it was created just now, so a mistyped path shows at once.

## What is kept from the moment you install it
From then on, what you type in every Claude Code chat of this Claude Code configuration folder, in every project, is copied into the data folder (`_europenny/sessions/raw/`), secrets you type included, together with a shortened piece of the assistant's text per turn. The copy lets europenny read a chat after Claude Code has deleted its transcript. To keep no copy, put this into `_europenny/europenny.toml` in the data folder; the chats are still registered and read while their transcripts exist:

```toml
[sessions]
archive = false
```

## What then happens on its own
- **Each chat registers itself.** At its start a hook runs `europenny session mark`. The chat learns its session id and a short brief: the areas and the number of subjects europenny holds, the active projects, how many chats are not yet read and where the bank data ends. Counts and names only: deadlines, findings and follow-ups of an area are asked from the tools when the chat is about that area. A chat that cannot be registered says so in that first line, with the reason and the one thing that fixes it.
- **The chat archive fills.** A quiet background sweep at each start and at each end folds the registrations into the queue, finds chats no hook reported and keeps the copy described above; the end sweep leaves the next chat a brief that is up to date.
- **Before a compaction and at the end** the chat is registered again.
- **The transcripts folders are learned, not configured.** Each chat tells europenny where Claude Code keeps its transcripts (the folder `projects` two levels above the chat's file). Up to 8 such folders are remembered in `_europenny/sessions/transcript-root.json`, each with the time it was learned; one that no longer exists is dropped, and when it is learned again it gets its first time back where that is known. The moment each chat is read from is fixed on its queue entry when it is registered, so losing or rebuilding this file never shows a chat more or less of itself.
- **Past chats are not read.** From a learned folder europenny takes what was typed from the moment it learned it on: neither the chats from before the install nor, in an older chat resumed later, the messages typed before the install are read, archived or searchable; what the assistant wrote before it is not kept either, also not as the question a later "Yes." answers. Such a chat's digest says how many earlier messages it leaves out. An archive file written by a europenny version from before this rule may still hold such earlier messages on disk: they are hidden whenever europenny reads it, and `europenny session forget <session id>` (try `--dry-run` first) removes that chat's archive file.
- **The MCP server** gives each chat the tools; the skill says when to use them.

Nothing is written outside the data folder, and nothing goes over the network.

## Reading the chats from before the install
Name the transcripts folder in `_europenny/europenny.toml`. A folder named there is read whole, past chats included, and learning stops: name every folder you want read.

```toml
[sessions]
roots = ["C:/Users/you/.claude/projects"]
```

The next sweep (at the next chat's start, or `europenny session sweep --data <folder> --report`) queues every chat in it.

## Check that it works
- Start a new chat and ask it which session id europenny gave it. It answers with the id from its first line; a chat that is not registered names the reason and the fix instead.
- `europenny session queue --data <folder>` lists the chats registered so far, the new one included.

## Taking it out
```
claude plugin uninstall europenny@europenny
claude plugin marketplace remove europenny
```

On the route without the plugin, remove the europenny entries from the hooks in `~/.claude/settings.json` and run `claude mcp remove --scope user europenny`.

Then delete the binary. The data folder stays as it is: plain files that are yours and readable without the tool. The copies of what you typed stay in `_europenny/sessions/raw/` until you delete them; `europenny session forget <session> --data <folder>` deletes the copy of one chat (with `--dry-run` it only says what it would remove).

## Without the plugin
Register the server for every project:

```
claude mcp add --scope user europenny -- europenny mcp serve --data <folder>
```

and add the hooks to `~/.claude/settings.json`, with the absolute path of your data folder in place of `<folder>`. On Windows write that path with forward slashes (`C:/Users/you/papers`) or with doubled backslashes (`C:\\Users\\you\\papers`): a single backslash is not valid in JSON.

```json
{
  "hooks": {
    "SessionStart": [{ "hooks": [
      { "type": "command", "command": "europenny", "args": ["session", "mark", "--data", "<folder>"], "timeout": 10 },
      { "type": "command", "command": "europenny", "args": ["session", "sweep", "--data", "<folder>", "--quiet"], "async": true, "timeout": 120 }
    ] }],
    "PreCompact": [{ "hooks": [
      { "type": "command", "command": "europenny", "args": ["session", "mark", "--data", "<folder>"], "timeout": 10 }
    ] }],
    "SessionEnd": [{ "hooks": [
      { "type": "command", "command": "europenny", "args": ["session", "mark", "--data", "<folder>"], "timeout": 10 },
      { "type": "command", "command": "europenny", "args": ["session", "sweep", "--data", "<folder>", "--quiet"], "async": true, "timeout": 120 }
    ] }]
  }
}
```

The skill is `plugin/skills/europenny/SKILL.md` in this repository; copy its folder to `~/.claude/skills/europenny/`.

## When Claude Code changes
The transcript format of Claude Code is internal to it and may change without notice. europenny reads it tolerantly. A transcript it cannot read is reported as unreadable, with the reason, in `session_queue` and the overview, and stays in the queue until a newer europenny can read it; europenny does not guess what was said. A hook input it cannot read registers nothing and says so in one line; the chat goes on as usual.
