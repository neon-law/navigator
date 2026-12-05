---
title: "Notation"
description: >-
  A filled-in Template with a workflow, belonging to one Project.
---

One [Template](template.md) filled in for a [Person](person.md) inside a [Project](project.md). It keeps its pinned
Template and questionnaire snapshot as its workflow advances.

An unfinished engagement has one current run per Template version on its Project. A duplicate create for that version
returns its ID while preserving the respondent and answers. A change to a repository Draft can open a fresh Notation
with its own source pin.

A lawyer can use `navigator site person set-email <person-id> --email <address>` to correct the bound Person's primary
email. The response confirms the saved address.

`navigator site notation retire <notation-id>` retires an unrendered intake draft with no signature or pending
operation. A retired Notation keeps its identity and intake history while a replacement opens under a new ID.

The table is `notation`.

Schema: [`notation`](../../store/postgres/schema.sql).
