# Fact sheet schema

A fact sheet is one markdown file per incoming document. It lives at `<vault>/<sheets_dir>/<id>.md` in the data folder (default `sheets_dir` is `akten`). The YAML frontmatter is the machine-readable part. The body is short prose for a human reader.

## Frontmatter
| Field | Required | Type | Meaning |
|---|---|---|---|
| `id` | yes | string | `YYYY-MM-DD-<counterparty>-<what>`, lowercase, hyphens; date is the document date. Must equal the file name without `.md` |
| `title` | yes | string | Human title |
| `vault` | yes | string | Folder the sheet belongs to; must match its location |
| `type` | yes | enum | `contract`, `confirmation`, `invoice`, `settlement`, `notice`, `policy`, `tariff`, `payslip`, `statement`, `tax`, `letter` |
| `subject` | yes | string | Stable key of the relationship or affair, for example `lease-12345`. Facts are compared within a subject |
| `counterparty` | yes | string | Who issued the document |
| `doc_date` | yes | date | Date on the document |
| `received` | no | date | When it reached the person |
| `source` | yes | string or list | Path to the original, relative to the data folder, or a mail reference |
| `originals` | no | list | Originals filed with the sheet, each `{file, sha256}`; written by `kontor intake write`, see below |
| `pages_seen` | no | string | What part of the document was actually read |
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
| `key` | yes | Name of the fact, unique within the sheet. Lowercase letters, digits, `_`, `-` and `.` |
| `value` | yes | Scalar: number, string, date or boolean |
| `unit` | no | `EUR`, `km`, `days`, `ct/km` and so on |
| `level` | yes | `document`, `user` or `estimate` |
| `note` | no | Free text; an `estimate` must name its inputs here |

The parser accepts a configurable alias list for the `user` level, for example the person's first name, so sheets can say who stated the fact.

### Deadline
| Field | Required | Meaning |
|---|---|---|
| `date` | yes | Due date |
| `what` | yes | What happens or is due |
| `action` | no | What the person should do |
| `done` | no | Boolean, default `false` |

### Original
| Field | Required | Meaning |
|---|---|---|
| `file` | yes | Path relative to the data folder with forward slashes, for example `auto/akten/2026-03-02-beispiel-leasing-antrag-1.jpg`. No drive letter, no leading `/`, no `\`, no `:`, no `.` or `..` segment |
| `sha256` | yes | SHA-256 of the file's content when it was filed, 64 hex digits |

`kontor intake write` fills this list when it files the originals; a draft that already carries `originals` is refused. A bad entry is a structure error. `kontor facts check` warns when a listed original is missing. Comparing the content with `sha256` reads every original, so it runs only with `kontor facts check --verify-originals`; a mismatch is the warning "original changed after filing".

## Integrity rules
The check compares facts across all sheets that share a `subject`.

1. **Conflict:** two sheets hold the same `key` with different values and neither sheet supersedes the other (directly or through a chain).
2. **Level ranking:** `document` beats `user` beats `estimate`. A conflict between different levels is reported as resolved in favour of the higher level, as a warning. A conflict between equal levels is an error that needs a decision.
3. **Supersession:** if sheet B lists sheet A in `supersedes`, B's value wins silently for every shared key.
4. **Comparison:** numbers are compared exactly as decimals, built from the text in the file and never through floats; `635.1` equals `635.10`, and a quoted `"635.10"` equals the unquoted number. Strings are compared after trimming. Text with a leading zero, hex or exponent form, and everything under `refs`, stays text. Equal values with different units conflict; a unit on one side only is a warning.
5. **Unknown values:** a fact whose value is the string `unknown` never conflicts.
6. **Structure errors:** missing required field, `id` not matching the file name, `vault` not matching the folder, a `supersedes` entry that does not exist, a supersession loop, a duplicate `key` within a sheet, a duplicate YAML key at any level, content after the first YAML document, an empty value, an unquoted value that looks like a date but is not one, a missing or unknown `level`, an `estimate` without a `note`, an `originals` entry with an unsafe path or a malformed hash.
7. **Unreviewed sheets** count in the check and are listed separately.
8. **Nothing is dropped silently.** A sheet stays in the model whenever its YAML parses and its `subject` is readable; a bad field becomes an error and is left empty. A fact with a missing or unknown level is kept at the lowest rank and still takes part in conflict detection. Only a missing key, an empty value or a deadline without a valid date drops an entry, always with an error.
9. **Unknown fields** in the header, a fact or a deadline are a warning with a hint when the name is close to a known one.
10. **Unknown after known:** when a superseding sheet says `unknown`, the subject card keeps the nearest known value along the supersession chain and marks it.
11. **Loops:** no sheet in a supersession loop counts as replaced, so its values stay in the comparison.
12. **Only current values are compared.** A value that another sheet has replaced for that key is not reported against anything.

Matching is forgiving where it is safe: `type`, `status` and `level` are case-insensitive, `.md` in any case is accepted, and sub-folders of the sheets folder are read. `subject` and fact keys allow lowercase Unicode letters.

## Exit codes
- `check`: 0 clean, 1 warnings only (including "no sheets found"), 2 errors.
- `deadlines`: 2 when deadlines may be missing from a sheet, which means the sheet did not load, a deadline entry was dropped, the `deadlines` field is malformed, an unknown field sits in the header or in a deadline entry, a YAML key is duplicated, or content follows the first YAML document. The affected sheets are listed by id.
- `subjects` and `deadlines`: 1 when no sheets were found, 2 when sheets were found but none could be read.

## Subject card
For each key the card shows the winning fact with value, unit, level, source sheet, document date, the sheet's review state and status, and its note. A fact with an unresolved equal-level conflict carries `disputed` and the competing values. The card also lists the subject's `refs`, open deadlines, sheets and load issues. In JSON, numbers are decimal strings with a kind tag (`number`, `text`, `date`, `bool`).

## Example
See `fixtures/data/auto/akten/` for synthetic sheets.
