---
title: "Notation"
description: >-
  A filled-in Template with a workflow, belonging to one Project.
---

One [Template](template.md) filled in for a [Person](person.md) inside a [Project](project.md). It keeps its pinned
Template and questionnaire snapshot as its workflow advances.

Code: `store::notations::Notation`.

An unfinished engagement has one current run per Template version on its Project. A duplicate create for that version
returns its ID while preserving the respondent and answers. A change to a repository Draft can open a fresh Notation
with its own source pin.

Notations for the same document on a Project are versions of it: the same Template code and respondent, or any two
onboarding letters. Opening a new version supersedes the one it replaces. A superseded Notation ends **voided** when its
envelope was voided and **cancelled** otherwise, and its workflow state keeps where the run stopped. A version that
finished or was signed stands. A version out for signature ends when a lawyer voids its envelope, or when the envelope
is declined or expires. Project pages show the newest version; a replaced one stays readable from the Attempts list on
its [run page](notation-run.md), and envelope preparation refuses it. A superseded Notation with no replacement still
shows.

A lawyer can use `navigator site person set-email <person-id> --email <address>` to correct the bound Person's primary
email. The response confirms the saved address.

`navigator site notation retire <notation-id>` retires an unrendered intake draft with no signature or pending
operation. A retired Notation keeps its identity and intake history while a replacement opens under a new ID.

A rendered Notation is stale when its Draft changed on the Project's main after it opened, or when its document was
rendered on a letterhead other than the one a render for the Project now uses. `navigator project notations` and
`navigator site notation list` report `template_stale: true`, and envelope preparation refuses it with `409
render_stale`. `navigator site notation supersede <notation-id>` supersedes a Notation with no envelope out, keeping its
history, so `navigator project onboard` opens a new one from the published Draft. A Notation with an envelope recorded
on it needs `navigator notation envelope void <notation-id> --reason <reason>` first.

The table is `notation`.

Schema: [`notation`](../../store/postgres/schema.sql).
