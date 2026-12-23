---
title: "Inbox Mailbox"
description: >-
  An Inbox Mailbox is a personal or shared receiving scope for Conversations within a Firm.
---

An Inbox Mailbox groups the Conversations received by one personal account or a separately routed shared address. The
verified account owner uses an [Inbox Mailbox Grant](inbox-mailbox-grant.md) to share a Conversation or delegate the
mailbox to a named Firm teammate. A shared mailbox uses a Navigator roster.

Code: `store::inbox::mailboxes::Mailbox`, `store::inbox::mailboxes::visible_mailboxes`.

A shared mailbox reads the author of a relayed message from the Google Group's original-author headers when the Group
rewrote `From` to its own address. A message from a Firm teammate that passes DKIM for the teammate's domain joins its
thread as the Firm's outgoing mail. Any other message is inbound and waits for review.

An Inbox Mailbox scopes [Inbox Ingress](inbox-ingress.md). The same original can have independent receipt and review
history in two mailboxes. [Project](project.md) participation continues to govern access to filed records.

The table is `inbox_mailbox`.

Schema: [`inbox_mailbox`](../../store/postgres/schema.sql).
