---
title: "Authority"
description: >-
  An Authority is a case, statute, court rule, regulation, administrative proceeding, or secondary source held as global
  reference data.
---

One case, statute, court rule, regulation, administrative proceeding, or secondary source, held as **global reference
data**: its citation, title, publisher, canonical URL, and an archived artifact that survives link rot. It is **not
case-shaped**; a statute is a first-class Authority.

Code: `store::authorities::Authority`, `store::authorities::AuthorityUse`, `store::authorities::record`,
`rules::citation::Disposition`.

- An Authority carries **no `project_id`**. A matter's *use* of one is a separate scoped record naming which side relies
  on it (`ours`, `adverse`, `neutral`) and what the firm did with it. Inverting that would leak one matter's litigation
  posture into another matter's view of the same case.
- The disposition on a use is a closed taxonomy. `reviewed-not-used`, `record-exhibit-not-relied-on`,
  `captured-exhibit-not-quoted`, and `monitoring-not-relied-on` record **firm reasoning**: what the firm considered and
  chose not to rely on. Shown to a client, they disclose work product, so none may ever enter a client-facing allowlist.
- A composition references an Authority by id, and the server resolves it under the lens gate. Embedded citation prose
  drifts from the record and cannot be re-verified.
- `navigator site authorities create` files one and `update` corrects a field; `navigator project sync` files
  `documents/cases/` and `documents/rules/` captures through the same create door.

The table is `authority`.
