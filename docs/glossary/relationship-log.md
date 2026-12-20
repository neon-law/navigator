---
title: "Relationship Log"
description: "A Relationship Log is an append-only audit trail of relationship changes."
---

An append-only audit trail of relationship changes — an actor's action on a subject, such as `person joined entity` or
`project closed`. It is the source of truth for "what changed when" outside normal table rows. Explicit authorized
commands create typed [Relationship Edges](relationship-edge.md) in the [Conflict-Check Graph](conflict-check-graph.md);
automation records identity and log entries without creating typed edges.

Code: `store::relationship_logs::RelationshipLog`, `store::relationship_logs::record`,
`store::relationship_logs::for_project`.

- A row may name the [Project](project.md) whose work produced it in `project_id`. The Project scopes the row and grants
  no role on it; a logged observation grants no participation.
- Matter work writes at Project scope only. The site records the signed-in author and checks Firm membership and
  firm-side Project participation.
- The Project graph shows the Project's observations. The lawyer and Firm graphs read the [Derived Relationship
  Log](derived-relationship-log.md), kept equal to the Project rows within about a minute. A lawyer sees a Project
  observation when they are a lawyer or admin of the Project's Firm and wrote it, are the Project's Lawyer DRI, or
  participate firm-side; the Firm sees every observation on its own Projects. Graph views show the subject, type, and
  Project; the audit entry holds the detail.
- Imports and docket ingest append rows idempotently; see [People
  administration](../people-administration.md#relationship-observations) and [storage
  models](../storage-models.md#relationship-graph).

The table is `relationship_log`.
