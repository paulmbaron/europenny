---
id: 2026-03-20-beispiel-leasing-bestaetigung
title: Leasing confirmation, Muster Kombi
vault: auto
type: confirmation
subject: lease-4711
counterparty: Beispiel Leasing GmbH
doc_date: 2026-03-20
received: 2026-03-24
source: eingang/2026-03-20-bestaetigung.pdf
status: open
reviewed: 2026-03-25
tax: none
facts:
  - {key: monthly_rate, value: 635.10, unit: EUR, level: document, note: "Page 1"}
  - {key: end_date, value: 2029-04-17, level: document}
  - {key: residual_value, value: 14250.00, unit: EUR, level: document}
deadlines:
  - {date: 2026-11-20, what: "Early cancellation window closes", action: "Decide on early return and write to Beispiel Leasing"}
  - {date: 2026-12-18, what: "Mileage declaration due", action: "Send odometer photo", done: false}
  - {date: 2026-06-30, what: "Insurance proof due", done: true}
---
Confirmation. It does not list the application as superseded, so the monthly rate disagrees (acceptance case 3) and the end date shows a user fact beaten by a document fact (case 4).
