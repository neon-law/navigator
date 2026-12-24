# Marketing copy

The firm's public home, practice, and marketing pages publish English only. The words live in
`neon/locales/en/<brand-key>/*.yaml`, one directory per [`views::brand::BrandKey`](../views/src/brand.rs). Editing them
is a YAML change: the Rust loaders pick the directory for the request's brand, interpolate `{site_name}` and
`{firm_email}`, fill runtime fields a catalog cannot know (hero asset URLs, CLI download archives, consultation URLs),
and inject the page types the Dioxus routers already take.

There is no translated surface. A second locale directory is a validate error (`Y002`), not a language switch. An
unknown brand-key directory is the same error.

## Customer-centered writing

Lead with the reader's needs, wishes, decisions, and next step. Address the reader as "you" and explain what they can
arrange, understand, or do with the service. Use "we" to describe concrete help rather than to introduce the firm. Keep
sentences plain and specific, with scope and fee terms close to the offer they qualify.

The shared footer carries firm identification. Marketing paragraphs should not repeat the operating firm name or an
"Attorney responsible for this page" sentence unless a specific required disclosure belongs there. Preserve relevant
service details, such as identifying a person who may accept an individual trustee appointment.

## Model terminology

Use the name of the feature, such as Navigator assistant, when that tells readers what they can do. Use language model,
[LLM](glossary/llm.md), or [inference](glossary/inference.md) when describing the technology. In public copy, avoid “AI”
and “artificial intelligence.”

## Published prices

Daybridge and Vesta publish their prices as a path of stages: a `kind: steps` band whose items carry `price` and
`cadence`. Any priced step renders the band as one connected path with a price tag on each stage. A step may also carry
an `id` and the `after` ids it can follow. The band draws those stages as a graph above the list on wide screens. Hover
or focus highlights the available next stages. Narrow screens show links to those stages in the price list. Daybridge
shows Uncontested and Contested as separate starting points that lead to final judgment.

Each price band states the year it covers. Prices for a year are published by September 30 of the year before. Each band
also states that purchasing power parity (PPP) lowers every price by 50%, 90%, or 100% for a client whose income
qualifies. Daybridge and Vesta explain reduced fees below the price list on their homepages. Vesta features its
published testimonials on the homepage. Daybridge publishes consented endorsements on `/testimonials`, where clients can
open their matter to share feedback. The firm's `/testimonials` page features consented endorsements across its
Projects. A client's agreed fee is recorded on their matter as a [Matter Flat Fee](glossary/matter-flat-fee.md). An
invoice discount carries its reason. A discount is never published.

## Catalog files

Neon Law (`neon/`):

| File | Page |
| --- | --- |
| `neon/locales/en/neon/home-marketing.yaml` | `/` consumer Navigator home |
| `neon/locales/en/neon/lawyers.yaml` | `/lawyers` connected Project and CLI |
| `neon/locales/en/neon/litigation.yaml` | `/disputes` |
| `neon/locales/en/neon/fractional-gc.yaml` | unpublished; `/business` answers a 301 to `/` |
| `neon/locales/en/neon/personal-plan.yaml` | `/personal` |
| `neon/locales/en/neon/legal-aid.yaml` | `/legal-aid` hosted offer, workshops, and self-hosting |
| `neon/locales/en/neon/notations.yaml` | `/notations/about` format story |
| `neon/locales/en/guieb-shook/team.yaml` | `/team` and profiles on guiebshook.com |

The shared catalog sits beside the brand directories rather than inside one, because it is shared across brands:

| File | Role |
| --- | --- |
| `neon/locales/en/shared.yaml` | Sentences more than one page or brand publishes |

DeleteYourData.com (`delete-your-data/`):

| File | Page |
| --- | --- |
| `neon/locales/en/delete-your-data/home.yaml` | `/` |
| `neon/locales/en/delete-your-data/services.yaml` | Router copy; `/services` returns 404 |

Guieb & Shook (`guieb-shook/`):

| File | Page |
| --- | --- |
| `home.yaml` | Homepage and practice descriptions at `/#practice` |

Daybridge Divorce (`daybridge/`):

| File | Page |
| --- | --- |
| `neon/locales/en/daybridge/home.yaml` | `/` agreed and contested divorce |
| `neon/locales/en/daybridge/services.yaml` | Homepage pricing, reduced fees, and representation disclosures |

Cinch Compliance (`cinch/`):

| File | Page |
| --- | --- |
| `neon/locales/en/cinch/home.yaml` | `/` one-page readiness offer, fit check, add-ons, and questions |

Cinch Compliance publishes one flat fee for SOC 2, ISO 27001, HIPAA and CCPA readiness. The price is one catalog value,
`compliance.price`, and the page writes it after the two headings that repeat it. The copy says "readiness" and "audit
support": a CPA firm issues a SOC 2 report, a certification body issues an ISO 27001 certificate, and HIPAA and CCPA
have no official government certification. The fit check runs in the page, keeps its answers in the browser, and sends
nothing. Each "Book a call" link opens the Brand's own consultation page, and booking a call creates no attorney-client
relationship. The FedRAMP add-on follows the [FedRAMP Consolidated Rules for 2026](https://www.fedramp.gov/); recheck
its wording there before changing it.

Signals (`signals/`):

| File | Page |
| --- | --- |
| `neon/locales/en/signals/home.yaml` | `/` planned price and beta signup |

Signals is the consumer Brand for credit and privacy monitoring. The page states one planned monthly price for a limited
scope of services. The beta form collects an email address only; it takes no payment and starts no monitoring.

Daybridge's homepage offers a contact form dialog and consultation booking for agreed or contested divorce. The contact
page offers booking, phone, and email. The homepage links to Vesta Estate Planning for a review after divorce under a
separate engagement. The service sections explain the limits on joint representation and identify expenses that are
separate from the written retainer. The 2027 price graph shows $500 if the spouses agree and $10,000 if they do not. The
contested fee covers the final judgment, written discovery, the parenting plan, and up to five remote hearings. Document
production costs are separate. The graph also shows mediation, trial preparation, trial days, a QDRO for each retirement
plan, and post-judgment motions. Remote hearings past five, depositions, emergency motions, protection orders, and
one-motion engagements are listed with their prices beneath it. Annulments are priced as divorces, the graph shows a
settlement branch reachable from every contested stage, and a court fee-waiver application is prepared at no charge. It
also describes the client's matter workspace: language models on Google Cloud, grounded in the client's file, with model
charges passed through as an itemized cost without markup.

[Nevada conflict rules](https://www.leg.state.nv.us/courtrules/rpc.html) restrict claims between clients in the same
proceeding. The copy preserves that limit.

Abhaya's service directory covers work visas, family and employment-based permanent residence, citizenship, consular
processing, employer sponsorship, and RFE/NOID responses. Its category inventory draws on the requested [Manifest
service directory](https://manifestlaw.com/), with visa descriptions checked against the Department of State's
[temporary worker](https://travel.state.gov/content/travel/en/us-visas/employment/temporary-worker-visas.html) and
[employment
immigration](https://travel.state.gov/content/travel/en/us-visas/immigrate/employment-based-immigrant-visas.html)
guides. Each filing in the homepage flowchart has its own page, listed in `ABHAYA_PETITION_PAGES`, and the flowchart
repeats the page's price: change both together. Published fees end in 50 and sit at the first such amount below the
Manifest page for the same service. Three pages (RFE, NOID, and Gold Card) quote a fee after review. The EB-5 page names
no minimum investment because the law adjusts it from January 1, 2027. The H-1B page's legal statements follow
[`skills/us/h1b.md`](../skills/us/h1b.md). Gold Card work begins with review of current availability and rules.
Former-officer reviews and pro bono programs require confirmation of Abhaya's own offering before they can be
advertised.

Neon's `team.yaml` lists Nick Shook and Waleed Amer, each linked to a short individual profile with a LinkedIn link. The
`profiles` map keys each biography by its public route. Profiles do not repeat the directory heading or copy a full
service biography.

Vesta's `home.yaml` leads with support in life and death and welcomes the person's values and spiritual beliefs. It
explains that Nevada Asset Protection Trust planning may fit after reviewing the person's circumstances and applicable
law. Services and fees are agreed in writing. The basic plan for one person includes a will, financial power of
attorney, health-care directive, health-care power of attorney, a planning meeting, attorney preparation and review, one
round of revisions before signing, and signing guidance. Living trusts, advanced planning, property transfers, and later
updates require a separate quote. The homepage prices a basic plan at $1,111, beneficiaries and conditions included,
plus $300 for each titled real property, titled car, or collection of images. The home page puts an optional astrology
reading during the get-to-know-you session, followed by written engagement, the planning meeting, document preparation,
and a return meeting for signing with required witnesses and notarization. Readings are optional personal reflection;
the person's wishes guide the legal plan. The homepage features published Vesta testimonials when available. The
homepage offers a contact dialog and consultation booking. The contact page also offers phone and email options. The
estate plan, fee schedule, income-based reductions, and Nevada trust planning are sections on the same homepage. The
`/services` and `/ppp` URLs redirect to the fee schedule and income-based reductions. The copy preserves the
Nevada-qualified-trustee, tax, conflict, and execution-formality limits. Blockchain recording is fulfilled on request
while the automated backend in [`solana-attestation`](solana-attestation.md) remains unshipped; a record does not
replace required signing or notarization.

Neon's estate-planning gateway introduces Vesta's estate planning and Nevada trust work. The gateway directs visitors to
Vesta for the service details and written engagement terms.

Source review dated October 13, 2026: [Simon Law Group's process
guide](https://www.simonattorneys.com/nj-trust-estate-planning-process-timeline) separates the consultation, drafting,
review, and signing stages. [Jeffrey Burr's planning
overview](https://jeffreyburr.com/proper-estate-planning-is-a-process-not-an-event/) connects document preparation with
later administration. These guides inform the page structure. Vesta's meeting sequence and optional readings follow its
own offering. The [Nevada courts' probate overview](https://selfhelp.nvcourts.gov/pro/overview) supports the distinction
between probate help and court proceedings required for a particular estate.

### Vesta Nevada trust planning

Nevada's [trustee rule](https://www.leg.state.nv.us/NRS/NRS-166.html#NRS166Sec015) requires a qualified Nevada trustee
when the settlor is a beneficiary and requires Nevada administration for the relevant Nevada nexus. Its [trust creation
rule](https://www.leg.state.nv.us/NRS/NRS-166.html#NRS166Sec040) requires an irrevocable writing and prohibits an intent
to hinder, delay, or defraud known creditors. Its [creditor challenge
rule](https://www.leg.state.nv.us/NRS/NRS-166.html#NRS166Sec170) addresses transfers. The public copy therefore makes no
blanket protection claim and treats planning as a custom engagement.

[Nevada Rules of Professional Conduct 5.5 and 7.1–7.4](https://www.leg.state.nv.us/courtrules/rpc.html) shape the
national reach claim: the firm may consult with people across the country, but each matter requires a review of where
the lawyers may practice and which jurisdiction's law applies. The copy states the practice focus without claiming
certified specialization. Firm identification appears in the shared footer, and scope is set in writing.

### Vesta administration

The firm handles [Estate Administration](glossary/estate-administration.md), [Trust
Administration](glossary/trust-administration.md), and probate under its own name. Administration and an individual
trustee appointment each have separate scope and terms.

Source review dated September 28, 2026: [Jeffrey Burr](https://jeffreyburr.com/trust-administration/) groups its work
around successor-trustee guidance and carrying out the trust. [Short &
Stevens](https://shortandstevenslaw.com/services/trust-administration/) makes accounting, notices, communication, and
distributions legible to visitors. These inform the service organization; Vesta's catalog makes its own scoped offer,
without adopting competitor experience or outcome claims.

[NRS 669.080(1)(c), (n)](https://www.leg.state.nv.us/NRS/NRS-669.html#NRS669Sec080) exempts performance of attorney
duties and individual fiduciary service from that chapter. This supports the advertised legal-advice and
individual-appointment paths. [NRS 162.310](https://www.leg.state.nv.us/NRS/NRS-162.html#NRS162Sec310) distinguishes a
fiduciary's attorney from duties to the principal arising solely from that representation. The engagement must identify
the client.

The [Nevada Rules of Professional Conduct](https://www.leg.state.nv.us/courtrules/rpc.html) supply the ethics limits:

- Rules 1.1–1.5: competence, diligence, communication, defined scope, and reasonable fees.
- Rules 1.6–1.10: confidentiality and current, former-client, personal-interest, and firm conflicts. Consent cures only
  consentable conflicts; Rule 1.7(b) requires informed consent confirmed in writing and its other conditions.
- Rule 1.8(a): where a related transaction falls within the rule, fair written terms, advice to obtain independent
  counsel, an opportunity to do so, and signed informed consent are required.
- Rule 1.15: separate and safeguard property, keep records, and account for funds received in representation.
- Rules 7.1, 7.2, and 7.4: accurate service claims, a named responsible lawyer, and proper fee and specialization
  disclosures. Rule 7.2A excludes websites from advertisement filing; separate campaigns need their own analysis.

Individual appointments require trust-specific authority, eligibility, tax, compensation, and conflict review. The
catalog promises that review and separate written terms; it grants no appointment or blanket ethics clearance. The
existing qualified-Nevada-trustee and life-insurance limitations remain in the services catalog.

Guieb & Shook's `/practice/probate` introduces both estate planning and work after a death. It links to Vesta's
`/probate` for trust administration and probate guidance. The estate-plan fee note starts with "Fees"; the price itself
appears once in the offer heading.

Vesta is registered by the canonical brand seed on each deployment boot, including staging's persistent runtime profile.
Its page and SVG ship with the application. The disposable estate fixture belongs to Vesta when the sample portfolio is
explicitly seeded; a staging restart does not recreate that portfolio.

Which stems a key ships is [`BrandKey::catalog_pages`](../views/src/brand.rs). DeleteYourData.com publishes its annual
product on `/` and office details at `/contact`; `/services` returns 404. Its services catalog is loaded when the shared
router builds its brand map.

`views::locales` is the typed schema. `navigator project gate` deserializes each file as the page its stem names, so a
missing field or an unknown stem fails the gate before a brand crate can load it. The advertising guards in
`neon::firm_copy` still read the loaded Neon pages when the Rust suite runs.

## The shared catalog

Some sentences are published by more than one page or brand. Those sentences are authored once, in
`neon/locales/en/shared.yaml`, and nowhere else.

```yaml
catalog_version: 1
entries:
  litigation.title: Your story deserves to be heard.
brands:
  delete-your-data:
    litigation.title: Ask them to delete it.
```

A page catalog references a key instead of repeating the words:

```yaml
heading:
  text: "{shared:litigation.title}"
```

`{shared:<key>}` resolves before `{site_name}` and `{firm_email}`, in the raw YAML, so a reference works in any string
field without the page schema knowing about it. A shared value may itself carry the two brand placeholders.

[`views::locales::shared`](../views/src/locales/shared.rs) is the contract, and `navigator project gate` (`Y002`)
enforces all of it:

- **`catalog_version` equals the version this build authors.** A consumer built for another version refuses the
  document rather than rendering half of it.
- **Every key in `REQUIRED_KEYS` is present.** Required copy has no fallback: a missing headline fails the build
  instead of publishing a gap.
- **A value is one line, non-empty, and carries no double quote.** Values are substituted into quoted YAML scalars.
- **A value's only placeholders are `{site_name}` and `{firm_email}`.** Anything else reaches a reader as a literal
  brace.
- **A brand override names a key the shared defaults define.** A brand cannot smuggle in a key no default carries.

**Fallback.** `SharedCatalog::lookup(brand_key, key)` reads that brand's override under `brands:` and otherwise the
shared default under `entries:`. It never reads a different brand's override, so a brand that has not overridden a
sentence publishes the shared one rather than a sibling brand's wording.

Copy that differs between pages today is deliberately **not** in the shared catalog. This catalog removes duplication;
it does not decide wording. Wording lives with the page-copy reviews.

The brand renderer applies the catalog to served pages.

A home catalog may carry an optional `provenance` block with a request flow, ledger illustration, tiles, and notes. The
generic home renderer supports it; the current practice catalogs omit it.

DeleteYourData's `privacy` block presents data removal as a non-legal service, with monthly and annual billing — $29/mo
or $290/year prepaid — and basic form filings such as forming an LLC included in that price. Government fees are
separate. Gift cards are available, and privacy and credit monitoring requires opt-in at enrollment. Its
`sibling_practices` card points at the optional [Death Check](glossary/death-check.md) through Vesta Estate Planning,
which sets the triggers written into a client's Vesta estate plan in motion while their subscription is active. Vesta's
`estate` block carries a `sibling_practices` card pointing back at DeleteYourData.com. Each card names its destination
by brand key; the address is resolved per deployment, and a card for a brand that is not live is dropped. Signup and
gift-card links use the same Notion booking calendar as Neon and Vesta. Plus Jakarta Sans is used throughout the page
and footer. Pricing uses the shared `PricingSection` with the brand palette and typeface. The cloak crossing an internet
grid is decorative; reduced-motion preferences disable animation. The Solana section carries the approved request-record
and litigation copy. The page uses the same footer treatment as Neon and Vesta.

Neon’s home at `/` presents Navigator with the tagline **Exacting Agentic Lawyering**. It links to Notations, the **Do I
need a lawyer?** guide, and Navigator for lawyers. The guide compares self-help with legal advice and representation.
Using the public catalog does not create an attorney-client relationship.

Neon's homepage **Contact Guieb Shook** link and footer **Contact** link go to the firm's website. The `/contact` path
permanently redirects there. The shared footer names Navigator at `/`, and `/navigator` answers a 301 to `/`. The
separate Legal Aid page offers hosted Navigator to legal aid organizations and links the Using and Operating Navigator
workshops.

The `/services` and `/business` paths redirect permanently to `/` . The `/disputes` route returns 404. The business
template inventory is documented in [business notations](business-notations.md).

## A copy-only pull request

Change the YAML, then run:

```bash
cargo run -p cli --quiet -- project gate
```

CI always runs that command. It skips `cargo test --workspace` when the PR touches no Rust sources. A schema change
belongs in `views::locales` and is a Rust change.

The catalog is compiled into the brand crate with `include_str!`. A merged YAML edit lands on the next image build that
compiles `neon`.

Every registered house brand publishes a Lead form on its home page. Neon uses the enrollment form and Summons keeps its
intake form; the other layouts show the shared form inline. Each form posts to `/leads` with the request's CSRF token
and source path. Email is required, phone is optional, and SMS consent is a separate choice. The route test submits a
synthetic inquiry from every live brand and verifies its attribution.

Recording a DeleteYourData removal request does not promise compliance or prevent a future leak.

See [`gate.md`](gate.md) for `Y002` and [`gitops.md`](gitops.md) for the conditional rust job.

Abhaya lists immigration pathways and fees on its homepage and redirects `/services` to `/`.
