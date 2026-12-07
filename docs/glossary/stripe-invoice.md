---
title: "Stripe Invoice"
description: An invoice draft created in the Stripe account configured for a Firm and billing destination.
---

Stripe is the only invoice issuer. Navigator creates an unsent Stripe draft from a [Matter Billing
Batch](matter-billing-batch.md), or from the lines, discounts, write-offs, credits, and promotion code a lawyer gives
`navigator project invoice create`. Each Firm maps a Project's governing state to its own reviewed trust destination; a
matter without one may use the Firm's Nevada IOLTA where the Firm has confirmed it is permitted. A missing route never
selects Operating: only an [Invoice Destination Approval](invoice-destination-approval.md) does. The draft retains the
state, Stripe account, and invoice identifiers so that a retry keeps its destination, and becomes a [Matter
Invoice](matter-invoice.md). The lawyer sends it through Navigator or the Stripe Dashboard. Navigator checks Stripe’s
`invoice.sent` history when it refreshes the ledger so the client can see a confirmed send. Time Entries and Project
Costs stay reserved for reconciliation. Before sending a draft, the lawyer verifies the fee agreement, ownership of the
payment, the bank account receiving the payout, and how processor fees and reversals are funded. A Stripe account
identifier alone does not establish those facts.

Run the two-account provider test with `cargo test -p billing two_account_invoice_lifecycle -- --nocapture`. It reads
`STRIPE_SANDBOX_NEVADA_SECRET_KEY` and `STRIPE_SANDBOX_OPERATING_SECRET_KEY` from the environment. Each must be an
`sk_test_` key for a distinct account. The test skips when a key is absent and rejects malformed keys before making
requests. Each run creates isolated test-clock customers, checks invoice ownership and balances, and removes its clocks
and coupon.

A lawyer can register an issued invoice with `navigator project invoice import-stripe <stripe-invoice-id>`. Choose
`--account operating` for an invoice issued on Operating. Navigator verifies the invoice on that account and records it
once. Use the matter's Finances tab to link unbilled time to the issued invoice.

Stripe notifications at `/webhook/stripe/{firm}/{account}` refresh the Firm's invoices from their authenticated provider
account. Point each account's Stripe webhook destination there for the `invoice.*` events, then store its signing secret
with `navigator site firm secret set --kind webhook`. A draft deleted in Stripe before it was sent becomes void in
Navigator, and its Time Entries and Project Costs return to unbilled. A lawyer can also use **Refresh from Stripe** in
Finances to recover a missed delivery.

An hourly missed-event check reads every provider-bound open invoice and every recently updated one from Stripe, as
Refresh from Stripe does, so a payment, a send or a draft deleted in Stripe shows within the hour. It runs unless
`NAVIGATOR_DBOS_STRIPE_INVOICE_RECONCILIATION_ENABLED=false`.
