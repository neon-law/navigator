---
title: Cost Source Reference
description: The provider identity a Project Cost names for the transaction its money came from.
---

A **Cost Source Reference** is the provider identity a [Project Cost](project-cost.md) carries for where its money came
from. It takes one of two canonical lowercase forms:

- `mercury::<transaction-id>` for a Mercury bank charge;
- `vertex-usage::<project-id>::<YYYY-MM>` for one Project's [Matter Workspace Usage](matter-workspace-usage.md) in one
  billing month. The Firm pays the provider on its own monthly bill, so the month's usage on the Project is the source.

A confirmed cost requires its source reference. A receipt-backed expense can remain estimated while awaiting a Mercury
match. Posting by source reuses the cost for that transaction. A [Source Reference](source-reference.md) supports a
[Journal Entry](journal-entry.md).

See also [Project Cost](project-cost.md).
