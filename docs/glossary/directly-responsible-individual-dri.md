---
title: "Directly Responsible Individual (DRI)"
description: "\"DRI\" names two distinct accountability markers, one per domain, and neither implies the other."
---

"DRI" names two distinct accountability markers, and neither implies the other:

- **A matter's DRI** — this entry: `person_project_role.is_lawyer_dri` / `is_client_dri`, scoped to one
  [Project](project.md).
- **A Firm's Admin DRI** — `person_firm_role.is_dri`, scoped to one [Firm](firm.md). See [Person–Firm
  Role](personfirm-role.md).

A matter's DRI is the [Person](person.md) accountable for a [Matter](matter.md), the one to ask "where does this
stand?". Each matter has two sides, each a **set**, seeded at matter-open: **Lawyer DRIs** (the opening lawyer by
default, else the firm principal) and **Client DRIs** (pre-existing Persons with `role = client`, never a firm
attorney). The markers live on the participation row, so a DRI is always a matter participant. Participation answers
"who is involved and what can they see?"; the markers answer "who owns this?".

Code: `store::projects::designate_dri`, `store::participation::add_participant`.

- **The lawyer set is never empty.** The last accountable lawyer cannot step off or be removed.
- **Changes are authorized and audited.** Any lawyer DRI may add or remove another; the client side takes the lawyer
  tier and above; Owner and Admin pass both. When the lawyer set is empty, a lawyer-tier participant already on the
  matter, or Owner/Admin, names the first. Every designation and removal appends a `relationship_log` entry naming the
  actor, the matter, and the person moved.

A matter is opened against a pre-existing [Entity](entity.md), for a pre-existing client, always on a
[retainer](engagement--retainer.md); execution follows the [Official](official.md) rule. The open validates the entity
and the client role before any row is created. See [Designating a DRI after the
open](../access-model.md#designating-a-dri-after-the-open).
