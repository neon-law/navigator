---
title: "Brand Key"
description: "A Brand Key is the short machine name that identifies one Brand across the whole deployment."
---

The machine name of one [Brand](brand.md): `brand.brand_key`, such as `neon` or `delete-your-data`. The `brand` row is
the source of truth; `firm_brand.brand_key`, `project.brand`, a Project's `navigator.yaml` `project.brand`, the
`--brand` option on `navigator project create`, `scaffold`, and `set`, and the `{key}` in `/app/admin/brands/{key}/edit`
all refer back to it. A [House Brand](house-brand.md) is the compiled routing key with the same spelling.

Code: `store::brands::find_by_key`, `store::firms::firm_id_for_brand_key`, `views::brand::BrandKey`.

- By convention a key is lowercase ASCII letters and digits joined by single hyphens. The create form does not enforce
  it, so keys compare exactly as stored: `Neon` is not `neon`, and a key holding `/` cannot be reached at its edit path.
  A command that takes a key never accepts the display `name`.
- A key names at most one Brand and is worn by at most one Firm, so an attached key implies its Firm through [Firm
  Brand](firm-brand.md). An unattached Brand has no wearing Firm.
- In a Project manifest, `project.brand` asserts the identity `project.host` selects; see [Brand's engagement identity
  contract](brand.md#engagement-identity).

Finding a key, and how the CLI reports a refused Firm/Brand pair without disclosing another Firm, is in [Firm and Brand
administration](../firm-and-brand-administration.md#finding-a-brand-key).

The column is `brand.brand_key`.
