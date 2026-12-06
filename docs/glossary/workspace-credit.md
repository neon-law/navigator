---
title: "Workspace Credit"
description: "A Project's prepaid balance for Matter Workspace usage, held in trust and debited at Google's price."
---

**Workspace Credit** is a [Project](project.md)'s prepaid balance for [Matter Workspace](matter-workspace.md) usage, in
integer USD micros. [Credit Top-Ups](credit-top-up.md) add to it. Each completion debits it at exactly the cost recorded
as [Matter Workspace Usage](matter-workspace-usage.md), with no markup. It never goes below zero.

The balance is the sum of append-only movements: `top_up`, `reservation`, `release`, `debit`, `refund`, and
`adjustment`. Each carries an idempotency key, so a replay changes nothing. Before a completion, its worst-case cost is
reserved. The reservation succeeds only if the available balance (the settled balance less open reservations) covers it,
and two reservations for one Project never interleave. Settlement debits the actual cost and releases the rest. A
reservation nobody settles expires after 15 minutes and a sweep releases it.

Workspace Credit is client money held in trust as an advance for costs, in the [IOLTA Account](iolta-account.md) of the
matter's state. Its trust movements carry the `matter_workspace` phase. After every movement, those funds equal the
settled balance rounded down to the cent, which is also the balance the client sees. A top-up deposits its whole amount.
A debit draws from trust, and a refund returns to the client, exactly the cents by which the rounded-down balance falls.
A reservation moves nothing in trust.

Closing the Project settles the credit. The balance pays the Project's outstanding invoices first, oldest first, each
recorded as a client-visible payment. The rest is refunded to the client in whole cents. Each step is keyed, so
repeating the close repeats nothing.

Every read and write names the Project's [Firm](firm.md). A Project on another Firm reads as not found.

The table is `workspace_credit_movement`.
