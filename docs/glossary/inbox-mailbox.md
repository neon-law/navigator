---
title: "Inbox Mailbox"
description: "A personal or shared receiving scope for a Firm's Conversations."
---

An Inbox Mailbox groups the [Conversations](conversation.md) received by one personal account or a separately routed
shared address. The verified account owner uses an [Inbox Mailbox Grant](inbox-mailbox-grant.md) to share a Conversation
or delegate the mailbox to a named Firm teammate. A shared mailbox uses a Navigator roster.

Code: `store::inbox::mailboxes::Mailbox`, `store::inbox::mailboxes::visible_mailboxes`.

A shared mailbox reads the author of a relayed message from the Google Group's original-author headers when the Group
rewrote `From` to its own address. A message from a Firm teammate that passes DKIM for the teammate's domain joins its
thread as the Firm's outgoing mail. Any other message is inbound. Both wait for review: outgoing mail is matched to a
Project by its outside recipient, and inbound mail by its author. A person approves the Project before either is filed.

An exact [Project](project.md) code leads the match. Start the message with `PROJECT: <code>`, or put a hyphenated code
in the subject. The review proposes that open Project unless a case number or the correspondent names another. A
teammate can forward mail to the shared address alone when it names a code.

When `NAVIGATOR_INBOX_RECEIPT_FROM` names a sender, the person who approves a filing gets a receipt in the email thread
with a link to the filed record. Each filed message and attachment has its own receipt, and nobody else on the thread
gets it. The mail provider must accept the sender's domain. Code: `workflows_service::filing_receipt::FilingReceipts`.

An Inbox Mailbox scopes [Inbox Ingress](inbox-ingress.md). The same original can have independent receipt and review
history in two mailboxes. [Project](project.md) participation continues to govern access to filed records.

The table is `inbox_mailbox`.

Schema: [`inbox_mailbox`](../../store/postgres/schema.sql).
