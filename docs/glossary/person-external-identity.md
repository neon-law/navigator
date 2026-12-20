---
title: "Person External Identity"
description: >-
  An external provider identity recorded against one Person.
---

Internal identity plumbing for a [Person](person.md), identified by its external system and immutable identifier. The
recorded association itself grants no session or matter access.

Code: `store::external_identities::ExternalIdentity`, `store::external_identities::link`.

The table is `person_external_identity`.

Schema: [`person_external_identity`](../../store/postgres/schema.sql).
