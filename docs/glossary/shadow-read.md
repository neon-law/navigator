---
title: "Shadow Read"
description: >-
  A Shadow Read compares an alternative query with the query that answers a caller.
---

A Shadow Read runs a second query for comparison while one implementation remains authoritative. Navigator's application
reads use PostgreSQL directly, with no Shadow Read. See [storage models](../storage-models.md#historical-admission).
