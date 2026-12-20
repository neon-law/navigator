---
title: "Matter Workspace"
description: "The link that opens a private Assistant Chat narrowed to one Project."
---

**Matter Workspace** opens an [Assistant Chat](assistant-chat.md) narrowed to one [Project](project.md). Each
participant has their own transcript. The chat uses the same [Workspace Credit](workspace-credit.md) or [Daily Chat
Allowance](daily-chat-allowance.md) as any other Assistant Chat.

Code: `store::matter_workspace::WorkspaceTurn`, `store::matter_workspace::append`.

A [Brand](brand.md)'s skill text guides the chat, with its tools limited to the Projects the participant can read.
Daybridge loads the `divorce-client-questions` skill from the workspace catalog. The chat becomes unavailable after 30
days, and the transcript purge respects a [Legal Hold](legal-hold.md) on the Project.

The table is `matter_workspace_turn`. The daily transcript purge removes its expired turns when the Project has no Legal
Hold. [Usage](matter-workspace-usage.md) and credit records contain no transcript text and remain available for
reconciliation.
