# Use europenny with Codex

A decision recorded in Claude Code can guide the next Codex chat. A letter filed in Codex appears on the same subject card in Claude Code. Both clients use the same local folder. Each starts its own copy of the program.

## Connect once

Use local Codex with the [europenny binary](../README.md#quickstart) on your PATH. Skip the Claude Code plugin step if you only use Codex.

Choose the folder before running the command. If you already use Claude Code, use the **exact same absolute path** as its plugin's `data_dir`. The example below uses `$HOME/papers`. A typo in full mode can create a second, empty record.

This registers a user-level server across projects. Both profiles can return private information, including excerpts from chats already archived in the folder. Tool results used in a conversation enter that client's model context. No Codex chat archive or hooks are installed.

For reading and filing, including imports and changes to the record, run this in a terminal or PowerShell.

```sh
codex mcp add europenny -- europenny mcp serve --data "$HOME/papers" --profile full
```

For questions only, use this line instead. Read-only mode leaves the folder untouched and requires an existing record.

```sh
codex mcp add europenny -- europenny mcp serve --data "$HOME/papers" --profile read-only
```

Check the registration with `codex mcp get europenny`. If the desktop app cannot find the program, use the absolute path of the executable in place of the second `europenny`. Restart Codex and open a fresh chat. Registration alone does not test the connection. Ask for a read.

> Use europenny's overview. Tell me which areas are covered and whether any sources are behind. Change nothing.

If the record looks empty, compare the configured paths before filing anything. Remove a wrong registration with `codex mcp remove europenny`, then add the correct one.

## Teach Codex when to look

The optional [europenny skill](../codex/skills/europenny/SKILL.md) helps Codex find the relevant project, distinguish a proposal from a decision and check how current the evidence is. The server works without it. Ask Codex to install the skill.

> Use $skill-installer to install https://github.com/pmb0ss/europenny/tree/main/codex/skills/europenny

Alternatively, copy the `codex/skills/europenny` directory from this repository into your Codex home under `skills/` (normally `~/.codex/skills/europenny/SKILL.md`). Restart Codex. Try a question about a subject already on file.

> $europenny What did I decide about returning the car early? Check the latest offer against my condition. Cite the decision and the offer, and flag anything still unreviewed.

## What carries over

| Operation | Codex through MCP |
|---|---|
| Look up a project, decision, paper, payment or deadline | Read the shared record. Refresh it when another client is working. |
| File a new letter or index a document | Use the full profile. Checks and receipts work across clients. |
| Process a registered Claude Code chat | The full profile can note it against that chat's own messages and stamp. |
| Save something typed in this Codex chat as a quoted decision | Use the optional prompt hook and full profile. MCP alone has no source for the words typed here. |
| Receive a brief automatically at chat start | The Claude plugin provides this in Claude Code. In Codex, ask for an overview or use the skill. |

Do not point `[sessions] roots` at Codex history or reuse a Claude session ID. The [session reader](SESSIONS.md) checks quotes against a supported transcript. The MCP connection works without reading Codex history.

## Save a decision during a Codex chat

Optional. Install the skill above and check `europenny session codex-prompt --help` first. The original 0.1.0 binary does not have this command. Use the same build with hook support for the hook and Codex MCP server.

**What the hook sees.** A user-level [UserPromptSubmit hook](https://learn.chatgpt.com/docs/hooks) receives prompts across local Codex projects. It reads them in memory and returns a short-lived receipt for an eligible turn. It writes no prompt, transcript or queue entry. Codex's own history and model processing still apply.

**What gets saved.** Codex selects a clear personal decision and calls `session_note` during that turn. The server checks the receipt and exact quote before writing a decision, note and area log. The whole selected message is kept. Use a single standalone line of 20 to 300 characters without angle brackets or a trailing question mark. Keep secrets out of it. For example, “I will only consider jobs in Berlin.” A later decision in the same area and topic supersedes it, even in a chat that lasts days. A short “yes” needs a self-contained restatement. Check the result with `decisions`.

The check establishes a text match. Codex still judges intent and topic. Anyone who can invoke the hook or read its key can issue a receipt. Use only with trusted local processes and a private key per record, outside the papers folder and any repository. Never paste the key into a chat.

1. Make a private 32-byte random key once. For example, in PowerShell 7.2 or newer with an existing private Codex home, use the following. On macOS or Linux, `(umask 077; set -C; openssl rand 32 > "$HOME/.codex/europenny.key")` also works.

```powershell
$key = Join-Path $HOME '.codex/europenny.key'
$stream = [IO.File]::Open($key, [IO.FileMode]::CreateNew)
try { $stream.Write([Security.Cryptography.RandomNumberGenerator]::GetBytes(32)) }
finally { $stream.Dispose() }
```

2. Register the server with the path to the key. Use your existing data folder.

```sh
codex mcp add europenny --env "EUROPENNY_CODEX_KEY_FILE=$HOME/.codex/europenny.key" -- europenny mcp serve --data "$HOME/papers" --profile full
```

3. Merge this entry into `hooks.json` in your Codex home, keeping any existing hooks. Use trusted absolute paths, quoting them for your shell when needed. On Windows, forward slashes work in JSON.

```json
{
  "hooks": {
    "UserPromptSubmit": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "/absolute/path/europenny session codex-prompt --key-file /absolute/path/europenny.key",
            "timeout": 6
          }
        ]
      }
    ]
  }
}
```

4. Restart Codex, open `/hooks` in Codex CLI, review the exact command and trust it if correct. Until then Codex skips the hook. If there is no receipt or the quote check fails, the decision is not saved. Never run the hook manually to reconstruct a missed turn.

## Disconnect

Disable the optional hook in `/hooks` and remove only its entry if installed. Run `codex mcp remove europenny`. If you installed the skill, remove only that skill from your Codex skills directory. Restart Codex. Leave the data folder in place for other clients.

See the [Codex MCP guide](https://developers.openai.com/codex/mcp/) and [skills guide](https://developers.openai.com/codex/skills/) for client configuration.
