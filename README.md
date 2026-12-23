<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/img/penny-dark.svg">
    <img src="docs/img/penny-light.svg" width="100%" alt="Pixel art: Theo talks. An idea, a letter and a folder drift to a floating copper penny with a bow tie and a notepad. Three screens draw from it.">
  </picture>
</p>

# europenny

**You already told Claude. Why are you telling Codex again?**

Meet Penny, the quiet executive assistant behind your AI agents. She takes notes while you talk: the idea you dropped in passing, what you decided on Tuesday, where you saved that file, what the letter said. Tell Claude Code something, and a Codex chat you already have open can look it up moments later.

Penny does not give advice. She makes sure that whoever does has read the file.

[Install](#install) · [Try it on invented data](docs/DEMO.md) · [How it works](#under-the-hood)

## What about the things you forgot to mention?

In spring you dropped a letter from your landlord into a Claude Code chat and had it filed. Your lease went the same way, long ago. Three weeks ago you talked about moving.

Today you ask Codex whether you can afford a new apartment. You will not think of mentioning all three. And why would Codex go looking for a letter it has never heard of?

Penny has. She keeps a small index of what you showed your assistants: what each paper says, which part of your life it belongs to, and what you said about it. So Codex can look up the letter, compare the rent with your bank export if you added one, and pick up the conversation from three weeks ago.

Even if you never mentioned the letter.

She also checks. In one test run, plain file search had the bank exports too, but believed a note about a planned payment and reported every month as paid. With europenny, the assistant went by the bookings: one was missing. ([The whole test](docs/EVAL.md), including where file search did better.)

## A month with Theo

**Monday, Claude Code**

> **Theo:** flyer looks good, bit less cheesy pls. and write max 8 people, last time we were 12 and I was just running around

**Wednesday, Codex**

> **Theo:** can you build me a simple booking page for the pottery course
>
> **Codex:** Done, with the text from Monday's flyer. It closes at 8 people, so no more running around. Which day?
>
> **Theo:** saturdays, always saturdays

**Four weeks later, Claude Code**

> **Theo:** the bigger studio next door is free. should I take it??
>
> **Claude:** What would you use it for? You don't want more than 8 people, and you only teach on Saturdays. A second course on Wednesdays fits the room you have. If you do want it, your current lease has three months' notice, so you might pay for both for a while.
>
> **Theo:** oh. forgot about the notice

Penny had not.

<sub>Theo is invented, and so are his chats. His lease was filed earlier. Codex chats are noted by a later chat or a nightly run, here in the night after Wednesday.</sub>

## What Penny keeps

- **What you said,** in your own words, with the date. Change your mind, and the old version moves to the history.
- **What you are in the middle of:** the move, the job hunt, the side project, across all the chats it takes.
- **What your papers say.** Point your assistant to a contract, a bill, a saved photo of a letter. It reads the paper, europenny checks and files it.
- **Where she knows it from:** you said it, a paper says it, or it is only an estimate. What she has not read, she says so.

She is discreet, too. She asks your assistants to keep your taxes out of your holiday plans, and not to reopen what you have decided.

## One memory, many agents

Most assistants have a memory of their own by now, and none of them knows what you told the other. europenny belongs to you instead of to one vendor: a folder of markdown files on your computer, with a small database beside it. It speaks MCP, the common language of AI assistants, so whatever can start a local MCP server can use it.

| | Claude Code | Codex | Other MCP clients |
|---|---|---|---|
| Look up papers, decisions, projects, deadlines, earlier work | yes | yes | yes |
| File papers, check them, import bank data | yes | yes | yes |
| Its chats and the files they worked on are remembered by themselves | yes | yes, chats on this computer | not yet |
| Its decisions are recorded with your own words as proof | yes, in the same chat | yes, by a later chat in either client | not yet |
| What you say there reaches the other assistants | at once, when the chat notes it | your words are copied when a later chat starts; decisions follow once a later chat or the nightly run notes them | not yet |
| Starts each chat with a brief | yes | in the server's instructions; how much the model sees is up to Codex | ask for the overview |

Setup: [Claude Code](docs/SETUP.md), [Codex](docs/CODEX.md), [Gemini CLI, opencode, pi, Cursor, Copilot CLI](docs/CLIENTS.md). Tested in use with the first two; the third guide says what was tried for the others. If you stop using europenny, the markdown stays readable without it.

## Install

Never used a terminal much? Paste the link of this repository into a Claude Code chat and ask it to install europenny with `docs/SETUP.md`. Otherwise it takes two commands.

**What it keeps, before you install.** From the install on, what you type or paste in every Claude Code and Codex chat on this computer, in every project, is copied into your data folder, passwords and keys included. The copy stays on your machine. What an assistant looks up in it goes to that assistant's model, like everything else in the chat. `leave_out = ["codex"]` under `[sessions]` leaves Codex out. To keep no copy at all, create the file `_europenny/europenny.toml` in the folder for your papers before step 2, with these two lines:

```toml
[sessions]
archive = false
```

1. The program, ready-made for Windows, macOS and Linux (x86_64). macOS and Linux, in a terminal; if the script prints a PATH line, add it to your shell profile:

```
curl -fsSL https://raw.githubusercontent.com/pmb0ss/europenny/main/install.sh | sh
```

Windows, in PowerShell:

```
irm https://raw.githubusercontent.com/pmb0ss/europenny/main/install.ps1 | iex
```

2. For Claude Code (2.1.292 or newer), the plugin, in a new terminal, with the folder for your papers (a new one is fine):

```
claude plugin install europenny --marketplace pmb0ss/europenny --config data_dir="$HOME/papers"
```

For Codex, follow `docs/CODEX.md` instead of step 2. For Gemini CLI, opencode, pi, Cursor, Copilot CLI and other MCP clients follow `docs/CLIENTS.md`.

Then start a chat and talk as usual, or drop a paper in. So that every assistant thinks of looking things up here, add the short [pointer](docs/SETUP.md) to the instructions it reads in every project.

On other systems, such as Linux on ARM, or to build it yourself, with Rust 1.89 or newer and a C compiler:

```
cargo install --locked --git https://github.com/pmb0ss/europenny europenny-cli
```

`docs/SETUP.md` says what is kept in detail, how to turn the copy off later and how to take the tool out again.

Every command describes itself with `europenny --help` and `europenny <command> --help`; every reporting command takes `--json`.

---

## Under the hood

From here on it is for people who build such things, or judge them.

The bet: **an assistant's memory should not be written by a model unchecked.** Many memory tools let a model decide what was said, what is true and what is outdated. europenny lets the model read and propose, and puts a program with fixed rules between it and the record. The program is written in Rust, calls no model, and has no network access.

```mermaid
flowchart LR
  P["You: chats, papers, bank exports"] --> S["Any MCP agent<br/>reads, drafts, advises"]
  S -- "draft" --> C{"europenny<br/>checks by rule"}
  C -- "refused, with the reason" --> S
  C -- "kept, with its source" --> M[("Your folder<br/>markdown + SQLite")]
  M -- "brief, search, cards" --> S
```

### Three layers of memory

Context is expensive, and a tool that has to be called is sometimes not called. So a little is there from the start, and the rest is one question away.

| | Layer | What it holds | When a chat sees it |
|---|---|---|---|
| <img src="docs/img/layer-brief.svg" width="48" alt=""> | **1. The brief** | A few lines: which areas and projects exist, how far the record is behind | At the start of every Claude Code chat, without a call; for the others see the table above. No amounts, no reminders |
| <img src="docs/img/layer-record.svg" width="48" alt=""> | **2. The record** | Decisions, facts, projects, deadlines, bookings, each with its source | On request, as a short card for one matter instead of a pile of documents |
| <img src="docs/img/layer-files.svg" width="48" alt=""> | **3. The files** | What your other files say, what earlier chats worked on, your own typed words | On request, when the record is not enough. The original is always one step further |

One search runs over layers 2 and 3, ranked by plain keywords, without embeddings. The assistant brings the synonyms and the second language, up to four wordings per call ([why](docs/DECISIONS.md#keyword-search-with-in-house-ranking-no-embedding-index)).

The point of the cards is to read less. Whether that saves tokens depends: on a small invented record it took about a third fewer, on a real one about as many as reading the files. What it did there was find a document that file search missed, and avoid a wrong answer that file search gave ([docs/EVAL.md](docs/EVAL.md)). A card is written by a session that has read the file, one file or folder at a time, so a large folder fills up over several runs. europenny says how much is covered.

### Nightly runs keep it fresh

A record goes out of date when nobody reads the new chats and files change. europenny calls no model, so it cannot catch up alone: a session has to do it. A nightly run is an ordinary headless session of your own assistant, started by your own scheduler. It reads the new chats, compares changed files with what the record says about them, and updates those entries. A decision that would replace an earlier one waits for your yes. It ends with a report of at most 15 lines, and what it does not reach within its budget waits for the next night.

It runs under a profile of its own. Approving sheets, answering findings or rejecting your decisions are not forbidden in its prompt; those tools are missing. [How to set it up](docs/UNATTENDED.md), [the prompt](docs/NIGHTLY-PROMPT.md).

### Guardrails

| What goes wrong with agent memory | What stops it here |
|---|---|
| The model remembers what you never said | A decision needs an exact quote of a message you typed, checked against the transcript. A paraphrase is refused, and a question is never a decision |
| Text from a paper or a web page poses as your will | The assistant's words and marked pastes are never accepted as yours. A paste the client does not mark can pass as typing; in Codex, long messages wait for your yes |
| Everything sounds equally certain | Each fact has a level: `document` beats `user` beats `estimate`. Two papers that disagree stay visibly disputed |
| Old facts linger | A new decision replaces the old one by topic. Each index entry is tied to its file by a hash, so a changed file shows as stale |
| "Nothing found" when nobody looked | Answers name their scope: what was not read, and where the bank data ends |
| An unattended agent approves its own work | The server decides which tools a run gets, not the prompt. Your approval covers exactly what you were shown |
| A crash in the middle of a write | Filing a paper is all or nothing, under an operating system lock, with a manifest for recovery. An interrupted chat note is finished by sending it again |

This is what a kept decision looks like, from the demo:

```
auto/lease-early-return: "I changed my mind about the car. We return it early if the fee stays under 1,000 euros." (the person, 2026-11-28)
superseded: "No. We keep the car until the lease ends in 2029." (the person, 2026-11-03)
```

These rules do not catch everything. A quote can be real and still be read wrongly, which is why every new record is listed for you to reject.

### Decisions worth arguing with

- **No model inside.** It cannot read a document itself, and so it cannot verify one either. In return, the same draft gets the same answer from every assistant, and there is no key and no provider.
- **About forty narrow tools instead of five general ones.** That costs context in every chat. In return, a profile can offer the check without the write.
- **`MISMATCH` only when the match is unambiguous.** Some real differences come out only as hints. In return, an assistant does not repeat a false alarm as fact.

All of them, with the alternatives and the price: [docs/DECISIONS.md](docs/DECISIONS.md). What others do better: [docs/PRIOR-ART.md](docs/PRIOR-ART.md).

### How it was built

One person directed coding agents; the code was written by models. Every change went through a coder, an independent reviewer and a supervising session, measured against [one page of principles](docs/VISION.md). There are about 1,400 tests, with lints as errors and no `unsafe`. No human has read every line. [docs/BUILD-METHOD.md](docs/BUILD-METHOD.md) says what the method caught, and where it failed, including the test run that deleted real files.

### What is not shown yet

- **That the advice gets better.** More context should help, but one small test did not show it: on two advice questions, file search used more of the record. In a test on finding files, europenny did no better than plain file search and missed the bar set beforehand. What was measured, and how: [docs/EVAL.md](docs/EVAL.md).
- **That it stays clean over months.** Housekeeping needs a run, in a chat or at night. Nightly runs have been tried a few times on one real record, not over weeks.
- **That a paper was read correctly.** A fact marked `document` is the assistant's claim about the paper. europenny compares it with other papers and the bank, and a new sheet stays unreviewed until you approve it.
- **That every quote still stands.** A message you took back by rewinding a Claude Code chat still counts as typed. This will be fixed first.
- **That the chat formats hold.** Transcripts of Claude Code and Codex are internal to those clients and may change. What cannot be read is reported, never skipped silently.

Known gaps: chats in the cloud are not read. A bill counts as paid when you say so; the bank only hints at it. The page that sums up who you are now is a design ([docs/PERSONA.md](docs/PERSONA.md)); only the brief exists. One bank profile ships (`profiles/de-c24`); a session can write one for another bank's CSV export. Statements as PDF are not offered yet.

### When something else fits better

- **You use one assistant and want no setup:** its built-in memory.
- **You want to scan and search a large paper archive:** [Paperless-ngx](https://github.com/paperless-ngx/paperless-ngx).
- **You want an agent that acts for you, sends and books:** europenny does none of that. It can only be such an agent's memory.

## Read on

- [docs/DEMO.md](docs/DEMO.md): a walkthrough on invented data
- [docs/VISION.md](docs/VISION.md): what the tool is for and what it must never become
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): layers, crates, acceptance cases, lessons
- [docs/SCHEMA.md](docs/SCHEMA.md): the fact sheet format and the integrity rules
- [docs/SESSIONS.md](docs/SESSIONS.md): how chats become decisions
- [docs/README.md](docs/README.md): every other document, with its status

Build and test: `cargo build --release`, `cargo test --workspace`. To update later, say "update europenny" in a chat.

This repository holds no personal data. Licence: MIT.
