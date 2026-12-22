---
title: "Reply Review"
description: >-
  A Reply Review is the editable preview of an Inbox reply, naming who receives it and by which channel, before a lawyer
  sends it.
---

The last step before an [Inbox](inbox.md) reply leaves Navigator. The composer under a Firm Inbox
[Conversation](conversation.md) cannot send. **Review message** opens the text in a Reply Review that says nothing has
been sent and names the recipient and the channel: email, text message, or a social reply with its audience. The lawyer
edits the text there. Only its **Send** button posts the reply, through the same authorization as any other Inbox reply.

Code: `webapp::inbox_composer::Composer`, `portal::assistant_chat::inbox_reply::draft`.

A Lawyer, Admin, or Owner who may reply on the thread can turn on **Draft with AI** and say what the reply should cover.
The assistant reads the Conversation's recent outside-facing [Messages](message.md), never internal notes, and proposes
text that opens in the Reply Review with a reminder to check every name, date, amount, and promise. A proposal is not
stored and sends nothing. The person's [Daily Chat Allowance](daily-chat-allowance.md) pays for it.
