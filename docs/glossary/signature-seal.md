---
title: "Signature Seal"
description: >-
  The mark that displays a DocuSign signer's completed signature and identifies the executed PDF.
---

The Notation Run and review pages, the [Matter Page](matter-page.md)'s Notation Document, and its Engagement Letter and
Signature Tracker sections show a seal for each completed DocuSign signer. Each seal uses the name and signing time with
its time zone recorded by DocuSign. Navigator attaches the role recorded for the recipient's mailbox when the envelope
was prepared or registered, with the attorney's bar number when that record names one. An unmatched or ambiguous mailbox
reads as “role unrecorded.” An outstanding signature has a labelled line. Declined, voided, and expired envelopes carry
their outcome in text.

Execution evidence binds a completed [Signature](signature.md) and the archived signed PDF and Certificate of Completion
to the same Notation, Project, and Firm account. The seal shows the envelope ID and the signed PDF's SHA-256. The
download carries that digest. The lawyer lens also links to the Certificate of Completion. Both links follow the
Project's access rules.

Code: `webapp::components::signature_seal::SignatureSeal`.
