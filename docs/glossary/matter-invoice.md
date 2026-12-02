---
title: "Matter Invoice"
description: >-
  One invoice on a Project's ledger: a Stripe invoice Navigator drafted, or money collected outside Stripe, with its
  payments.
---

One invoice for a [Project](project.md). Stripe is the only invoice issuer: Navigator composes a draft [Stripe
Invoice](stripe-invoice.md) from a [Matter Billing Batch](matter-billing-batch.md) or from lines a lawyer writes with
`navigator project invoice create`, and the lawyer reviews it before `navigator project invoice send`. Money collected
outside Stripe (in person, by check, by wire, or otherwise) is recorded on the same ledger with its source and external
id.

Each invoice carries its status (`pending`, `draft`, `sent`, `paid`, `void`, or `uncollectible`), its amount, the
destination its payment lands in (the matter's trust account, or the Firm's Operating account by a lawyer's recorded
[Invoice Destination Approval](invoice-destination-approval.md)), and the reason it was voided or marked uncollectible.
Payments are immutable rows in `matter_invoice_payment`; an invoice is paid once they cover it, and a partial payment
leaves a balance.

A discount, write-off, or payment credit appears as a line with a reason. Use `--credit`, `--credit-reason`, and one
source: `--credit-payment <payment-uuid>` for an unused payment balance or `--credit-transfer <journal-entry-uuid>` for
a cleared trust transfer. Navigator checks the matter and currency and reserves the amount when it records the draft. It
checks clearance again before sending, including a transfer carried by a replacement. The same allocation follows the
original and its replacements. A draft whose credit has no recorded allocation needs a new draft with an eligible
source. A zero-balance invoice is finalized as a record with nothing to pay.

To replace an issued invoice, create a Stripe draft with `--replaces-invoice <original-uuid>` and lines that match the
original total. The draft shows the original total, payments carried, and the replacement balance. Disable collection on
the original before the responsible lawyer runs `navigator project invoice approve-replacement <draft-uuid>
--original-inactive`. Approval records the actor, moves linked time and expenses to the draft, and closes the original
to new payments. Then send the reviewed draft.

The client Finances tab offers the finalized Stripe PDF or the shared invoice Document revision a lawyer links to an
issued invoice recorded outside Stripe. See [Client invoice PDFs](../stripe-billing.md#client-invoice-pdfs).

The table is `matter_invoice`.

Use `navigator project invoice payments <invoice-uuid>` to find a recorded payment UUID.

The table is `matter_invoice_payment`.

The table is `matter_invoice_credit`.

The table is `matter_invoice_replacement`.

Schema: [`matter_invoice`](../../store/postgres/schema.sql) and
[`matter_invoice_payment`](../../store/postgres/schema.sql).

Vocabulary: [`store::matter_invoices`](../../store/src/matter_invoices.rs).
