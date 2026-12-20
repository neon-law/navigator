---
title: "Workspace Credit"
description: "Prepaid Assistant Chat credit held in trust on a Project and debited at provider cost."
---

**Workspace Credit** is a [Project](project.md)'s prepaid balance for [Assistant Chat](assistant-chat.md), in integer
USD micros. A client's personal Project holds the one balance at each [Firm](firm.md); the client sees it and opens a
[Credit Top-Up](credit-top-up.md) from Profile. Each completion debits its provider cost without markup, and the balance
never goes below zero.

Code: `store::workspace_credit::Balance`, `store::workspace_credit::reserve`, `store::workspace_credit::settle`.

- The balance is the sum of append-only movements (`top_up`, `reservation`, `release`, `debit`, `refund`,
  `adjustment`), each with an idempotency key, so a replay changes nothing.
- Before a completion its worst-case cost is reserved, only if the available balance (settled balance less open
  reservations) covers it; two reservations for one Project never interleave. Settlement debits the actual cost and
  releases the rest. An unsettled reservation expires after 15 minutes and a sweep releases it.
- It is client money held in trust as an advance for costs, in the [IOLTA Account](iolta-account.md) of the Project's
  state; a personal Project defaults to the Firm's Nevada IOLTA Account. Movements carry their trust postings (phase
  `matter_workspace`) on the same rows, so they can post before a retainer Notation exists. After every movement the
  trust funds equal the settled balance rounded down to the cent, which is the balance the client sees. A top-up
  deposits its whole amount; a debit draws from trust, and a refund returns to the client, exactly the cents by which
  that rounded-down balance falls. A reservation moves nothing in trust.
- Closing the Project settles the credit: the balance pays outstanding invoices oldest first, each a client-visible
  payment, and the rest is refunded in whole cents. Each step is keyed, so repeating the close repeats nothing.
- Every read and write names the Project's Firm; a Project on another Firm reads as not found.

The table is `workspace_credit_movement`.
