# europenny

europenny is the memory of a personal AI assistant: one person's papers, money and decisions, kept on their own machine, checked, and within reach of every new chat.

A local MCP server and CLI in Rust, with no network access and no model inside. An assistant can remember what the person decided, and then check whether the papers and the bank still bear it out. It does four things:

- **A personal record.** Contracts and letters as plain markdown fact sheets, each fact with its source and how firm it is; bank bookings in a local SQLite store; an index of the person's other files.
- **Memory across chats.** Every Claude Code chat registers itself. What the person decides is recorded with their own sentence as proof, a later statement replaces the earlier one, and each new chat starts with a brief of what the record holds.
- **A way to dig deeper.** A card per contract, an area's decisions with their history, and one search over sheets, bookings, decisions, projects, the files the chats worked on and the person's own typed words: each thing once, in one ranking.
- **Checks.** A draft is checked against the person's other documents and the bank, bound to the hashed originals and filed all or nothing. The tool answers "not covered" instead of "nothing found" when it cannot see.

Not built yet: the page that distils the record into the person's current self, goals and history (`docs/PERSONA.md`). What has been shown and what has not: "What it does not prove" below.

## Try it

Everything below runs on the synthetic data in `fixtures/` (invented people, banks, amounts and chats), in a new temporary folder; nothing is deleted. In bash or zsh (on Windows Git Bash), from the repository root, with `europenny` on PATH:

```
demo=$(mktemp -d) && mkdir "$demo/data" &&
cp -r fixtures/bank fixtures/chats "$demo" &&
cp -r fixtures/data/{_europenny,auto,versicherung,vertraege,wohnen} "$demo/data" &&
cd "$demo" &&
europenny bank import bank/musterbank-west-2025-10-to-2026-08.csv --profile bank/profiles/musterbank-west.toml --data data &&
europenny bank import bank/musterbank-west-2026-07-to-2026-11.csv --profile bank/profiles/musterbank-west.toml --data data
```

Each import prints one report: rows read and refused, the overlap with what is stored (the second file repeats two months of the first; 38 rows are recognised as already stored) and how firm the coverage is. The commands below run in the same terminal; those that write go to `$demo` first and stop when it is not set.

## What it remembers

Two invented chats lie in `fixtures/chats`. With the plugin installed, hooks register every chat and the assistant reads and notes it through the MCP tools `session_digest` and `session_note`. Here the same steps by hand:

```
cd "${demo:?}" &&
printf '[sessions]\nroots = ["%s/chats/projects"]\n' "$(pwd -W 2>/dev/null || pwd)" > data/_europenny/europenny.toml &&
europenny session sweep --data data &&
europenny session digest --data data demo-chat-1
```

The digest shows what the person typed, newest first, and a stamp that ties a note to exactly this state of the chat:

```
[2] 2026-11-03 18:04 the person wrote:
  No. We keep the car until the lease ends in 2029.
```

**A decision is recorded only with the person's own words.** The note names the message and quotes it:

```
cd "${demo:?}" &&
stamp=$(europenny session digest --data data demo-chat-1 | sed -n 's/^stamp: \([^ ]*\).*/\1/p') &&
cat > note1.toml <<EOF &&
session = "demo-chat-1"
stamp = "$stamp"

[[resolutions]]
area = "auto"
kind = "decision"
topic = "lease-early-return"
text = "No early return; the car stays until the lease ends."
quote = "No. We keep the car until the lease ends in 2029."
position = 2
EOF
europenny session note --data data note1.toml
```

```
noted session demo-chat-1: 1 recorded, 0 superseded, 0 proposed, 0 kept though not in this note
```

Change the quote to a paraphrase such as `"We will keep the car."` and the note is refused: `the quote is not in the person's own words of message 2`. A summary by the model is kept beside the quote; it never stands in for it.

**A later statement replaces the earlier one.** In the second chat the person changed their mind. Noting it under the same topic (`session = "demo-chat-2"`, its own stamp, `position = 1`, the quote `"I changed my mind about the car. We return it early if the fee stays under 1,000 euros."`) gives:

```
$ europenny decisions --data data --area auto --all
decisions for area auto: 1 current, 0 proposed; the quote is what counts
  d-071ec5fcac [decision] auto/lease-early-return: "I changed my mind about the car. We return it early if the fee stays under 1,000 euros." (the person, session demo-cha, 2026-11-28)
      summary by the reading session: Early return if the fee stays under 1,000 euros.
superseded or rejected (kept, never removed):
  d-717d855dbe [decision] auto/lease-early-return: "No. We keep the car until the lease ends in 2029." (the person, session demo-cha, 2026-11-03) [superseded by d-071ec5fcac]
      in answer to the assistant: "The confirmation names a fee for early return; the amount is not in the letter. Do you want to return it early?"
...
```

One current answer per topic, the earlier one kept with what it was an answer to. A chat about the car weeks later asks for the area's decisions and gets this, not a pile of notes.

**Every new chat starts with a brief.** After a sweep, the hook that registers a chat prints into it:

```
europenny holds: 6 subjects in 4 areas (auto, versicherung, vertraege, wohnen).
Behind: bank data ends 2026-11-30.
Deadlines, findings and follow-ups of an area: ask deadlines, findings, decisions or subject when the chat is about that area; do not raise them unasked.
```

No amounts, no deadlines, no follow-ups: the brief is in every chat, including chats about something else.

## What it catches

**A skipped payment and a trial that grew.**

```
$ europenny bank findings --data data --as-of 2026-12-01
Findings as of 2026-12-01: 4 (3 not shown: 3 in history; --all shows them)
...
481325e5  WARNING  missing_payment   Vermietung Lindenhof GbR: the monthly payment expected around 2026-09-02 was never booked; payments resumed on 2026-10-02. Checked on account Girokonto: exported, not balance-proven.
316b4639  WARNING  amount_change     Streamflix Digital Ltd: the monthly payment changed from 0.99 EUR to 27.49 EUR on 2026-10-12.
...
```

**Two documents that disagree.** The leasing application says 498.00 a month, the confirmation 512.40. Both are read from a document, neither replaces the other, so the check stops and asks:

```
$ europenny facts check data
error: [lease-4711] monthly_rate: 2026-03-02-beispiel-leasing-antrag (document 498.00 EUR) vs 2026-03-20-beispiel-leasing-bestaetigung (document 512.40 EUR) - different values; same level (document), no supersession; needs a decision
...
$ europenny facts card data lease-4711
...
  end_date = 2029-04-17 [document; 2026-03-20-beispiel-leasing-bestaetigung; 2026-03-20]
  monthly_rate = 512.40 EUR [document; 2026-03-20-beispiel-leasing-bestaetigung; 2026-03-20; DISPUTED]
      competing: monthly_rate = 498.00 EUR [document; 2026-03-02-beispiel-leasing-antrag]
...
```

The end date shows the other rule: the person's notes said 2029-04-16, the letter says 2029-04-17, and the document wins. What changes nothing is settled quietly: had the application said 512.41, a cent of rounding, the newer paper's 512.40 would stand and the full card would name the other.

**A contract against the bank.** The subject card an assistant gets over MCP compares payment facts with the booked amounts. One request by hand:

```
$ printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"demo","version":"0"}}}' \
  '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"subject","arguments":{"subject":"gym-beispiel-fitness","as_of":"2026-12-01"}}}' \
  | europenny mcp serve --data data | tail -n 1
```

The reply's text field, line breaks restored:

```
gym-beispiel-fitness | Beispiel Fitness GmbH
2025-09-20-beispiel-fitness-mitgliedschaft:
  monthly_fee = 44.90 EUR
  ...
bank (bookings to 2026-11-30):
  Beispiel Fitness GmbH: monthly -49.90 EUR, collected by the payee, last 2026-11-02, next 2026-12-01
    MISMATCH: monthly_fee 44.90 on the card, booked 49.90 EUR
scope: subject gym-beispiel-fitness: 1 sheet, 0 index entries; 1 source with no reading record ...
```

**And the claim is withdrawn when the evidence no longer carries it.** In a copy of the folder, file a second contract with the same gym, a partner's membership at 39.90 a month:

```
cd "${demo:?}" && cp -r data partner &&
f=vertraege/akten/2025-09-20-beispiel-fitness-mitgliedschaft.md &&
sed -e 's/gym-beispiel-fitness/&-partner/; s/44\.90/39.90/g; s/2025-09-20-beispiel-fitness-mitgliedschaft/2025-10-05-beispiel-fitness-partner/' data/$f > partner/vertraege/akten/2025-10-05-beispiel-fitness-partner.md
```

Nothing changed at the bank or in the first contract, but the same request with `--data partner` answers:

```
  Beispiel Fitness GmbH: monthly -49.90 EUR, collected by the payee, last 2026-11-02, next 2026-12-01
    2 subjects at this payee (gym-beispiel-fitness, gym-beispiel-fitness-partner), not compared; booked 49.90 EUR
  facts not compared: monthly_fee (2 subjects at this payee)
```

The 49.90 may belong to either contract, so the tool says what it cannot compare instead of repeating `MISMATCH`.

**Deadlines, and what stands behind the answer.**

```
$ europenny facts deadlines data --as-of 2026-12-01
deadlines as of 2026-12-01: 1 overdue, 3 due within 30 days
2026-11-20 OVERDUE 11d [lease-4711] Early cancellation window closes - Decide on early return and write to Beispiel Leasing (sheet 2026-03-20-beispiel-leasing-bestaetigung)
...
scope: all areas: 9 sheets, 0 index entries; not looked at: 5 files not indexed yet; ... 1 source read in part (2026-11-30-beispiel-hausverwaltung-nebenkosten (page 1 of 2)), 7 sources with no reading record ...: their deadlines are not known
```

The scope line is the point: a deadline list that does not say what it did not read looks complete.

## Quickstart

**What it keeps, before you install.** From the install on, what you type in every Claude Code chat, in every project, is copied into your data folder, passwords and keys included if you type them. It stays on your machine. To keep no copy, create the file `_europenny/europenny.toml` in the folder for your papers before step 2, with these two lines:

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

2. The plugin, in a new terminal, with the folder for your papers (a new one is fine):

```
claude plugin install europenny --marketplace pmb0ss/europenny --config data_dir="$HOME/papers"
```

Then just start a chat and drop a paper in. On macOS and Linux the script may print a PATH line to add to your shell profile first.

The other way to get the program, on any system with Rust 1.89 or newer and a C compiler:

```
cargo install --locked --git https://github.com/pmb0ss/europenny europenny-cli
```

Or paste the link of this repository into a Claude Code chat and ask it to install europenny with `docs/SETUP.md`.

`docs/SETUP.md` says what is kept in detail, how to turn the copy off later and how to take the tool out again.

Details, other MCP clients and the data folder layout: `docs/SETUP.md`. Every command describes itself with `europenny --help` and `europenny <command> --help`; every reporting command takes `--json`.

## How it works

- **The session reads, europenny files.** The assistant reads a photo or PDF and drafts a fact sheet. europenny checks the draft (schema, vocabulary, contradictions with the subject's other sheets, payment facts against the bank, the page count of a PDF against what the draft says was read), then moves the originals out of the inbox, or copies them from wherever they lie, and writes the sheet all or nothing, under an OS file lock, with a manifest that recovery follows after a crash.
- **Facts carry a source and a level.** `document` beats `user` (the person said so) beats `estimate`. Two different values at the same level are a conflict until a later sheet supersedes one or the person decides; a cent of rounding is not, and a text in other words is shown beside it for the assistant to judge.
- **The bank decides for money.** CSV exports come in through a profile per bank layout (TOML, data, not code). europenny finds recurring series and reports missed payments, price changes, new series, duplicates and returned debits, and says where the bank data ends instead of calling a payment missing that it cannot check.
- **What one chat worked on, the next one finds.** `recent_work` (`europenny session recent`) lists the files, documents, links and repositories the person's chats worked on, with the time, the chat and what was asked there. Paths and links only, never contents.
- **Decisions only with the person's words.** A decision read from a chat is recorded only with an exact quote of a message the person typed, checked against the transcript. To keep those words after the client deletes old transcripts, europenny archives what the person typed or pasted in every registered chat into the data folder, secrets included; `[sessions] archive = false` turns that off (`docs/SESSIONS.md`).
- **Attended and unattended runs.** `europenny mcp serve --profile full|read-only|unattended` decides which tools the server offers at all. An overnight run gets no tool to approve sheets, answer findings or repair leftovers (`docs/UNATTENDED.md`).
- **No model, no network.** The dependency tables of `crates/*/Cargo.toml` hold no HTTP client and no model SDK; the MCP server speaks over stdin and stdout only.

## What it does not prove

- A fact marked `document` is the session's claim about the document. europenny compares it with other documents and the bank; it cannot read the document itself.
- A new sheet stays unreviewed until the person approves it.
- Nothing here shows yet that an assistant advises better with europenny than without. One small comparison on prepared data (15 questions, three runs each) gave 45 of 45 correct answers from the files alone and 44 of 45 through the tool, with one abstention and no wrong answer; the tool used fewer tokens and less time (`docs/EVAL.md`).
- Recording decisions works from Claude Code only, because a quote is checked against that client's transcript. Any MCP client can read the record.
- The page that distils the record into the person's current self is a design (`docs/PERSONA.md`). Of it only the start brief exists.
- One bank profile ships (`profiles/de-c24`). A session can write a profile for another bank's CSV export; bank statements as PDF or paper are built but not offered to sessions yet (`docs/STATEMENTS.md`).
- Reading chats relies on the Claude Code transcript format, which is internal to the client and may change. A transcript the parser cannot read is reported, never skipped silently.

## Read on

- `docs/VISION.md`: what the tool is for and what it must never become
- `docs/DECISIONS.md`: the design decisions, the alternatives, what they cost
- `docs/ARCHITECTURE.md`: layers, crates, acceptance cases, lessons
- `docs/SCHEMA.md`: the fact sheet format and the integrity rules
- `docs/SETUP.md`: installation and configuration; to update later, say "update europenny" in a chat
- `docs/BUILD-METHOD.md`: how it was built with coder and reviewer agents
- `docs/README.md`: every other document, with its status

Build and test: `cargo build --release`, `cargo test --workspace`.

This repository holds no personal data. Licence: MIT.
