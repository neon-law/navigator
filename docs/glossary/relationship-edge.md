---
title: "Relationship Edge"
description: "A Relationship Edge is a typed graph connection between a Person or Entity on each end."
---

A note of a relationship in the relationship graph: a typed, directed edge with a [Person](person.md) or
[Entity](entity.md) on **each** end, read "A `<kind>` B", which the [Conflict-Check Graph](conflict-check-graph.md)
traverses. The [Relationship Log](relationship-log.md), by contrast, is a one-sided audit trail. Its `kind` is a
[Relationship Edge Kind](relationship-edge-kind.md); governance and ownership stay [Person–Entity
Roles](personentity-role.md).

Code: `store::relationships::Relationship`, `store::relationships::record`.

- **Provenance and confidence.** Each edge carries `source_kind` (`manual`, `disclosure`, `relationship_log`, or `llm`)
  and `confidence_pct` (0–100). Human-asserted edges are full confidence; edges an LLM parses from a Relationship Log's
  free-form detail land lower. The conflict check multiplies confidence along a path, so a chain of weak guesses cannot
  raise a finding on its own.
- **Endpoints.** The store validates both endpoint kinds before writing.
- **Adversity.** `POST /app/api/projects/{id}/relationships/adverse` (`navigator project adverse add`) writes a `manual`
  `adverse_to` edge at `confidence_pct` 100 from the client — the Project's Entity or its client DRI — to a party the
  Project first recorded as a [Project Reference](project-reference.md). Its `source_id` is the Relationship Log row the
  write appends, so its provenance names the matter.
- **Scope.** Every edge, and every Relationship Log row, carries three anchors: the
  [Project](project.md) it was learned in (optional), the attorney who recorded it (from the signed-in session, never a
  flag), and the [Firm](firm.md). It appears in the Project, attorney, and Firm graphs; scope records where a fact was
  learned and never hides it from a broader scope. Today a Project adversity write records its Project, author, and
  owning Firm from the source log in the same transaction. Tenant graph views follow attributed sources within the
  authorized Firm; an edge with unknown ownership stays hidden pending reviewed attribution, and a change of Project
  ownership does not transfer an earlier observation.

The table is `relationship`.
