---
title: "Notation Reset"
description: >-
  A Notation Reset is the daily job that deletes every Notation draft on a deployment and can report the count in Slack.
---

The daily reset of every Notation draft in a [Deployment Environment](deployment-environment.md). A draft is a
[Notation](../notation.md#notation) whose state still ranks below [Lawyer Review](lawyer-review.md) — `BEGIN` or
`intake_persisted` — with no imported document, no rendered PDF, and no signature; every stored preview draft (the unrun
`notation_draft` row) is a draft by construction. The one predicate lives in
[`store::notation_reset`](../../store/src/notation_reset.rs) and the job never restates it. A Notation at or past Lawyer
Review is never touched.

DBOS starts the `NotationReset` [Workflow](workflow.md) at 04:20 UTC daily, keyed on the UTC date. Each draft is deleted
with its answers, events, clauses, and sources in one transaction, and the delete re-checks the predicate, so a rerun or
a crash partway through is safe. The Firm that owns the deployment's reporting channel can opt in to a Slack report
through [Firm Integrations](../third-party-integrations.md#scheduled-slack-notifications). The report shows the
environment, counts, duration, and failed draft IDs. DBOS records the run whether or not Slack delivery is enabled.

- Predicate and delete: [`store/src/notation_reset.rs`](../../store/src/notation_reset.rs)
- Workflow: [`workflows/src/dbos_engine/notation_reset.rs`](../../workflows/src/dbos_engine/notation_reset.rs)
- Clock: [`docs/cronjobs.md`](../cronjobs.md)
