---
title: "Workspace Credit"
description: "Prepaid Assistant Chat credit held in trust on a Project and debited at provider cost."
---

**Workspace Credit** is a [Project](project.md)'s prepaid balance, in integer USD micros. A client's personal Project
holds the one balance for [Assistant Chat](assistant-chat.md) at each [Firm](firm.md). The client can see it and open a
[Credit Top-Up](credit-top-up.md) from Profile. Each completion debits its provider cost in USD micros without markup.
The balance never goes below zero.

The balance is the sum of append-only movements: `top_up`, `reservation`, `release`, `debit`, `refund`, and
`adjustment`. Each carries an idempotency key, so a replay changes nothing. Before a completion, its worst-case cost is
reserved. The reservation succeeds only if the available balance (the settled balance less open reservations) covers it,
and two reservations for one Project never interleave. Settlement debits the actual cost and releases the rest. A
reservation nobody settles expires after 15 minutes and a sweep releases it.

Workspace Credit is client money held in trust as an advance for costs, in the [IOLTA Account](iolta-account.md) of the
Project's state. A personal Project defaults to the Firm's Nevada IOLTA Account. Its credit movements carry their trust
postings on the same ledger rows, so they can post before a retainer Notation exists. The trust movements carry the
`matter_workspace` phase. After every movement, those funds equal the settled balance rounded down to the cent, which is
also the balance the client sees. A top-up deposits its whole amount. A debit draws from trust, and a refund returns to
the client, exactly the cents by which the rounded-down balance falls. A reservation moves nothing in trust.

Closing the Project settles the credit. The balance pays the Project's outstanding invoices first, oldest first, each
recorded as a client-visible payment. The rest is refunded to the client in whole cents. Each step is keyed, so
repeating the close repeats nothing.

Every read and write names the Project's [Firm](firm.md). A Project on another Firm reads as not found.

The table is `workspace_credit_movement`.
