---
title: "Credit Top-Up"
description: "A one-time Purchase that adds Workspace Credit to one Project, paid into trust through Stripe Checkout."
---

A **Credit Top-Up** is a one-time [Purchase](purchase.md) that adds [Workspace Credit](workspace-credit.md) to one
[Project](project.md). Only a client-side participant in a [Matter Workspace](matter-workspace.md) opens one. A top-up
is at least $10 and never expires.

The client pays through hosted Stripe Checkout on the Stripe account of the matter's trust route, so the money lands in
the [IOLTA Account](iolta-account.md) of the matter's state. Checkout shows two lines: the credit, and Stripe's card
processing fee at cost. The client pays the fee, so the full top-up reaches trust. The fee line is priced at Stripe's
standard card rate, and the fee Stripe actually charged is read back from the payment's balance transaction and kept
beside it. A difference is reported to the lawyer and never taken from trust.

Navigator records the top-up before calling Stripe, and retries reuse its Checkout. A top-up becomes `active` only after
Stripe confirms a full payment, in USD, of that Purchase. Activation then credits the Project and deposits the top-up in
trust, once, keyed on the Purchase id. The workspace page, when the client returns, and the DBOS `PurchaseActivation`
schedule both confirm payment, and either may run first. An unpaid Checkout that expires credits nothing and frees the
client to start another.

Closing the Project settles its Workspace Credit: the balance pays any outstanding invoice first, and the rest is
refunded to the client.

- Queries: [`store::credit_top_ups`](../../store/src/credit_top_ups.rs) Door:
  [`portal::credit_top_ups`](../../portal/src/credit_top_ups.rs)

A top-up is stored as a [Purchase](purchase.md) row with a `project_id`.
