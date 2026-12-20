---
title: "Inbox"
description: >-
  An Inbox is the Firm queue of inbound Conversations across supported channels before and after Project assignment.
---

The Firm's queue of inbound Conversations across supported channels. An unassigned Conversation stays on the Firm. A
separate Project attribution operation links it to a Project in the same Firm and records who moved it.

Code: `store::inbox::Conversation`, `store::inbox::ingest_inbound`, `webapp::inbox`.

Lawyers open `/app/inbox` from the Inbox card on `/app/lawyer`, also reached through `/app/lawyers`. Channel, Brand, and
unread filters work together. Conversations show their receiving account, sender, interaction type, provider
identifiers, and message timestamps. Select My Inbox or a shared [Inbox Mailbox](inbox-mailbox.md) to see its own
conversations and [Inbox Work](inbox-work.md). One views rail lists Inbox, Assigned to me, Unassigned, Needs review,
Snoozed, Done, Sent, and Trash, with open counts for the first three drawn from the list's own scoped query. A thread
opens with an action bar: Claim, Done or Move to Inbox, Snooze, Mark unread, and Archive in Gmail when ready. Firm
membership governs the Firm Inbox. Mailbox grants govern scoped conversations, and Project participation governs filed
records. Unassigned social replies require the Owner or the Firm's Admin DRI.

A personal Gmail thread shows each Message's filing state. **Archive in Gmail** confirms the current account and
provider thread, verifies filing and required Project Pointers, then removes the Inbox label from the verified message
IDs. A new unfiled reply blocks a new archive action. A reply delivered during the mutation keeps its label.

- Schema and queries: [`store::inbox`](../../store/src/inbox.rs) —
  [`store/postgres/schema.sql`](../../store/postgres/schema.sql)
