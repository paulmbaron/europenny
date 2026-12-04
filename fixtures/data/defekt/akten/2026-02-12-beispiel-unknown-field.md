---
id: 2026-02-12-beispiel-unknown-field
title: Warning - misspelled field names
vault: defekt
type: letter
subject: broken-field-names
counterparty: Beispiel GmbH
doc_date: 2026-02-12
source: eingang/x.pdf
status: Open
reviewed: false
facts:
  - {key: amount, value: 10, unit: EUR, level: document, notes: "typo"}
Deadlines:
  - {date: 2026-12-09, what: "Deadline hidden by a misspelled field"}
---
`Deadlines` is not a known field, so nothing is read from it. The check warns and hints at `deadlines`. The status is `Open` and is accepted.
