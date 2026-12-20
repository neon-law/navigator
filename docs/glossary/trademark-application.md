---
title: "Trademark Application"
description: "A Trademark Application is the YAML file a Project keeps for one United States trademark."
---

A Trademark Application is one YAML file at `trademarks/<slug>.yaml` in a [Project](project.md) checkout describing one
United States trademark: the mark and how it is drawn (`standard_characters` or `special_form`), the owner with its
entity type and jurisdiction, and each Nice class with its filing basis, identification wording, and evidence of use.
The file is matter source, not a filing: the application itself is filed with the USPTO as a [Trademark Filing
Run](trademark-filing-run.md), and specimen bytes stay in Navigator-managed storage behind [Pointers](pointer.md).

Code: `model::trademark::TrademarkApplication`, `model::trademark::check`, `model::trademark::quote`,
`cli::projects::trademark::TrademarkCmd`.

- A `use_in_commerce` (Section 1(a)) class carries both first-use dates and at least one specimen; an `intent_to_use`
  (Section 1(b)) class carries neither. Each specimen names its Pointer under `blobs/`; a web or app-store specimen
  records its URL and access date.
- An optional `license` names the Pointer to related-company or written-license evidence that the owner controls a
  seller who is not the owner. An optional `signer` names who signs the verified statement, and an optional `filed`
  block holds the USPTO serial and registration numbers, dates, status, and queued replay keys.
- Imported TSDR data wins for what it reports; the file keeps specimens, ID Manual references, the license, and the
  signer.

Checking, fee quotes, the ID Manual copy, the input sheet, and TSDR import: [Trademark
Applications](../project-repositories.md#trademark-applications).
