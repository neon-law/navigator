---
title: "Archive Receipt"
description: >-
  An immutable record of a verified paired Iceberg capture for a fleet rollout or scheduled archive.
---

An Archive Receipt records a paired [Iceberg Archive](iceberg-archive.md) generation. A [Deployment
Operator](deployment-operator.md) with an admin-tier [Role](role.md) requests a rollout receipt through `navigator
release archive-receipt request` or `navigator sync --bump`. Each request names the release, rollout ID, and phase. The
`pre` phase precedes production Project changes. The `post` phase follows delivery of every Project. DBOS can also
request one capture per deployment and scheduled slot. The deployment records its environment. The archive worker takes
the paired capture, verifies the sealed generation, and records the outcome.

A verified receipt names the environment, release, rollout ID, phase, and generation ID. It also records the sealed
inventory SHA-256, both database cutoffs, and the verification time. It gives aggregate object, table, and row counts.
Its verification scope says what the verifier read: the sealed local archive, the sealed object-store generation, or an
offsite copy. It never carries inventories, storage paths, table names, or archive contents.

A request is safe to repeat. The same rollout ID and phase return the same attempt while it is pending, capturing, or
verified. A failed attempt stays as history, and the next request opens a new attempt. A rollout ID stays bound to the
release it was first requested for. Verified and failed receipts never change.

A production rollout starts only after `navigator sync --bump` reads a verified pre-rollout receipt for that exact
rollout. The rollout completes only after it reads a verified post-rollout receipt for a different generation. A
pending, failed, missing, or mismatched receipt holds that step and appears in the run's attention.

- Service: [`store::archive_receipts`](../../store/src/archive_receipts.rs)
- Worker: `hudson ops archives receipts-worker`
  ([`k8s/postgres/admission/archive-receipts-worker.yaml`](../../k8s/postgres/admission/archive-receipts-worker.yaml))
- Operations: [Write-only Iceberg archives](../write-only-iceberg.md#archive-receipts-for-fleet-rollouts)

The table is `archive_receipt`. A configured deployment queues verified generations for the operations channel. The
[Archive Receipt Slack Delivery](archive-receipt-slack-delivery.md) records notice delivery independently of the
immutable receipt.
