---
title: "Lawyer Review"
description: >-
  Mandatory human attorney approval before binding signature, certified mail, e-filing, or other outbound submission.
---

The `lawyer_review` prefix requires human attorney approval before [binding signature](signature.md), [certified
mail](certified-mail.md), [e-filing](e-filing.md), or other outbound submission. `changes_requested → reask__client`
[re-asks](re-ask.md) only flagged questions. `rejected → END` withdraws the request. See
[`notation-authoring`](../notation-authoring.md#what-runs-after-intake--the-step-registry),
[`workflows::guardrail`](../../workflows/src/guardrail.rs), and
[`workflows::step::STEP_PREFIXES`](../../workflows/src/step.rs).
