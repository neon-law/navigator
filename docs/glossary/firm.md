---
title: "Firm"
description: "A Firm is an owning legal practice."
---

An owning practice and the tenancy boundary for [Projects](project.md) and the people who work them: `project.firm_id`
points at the practice that owns the matter, and [Person–Firm Role](personfirm-role.md) records who belongs to it. A
Firm **is** an [Entity](entity.md): `firm.entity_id` is the legal person the practice is. A Firm is not a
[Brand](brand.md): Brand is the storefront a request resolved to, Firm is which practice owns the matter. [Firm
Brand](firm-brand.md) records which Brands it wears; a [Brand Key](brand-key.md) is worn by at most one Firm.

Code: `store::firms::Firm`, `store::firms::create`, `store::firms::update`, `store::firms::appoint_admin_dri`.

- `firm.slug` names the Firm's [Forgejo Organization](forgejo-organization.md), derived once from the name and never
  changed by a rename. Each Project is the repository `<firm-slug>/<project-code>`
  (`store::firms::forgejo::repository_path`), and `<firm-slug>/library` is the [Firm Library](firm-library.md).
- `firm.status` is `active`, `suspended`, or `archived`. Deleting a Firm that still owns Projects is refused.
- Every active Firm has one Admin DRI; only `appoint_admin_dri` writes `is_dri`, and no membership change may remove
  the designated administrator. A Firm can have several Admins.
- `person.role = owner` is the one system-wide Owner tier, not a `person_firm_role` value. Admin matter and Project
  surfaces require Admin membership on the owning Firm.
- Distinct from `firm_anchor`, which pins exactly one [Entity](entity.md) as Firm-of-record on the [Conflict-Check
  Graph](conflict-check-graph.md). A deployment may hold several `firm` rows but at most one `firm_anchor` claim.

Slug rules, admin doors, and the finances dashboard are in [Firm and Brand
administration](../firm-and-brand-administration.md#firm-slug).

The table is `firm`.
