---
title: "Email Delivery Attempt"
description: "An Email Delivery Attempt records one admitted send of an Email Receipt to Slack."
---

An Email Delivery Attempt records the correlation key, state, and provider outcome for one admitted send. A repeated
request does not create an attempt unless the delivery state permits a new send.

Code: `store::email_deliveries::EmailDeliveryAttempt`.

- Store: [`store::email_deliveries`](../../store/src/email_deliveries.rs)
- PostgreSQL mirror: `email_delivery_attempt`.

The table is `email_delivery_attempt`.

Schema: [`email_delivery_attempt`](../../store/postgres/schema.sql).
