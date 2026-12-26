---
title: "Official"
description: "Verified execution of a Project's Onboarding letter."
---

A [Project](project.md) becomes official on verified execution of its [Onboarding](onboarding.md) letter. Navigator
checks the completed DocuSign envelope in the owning [Firm](firm.md)'s account. For [Dropbox Sign imports][import], a
lawyer checks the request and audit trail against the current filed revision and records the verification.

Code: `store::onboarding::official_projects`.

An open official Project reads `active`. While awaiting verification, an open matter that requires onboarding reads
[Pitch](pitch.md). A filed PDF, client access, or declared [Signing Method](signing-method.md) alone is insufficient.

The matter page, `navigator project status`, `navigator project lifecycle`, and batch reads use the same evidence.

DocuSign upload verification is server-stamped in Asset metadata. Verification of a Dropbox Sign import is recorded as
[Onboarding Signature Evidence](onboarding-signature-evidence.md) against the Firm, Project, and document revision.

[import]: ../project-repositories.md#import-a-completed-clio-or-dropbox-sign-retainer
