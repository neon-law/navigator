---
title: "Daily Chat Allowance"
description: "The $20.00 daily limit on assistant usage a Firm pays for one Person on its side."
---

A **Daily Chat Allowance** pays for the assistant's reply drafts in the Inbox's [Reply Review](reply-review.md) for each
Lawyer, Admin, and Owner. A [Person](person.md) has one $20.00 allowance across Firms. It resets at midnight in the
America/Los_Angeles time zone. The [Firm](firm.md) that holds the Conversation pays the usage from its operating funds.

Code: `store::daily_chat_allowance::reserve`.

Before each provider request, Navigator reserves the maximum cost. A request that would exceed the remaining allowance
stops before reaching the provider. A completed request uses the measured cost and releases the difference. A provider
error releases the reservation.

The table is `daily_chat_allowance`.

Schema: [`daily_chat_allowance`](../../store/postgres/schema.sql).
