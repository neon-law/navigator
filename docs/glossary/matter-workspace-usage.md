---
title: "Matter Workspace Usage"
description: "One completion's model usage in a Matter Workspace, recorded at the rates the provider charged."
---

**Matter Workspace Usage** records one completion in a [Matter Workspace](matter-workspace.md): the
[Project](project.md), the [Person](person.md) who asked, the billing month, the model, and its token counts (fresh
input, output, five-minute and one-hour cache writes, and cache reads). It also records the rate charged for each class
in integer USD micros per million tokens, and the completion's cost. A failed completion records nothing.

Code: `store::matter_workspace::NewWorkspaceUsage`, `store::matter_workspace::record_usage`.

Rates come from the gateway's dated rate table (`gateway::rates::RATE_TABLE`), one row per model, Vertex location, and
effective date, read from Google's partner-model price page. The workspace completes on the US multi-region endpoint
(`us`) at that endpoint's rates. A model or location with no row refuses to run. A completion's cost is every token
count times its rate, summed and rounded up once to the whole micro. The charge passes through to the client with no
markup.

The client prepays it. Each completion's cost is debited from the Project's [Workspace Credit](workspace-credit.md) when
it settles, so the debit is the charge and no [Project Cost](project-cost.md) is posted for it.

Once a month, the `WorkspaceCreditReconciliation` DBOS job compares the previous month's completion debits with the GCP
billing export's Anthropic partner-model SKUs on Vertex. It reads the export's own currency and compares exact decimals.
A variance over one dollar or one percent goes to the operations channel for the lawyer. The remedy is a new dated rate
row, never a retroactive client charge. The same job checks that the debits' trust cents equal the month's earned
workspace draws, and that each Project's credit equals its unearned workspace funds in the IOLTA mirror.

The table is `matter_workspace_usage`.
