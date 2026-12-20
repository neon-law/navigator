---
title: "Signature Block"
description: "A Signature Block is a Template placeholder that becomes an e-signature field on a rendered document."
---

A `{{ signer.field }}` placeholder in a Template body that becomes an e-signature field on the rendered document. The
dot separates it from a data placeholder like `{{client_name}}`, which is filled with a questionnaire answer: a
signature block expands to a visible signature line plus an invisible anchor token in the PDF text layer that the
e-signature provider keys its field off.

Code: `rules::f107::signature_placeholders`, `rules::f107::signer_set`, `rules::f107::F107SignaturePlaceholders`.

- `signer` is a **role**, never a person's name (`{{firm.signature}}`, not `{{nick.signature}}`); it resolves to a
  [Person](person.md) when the [Notation](../notation.md#notation) runs. Frontmatter `signers:` lists lowercase
  snake_case roles in routing order; absent, the set is exactly `[client, firm]`. `client` is the respondent; `firm` is
  the attorney of record (the configured countersignature); any other role is a third party backed by the
  `person__<role>` questionnaire state. `client` and `firm` may be omitted from an explicit list only when the template
  has no such party.
- `field` is `signature`, `initials`, or `date`.
- Rule **N107** requires a declared signer and a known field, a `sent_for_signature` (or `sent_for_signature__*`)
  [State](state.md) in any Template that draws a signature block, and a `signature` or `initials` placeholder for every
  role in an explicit `signers:` list. Rule **N115** requires each declared role other than `firm` to be backed by
  questionnaire state carrying at least a name and an email.
- In the portal PDF, `{{firm.signature}}` is captioned with the same legal name as `{{firm.legal_name}}`, from the
  Project's [Brand](brand.md) (`project.brand` in `navigator.yaml`), or “Firm” when that name is unavailable.
