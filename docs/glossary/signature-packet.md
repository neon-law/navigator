---
title: "Signature Packet"
description: "A Signature Packet is one PDF of local documents and PDFs with every signature field placed in advance."
---

A Signature Packet is one PDF assembled from ordered parts. Each part is a local Markdown document with [Signature
Blocks](signature-block.md) or a PDF passed through as is, such as a letter or a scan. An optional tab sheet can precede
a part. `navigator project envelope packet` renders and merges the parts. It reads each Signature Block's anchor from
the rendered text layer and reports its absolute page and position before anything is sent. With `--draft`, it creates
the unsent envelope in the Firm's DocuSign account with each field at the reported position. Sending stays the lawyer's
act. A packet is not a [Notation](notation.md): no Template, questionnaire, or workflow state backs it. See [Assemble a
Signature Packet](../docusign-esignature.md#assemble-a-signature-packet).

Code: `cli::projects::signature_packet::Packet`, `cli::projects::signature_packet::assemble`.
