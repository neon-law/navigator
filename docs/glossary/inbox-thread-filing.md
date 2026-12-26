---
title: "Inbox Thread Filing"
description: "One lawyer confirmation that files an email Conversation's listed Messages and attachments to a Project."
---

A lawyer reviews an email [Conversation](conversation.md) against a [Project](project.md) they participate in. The list
shows each Message and attachment as on file, not yet filed or already filed elsewhere. One confirmation files the
listed items that are not yet on file. A Message that arrives later needs its own confirmation.

The record names the Project, the reviewer, the review revision and the exact items. Messages become internal
[Communications](communication.md) and attachments become documents through [Inbox Attachment
Filing](inbox-attachment-filing.md). Confirming again finishes what is still unfiled. Filing gives Project participants
the filed Messages and leaves the mailbox private.

Code: `store::inbox_triage::thread::review`, `store::inbox_triage::thread::approve`. CLI: `navigator inbox file`.

The table is `inbox_thread_filing`. Schema: [`inbox_thread_filing`](../../store/postgres/schema.sql).
