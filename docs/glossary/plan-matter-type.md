---
title: Plan Matter Type
description: >-
  The closed vocabulary of legal-plan matter kinds shared by fee schedules, plan matters, and the assumption keys.
---

A **Plan Matter Type** is the kind of work a [Legal Plan](legal-plan.md) assignment is: `document_review`, `letter`,
`uncontested_divorce`, `court_appearance`, `contested_divorce` (with or without custody), `custody`,
[`probate`](probate.md), `post_divorce`, `adoption`, `conservatorship`, or `school_proceedings`. The vocabulary is
closed. A [Plan Fee Schedule](plan-fee-schedule.md) row prices one type. A [Project](project.md) carries it as
`plan_matter_type`, and the Firm's assumption keys name it as their last path segment. The shared vocabulary lets the
Firm compare work of the same type across those three surfaces.

Code: `store::legal_plans::PlanMatterType`.

- Vocabulary: [`store::legal_plans`](../../store/src/legal_plans.rs)
