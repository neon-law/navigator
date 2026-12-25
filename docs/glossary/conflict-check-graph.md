---
title: "Conflict-Check Graph"
description: >-
  A Conflict-Check Graph is the graph the firm checks before opening a matter to identify conflicts with current
  clients.
---

The graph the firm walks **before opening a matter** to decide whether the new engagement would conflict with a client
it already serves. Every node is a [Person](person.md) or an [Entity](entity.md). Every edge is either an `entity_role`
tie, whose `role` is a [Person–Entity Role](personentity-role.md), or a typed [Relationship Edge](relationship-edge.md),
whose `kind` is a [Relationship Edge Kind](relationship-edge-kind.md). Apache AGE traverses their `navigator_graph`
projection (see the [AGE graph runbook](../age-graph-runbook.md)).

Code: `store::conflicts::ConflictGraph`, `store::conflicts::check_new_matter`, `store::conflicts::edges_among`,
`store::relationships::record`.

- **How a matter writes in.** A matter first records the counterparty it verified as a [Project
  Reference](project-reference.md), then records adversity with `POST /app/api/projects/{id}/relationships/adverse`: a
  `manual` `adverse_to` edge at full confidence, sourced to the [Relationship Log](relationship-log.md) row the write
  appends. The traversal does not read `project_reference`; a reference gives a counterparty a node without a lens.
- **Scope of writes.** Lawyers write relationships on a Project only. The lawyer and Firm graphs derive from
  Project-scoped Relationship Log rows through the [Derived Relationship Log](derived-relationship-log.md). Typed edges
  carry no anchor; the traversal reads those attributed to the screening Firm.
- **The check.** It anchors on the proposed client and entity, collects edges within three hops, scores the confidence
  product along each path, applies the review and block floors, and surfaces every distinct firm-served party reached.
  It is read-only.
- **Across matters.** Imputed conflicts under Model Rule 1.10 live on other people's matters; the containment
  is that only firm-side create paths call it (see
  [`access-model`](../access-model.md#whether-a-conflict-check-may-see-across-matters)).
- **Advisory to clear, authoritative to block.** A confident, direct `adverse_to` link to a current client hard-stops
  the open. Softer entanglements (a shared entity, a recorded [Disclosure](disclosure.md)) are flagged for authorized
  lawyers to acknowledge, and the acknowledgment is recorded to the Relationship Log. The graph can *raise* a conflict;
  only a person can *clear* one, because the graph is never assumed complete.
- **Every create path.** It runs on the portal, [Navigator MCP](navigator-mcp.md), and CLI. The non-interactive paths
  have no acknowledgment seam, so any finding refuses the open and routes the lawyer to the portal.

A [Matter Page](matter-page.md) draws one matter's slice through the `relationship_graph` [Section](section.md): the
client Entity, participants, and Project References, and only the edges among them, as SVG with a table of every edge.
It is the firm's conflicts record, so only the lawyer [Lens](lens.md) carries it.
