---
title: "Filing Packet"
description: "A Filing Packet manifest records the order and exact Document revisions a lawyer reviews for filing."
---

A Filing Packet manifest lists [Document Revisions](revision.md) in filing order. Each item names its intended source
revision. After [Lawyer Review](lawyer-review.md), record the exact source and PDF revision the lawyer reviewed in the
item's `review` block. Leave that block absent for items awaiting review. Keep the manifest and its report in the
private matter workspace.

```yaml
items:
  - source_revision: 00000000-0000-7000-8000-000000000001
    review:
      source_revision: 00000000-0000-7000-8000-000000000001
      pdf_revision: 00000000-0000-7000-8000-000000000002
  - source_revision: 00000000-0000-7000-8000-000000000003
```

Get the revision IDs from `navigator site document log`. Immediately before handoff, run:

```bash
navigator site document filing-packet-check --project <code> --manifest <path>
```

The report shows each item's current source revision and readiness. Missing or superseded revisions block readiness.
Changing the intended source also requires a new review. The command returns 1 if any item needs attention and 2 if the
check cannot run. The lawyer authorizes any submission separately.
