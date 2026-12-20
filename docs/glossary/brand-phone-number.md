---
title: Brand Phone Number
description: "A Firm's registered Twilio receiving number: the E.164 callee that maps an inbound webhook to its Brand."
---

One of a [Firm](firm.md)'s receiving numbers: an E.164 callee, the [Brand](brand.md) it speaks for, its Twilio account,
a reference to its own KMS-backed credential (a [Firm Integration Secret](firm-integration-secret.md)), and the lanes it
carries (`voice`, `sms`, or `both`). The number is unique, so a webhook's callee (`To` for messages, `From` for delivery
callbacks) resolves to exactly one Brand, then Firm, before anything is ingested. Adding a number is data, not a
recompile.

Code: `store::brand_phone_numbers::BrandPhoneNumber`, `store::brand_phone_numbers::put`,
`portal::twilio_resolution::Spine`.

- `put` is idempotent for an identical registration and refuses the same number with different content, so a token
  rotation never silently rewrites history.
- Every Twilio webhook looks the callee up, fails closed on an unknown number (a 404 that ingests nothing), verifies
  Twilio's signature against that number's own credential at constant time, and only then ingests. A credential that
  cannot be unsealed refuses the lane.
- The number a Brand's public site publishes is `views::brand::Branding::firm_phone`; a voice call to it answers with
  that Brand's [Call Script](call-script.md), and a Brand without its own number publishes the firm's shared one.
  `NAVIGATOR_VOICE_NUMBERS` (comma-separated `brand_key=+E164` pairs) replaces a listed Brand's published number on one
  deployment through `Branding::published_phone`. A Brand moved to another Firm keeps its number.

The table is `brand_phone_number`.
