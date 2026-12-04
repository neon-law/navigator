---
title: "Conflict Check"
description: "A recorded search of a Firm's People, Entities, and matter relationships before intake."
---

A Conflict Check searches the Firm's People, mailbox aliases, Entities, Project participations, Project References, and
Relationship Log for supplied names and addresses. It records the inputs, sources, matches, actor, and time in the
`conflict_check` table. Counsel uses the receipt to review candidates. A source failure returns an incomplete check.

`navigator conflict check --name <name> --firm <id>` uses the lawyer's Firm access.

Project opening uses the [Conflict-Check Graph](conflict-check-graph.md).
