---
title: "Matter Invoice"
description: "A Project ledger entry and payment history for a Stripe invoice or outside collection."
---

One invoice on a [Project](project.md)'s ledger: a draft [Stripe Invoice](stripe-invoice.md) composed from a [Matter
Billing Batch](matter-billing-batch.md) or a lawyer's lines and reviewed before `navigator project invoice send`, or
money collected outside Stripe (in person, by check, by wire, or otherwise) recorded with its source and external id.

Code: `store::matter_invoices::MatterInvoice`, `store::matter_invoices::Payment`,
`store::matter_invoices::InvoiceReplacement`, `cli::projects::invoice::InvoiceCmd`.

- Status is `pending`, `draft`, `sent`, `paid`, `void`, or `uncollectible`; void and uncollectible carry a reason.
- The destination is the matter's trust account, or the Firm's Operating account by a lawyer's recorded [Invoice
  Destination Approval](invoice-destination-approval.md).
- Payments are immutable rows; an invoice is paid once they cover it, and a partial payment leaves a balance.
- An [Invoice Debit](invoice-debit.md) still clearing is shown as processing and is not a payment.
- A discount, write-off, or credit is a line with a reason. A credit draws on one source: an unused payment balance or a
  cleared trust transfer. Navigator checks matter and currency and reserves the amount when it records the draft, and
  checks clearance again before sending, including a transfer carried by a replacement. The allocation follows the
  original and its replacements; a draft whose credit has no recorded allocation needs a new draft with an eligible
  source. A zero-balance invoice is finalized as a record with nothing to pay.
- A replacement matches the original total and carries its payments. Collection on the original is disabled before the
  responsible lawyer approves; approval records the actor, moves linked time and expenses to the draft, and closes the
  original to new payments.
- Clients see the finalized Stripe PDF, or a linked Document revision for an invoice recorded outside Stripe.

Procedure: [Stripe billing](../stripe-billing.md#invoice-credits-and-replacements) and [Client invoice
PDFs](../stripe-billing.md#client-invoice-pdfs).

The table is `matter_invoice`.

The table is `matter_invoice_payment`.

The table is `matter_invoice_credit`.

The table is `matter_invoice_replacement`.
