---
title: "Mirror Backfill"
description: >-
  A Mirror Backfill is the recorded proof that a deployment's historical rows were copied into PostgreSQL.
---

A deployment whose rows came from an earlier store keeps one record for each import run. Navigator reads that record at
[application admission](../storage-models.md#historical-admission) and refuses traffic when it is missing, unfinished,
or inconsistent. A database created directly in PostgreSQL has a [Database Origin](database-origin.md) instead and no
Mirror Backfill. No command starts one.

A run's `scope` is `global` for the complete inventory or an immutable registered family version such as `satellites:1`.
Each [checkpoint](mirror-backfill-checkpoint.md) seals the proof for one table, and each
[failure](mirror-backfill-failure.md) names a row that did not copy, never by value.

`source_receipt` binds a scoped run to its verified export by bytes, digest, schema, and raw table census.
`source_receipt_history` retains each superseded receipt. Completed receipts and their checkpoints are durable authority
evidence, retained through logical and physical recovery rather than discarded as job history.

Code: `store::postgres::history`.

The table is `mirror_backfill_run`.
