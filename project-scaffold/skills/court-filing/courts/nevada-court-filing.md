---
name: nevada-court-filing
description: >
  Nevada district-court filing agent for Carson City and every county: the judicial district, the clerk, the filing
  route, and whether a remote appearance is allowed. Use when the lawyer asks where to file in a Nevada district court.
metadata:
  kind: filing-guide
---

# File in a Nevada district court

This is the Nevada district-court filing agent. It covers Carson City and all 16 counties, the eleven judicial
districts, the clerk who takes the paper, and whether a remote appearance is allowed.

Route a filing to the county's own skill, named on its card below: Clark is `clark-county-nv-efiling` (Odyssey eFileNV),
Washoe is `washoe-county-nv-efiling`, and Nye is `nye-county-nv-filing`. Douglas justice-court DUI work stays in
`douglas-county-nv-filing`. Finding or reading a case is a separate job: `nevada-court-records`.

Civil service follows NRCP 5 and the Nevada Electronic Filing and Conversion Rules when the court uses electronic
filing. Confirm the receipt names each required party. Serve anyone it omits.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

The hearing notice or an approval order is what allows a remote appearance. Read the department's current page before
using a video link.

Where the county skill covers the stamped copy and its Deadline (Clark's eFileNV leads do), follow it. Otherwise file
the stamped copy from the matter repository:

```bash
navigator site document upload --host <host> --project <code> --kind filing --folder "Docket Filings" \
  --slug "YYYY.MM.DD_<name>.pdf" --file <stamped.pdf>
```

Complete or move the Deadline the filing satisfied with `navigator project deadline complete`. Record a date the order
or notice actually sets with the `deadline` skill.

## Registration

Start at the county card's court link and read `efiling-systems` for the named portal. On Odyssey eFileNV, the attorney
opens an individual filer account and sets up a payment method. An eFlex court uses its own account and user agreement.
Review the [Nevada Electronic Filing and Conversion Rules][nv-efiling-rules] and local rules for registration, fees,
exemptions, and paper routes. Confirm activation against the provider's approval or a successful attorney sign-in.
Contact the clerk for lead time if it is unpublished.

[nv-efiling-rules]: <https://www.leg.state.nv.us/CourtRules/NEFCR.html>

## County cards

### Carson City

- Court: First Judicial District Court, Carson City.
- The First Judicial District also covers Storey County. Each has its own clerk.
- Clerk: the county clerk, who is clerk of the district court. Read the counter, hours, phone, and
  email on the clerk's page the day you file.
- Court site: <https://www.carsoncity.gov/government/departments-a-f/courts>
- The sources checked on 2026-12-06 do not show a court-published e-filing mandate. Use the route
  the clerk's page states.
- Justice courts are a different filing path: `nevada-justice-court-filing`.
- Shared filing steps: `nevada-court-filing`. Docket reading: `nevada-court-records`.

The hearing notice or an approval order is what allows a remote appearance. Read the department's current page before
using a video link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Churchill County

- Court: Tenth Judicial District Court, Churchill County.
- The Tenth Judicial District sits in Churchill County.
- Clerk: the county clerk, who is clerk of the district court. Read the counter, hours, phone, and
  email on the clerk's page the day you file.
- Court site: <https://www.churchillcountynv.gov/150/District-Court>
- Tybera's Nevada support page lists the Tenth Judicial District as configured. File only through a
  portal the court's own site links.
- Justice courts are a different filing path: `nevada-justice-court-filing`.
- Shared filing steps: `nevada-court-filing`. Docket reading: `nevada-court-records`.

The hearing notice or an approval order is what allows a remote appearance. Read the department's current page before
using a video link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Clark County

- Court: Eighth Judicial District Court, Clark County.
- The Eighth Judicial District sits in Clark County.
- Clerk: the county clerk, who is clerk of the district court. Read the counter, hours, phone, and
  email on the clerk's page the day you file.
- Court site: <https://www.clarkcountycourts.us/>
- Odyssey eFileNV. Attorneys must e-file. Portal: <https://nevada.tylertech.cloud/OfsWeb>
- Justice courts are a different filing path: `nevada-justice-court-filing`.
- Filing steps: `clark-county-nv-efiling`. Docket reading: `nevada-court-records`.

Clark's remote-hearings page tells a filer to submit an audiovisual request under filing code ATEAR or a telephonic
request under filing code NOTH, then wait for the department's invitation. The page still describes pandemic courtroom
closures. Confirm the department still requires that request.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Douglas County

- Court: Ninth Judicial District Court, Douglas County.
- The Ninth Judicial District sits in Douglas County.
- Clerk: the county clerk, who is clerk of the district court. Read the counter, hours, phone, and
  email on the clerk's page the day you file.
- Court site: <https://douglasdistrictcourt.com/>
- The district court's e-filing portal is <https://douglasdistrictcourt.com/e-filing/>. A submission
  after 5:00 p.m., or on a weekend or holiday, is reviewed the next business day. When the clerk approves it, the file
  stamp is the submission time.
- Justice courts are a different filing path: `nevada-justice-court-filing`.
- Shared filing steps: `nevada-court-filing`. Docket reading: `nevada-court-records`.

Justice-court remote forms in `douglas-county-nv-filing` apply to East Fork and Tahoe Justice Courts. A district-court
appearance follows the Ninth Judicial District's own notice.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Elko County

- Court: Fourth Judicial District Court, Elko County.
- The Fourth Judicial District sits in Elko County.
- Clerk: the county clerk, who is clerk of the district court. Read the counter, hours, phone, and
  email on the clerk's page the day you file.
- Court site: <https://www.elkocountynv.net/your_government/district_courts/index.php>
- Tybera's Nevada support page lists the Fourth Judicial District as configured. File only through a
  portal the court's own site links.
- Justice courts are a different filing path: `nevada-justice-court-filing`.
- Shared filing steps: `nevada-court-filing`. Docket reading: `nevada-court-records`.

The hearing notice or an approval order is what allows a remote appearance. Read the department's current page before
using a video link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Esmeralda County

- Court: Fifth Judicial District Court, Esmeralda County.
- The Fifth Judicial District also covers Nye County. Each has its own clerk.
- Clerk: the county clerk, who is clerk of the district court. Read the counter, hours, phone, and
  email on the clerk's page the day you file.
- Court site: <https://www.nyecountynv.gov/295/District-Court>
- Esmeralda has its own clerk. The Fifth Judicial District also covers Nye County, where civil
  papers go to the counter or by mail (`nye-county-nv-filing`). Confirm which clerk accepts this paper.
- Justice courts are a different filing path: `nevada-justice-court-filing`.
- Shared filing steps: `nevada-court-filing`. Docket reading: `nevada-court-records`.

The hearing notice or an approval order is what allows a remote appearance. Read the department's current page before
using a video link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Eureka County

- Court: Seventh Judicial District Court, Eureka County.
- The Seventh Judicial District also covers Lincoln County and White Pine County. Each has its own
  clerk.
- Clerk: the county clerk, who is clerk of the district court. Read the counter, hours, phone, and
  email on the clerk's page the day you file.
- Court site: <https://lincolncountynv.org/departments/courts/seventh-judicial-district-court/>
- The sources checked on 2026-12-06 do not show a court-published e-filing mandate. Use the route
  the Eureka County Clerk's page states.
- Justice courts are a different filing path: `nevada-justice-court-filing`.
- Shared filing steps: `nevada-court-filing`. Docket reading: `nevada-court-records`.

The hearing notice or an approval order is what allows a remote appearance. Read the department's current page before
using a video link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Humboldt County

- Court: Sixth Judicial District Court, Humboldt County.
- The Sixth Judicial District sits in Humboldt County.
- Clerk: the county clerk, who is clerk of the district court. Read the counter, hours, phone, and
  email on the clerk's page the day you file.
- Court site: <http://sixthjudicialdistrict.com/>
- The sources checked on 2026-12-06 do not show a court-published e-filing mandate. Use the route
  the clerk's page states.
- Justice courts are a different filing path: `nevada-justice-court-filing`.
- Shared filing steps: `nevada-court-filing`. Docket reading: `nevada-court-records`.

The hearing notice or an approval order is what allows a remote appearance. Read the department's current page before
using a video link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Lander County

- Court: Eleventh Judicial District Court, Lander County.
- The Eleventh Judicial District also covers Mineral County and Pershing County. Each has its own
  clerk.
- Clerk: the county clerk, who is clerk of the district court. Read the counter, hours, phone, and
  email on the clerk's page the day you file.
- Court site: <https://www.eleventhjudicialdistrict.com/>
- Tybera's Nevada support page lists the Eleventh Judicial District, including Lander, as
  configured. File only through a portal the court's own site links.
- Justice courts are a different filing path: `nevada-justice-court-filing`.
- Shared filing steps: `nevada-court-filing`. Docket reading: `nevada-court-records`.

The hearing notice or an approval order is what allows a remote appearance. Read the department's current page before
using a video link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Lincoln County

- Court: Seventh Judicial District Court, Lincoln County.
- The Seventh Judicial District also covers Eureka County and White Pine County. Each has its own
  clerk.
- Clerk: the county clerk, who is clerk of the district court. Read the counter, hours, phone, and
  email on the clerk's page the day you file.
- Court site: <https://lincolncountynv.org/departments/courts/seventh-judicial-district-court/>
- The sources checked on 2026-12-06 do not show a court-published e-filing mandate. Use the route
  the Lincoln County Clerk's page states.
- Justice courts are a different filing path: `nevada-justice-court-filing`.
- Shared filing steps: `nevada-court-filing`. Docket reading: `nevada-court-records`.

The hearing notice or an approval order is what allows a remote appearance. Read the department's current page before
using a video link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Lyon County

- Court: Third Judicial District Court, Lyon County.
- The Third Judicial District sits in Lyon County.
- Clerk: the county clerk, who is clerk of the district court. Read the counter, hours, phone, and
  email on the clerk's page the day you file.
- Court site: <https://www.lyon-county.org/675/Third-Judicial-District-Court>
- The sources checked on 2026-12-06 do not show a court-published e-filing mandate. Use the route
  the clerk's page states.
- Justice courts are a different filing path: `nevada-justice-court-filing`.
- Shared filing steps: `nevada-court-filing`. Docket reading: `nevada-court-records`.

The hearing notice or an approval order is what allows a remote appearance. Read the department's current page before
using a video link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Mineral County

- Court: Eleventh Judicial District Court, Mineral County.
- The Eleventh Judicial District also covers Lander County and Pershing County. Each has its own
  clerk.
- Clerk: the county clerk, who is clerk of the district court. Read the counter, hours, phone, and
  email on the clerk's page the day you file.
- Court site: <https://www.eleventhjudicialdistrict.com/>
- Tybera's Nevada support page lists the Eleventh Judicial District, including Mineral, as
  configured. File only through a portal the court's own site links.
- Justice courts are a different filing path: `nevada-justice-court-filing`.
- Shared filing steps: `nevada-court-filing`. Docket reading: `nevada-court-records`.

The hearing notice or an approval order is what allows a remote appearance. Read the department's current page before
using a video link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Nye County

- Court: Fifth Judicial District Court, Nye County.
- The Fifth Judicial District also covers Esmeralda County. Each has its own clerk.
- Clerk: the county clerk, who is clerk of the district court. Read the counter, hours, phone, and
  email on the clerk's page the day you file.
- Court site: <https://www.nyecountynv.gov/295/District-Court>
- The clerk's filing FAQ directs civil papers to the counter or to mail. There is no e-filing
  account for that route. Follow `nye-county-nv-filing`.
- Justice courts are a different filing path: `nevada-justice-court-filing`.
- Filing steps: `nye-county-nv-filing`. Docket reading: `nevada-court-records`.

The hearing notice or an approval order is what allows a remote appearance. Read the department's current page before
using a video link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Pershing County

- Court: Eleventh Judicial District Court, Pershing County.
- The Eleventh Judicial District also covers Lander County and Mineral County. Each has its own clerk.
- Clerk: the county clerk, who is clerk of the district court. Read the counter, hours, phone, and
  email on the clerk's page the day you file.
- Court site: <https://www.eleventhjudicialdistrict.com/>
- Tybera's Nevada support page lists the Eleventh Judicial District, including Pershing, as
  configured. File only through a portal the court's own site links.
- Justice courts are a different filing path: `nevada-justice-court-filing`.
- Shared filing steps: `nevada-court-filing`. Docket reading: `nevada-court-records`.

The hearing notice or an approval order is what allows a remote appearance. Read the department's current page before
using a video link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Storey County

- Court: First Judicial District Court, Storey County.
- The First Judicial District also covers Carson City. Each has its own clerk.
- Clerk: the county clerk, who is clerk of the district court. Read the counter, hours, phone, and
  email on the clerk's page the day you file.
- Court site: <https://nvcourts.gov/find_a_court/district_courts>
- Storey has its own clerk. The First Judicial District also covers Carson City. The sources checked
  on 2026-12-06 do not show a court-published e-filing mandate. Use the route the Storey County Clerk's page states.
- Justice courts are a different filing path: `nevada-justice-court-filing`.
- Shared filing steps: `nevada-court-filing`. Docket reading: `nevada-court-records`.

The hearing notice or an approval order is what allows a remote appearance. Read the department's current page before
using a video link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Washoe County

- Court: Second Judicial District Court, Washoe County.
- The Second Judicial District sits in Washoe County.
- Clerk: the county clerk, who is clerk of the district court. Read the counter, hours, phone, and
  email on the clerk's page the day you file.
- Court site: <https://www.washoecourts.com/>
- eFlex at <https://wceflex.washoecourts.com>. Mandatory for criminal, civil, probate, juvenile, adult
  guardianship, and family cases. Follow `washoe-county-nv-efiling`.
- Justice courts are a different filing path: `nevada-justice-court-filing`.
- Filing steps: `washoe-county-nv-efiling`. Docket reading: `nevada-court-records`.

The hearing notice or an approval order is what allows a remote appearance. Read the department's current page before
using a video link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### White Pine County

- Court: Seventh Judicial District Court, White Pine County.
- The Seventh Judicial District also covers Eureka County and Lincoln County. Each has its own clerk.
- Clerk: the county clerk, who is clerk of the district court. Read the counter, hours, phone, and
  email on the clerk's page the day you file.
- Court site: <https://lincolncountynv.org/departments/courts/seventh-judicial-district-court/>
- The sources checked on 2026-12-06 do not show a court-published e-filing mandate. Use the route
  the White Pine County Clerk's page states.
- Justice courts are a different filing path: `nevada-justice-court-filing`.
- Shared filing steps: `nevada-court-filing`. Docket reading: `nevada-court-records`.

The hearing notice or an approval order is what allows a remote appearance. Read the department's current page before
using a video link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.
