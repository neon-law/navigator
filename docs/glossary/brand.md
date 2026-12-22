---
title: "Brand"
description: "A Brand is a storefront identity a Firm owns, recorded as one row in the brand table."
---

A storefront identity one [Firm](firm.md) owns: a display `name`, a [Brand Key](brand-key.md), the owning `firm_id`, and
its presentation (colours, typeface, logo, font, website URL). A Firm's own Admin DRI creates Brands at runtime, so the
set is open. Which Firm *wears* a Brand, and so owns the Projects filed under it, is recorded in [Firm
Brand](firm-brand.md). A [House Brand](house-brand.md) is the compiled routing key for a `Host:` header; every House
Brand has a Brand row, but a runtime Brand routes no host and publishes no marketing page.

Code: `store::brands::Brand`, `store::brands::create`, `store::brands::set_website_url`,
`store::brand_domains::canonical_website_url`.

- `name` and `brand_key` are each unique across the whole deployment, compared exactly with no case folding. Changing
  Firm ownership never frees a name or key for another Firm.
- A website URL's host is the Brand's approved email domain; the set across every Brand is the only allowlist for
  account admission. Only Owner sets or clears it.
- A Brand is not a Forgejo namespace: repositories live under the owning Firm's `<firm-slug>/<project-code>`, so
  renaming a Brand never moves a repository.

Admin doors, presentation checks, and the website URL's canonical form are in [Firm and Brand
administration](../firm-and-brand-administration.md#brand-rows).

## Engagement identity

The Project manifest's `project.brand` selects the Brand for the engagement. `project.host` names the deployment's
canonical host, the only host that serves the workspace and `navigator` sign-in, or a Brand's `www` host on that
deployment; the CLI asks the Brand host's `/version` for the canonical host and works there. Without `project.brand`,
the letterhead wears the Brand of the firm's host. The live Project provides the authoritative Firm and Brand. The
agreement, legal-party text and signature identify the legal [Firm](firm.md) associated with the Brand and Project, even
when its name differs from the Brand's display name.

The CLI letterhead resolver uses the compiled House Brand registry and refuses a missing or unknown host or an unknown
declared key. A runtime Brand row alone supplies no routable host or compiled letterhead. The Firm/Brand pair is checked
separately against Firm Brand; a valid host does not grant ownership or Project access.

Keep an executed or filed artifact's original identity and bytes. Changing the current host or Brand does not authorize
restyling a signed engagement. New drafts use the current resolved identity; the signed artifact remains its own record.

The table is `brand`.
