---
title: "Person–Firm Role"
description: "A Person–Firm Role records a Person's membership at a Firm."
---

A Person's membership at a [Firm](firm.md). Shaped like [Person–Project Role](personproject-role.md): `person_id`,
`firm_id`, a closed `membership` (`admin`, `lawyer`, `clerk`), `is_dri`, `is_principal` (see [Firm
Principal](firm-principal.md)), `added_by`, `intake_access`, and timestamps. Unique on the `person_id`/`firm_id` pair.
It does not replace `person.role`. Clients do not get a row here — they reach a matter through person–project
participation. `owner` is not a membership value: the deployment-wide Owner identity stays on `person.role`.

From **People** on the Firm page, an Admin can switch a member between Clerk and Lawyer. Only Owner can grant Admin
membership or change an Owner's membership. Removing Admin privileges requires the Firm's Admin DRI. The changes apply
to the selected Firm membership.

The command validates both referenced rows before writing. PostgreSQL foreign keys also enforce their existence.

**`is_dri` is the Firm's Admin DRI marker — a different noun from a matter's DRI.** Every active Firm holds exactly one:
`person_firm_role.membership = 'admin'` and `person.role` either `admin` or `owner`, never Lawyer, Clerk, or Client.
Firm creation is atomic with this designation (`store::firms::create` takes `admin_dri_person_id` and refuses anything
ineligible — there is no setup state a Firm passes through without one), and `store::firms::appoint_admin_dri` is the
only writer thereafter: an Owner-only, one-transaction transfer that clears the outgoing DRI and sets the incoming one
so a reader never observes zero or two. An Owner appointed onto a Firm they hold no row on is granted the `admin`
membership in that same transaction; an Admin must already hold one. Owner makes the transfer from the Admin DRI picker
on `/app/admin/firms/{id}/edit`. An Owner who is a Firm's Admin DRI holds that Firm's DRI-only capabilities too
(integration secrets, brand creation). `store::firms::refuse_admin_dri_orphaning` is the guard every membership-removal
door consults before deleting a row or changing it away from `admin`, so a direct edit cannot orphan an active Firm's
designation either. `store::firms::admin_dri_invariant_report` is a read-only, deployment-wide scan for a Firm that is
missing, has multiple, or holds an ineligible designation regardless — `hudson ops firms doctor` prints it. None of
these repair a row; a reported Firm is fixed by a human appointing or transferring through the Owner surface. See
[Directly Responsible Individual (DRI)](directly-responsible-individual-dri.md) for how this differs from a matter's
lawyer/client DRI.

**A newly created Lawyer or Clerk joins a Firm as a standing rule, not a one-time backfill.**
`store::people_commands::create_person` grants the membership itself, right after the Person write: the creating surface
may name a Firm; left unnamed, it defaults to the deployment's anchor Firm (`store::firms::anchor_firm`, resolved
through `store::entities::firm_anchor_holder` → `store::firms::find_by_entity_id`). Owner and Admin membership stays
explicit — this door grants nothing for either — and a Client is never offered the write at all.
`store::seed::seed_firm_memberships` remains the separate sweep the canonical seed's own fixture people need, because
they are seeded `client` and promoted afterward, past the point this rule can see them.

**Membership is deliberate and visible.** `added_by` names the person who added the member, recorded by the door that
added them (creating a person through the portal or API); a membership made before 2026-12-06, or by a system sweep,
names no one. Each successful browser sign-in stamps `person_sign_in.last_signed_in_at`. The Firm page
(`/app/admin/firms/{id}`) shows both for every member, so an Admin can see who is on the Firm, who put them there, when,
and whether they still sign in. See `store::firm_membership_records`.

- Schema: [`store::firms`](../../store/src/firms.rs) ·
  [`store/postgres/schema.sql`](../../store/postgres/schema.sql)

The table is `person_firm_role`.

Schema: [`person_firm_role`](../../store/postgres/schema.sql).
