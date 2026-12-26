---
title: "Deadline Proposal"
description: "A cited court date awaiting lawyer approval before entry as a Deadline."
---

A candidate court date for a [Project](project.md). An express date cites a signed order. A calculated date cites its
triggering record and filed [Authority](authority.md). A [Hearing](hearing.md) may cite a served notice, court calendar,
or written clerk confirmation. Each citation records the original file version, digest, and passage.

Code: `model::deadline_proposals::Kind`, `store::deadline_proposals::stage`.

The table is `deadline_proposal`. Each revision retains its source receipts, lawyer decision, and publication status.

A lawyer or supervised clerk prepares the proposal. The reviewing lawyer confirms the displayed revision or returns it
for correction. DBOS publishes only the approved revision as a [Deadline](deadline.md). The existing effective date
governs pending amendment approval.

Home and Deadlines link to the Project's review queue. The selected [Firm](firm.md) limits it to participating Projects.

[Queue and review court dates](../deadline-proposals.md) describes the CLI, evidence and keyboard controls.
