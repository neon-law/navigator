---
title: "Retention Purge"
description: "The governed removal of a Document chain after its retention window."
---

A Retention Purge records the [Project](project.md), chain, retention cutoff, authorizing [Person](person.md), start and
finish times, and any expunge record. Its Project, chain, and cutoff identify the operation so a retry resumes the same
purge.

Code: `workflows::dbos_engine::retention_purge::PurgeRunReport`, `store::document_retention::purge_archived_copies`.

The table is `retention_purge`.

Schema: [`retention_purge`](../../store/postgres/schema.sql).
