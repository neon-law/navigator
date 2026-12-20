---
title: "E-Filing Transaction"
description: >-
  One submission an e-filing service provider (EFSP) accepted for delivery to a court, recorded on a Project with the
  status the provider last reported.
---

One submission an e-filing service provider (EFSP) accepted for delivery to a court, recorded on a [Project](project.md)
with the status the provider last reported: what happened after the [E-Filing](e-filing.md) step submitted. The notice's
**transaction id**, or its **envelope number** when that is absent, keys the row, so a later report updates it.

Code: `store::efiling_transactions::EfilingTransaction`, `store::efiling_transactions::record`,
`cli::projects::efiling::record`, `cli::projects::efiling::pair`.

- **Leads.** Each lead filing in an eFileNV envelope is its own row (`<envelope>:<filing id>`) with its own `status`,
  `service_status` (`pending`, then `served`), and court-local `filed_at` as printed. The envelope's row holds only the
  receipt and fee. Neither the envelope number nor an eFileNV payment Transaction Id names a lead.
- **Status** is `submitted`, `accepted`, `rejected`, or `unknown` (the notice named no status). A report without a
  decision never replaces `accepted` or `rejected`. A rejection keeps the clerk's reason word for word, creates no
  [Docket Entry](docket-entry.md), and lists the case's other open or accepted transactions, since a proof of service
  can be accepted while the paper it proves is rejected.
- **Filed is not accepted.** `filed_on` is the date the court deems the paper filed; `accepted_on` is the clerk's
  acceptance. Both, and the [Conformed Copy](conformed-copy.md), are refused unless the status is `accepted`. The
  submitted and conformed [Assets](asset.md) belong to the same Project.
- `party_service` records per-party portal service; `needs_entered_order` marks a proposed order returned only as a
  received copy.
- An accepted envelope's fee, linked to one internal [Receipt Document](receipt-document.md), stays pending until the
  Firm verifies the settled card charge and records one confirmed [Project Cost](project-cost.md).

Recording, pairing, and fee settlement: [Project repositories](../project-repositories.md), "An EFSP status email
records an E-Filing Transaction".

The table is `efiling_transactions`.
