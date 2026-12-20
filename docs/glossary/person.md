---
title: "Person"
description: "A Person is a human contact."
---

A human contact: a client, a lawyer, a firm worker, or anyone else the firm knows. The system-wide [Role](role.md) lives
on the row in `person.role`, never on the OIDC token; sign-in links the provider's subject (`oidc_subject`,
`microsoft_subject`, or `apple_subject`) to a Person and reads `role` from the database. A [Lead](lead.md) converts into
a Person and records its id in `lead.person_id`.

Code: `store::persons::Person`, `store::persons::find_by_any_email`, `store::person_merge::merge`.

- `lawyer` means a person licensed to practice law and authorized for Navigator legal work, not a firm email or forge
  membership. An import may set `lawyer` or `clerk` only on a Brand's approved email domain.
- Each normalized mailbox belongs to one Person through `person_mailbox`. A second mailbox is an *alias*, as unique as a
  primary email; the primary email stays the address for invitations and signature requests. A lawyer's [Attorney
  Email](attorney-email.md) is the address counsel blocks print and does not change sign-in.
- Merging two Persons moves the dropped Person's graph edges, Project participation, and Relationship Log rows to the
  kept Person in one transaction, then deletes the duplicate.
- An admin deactivates a Person who left the firm: they cannot sign in, leave pickers and their matters, and keep their
  record and history. Each change is a [Person Deactivation Event](person-deactivation-event.md).
- Each browser sign-in stamps the Person's last sign-in, shown on the Firm's member list.
- `person.calendar_matter_invites` (off by default) invites a firm member to every event on the matters they work; an
  event's own guest list still wins (see [Project Calendar](project-calendar.md)). `person.simulated_matters_hidden`
  (off by default) keeps a member out of demo-matter calendars, invitations, and Slack channels on a simulated-matters
  deployment.

See [People administration](../people-administration.md), [access model](../access-model.md), [OIDC](../oidc.md), and
[storage models](../storage-models.md#people).

The table is `person`.

The table is `person_sign_in`.
