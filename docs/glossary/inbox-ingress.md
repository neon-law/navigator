---
title: "Inbox Ingress"
description: >-
  An internal admission record that prevents duplicate provider messages in a Conversation.
---

Internal plumbing for [Conversation](conversation.md) intake. The [Firm](firm.md), channel, provider account, and
provider message identifier together distinguish one delivery from another.

Code: `store::inbox::IngestInbound`, `store::inbox::ingest_inbound`.

The table is `inbox_ingress`.

Schema: [`inbox_ingress`](../../store/postgres/schema.sql).
