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

The table is `matter_workspace_usage`.
