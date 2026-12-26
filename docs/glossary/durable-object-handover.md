---
title: "Durable Object Handover"
description: "A Durable Object Handover records how PostgreSQL acquired workflow ownership."
---

A Durable Object Handover records how PostgreSQL acquired ownership of [Notation](notation.md) and [Project](project.md)
Slack workflows. The receipt identifies fresh database provisioning or a cutover that left retained source state behind.
Historical receipts may also contain inventory counts and a digest. The receipt remains independent of individual
Project deletion.

Code: `store::durable_object_handover::activate_without_capture`.

The table is `durable_object_handover`.

Schema: [`durable_object_handover`](../../store/postgres/schema.sql).
