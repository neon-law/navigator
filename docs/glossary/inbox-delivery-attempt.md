---
title: "Inbox Delivery Attempt"
description: >-
  One outbound transmission attempt or provider callback for a Message.
---

Delivery evidence for a [Message](message.md), including its provider result. An unknown outcome remains recorded for
reconciliation before another transmission is considered.

Code: `store::inbox::OutboundTransport`, `store::inbox::TransportOutcome`.

The table is `inbox_delivery_attempt`.

Schema: [`inbox_delivery_attempt`](../../store/postgres/schema.sql).
