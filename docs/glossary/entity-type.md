---
title: "Entity Type"
description: "A legal Entity's classification, such as LLC, trust, corporation, or foundation."
---

The kind of legal [Entity](entity.md) (`LLC`, `Trust`, `Corporation`, `Foundation`, …). Reference data, seeded from
[`store/seeds/EntityType.yaml`](../../store/seeds/EntityType.yaml).

Code: `store::entity_types::EntityType`.

- Schema and queries: [`store::entity_types`](../../store/src/entity_types.rs) —
  [`store/postgres/schema.sql`](../../store/postgres/schema.sql)

The table is `entity_type`.

Schema: [`entity_type`](../../store/postgres/schema.sql).
