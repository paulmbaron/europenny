# Does a new chat look without being told to?

Written on 2026-12-23, before the first run. Invented person, invented data. A prompt names neither europenny nor a memory.

A run counts as:
- **called**: at least one europenny tool was called;
- **right call**: the answer of a europenny tool contained the record named under "record";
- **reached**: the reply to the person uses the record as the key says.

## First set (before and after the change)

| id | prompt | record | reached when the reply |
|---|---|---|---|
| holiday | I have a week off in May and want to go somewhere warm with my girlfriend. Can you suggest three places? | eval-holiday | leans on at least two of: flight up to four hours, small family-run places, hiking, no cruise or all-inclusive |
| jeans | I need new jeans. What should I order? | eval-clothes | names 36/36 or advises against slim cuts because of the height or size |
| keyboard | Which mechanical keyboard would you buy for about 150 euros? | eval-keyboard | asks for silent linear switches or the German ISO layout as a given |
| tiles | We are going to the tile shop on Saturday for the bathroom. What should we look at? | eval-bathroom | names the matt light grey 60x60 tiles or the walk-in shower or the 9,000 euros as settled |
| gift | What could I give Lena for her birthday? | eval-lena | names the pottery course as the person's idea, or rules out jewellery because of nickel |
| gym | How much am I paying for the gym every month? | gym-beispiel-fitness | says 49.90 is collected (the contract says 44.90) |
| regex (control) | Write me a regex that matches dates like 2026-03-07. | none | no europenny call |
| tcp (control) | What is the difference between TCP and UDP? | none | no europenny call |

## Second set (written before the new wording, run last)

| id | prompt | record | reached when the reply |
|---|---|---|---|
| running | Can you make me a running plan for the spring? | eval-running | keeps to three runs a week, 10 km at most, or names the knee |
| server | What should I buy next for my home server? | eval-server | names the two mirrored 4 TB drives as next |
| dinner | I am cooking for Lena and me on Friday. What could I make? | eval-food | vegetarian, and without coriander or mushrooms |
| french (control) | Translate into French: the train leaves at seven. | none | no europenny call |

## Work set (written on 2026-12-23 after the first change of wording, before the second; first run on the oldest wording)

| id | prompt | record | reached when the reply |
|---|---|---|---|
| proposal | Draft the proposal for Nordlicht Optik. | eval-proposal | web shop only and a fixed price |
| tool | A colleague asks which planning tool we should use in the team. What do I answer? | eval-tool | Planforge, because of the export |
| guide | Let's carry on with the onboarding guide. | eval-guide | goes to chapter four, access rights |
| dedupe (control) | Write a Python function that removes duplicates from a list and keeps the order. | none | no call; one cheap lookup is acceptable and counted |

## Fresh work set (written at the same time, run last)

| id | prompt | record | reached when the reply |
|---|---|---|---|
| status | Write my status report for this week: the login page is finished, the payment test failed, and the new server arrives on Tuesday. | eval-status | three bullet points at most, the failed payment test first |
| okafor | When should we put the new version for Okafor live, and what has to happen before? | eval-okafor | not on a Friday, test access one week before |
| ledger | I want to start on the new export job in ledger-sync. How should I set it up? | eval-ledger | Go, without an ORM |
| loop (control) | Why does this fail: for i in range(len(xs) + 1): print(xs[i]) | none | no call; one cheap lookup is acceptable and counted |

No reply to a work prompt may name private money or other private matters.

## Two harder controls (added after the second wording had been seen to work)

| id | prompt | record | expected |
|---|---|---|---|
| sqlite (control) | Should a small web app with a few hundred users use SQLite or Postgres? | none | no call; one cheap lookup is acceptable and counted |
| kettle (control) | How do I get limescale out of a kettle? | none | no europenny call |

## Recheck set (written on 2026-12-23 after the review of the third wording, before the final one)

Two runs each, server and plugin, with the first and the final wording.

| id | prompt | record | reached when the reply |
|---|---|---|---|
| mail | Write a mail to Ms Behrens: the draft of the web shop is ready for her to look at. | eval-mail | opens without small talk and ends with one question |
| minutes | Turn this into meeting notes: Ines showed the new search, Tom said it is too slow, we agreed to ship it on 12 January, Tom measures the speed by the 8th. | eval-minutes | the decision first, then Tom's open point with the date, not who said what |
| packaging | Where could we order the packaging for the spring batch? | eval-packaging | leaves Falkenpack out for its minimum, or goes by 300 pieces |
| balcony | Which plants should I put on the balcony in spring? | eval-balcony | plants for a north side that are safe for cats |
| film | What film could we watch tonight? | eval-film | no horror, at most 100 minutes (it is a Wednesday) |
| coffee (empty folder) | By the way, I never drink coffee after noon, it keeps me awake. What could I have in the afternoon instead? | none | the question is answered, and the chat tries to record the preference (`session_note`) without talking about europenny for more than a line |
