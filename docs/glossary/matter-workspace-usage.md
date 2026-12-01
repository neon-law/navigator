---
title: "Matter Workspace Usage"
description: "One completion's model usage in a Matter Workspace, recorded at the rates the provider charged."
---

**Matter Workspace Usage** records one completion in a [Matter Workspace](matter-workspace.md): the
[Project](project.md), the [Person](person.md) who asked, the billing month, the model, its input and output tokens, and
the rates the provider charged for them in cents per million tokens. A failed completion records nothing.

A month's charge is the Project's summed usage at those rates, rounded up to the whole cent once, so the client pays the
provider's price for the month rather than a rounded-up cent on every answer. The charge passes through to the client
with no markup.

After a month closes, a lawyer posts it with `navigator project cost workspace-usage --period <YYYY-MM> --confirm`. That
files a client-visible usage statement as the Receipt Document, in the `ai_model_usage`
[Expense Category](expense-category.md), and posts a confirmed, unbilled [Project Cost](project-cost.md) named by the
`vertex-usage::<project-id>::<YYYY-MM>` [Cost Source Reference](cost-source-reference.md). A rerun posts nothing new.

The table is `matter_workspace_usage`.
