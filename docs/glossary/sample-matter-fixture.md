---
title: "Sample Matter Fixture"
description: "A Sample Matter Fixture is one of the synthetic matters applied alongside the canonical seed."
---

One of the synthetic matters applied idempotently alongside the canonical seed. The `dev` profile applies the fixture at
boot. Hosted staging loads its synthetic Project portfolio through an explicit operator apply. The matters span
different forms of legal work and populate the firm, clerk, and client surfaces.

Code: `store::seed::seed_sample_portfolio`.

| Code | Matter | Brand | Practice |
| --- | --- | --- | --- |
| `sample-litigation` | *Cruller v. Prine* | Neon Law | trespass and rescission |
| `sample-transactional` | *Widget Works — Outside Counsel* | Guieb & Shook | contract review |
| `sample-estate` | *Estate of Bigfoot* | Vesta Estate Planning | estate planning |
| `sample-divorce` | *Tansy v. Tansy* | Daybridge Divorce | divorce, post-decree QDROs |

- On staging the Neon Law Firm owns the `neon` Brand and its matter; elsewhere Guieb & Shook P.C. owns all four.
- The seed reads each Project's `pages:` and `drafts/` from its repository. Local development clones a public, read-only
  snapshot at `neon-law/<code>` on GitHub without credentials; staging's source of truth is its own Forgejo
  (`<firm-slug>/<code>`), changed by pull request.
- The fixture Client participates in every matter on its Brand's portal; the fixture Admin has no Project participation.
- A `dev` boot with no built bundle publishes a deterministic placeholder portal. A **production**-profile boot
  publishes nothing: the applications bucket holds what an operator published, and an unpublished portal answers 404.
