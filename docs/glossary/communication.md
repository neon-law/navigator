---
title: "Communication"
description: "A Communication is one project-scoped message on a matter, including email, SMS, and an internal note."
---

One message on a matter: an email, SMS, call, or internal note. The row always names a Project. Email and SMS land here
when an Owner assigns the conversation and move with a reassignment. Communications are server-only: a Project
repository carries no pointer for one.

Code: `store::communications::Communication`, `store::communications::record_call`, `store::communications::correct`,
`cli::projects::communication::create`.

- An internal note is not shown to the client and is not included in an external send.
- **A call is a Communication**, logged after the fact on the `call` channel with its structure: direction, counterparty
  and role, start and duration, whether it was recorded and with whose consent, the meet-and-confer issue, and what was
  agreed. Each agreement stays `unconfirmed` until a confirming email Communication naming the call is logged. A logged
  call is internal by default; a call with opposing counsel is always internal.
- Replaying the same channel and source message identifier returns the existing Communication in that Project.
- An inbound email can acknowledge an outbound one; the sent row's `receipt_acknowledged_at` is the earliest linked
  acknowledgment. It records an acknowledgment and does not verify delivery with an email provider.
- Retiring a mistaken entry removes it from current views but keeps its content, documents, reason, actor, and time.
  Correcting a misfiled direction keeps the earlier values, actor, time, and reason in its history.

Commands: [Logging Communications](../project-repositories.md#logging-communications).

The table is `communication`.

The table is `communication_correction`.
