---
title: "Archive Receipt"
description: >-
  An immutable record of a verified paired Iceberg capture for a fleet rollout or scheduled archive.
---

An Archive Receipt records one paired [Iceberg Archive](iceberg-archive.md) generation, captured for a production fleet
rollout (phase `pre` before any Project changes, `post` after every Project is delivered) or for a scheduled DBOS slot.
A [Deployment Operator](deployment-operator.md) with an admin-tier [Role](role.md) requests rollout receipts; the
archive worker (`hudson ops archives receipts-worker`) captures, verifies the sealed generation, and records the
outcome.

Code: `model::archive_receipts::ArchiveReceipt`, `store::archive_receipts::request`,
`cli::archive_receipts::ArchiveReceiptCmd`.

- A verified receipt names the environment, release, rollout ID, phase, generation ID, sealed inventory SHA-256, both
  database cutoffs, verification time, aggregate object, table, and row counts, and the verification scope (sealed local
  archive, sealed object-store generation, or offsite copy). It never carries inventories, storage paths, table names,
  or archive contents.
- Requests are idempotent: the same rollout ID and phase return the same pending, capturing, or verified attempt. A
  failed attempt stays as history and the next request opens a new one. A rollout ID stays bound to its first release.
  Verified and failed receipts never change.
- `navigator sync --bump` starts a production rollout only on a verified `pre` receipt for that rollout, and completes
  it only on a verified `post` receipt for a different generation. Anything else holds the step and appears in the run's
  attention. See [Write-only Iceberg archives](../write-only-iceberg.md#archive-receipts-for-fleet-rollouts).

The table is `archive_receipt`. [Archive Receipt Slack Delivery](archive-receipt-slack-delivery.md) records the
operations notice separately from the immutable receipt.
