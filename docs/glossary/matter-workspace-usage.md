---
title: "Matter Workspace Usage"
description: "One completion's model usage in a Matter Workspace, recorded at the rates the provider charged."
---

**Matter Workspace Usage** records one completion in a [Matter Workspace](matter-workspace.md): the
[Project](project.md), the [Person](person.md) who asked, the billing month, the model, and its token counts (fresh
input, output, five-minute and one-hour cache writes, and cache reads). It also records the rate charged for each class
in integer USD micros per million tokens, and the completion's cost. A failed completion records nothing.

Rates come from the gateway's dated rate table (`gateway::rates::RATE_TABLE`), one row per model, Vertex location, and
effective date, read from Google's partner-model price page. The workspace completes on the US multi-region endpoint
(`us`) at that endpoint's rates. A model or location with no row refuses to run. A completion's cost is every token count
times its rate, summed and rounded up once to the whole micro. The charge passes through to the client with no markup.

A month's charge sums each completion's cost and rounds up to the whole cent once.

After a month closes, a lawyer posts it with `navigator project cost workspace-usage --period <YYYY-MM> --confirm`. That
files a client-visible usage statement as the Receipt Document, in the `ai_model_usage` [Expense
Category](expense-category.md), and posts a confirmed, unbilled [Project Cost](project-cost.md) named by the
`vertex-usage::<project-id>::<YYYY-MM>` [Cost Source Reference](cost-source-reference.md). A rerun posts nothing new.

The table is `matter_workspace_usage`.
