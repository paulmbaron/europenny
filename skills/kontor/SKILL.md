---
name: kontor
description: Personal paperwork intake and weekly check. Use when the user sends or drops a document (photo, PDF, mail) that belongs to their finances, contracts, insurance, car, tax or household, or asks for the weekly check, open items or deadlines.
---

# kontor: intake and weekly check

Paths: the data folder is `DATA_FOLDER` (local git, no remote). The system repo is `SYSTEM_REPO`. The schema is `docs\SCHEMA.md` in the system repo. Rule files inside the data folder (a `CLAUDE.md` in a vault) apply on top of this skill. Replace both placeholders when installing the skill.

## Mode 1: intake of a document
1. **Read the whole document yourself.** Photo: view it. PDF: read every page. Mail: read it and save the attachments. Note what you could not read or did not see (`pages_seen`).
2. **Classify:** document type, vault, subject. Reuse an existing subject key if one fits (search the `akten` folders for the counterparty and the reference numbers).
3. **File the original** next to the sheet under the same id, or leave it where it is and reference it in `source`. Move items out of `eingang` once filed.
4. **Write the fact sheet** at `<vault>\akten\<id>.md` following the schema. Levels: `document` only for what the document itself states; `user` for what the user said; `estimate` for anything calculated, with the inputs in `note`. Set `reviewed: false`.
5. **Integrity check:** compare the new facts with existing sheets of the same subject and with the vault's narrative ledger. If the kontor binary is built, run `kontor facts check <data folder>`. A conflict between equal levels is put to the user; a higher level wins and is reported.
6. **Cross-check money against the bank** where the document claims payments or announces a debit.
7. **Update the rest:** deadlines and open items in `_kontor\OPEN-ITEMS.md`; one pointer line in the vault's narrative ledger; a line in the tax ledger if tax-relevant.
8. **Commit** in the data folder: one commit per intake.
9. **Report in five lines or fewer:** what it is, the numbers that matter, what it changes, conflicts found, deadlines. Ask for the user's ok; on ok set `reviewed` to today's date and commit.

Never invent a value. A missing value is `unknown`.

## Mode 2: weekly check
1. Ask for a fresh bank export if the last one is older than a week; import it (`kontor bank import`).
2. Run `kontor bank findings` and `kontor facts deadlines --within 30`.
3. Scan the mailbox (read-only) for bills, contract letters and confirmations since the last check; run intake on each relevant one.
4. Process everything in `eingang`.
5. Report: balances, what is due in the next 30 days, what is overdue, what we are waiting for, anything that looks wrong. Update `_kontor\OPEN-ITEMS.md` and commit.

## Limits
- Reading mail and browser pages is fine; sending, submitting or cancelling anything needs the user's approval for that action.
- Health findings stay in the health notes; fact sheets in a health vault cover invoices and insurer letters only.
