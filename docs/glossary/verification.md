---
title: "Verification"
description: "A Verification records evidence that a licensed human checked a citation before filing."
---

Evidence that a licensed human checked a citation before it was filed. It is a **domain record with an audit trail, not
telemetry**: it is diligence, it may need to be produced, it needs retention rules, and it carries the quote and the
citation, which are document content.

Code: `store::verifications::Verification`, `rules::citation::Axis`, `store::verifications::set_axis`,
`store::verifications::stale_after_revision`.

- **Three independent axes**, each set and displayed separately: whether the citation is real and correctly formatted,
  whether the quote is accurate to the source, and whether the source supports the assertion it is cited for. The third
  catches a real case, accurately quoted, cited for something it does not say.
- **Every axis seeds `unverified`.** Recording a pass nobody checked asserts diligence that did not happen, which is
  worse than no verification.
- **It names the revision it verified**: the commit SHA of the draft, the same seam a committed notation pins. When the
  draft moves, axes that made a claim about the text become `stale` rather than silently retained.
- The matching telemetry event carries identifiers and outcomes only — verification, project, and authority ids, the
  axis, the outcome, the verifier, the revision SHA, and a duration — never a quote, citation string, or proposition.

The table is `verification`.
