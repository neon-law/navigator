---
title: "Derived Relationship Log"
description: "A Derived Relationship Log row places a Project's Relationship Log row in a lawyer's or a Firm's graph."
---

A Derived Relationship Log row places one Project-scoped [Relationship Log](relationship-log.md) row in a lawyer's or a
[Firm](firm.md)'s relationship graph. It names the source row, its [Project](project.md), the graph scope (`attorney` or
`firm`), and the anchor: the lawyer's Person or the Firm.

The DBOS `RelationshipGraph` schedule writes these rows; nothing else does. Every minute it finds the Projects whose
rows differ from their anchors and reconciles each in its own journaled step, so a lawyer's write reaches both graphs
within about a minute. A lawyer anchor is a lawyer or admin of the Project's Firm who wrote the row, is the Project's
Lawyer [DRI](directly-responsible-individual-dri.md), or participates firm-side. The Firm anchor is the Project's Firm.
A replay writes nothing, a removed source or changed anchor removes its rows, and a rebuild from the Project rows gives
the same table. A Person of another Firm is never an anchor. `NAVIGATOR_DBOS_RELATIONSHIP_GRAPH_ENABLED=false` turns the
schedule off.

The rows are relational and read by the lawyer and Firm graph endpoints beside the AGE projection, so the runtime
database login writes them without the owner-run AGE writer functions.

The table is `derived_relationship_log`.

Schema: [`derived_relationship_log`](../../store/postgres/schema.sql).
