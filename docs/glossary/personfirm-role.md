---
title: "Person–Firm Role"
description: "A Person–Firm Role records a Person's membership at a Firm."
---

A Person's membership at a [Firm](firm.md), shaped like a [Person–Project Role](personproject-role.md). It carries a
closed `membership` (`admin`, `lawyer`, `clerk`), `is_dri`, `is_principal` (see [Firm Principal](firm-principal.md)),
`added_by`, and `intake_access`, unique per Person and Firm. It does not replace `person.role`: `owner` is not a
membership value, and clients get no row — they reach a matter through Project participation.

Code: `store::firms::PersonFirmRole`, `store::firms::FirmMembership`, `store::firms::appoint_admin_dri`.

- An Admin can switch a member between Clerk and Lawyer; only an Owner grants Admin or changes an Owner's membership.
- `is_dri` marks the Firm's **Admin DRI**, a different noun from a matter's
  [DRI](directly-responsible-individual-dri.md). Every active Firm holds exactly one: an `admin` member whose
  `person.role` is `admin` or `owner`. Firm creation names it atomically, only an Owner transfers it, and no membership
  removal may orphan it.
- A newly created Lawyer or Clerk joins a Firm as a standing rule: the named Firm, else the deployment's anchor Firm.
  Admin and Owner membership is always explicit.
- `added_by` names who added the member; it is empty for a membership made by a system sweep.

See [People administration](../people-administration.md#firm-membership) for the Admin DRI guards and the anchor-Firm
rule.

The table is `person_firm_role`.
