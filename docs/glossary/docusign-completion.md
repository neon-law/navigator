---
title: "DocuSign completion"
description: "A DocuSign completion tracks filing for one completed envelope in a Firm's DocuSign account."
---

A verified Connect delivery and a scheduled account poll register the same completion by [Firm](firm.md), account, and
envelope. The worker records the [Project](project.md) assignment before filing the signed PDF and completion
certificate. Unresolved assignments go to the Firm for review.

Code: `store::docusign_completion::enqueue`, `store::docusign_completion::claim`.

The table is `docusign_completion`.
