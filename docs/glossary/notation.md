---
title: "Notation"
description: >-
  A filled-in Template with a workflow, belonging to one Project.
---

One [Template](template.md) filled in for a [Person](person.md) inside a [Project](project.md). It keeps its pinned
Template and questionnaire snapshot as its workflow advances.

An unfinished engagement has one current run per template on its Project. A duplicate create returns its ID without
changing the respondent or filing answers. A lawyer can correct the bound Person's primary email with `navigator site
person set-email <person-id> --email <address>`. The response confirms the saved address.

`navigator site notation retire <notation-id>` retires an unrendered intake draft with no signature or pending
operation. A retired Notation keeps its identity and intake history while a replacement opens under a new ID.

The table is `notation`.

Schema: [`notation`](../../store/postgres/schema.sql).
