---
title: "Conflict Check"
description: "A recorded search of a Firm's People, Entities, and matter relationships before intake."
---

A Conflict Check searches the [Firm](firm.md)'s People, mailbox aliases, Entities, [Project](project.md) participations,
Project References, and Relationship Log for supplied names and addresses. The receipt records the inputs, sources,
matches, actor, and time. Counsel uses it to review candidates. A source failure returns an incomplete check.

Code: `store::conflict_checks::Report`, `store::conflict_checks::record`.

The table is `conflict_check`. See the
[migration](../../store/postgres/migrations/20261203213000_create_conflict_check.sql).

`navigator conflict check --name <name> --firm <id>` uses the lawyer's Firm access.

Project opening uses the [Conflict-Check Graph](conflict-check-graph.md).
