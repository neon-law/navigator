---
title: "Retainer Revision"
description: "A Retainer Revision is one dated, numbered version of a Brand's fee terms that an engagement letter pins."
---

One version of a [Brand](brand.md)'s standard retainer terms: `<brand>_<practice>_retainer@<n>`, with an effective date,
the flat fee, its installment schedule, scope, exclusions, cost pass-throughs, refund terms, and the prose that states
them. Revisions live in the [Firm Library](firm-library.md) at `retainers/library.yaml`; a new revision is a new entry,
and an existing entry never changes.

Code: `cli::projects::retainer::list`, `cli::projects::retainer::repin`.

An onboarding [Draft](draft.md) pins one with `retainer: <key>@<n>`, optionally naming a variant or a recorded override.
Composition expands it like a [Clause](clause.md), so the saved Template snapshot keeps that revision's wording and
`retainer_source:` provenance. A later revision changes no executed engagement. The completed signed copy and its
certificate record the revision on their asset metadata and document pointer (`retainer:`).

The [Engagement / Retainer](engagement--retainer.md) is the Notation the client signs; the Retainer Revision is the fee
terms it was generated from.

See [Retainer terms](../retainers.md).
