---
title: "Invoice Destination Approval"
description: >-
  The retained record that a firm lawyer collected one invoice into the Firm's Operating account.
---

Every [Matter Invoice](matter-invoice.md) collects into the matter's state IOLTA, or the [Firm](firm.md)'s Nevada IOLTA
where the Firm has confirmed that state's rules allow it. A retainer invoice holds the client's money there until it is
earned; a work invoice is drawn against that retainer, and the earned money then moves from the IOLTA to the Firm's
Operating account. Collecting an invoice straight into Operating is an exception: any firm lawyer on the matter may
approve it for earned work, with a reason. An advance, a deposit, or a flat fee not yet earned always collects into
trust (ABA Model Rule 1.15(c)), and a missing trust route never moves money to Operating.

Code: `store::invoice_destinations::OperatingApproval`, `store::invoice_destinations::choose`.

The approval is the audit record: who approved, when, why, the destination, and the reviewed invoice digest. The invoice
or [Matter Billing Batch](matter-billing-batch.md) that collects under it references it, and every retry stays pinned to
it. It is never edited or deleted.

The table is `invoice_destination_approval`.

Schema: [`invoice_destination_approval`](../../store/postgres/schema.sql).

Vocabulary: [`store::invoice_destinations`](../../store/src/invoice_destinations.rs).
