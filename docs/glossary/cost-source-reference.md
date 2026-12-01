---
title: Cost Source Reference
description: The provider identity a Project Cost names for the transaction its money came from.
---

A **Cost Source Reference** is the provider identity a [Project Cost](project-cost.md) carries for where its money came
from. It takes one of two canonical lowercase forms:

- `mercury::<transaction-id>` for a Mercury bank charge;
- `vertex-usage::<project-id>::<YYYY-MM>` for one Project's [Matter Workspace Usage](matter-workspace-usage.md) in one
  billing month. The Firm pays the provider on its own monthly bill, so the month's usage on the Project is the source.

It is required on every new Project Cost and is the dedup key a bulk import or a usage posting checks first, so a rerun
skips a source already posted instead of charging it twice. The rule "never record an expense without a source
reference" is enforced in the store's validation, not in a reviewer's memory. It is distinct from a [Source
Reference](source-reference.md), which supports a [Journal Entry](journal-entry.md).

See also [Project Cost](project-cost.md).
