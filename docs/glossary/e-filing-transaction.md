---
title: "E-Filing Transaction"
description: >-
  One submission an e-filing service provider (EFSP) accepted for delivery to a court, recorded on a Project with the
  status the provider last reported.
---

One submission an e-filing service provider (EFSP) accepted for delivery to a court, recorded on a [Project](project.md)
with the status the provider last reported. A state court that takes filings only through approved EFSPs never answers
the filer directly. A notice names a **transaction id** or, when that field is absent, an **envelope number**. The
recorded identifier is the row's key on its Project, so another report for the same identifier updates the row.

**Envelopes and leads.** An eFileNV envelope can carry several lead filings. Each lead is its own row, keyed
`<envelope>:<filing id>` and naming its `envelope`; the envelope number alone never names a lead, and an eFileNV
notice's payment Transaction Id never names a filing. The envelope's own row (`transaction_id` equal to `envelope`)
holds the one receipt and fee and never a decision, service or stamped copy. Each lead keeps its own `status`,
`service_status` (`pending` until a Notification of Service, then `served`), and `filed_at`, the court-local filing time
exactly as the provider printed it. One lead can be accepted while another is returned.

The table is `efiling_transactions`. It is distinct from the [E-Filing](e-filing.md) workflow step, which submits; this
row records what the provider says happened afterwards.

**Status.** `status` is closed: `submitted` (sent, no answer yet), `accepted`, `rejected`, or `unknown`. `unknown` is
what a notification-only email produces — one that names the transaction but not its status — and its note says to log
in to the EFSP to read it. A report without a decision (`submitted`, `unknown`) never replaces a recorded `accepted` or
`rejected`.

**Read from the portal.** Some providers' emails name only the transaction: a Journal Technologies "Filing Confirmation"
or "Filing Notification" says the status changed, not to what. The lawyer reads the outcome in the portal's filing list
and records it with `efiling record --portal-status accepted --accepted-on <date>` or
`--portal-status rejected --reason "<the clerk's words>"`; the reason is stored as the row's `note`, word for word.
Recording never creates a [Docket Entry](docket-entry.md). A rejection lists every other transaction in the same case
that is still `submitted` or `unknown`, or already `accepted`, because it may depend on the rejected paper: a proof of
service can be accepted while the paper it proves is rejected.

**Per-party service.** `party_service` records, per party as the portal names it, whether the portal electronically
served the filing (`--portal-served` and `--portal-not-served`). A later read replaces only the parties it names. Any
party served makes `service_status` `served`; the envelope's own row never carries it.

**Filed is not accepted.** `filed_on` is the date the court deems the document filed; `accepted_on` is the date the
clerk accepted it. A court can deem a document filed on the day it was received even when acceptance comes later, so the
two are stored separately. Both, and the [Conformed Copy](conformed-copy.md), are refused unless the status is
`accepted`: a pending filing is never recorded as filed.

**Which version.** `submitted_document_id` names the submitted revision ([Asset](asset.md)), and `conformed_document_id`
names the court-stamped return. Both must be on the same Project.

**Judge-signed returns.** A proposed order comes back from the EFSP only as a *received* copy. `needs_entered_order`
marks the row until the entered order is obtained.

**Filing fees.** An envelope is accepted when it, or any of its leads, is. An accepted envelope can link one internal
[Receipt Document](receipt-document.md) for the observed fee. Until the Firm verifies a settled card charge, the amount
stays pending on the envelope. Settlement records the reviewer and the exact bank source privately. It creates or links
one confirmed [Project Cost](project-cost.md) and preserves the receipt link in Finances.

- Commands: `navigator project efiling record` and `navigator project efiling pair` · Store:
  [`store::efiling_transactions`](../../store/src/efiling_transactions.rs)

Schema: [`efiling_transactions`](../../store/postgres/schema.sql).
