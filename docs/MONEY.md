# Money: the template every source is brought into

How one bank reports is not part of europenny. What is: the booking every financial source is brought into, and the report every import gives. Both stay the same across all banks and all kinds of sources. Serves principles 3, 4 and 11 of `docs/VISION.md`.

## (a) The booking
One row of `transactions`. Required: account, booking date, amount, currency, counterparty.

| Field | Meaning |
|---|---|
| `id` | Content hash (account, date, amount, currency, counterparty, IBAN, purpose, raw kind label, card time; or account and bank id when the profile maps one) plus an ordinal among identical bookings. Does not depend on the profile's name or where it came from. |
| `account`, `account_name` | The account (see b) and its label. |
| `booking_date`, `value_date` | Dates; the value date only when the source has one. |
| `amount_minor`, `currency` | Signed integer minor units (negative leaves the account) and the ISO code; the digits follow the currency. Never a float. |
| `payee`, `payee_norm` | Counterparty as given, and normalised for grouping. |
| `iban`, `purpose`, `category`, `subcategory`, `card_time` | Optional, as given. |
| `kind` | `card`, `direct_debit`, `transfer`, `standing_order`, `credit`, `interest`, `refund`, `cash`, `returned_debit`, or `other` (an unmapped label). |

Kept raw: the original line of every source (`booking_sources`, also for a row that only confirmed a stored booking), the bank's kind label, the bank id. A booking is never deleted: the person retires it, with a reason.

## (b) The account
An IBAN or an account number of at least six digits, from the source (a column, the statement) or the profile's `default_account`; never a label. Shown masked ("ending 7766"). An account that looks like a stored one in another form (a suffix, a masked number) is refused until the profile names it as stored.

## (c) Coverage and firmness
Per account and import, the period a source covers and how firmly: `balance_checked` (a statement whose bookings add up to its printed balances), `export` (a CSV export, its first to last booking, the last day possibly partial; with "running balance consistent" for a stretch whose balance column adds up), `not_balance_checked` (a statement without balances, or whose proof broke). Days with bookings but no coverage row are `legacy` (imported before coverage was recorded).

## (d) The import report
One struct (`SourceReport`), one renderer (`render_report`), for every source. A dry run (`profile_check`, `bookings_check`) is the real import or write run on a copy of the store in memory, thrown away afterwards: the same report under the heading "dry run", and its verdict, exit code, JSON and notes all come from that one run. On a store at an older schema the copy is upgraded in memory, so the dry run is exact; the real run upgrades the store file first and keeps a backup copy. A store above 256 MB is not copied: the dry run says how much it would need, and `--allow-large` on the command line runs it anyway (the real import needs no copy). Fields, in this order, in text and JSON; one that does not apply says "not applicable":

1. **source**: kind (`csv`, `statement`), file, SHA-256, `profile <name>` or `statement <from> to <to>`.
2. **per account**: read, refused, pending not stored, already stored, stored under another form, stored from a statement, new, held (with the count per reason class: `redate`, `statement`, `statement_booking`), late bookings (new rows inside a range already imported).
3. **date range**: first to last booking (a statement: its period).
4. **overlap**: per account, "nothing stored yet", "none", "too short to compare (D days)", or the compared range with its counts.
5. **file lacks**: stored bookings of the source's own range it does not have, counted and up to five named (id, date, amount, payee masked).
6. **possible twins**: a booking the file lacks beside one it confirms, same amount, currency and payee within 7 days. A lead, not a claim: it may be an earlier pending form or a second real payment; the person checks, then `bank keep-both` or `bank retire`.
7. **firmness**: the coverage recorded, per period.
8. **notes**: everything else (unmapped labels with the hint to add them to the profile's `[kinds]`, date doubts, retired rows, held rows with their reasons, the running balance and its breaks).
9. **outcome**, last: for an import "stored" or "nothing stored" with each refusal; for a dry run "would be stored" or "would be refused" with each refusal, in the words of the real run (rows the profile does not read, an account in another form, dates after tomorrow, readings that disagree, a statement that does not balance or whose source is missing or still in the inbox). A refused overlap shows under both overlap and file lacks and under outcome.

## (e) What a profile holds, and what never
A profile (TOML, `<data>/_europenny/profiles/<name>.toml`) maps one bank's export onto (a): delimiter, encoding, lines before the header, date and amount format, sign, column names, kind labels, the account. The currency (or a currency column) and the decimal separator are required: the core has no default for them, and a profile without one is refused naming the field. When every date stays valid read with day and month swapped, the swapped dates span at most 31 days and the given ones more than 62 (days 1 to 12 of one month written month first), `profile_check` and an import give a note, and `profile_write` and `profile-install` refuse the profile until it carries `date_order_confirmed = true`, set after the session looked at the raw sample rows. Bank behaviour the core needs as a number is an optional, documented parameter with a core default: `status_column` with `pending_values` (rows not yet booked, never stored) and `redate_days` (how far a pending booking may move when booked, with the same payee; default 7). Contributed profiles live in the repository's `profiles/` folder, each with a synthetic sample and its expected dry run (`profiles/README.md`), installed with `europenny bank profile-install`. Never in the core: a bank's name, its column names, a constant chosen for one bank, a parser per bank.

## (f) The reviewer's question
Does this change put anything about one bank into the core, or make two sources report differently?
