# Setting europenny up with Claude Code

**What it remembers.** Potentially everything you type to your assistants, in Claude Code and Codex, in every project. The copy lies in the folder you name below, on your computer, and europenny sends it nowhere. "What is kept" below has the details. `leave_out = ["codex"]` under `[sessions]` leaves Codex out ([CODEX.md](CODEX.md)). If you want no copy at all, create the file `_europenny/europenny.toml` in that folder before step 2, with these two lines:

```toml
[sessions]
archive = false
```

An assistant that installs europenny for someone says this in a sentence before it starts, and that the copy can be turned off.

**1. The program.** One line. macOS and Linux, in a terminal:

```
curl -fsSL https://raw.githubusercontent.com/paulmbaron/europenny/main/install.sh | sh
```

Windows, in PowerShell:

```
irm https://raw.githubusercontent.com/paulmbaron/europenny/main/install.ps1 | iex
```

macOS and Linux: if the script prints an `export PATH=...` line, add it to your shell profile (`~/.zshrc`, `~/.bashrc` or `~/.profile`); without it neither you nor Claude Code finds the program.

**2. The plugin, with the folder for your papers.** One line in a new terminal; `papers` in your home folder is only an example:

```
claude plugin install europenny --marketplace paulmbaron/europenny --config data_dir="$HOME/papers"
```

**3. Open a new chat and say "set up Penny".** The assistant asks europenny how far things are and takes you through the rest, one step at a time. It can have the chats from before the install read, add the pointer described next, and have europenny catch up in the background. It asks before each of these, and you can stop at any point and say the same again later. Or just start a chat and talk as usual, or drop a paper in.

## What the guided start covers

**The pointer in your instructions.** Claude Code reads `~/.claude/CLAUDE.md` at the start of every chat. The plugin works without a word there, but instructions of yours that send chats to other notes would win over it. Ask a chat to add this block, or paste it yourself:

```markdown
<!-- europenny -->
My decisions, preferences, projects, papers and the work of earlier chats, at work and at home, are kept in europenny (MCP server `europenny`). Look there before you ask me for them, search the disk for them, or advise, draft or plan for me. What I decide or tell you about myself belongs there, in the way its tools describe. Before you write to your own memory: what matters only once its subject comes up belongs in europenny, a wish about how it is done too. Your own memory takes only what must hold in every chat before any lookup, and technical facts about the machine or a repo. Never both. If its tools are missing in a chat, say so.
<!-- /europenny -->
```

An assistant that sets europenny up shows the block and adds it only on a yes, at the end of the file, once: the block of an earlier version between these two marks is replaced, not repeated. It also names the lines already there that send chats to older notes for the same things, and changes none of them unasked. europenny itself never touches this file. When you ask how far the set-up is, it only looks whether the two marks are in it and whether the block between them is still the one of an earlier version. Then the assistant offers you the present one; a block you wrote or changed yourself is left alone.

**Your earlier chats.** Until you say so, nothing from before the install is read. Say how many days back you want, up to 365, and europenny reads the chats of that time too and copies what you typed in them, like in any other chat. "Reading the chats from before the install" below has the details.

**Catching up in the background.** A chat that noted nothing waits until somebody reads it, and so does a new or changed file in the data folder. With `europenny nightly --data <folder> --at-start` that happens in the background: when a chat starts and others wait, or files are new or changed, at most every two days, your own assistant is started once more without a window and brings the record up to date. europenny itself calls no model and has no network access; it starts a script that lies in your own settings folder on this computer, never one from the data folder. The run uses your Claude plan or your API key, at most 3 US dollars each unless you set another limit. It is switched on for you on this computer only, `--at-start-off` ends it, and a computer that is on at night can use its scheduler instead ([UNATTENDED.md](UNATTENDED.md)).

**How far it is.** `europenny setup --data <folder>` prints the status the assistant sees, and changes nothing.

If you prefer, paste `https://github.com/paulmbaron/europenny` into a Claude Code chat and ask it to install europenny with `docs/SETUP.md`.

## More about the two lines

**The program.** The script takes the archive of the latest release for your system, checks it against `SHA256SUMS` and puts the program into `~/.local/bin` (Windows: `%LOCALAPPDATA%\Programs\europenny`). It starts the new program once before it replaces an older one, and needs no admin rights. On Windows it adds that folder to your PATH when it is missing; on macOS and Linux it prints the line for your shell profile and changes nothing itself. To look first, download the script and run it with `--dry-run` (Windows: set `$env:EUROPENNY_DRY_RUN = 1`).

There are ready-made programs for Linux and macOS on x86_64, macOS on Apple silicon and Windows. On another system, before the first release, or to build it yourself (Rust 1.89 or newer and a C compiler):

```
cargo install --locked --git https://github.com/paulmbaron/europenny europenny-cli
```

You can also take the archive from the [releases page](https://github.com/paulmbaron/europenny/releases) in a browser. The program is not signed, so Windows or macOS may then warn and refuse to start it. Compare the archive with `SHA256SUMS` first; if it matches, on Windows choose "More info" and "Run anyway" (or tick "Unblock" in the file's properties), on macOS run `xattr -d com.apple.quarantine <path to europenny>`. The two scripts above normally cause no such warning.

**The plugin.** The one line needs Claude Code 2.1.292 or later. With an older one, take two steps and then name the folder in a chat:

```
claude plugin marketplace add paulmbaron/europenny
claude plugin install europenny@europenny
```

`claude plugin install` in a terminal does not ask for the folder: name it with `/plugin configure europenny@europenny` inside a chat. `/plugin install europenny@europenny` inside a chat asks for it.

**The folder.** A new folder is fine as long as the folder it sits in exists; europenny sets it up on first use, with an `inbox` folder in it, and the first chat says that it was created just now, so a mistyped path shows at once. A folder that already holds your papers is fine too: europenny leaves them where they are and adds its own folders beside them. If it has an `inbox` folder with something in it, that one stays yours and europenny uses `europenny-inbox` (or `europenny-inbox-2`, and so on, when that one is in use too); the first chat names it. An `Eingang` of yours stays yours as well.

**A paper** (PDF, photo or saved mail) can lie in Downloads, on the Desktop, in a cloud drive or in the data folder, or be one you sent from your phone into a Claude Code chat. Tell the chat which file it is. europenny copies it and leaves the original where it is. A photo pasted into the chat may have no file: save it first. What you put into the inbox folder waits there until a chat files it, and is then moved.

## Updating
Say "update europenny" in a chat. The assistant installs the new program and the new plugin and shows you the result. Or do it yourself: run the install line from step 1 again (after a build with cargo, the cargo line), then

```
claude plugin marketplace update europenny
claude plugin update europenny@europenny
```

Then restart the chats that are open: they still work with the older version, and it may refuse files the newer one wrote (after 0.1.3 an older chat no longer notes anything once open work is on record). It says so, and changes nothing. If the version is still the old one after the install line, the new program is not ready for download yet: nothing is broken, try again later. Your folder, your settings and your records stay as they are.

**To hear of a new version,** turn on automatic updates for the plugin once: type `/plugin` in a chat, choose Marketplaces, then europenny, and turn auto-update on. Claude Code then fetches a new plugin by itself, and the next chat tells you that a new europenny is available, and once more after two weeks if you have not updated. europenny itself never looks on the internet, and it updates the program only when you say so.

## If something does not work
- **An error at each start of a chat that `europenny` is not found:** the program is not on the PATH Claude Code sees. Run `europenny --version` in a new terminal; when that works, restart Claude Code, else repeat step 1.

## What is kept from the moment you install it
From then on, what you type in every Claude Code chat of this Claude Code configuration folder, in every project, is copied into the data folder (`_europenny/sessions/raw/`), secrets you type included, what you paste as well (up to 64 KB per block), together with a shortened piece of the assistant's text per turn. The copy lets europenny read a chat after Claude Code has deleted its transcript. To keep no copy, add this to `_europenny/europenny.toml` in the data folder (leave what is in the file already); the chats are still registered and read while their transcripts exist:

```toml
[sessions]
archive = false
```

## What then happens on its own
- **Each chat registers itself.** At its start a hook runs `europenny session mark`. The chat learns its session id and a short brief: the areas and the number of subjects europenny holds, the active projects, how many chats are not yet read and where the bank data ends. Counts and names only: deadlines, findings and follow-ups of an area are asked from the tools when the chat is about that area. The very first chat on a new data folder also tells you, once, that europenny is on, which folder it uses, where the inbox is and that what you type is copied there. A chat that cannot be registered says so in that first line, with the reason and the one thing that fixes it.
- **A document you hand over is noticed with your message.** When you send a message that names a document by its path, a hook looks whether there is an entry for that path, and if not, reminds the assistant to take it in. A paper filed long ago and named at its old place is among these; the check then says that it is filed. The hook reads that message and looks at the file's date and the entry it would have, for half a second at most; it stores nothing. Codex has no such hook: there the skill alone asks for it.
- **The chat archive fills.** A quiet background sweep at each start and at each end folds the registrations into the queue, finds chats no hook reported and keeps the copy described above; the end sweep leaves the next chat a brief that is up to date.
- **Before a compaction and at the end** the chat is registered again.
- **The transcripts folders are learned, not configured.** Each chat tells europenny where Claude Code keeps its transcripts (the folder `projects` two levels above the chat's file). Up to 8 such folders are remembered in `_europenny/sessions/transcript-root.json`, each with the time it was learned; one that no longer exists is dropped, and when it is learned again it gets its first time back where that is known. The moment each chat is read from is fixed on its queue entry when it is registered, so losing or rebuilding this file never shows a chat more or less of itself.
- **Past chats are not read until you say so.** From a learned folder europenny takes what was typed from the moment it learned it on: neither the chats from before the install nor, in an older chat resumed later, the messages typed before the install are read, archived or searchable; what the assistant wrote before it is not kept either, also not as the question a later "Yes." answers. Such a chat's digest says how many earlier messages it leaves out. An archive file written by a europenny version from before this rule may still hold such earlier messages on disk: they are hidden whenever europenny reads it, and `europenny session forget <session id>` (try `--dry-run` first) removes that chat's archive file. A decision such a version recorded may hold the assistant's earlier words the same way: no view shows them, and `europenny session context --data <folder>` lists those records by id (`--remove` deletes the words from them).
- **Codex is found.** The sweep also looks for Codex's folder, remembers it with the time in `_europenny/sessions/clients.json`, and reads its chats from then on ([CODEX.md](CODEX.md)).
- **The MCP server** gives each chat the tools; the skill says when to use them.

Nothing is written outside the data folder, and nothing goes over the network.

## The names of the folders
A new data folder gets `inbox` for what waits (`europenny-inbox`, `europenny-inbox-2` and so on when you have an `inbox` with something in it) and a folder `sheets` inside each top folder. The names stand in `_europenny/europenny.toml` and can be others; settings you wrote into that file before the first start stay as they are, the table is added behind them. europenny also keeps its own record of the names in `_europenny/folders.json`, which you never edit: when the settings file is lost or replaced, the folders stay the ones they were. It also holds what the inbox was called before, so that a write cut off there is still found and undone; nothing else is taken from an earlier inbox. A data folder used before there was such a record, without the table, keeps `eingang` and `akten`. Used before means that `_europenny` holds more than these two files, that a europenny sheet lies in an `akten` folder, or that a write was cut off in `eingang`: an `Eingang` or `Akten` folder of your own does not count. Files are only ever moved out of the inbox named this way. Until a new folder has its names nothing is written into it, and a run without you does nothing in a folder that was never set up. When the names cannot be told, because one of the two files is damaged, every tool says so; a table with both names always settles it:

```toml
[folders]
inbox = "inbox"
sheets = "sheets"
```

Change a name only together with the folders on disk, and restart the open chats.

## Reading the chats from before the install
Say in a chat how far back you want it, for example "read my chats of the last 30 days". The assistant calls `setup` with `past_days`; in a terminal it is:

```
europenny setup --data <folder> --past-days 30
```

This moves back the time from which chats are read, in Claude Code and in Codex, and never forward: a smaller number later takes nothing away. A chat that was already noted stays as it is, and a client you leave out stays out. Then europenny looks for the chats and says how many wait. It reads about 32 MB per sweep, so with many chats the rest follows when the next chats start. An assistant, or a run in the background, then notes what matters in them.

To have everything read, however old, name the transcripts folder in `_europenny/europenny.toml`. A folder named there is read whole, past chats included, and learning stops: name every folder you want read.

```toml
[sessions]
roots = ["C:/Users/you/.claude/projects"]
```

The next sweep (at the next chat's start, or `europenny session sweep --data <folder> --report`) queues every chat in it. For Codex name `<codex home>/sessions`, and `<codex home>/archived_sessions` when you archive chats there.

## Check that it works
- Start a new chat and ask it which session id europenny gave it. It answers with the id from its first line; a chat that is not registered names the reason and the fix instead.
- `europenny session queue --data <folder>` lists the chats registered so far, the new one included.

## Taking it out
```
claude plugin uninstall europenny@europenny
claude plugin marketplace remove europenny
```

On the route without the plugin, remove the europenny entries from the hooks in `~/.claude/settings.json` and run `claude mcp remove --scope user europenny`.

Take the block between the two `europenny` marks out of `~/.claude/CLAUDE.md` if you added it. If europenny catches up in the background, end that with `europenny nightly --data <folder> --at-start-off`; the small folder it was kept in ([UNATTENDED.md](UNATTENDED.md) says where) can go too. Then delete the binary. The data folder stays as it is: plain files that are yours and readable without the tool. The copies of what you typed stay in `_europenny/sessions/raw/` until you delete them; `europenny session forget <session> --data <folder>` deletes the copy of one chat (with `--dry-run` it only says what it would remove).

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
    "UserPromptSubmit": [{ "hooks": [
      { "type": "command", "command": "europenny", "args": ["session", "mark", "--data", "<folder>"], "timeout": 5 }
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

The plugin's own hook also names the plugin's version (`--plugin-version`), so that a chat can say when the program is older. Hooks written by hand need no version.

The skill is `plugin/skills/europenny/SKILL.md` in this repository; copy its folder to `~/.claude/skills/europenny/`.

## When Claude Code changes
The transcript format of Claude Code is internal to it and may change without notice. europenny reads it tolerantly. A transcript it cannot read is reported as unreadable, with the reason, in `session_queue` and the overview, and stays in the queue until a newer europenny can read it; europenny does not guess what was said. A hook input it cannot read registers nothing and says so in one line; the chat goes on as usual.
