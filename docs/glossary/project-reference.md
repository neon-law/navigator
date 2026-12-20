---
title: "Project Reference"
description: "A Project Reference names a Person or Entity a Project verified without granting them any standing on it."
---

A [Project](project.md)'s record of a [Person](person.md) or [Entity](entity.md) it has verified — a counterparty, its
officer or registered agent, a signatory, opposing counsel, the court, a witness, a family member — with **no standing
on the matter**. It exists so the [Conflict-Check Graph](conflict-check-graph.md) can collide a future matter with these
parties, and it is the one seam through which a Project repository records a counterparty
([`seeds/ProjectReference.yaml`](../project-repositories.md#a-counterparty-is-a-reference-not-a-row-with-access)).

Code: `store::project_references::ProjectReference`, `model::project_references::reason_edge`,
`cli::projects::reference::add_reference`, `cli::projects::reference::add_adversity`.

- A reference is not a [Person–Project Role](personproject-role.md): every [participation](participation.md) value
  grants a lens, and a counterparty must never have one. `store::access` and the Rego policy never read references; the
  client lens never loads them, and the participation ledger and "Project people" list exclude them. The lawyer roster
  shows them under "Referenced, no standing on the matter".
- A Project-scoped CI session may create an Entity only through this model, and only as the referenced party.
- `reason` is one of `counterparty_officer`, `registered_agent`, `signatory`, `adverse_party`, `counterparty_entity`,
  `government_official`, `opposing_counsel`, `court`, `court_clerk`, `expert`, `witness`, `family`, `fiduciary`, or
  `other_contact`. A firm-side participant can remove or retype a reference; each change records its actor in the
  [Relationship Log](relationship-log.md).
- Each reason maps to the [Relationship Edge Kind](relationship-edge-kind.md) of the tie it records: `adverse_party` →
  [`adverse_to`](adverse-to-edge.md) (client to party); `counterparty_officer` and `government_official` →
  [`employs`](employs-edge.md) (Entity or government office to the person); `registered_agent` and `signatory` →
  [`agent_of`](agent-of-edge.md) (agent or signatory to the party served); `counterparty_entity` → whichever kind
  describes the tie, a placeholder until recorded. The rest are contacts: they record the reference alone, grouped by
  side on the matter's Contacts tab, and each Person may carry a [Contact Preference](contact-preference.md).
- Only `adverse_party` writes its edge: `navigator project adverse add` records the reference, then a `manual`,
  full-confidence `adverse_to` [Relationship Edge](relationship-edge.md) from the client (the Project's Entity or client
  DRI), sourced to the Relationship Log row; audit entry, relationship row, and graph edge commit in one transaction.

The table is `project_reference`.
