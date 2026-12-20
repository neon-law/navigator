---
title: "Deadline Proposal"
description: "A Deadline Proposal is a cited date for a lawyer to review before recording a Deadline."
---

A candidate court date in a [Project](project.md). An express date cites a signed order. A calculated date cites the
triggering record and a filed [Authority](authority.md). A Hearing may cite a served notice, a court calendar record or
a clerk’s written confirmation. Each citation identifies the original file version, digest and highlighted passage.

Code: `model::deadline_proposals::Kind`, `store::deadline_proposals::stage`.

The table is `deadline_proposal`. Each row preserves the submitted revision and its source receipts. The lawyer's
decision and the publication status belong to that revision.

A lawyer or supervised clerk can prepare a proposal. The reviewing lawyer confirms the displayed revision or returns it
for correction. DBOS publishes the approved revision as a [Deadline](deadline.md). Until approval, a proposal stays in
the review queue. A later amendment keeps the existing effective date until the lawyer confirms the change.

Home and Deadlines link pending proposals to their Project’s court date review. Selecting a Firm narrows the queue to
that Firm’s participating Projects.

[Queue and review court dates](../deadline-proposals.md) describes the CLI, evidence and keyboard controls.
