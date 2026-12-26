---
title: "Inbox"
description: "A Firm's cross-channel queue of inbound Conversations before and after Project assignment."
---

The [Firm](firm.md)'s queue of inbound [Conversations](conversation.md) across supported channels. An unassigned
Conversation stays on the Firm. A separate Project attribution operation links it to a Project in the same Firm and
records who moved it.

Code: `store::inbox::Conversation`, `store::inbox::ingest_inbound`, `webapp::inbox`.

Lawyers open `/app/inbox` from the Inbox card on `/app/lawyer`, also reached through `/app/lawyers`; `/app/chat`
redirects there. The Firm Inbox reads like a chat client: views and conversations down the left, and the open
Conversation at `/app/inbox/{id}` in the main column, with its Messages as a transcript and a composer whose text opens
in a [Reply Review](reply-review.md) before anything is sent. A participating Lawyer or Clerk answers an assigned email
thread there, as on the Project's inbox. Channel, Brand, and unread filters work together. Conversations show their
receiving account, sender, interaction type, provider identifiers, and message timestamps. Select My Inbox or a shared
[Inbox Mailbox](inbox-mailbox.md) to see its own conversations and [Inbox Work](inbox-work.md). One views rail lists
Inbox, Assigned to me, Unassigned, Needs review, Snoozed, Done, Sent, and Trash, with open counts for the first three
drawn from the list's own scoped query. A thread opens with an action bar: Claim, Done or Move to Inbox, Snooze, Mark
unread, and Archive in Gmail when ready. Firm membership governs the Firm Inbox. Mailbox grants govern scoped
conversations, and Project participation governs filed records. Unassigned social replies require the Owner or the
Firm's Admin DRI.

A client reads their own Conversations at `/portal/client/inbox` and opens one at `/portal/client/inbox/{id}`: the
messages they sent and the replies the firm sent them, in order. Internal notes, unsent or failed replies, and the
firm's unread marker stay out of the client's view.

A personal Gmail thread shows each Message's filing state. **Archive in Gmail** confirms the current account and
provider thread, verifies filing and required Project Pointers, then removes the Inbox label from the verified message
IDs. A new unfiled reply blocks a new archive action. A reply delivered during the mutation keeps its label.

- Schema and queries: [`store::inbox`](../../store/src/inbox.rs) —
  [`store/postgres/schema.sql`](../../store/postgres/schema.sql)
