---
title: Attorney Rate
description: >-
  One attorney's effective-dated hourly price, firm-wide or as a per-matter override.
---

An **Attorney Rate** is the hourly price of one [attorney's](person.md) work — either the firm default (`project_id`
unset) or a per-[matter](project.md) override. Rows are effective-dated and insert-only: a rate change is a new row with
a later `effective_on`, never an edit, so the table is its own history. Resolution prefers the matter override, then the
firm default, taking the latest row effective on or before the date asked. [Time Entries](time-entry.md) freeze the rate
they were captured under, so edits here never reprice recorded work. Part of a [Fee Structure](fee-structure.md). A
[Firm Principal](firm-principal.md) adds one at any scope. A matter's Lawyer
[DRI](directly-responsible-individual-dri.md) adds matter overrides for that matter's lawyers and clerks.

Code: `store::attorney_rates::AttorneyRate`, `store::attorney_rates::resolve_hourly_rate_cents`.

The matter's Billing tab lists every lawyer and clerk on the matter with the rate that governs them there today and
where it comes from (matter rate, firm default, or none). Its lead attorney or a principal edits the list in place: one
save, with one effective date, adds a matter override for each row whose rate changed and leaves the rest alone
(`store::attorney_rates::matter_rates`, `POST /app/projects/{code}/rates`).

- Vocabulary: [`store::attorney_rates`](../../store/src/attorney_rates.rs)

The table is `attorney_rate`.
