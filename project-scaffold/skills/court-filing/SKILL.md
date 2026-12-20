---
name: court-filing
description: >
  File into, serve from, or read the docket of a case in any court Navigator has surveyed: state trial courts by county
  in California, Nevada, New York, Texas, and Washington, justice and district courts, special-education hearing
  offices, federal district and bankruptcy courts, and the USPTO Trademark Center. Finds the one court file that holds
  that court's portal, field values, fees, format rules, service, and the attorney-in-the-loop stop. Use whenever a
  document is ready to file, a deadline depends on a court's docket, or the lawyer asks "where do I file this", "e-file
  this", "can we e-file in <county>", or "do we have the stamped copy".
metadata:
  kind: filing-guide
---

# File in a court

Each surveyed court has one file in `courts/` beside this one. Open only the court's file the task needs; it holds that
court's sources, portal, fields, fees, service, and Navigator steps.

## Find the court's file

1. Name the court: the State, the county, and the tribunal from the caption or the court's notice.
2. Open `courts/<county>-county-<state>-efiling.md` or `courts/<county>-county-<state>-filing.md`, with the two-letter
   State code in lower case (`courts/clark-county-nv-efiling.md`, `courts/albany-county-ny-filing.md`).
3. When no file matches, search the cards: `navigator skill list --jurisdiction NV --county Washoe`, or
   `grep -l "court-key: <key>" courts/*.md`.
4. When the State has no file for the court, open its statewide guide below for the route and the clerk.

## Statewide and special guides

- `courts/california-court-filing.md` — any California superior court: the clerk, e-filing, and remote appearance.
- `courts/nevada-court-filing.md` — any Nevada district court: the judicial district, clerk, and route.
- `courts/new-york-court-filing.md` — New York Supreme Court in any county: the County Clerk, NYSCEF or paper.
- `courts/washington-court-filing.md` — any Washington superior court, with `washington-superior-court-efiling.md`
  naming each one's e-filing system.
- `courts/carson-city-nv-filing.md`, `courts/douglas-county-nv-district-filing.md` — those Nevada district courts.
- `courts/nevada-justice-court-filing.md` (Washoe County townships), `courts/las-vegas-justice-court-filing.md`,
  `courts/los-angeles-superior-efiling.md`, `courts/kern-county-family-efiling.md`,
  `courts/san-luis-obispo-civil-efiling.md`, `courts/clark-county-wa-district-filing.md`,
  `courts/cowlitz-county-wa-district-filing.md` — those courts.
- `courts/california-oah-special-ed-filing.md`, `courts/washington-oah-special-ed-filing.md` — special-education due
  process hearings.
- `courts/northern-district-california-ecf.md`, `courts/delaware-bankruptcy-ecf.md` — federal CM/ECF courts.
- `courts/trademark-center-filing.md` — USPTO trademark filings.

The `efiling-systems` skill explains each card's `metadata:` values and how to open an account on each system.

## The lawyer files

Never submit, sign, pay, or serve without the lawyer. Each court's file names the screen where its browser run stops;
stop there and hand the envelope to the lawyer.
