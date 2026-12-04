---
title: "E-Filing"
description: "The workflow prefix e_filing records an electronic government filing."
---

The workflow prefix `e_filing` records an electronic government filing. It is an outbound submission step and must sit
behind [Lawyer Review](lawyer-review.md). See
[`notation-authoring`](../notation-authoring.md#what-runs-after-intake--the-step-registry) and
[`workflows::step::STEP_PREFIXES`](../../workflows/src/step.rs).

`navigator project efiling check <pdf> --submission-date YYYY-MM-DD` reads a local filing and the Project's open
Deadlines. Mark a filing prerequisite by starting an internal Deadline's description with `Before filing:`. The
preflight reports the PDF hash and page count, C004 filename, drafting markers, labeled dates, and every open
prerequisite. The signing lawyer reviews the PDF and findings before completing Deadlines or preparing the envelope.
