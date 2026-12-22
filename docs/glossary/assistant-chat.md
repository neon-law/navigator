---
title: "Assistant Chat"
description: "An Assistant Chat is one signed-in client's private exchange with Navigator's assistant."
---

One signed-in client's private exchange with Navigator's assistant, a Claude [LLM](llm.md) hosted on Google Cloud, at
`/portal/chat`. Only that [Person](person.md) can read it. Lawyers use the assistant to draft replies in the Inbox's
[Reply Review](reply-review.md) instead. Other callers receive the response for a chat that does not exist. Its entries
are [Assistant Turns](assistant-turn.md). A [Conversation](conversation.md) records correspondence with an external
account. A chat becomes unavailable 30 days after it starts. A daily DBOS job deletes expired chats and their turns from
the live database. Logical exports omit both. Restricted disaster recovery backups can temporarily retain copies.
Navigator purges expired chats before serving requests against a restored database. See [point-in-time
recovery](../postgres-kubernetes.md#backups-and-point-in-time-recovery).

Code: `store::assistant_chat::AssistantChat`, `store::assistant_chat::create`.

A chat runs at one [Firm](firm.md). It can search the Projects its owner can read at that Firm, or narrow to one
[Project](project.md).

While it answers, the assistant may call read-only tools from the [Navigator MCP](navigator-mcp.md) catalog, such as the
glossary lookups `navigator glossary list` and `navigator glossary show` offer on the command line. Each request runs
through MCP authorization as the chat's owner at the serving Firm and records the access decision in the audit log.

A client prepays with [Workspace Credit](workspace-credit.md) on their personal Project. The assistant reserves the
maximum cost before each provider request and charges the measured cost.

The table is `assistant_chat`.

Schema: [`assistant_chat`](../../store/postgres/schema.sql).
