---
title: "Notation Reset"
description: >-
  The daily job that deletes eligible Notation drafts and can report the count in Slack.
---

The daily reset deletes [Notation](../notation.md#notation) drafts created more than 24 hours before the run starts.
Eligible drafts are in `BEGIN` or `intake_persisted`, below [Lawyer Review](lawyer-review.md), with no imported
document, rendered PDF, or signature. The job also clears stored preview drafts.

Code: `store::notation_reset::list_drafts`, `workflows::notation_reset::run_key`.

DBOS starts the `NotationReset` [Workflow](workflow.md) at 04:20 UTC daily, keyed on the UTC date. The run records one
cutoff for discovery, deletion, and retries. Each delete re-checks eligibility and removes the Notation, answers,
events, clauses, and sources in one transaction. The Firm that owns the deployment's reporting channel can opt in to a
Slack report through [Firm Integrations](../third-party-integrations.md#scheduled-slack-notifications). The report shows
the environment, counts, duration, and failed draft IDs.

- Predicate and delete: [`store/src/notation_reset.rs`](../../store/src/notation_reset.rs)
- Workflow: [`workflows/src/dbos_engine/notation_reset.rs`](../../workflows/src/dbos_engine/notation_reset.rs)
- Clock: [`docs/cronjobs.md`](../cronjobs.md)
