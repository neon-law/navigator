---
title: "Jurisdiction"
description: >-
  A place whose law or courts govern something: a US state, a country, or Global, or a county, federal district, court,
  or courthouse inside one.
---

A place whose law or courts govern something, identified by short code (`NV`, `CA`, `US`, …). A state, a country, and
`GLOBAL` stand alone and *govern*. Every other Jurisdiction sits inside one of them and names its parent:

| Type | Sits in |
| --- | --- |
| `county` | a state |
| `district` | a country |
| `court` | a state, a county, or a district |
| `courthouse` | a court |

A [Project](project.md) points at the narrowest Jurisdiction its venue supports, down to the courthouse. The state or
country that Jurisdiction sits in decides the matter's trust account and default time zone. The matter page opens a map
of the Jurisdiction, with a pin when it is a courthouse. A department and a judge belong to the [Matter
Caption](matter-caption.md).

An [Entity](entity.md) is organized under, and a [Credential](credential.md) is issued by, a Jurisdiction that governs;
both refuse a narrower one. The law an engagement letter names is the Project's onboarding jurisdiction, a separate
field.

Every notation Template declares one in its `jurisdiction:` frontmatter; rule F110 refuses a Template without it. A
Template written to work under any body of law declares `GLOBAL`, the one row of type `global`.

Code: `store::jurisdictions::Jurisdiction`, `store::jurisdictions::find_by_code`, `store::jurisdictions::lineage`,
`store::jurisdictions::governing`.

- `navigator project jurisdiction list --within CA` lists the places inside a code, and
  `navigator project jurisdiction set <code>` points a Project at one.
- `/app/admin/jurisdictions` draws each state that holds narrower places as a tree. A matter's jurisdiction opens its
  own branch of that tree with a map.
- A seeded courthouse carries its address, its point, and an OpenStreetMap image in `server/public/maps/`, so opening
  the map asks no outside service for anything.
- Queries: [`store::jurisdictions`](../../store/src/jurisdictions.rs) Schema:
  [`store/postgres/schema.sql`](../../store/postgres/schema.sql) Seed:
  [`store/seeds/Jurisdiction.yaml`](../../store/seeds/Jurisdiction.yaml)

The table is `jurisdiction`.

Schema: [`jurisdiction`](../../store/postgres/schema.sql).
