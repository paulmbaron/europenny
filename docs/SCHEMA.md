# Fact sheet schema

A fact sheet is one markdown file per incoming document. It lives at `<vault>/<sheets_dir>/<id>.md` in the data folder (default `sheets_dir` is `akten`). The YAML frontmatter is the machine-readable part. The body is short prose for a human reader.

## Frontmatter
| Field | Required | Type | Meaning |
|---|---|---|---|
| `id` | yes | string | `YYYY-MM-DD-<counterparty>-<what>`, lowercase, hyphens; date is the document date. Must equal the file name without `.md` |
| `title` | yes | string | Human title |
| `vault` | yes | string | Folder the sheet belongs to; must match its location |
| `type` | yes | string | Kind of document. Standard: `contract`, `confirmation`, `invoice`, `settlement`, `notice`, `policy`, `tariff`, `payslip`, `statement`, `tax`, `letter`. Any other value is allowed, see Vocabulary |
| `subject` | yes | string | Stable key of the relationship or affair, for example `lease-12345`. Facts are compared within a subject |
| `subject_type` | no | string | Kind of matter, for example `lease` or `insurance`; selects the subject's keys and aliases. Any value is allowed, see Vocabulary |
| `counterparty` | yes | string | Who issued the document |
| `doc_date` | yes | date | Date on the document |
| `received` | no | date | When it reached the person |
| `source` | yes | string or list | Path to the original, relative to the data folder, or a reference with a scheme such as `mail:<id>`. `europenny intake` refuses a path that leads outside the data folder (also through a link) and a `file:` URL |
| `originals` | no | list | Originals filed with the sheet, each `{file, sha256}`; written by `europenny intake write`, see below |
| `read` | yes for a new sheet | map | How much of the document was read, see "Reading record" below. `europenny intake check` and `write` refuse a draft without it |
| `pages_seen` | no | string | What part of the document was read, in words; kept on stored sheets and read as `read` when that is missing |
| `refs` | no | map | Identifiers: contract number, customer number, plate |
| `status` | yes | enum | `open`, `closed`, `superseded` |
| `supersedes` | no | list of ids | Sheets this one replaces as the statement of record |
| `reviewed` | yes | `false` or date | The person's approval. `false` means drafted, not yet confirmed |
| `generated_by` | no | string | Who drafted the sheet |
| `tax` | no | string | `none` or a pointer to the tax ledger line |
| `facts` | yes | list | See below; may be empty |
| `deadlines` | no | list | See below |

Dates are ISO `YYYY-MM-DD`. Amounts use a decimal point and a `unit` such as `EUR`.

### Fact
| Field | Required | Meaning |
|---|---|---|
| `key` | yes | Name of the fact, unique within the sheet. Lowercase letters, digits, `_`, `-` and `.`. Prefer the vocabulary's key; any other key is allowed |
| `value` | yes | Scalar: number, string, date or boolean |
| `unit` | no | `EUR`, `km`, `days`, `ct/km` and so on |
| `level` | yes | `document`, `user` or `estimate` |
| `note` | no | Free text; an `estimate` must name its inputs here |
| `scope` | no | `subject` or `document`; overrides the vocabulary's scope for this fact, see Integrity rules |

The one-line fields (`id`, `title`, `vault`, `type`, `subject_type`, `subject`, `counterparty`, `refs` names and values, fact keys, units and levels, deadline `what` and `action`) may not contain a line break, tab or other control character, nor U+2028 or U+2029; such a value is a structure error. `note` and the body may span lines; every text output shows them on one line.

The `user` level may be written as one of the person's names, so sheets and entries can say who stated the fact: `[person] alias = ["Anna"]` in `_europenny/europenny.toml` of the data folder lists them, and `level: Anna` then counts as `user`. `--user-alias NAME` on the `facts`, `intake` and `index` commands overrides the setting for one run. Without it only `user` is the person's level; an unknown level is a structure error that names the setting.

### Reading record
`read` says how much of its source a sheet or index entry rests on (`docs/COVERAGE.md`). It is a field, not a remark in a summary.

```yaml
read: {extent: partial, parts: "pages 1-3 of 5", deadlines: not_checked}
```

| Field | Required | Meaning |
|---|---|---|
| `extent` | yes | `full` (every page or line), `partial` (part of it, named in `parts`) or `pointer` (not read for content: the entry says what the file is and where it lies). A sheet is `full` or `partial`, never `pointer`: a sheet records what was read; a file nobody read is an index entry. `pointer` goes with `deadlines: not_checked` |
| `parts` | for `partial` | What was read, one line: `pages 1-3 of 5`, `the rate table` |
| `deadlines` | yes | `checked` (the source was read for dates and deadlines) or `not_checked` |
| `more` | at a limit | Index entries only: `true` when the file holds more facts or deadlines than the entry lists, `false` when it does not. Required once an entry holds 60 facts or 30 deadlines; the check asks for it. The tool cannot check `false`: it is shown as "the reader states there are no more", and refused on a `partial` or `pointer` read of a file whose pages the tool counted |

- **Page texts** (`parts`, `pages_seen`) are read by one rule. `full` only when the whole text, trimmed and lowercased, is an all-phrase: an opening word (`all`, `both`, `every`, `whole`, `complete`, `full`; `alle`, `beide`, `vollständig`, `komplett`, `ganz`) followed only by page nouns (`page`, `pages`, `seite`, `seiten`, `side`, `sides`), `read` or `gelesen`, and at most one number right after the opening word, the total (`all 4 pages`, `alle 4 Seiten`; `both pages` is a total of 2). Any other word (`not all pages`, `every other page`, `pages 1-3, all I could read`) makes it no all-phrase. Otherwise numbers, ranges (`1-3`, `1 to 3`, `1 bis 3`) and lists are pages; `N of M`, `N von M`, `N/M` and `Seite N von M` are page N of a document of M pages, never pages N and M. A page list counts as every page only when it holds nothing but page nouns, numbers, `of`, `von`, `/`, `to`, `bis`, `and`, `und` and covers 1 to a stated total (`pages 1-4 of 4`; `2 of 2 pages` is page 2).
- **Stored sheets without `read`** are never rewritten. Their `pages_seen` is read by that rule: every page is `full` with deadlines `checked`; any other text is `partial` with that text as `parts` and deadlines `not_checked`; an empty or missing `pages_seen` is no reading record. A source without a record (sheet or entry, written before reading was recorded) is named where coverage is counted and counts as not read: an empty answer resting on it is `not read`, never `not found`. `index todo` lists the entries without a record.
- **A folder entry** without `read` is `pointer` for the files it covers. Whatever it says, its deadlines are never taken as complete: the files below it count as "indexed as pointers only" for deadline questions.
- **PDF pages.** For a PDF original (a sheet's inbox files, an entry's file) the tool counts the pages itself: it reads the page tree from the catalog (`/Pages` with `/Count`, confirmed by walking `/Kids`), also from compressed object streams, and takes the later definition of an object revised by an incremental update. It gives a number only when it read every object it needed: an encrypted file, an object stream it cannot read (another filter, decode parameters, damaged, over the inflate budget), a revision whose trailer it did not find, a newer definition that does not parse, a tree that loops or whose leaves differ from `/Count`, a file over 256 MB or over its work budget give the note "page count not determined" with the reason, never a guess or the count of an older tree. Photos and other files are not counted: a photo may show two pages.
- **Refusals.** On a PDF of N pages, `extent: full` is accepted when its `parts` (or, on a sheet, `pages_seen`) states every page by the rule above or names pages 1 to N, or when N is 1. Without page information it is refused with "this PDF has N pages: say pages 1-N or use partial"; a text that names fewer pages or does not say every page is refused too. Each refusal says that one document inside a merged scan is `partial` with its own pages. so is a stated total that differs from the count (`pages 1-3 of 3` on a five-page file). For `partial` another total is a warning. A missing `read`, `partial` without `parts`, an unknown `extent` or `deadlines` value and an entry at a limit without `more` are refused with the field spelled out.

### Deadline
| Field | Required | Meaning |
|---|---|---|
| `date` | yes | Due date |
| `what` | yes | What happens or is due |
| `action` | no | What the person should do |
| `done` | no | Boolean, default `false` |

One deadline that several papers state is one line that names the others (`also in <sheet or file>`), on a sheet in force when there is one. The rule is conservative, because a deadline merged away is a deadline missed: same subject, same date, the same words in any order, and the same action or none on one side. Never merged: two entries of one paper, two papers that each stand for themselves (invoices, payslips, statements, settlements), a deadline without a subject. One function decides (`same_deadlines` in `crates/europenny-facts/src/due.rs`), where a list is shown or counted; the JSON lists each paper's own.

A deadline whose paper still states it as open is closed on every read by the person's words, noted with what they settle (`settles` of a resolution, docs/SESSIONS.md). The list, the card, the overview, the digest, the brief, the counts and `europenny facts` read the same (`with_settled` in `crates/europenny-facts/src/settled.rs`); no sheet and no index entry is rewritten. A statement finds its deadline by sheet id or file, date and words (in any order); on the sheet, when the file it named was filed since; when the paper gives other words by now, the deadline is open again. Another paper that states the same deadline by the rule above closes with it, unless it fits several papers that are not one matter: a ledger's line beside two invoices due on one day stays open until it is named. Records that cannot be read close nothing, and the answer says so in one line. `deadlines` with `closed: true` (`--closed`) lists each closed one with the quote, date and chat.

The bank closes nothing. When a debit of the whole `invoice_total`, to the cent and in its currency, is booked from the document date on, with a reference of the sheet in the purpose or its IBAN as the payee's, `deadlines` adds the line `possible payment of <amount> on <date>; ask the person`; money back from that payee on or after that day removes it.

### Original
| Field | Required | Meaning |
|---|---|---|
| `file` | yes | Path relative to the data folder with forward slashes, for example `auto/akten/2026-03-02-beispiel-leasing-antrag-1.jpg`. No drive letter, no leading `/`, no `\`, no `:`, no `.` or `..` segment |
| `sha256` | yes | SHA-256 of the file's content when it was filed, 64 hex digits |

An original is an inbox file, which is moved, or, with the person present, an image, PDF or mail file anywhere else on this machine named by its full path, which is copied and stays where it is, unchanged. That holds for the data folder too, except `_europenny` and what is filed already: a file a sheet lists, one named after a sheet beside it (`<id>.pdf`, `<id>-2.pdf`) or one with the hash of an original. A paper of the person's own in a folder that has the name of the sheets folder is copied like any other. Refused: network and device paths, system folders and AppData (on macOS `~/Library` except iCloud Drive and `CloudStorage`), the homes of other users, another europenny data folder, links on the way, hidden files and folders and those whose name starts with a dot, on Windows cloud files that are not on this machine, and a file that is filed already. A network share mounted into the file system on Linux or macOS is not recognised as one, and neither is a cloud file there that is not downloaded yet: reading it downloads it. A read-only or unattended server and a reading run (`EUROPENNY_SESSION_RUN`) file from the inbox only.

`europenny intake write` fills this list when it files the originals; a draft that already carries `originals` is refused. A filed original keeps its extension in lowercase, except that a `.md` original is filed as `.md.txt` (every `.md` in a sheets folder is read as a sheet) and a missing or unusual extension becomes `.bin`. A bad entry is a structure error. `europenny facts check` warns when a listed original is missing. Comparing the content with `sha256` reads every original, so it runs only with `europenny facts check --verify-originals`; a mismatch is the warning "original changed after filing".

**The receipt.** `sheet_check` (and `europenny intake check`) ends with a receipt for the draft, the vault it is filed into and its originals in order: `r2-`, 8 hex digits of the SHA-256 of the draft, of the vault name and of each original, and 12 of one SHA-256 over all of them. `sheet_write` needs it, in every profile that offers it, and refuses under the write lock, right before filing, when the draft or any original no longer matches, naming which file changed and saying to read it again, or when it is written into another vault than the one checked; `europenny intake write` takes it as `--receipt`, or writes knowingly unchecked with `--unchecked`. For a write that corrects a sheet the receipt holds the SHA-256 of that sheet instead of originals, so an edit made by hand after the check is not overwritten. The receipt proves that what is filed is what was checked. It does not prove that the session read the file it checked: a file replaced between the session reading it and `sheet_check` hashing it is filed as checked. That gap stays.

### Correcting a sheet
A sheet that is still `reviewed: false` is corrected by checking and writing it again: the whole sheet, the same `id` and `vault`, no originals and no `source` (or the same). The source and `originals` are carried over, the paper is not touched, the earlier version is kept as `_europenny/replaced/<id>-<hash>.md` and named in the run log, and the sheet counts as filed anew for the digest. `sheet_check` says beforehand that the write corrects and lists old and new of every field, fact and deadline that changes; the write says it again. The run log gets a line before the sheet is replaced, so the digest shows the change even when the run dies in between. Another subject is refused: that is another paper. Only in a chat with the person, not on the unattended or read-only server and not on the command line. A sheet that is or ever was reviewed, by the run log, is never overwritten, nor is one in a folder below the sheets folder: write a new one with `supersedes`.

## Integrity rules
The check compares facts across all sheets that share a `subject`.

1. **Conflict:** two sheets hold the same `key` (after reading aliases, see Vocabulary) with values that differ under rule 4 and neither sheet supersedes the other (directly or through a chain).
2. **Level ranking:** `document` beats `user` beats `estimate`. A conflict between different levels is reported as resolved in favour of the higher level, as a warning. A conflict between equal levels is an error that needs a decision.
3. **Supersession:** if sheet B lists sheet A in `supersedes`, B's value wins silently for every shared key.
4. **Comparison:** see "Comparison" below. Numbers are decimals built from the text in the file, never floats; `512.4` equals `512.40`, and a quoted `"512.40"` equals the unquoted number. Text with a leading zero, hex or exponent form, and everything under `refs`, stays text. A unit on one side only is a warning.
5. **Unknown values:** a fact whose value is the string `unknown` never conflicts.
6. **Structure errors:** missing required field, `id` not matching the file name, `vault` not matching the folder, a `supersedes` entry that does not exist, a supersession loop, a duplicate `key` within a sheet, a duplicate YAML key at any level, content after the first YAML document, an empty value, an unquoted value that looks like a date but is not one, a missing or unknown `level`, an `estimate` without a `note`, an `originals` entry with an unsafe path or a malformed hash.
7. **Unreviewed sheets** count in the check and are listed separately.
8. **Nothing is dropped silently.** A sheet stays in the model whenever its YAML parses and its `subject` is readable; a bad field becomes an error and is left empty. A fact with a missing or unknown level is kept at the lowest rank and still takes part in conflict detection. Only a missing key, an empty value or a deadline without a valid date drops an entry, always with an error.
9. **Unknown fields** in the header, a fact or a deadline are a warning with a hint when the name is close to a known one.
10. **Unknown after known:** when a superseding sheet says `unknown`, the subject card keeps the nearest known value along the supersession chain and marks it.
11. **Loops:** no sheet in a supersession loop counts as replaced, so its values stay in the comparison.
12. **Only current values are compared.** A value that another sheet has replaced for that key is not reported against anything.
13. **Document-scoped facts.** A fact is either a standing term of the subject (scope `subject`: a rate, an end date, a notice period, a tariff) or true only for its own document or period (scope `document`: invoice totals, amounts due, due dates, billing periods, balances, readings, payslip amounts, withheld taxes, settlement results, refunds, claims, payouts, appointments, the odometer). The scope comes from the fact's own `scope` field, else from the vocabulary key, else, for a key outside the vocabulary, `document` when the sheet's `type` reads as `invoice`, `payslip`, `statement` or `settlement` and `subject` otherwise. Document-scoped facts never conflict across sheets and never beat or are beaten by another sheet; within one sheet the duplicate checks still apply. The card shows a document-scoped key with its value from the newest sheet (by `doc_date`) that carries it; a sheet replaced through `supersedes` by another sheet carrying the key never supplies it, whatever its date. The other values are in the JSON card under `earlier`. When two sheets of the newest date give different values and neither replaces the other, the card shows both (`same date` in text, `same_date` in JSON) and the check gives a `scope` info note: no tie is broken silently. Twelve monthly invoices with twelve different totals are therefore not a conflict. Standing facts behave as in rules 1 to 12.

Matching is forgiving where it is safe: `type`, `subject_type`, `status` and `level` are case-insensitive, `.md` in any case is accepted, and sub-folders of the sheets folder are read. `subject` and fact keys allow lowercase Unicode letters.

## Comparison
The test is what a good adviser would bother the person with. A difference that changes nothing they do is settled quietly and stays traceable; one that matters is a conflict. One function decides for the check, the card, the index and the search (`compare` in `crates/europenny-facts/src/compare.rs`).

| Two values of one key | Result |
|---|---|
| Amounts of money in one currency, at most 0.02 apart (`ROUNDING`), both from 5.00 on | agree (rounding) |
| The same amount, one side naming a period the other leaves out (`EUR/year` and `EUR`) | agree. A key with a cadence says the period itself: `monthly_rate` in `EUR` against `EUR/year` differs |
| The same amount per month and per year, or in two currencies | differ |
| Something paid once against something paid per period | differ |
| Dates, counts, percentages, prices per unit (ct/kWh, EUR/km), amounts below 5.00, under any key | differ unless equal |
| Identifiers, flags, classes (`steuerklasse`, `sf_klasse`) | differ unless equal; spaces and case never count |
| Text of any other key, against text or a typed value | agree, and are said to read differently |

Whether two texts mean the same is for the session to judge, so words are never a conflict and never silent: `sheet_check` lists them (`reads differently from <sheet>: ... - same meaning?`), the card shows the other text beside the value (`(also: "..." in <sheet>)`), and `subject` with `key` shows both texts.

Two cents is what adding net, VAT and gross in another order gives; below 5.00 a cent can be a price per kilometre written in plain `EUR`. Of values that agree the newest sheet's is shown. The others are in the fact's `also` (JSON, `facts card`, and `subject` with `key`); the short card shows only other wording. Of several values a cent apart each, any two at the level of the shown one that differ by more than 0.02 make the fact disputed. When a paper names the period, the card shows that unit (`EUR/year`). The bank cross-check uses the same 0.02 (docs/MONEY.md).

## Vocabulary
The vocabulary is a default, never a fence. It names the usual subject types, document types and fact keys so that two sheets of one subject use the same key for the same thing; anything outside it is allowed and never blocks a check or a write.

It comes from two packs built into europenny, `packs/core.toml` (types and generic English keys) and `packs/de.toml` (German instruments such as `kaltmiete`, `selbstbeteiligung`, `sf_klasse`, `kfz_steuer`, and German aliases), plus an optional `_europenny/vocab.toml` in the data folder. `europenny facts vocab [subject-type] [--data DIR] [--json]` shows it; the MCP tool `intake_guide` with `subject_type` gives a type's keys in short form.

Naming: English `lowercase_snake` keys, cadence first (`monthly_rate`, `yearly_cost`), `_net` and `_gross` suffixes where VAT matters, German names for German instruments.

Each key has a `kind` (`money`, `date`, `duration`, `count`, `percent`, `text`, `flag`, `identifier`, `class`: one of a fixed set, such as a tax class), an optional `cadence` (`monthly`, `quarterly`, `yearly`, `one_off`; only for amounts that are paid, so a tax-year amount or a withheld tax has none), a `scope` (`subject`, the default, or `document`; see Integrity rule 13), a one-line `meaning`, the subject `types` it belongs to (none: every type, a generic key) and `aliases`. An alias belongs to the types of its key, so one word may mean different keys in different types: `monatsbeitrag` is `monthly_premium` for `insurance` and `monthly_fee` for `membership`.

**The alias rule.** An alias silently changes which facts are compared, so a wrong alias produces false conflicts and false overrides. An alias must mean exactly its key in every ordinary use within that subject type. It must not add anything the word itself does not carry: no cadence, no net or gross, no advance versus total, no component versus whole. A cadence may be implied only where German household usage is practically uniform (Leasingrate, Kaltmiete, Warmmiete, Abschlag and Grundgebuehr are monthly). So `beitrag`, `gehalt`, `salary` and `rate` are not aliases (a Beitrag is often yearly, a salary offer often quotes a year), `nebenkosten` is not `nebenkosten_vorauszahlung` (the advance, not the total), and `finanzrate` is `finance_rate_net`, the financing component of a lease rate, not `monthly_rate`. No single generic word is an alias of a fact key unless it is an established abbreviation used as a key in practice (`fin`, `malo`, `kest`, `hu`). When in doubt the alias is left out: an unknown key costs one information line, a wrong alias corrupts the comparison. A pack test enforces the single-word part. The same rule applies to aliases in `_europenny/vocab.toml`.

**The subject type** of a subject is the latest standard type any of its sheets gives (by `doc_date`, then id; an alias counts as its standard type). A freeform type never overrides a standard one: a sheet typed `car-lease` in a `lease` subject gets the information "freeform type `car-lease`; the subject is read as lease". Only when no sheet gives a standard type is the latest freeform type used. With a standard type the subject uses the generic keys and that type's keys; with only a freeform type, the generic keys only; with none, all keys.

**Reading keys.** A vocabulary key is always read as itself. An alias is read as its key everywhere: in the conflict check, the level ranking, supersession, the card, the bank cross-check and search. The sheet keeps the key as written; the card shows the standard key and, in the fact's flags, `written as <alias>`.

**Findings.** Severity `info` is new: it is listed, counted separately and never changes an exit code.

| Finding | Severity | When |
|---|---|---|
| `alias` | warning, only in the check of a new draft | A fact uses an alias: "`leasingrate` is read as `monthly_rate`; write `monthly_rate`". Also when one sheet gives a key under two names with the same value; with different values that is a `conflict` error |
| `kind_mismatch` | warning | A `money` key with a number but no currency unit (`EUR`, `ct`, `EUR/kWh`), or with a date or true/false; a `date` key whose value is not a date. `none`, `n/a`, `open`, `unbefristet`, `unknown` and an empty value pass for a date key (an open-ended contract has no end date); text such as `none` passes for a money key |
| `subject_type` | warning | Sheets of one subject give different standard subject types (or, with no standard type, different freeform ones). With freeform types only, it says that no type-specific aliases are applied, only the generic keys |
| `unknown_key` | info | Once per sheet: the keys outside the vocabulary, each with the nearest standard keys |
| `type_name` | info | A `type` or `subject_type` outside the standard list (with the nearest standard names), or written as an alias |
| `possible_duplicate` | info | Different keys of one subject hold the same number (equal, at most 0.02 apart in the unit, or within 0.01 %; same unit; never zero) or the same date. One line per group of such keys, naming up to five and "N more"; at most five groups per sheet, then a count. Quiet when both are vocabulary keys of different kind or cadence, a `_net`/`_gross` pair, or dates |
| `scope` | info | Where a scope could hide something. A key outside the vocabulary taken as per-document from the document type while another sheet of the subject gives it as a standing term with another value: "`<key>` differs from <value> in <sheet>; treated as per-document because this is an invoice; if it is a standing term, set scope: subject" (not for two per-document sheets: recurring invoices differ by nature). A per-fact `scope` against the vocabulary: "`monthly_rate` is marked per-document here; the vocabulary treats it as a standing term". Two sheets of the same date with different values for a per-document key. At most five default and override notes per sheet, then a count |

**`_europenny/vocab.toml`** extends or overrides the packs with the same format:

```toml
[subject_types]
pension = { meaning = "Private or company pension plan", aliases = ["rente"] }

[document_types]
offer = { meaning = "Offer or quote before a contract" }

[keys]
expected_pension = { kind = "money", cadence = "monthly", meaning = "Expected monthly pension at retirement age", types = ["pension"] }
monthly_rate = { aliases = ["leasing_rate_eur"] }
monthly_advance = { scope = "document" }
```

An entry for an existing name replaces only the fields it gives; its aliases are added to the existing ones. A new key needs `kind` and `meaning`, a new type needs `meaning`; `scope` defaults to `subject`. Names and aliases are `lowercase_snake`; an alias may not equal a key or type name or stand for two keys of one subject type, and a key's `types` must exist. A file that does not parse or breaks these rules, and a `_europenny/vocab.toml` that is a folder, is an error finding of `europenny facts check` naming the file (and the line where there is one), and the standard vocabulary stays in use until it is fixed.

## Exit codes
- `check`: 0 clean, 1 warnings only (including "no sheets found"), 2 errors. Information findings never count.
- `deadlines`: 2 when deadlines may be missing from a sheet, which means the sheet did not load, a deadline entry was dropped, the `deadlines` field is malformed, an unknown field sits in the header or in a deadline entry, a YAML key is duplicated, or content follows the first YAML document. The affected sheets are listed by id.
- `subjects` and `deadlines`: 1 when no sheets were found, 2 when sheets were found but none could be read.

## Subject card
The card names the subject type when one is given. For each key (the vocabulary key when the fact uses an alias, with `written_as` naming the alias) the card shows the winning fact with value, unit, level, source sheet, document date, the sheet's review state and status, and its note. A fact with an unresolved equal-level conflict carries `disputed` and the competing values; values that agree but read differently are under `also`. Each fact carries its `scope`; a document-scoped key shows the newest document's value, flagged `latest of N documents` in text, with the older values under `earlier` in JSON only. The card also lists the subject's `refs`, open deadlines, sheets and load issues. In JSON, numbers are decimal strings with a kind tag (`number`, `text`, `date`, `bool`).

## Index entry
An index entry describes one file or folder of the data folder that is not a fact sheet; why and how it is used is in `docs/INDEX.md`. It is one markdown file with YAML frontmatter, read with the same YAML reader as a sheet: `_europenny/index/<path>.md` for a file (`auto/CAR-LEDGER.md` gives `_europenny/index/auto/CAR-LEDGER.md.md`), `_europenny/index/<folder>/_folder.md` for a folder. The location decides which path an entry describes; a `path` field that names another file is an error, one that differs from the location only in case a warning (a folder renamed in case; writing the entry again updates it). A file named `_folder` cannot have an entry.

| Field | Required | Type | Meaning |
|---|---|---|---|
| `path` | yes | string | The file relative to the data folder, forward slashes, spelled as on disk; a folder ends with `/` |
| `kind` | yes | string | `ledger`, `note`, `draft`, `letter`, `contract`, `invoice`, `statement`, `research`, `export`, `photo`, `data`, `other`; any other value is information only |
| `title` | yes | string | Short human title |
| `summary` | yes | string | At most 500 characters: what the file holds and when to open it |
| `subjects` | no | list or string | Subject keys (`valid_key` as for sheets) |
| `doc_date` | no | date | The date the content speaks for |
| `skip` | no | string | A reason; such an entry has no facts and no deadlines |
| `generated_by` | no | string | Who drafted the entry |
| `read` | yes for a new entry | map | How much of the file was read: `extent`, `parts`, `deadlines` and, at a limit, `more`; see "Reading record". A folder entry without it is `pointer` |
| `source_sha256` | yes | string | 64 hex digits: the stamp of the file (a folder: of its listing) taken with `index stat` before the file was read; check and write refuse a draft without it or with a stamp the file no longer has. It shows that the file did not change between stamp and write, not that it was read; a folder's stamp covers names, sizes and times only |
| `facts` | no | list | The sheet's fact fields (`key`, `value`, `unit`, `level`, `note`, `scope`), plus `subject` (required unless the entry names exactly one subject; then that one) and `where` (one line) |
| `deadlines` | no | list | The sheet's deadline fields, plus an optional `subject` (default: the entry's only subject) |
| `sha256` | written by europenny | string | SHA-256 of the file; for a folder, of its listing (below) |
| `size` | written by europenny | integer | Bytes of the file; for a folder, the sum over the covered files |
| `modified` | written by europenny | string | The file's modification time, UTC to the second; for a folder, the newest of the covered files |
| `indexed` | written by europenny | string | When the entry was written or its stamps last refreshed, UTC to the second: `2026-12-18T09:30:00Z` |

A draft that carries `sha256`, `size`, `modified` or `indexed` is refused; `europenny index write` adds them as the last header lines. The one-line rule applies to `path`, `kind`, `title`, `skip`, `generated_by`, subjects and `where`; `summary` may wrap but holds no tab or other control character. Within one entry a fact key may occur once per subject. Limits: 60 facts, 30 deadlines, 16 KB for the whole entry file (with the stamps; a draft must leave 170 bytes for them). An entry at 60 facts or 30 deadlines must say `read.more`; without `more: false` it counts as holding less than its file. Unknown fields are warnings, as for sheets.

A folder entry covers every in-scope file below the folder that has no entry of its own and is not below a deeper folder entry. Its listing is taken over every in-scope file below the folder, whatever entries they have, so writing an entry below never makes it stale: one line `<path><TAB><size><TAB><modified>` per file (`modified` as in the stamp, `-` when unknown), sorted by path, each ending with a line feed; `sha256` is taken over that text.

The entry check runs the vocabulary on the facts, each read under the subject type the sheets of its subject give: an alias and a value that does not fit its key's kind are warnings, keys outside the vocabulary and a `kind` outside the standard list are information. Index findings never change the exit code of `europenny facts check`.

## Bank store
SQLite, by default `<data>/_europenny/europenny.db`. `schema_migrations` lists the applied migrations. `Store::open`, used only by writing commands under the data folder's write lock, applies the missing ones in one transaction (the run log gets a `bank_migrate` line) and refuses a store from a newer build. `Store::open_read_only`, used by every reading path, opens with SQLite's read-only flags and changes nothing: an older store is read as it is, and what it lacks is named in a line. A migration is never edited once released.

| Version | Name | What it does |
|---|---|---|
| 1 | initial | `transactions` (one row per booking, id `<content hash>-<ordinal>`) and `imports` (one row per import: file, time, rows read, new, skipped, first and last date) |
| 2 | acknowledgements | `acknowledgements` (finding id, note, time); recomputes the normalized payee |
| 3 | statements | `statements` (account, account name, period, currency, opening and closing balance in minor units or empty, `balance_checked`, `balance_by`, source file and its SHA-256, time, bookings and how many were new, the draft as given, `proof_broken_at` and `proof_broken_reason`); `imports` gains `source_sha256` (the file's SHA-256, where the import recorded it); `transactions` gains `statement_id` (empty for CSV rows), `value_date`, `bank_id`, `retired_at` and `retired_reason`; `coverage`, `booking_sources` and `held_rows` (below) |
| 4 | anchors | `anchors` (account, date, balance in minor units, currency, `at` start or end of day, `by_value_date`, source `statement` or `import`, source file and row, statement or import id, time), filled from every stored statement's printed balances; `finding_answers` (finding key and id, series, kind, expected date, `state`, the person's words, the severity, outstanding count and payments the answer was given for, time, `migrated`), filled with one `seen` answer per old acknowledgement (keep-both decisions stay in `acknowledgements`); `account_closures` (account, closed from, the person's words, time) |

Before an older store is upgraded, `Store::open` copies its file beside it as `<name>.v<old>.bak` (by exclusive create; an existing name is never written and `<name>.v<old>-2.bak` and so on are tried; a failed copy stops the upgrade), under the write lock, and the `bank_migrate` run log line names the copy. Migration 3 leaves every booking, import and acknowledgement as it is, creates `statements`, `coverage` and `held_rows` empty, and gives every stored booking one `booking_sources` row (origin `legacy`, noted as the first source as kept before). Not released yet, so it was extended in place during B1; a store that records version 3 but lacks a table or column of its final form was written by an earlier development build and is refused with that message. The migration test builds a store as versions 1 and 2 wrote it, reads it read-only (nothing changes, the file stays at its version), then opens it for writing and checks bookings, acknowledgements and the legacy sources. Migration 4 backs up the same way; a reader on a version 3 store reads no anchors (no stretch is proven), reads old acknowledgements as `seen` and knows no closed account, and says so in its upgrade line.

`anchors` holds the balances a bank stated; the proof between two of them is read over the live bookings each time, never stored (see `docs/MONEY.md` (c)). A CSV import records them only from a profile that maps a balance column and an order.

`booking_sources` keeps every source of a booking: `transaction_id` (empty for a held row not yet accepted), `origin` (`csv`, `statement`, `legacy`), `import_id`, `statement_id`, `line`, `source_file`, the booking's date, value date, amount, currency, counterparty, purpose and raw text as that source gave them, a `note` and `recorded_at`. A retired booking keeps its row in `transactions` with `retired_at` and `retired_reason` (the person's words); it is left out of every reading and count. Only the person retires or restores one (`booking_retire`, `europenny bank retire`); a statement never does.

`held_rows` keeps an export row that was not stored: the import and source row, file and line, account, dates, amount, currency, texts, kind, bank id and raw text, `reason`, `candidates` (stored bookings it probably is), `statement_id` (the balance-checked statement whose period it falls in), `held_at`, and once the person accepted it `accepted_at` and `transaction_id`. Accepting stores the booking and sets `balance_checked` to 0 on every statement whose period it falls in, with `proof_broken_at` and `proof_broken_reason`.

**What "balance-checked" means.** A statement is stored with `balance_checked` = 1 when both printed balances were given and its bookings add up from one to the other; the store then holds exactly its lines as the live bookings of the account in its period (by `balance_by`). That proves the period's sum and that no booking is missing or doubled in it. It does not prove each line: errors that cancel out, a wrong date inside the period, and a balance computed instead of read all pass, and it says nothing outside the period or about other accounts.

`coverage` holds one row per account and source: `account`, `period_from`, `period_to`, `firmness` (`balance_checked`, `export`, `not_balance_checked`), `last_day_partial`, `running_balance_consistent`, `source_file`, `profile` (a CSV import's profile name), `statement_id`, `import_id`, `recorded_at`. A CSV import covers, for each account, that account's own first to last booking in the file with firmness `export`, the last day marked possibly partial; the days strictly inside a stretch whose running balance is consistent are a second `export` row with `running_balance_consistent` set (a fact about the file; a CSV import never writes `balance_checked`: what a running balance proves comes from its anchors, `docs/MONEY.md` (c)); a statement covers its period. It is not filled in for imports made before version 3 (their rows do not say exactly which accounts a file held). See `docs/STATEMENTS.md`.

## Bank profile
A profile describes one bank's CSV export, as TOML: `name`, `delimiter`, `quote`, `strip_bom`, `encoding` (`utf-8` default, `windows-1252`, `iso-8859-1`), `skip_lines` (lines before the header), `date_format` (a pattern with `dd`, `mm`, `yyyy`), `currency`, `default_account` (when no column names the account); `[amount]` with `decimal_separator`, `thousands_separator`, `currency_symbols`, `minor_digits`, `sign` (`negative_is_debit` or `positive_is_debit`); `order` (`oldest_first` or `newest_first`, the row order, needed to check a running balance); `status_column` with `pending_values` (cells that mark a row as not yet booked: never stored); `[columns]` with the header names of `booking_date`, `amount`, `payee` (required) and `value_date`, `iban`, `purpose`, `kind`, `account_id`, `account_name`, `category`, `subcategory`, `card_time`, `balance` (the balance after the row), `bank_id` (the bank's transaction id; with it, account and id alone identify a booking); `[kinds]` mapping bank labels to kinds. Stored profiles live at `<data>/_europenny/profiles/<name>.toml`; the name is lowercase letters, digits and hyphens and equals the file's `name`. The kinds and their meaning are in `crates/europenny-bank/src/profile.rs`.

## Statement booking list
What a session read from a statement, as TOML:

| Field | Required | Type | Meaning |
|---|---|---|---|
| `account` | yes | string | A name for the account the person recognises |
| `account_id` | yes | string | The account's IBAN or number as printed; spaces are ignored. Missing, or fitting several stored accounts, is an error |
| `currency` | no | string | Default `EUR` |
| `from`, `to` | yes | date | The statement period |
| `opening_balance`, `closing_balance` | no | integer | As printed, in minor units; without both the statement is not balance-checked |
| `balances_at` | with balances | string | Where the balances are printed, for example `page 1 top; page 2 bottom` |
| `balance_by` | no | string | `booking_date` or `value_date`: which date the statement sums by; absent is booking date, with a warning |
| `source` | yes | string | The statement file's path inside the data folder |
| `bookings` | no | list | One table per booking, below |

A booking: `date` (required), `value_date`, `amount` (required, integer minor units with sign, negative is money leaving: `-49.90` is written `-4990`; a decimal is refused), `counterparty` (required, not empty), `purpose`, `iban` (the counterparty's), `kind` (required, a profile kind), `same_as` (the id of the live stored booking this line is: same account, amount and currency, at most two days from the line, not named by another line, not a line of another balance-checked statement), `new` (`true`: none of the stored bookings). Unknown fields are refused, and `supersedes` is refused with a hint: a statement cannot retire a stored booking. Example: `fixtures/statements/`.

## Session files
What the session tools keep (`docs/SESSIONS.md`). Every file is generated by europenny below `_europenny/`, written as a new file renamed into place under the write lock, and read strictly: a line that does not fit is an error naming the line, never skipped silently. Times are UTC, RFC 3339.

**Queue**, `_europenny/sessions/queue.jsonl`: one JSON object per line, one line per session id, unknown fields refused. Fields: `session_id` (lowercase letters, digits, `-`, `_`, at most 100), `transcript` (absolute path of a `.jsonl` file, or `.jsonl.zst`; `size` and `stamp` are then those of its content), `cwd`, `first_seen`, `last_marked`, `size` and `modified` and `stamp` of the transcript when last registered (`stamp` is `<size>-<seconds>.<nanoseconds>`), `state` (`new`, `read`, `rewritten`, `archived`, `unreadable`, `gone`, `own`, `refused`), `reason` (why unreadable or refused), `noted` (when a note was last stored), `read_bytes` and `read_position` (how far the notes read: bytes of the transcript and the last typed position within them), `noted_stamp` (`<read_bytes>:<hash>` of that part: what the digest, the sweep and a note compare to tell growth from a rewrite), `probed`, `source` (`hook`, `sweep`, `note` or `lookup`: who registered it first; `lookup` is a session found in a root by its id), then when set `archived` (the `stamp` last taken into the archive), `archived_parser` (the reader version it was taken in by: the sweep archives a session again when its stamp differs or when the reader is newer, and the newer reader starts a stretch by its rules), `archived_position` (the last typed position archived), `read_from` (the chat's boundary, fixed once: `"whole"` under a configured root, `{"since": "<time>"}` under a learned root; a chat registered before the field existed gets `"whole"` when it was noted, so no message a note already read is hidden (the context stored with its records still goes by the learned root's time), and otherwise what a new chat gets; a configured root that holds the chat reads it whole whatever it holds, the field kept), `forgotten` (when `session forget` removed its archive: never archived again; there is no undo) and `lost_bytes` (bytes of the transcript as last seen that the archive never took in before the transcript went: lost; never cleared). A session whose transcript is gone and whose archive holds typed messages is `archived` with the reason "the transcript is gone; the tool's archive keeps the person's typed messages": counted as unread, read from the archive; without an archive it is `gone`. A session with typed messages beyond `read_bytes` is `new` with an unread part; one whose noted part no longer hashes the same is `rewritten` with the reason "this transcript was rewritten since it was noted: positions may have changed; earlier records are kept": not counted as unread, waiting for an attended re-read, which sets it back to `read` or `new`. A line that does not parse is counted and reported, and dropped at the next write of the queue.

The client a chat was typed in is told by the name of its transcript, in the queue and in the archive's header alike: `rollout-<YYYY-MM-DDThh-mm-ss>-<uuid>.jsonl` (or `<uuid>_<uuid>` for a thread set back), with `.zst` behind it when Codex packed it, is Codex and the session id is the part after the time; any other name is Claude Code. No field repeats it. `own` also holds for a Codex thread the person did not type (a subagent's, a script's), with the reason.

**Clients without hooks**, `_europenny/sessions/clients.json`: `{"clients": [{"client": "codex", "home": "<absolute folder>", "found": "<time>"}]}`, unknown fields refused, at most 16. Written by the sweep that first finds transcripts there; `found` is the boundary its chats get as `read_from`. A lost file is written again with the earliest boundary stamped on that client's chats in the queue. While it is damaged no new chat of such a client is read, and the coverage lines say to remove it. Version 0.1.0 does not know the file and reads no Codex chat.

**Spool**, `_europenny/sessions/spool/<nanoseconds>-<pid>-<n>-<session>.json`: one registration by `session mark`: `session_id`, `transcript`, `cwd`, `event`, `reason`, `marked`, `size`, `modified`, `stamp`, then when set `own` (true: registered under `EUROPENNY_SESSION_RUN`, the reading run's own session) and `refused` (why the transcript path is not read: not below a configured root). Written as `.tmp-<name>` and renamed into place, never overwritten; removed only by the sweep that folded it into the queue, after the queue is written. A file that does not parse is moved to `spool/bad/` (a free name `<name>.1`, `<name>.2`, ... if taken), never deleted.

**Newer files.** A field a version does not know in one of these files, a value it does not know in a field it does, a block it does not know in a session note, or more learned transcripts folders than it keeps, was written by a newer europenny. The refusal says so, with what to do (restart the chat, then "update europenny"), before the detail; nothing is written. A chat registers itself all the same where it can: beside a newer list of learned folders (what is read of the chat waits), and beside a newer `_europenny/folders.json` when `[folders]` names both folders. An archive whose latest stretch has a higher `parser`, or a queue entry with a higher `archived_parser`, is left as it is, while the chat is read and noted from its transcript. The same holds for `_europenny/folders.json` without both names in `[folders]`, a drop folder's marker and the manifest of an interrupted write or pull, which is left as it is for the newer version to finish. In `europenny.toml`, which the person edits, an unknown field is a mistake to correct, or a setting this version is too old for; one in `[sessions]` does not keep a chat from being registered.

**Changing a format.** Binding for every later version: a change to the format of any file europenny writes also adds a field that 0.1.0 does not know, written before the changed part. In a session note the order in the file does not count: the fields of a header or block are read by name in alphabetical order, so there the new field's name also sorts before every changed one, or the change comes as a new kind of `##` block and leaves the known fields alone. 0.1.0 stops at the first problem: only when that is a field it does not know does it say "newer", else it calls the file damaged or a hand edit. The syntax stays as it is (JSON, TOML, `- key: <json>` lines under `##` headings), because it is checked before any field. In the archive unknown fields are ignored: there a change needs a new `kind` or a higher `version` in the header. A change to how typed messages are cut raises the parser version; the bank store has its own schema version.

**Told of a version**, `_europenny/sessions/update-told-<version>`: holds the time the person was told that this version is available (`session mark --plugin-version`). `update-reminded-<version>` holds the time of the one reminder, 14 days later at the earliest.

**Archive**, `_europenny/sessions/raw/<session>.jsonl`: the tool's copy of one session's typed messages (`docs/SESSIONS.md`). Append-only, one JSON object per line, each with `kind`, written under the write lock by the run log's rule (never through a link or a file with a second name; a torn last line is closed before the next append). Unlike the other session files it is read line by line leniently: a line that does not parse, names another session or comes out of order is skipped and counted, never fatal; a file without a valid first line is not read.
```
{"kind":"header","version":1,"session":"s-1","format":"origin","transcript":"/t/p/s-1.jsonl","cwd":"/w","created":"2026-12-20T09:00:00Z"}
{"kind":"stretch","stretch":1,"parser":1,"format":"origin","transcript":"/t/p/s-1.jsonl","started":"2026-12-20T09:00:00Z","reason":"first read"}
{"kind":"message","position":1,"time":"2026-12-10T09:00:00Z","segments":[{"kind":"own","value":"Hier der Vertrag."},{"kind":"pasted","value":26}],"asked":"...","reply":"...","reply_chars":412,"files":["/w/x.md"],"start":0,"end":815}
{"kind":"read","bytes":2048,"hash":"0f3a...","at":"2026-12-20T09:00:00Z"}
```
`header` once, first: `version` (1), `session`, `format` (`origin` or `no_typed_marker`), `transcript` (the path when first archived), `cwd`, `created`. `stretch`: a reading of the transcript as one continuous text, numbered from 1, with `parser` (the version of the rules that cut typed messages into segments; a new version starts a new stretch; 2 counts the messages typed while the assistant was working, 1 did not), its `format`, `transcript`, `started` and `reason` (`first read`; the transcript was rewritten or shrank; the stretch before has no read mark; newer rules). `message`: one typed message as the digest shows it: `position`, `time`, `segments` (`own` with the person's words; `pasted` and `injected` with their length in characters only; `image`), `cut` (true when the own words were longer than 100,000 characters and were cut there, as in the digest), `asked`, `asked_from` (only under a learned root and when the typed message directly before is not kept: the time of the earliest text in `asked`; without it, nothing says that text was written since the chat's boundary, and `asked` is not used), `reply` (the turn's last assistant text, shortened) and `reply_chars`, `files` (written in the turn, at most 200), and since the finder of recent work, each optional: `files_more` (how many more), `named` and `named_more` (files its shell commands write to, at most 100), `unresolved` (write targets of commands whose path is not known), `read` and `read_more` (documents read, at most 100), `pages` (`title`, `url` of pages published), `folders` (where the turn worked) and `until` (the time of its last line); an older line lacks them and stands as it is (the parser version is unchanged, since messages are cut as before), `queued` (when true: typed while the assistant was working, a `queued_command` attachment; counted from parser 2 on), `start` and `end` (the byte range of its transcript line). A line with the position of the one before and the same segments and time replaces it (a reply that grew). `read`: the stretch was read up to `bytes` of the transcript, whose first bytes hash to `hash` (20 hex digits of SHA-256); the furthest `read` of the latest stretch is the stamp a digest from the archive gives; a `read` line may carry `work` (1: every message up to it says what its turn worked on; when the last line lacks it, the sweep reads the chat once more) and `pointers`: per `position` the fields `files` to `until` of that message as found when an earlier archive was read again, in place of what its `message` line says (nothing else of the message changes); the furthest one also carries `stats`, the reader's counts up to there (lines, skipped, without the typed marker, ...). Messages of an earlier stretch stay and are not used for a note.

**Decisions**, `_europenny/decisions.md`: a title and a note, then one block per record:
```
## d-3f9a0c41b2
- area: "wohnen"
- topic: "stay-or-move"
- kind: "decision"
- state: "current"
- text: "The person stays in the flat for another year."
- quote: "Wir bleiben noch ein Jahr hier."
- before: "Wir haben lange ueberlegt."
- asked: "Bleibt ihr in der Wohnung oder zieht ihr um?"
- words: "7c0e4b1f9a2d63580c1e"
- session: "s-2026-12-10"
- position: 4
- stated: "2026-12-10T21:14:03Z"
- recorded: "2026-12-11T07:00:00Z"
- format: "origin"
- by: "full"
```
The id is `d-` and the first 10 hex digits of SHA-256 over session, position and topic, one per line; a later version of the same message under the same topic with other words (a message the client rewrote) or with the same quote and other words around it adds the collapsed quote, its context (`before`, `after`, `words`, and `asked` for a quote under 60 characters) and the id of the version before it, so the same words read again add nothing. Each value is one JSON value on its line, so the file round-trips exactly. Fields in this order: `area`, `topic`, `kind` (`decision`, `fact`, `answer`), `state` (`current`, `superseded`, `proposed`, `rejected`), `text` (the reading session's summary), `quote` (whole sentences of the typed message), then when present `before` and `after` (the sentence directly before and after the quote in the same message, at most 200 characters each, taken by the tool), `asked` (the last 300 characters of all assistant text since the previous typed message), `words` (the first 20 hex digits of SHA-256 over all of the person's own words in the message, whitespace collapsed: how a re-read tells that the message changed around the quote; a record without it comes from an unchanged message when the text of `before` and `after` still stands around the quote, however its sentences are cut), `context_since` (the chat's boundary `asked`, `before` and `after` were taken under; absent for a chat read whole and on older records), `context_removed` (when `session context --remove` took out context that was not shown to lie after the boundary), then `session`, `also_in` (when present: other sessions holding the same statement, same quote and same message time, as a forked transcript does), `position`, `stated` (the time of the typed message; absent when it had none), `recorded`, `format` (`origin`, or `no_typed_marker` for an older transcript), `by` (`full` or `unattended`: the profile of the run that wrote it), then when present `proposal_reason` (why it waits for the person; in the unattended profile also "it would replace <id>, which counts, and was written unattended"), `confirmed` and `rejected` (when the person answered, set only by `decision_confirm`), `not_in_latest_note` (true: the latest note of its session no longer contains it), `message_gone` (when a re-read found its typed message neither in the transcript nor in the archive; ended by the person's yes), `message_unchecked` (when a re-read did not find it and not everything that may hold it could be read; ended by a re-read that finds it or finds it gone, or by the person's yes), `from` (`archive`: noted from the tool's archive, the transcript gone or unreadable), `subject`, `key`, `value`, `unit` (a fact), `previous` (the earlier version of the same session, message and topic: other words of a rewritten message, the same quote with other words around it, or another sentence of it), `replaces` (the record of the same area the note named: the two are one decision whatever their topics, and the later stated is current; a new record may not name one that is superseded already or rejected; records written before `previous` existed hold an earlier version here), `superseded_by`. A rejected record keeps out any new record of the same session and position, and any with its quote and message time. A record counts when it is not rejected and has no proposal reason or is confirmed. The versions of one record (linked by `previous`, or in older records by `replaces` with the same session, position and topic) are settled first: the latest version that counts stands for them, whatever its `stated`, and each earlier counting one is `superseded` by the next. The standing records of one area that share a topic, or of which one names the other in `replaces`, are one decision: the one with the latest `stated` (ties by position, then session; then the one that names the other) is `current`, the others are `superseded` by it. A version noted in another area than the one before it stands in its own area only. A non-counting record is `proposed` or `rejected` and replaces nothing itself; it links the versions around it, and a name of it leads on to what it replaced, else to its topic. Following `superseded_by` always ends at a current record. No record is ever removed. Blocks are sorted by area, topic, latest first.

**Stamp** of a digest and a note: `<bytes>:<hash>`, the bytes of the transcript read up to the end of its last whole line (a whole last line without a line break counts; an unfinished one does not) and the first 20 hex digits of SHA-256 over them. A typed message ends where its line ends, the line break left out. A note is bound to that prefix: the transcript may have grown, its first `<bytes>` bytes must hash the same.

**Session note**, `_europenny/sessions/notes/<session>.md`: one block per note, in the order they were stored; a later note appends its block and never changes an earlier one (the same note sent again after a failed stage, also corrected, replaces only its own last block: same stamp, range and `reread`, and with no new message at least the earlier messages that block added). A block starts with the title `# Session note <session>, messages <a> to <b>` and a note line, then a header of `- key: <json>` lines (`session`, `transcript`, `stamp`, `format`, `started`, `ended`, `noted`, `nothing`, `reader_session`, `after_position` and `to_position`: the range of typed messages it covers, after the first up to the second; `reread`: true for a re-read from the start, which replaces the session's note: its block makes the blocks it covers leave the logs; `adds_earlier`, written by the tool: the earlier messages, at or before `after_position`, the block got a record of this session for because they had none (a statement recorded in another session adds none), also named in the title, for example `no new message, adds earlier message 2`), then `## resolution <id>` blocks (`area`, `kind`, `topic`, `text`, `quote`, `position`, `state`, `subject`, `key`, `value`, `unit`, `proposal_reason`) and `## log <area>` blocks (`area`, `done`, `open`, `files`), in the same line format. A file with a block that does not parse is not overwritten.

**Projects**, `_europenny/projects.md`: a title and a note, then one block per project, sorted by slug:
```
## car-purchase
- title: "Next car"
- goal: "Choose the next car before the lease ends."
- state: "active"
- since: "2026-12-19T10:00:00Z"
- where: ["auto/next","C:/code/carfinder"]
```
The heading is the slug (lowercase letters and digits joined by single hyphens, at most 60). Each value is one JSON value on its line, parsed strictly like `decisions.md`. Fields in this order: `title` (at most 120 characters), `goal` (one line, at most 300), `state` (`active`, `parked`, `done`), `since` (when registered here, not when the undertaking began), `ended` (when last parked or done here; absent while active), `began` and `finished` (when the undertaking began and ended as the person said, `YYYY-MM-DD` or `YYYY-MM`; set by an attended run only; the card and the list show them, and where none is stated the registration date labelled "registered"), `where` (when present: up to 10 paths, relative to the data folder or absolute, without `.` or `..` parts; compared as strings only, never read), `created_by` (`full` or `unattended`: the profile of the run that created it), `session` (the creating session, when known), `end_reason` (why the person parked or finished it, for example "not a project"), `distinct_from` (when present: a list of `{"at", "by", "session", "slug"}`, the projects an attended session stated this one is different from), `history` (when present: a list of `{"at", "by", "field", "new", "old", "session"}`, one per changed field; `where` joined by ", ", empty for none), `evidence` (when present: the ids of the decision records of earlier sessions it was set up from; the records stay in their areas and the card shows them under "came up before"), `origin` (when present: `{"position", "quote", "session"}`, the person's typed words it was set up from). The area of a project is `projects/<slug>`; besides the roles and the projects there is the area `general`.

**Run log entries of the sessions**, in `_europenny/journal.jsonl`: `session_sweep`, `session_note`, `decision` (one per change to the records), `decision_confirm`, `project_set` (`created` or `changed`, the slug as id, a detail line "set up project <title> (<slug>): <goal> - by <who>, session <id>" with the evidence ids or the person's words, or with each field as `field "old" -> "new"`), `session_rewritten` (once per transcript found rewritten). The digest lists the last three by section. The digest marker `_europenny/digest-read.json` keeps, besides `read_until`, the events a read digest did not show (`events`: `section`, `id`, `line`; each list shows 20), so marking a digest read moves the "new" mark only for the projects it showed.

**Area log**, `_europenny/sessions/logs/<area>.md`: (for a project `projects__<slug>.md`, so no file name holds a path separator) generated again from all note blocks on every note that touches the area; a title, then per block, newest first, `## <date> session <id>, messages <a> to <b>` with `- done: <text>`, `- open:`, `- files:` lines and the session's decisions in the area with their ids. It is for reading; nothing parses it.

## Example
See `fixtures/data/auto/akten/` for synthetic sheets and `fixtures/intake/drafts/index-*.md` for index entry drafts.
