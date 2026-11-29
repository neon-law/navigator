---
title: "Relationship Log"
description: "A Relationship Log is an append-only audit trail of relationship changes."
---

Append-only audit trail of relationship changes — entries like `person joined entity` or `project closed`. The source of
truth for "what changed when" outside of normal table rows.

A Relationship Log entry records an actor’s action on a subject. Explicit authorized commands create typed [Relationship
Edges](relationship-edge.md) between two endpoints in the [Conflict-Check Graph](conflict-check-graph.md). Automation
records identity and log entries without creating typed edges.

The relational model is the PostgreSQL `relationship_log` table. Its append path is described in [Storage
models](../storage-models.md#relationship-graph).

An operator appends rows through the `relationship_log` model of `navigator site import`, keyed by the subject Person's
email, the action, and the detail, so re-importing an identical row appends nothing. `navigator project docket ingest`
writes one row per person per filing from a court notice's [Service List](service-list.md).

A row may name the [Project](project.md) whose work produced it in `project_id`, and `for_project` reads a Project's
rows newest first. The Project scopes the row; it grants no role on it. A Project-scoped seed session stamps its own
Project and refuses a row naming another; `docket ingest` stamps the checkout's Project.

A signed-in lawyer records an observation about an existing Person or Entity on a Project with `navigator relationship
add`, using `--project <code>` or the current Project checkout. Matter work writes at Project scope only. Supply
`--person <id>` or `--entity <id>`, a type such as `witness` or `adverse_to` with `--type`, and `--detail <text>`. The
site records the signed-in author and checks Firm membership and firm-side Project participation. Use `--request-id
<uuid>` to retry the same observation without appending it twice.

The Project graph shows the Project's observations. The lawyer and Firm graphs read the [Derived Relationship
Log](derived-relationship-log.md), which a DBOS schedule keeps equal to the Project rows within about a minute. A lawyer
sees a Project observation when they are a lawyer or admin of the Project's Firm and wrote it, are the Project's Lawyer
DRI, or participate firm-side. The Firm sees every observation on its own Projects. Each derived observation names its
source row and Project. Attorney and Firm observations recorded before writes became Project-only stay in their own
graph. Graph views show the subject, type, and Project. The audit entry holds the detail. A logged observation grants no
participation.

- Schema and queries: [`store::relationship_logs`](../../store/src/relationship_logs.rs) — Lives
  in: `relationship_log` table

The table is `relationship_log`.

Schema: [`relationship_log`](../../store/postgres/schema.sql).
