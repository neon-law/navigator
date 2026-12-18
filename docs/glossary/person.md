---
title: "Person"
description: "A Person is a human contact."
---

A human contact. The system-wide tier — `owner`, `admin`, `lawyer`, `clerk`, or `client` — lives on this row in the
`role` field, not on the OIDC token. The Rauthy / Google id_token carries only `sub` and `email`; the callback handler
links that pair to a Person via the presenting provider's own subject column — `oidc_subject` for the primary slot,
`microsoft_subject`, or `apple_subject` — and reads `role` from the DB. `lawyer` means a person licensed to practice law
authorized for Navigator legal work, not a firm email or source-forge membership. `site import person` accepts an
optional `role:`, allowing `lawyer` or `clerk` only on a Brand's approved email domain. See
[`docs/access-model`](../access-model.md) and [`docs/oidc`](../oidc.md).

The PostgreSQL `person` table holds the model, and [`store::persons`](../../store/src/persons.rs) is its public
accessor. With People authority enabled, Person rows and mailbox claims commit in one PostgreSQL transaction. A
[Lead](lead.md) converts into a Person and records that row's id in `lead.person_id`.

The `person_mailbox` table gives each normalized mailbox one Person. Claims move with email edits and are released on
deletion. Authority selection and compatibility projection are described in [Storage models and
writes](../storage-models.md#people).

**One human, several addresses.** A second claim for the same Person is an *alias*: an attorney who changes firms keeps
the old address, and `store::persons::find_by_any_email` finds the row by either. No new table holds aliases — they are
more `person_mailbox` rows, so they are exactly as unique as a primary email and are mirrored to PostgreSQL by the same
`person_mailbox` mirror. `site import person` reads `previous_email:` and `emails:` on a record: a Person who answers to
any of them is updated to the record's `email` instead of duplicated, and the rest are kept as aliases. When a duplicate
already exists, `navigator site person merge <keep> <drop>` ([`store::person_merge`](../../store/src/person_merge.rs))
moves the dropped client Person's relationships — Conflict-Check Graph edges, Project participation, Relationship Log
rows — to the kept Person in one transaction, hands over both addresses, and deletes the duplicate last. Under
PostgreSQL People authority the aliases are PostgreSQL mailbox claims and the merge moves every PostgreSQL row that
names the dropped Person. See [storage models](../storage-models.md#people).

- Schema: [`person` in the PostgreSQL schema](../../store/postgres/schema.sql) Queries:
  [`store::persons`](../../store/src/persons.rs)

A firm admin deactivates a Person who has left the firm, such as a former employee, from their Admin → People page. They
can no longer sign in, people lists and pickers leave them out, and they come off their matters; their record and
history stay, and reactivating undoes it. Each change is a [Person Deactivation Event](person-deactivation-event.md).

A lawyer can use `navigator site person add-email <person-id> --email <address>` to assert a secondary address on a
Person visible in the Firm directory. `navigator site person show --email <address>` resolves either address to the same
Person. The primary email stays in place for invitations and signature requests. A lawyer's [Attorney
Email](attorney-email.md) is the address counsel blocks print and the Firm signer uses; it does not change sign-in.

Each successful browser sign-in stamps the Person's last sign-in, one row per Person, so a Firm's member list shows who
still uses Navigator (see [Person–Firm Role](personfirm-role.md)). It starts empty at the 2026-12-06 release.

A firm member chooses on their own profile whether to get an invitation for every event on the matters they work, now
and later: hearings, depositions, meetings, calls, all-day deadlines and tasks (`person.calendar_matter_invites`, off by
default). The events then show on their own calendar without subscribing to each matter calendar. Invitations carry the
full event, since every guest is a firm member on the matter. An event's own guest list still wins (see [Project
Calendar](project-calendar.md)).

On a simulated-matters deployment the same profile card also offers **Keep demo matters out of my calendar and Slack**
(`person.simulated_matters_hidden`, off by default). When checked, the Person gets no Project Calendar access, no event
invitation, and no Project Slack channel membership on that deployment's demo matters. A deployment over real matters
ignores it.

The table is `person`.

The table is `person_sign_in`.

Schema: [`person`](../../store/postgres/schema.sql).
