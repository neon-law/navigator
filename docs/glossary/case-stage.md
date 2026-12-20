---
title: "Case Stage"
description: "Where a matter sits in the Firm's ordered workflow — Firm-authored vocabulary with an audited history."
---

Where a [Matter](matter.md) sits in the [Firm](firm.md)'s own workflow — intake, pleading, discovery, trial prep, and so
on. The vocabulary is **Firm data, not a hardcoded enum**: the Firm names its stages and their order, and a stage may
name the `case_type` it belongs to when the workflow differs by kind of matter.

Code: `store::case_stages::StageDefinition`, `store::case_stages::StageEvent`, `store::case_stages::set_stage`,
`store::case_stages::set_default_odds`.

- **Not status.** [`project.status`](project.md) (`open`, `closed`, `archived`) is the lifecycle, and `case.status`
  (`open`, `stayed`, `closed`) is the litigation posture before one [forum](case.md). Neither answers "where are we in
  the Firm's process", and UI copy never uses a Case Stage word for either.
- **The current stage is the newest history row.** There is no mutable stage column, only an append-only `stage_event`:
  from, to, the [Person](person.md) who moved it, when, and an optional note. The database refuses a stage outside the
  Firm's vocabulary, a write that does not continue the chain from the current stage, and any edit or delete. Moving
  backward is legal, because the list orders the workflow, not the calendar. Re-staging to the current stage records
  nothing.
- **Default odds.** A stage may carry the Firm's default win-at-trial, settle and lose odds, three basis-point values
  summing to 10000. When a matter with a [Contingency Term](contingency-term.md) has no [Outcome
  Estimate](outcome-estimate.md), its current stage's defaults stand in, always labeled a default, so nobody reads a
  Firm default as a lawyer's judgment. A default carries no recovery, so the matter shows odds and no expected fee until
  a lawyer enters an estimate.
- The Project must belong to a Firm and be mirrored to PostgreSQL before it can hold a Case Stage.

The table is `stage_definition`.
