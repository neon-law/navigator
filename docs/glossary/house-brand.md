---
title: "House Brand"
description: "A House Brand is a compiled routing key that maps a request's host to its public site and presentation."
---

A compiled routing key: one variant of `views::brand::BrandKey`, with its own `Branding` (hosts, fonts, logos, copy).
One `neon-server` process serves every House Brand and resolves each request's `Host:` header to a key. The code is the
source of truth, not a table: adding a House Brand is a registry change with a covering test, and no runtime flag can
move a page from one House Brand's hosts to another's.

Code: `views::brand::BrandKey`, `views::brand::registered_brand_key`,
`portal::canonical_host::resolve_brand_and_enforce_host`, `store::firms::CLOSED_BRAND_KEYS`.

- Every House Brand has a [Brand](brand.md) row with the same [Brand Key](brand-key.md), seeded on first boot, so a Firm
  can wear it and a Project can name it. A runtime Brand has no House Brand.
- A registered host establishes routing, not admission, Firm membership, or Project participation. Project presentation
  follows [Brand's engagement identity contract](brand.md#engagement-identity).
- `BrandKey` names which identity a request resolved to; `portal::hosting::Site` names the serving binary's own
  composition (`neon` or `tenant`); `views::brand::SiteBrand` names what the page says. A [Firm](firm.md) is none of
  these: it is the owning practice.

Request handling, the two `Site` shapes, and footer social links are in [Firm and Brand
administration](../firm-and-brand-administration.md#house-brand-request-handling); the deployment map is in
[environments](../environments.md#why-the-brand-is-the-image).
