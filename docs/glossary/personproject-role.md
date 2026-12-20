---
title: "Person–Project Role"
description: "A Person–Project Role records a Person's participation on a Project."
---

A Person's participation on a [Project](project.md). Its `person_project_role.participation` records which side of the
matter they are on, and it is **derived, never entered**: it always equals the Person's `person.role` (`owner`, `admin`,
`lawyer`, `clerk`, or `client`). No write door takes a participation. The row also carries the matter's
[DRI](directly-responsible-individual-dri.md) markers.

Code: `store::projects::PersonProjectRole`, `store::projects::participation_for_role`,
`store::participation::add_participant`.

The row answers two different questions:

- Its **presence** gates whether a `client` or `lawyer` tier principal sees the Project at all.
- Its **value** decides the side: client-side is a value in `store::projects::PARTICIPATION_CLIENT_SIDE` or the
  client-DRI marker, and the firm lens is its exact complement. A caller that treats presence alone as the signal
  collapses the firm lens into the client-side set and hands an adverse party the lawyer workbench.

Reaching the client's documents is narrower still: only the natural-person `client` or the client-DRI marker. Values are
stored folded (trimmed, lowercased, single underscores). See [Participation](participation.md), the [access
model](../access-model.md#participation), and [People
administration](../people-administration.md#project-participation).

The table is `person_project_role`.
