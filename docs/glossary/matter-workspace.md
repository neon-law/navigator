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

An answer is not legal advice, and the page says so. Each entry is an [Assistant Turn](assistant-turn.md) kind: a
prompt, a reply, or a tool call and its result. Unlike an [Assistant Chat](assistant-chat.md), a Matter Workspace is
attributed to a Project.

Model usage passes through to the client at the provider's price and is recorded as [Matter Workspace
Usage](matter-workspace-usage.md).

The table is `matter_workspace_turn`.
