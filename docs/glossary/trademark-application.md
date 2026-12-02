---
title: "Trademark Application"
description: "A Trademark Application is the YAML file a Project keeps for one United States trademark."
---

A Trademark Application is one YAML file at `trademarks/<slug>.yaml` in a [Project](project.md) checkout. It names the
mark and how it is drawn (`standard_characters` or `special_form`), the owner with its entity type and jurisdiction, and
each Nice class with its filing basis, identification wording, and evidence of use. A `use_in_commerce` (Section 1(a))
class carries both first-use dates and at least one specimen; an `intent_to_use` (Section 1(b)) class carries neither.
Each web or app-store specimen records its URL and access date. An optional `license` names the [Pointer](pointer.md) to
the related-company or written-license evidence that shows the owner controls a seller who is not the owner. An optional
`signer` names who signs the verified statement, and an optional `filed` block holds the USPTO serial number,
registration number, dates, and status.

`navigator project trademark check <path>` applies the offline rules, each with a stable `TM` code, classifies each
identification against the compiled-in ID Manual extract as `exact`, `fill_in`, or `free_form`, and quotes the USPTO
fees per class, with any Firm fee on separate lines, and exits non-zero when any finding is an error. The verb
`navigator project trademark parse-tsdr <file.xml>` reads a saved TSDR WIPO ST.96 record into the same shape, and
`navigator project trademark id-search <words>` searches the extract. The rules and parsers live in
[`model::trademark`](../../model/src/trademark/mod.rs).

The file is matter source, not a filing: the application itself is filed with the USPTO, and the specimen bytes stay in
Navigator-managed storage behind Pointers.
