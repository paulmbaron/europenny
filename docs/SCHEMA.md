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

## Integrity rules
The check compares facts across all sheets that share a `subject`.

1. **Conflict:** two sheets hold the same `key` with different values and neither sheet supersedes the other (directly or through a chain).
2. **Level ranking:** `document` beats `user` beats `estimate`. A conflict between different levels is reported as resolved in favour of the higher level, as a warning. A conflict between equal levels is an error that needs a decision.
3. **Supersession:** if sheet B lists sheet A in `supersedes`, B's value wins silently for every shared key.
4. **Numeric comparison:** numbers are compared exactly after parsing; `635.1` equals `635.10`. Strings are compared after trimming.
5. **Unknown values:** a fact whose value is the string `unknown` never conflicts.
6. **Structure errors:** missing required field, `id` not matching the file name, `vault` not matching the folder, a `supersedes` entry that does not exist, duplicate `key` within a sheet, an `estimate` without a `note`.
7. **Unreviewed sheets** count in the check and are listed separately.

Exit code of the check: 0 clean, 1 warnings only, 2 errors.

## Example
See `fixtures/data/auto/akten/` for synthetic sheets.
