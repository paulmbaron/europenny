# europenny by hand: a walkthrough

Every step an assistant takes through the tools, done by hand on invented data. Run it from the repository root.

## Try it

Everything below runs on the synthetic data in `fixtures/` (invented people, banks, amounts and chats), in a new temporary folder; nothing is deleted. In bash or zsh (on Windows Git Bash), from the repository root, with `europenny` on PATH. The first line keeps your own Codex chats out of the demo folder:

```
export CODEX_HOME="$(mktemp -d)"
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
