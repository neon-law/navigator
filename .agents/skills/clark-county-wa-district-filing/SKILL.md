---
name: clark-county-wa-district-filing
description: >
  File into an existing Clark County District Court (Washington) case: small-claims complaints and counterclaims,
  proof of service of the summons, motions under LCRLJ 5, continuances, fee waivers, and virtual-appearance requests.
  Covers the court's motion timing, the 20-day small-claims service rule, mandatory pretrial mediation, the CRLJ
  paper rules the court applies, and recording court dates in Navigator. Clark County Superior Court is a different
  court and skill (`clark-county-wa-efiling`); Clark County, Nevada is `clark-county-nv-efiling`.
metadata:
  kind: court-filing
  jurisdiction: WA
  county: Clark
  court: Clark County District Court
  court-key: clark_county_district_court
  efiling-system: unknown
  vendor: unknown
  efiling-mandatory: unknown
  pleading-paper: washington_limited
---

# File into Clark County District Court, Washington

Clark County District Court is a court of limited jurisdiction in Vancouver, Washington. Its civil docket runs to
$100,000 (jurisdictional limit on the court's Civil page, read 2026-12-11,
<https://clark.wa.gov/district-court/civil>); its small-claims docket is capped at $10,000 for a natural person and
$5,000 for everyone else (Small claims information, read 2026-12-11,
<https://clark.wa.gov/district-court/small-claims-information>).

The registry row this profile joins is `clark_county_district_court` in
`store/src/court_seeds.rs` — five surveyed forms (name-change petitions, the Confidential Identification
Information sheet, the notarized consent of natural parent), no vendored blanks yet. Civil filing costs $83.00
non-refundable (Civil page, read 2026-12-11).

## Common motions

- **Motion under LCRLJ 5** — the court hears no motion unless the pleadings and citation are on file with the
  Clerk and served not less than 5 court days before the hearing; opposing papers are filed and served at least
  2 court days before the hearing unless the court grants shortened time. Local rule
  [LCRLJ 5](https://clark.wa.gov/district-court/lcrlj-5-service-and-filing-pleadings-and-other-papers), read
  2026-12-11.
- **Continuance of a trial setting** — heard by notice and citation on the motion docket; emergencies go only to
  the presiding or trial judge. Local rule [LCRRLJ 3.3](https://clark.wa.gov/district-court/lcrrlj-33-time-trial),
  read 2026-12-11.
- **Small-claims continuance** — request it through the court's After You File page; the plaintiff continues to
  owe service of the summons. Read 2026-12-11,
  <https://clark.wa.gov/district-court/after-you-file>.
- **Fee waiver (GR 34)** — the court accepts GR 34 waiver paperwork; the registry's fee notes for this court
  record a GR 34 waiver alongside its published fees. Fee-waiver template: the shelf's fee-waiver form once the
  office's own blank is vendored.

## Notices

- **Notice of hearing on an LCRLJ 5 motion** — served with the motion, not less than 5 court days before the
  hearing ([LCRLJ 5](https://clark.wa.gov/district-court/lcrlj-5-service-and-filing-pleadings-and-other-papers)).
- **Opposition papers** — filed and served at least 2 court days before the hearing
  ([LCRLJ 5](https://clark.wa.gov/district-court/lcrlj-5-service-and-filing-pleadings-and-other-papers)).
- **Virtual-appearance request** — made per the court's After You File instructions; the court runs hearings on
  Zoom (After You File, read 2026-12-11, <https://clark.wa.gov/district-court/after-you-file>).
- **Proof of service of the small-claims summons** — file it with the Clerk **before the pretrial hearing date**;
  serve the summons and claim at least 20 days before the pretrial hearing (After You File, read 2026-12-11,
  <https://clark.wa.gov/district-court/after-you-file>).

## Service and proof of service

- **Who serves**: the plaintiff serves the small-claims summons and claim; the court's After You File page puts
  that duty on the plaintiff (read 2026-12-11,
  <https://clark.wa.gov/district-court/after-you-file>).
- **Timing**: serve at least 20 days before the pretrial hearing, and file the proof of service before the
  pretrial hearing date (After You File, read 2026-12-11,
  <https://clark.wa.gov/district-court/after-you-file>). Serve motions and opposing papers on the LCRLJ 5 clock:
  5 court days for the motion, 2 court days for the opposition
  ([LCRLJ 5](https://clark.wa.gov/district-court/lcrlj-5-service-and-filing-pleadings-and-other-papers)).
- **Methods**: per CRLJ 4, the rule the court's Civil page refers pleadings and process to (Civil page, read
  2026-12-11, <https://clark.wa.gov/district-court/civil>).
- **Small-claims mediation is mandatory before trial** — the pretrial conference and mediation are mandatory
  before a small-claims trial. Local rule
  [LSC 4](https://clark.wa.gov/district-court/lsc-4-small-claims-pretrial-and-mandatory-mediation), read
  2026-12-11.

- **Proof of service** — compose the certificate of service, never type it: declare
  `served_document:` on the pleading and record the recipients on the committed document pointer with the
  `service:` list; the renderer composes the certificate under the declarant's perjury declaration. The
  final-document scan (`rules/src/final_document.rs` `SERVICE_SECTIONS`) raises a `Marker::Service` on any blank
  placeholder inside a service heading, and the Litigation Filing Review gate checks relief parity across the
  application, memorandum, declaration, stipulation, proposed order, and proof of service — never restate those
  mechanics here.
