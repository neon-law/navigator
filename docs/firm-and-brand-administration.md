# Firm and Brand administration

How Owner and a Firm's Admins manage [Firms](glossary/firm.md), [Brands](glossary/brand.md), and the [House
Brand](glossary/house-brand.md) registry. The glossary entries define the terms; this page holds the doors and the rules
each door enforces.

## Firm slug

`store::firms::create` derives `firm.slug` from `firm.name` once (`store::firms::slug::derive`): the name is Unicode
NFKD-decomposed with combining marks and apostrophes dropped, ASCII letters are lowercased, and every other run of
characters becomes one hyphen. The result has a Project code's shape, at most 40 characters, and is unique per
installation. It must not be a reserved word: Forgejo's own reserved names, such as `admin`, `api`, and `explore`, and
`navigator`. A name that derives an invalid slug, or another Firm's slug, is refused. Nothing appends a suffix. A
display-name edit keeps the slug. Moving the organization requires a deployment operator and a recorded migration. Boot
backfills a slug for each Firm that predates the field, and fails on an invalid or colliding one. `GET /app/api/firms`
lists each visible Firm's slug.

## Firm administration doors

Owner reaches `/app/owner` to list every practice and its brands. Owner opens a further Firm at `/app/owner/firms/new`,
naming its Entity and its first Admin DRI in one submission (`store::firms::create` is atomic); the Admin DRI may be an
Admin or an Owner. That Firm's Admin DRI (or Owner) edits its name, status, and Entity at `/app/admin/firms/{id}/edit`,
where Owner alone also transfers the Admin DRI designation. Our staging and production hold two Firms, Guieb & Shook
P.C. and Neon Law, and `store::firms::create` refuses a third there; a custom or local deployment opens as many as it
needs.

Owner, or a Firm's own Admin membership, edits a Firm's name/status/entity, never its slug (`store::firms::update`),
changes or removes a person's membership (`store::firms::update_membership` / `remove_membership`), and detaches a brand
key (`store::firms::detach_brand`), each gated through `FirmCapability::ManageMembership`. None of these write `is_dri`;
only `store::firms::appoint_admin_dri` does, and each membership-removal door refuses a change that would remove the
designated administrator. Owner and the Firm's Admin DRI may remove another Admin's privileges or Firm membership.
Deleting a Firm that still owns Projects is refused.

The Firm detail view at `/app/admin/firms/{id}` (`webapp::firm_show`) shows a Firm's own fields, its brands, its
Admin-DRI standing, and every person on it, with an Edit link for whichever caller holds `ManageMembership` on it.

The Admin people directory follows Firm membership. The Admin matter directory, Project inventory, and administrative
lookups require an Admin membership on the owning Firm, enforced in PostgreSQL through
[`OverseeProjects`](access-model.md#route-admission-versus-firm-data-authorization).

## Firm finances

`/app/admin/firms/{id}/finances` shows invoice totals, projected contingency cash, and outcome calibration. The
trailing-30-day billing rollup sums every Matter Invoice issued on one of the Firm's Projects in the last 30 days, in
cents, grouped by brand and by lawyer DRI (a Project with none groups under `"Unassigned"`), and never sums across
currencies: a Firm billing in two currencies gets two independent totals. `webapp::firm_invoice_graphs` draws the result
as two horizontal grouped bar charts (invoiced cents beside paid cents) in inline server-rendered SVG, with no charting
library. Every label is a brand's or a person's display name (or `"Unassigned"`), never a Project code, matter name, or
invoice ID.

## Brand rows

A Firm's own Admin DRI creates, edits, and deletes that Firm's `brand` rows at `/app/admin/brands`,
`/app/admin/brands/new`, and `/app/admin/brands/{key}/edit`. Owner governs every existing row the same way but creates
none: Owner holds no Firm membership, so Owner has no Firm to scope a new one to. Deleting a row is refused while any
`firm_brand` or `project.brand` value still names its key. None of this touches the compiled keys' served hosts,
marketing pages, or fallback presentation; editing the `neon` row changes the token stylesheet, not which hosts resolve
to it.

A Firm wears a Brand it creates at `/app/admin/brands/new` at once. A Brand row its Firm does not yet wear shows an
"Attach to Firm" button on its edit page, which calls `store::firms::attach_own_brand` (Owner, or that Firm's Admin),
reading the Firm from the `brand` row, never from the form, so no Firm can wear another Firm's Brand that way. Owner's
`store::firms::attach_brand` names its Firm directly.

The compiled keys migrate into Firm-scoped rows on first boot, so the one authorization table names every brand a Firm
may attach, while each compiled brand's hosts, fonts, logos, and copy stay with its House Brand. Nothing writes a row
without a `firm_id`.

### Presentation

`primary_color` is a free `#rrggbb` hex, gated against the two backgrounds it renders on: its deterministically chosen
on-primary text colour (white or black, whichever contrasts more) must clear WCAG AA 4.5:1, and the primary itself must
clear 3:1 against the light page surface. The editor's colour picker pairs a hex text field with a native swatch; the
same server-side checks gate the saved value.

A row may carry an uploaded logo (PNG or SVG, sanitized against script content) and an uploaded `.woff2` font (attested
under a closed open-licence list), both served from the public assets bucket. New uploads use `brand-<Brand UUID>/` and
store their exact object keys on the row; existing references remain readable. `typeface = "uploaded"` tells the tokens
stylesheet to read the row's own font rather than a compiled catalog entry. The editor previews the built-in logo and
configured typeface when no replacement is attached; the Admin edit page shows existing logo and font references without
upload or typeface-selection boxes. Asset uploads remain available through the authorized asset endpoints. The owning
Firm link leads to the responsible people and the shared social app-key workflow; each Brand connects its own social
accounts.

The Brand editor holds an optional default local publication time and IANA time zone. Owner or the owning Firm's Admin
DRI can save or clear the pair. The [Post](glossary/post.md) composer uses it to suggest a future time with that date's
explicit UTC offset. Existing Post schedules keep their own timestamps.

### Website URL and approved email domains

A row may carry a canonical website URL, `https://<host>`. Its host is the Brand's approved email domain, and the set of
those domains across every Brand is the only allowlist for account admission (`store::brand_domains`). Only Owner sets
or clears it, in the Website form on `/app/admin/brands/{key}/edit` (`store::brands::set_website_url`; an Admin sees the
approved URL read-only). Approving a domain is kept apart from host routing, Brand ownership, and role grants, so a
Firm's Admin DRI cannot widen admission.

- The stored form is canonical: `https` only, a lowercase IDNA (ASCII) host, no port other than the default, no user
  info, path, query, or fragment, and never an IP address or a single label.
- A `www.` host approves its apex (`https://www.example.com` approves `example.com`); any other subdomain approves
  exactly itself.
- An email domain must equal an approved domain exactly, so neither a parent, a subdomain, nor a lookalike suffix is
  admitted.
- A Brand without a URL, or with a stored value that is not canonical, approves nothing; with no approved domain no one
  is admitted.
- Each compiled key's row is seeded with `https://` plus its compiled `canonical_host()`. A runtime Brand has none until
  Owner approves one, and a URL Owner clears is never refilled.

### Where Brands appear

The `/app` inventory surfaces name a compiled brand's production website as its `www` host (`www.deleteyourdata.com`):
`/app/admin/brands`, `/app/owner`, `/app/admin/firms/{id}`, the admin project directory, `/app/projects`, and
`/app/projects/{code}`. A compiled key that is not yet live still shows that host, labelled `not live`. A runtime-only
`brand` row has no public host.

`project.brand` is written at matter-open from the request host unless an authorized caller selects a Firm/brand pair;
`navigator project set --firm <name> --brand <key>` changes the pair later. On the firm-side Projects list, the current
Brand is selected by default; select another Brand or **Firm** to change the list scope. The lawyer Overview spans the
Firm's Brands within the viewer's Project access. On **Edit project**, an Owner or administering Firm Admin who
participates on the firm side can change the Project's Brand within its Firm.

The client dashboard uses the serving Brand's logo and colours; an uploaded `brand.logo_object_key` takes precedence
over the compiled logo. Firm users see Navigator's shared appearance: the sidebar names the Firm and the legal footer
identifies its legal entity. The dashboard's browser tab is titled "Navigator | Projects".

A Lawyer Review notification uses the Project Brand's serving host for its link and assets, and its letterhead contact
for the footer. When the Project Brand has no serving host, the workflow logs the skipped notification.

### Finding a Brand Key

An operator reads a key from `GET /app/api/firms`, whose `brands` array lists the keys each visible Firm wears; from the
Edit link on each card at `/app/admin/brands`; or from the edit page itself, which answers 404 both for a key no Brand
carries and for a Brand the caller may not manage, so it never discloses another Firm's row. `navigator project set
--firm <name> --brand <key>` names which rule refused a pair: a key no Brand carries, a key no Firm wears, or a key a
different Firm wears. Its pre-check uses the caller's visible Firm directory and names another wearing Firm only when
that Firm is visible; otherwise an unknown key and a key outside the directory share one refusal.

## House Brand request handling

`portal::canonical_host::resolve_brand_and_enforce_host` resolves the key early in the middleware stack from the
incoming `Host:` header and stores it as a request extension; `scope_branding` reads that extension and scopes the
resolved `Branding` for the rest of the request through the `views::brand::scope` task-local, the same mechanism a
mounted white-label bundle uses. An unregistered host redirects to the deployment's configured host (`CANONICAL_HOST`);
the `/app/health` and `/app/readyz` probes answer on every host, unredirected.

A brand crate's `main` hands the shared run loop a `portal::hosting::Site`: its telemetry service name and the public
routes and Dioxus routers it composes. Two shapes ship:

- `neon`: the whole site, the `neon-server` image. It composes the public routes for every House Brand the registry
  names, mounts the Navigator application beneath them, and is the only binary that mounts the
  [Presentation](glossary/presentation.md) and workshop catalogs.
- `tenant`: the white-label shape in `portal::tenant`, which publishes no public face and redirects its bare host into
  the portal.

`views::brand::SiteBrand` (`FIRM_BRAND`) is the presentation half: the strings, nav links, and footer attribution a page
renders for whichever `Branding` is scoped to the request, overridable by a mounted `BrandManifest` for the `neon` key
alone.

## Footers

Every footer names the Firm wearing the request's resolved Brand. The footer resolver reads its Entity for the legal
name and links the Firm's own home when it wears its compiled firm Brand. When no Firm wears the key, the compiled
Branding supplies both. Footers do not list the Firm's other Brands. Every Guieb & Shook public footer carries the same
twelve page links: Design, Blog, Privacy, Terms, and Testimonials stay on the current Brand's host, and shared tools,
including API, link to Neon's host. The public footer also carries the Firm's association memberships. The `/app` footer
uses the same resolved legal name in a compact copyright line. A renamed operator inherits its own identity and attached
Brands.

Public footer social links come from the request-scoped `Branding.firm_social` list. Each House Brand carries the same
firm YouTube channel; other destinations appear only on the House Brand whose public profile was verified. Vesta carries
its Facebook, Instagram, Threads, and TikTok profiles. A renamed firm inherits none. These links are presentation
metadata, separate from an authorized [Social Account](glossary/social-account.md): displaying a profile does not enable
API publishing.

## Firm Library releases

`navigator sync` checks out the [Firm Library](glossary/firm-library.md) separately when the Firm has a distinct rules
repository. The release preview and live release check the bound library and its `main` branch with the cached Forgejo
credential. A missing binding, empty repository, unverified `main`, or refused credential holds the release. Forgejo can
return a 404 for an absent or hidden repository. Use `navigator site firm library --host <host>` to inspect the binding
and ask a Firm administrator to verify the repository and restore access. A Firm administrator can provision a missing
Library with `navigator site firm provision-forgejo <firm-slug> --library --host <host>`. Navigator initializes an empty
repository with the default Library manifest and reports the verified `main` commit. It preserves the contents of an
existing Library.

The lawyer retainer form (`/app/lawyer/retainers/new`) offers the Firm's onboarding Drafts and selects the library's
`retainer`; the client start door opens on that `retainer` instead of the service's mapped template.

`navigator project gate --offline` and local rendering read Clauses from the library checkout in the same Firm namespace
as the Project's synced rules. A Project without a synced Firm link can resolve shared Clauses offline.

Every Firm member's `/app` sidebar lists **Library** under FIRM. It opens the library repository on the Firm's Forgejo
in a new tab, or shows "Not provisioned" when the Firm has no [Forgejo Organization](glossary/forgejo-organization.md).
A client sees no such item.
