---
id: 2026-02-13-beispiel-bad-header
title: Structure error - unknown status, deadline must survive
vault: defekt
type: letter
subject: broken-header
counterparty: Beispiel GmbH
doc_date: 2026-02-13
source: eingang/x.pdf
status: finished
reviewed: false
facts:
  - {key: amount, value: 10, unit: EUR, level: document}
deadlines:
  - {date: 2026-12-08, what: "Deadline on a sheet with a bad header"}
---
The status is not allowed, but the sheet and its deadline stay in the model.
