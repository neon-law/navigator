---
title: "Invoice Destination Approval"
description: >-
  The retained record that a firm lawyer collected one invoice into the Firm's Operating account.
---

Billed time and reimbursed expenses are earned when invoiced, so a [Matter Invoice](matter-invoice.md) for them collects
into the Firm's Operating account; keeping earned fees in trust would commingle the firm's money with the client's.
Money paid in advance belongs in trust until earned (ABA Model Rule 1.15(c)): an advance, a deposit, or a flat fee not
yet earned collects into the matter's state IOLTA, or the Firm's Nevada IOLTA where the Firm has confirmed that state's
rules allow it. A missing trust route never moves unearned money to Operating; if the fee agreement makes a flat fee
earned, any firm lawyer on the matter may approve Operating for it with a reason. A lawyer may still keep any invoice in
trust.

Code: `store::invoice_destinations::OperatingApproval`, `store::invoice_destinations::choose`.

The approval is the audit record: who approved, when, why, the destination, and the reviewed invoice digest. The invoice
or [Matter Billing Batch](matter-billing-batch.md) that collects under it references it, and every retry stays pinned to
it. It is never edited or deleted.

The table is `invoice_destination_approval`.

Schema: [`invoice_destination_approval`](../../store/postgres/schema.sql).

Vocabulary: [`store::invoice_destinations`](../../store/src/invoice_destinations.rs).
