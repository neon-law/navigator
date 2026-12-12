---
name: las-vegas-justice-court-filing
description: >
  File into an existing Las Vegas Justice Court (Las Vegas Township, Clark County, Nevada) case: small-claims complaints
  and counterclaims, proof of service of the complaint and trial notice, civil motions under JCRCP 84 on the Township
  Rule 11 briefing calendar, fee waivers, and small-claims appeals. Covers the 10-day small-claims service rule, the
  21/10/5-day motion calendar with the 3-judicial-day certificate of service, and recording court dates in Navigator.
  Clark County's district court is a different court and skill (`clark-county-nv-efiling`).
metadata:
  kind: court-filing
  jurisdiction: NV
  county: Clark
  court: Las Vegas Justice Court
  court-key: las_vegas_justice_court
  efiling-system: unknown
  vendor: unknown
  efiling-mandatory: unknown
  pleading-paper: numbered_rail_trial
---

# File into Las Vegas Justice Court, Nevada

Las Vegas Justice Court serves the Las Vegas Township. The registry row this profile joins is `las_vegas_justice_court`
in `store/src/court_seeds.rs` — two vendored forms (`nv__las_vegas_small_claims_complaint`,
`nv__las_vegas_small_claims_counterclaim`, blanks from the Civil Law Self-Help Center) and four surveyed forms
(small-claims complaint and counterclaim, small-claims appeal `LVCSAPPEAL`, fee waiver `JCFFEEWAIV`). Small-claims
filing fees tier by claim amount under NRS 4.060 ($66–$196 in the registry's fee notes).

## Common motions

- **Civil motion set** — a civil motion carries the motion, a memorandum of points and authorities, supporting
  affidavits or declarations, a notice of hearing, and proof of service ([JCRCP
  84](https://www.leg.state.nv.us/COURTRULES/JCRCP.html), read 2026-12-11).
- **Motion briefing calendar** — a motion and its hearing notice are served and filed at least **21 days** before
  the hearing, an opposition within **10 days** of service, and a reply within **5 days**; a **certificate of service is
  filed within 3 judicial days after service**. Justice Court Rules of the Las Vegas Township, Rule 11
  (<https://www.leg.state.nv.us/COURTRULES/JCR_LVTownship.html>, read 2026-12-11).
- **Small-claims motions may be summarily denied** — the court may deny a small-claims motion without a hearing;
  say why the motion needs a hearing or accept the risk ([JCRCP 92](https://www.leg.state.nv.us/COURTRULES/JCRCP.html),
  read 2026-12-11).
- **Small-claims continuance** — the plaintiff requests a continuance by motion or written request; the court's
  Small Claims FAQ puts the service duty on the plaintiff meanwhile
  (<https://www.lasvegasjusticecourt.us/divisions/civil_division/small_claims/small_claims_faq.php>, read 2026-12-11).
- **Fee waiver** — filed on the court's fee-waiver application (surveyed form `JCFFEEWAIV` in the registry).

## Notices

- **Notice of hearing** — part of every JCRCP 84 motion set
  ([JCRCP 84](https://www.leg.state.nv.us/COURTRULES/JCRCP.html)).
- **Endorsed notice of trial** — served with the small-claims complaint; both go out at least 10 days before trial
  ([LVJCLRP 5.5](https://www.leg.state.nv.us/COURTRULES/JCR_LV.html), read 2026-12-11).
- **Notice of appeal of a small-claims judgment** — the surveyed form `LVCSAPPEAL` covers the appeal route to the
  district court; jurisdiction challenges run under NRS 73.010 ([JCRCP
  92](https://www.leg.state.nv.us/COURTRULES/JCRCP.html)).

## Service and proof of service

- **Who serves**: the plaintiff serves the small-claims complaint and the endorsed notice of trial; the court's own
  FAQ and LVJCLRP 5.5 put the duty on the plaintiff (Small Claims FAQ, read 2026-12-11,
  <https://www.lasvegasjusticecourt.us/divisions/civil_division/small_claims/small_claims_faq.php>).
- **Timing**: serve the small-claims complaint and endorsed notice of trial **at least 10 days before trial**
  ([LVJCLRP 5.5](https://www.leg.state.nv.us/COURTRULES/JCR_LV.html)); motions run on the Township Rule 11 calendar
  (21/10/5 days, certificate of service within 3 judicial days
  <https://www.leg.state.nv.us/COURTRULES/JCR_LVTownship.html>).
- **Methods**: personal service under JCRCP 4 and NRS chapter 14 unless the court authorizes an alternative on
  written motion ([LVJCLRP 5.5](https://www.leg.state.nv.us/COURTRULES/JCR_LV.html)). Motions, pleadings, discovery, and
  notices serve under [JCRCP 5](https://www.leg.state.nv.us/COURTRULES/JCRCP.html): e-service is complete on sending,
  mail on mailing. Proof of service of the summons is by the server's affidavit stating the date, place, and manner of
  service; the plaintiff files it within the response period ([JCRCP
  4](https://www.leg.state.nv.us/COURTRULES/JCRCP.html)). Documents that must be served carry proof of service when
  filed ([LVJCLRP 5.5](https://www.leg.state.nv.us/COURTRULES/JCR_LV.html)).
- **Certificate of service** — compose it, never type it: declare `served_document:` on the pleading and record the
  recipients on the committed document pointer with the `service:` list; the renderer composes the certificate under the
  declarant's perjury declaration. The final-document scan (`rules/src/final_document.rs` `SERVICE_SECTIONS`) raises a
  `Marker::Service` on any blank placeholder inside a service heading, and the Litigation Filing Review gate checks
  relief parity across the application, memorandum, declaration, stipulation, proposed order, and proof of service —
  never restate those mechanics here.
