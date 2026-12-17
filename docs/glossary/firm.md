---
title: "Firm"
description: "A Firm is an owning legal practice."
---

An owning practice. The `firm` table is the tenancy boundary for [Projects](project.md) and for the people who work
them: `project.firm_id` points at the practice that owns the matter, and [`Person–Firm Role`](personfirm-role.md)
records who belongs to that practice. A Firm **is** an [Entity](entity.md): `firm.entity_id` is the legal person that
practice is (the seeded practice is `Guieb & Shook P.C.`). A Firm is not a [Brand](brand.md). Brand is the storefront a
request resolved to; Firm is which practice owns the matter. [Firm Brand](firm-brand.md) (`firm_brand`) records which
Brands that practice wears; a [Brand Key](brand-key.md) is worn by at most one Firm, so the key implies its Firm.

`firm.slug` names the Firm's Forgejo organization. Each Project the Firm owns is a repository in it, at
`<firm-slug>/<project-code>` (`store::firms::forgejo::repository_path`): Firm "Example Law PC" owns
`example-law-pc/sample-litigation`. `store::firms::create` derives the slug from `firm.name` once
(`store::firms::slug::derive`): the name is Unicode NFKD-decomposed with combining marks and apostrophes dropped, ASCII
letters are lowercased, and every other run of characters becomes one hyphen. The result has a Project code's shape, at
most 40 characters, and is unique per installation. It must not be a reserved word: Forgejo's own reserved names, such
as `admin`, `api`, and `explore`, and `navigator`. A name that derives an invalid slug, or another Firm's slug, is
refused. Nothing appends a suffix. A display-name edit keeps the slug. Moving the organization requires a deployment
operator and a recorded migration. Boot backfills a slug for each Firm that predates the field, and fails on an invalid
or colliding one. `GET /app/api/firms` lists each visible Firm's slug. Navigator creates or reconciles the organization
itself; see [Forgejo Organization](forgejo-organization.md).

The repository `<firm-slug>/library` is the Firm's [Firm Library](firm-library.md): the Drafts and the default retainer
every matter of that Firm starts from.

Distinct from [`firm_anchor`](../../store/postgres/schema.sql), which still pins exactly one [Entity](entity.md) as the
Firm-of-record on the [Conflict-Check Graph](conflict-check-graph.md). A deployment may hold several `firm` rows; it
still holds at most one `firm_anchor` claim. `person.role = owner` remains the one system-wide Owner tier; it is not a
value on `person_firm_role`. Owner reaches `/app/owner` to list every practice and its brands. The Admin people
directory follows Firm membership. The Admin matter directory, Project inventory, and administrative lookups require an
Admin membership on the owning Firm. PostgreSQL enforces that boundary through
[`OverseeProjects`](../access-model.md#route-admission-versus-firm-data-authorization).

`firm.status` is `active`, `suspended`, or `archived`. Owner, or a Firm's own Admin membership, edits a Firm's
name/status/entity, never its slug (`store::firms::update`), changes or removes a person's membership
(`store::firms::update_membership` / `remove_membership`), and detaches a brand key (`store::firms::detach_brand`) —
each gated through the same `FirmCapability::ManageMembership` check `add_membership` already used. None of these write
`is_dri`; only [`appoint_admin_dri`](personfirm-role.md) does, and each membership-removal door refuses a change that
would remove the designated administrator. A Firm can have multiple Admin members. Owner and the Firm's Admin DRI may
remove another Admin's privileges or Firm membership. Deleting a Firm that still owns Projects is refused. The Firm
detail view at `/app/admin/firms/{id}` (`webapp::firm_show`) is where these are read together: a Firm's own fields, its
brands, its Admin-DRI standing, and every person on it, with an Edit link for whichever caller holds `ManageMembership`
on it.

Owner opens a second (or subsequent) Firm at `/app/owner/firms/new`, naming its Entity and its first Admin DRI in one
submission — `store::firms::create`'s own atomic guarantee; the Admin DRI may be an Admin or an Owner. That Firm's Admin
DRI (or Owner) then edits its name, status, and Entity at `/app/admin/firms/{id}/edit`, where Owner alone also transfers
the Admin DRI designation.

Finances at `/app/admin/firms/{id}/finances` shows invoice totals, projected contingency cash, and outcome calibration.
The trailing-30-day billing rollup sums every Matter Invoice issued on one of the Firm's Projects in the last 30 days,
in cents, grouped by brand and by lawyer DRI (a Project with none groups under `"Unassigned"`), and never sums across
currencies — a Firm billing in two currencies gets two independent totals rather than one misleading sum.
`webapp::firm_invoice_graphs` draws the result as two horizontal grouped bar charts (invoiced cents beside paid cents)
in inline server-rendered SVG, following the no-charting-library precedent `webapp::lawyer_dashboard`'s status pie
already set. Every label the chart draws is a brand's or a person's display name (or `"Unassigned"`) — never a Project
code, matter name, or invoice ID, which stay out of this surface entirely.

- Schema: [`firm` in the PostgreSQL schema](../../store/postgres/schema.sql) ·
  [`store::firms`](../../store/src/firms.rs)

The table is `firm`.

Schema: [`firm`](../../store/postgres/schema.sql).
