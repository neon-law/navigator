---
title: "Stripe Invoice"
description: An invoice draft created in the Stripe account configured for a Firm and billing destination.
---

Stripe is the only invoice issuer. Navigator creates an unsent Stripe draft from a [Matter Billing
Batch](matter-billing-batch.md), or from the lines, discounts, write-offs, credits, and promotion code a lawyer gives
`navigator project invoice create`; the draft becomes a [Matter Invoice](matter-invoice.md). The lawyer sends it through
Navigator or the Stripe Dashboard.

Code: `billing::stripe::StripeInvoiceClient`, `cli::projects::invoice::InvoiceCmd`,
`portal::stripe_invoice_webhook::webhook`.

- Each Firm maps a Project's governing state to its own reviewed trust destination; a matter without one may use the
  Firm's Nevada IOLTA where the Firm has confirmed it is permitted. A missing route never selects Operating: only an
  [Invoice Destination Approval](invoice-destination-approval.md) does.
- The draft retains the state, Stripe account, and invoice identifiers, so a retry keeps its destination. Its Time
  Entries and Project Costs stay reserved for reconciliation.
- Before sending, the lawyer verifies the fee agreement, ownership of the payment, the bank account receiving the
  payout, and how processor fees and reversals are funded. A Stripe account identifier alone does not establish those
  facts.
- Signed webhooks, an hourly missed-event check, and **Refresh from Stripe** keep the ledger current; Stripe's
  `invoice.sent` history confirms a send so the client can see it. A draft deleted in Stripe before sending becomes void
  and its work returns to unbilled. See [Stripe
  billing](../stripe-billing.md#stripe-webhooks-and-the-missed-event-check).
