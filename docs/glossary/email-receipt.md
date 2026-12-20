---
title: "Email Receipt"
description: "An Email Receipt records authenticated inbound summary intake and keys its durable delivery workflow."
---

An Email Receipt identifies one inbound message within a deployment and receiving mailbox. Its raw digest makes
redelivery reuse the archive, letter, and workflow key. It exists before archiving finishes, so a pending receipt can
identify interrupted intake.

Code: `store::email_receipts::EmailReceipt`.

The receipt ID correlates operational telemetry without exposing the sender or message. `email_delivery.state` is the
authoritative Slack delivery status. Receipt lookups resolve that status when a delivery record exists; before delivery,
the receipt reports its initial `not_attempted` value.

- Store: [`store::email_receipts`](../../store/src/email_receipts.rs)
- Delivery: [`store::email_deliveries`](../../store/src/email_deliveries.rs)
- Operations: [Email pipeline](../observability.md#email-pipeline)

The table is `email_receipt`.

Schema: [`email_receipt`](../../store/postgres/schema.sql).

The receipt records one summary recovery operation UUID. Its row lock keeps concurrent repairs from reopening the same
delivery. A new operation takes ownership only after the previous controller and its actual target are verified
terminal, or after an explicit retry of a parked target. A [Workflow Request](workflow-request.md) binds the operation
to its immutable input and operator authorization.
