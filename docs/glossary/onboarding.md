---
title: "Onboarding"
description: "A Notation that opens a matter."
---

The codebase term for the notation that **opens a matter** — `rules::kind::Kind::Onboarding`, classified by
[`Kind::opens_a_matter`](../../rules/src/kind.rs). The shipped sample is the onboarding letter (`onboarding__letter`).
One kind covers that act of opening the matter.

Code: `rules::kind::Kind::Onboarding`, `rules::kind::Kind::opens_a_matter`.

In conversation and with clients this is the **onboarding letter** — see [Engagement /
Retainer](engagement--retainer.md) for that client-facing shape. The codebase and the workflow runtime speak Onboarding.

A Project's signed onboarding letter sits in the `Engagement` [Matter Folder](matter-folder.md), and `navigator.yaml`
names its [Pointer](pointer.md) as `project.engagement`.

[Legal Plan Onboarding](legal-plan-onboarding.md) uses a plan-specific letter for a referred individual. Use a signed
[Scope Amendment](scope-amendment.md) to add work outside the agreed scope.
