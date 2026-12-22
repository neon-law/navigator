---
title: "Project Answer"
description: >-
  A Project Answer is a Project's latest still-valid answer to one questionnaire state, reused for confirmation on later
  Notations.
---

A Project Answer is the latest still-valid [Answer](answer.md) to one questionnaire [State](state.md) on a
[Project](project.md). Matching is on `state_name` and respondent: later [Notations](notation.md) on the same Project
show that value for confirmation instead of asking a blank question. A correction appends a new row on the current
Notation. An optional expiry on the Answer bounds freshness. An expired answer is asked again. Reuse never reads another
Project or another respondent, and it does not widen Firm or Project access.

Template authors pick role names on purpose so two questionnaires that mean the same fact share a `state_name`.

Code: `store::answers::latest_for_project_state`, `store::answers::prior_for_walk`.
