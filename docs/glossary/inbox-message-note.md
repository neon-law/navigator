---
title: "Inbox Message Note"
description: "A private note a teammate leaves on one Inbox Message, before or after its Conversation is filed."
---

A teammate with access to a [Conversation](conversation.md) can leave a note on one of its Messages. The note names its
author and time and stays on that Message when the Conversation is filed or reassigned. Reading and writing follow the
[Inbox Mailbox](inbox-mailbox.md) roster, or Firm intake access without one. A Conversation on a [Project](project.md)
also requires access to that Project.

The note is separate from the Message and from any [Communication](communication.md). It does not appear in client
views, replies, provider sync, or mail archives. Submitting the same note twice saves it once.

Code: `store::inbox::notes::add`, `store::inbox::notes::list`.

The table is `inbox_message_note`. Schema: [`inbox_message_note`](../../store/postgres/schema.sql).
