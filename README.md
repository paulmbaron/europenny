# europenny

**Your AI assistant forgets everything when the chat ends. europenny is the part that doesn't.**

You worked on something with one chat this morning. This afternoon a new chat cannot find the file, asks what you already answered, and advises you to do what you ruled out last week. Switch to another assistant and you start from zero.

europenny gives all your chats one memory, in a folder on your own machine. Your papers, your decisions, your projects and the work of earlier chats are there when the next one starts.

- **"Where did we put that?"** A new chat can look up which files, folders and repositories other chats worked on, when, and what you wanted there. What you show a chat or paste into it counts as well as what it writes.
- **"We decided that already."** What you decide is kept in your own words, with the date. Change your mind and the new answer replaces the old one, which stays in the history. Tell one chat that a bill is paid, and no other chat calls it overdue.
- **"What does my contract say?"** Drop in a photo, a PDF or a letter. It becomes a short plain text sheet, each fact with its source, and the original is filed next to it.
- **"Is that still true?"** Papers are checked against each other and against your bank bookings: a fee that went up, a payment that was skipped, a deadline that is close.
- **"I can't see that."** When something was not read or lies outside its view, it says so. It does not say "nothing found".

It is a small program without a model of its own and without network access. Your assistant does the reading and thinking; europenny keeps, checks and finds.

## Not tied to one assistant

The record is a folder of markdown files and a local database, not a vendor's memory feature. The tools speak MCP, so assistants that can start a local MCP server can share it: decide something in one, and the other knows.

| | Claude Code | Codex | Other MCP clients |
|---|---|---|---|
| Look up papers, decisions, projects, deadlines, earlier work | yes | yes | yes |
| File papers, check them, import bank data | yes | yes | yes |
| Its chats and the files they worked on are remembered by themselves | yes | yes, chats on this computer | not yet |
| Its decisions are recorded with your own words as proof | yes, in the same chat | yes, by a later chat in either client | not yet |
| Starts each chat with a brief | yes | in the server's instructions; how much the model sees is up to Codex | ask for the overview |

Setup: [Claude Code](docs/SETUP.md), [Codex](docs/CODEX.md), [Gemini CLI, opencode, pi, Cursor, Copilot CLI](docs/CLIENTS.md). Tested in use with the first two; the third guide says what was tried for the others. If you stop using europenny, the markdown stays readable without it.

## What that looks like

A decision, weeks later, in another chat:

```
auto/lease-early-return: "I changed my mind about the car. We return it early if the fee stays under 1,000 euros." (the person, 2026-11-28)
superseded: "No. We keep the car until the lease ends in 2029." (the person, 2026-11-03)
```

A gym contract against the bank account:

```
MISMATCH: monthly_fee 44.90 on the card, booked 49.90 EUR
```

Both come from the invented data in `fixtures/`, shortened. To run them and the rest yourself: [docs/DEMO.md](docs/DEMO.md).

## Install

**What it keeps, before you install.** From the install on, what you type or paste in every Claude Code and Codex chat on this computer, in every project, is copied into your data folder, passwords and keys included. It stays on your machine. `leave_out = ["codex"]` under `[sessions]` leaves Codex out. To keep no copy at all, create the file `_europenny/europenny.toml` in the folder for your papers before step 2, with these two lines:

```toml
[sessions]
archive = false
```

1. The program. macOS and Linux, in a terminal:

```
curl -fsSL https://raw.githubusercontent.com/pmb0ss/europenny/main/install.sh | sh
```

Windows, in PowerShell:

```
irm https://raw.githubusercontent.com/pmb0ss/europenny/main/install.ps1 | iex
```

2. For Claude Code, the plugin, in a new terminal, with the folder for your papers (a new one is fine):

```
claude plugin install europenny --marketplace pmb0ss/europenny --config data_dir="$HOME/papers"
```

For Codex, follow `docs/CODEX.md` instead of step 2. For Gemini CLI, opencode, pi, Cursor, Copilot CLI and other MCP clients follow `docs/CLIENTS.md`.

Then just start a chat and drop a paper in. On macOS and Linux the script may print a PATH line to add to your shell profile first.

The other way to get the program, on any system with Rust 1.89 or newer and a C compiler:

```
cargo install --locked --git https://github.com/pmb0ss/europenny europenny-cli
```

Or paste the link of this repository into a Claude Code chat and ask it to install europenny with `docs/SETUP.md`.

`docs/SETUP.md` says what is kept in detail, how to turn the copy off later and how to take the tool out again.

Details, other MCP clients and the data folder layout: `docs/SETUP.md`. Every command describes itself with `europenny --help` and `europenny <command> --help`; every reporting command takes `--json`.

## How it works underneath

- **The session reads, europenny files.** The assistant reads a photo or PDF and drafts a fact sheet. europenny checks the draft (schema, vocabulary, contradictions with the subject's other sheets, payment facts against the bank, the page count of a PDF against what the draft says was read), then moves the originals out of the inbox, or copies them from wherever they lie, and writes the sheet all or nothing, under an OS file lock, with a manifest that recovery follows after a crash.
- **Facts carry a source and a level.** `document` beats `user` (the person said so) beats `estimate`. Two different values at the same level are a conflict until a later sheet supersedes one or the person decides. A difference that changes nothing, such as a cent of rounding, is settled quietly and stays traceable.
- **One search over everything.** Sheets, bookings, decisions, projects, the files the chats worked on and the person's own typed words are one ranked list, each thing once. The assistant may ask in several wordings and languages at once.
- **The bank decides for money.** CSV exports come in through a profile per bank layout (TOML, data, not code). europenny finds recurring series and reports missed payments, price changes, new series, duplicates and returned debits, and says where the bank data ends instead of calling a payment missing that it cannot check.
- **Decisions only with the person's words.** A decision read from a chat is recorded only with an exact quote of a message the person typed, checked against the transcript. To keep those words after the client deletes old transcripts, europenny archives what the person typed or pasted in every registered chat into the data folder. A paste is kept as text from elsewhere, never as the person's words. Secrets are included; `[sessions] archive = false` turns the copy off (`docs/SESSIONS.md`).
- **Attended and unattended runs.** `europenny mcp serve --profile full|read-only|unattended` decides which tools the server offers at all. An overnight run gets no tool to approve sheets, answer findings or repair leftovers (`docs/UNATTENDED.md`).
- **No model, no network.** The dependency tables of `crates/*/Cargo.toml` hold no HTTP client and no model SDK; the MCP server speaks over stdin and stdout only.

## What it does not prove

- A fact marked `document` is the session's claim about the document. europenny compares it with other documents and the bank; it cannot read the document itself.
- A new sheet stays unreviewed until the person approves it.
- It is not shown yet that an assistant advises better with europenny than without. What was measured, and how: `docs/EVAL.md`.
- Chats are remembered by themselves for Claude Code and for Codex on this computer, not for cloud chats ([docs/CODEX.md](docs/CODEX.md)). Other clients read and file, but do not record decisions.
- A bill counts as paid when the person says so. The bank only hints at a possible payment.
- The page that distils the record into the person's current self is a design (`docs/PERSONA.md`). Of it only the start brief exists.
- Housekeeping needs a run. europenny calls no model, so chats are read and changed files looked at again in a chat, or in a nightly run you schedule yourself (`docs/UNATTENDED.md`). It has been tried twice on one real record, not over weeks.
- One bank profile ships (`profiles/de-c24`). A session can write a profile for another bank's CSV export; bank statements as PDF or paper are built but not offered to sessions yet (`docs/STATEMENTS.md`).
- Reading chats relies on the transcript formats of Claude Code and Codex, which are internal to those clients and may change. A transcript the parser cannot read is reported, never skipped silently.

## Read on

- `docs/DEMO.md`: a walkthrough on invented data
- `docs/VISION.md`: what the tool is for and what it must never become
- `docs/DECISIONS.md`: the design decisions, the alternatives, what they cost
- `docs/ARCHITECTURE.md`: layers, crates, acceptance cases, lessons
- `docs/SCHEMA.md`: the fact sheet format and the integrity rules
- `docs/SETUP.md`: installation and configuration; to update later, say "update europenny" in a chat
- `docs/BUILD-METHOD.md`: how it was built with coder and reviewer agents
- `docs/README.md`: every other document, with its status

Build and test: `cargo build --release`, `cargo test --workspace`.

This repository holds no personal data. Licence: MIT.
