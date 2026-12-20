---
title: "Brand Seed"
description: "A Brand Seed is the data layer a Site applies on every boot of its binary, including production."
---

The seed layer a serving binary (a `Site`) applies on every boot, **including production**. It is keyed to the binary,
not to a request's resolved [House Brand](house-brand.md): `neon` seeds the Firm's own entities and postal identities
whichever House Brand a request resolves to, and `tenant` deliberately seeds none of ours. A brand crate declares its
`BrandSeed` in the `Site` it hands the run loop, so the running binary chooses the set, not configuration.

Code: `store::seed::BrandSeed`.

It is the middle of three layers in `store::seed`:

1. **Canonical** — the shared registry (the firm anchor and the identities every deployment resolves by name),
   reference data, and catalog. Every brand, every environment.
2. **Brand** — this layer. The booting brand only, every environment.
3. **[Sample matter fixture](sample-matter-fixture.md)** — synthetic matters and their supporting rows, applied only
   where matters are sample, never on a deployment holding real files.

An entity no deployment of ours does business as belongs in none of these layers, which keeps a `tenant` boot free of
our corporate records. A test that only counts rows cannot catch a record seeded into the wrong layer, which is why the
layer exists.
