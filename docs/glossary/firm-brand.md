---
title: "Firm Brand"
description: "A Firm Brand records that one Firm wears one Brand, the link Project ownership is checked against."
---

Which [Brands](brand.md) a [Firm](firm.md) wears: one row per Firm and [Brand Key](brand-key.md), unique on the pair and
unique on `brand_key` across the deployment, so a key is worn by at most one Firm and implies its Firm. Project
ownership reads it: a Project's `firm_id` must be the Firm that wears its Brand.

Code: `store::firms::FirmBrand`, `store::firms::firm_id_for_brand_key`, `store::firms::attach_brand`,
`store::firms::attach_own_brand`.

- Distinct from `brand.firm_id`, which records which Firm *owns* the Brand row and so whose Admin DRI may edit it. The
  attach paths keep the two in agreement: `attach_own_brand` reads the Firm from the `brand` row, never from a form, so
  no Firm can wear another Firm's Brand that way.
- `attach_brand` accepts any key a live `brand` row carries, runtime Brands included, not only compiled [House
  Brands](house-brand.md).
- Ownership is checked apart from host resolution: a matching House Brand cannot make an invalid Firm/Brand pair valid
  or grant matter access. See [Brand's engagement identity contract](brand.md#engagement-identity).
- Every footer names the Firm wearing the request's resolved Brand, with its Entity's legal name; see
  [footers](../firm-and-brand-administration.md#footers).

The table is `firm_brand`.
