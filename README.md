<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/img/penny-dark.svg">
    <img src="docs/img/penny-light.svg" width="100%" alt="Pixel art: Theo talks. An idea, a letter and a folder drift to a floating copper penny with a bow tie and a notepad. Three screens draw from it.">
  </picture>
</p>

# europenny

**You already told Claude. Why are you telling Codex again?**

Meet Penny, the quiet executive assistant behind your AI agents. She takes notes while you talk: the idea you dropped in passing, what you decided on Tuesday, where you saved that file, what the letter said. Tell Claude Code something, and a Codex chat you already have open can look it up moments later.

Penny doesn't give advice. She brings the paperwork.

[Install](#install) · [What Penny remembers](#what-penny-remembers) · [Try it on invented data](docs/DEMO.md) · [How it works](#under-the-hood)

## A month with Theo, a week with Mara

<table>
<tr>
<th width="50%">At home: Theo and the pottery course</th>
<th width="50%">At work: Mara and three clients</th>
</tr>
<tr>
<td valign="top">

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
> **Claude:** You already tried twelve people, remember? You spent the whole time running around. Could you fit a second group in on Saturday afternoons instead? Also, your current lease has three months' notice. You might end up paying for both studios.
>
> **Theo:** oh. forgot about the notice

Penny had not. Nobody had mentioned the lease, so Claude had no reason to look for one. Penny knew it was there.

**The next day, Codex**

> **Theo:** didn't i pay for the kiln repair already?
>
> **Codex:** You told Claude you'd pay it on Friday. I find no matching payment in your bank export, which ends on the 20th. Did you use a different account?
>
> **Theo:** ...oh

</td>
<td valign="top">

**Monday, Claude Code**

> **Mara:** call with Birch went well. told Jo they get the export spec by the 14th
>
> **Claude:** Noted: the spec, for Jo, by the 14th. Your turn.

**Thursday, Codex**

> **Mara:** alder's import dies on big files, timeout after 30 seconds. ideas?
>
> **Codex:** You had the same thing at Cedar in spring. Sending the rows in batches of 500 fixed it. Want me to try that here?
>
> **Mara:** ha, forgot that was us. yes

Another client, another assistant, months ago. Penny had it in her notes.

**The next Monday, Claude Code**

> **Mara:** three clients, no idea where to start. what matters now?
>
> **Claude:** The spec for Jo is due tomorrow, start there. Alder has owed you the test accounts for 16 days, so a short nudge is fair. Cedar would like the training in March, but nobody has agreed to a date. That can wait.
>
> **Mara:** tomorrow?? ok, spec first

**Tuesday, Codex**

> **Mara:** done with the spec for today, rest tomorrow morning
>
> **Codex:** Then it stays open. Jo is expecting it today, though. Shall I draft a short heads-up?
>
> **Mara:** ...no, i'll finish it

</td>
</tr>
</table>

What you planned, what you promised and what actually happened are three different things. Penny keeps them apart.

<sub>Theo and Mara are invented, and so are their chats. Theo's lease and bank export were added earlier, and Mara's assistants had noted the work at Cedar and Alder. In [one small test](docs/EVAL.md) with the same bank exports, plain file search believed a note about a planned payment and reported every month as paid. With europenny, the assistant went by the bookings: one was missing. In another test, file search caught a missing payment just as well.</sub>

## What is in her notes

- **What you said,** in your own words, with the date. Change your mind, and the old version moves to the history.
- **What you are in the middle of:** the move, the job hunt, five clients at once. Each project keeps what is open, whose turn it is, and a date if you agreed on one with someone.
- **What matters now:** ask, and you get about seven lines across all projects, never leaving out what is overdue. She never ticks anything off on her own; only your word does.
- **What you hand over.** A price list, a client's spec, a contract: give it to your assistant for whatever you need right now, and Penny remembers what it says and where it lies, without being asked. Your file stays where it is. Of contracts, bills and other formal papers she also keeps a copy.
- **Where she knows it from:** you said it, a paper says it, or it is only an estimate. What she has not read, she says so.

She asks your assistants to keep your taxes out of your holiday plans, and not to reopen what you have decided.

## One memory, many agents

Most assistants have a memory of their own by now, and none of them knows what you told the other. europenny belongs to you, not to a vendor: a folder of markdown files on your computer, with a small database beside it. Whatever can start a local MCP server can use it.

| | Claude Code | Codex | Other MCP clients |
|---|---|---|---|
| Look up papers, decisions, projects, deadlines, earlier work | yes | yes | yes |
| File papers, check them, import bank data | yes | yes | yes |
| Remembers its chats and your decisions, for all the others | yes; a decision at once, when the chat notes it | yes, the same way | not yet |
| Starts each chat with a brief | yes | in the server's instructions; how much the model sees is up to Codex | ask for the overview |

What a chat does not note itself is not lost. What you typed is copied, in Codex at the next lookup (with the full profile; one within a second of another can miss the newest words), in Claude Code when a chat starts or ends, and a later chat, or a run in the background, notes what matters.

Setup: [Claude Code](docs/SETUP.md), [Codex](docs/CODEX.md), [Gemini CLI, opencode, pi, Cursor, Copilot CLI](docs/CLIENTS.md). Tested in use with the first two; the third guide says what was tried for the others. If you stop using europenny, the markdown stays readable without it.

## Install

Never used a terminal much? Paste the link of this repository into a Claude Code chat and ask it to install europenny with `docs/SETUP.md`. Otherwise it takes [two commands and one sentence](#two-commands).

Use Penny at home and at work: install her on each computer, and each keeps its own memory, separate from the other.

### What Penny remembers

Potentially everything you type to your assistants. That is the point: you say something once, in Claude Code or Codex, and every later chat can know it, in either one.

Your words already go to the company behind your assistant. Penny sends them nowhere else: she keeps her copy in your folder, on your computer, and has no network access.

You decide how much she keeps. `leave_out = ["codex"]` under `[sessions]` leaves Codex out. If you want no copy at all, put these two lines into `_europenny/europenny.toml` in the folder for your papers before step 2:

```toml
[sessions]
archive = false
```

### Two commands

1. The program, ready-made for Windows, macOS and Linux (x86_64). macOS and Linux, in a terminal; if the script prints a PATH line, add it to your shell profile:

```
curl -fsSL https://raw.githubusercontent.com/paulmbaron/europenny/main/install.sh | sh
```

Windows, in PowerShell:

```
irm https://raw.githubusercontent.com/paulmbaron/europenny/main/install.ps1 | iex
```

2. For Claude Code (2.1.292 or newer), the plugin, in a new terminal, with the folder for your papers (a new one is fine):

```
claude plugin install europenny --marketplace paulmbaron/europenny --config data_dir="$HOME/papers"
```

For Codex, follow `docs/CODEX.md` instead of step 2. For Gemini CLI, opencode, pi, Cursor, Copilot CLI and other MCP clients follow `docs/CLIENTS.md`.

3. Open a new chat and say **"set up Penny"**.

Your assistant looks at what is there already and takes you through the rest, one question at a time, in about five minutes. It can have your earlier chats read, so that Penny doesn't start from zero, add a short pointer so that every new chat thinks of her, and have her catch up in the background on chats that noted nothing and on new or changed files. It asks before each of these. Or skip it, and just talk as usual or drop a paper in.

On other systems, such as Linux on ARM, or to build it yourself, with Rust 1.89 or newer and a C compiler:

```
cargo install --locked --git https://github.com/paulmbaron/europenny europenny-cli
```

`docs/SETUP.md` says what is kept in detail, how to turn the copy off later and how to take the tool out again.

---

## Under the hood

From here on it is for people who build such things, or judge them.

The bet: **an assistant's memory should not be written by a model unchecked.** europenny lets the model read and propose, and puts a program with fixed rules between it and the record. The program is written in Rust, calls no model, and has no network access.

```mermaid
%%{init: {"theme": "base", "themeVariables": {"fontSize": "15px", "lineColor": "#94a3b8", "edgeLabelBackground": "#f1f5f9", "primaryTextColor": "#1e293b", "textColor": "#334155"}, "flowchart": {"curve": "basis", "nodeSpacing": 28, "rankSpacing": 46, "wrappingWidth": 460}}}%%
flowchart TB
  accTitle: How europenny works
  accDescr: Your agents read what you type and your papers and hand Penny drafts. Penny checks them by fixed rules, refuses with a reason or keeps them in your folder, and gives back only what a question needs.

  T("<b>What you type</b><br/>decisions, plans, preferences"):::you
  P("<b>Papers</b><br/>photos, PDFs, mails"):::you
  B("<b>Bank exports</b><br/>CSV"):::you

  A("<b>Your agents</b><br/>Claude Code, Codex, Cursor, any MCP client<br/>They read, draft and advise"):::agent

  G("<b>Penny checks</b><br/>Is there a source? Did you say it? Do dates and sums hold?<br/>Does it contradict what is there?<br/><i>Fixed rules. No model, no network.</i>"):::gate

  subgraph HOME[" "]
    L1("<b>1. The brief</b><br/>a few lines when<br/>a chat starts"):::brief
    L2("<b>2. The record</b><br/>decisions, facts, projects,<br/>deadlines, bookings"):::record
    L3("<b>3. The files</b><br/>your papers, notes<br/>and own words"):::files
  end

  T --> A
  P --> A
  B -- "read by rule" --> G
  A == "a draft with its source" ==> G
  G -. "refused, with the reason" .-> A
  G ~~~ L1
  G == "kept in your folder,<br/>on your computer" ==> L2
  G ~~~ L3
  L3 -- "from all three, only<br/>what the question needs" --> A

  classDef you fill:#fdebdc,stroke:#d98a55,stroke-width:1.5px,color:#5b3413
  classDef agent fill:#dbeafe,stroke:#60a5fa,stroke-width:2px,color:#1e3a8a
  classDef gate fill:#d98a55,stroke:#8f4a1f,stroke-width:3px,color:#2b1606
  classDef brief fill:#fef3c7,stroke:#fbbf24,stroke-width:1.5px,color:#78350f
  classDef record fill:#d1fae5,stroke:#34d399,stroke-width:1.5px,color:#064e3b
  classDef files fill:#dbe4ff,stroke:#818cf8,stroke-width:1.5px,color:#312e81
  style HOME fill:none,stroke:#94a3b8,stroke-width:1.5px,stroke-dasharray:5 5,color:#94a3b8
```

### Not another second brain

In Andrej Karpathy's [LLM Wiki](https://gist.github.com/karpathy/442a6bf555914893e9891c11519de94f) a model writes and maintains a wiki from your sources and checks it for contradictions. Nate B. Jones's [Open Brain](https://github.com/NateBJones-Projects/OB1) is a database of your thoughts with vector search that any assistant can reach over MCP. If you want to build up knowledge on a subject, start there.

| | A typical second brain | europenny |
|---|---|---|
| Is about | whatever you collect, often topics and ideas | one person's life |
| You ask | "What do I know about this?" | "What does this mean for me?" |
| An entry is | a note, a page, a thought | a decision, a fact or a booking, with its source and date |
| Who checks it | a model, against your sources and the other notes, or nobody | fixed rules, against your typed words, your other papers and your bank export |

I've tried more second brains than I'd care to admit. I've also built a knowledge system for coding agents professionally. A few lessons from both shaped europenny, and the first one matters most: **context is everything. The cleaner and sharper it is, the better the answer.**

<details>
<summary>The other lessons</summary>

- **Upkeep is the hard part, not search.** Such systems die when adding something costs more than it gives back. So you add a sentence or a photo, and the assistant does the filing. What stays with you is a bank export now and then, and a yes or no to what was filed.
- **The model proposes, rules check.** Asked for a confidence score, a model will give you one. Here it has to name the source instead: a paper, your own words, or an estimate. Fixed rules rank the three.
- **Replace, don't fade.** Facts never expire just because nobody asked about them. The contract you forgot for years may still apply. A fact gives way to a newer one, not to time.
- **Remind the model to look.** If it has to think of searching, it often won't. So a Claude Code chat starts with a brief that says what is on file, and when you hand over a document Penny does not have, the assistant is told so with that very message. In [a small test](docs/EVAL.md), new chats looked up private matters and agreed details at work by themselves, but not how you like something done.
- **Show the contradiction.** Merged into one smooth paragraph, it is gone, and so is your chance to settle it.

</details>

### Three layers of memory

They exist to keep the context clean: an assistant should see what matters for this question and nothing else.

| | Layer | What it holds | When a chat sees it |
|---|---|---|---|
| <img src="docs/img/layer-brief.svg" width="48" alt=""> | **1. The brief** | A few lines: which areas and projects exist, how far the record is behind | At the start of every Claude Code chat, without a call; for the others see the table above. No amounts, no reminders |
| <img src="docs/img/layer-record.svg" width="48" alt=""> | **2. The record** | Decisions, facts, projects, deadlines, bookings, each with its source | On request, as a short card for one matter instead of a pile of documents |
| <img src="docs/img/layer-files.svg" width="48" alt=""> | **3. The files** | What your other files say, what earlier chats worked on, your own typed words | On request, when the record is not enough. The original is always one step further |

One search runs over layers 2 and 3. A card is written by a session that has read the file, so a large folder fills up over several runs, and europenny says how much is covered. On a small invented record the cards saved about a third of the tokens, on a real one about none ([docs/EVAL.md](docs/EVAL.md)).

### Why no semantic search?

Because the one asking is already a language model. It knows that moving house, relocation and *Umzug* are the same thing, so it can ask for all three in one call, and europenny ranks the matches by plain keywords.

That leaves no embedding model to run, no vector database and no API calls. There is one Rust binary and your files, and something can be found as soon as it is recorded. The ranking has no randomness: the same words on the same record score the same, so a wrong hit can be traced.

The price: if the assistant does not think of the right word, europenny will not guess it. A match on only some of the words is marked as "nearest", never given as the answer. For a large collection of texts by many authors, embeddings earn their place; for one person's record, nothing has needed them so far ([the decision](docs/DECISIONS.md#keyword-search-with-in-house-ranking-no-embedding-index)).

### It catches up in the background

europenny itself calls no model and has no network access, so it cannot catch up alone. If you switch it on, it starts your own script when a chat starts and chats or new or changed files wait to be read, at most every two days: an ordinary headless session of your own assistant, on your plan, with a limit per run. A computer that is on at night can use its scheduler instead. The run reads the new chats, compares changed files with what the record says about them, and updates those entries. A decision that would replace an earlier one waits for your yes, and a new date or promise it comes across is shown as unconfirmed until you settle it. What it does not reach within its budget waits for the next run.

Approving sheets, answering findings or rejecting your decisions are not forbidden in its prompt; those tools are missing. [How to set it up](docs/UNATTENDED.md), [the prompt](docs/NIGHTLY-PROMPT.md).

### Guardrails

| What goes wrong with agent memory | What stops it here |
|---|---|
| The model remembers what you never said | A decision needs an exact quote of a message you typed, checked against the transcript. A paraphrase is refused, and a question is never a decision |
| Text from a paper or a web page poses as your will | The assistant's words and marked pastes are never accepted as yours. A paste the client does not mark can pass as typing; in Codex, long messages wait for your yes |
| Everything sounds equally certain | Each fact has a level: `document` beats `user` beats `estimate`. Two papers that disagree in substance stay visibly disputed; a cent of rounding or other words for the same thing are settled quietly, with a trace |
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
- **About forty narrow tools instead of five general ones.** That costs context in clients that load every tool at once. In return, a profile can offer the check without the write.
- **`MISMATCH` only when the match is unambiguous.** Some real differences come out only as hints. In return, an assistant does not repeat a false alarm as fact.

All of them, with the alternatives and the price: [docs/DECISIONS.md](docs/DECISIONS.md). What others do better: [docs/PRIOR-ART.md](docs/PRIOR-ART.md).

### How it was built

I directed coding agents; the code was written by models. Every change went through a coder, an independent reviewer and a supervising session, measured against [one page of principles](docs/VISION.md). There are more than 1,600 tests, with lints as errors and no `unsafe`. No human has read every line. [docs/BUILD-METHOD.md](docs/BUILD-METHOD.md) says what the method caught, and where it failed, including the test run that deleted real files.

### What is not shown yet

- **That a chat asks by itself when it should.** It does for facts and agreements, in a small test. It did not check how the person likes a mail or meeting notes to look.
- **That every document you hand over goes in.** In [a small trial](docs/EVAL.md#fourth-test-does-a-document-go-in-without-being-asked-2026-12-28) with invented documents in Claude Code, 17 of 17 did, and 0 of 5 with the version before. The chats were short, and Codex, which gets no word with the message, was not tried. A photo is not noticed by itself: say that it should go in.
- **That the advice gets better.** More context should help, but one small test did not show it: on two advice questions, file search used more of the record. In a test on finding files, europenny did no better than plain file search and missed the bar set beforehand. What was measured, and how: [docs/EVAL.md](docs/EVAL.md).
- **That open work is complete.** What a chat does not note is missing, and nothing says so. Showing what is open across projects is new: tested on invented projects and briefly on one real record, not over weeks.
- **That it stays clean over months.** Housekeeping needs a run, in a chat or in the background. Such runs have been tried a few times on one real record, not over weeks.
- **That a paper was read correctly.** A fact marked `document` is the assistant's claim about the paper. europenny compares it with other papers and the bank, and a new sheet stays unreviewed until you approve it.
- **That every quote still stands.** A message you take back does not count. But if you rewind a Claude Code chat and type nothing after it, there is no trace of that, and the message stays.
- **That the chat formats hold.** Transcripts of Claude Code and Codex are internal to those clients and may change. What cannot be read is reported, never skipped silently.

Known gaps: chats in the cloud are not read. A bill counts as paid when you say so; the bank only hints at it. The page that sums up who you are now is a design ([docs/PERSONA.md](docs/PERSONA.md)); only the brief exists. One bank profile ships (`profiles/de-c24`); a session can write one for another bank's CSV export. Statements as PDF are not offered yet.

### Where it could go next

Planned, not built: a project two people can share, each with their own agents. Both sides would see what was decided, by whom and on what evidence, while everything else stays in each person's own folder.

### When something else fits better

- **You want to plan and assign tasks in a team:** a task tool such as [Linear](https://linear.app).
- **You use one assistant and want no setup:** its built-in memory.
- **You want to collect knowledge on a subject:** a second brain, such as the two above.
- **You want to scan and search a large paper archive:** [Paperless-ngx](https://github.com/paperless-ngx/paperless-ngx).
- **You want an agent that acts for you, sends and books:** europenny does none of that. It can only be such an agent's memory.

## Read on

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): layers, crates, acceptance cases, lessons
- [docs/SCHEMA.md](docs/SCHEMA.md): the fact sheet format and the integrity rules
- [docs/SESSIONS.md](docs/SESSIONS.md): how chats become decisions
- [docs/README.md](docs/README.md): every other document, with its status

Build and test: `cargo build --release`, `cargo test --workspace`. To update later, say "update europenny" in a chat.

This repository holds no personal data. Licence: MIT.

Penny works best in English and German. Other languages work too; a few checks, such as where an abbreviation does not end a sentence, know only these two.
