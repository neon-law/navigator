---
title: "Address"
description: "An Address is a postal location attached to a Person, an Entity, or neither."
---

A postal address attached to a [Person](person.md), to an [Entity](entity.md), or to neither (the mailroom placeholder).
The application, not the schema, enforces that it has at most one owner.

Code: `store::addresses::Address`, `store::addresses::for_person`, `store::addresses::record_point`.

- An Address can hold a WGS84 point in the same access scope as its postal lines. Changing any postal field clears the
  point in the same write. Geocoding happens only after the address read is authorized.
- A resolved Address renders nearby OpenStreetMap imagery with attribution when the configured tile corpus covers it.
  The postal lines stay visible for every Address, including a PO box or an ambiguous lookup.
- Every web display loads addresses only after the surface's own Project or Admin access check.

See [People administration](../people-administration.md#addresses) for import fields, displays, and map infrastructure.

The table is `address`.
