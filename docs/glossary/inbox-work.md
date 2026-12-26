---
title: "Inbox Work"
description: >-
  Inbox Work tracks the teammate handling a Conversation, receipt tags, review, and whether it is Done or snoozed.
---

Inbox Work lives on a [Conversation](conversation.md). Authorized teammates can claim it, reassign it, record receipt
tags, mark it reviewed, mark it Done, or snooze it for three hours, a day, or a week. Done and snoozed Conversations
leave the [Inbox](inbox.md) and its work queues for the Done and Snoozed views; a snoozed one returns when its time
passes. The latest change records the acting Person and time. A new inbound Message returns the Conversation to the
Inbox and to review, clearing Done and snooze. Tags selected by a person survive subsequent provider deliveries.

Code: `store::inbox::work::InboxWork`, `store::inbox::work::update_work`.

Work ownership does not confer mailbox access or [Project](project.md) participation. [Inbox Triage](inbox-triage.md)
handles Project suggestions and filing approval separately.
