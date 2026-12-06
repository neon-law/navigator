---
title: "Matter Workspace"
description: "A Project's shared exchange in which a client asks an AI model about their matter at cost."
---

A **Matter Workspace** is a [Project](project.md)'s shared exchange with an AI model, a Claude model reached through
Vertex AI. A client-side participant asks questions about their own matter there. The model answers from the
[Documents](asset.md) the firm has made client-visible on that Project, through two read-only tools that list them and
read their text. It never sees an internal Document.

The exchange belongs to the Project, not to the Person who typed. Every participant on the matter reads the same
transcript, so the lawyer sees what the client asked and can correct an answer. Firm-side participants read it but do
not ask, because every question is billed to the client. A Clerk, a non-participant, and every participant on a matter
whose [Brand](brand.md) does not offer the workspace get the answer for a matter that does not exist. The offering
Brands are listed in `store::matter_workspace::WORKSPACE_BRANDS`.

Each offering Brand declares which skills its workspace loads in `store::matter_workspace::WORKSPACE_SKILLS`, by id in
the `sandbox-skills` workspace catalog (`sandbox-skills/workspace/<id>/SKILL.md`). Daybridge loads
`divorce-client-questions`. The model reads a skill as context; a skill adds no tools. A declared id the catalog does
not hold stops every answer before any model call.

An answer is not legal advice, and the page says so. Each entry is an [Assistant Turn](assistant-turn.md) kind: a
prompt, a reply, or a tool call and its result. Unlike an [Assistant Chat](assistant-chat.md), a Matter Workspace is
attributed to a Project.

Model usage passes through to the client at the provider's price and is recorded as [Matter Workspace
Usage](matter-workspace-usage.md). The client prepays it as [Workspace Credit](workspace-credit.md). Before each model
call, the most that call could cost is reserved against the credit: every byte of the request priced as a token at the
dearest input rate, plus the maximum answer at the output rate. A balance that cannot cover it makes no call. The
question is kept, and the client is told the credit has run out and offered a top-up. An answer that needs more tool
passes than the credit covers stops with a message saying so. A finished call settles at its actual cost and releases
the rest; a failed call releases all of it. Every participant sees the balance, rounded down to the cent, and what the
last answer cost.

Each turn is deleted 30 days after it is written, and the page says so. The daily `AssistantChatPurge` DBOS job deletes
them alongside expired Assistant Chats (`store::matter_workspace::purge_expired_turns`), except on a Project under a
[Legal Hold](legal-hold.md). Usage rows and Workspace Credit movements hold no prompt text and are kept.

The table is `matter_workspace_turn`.
