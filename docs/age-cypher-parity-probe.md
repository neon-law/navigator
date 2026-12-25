# Apache AGE Cypher constraints

The conflict check and the graph views run openCypher through Apache AGE 1.8.0 on PostgreSQL 18.7, the pair pinned in
[`images/postgres/Containerfile`](../images/postgres/Containerfile). This page says how those queries are shaped and
which Cypher forms AGE rejects. The [AGE graph runbook](age-graph-runbook.md) covers provisioning.

## Query shapes

| Read | Code | Shape |
| --- | --- | --- |
| Conflict walk | `store::postgres_graph::firm_conflict_traversal` | One `graph_lawyer_expand` call per hop |
| Edges among a matter's parties | `store::conflicts::edges_among` | One hop, both ends in the given nodes |
| Graph views | `graph_view_seed` and the expand functions | One hop per call |

- **Expand hop by hop.** The conflict walk stops at `store::conflicts::MAX_HOPS`, expands only nodes it has not visited,
  and drops edges it has already seen by edge id.
- **Match one label per query.** Each function runs a separate `MATCH` for each edge label it needs. This keeps
  participation edges (`WORKS_ON`, `MEMBER_OF`, `HANDLES`) out of the conflict walk.
- **Read only attributed ties.** The expand functions take the Firm's own roles, Projects, and relationship sources as
  parameters.
- **Score in Rust.** SQL returns edges with their kind and confidence. `store::conflicts` computes the confidence
  product, the adverse flag, and the floors, because those are judgments about conflicts, not about graphs.
- **Keep query text constant.** Values travel as one `agtype` parameter; no value becomes Cypher text.

## Forms to avoid

Checked against the pinned image:

| Form | Result on AGE 1.8.0 | Use |
| --- | --- | --- |
| `-[r:A\|B]-` | Syntax error | One `MATCH` per label |
| `length(edges)` on a list | Error: the argument must be a scalar | `size(edges)` |
| `e.id` on an edge with no `id` property | Null | `id(e)` |

When the pin moves, rerun these forms against the new image. For a PostgreSQL major upgrade, follow the [major-upgrade
runbook](postgres-kubernetes.md#postgresql-major-upgrades).
