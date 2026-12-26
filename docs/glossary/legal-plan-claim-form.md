---
title: Legal Plan Claim Form
description: An approved blank claim PDF and field map pinned to one provider version for a Firm.
---

A **Legal Plan Claim Form** binds an approved blank PDF and its SHA-256 checksum to an exact provider version and field
map under a [Firm](firm.md)'s [Legal Plan](legal-plan.md). One version is active for new preparation. Older version IDs
keep their original PDF and field map so a draft can retrieve the same blank after a revision.

Code: `store::legal_plan_claim_forms::Version`, `store::legal_plan_claim_forms::register`.

A [Restricted Legal Plan Claim Draft](restricted-legal-plan-claim-draft.md) uses the version pinned by its preparation
request. The blank stays private to the owning Firm.

The table is `legal_plan_claim_form`.
