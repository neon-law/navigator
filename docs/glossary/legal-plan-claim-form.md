---
title: Legal Plan Claim Form
description: An approved blank claim PDF and field map pinned to one provider version for a Firm.
---

A **Legal Plan Claim Form** binds an approved blank PDF and its SHA-256 checksum to an exact provider version and field
map under a Firm's [Legal Plan](legal-plan.md). One version is active for new preparation. Older version IDs keep their
original PDF and field map so a draft can retrieve the same blank after a revision.

The blank stays private to the owning Firm. A filled copy belongs to its [Project](project.md). The editable authority
is the version pinned by the preparation request. Navigator stores the draft PDF encrypted and serves it only to the
participating lawyer in a signed-in browser. A tool receives the draft link and missing field labels.

The tables are `legal_plan_claim_form` and `restricted_legal_plan_claim_draft`.
