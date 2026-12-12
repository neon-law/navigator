---
name: washington-court-filing
description: >
  Washington superior-court filing agent for all 39 counties: the clerk, the filing route, and whether a remote
  appearance is allowed. Use for any Washington superior-court paper, including a county that has no fuller procedure
  skill yet.
metadata:
  kind: filing-guide
---

# File in a Washington superior court

This is the Washington superior-court filing agent. It covers all 39 counties: where the paper goes, which clerk to ask,
and when a remote appearance is allowed. A county with its own procedure skill is named on the card. The system survey
remains `washington-superior-court-efiling`. Docket reading is `washington-court-records`.

Sources, checked 2026-12-06: the Washington State Court Directory, updated 2026-11-04,
<https://www.courts.wa.gov/court_dir/courtdirectory.pdf>, and the e-filing survey dated 2026-11-11. Whatcom's
remote-calendar note is from the clerk's page. Follow the court when a page disagrees.

## Registration

Use the county card and the [state court's filing directory][wa-efile] to find the clerk's designated portal. The
attorney registers on that portal under `efiling-systems`, completes any local training or test filing, and confirms
activation. Read the clerk's instructions for approval times, fees and payment, and [GR 30][wa-gr30] and the local rule
for requirements and permitted paper filings.

[wa-efile]: <https://info.courts.wa.gov/support/solutions/articles/72000578216-electronic-filing-of-court-documents>
[wa-gr30]: <https://www.courts.wa.gov/court_rules/pdf/GR/GA_GR_30_00_00.pdf>

## Steps

Settle the venue county on the caption. Benton and Franklin share a bench and use different clerks and portals.

Preflight the PDF: final text, a signature, and one document type per file. Read the clerk's current list of papers that
stay on paper. Wills, sealed cases, and exhibits are common exclusions, and the clerk's list controls.

A client's or witness's declaration may be signed electronically, including through DocuSign: GR 30(d)(2)(A) (amended
effective 2026-09-01) lets attorneys and nonattorneys "use an electronic signature to sign electronic documents, signed
under penalty of perjury", and GR 30(a)(4) counts an "electronic sound, symbol, or process" adopted with intent to sign;
GR 13(a) allows a declaration signed "in accordance with GR 30". The signature block carries the declarant's printed
name and, if available, a mailing address, email, and phone (GR 30(d)(2)(A)). The declaration carries the GR 13
statement — penalty of perjury under the laws of the State of Washington, with the date and place of signing — so the
envelope gives the signer a date field as well as a signature field. A local rule can add to this; the county card
records what that county's rule says. File the completed PDF; the Certificate of Completion stays in the matter and is
filed only if the signature is challenged.

Where the card says the portal does not serve the parties, serve under CR 5. Where it says the portal can e-serve,
confirm each required party on the service list and serve anyone the list omits.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

A submission receipt is not a filed stamp. Save the accepted, stamped copy, then record the deadline the filing
satisfied.

File the stamped copy from the matter repository:

```bash
navigator site document upload --host <host> --project <code> --kind filing --folder "Docket Filings" \
  --slug "YYYY.MM.DD_<name>.pdf" --file <stamped.pdf>
```

Complete or move the Deadline the filing satisfied with `navigator project deadline complete`. Record a date the order
or notice actually sets with the `deadline` skill.

Remote appearances are county and calendar specific. The card states the limit. A district-court or juvenile link is a
different court.

## County cards

### Adams County

- Court: Adams County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 210 W Broadway Ave, Ritzville, WA 99169-1860.
- Directory website: <http://www.co.adams.wa.us/departments/superior_court/superior_court_clerk.php>
- Filing route: eFileWA. The survey does not say attorneys must use it.
- Portal: <https://efilewa.tylertech.cloud/OfsEfsp/ui/landing>
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Asotin County

- Court: Asotin County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: County Courthouse, 135 2nd St, Asotin, WA 99402.
- Directory website: <https://www.co.asotin.wa.us/170/County-Clerk>
- Filing route: none published (joint local rule with Garfield). File on paper with the clerk.
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Benton County

- Court: Benton County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 620 Market St, Benton County, WA 99350; Benton County Justice Center, 7122 W Okanogan Pl,
  Ste A210, Kennewick, WA 99336-2359.
- Directory website: <https://www.co.benton.wa.us/pview.aspx?id=703&catid=47>
- Filing route: TrueFiling, optional. Paper, mail, and the counter remain open. A Franklin County
  case uses eFileWA.
- Portal: <https://tf3.truefiling.com/>
- Full filing steps: `benton-county-wa-efiling`.

Ex parte is in person. The court's ex parte page says no WebEx. For every other hearing, follow the hearing notice and
the superior court's calendar.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Chelan County

- Court: Chelan County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 350 Orondo Ave, Wenatchee, WA 98801-2876.
- Directory website: <http://www.co.chelan.wa.us/clerk>
- Filing route: TrueFiling, optional. The survey does not say the portal serves parties.
- Portal: <https://tf3.truefiling.com/>
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Clallam County

- Court: Clallam County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 223 E 4th St, Ste 9, Port Angeles, WA 98362-3015.
- Directory website: <https://www.ClallamCountyWA.gov>
- Filing route: eFileWA. The survey says use is not required.
- Portal: <https://efilewa.tylertech.cloud/OfsEfsp/ui/landing>
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Clark County

- Court: Clark County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 1200 Franklin St, Vancouver, WA 98666-5000.
- Directory website: <https://www.clark.wa.gov/courts/clerk>
- Filing route: Serv-U, optional. Registration is a form to the clerk and takes weeks. Follow the
  Clark skill.
- Portal: <https://efile-sc.clark.wa.gov/>
- Full filing steps: `clark-county-wa-efiling`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Columbia County

- Court: Columbia County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 341 E Main St, Ste 2, Dayton, WA 99328-1361.
- Directory website: <https://www.columbiaco.com/index.aspx?nid=76>
- Filing route: unconfirmed. The 2026-11-11 survey found no confirmed portal. Ask the clerk which
  counter takes the paper.
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Cowlitz County

- Court: Cowlitz County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 312 SW 1st Ave, Rm 233, Kelso, WA 98626-1724.
- Directory website: <https://www.co.cowlitz.wa.us/clerk/>
- Filing route: no superior-court portal found. File on paper with the superior-court clerk.
  District court is a different skill.
- District court filings follow `cowlitz-county-wa-district-filing`.
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Douglas County

- Court: Douglas County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 203 S Rainier, Waterville, WA 98858-0516.
- Directory website: <https://www.douglascountywa.net/266/Clerk-of-Superior-Court>
- Filing route: TrueFiling. The survey does not say whether attorneys must use it.
- Portal: <https://tf3.truefiling.com/>
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Ferry County

- Court: Ferry County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 350 E Delaware Ave, Ste 4, Republic, WA 99166-9747.
- Clerk page: the Court Directory's website line for this clerk is a Stevens County host. Confirm
  the Ferry County clerk's page in the directory before filing.
- Filing route: no portal found. File on paper with the clerk.
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Franklin County

- Court: Franklin County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 1016 N 4th Ave, Ste 306, Pasco, WA 99301-3706.
- Directory website: <https://www.co.franklin.wa.us/clerk/>
- Filing route: eFileWA. Benton and Franklin share a bench and have separate clerks. A Franklin
  venue uses eFileWA.
- Portal: <https://efilewa.tylertech.cloud/OfsEfsp/ui/landing>
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Garfield County

- Court: Garfield County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 789 Main St, Pomeroy, WA 99347.
- Clerk page: the clerk block lists no separate website. Start at the superior court page in the
  Court Directory and confirm the filing counter.
- Filing route: none published (joint local rule with Asotin). File on paper with the clerk.
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Grant County

- Court: Grant County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: Law & Justice Building, 35 C St NW Rm 218, Ephrata, WA 98823-1685.
- Directory website: <https://www.grantcountywa.gov/302/Clerk>
- Filing route: Laserfiche portal. The survey says fees are confirmed by phone with the clerk. Read
  the fee on the clerk's page.
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Grays Harbor County

- Court: Grays Harbor County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 102 W Broadway Ave, Rm 203, Montesano, WA 98563-3621.
- Directory website: <http://www.co.grays-harbor.wa.us/government/clerk/index.php>
- Filing route: eFileWA. Mandatory for attorneys from 2026-09-01, per the survey.
- Portal: <https://efilewa.tylertech.cloud/OfsEfsp/ui/landing>
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Island County

- Court: Island County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 101 NE 6th St, Fl 1, Coupeville, WA 98239.
- Directory website: <https://www.islandcountywa.gov/Clerk/Pages/Home.aspx>
- Filing route: email a PDF. The survey says this route is optional and does not serve parties.
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Jefferson County

- Court: Jefferson County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 1820 Jefferson St, Port Townsend, WA 98368-6951.
- Directory website: <http://www.co.jefferson.wa.us/161/Clerk>
- Filing route: LiquidFiles upload. Optional under the court's local rule, per the survey.
  Registration is a request to the clerk.
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### King County

- Court: King County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 516 3rd Ave, Rm E609, Seattle, WA 98104-2363.
- Directory website: <https://www.kingcounty.gov/courts/clerk.aspx>
- Filing route: Clerk's eFiling (KC Script). Attorneys must e-file and e-serve unless King County
  LGR 30 provides otherwise.
- Portal:
  <https://kingcounty.gov/en/dept/dja/courts-jails-legal-system/court-forms-document-filing/filing/e-filing>
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Kitsap County

- Court: Kitsap County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 614 Division St, MS 34, Port Orchard, WA 98366-4692.
- Directory website: <https://www.kitsapgov.com/clerk/Pages/default.aspx>
- Filing route: eFileWA. Whether attorneys must use it was unconfirmed in the survey.
- Portal: <https://efilewa.tylertech.cloud/OfsEfsp/ui/landing>
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Kittitas County

- Court: Kittitas County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 205 W 5th Ave, Ste 210, Ellensburg, WA 98926-2887.
- Directory website: <https://www.co.kittitas.wa.us/clerk/>
- Filing route: county registration portal. The survey says use is not required.
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Klickitat County

- Court: Klickitat County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 205 S Columbus Ave, Rm 204, Goldendale, WA 98620-9279.
- Directory website: <http://klickitatcounty.org/186/County-Clerk>
- Filing route: TrueFiling. The survey treats use as likely optional.
- Portal: <https://tf3.truefiling.com/>
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Lewis County

- Court: Lewis County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: Law and Justice Center, 345 W Main St, Chehalis, WA 98532-4802.
- Directory website: <http://lewiscountywa.gov/clerk>
- Filing route: eFileWA. The survey does not say attorneys must use it.
- Portal: <https://efilewa.tylertech.cloud/OfsEfsp/ui/landing>
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Lincoln County

- Court: Lincoln County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 450 Logan St, Davenport, WA 99122.
- Directory website: <https://www.co.lincoln.wa.us/clerk/>
- Filing route: clerk web form. Optional. The survey says approval takes about a day, and the form
  does not serve parties.
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Mason County

- Court: Mason County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 419 N 4th St, Fl 2, Shelton, WA 98584-3419.
- Directory website: <https://masoncountywa.gov/clerk/>
- Filing route: unconfirmed. The 2026-11-11 survey found no confirmed portal. Ask the clerk which
  counter takes the paper.
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Okanogan County

- Court: Okanogan County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 149 3rd Ave N, Okanogan, WA 98840.
- Directory website: <https://www.okanogancounty.org/Clerk/>
- Filing route: eFileWA. The survey does not say attorneys must use it.
- Portal: <https://efilewa.tylertech.cloud/OfsEfsp/ui/landing>
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Pacific County

- Court: Pacific County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 300 Memorial Drive, Pacific County, WA 98586.
- Directory website: <https://www.co.pacific.wa.us/courts/clerk>
- Filing route: eFileWA. The survey does not say attorneys must use it.
- Portal: <https://efilewa.tylertech.cloud/OfsEfsp/ui/landing>
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Pend Oreille County

- Court: Pend Oreille County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 229 S Garden Ave, Newport, WA 99156.
- Directory website: <http://pendoreilleco.org/your-government/county-clerk/>
- Filing route: Box upload. The survey says a free Box account is the route, and the upload does not
  serve parties.
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Pierce County

- Court: Pierce County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 930 Tacoma Ave S, Rm 110, Tacoma, WA 98402-2177.
- Directory website: <http://www.co.pierce.wa.us/index.aspx?nid=95>
- Filing route: LINX. Mandatory for attorneys, with mandatory e-service. Registration is a form and
  takes two to three business days.
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### San Juan County

- Court: San Juan County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 350 Court St, #7, Friday Harbor, WA 98250-7901.
- Directory website: <http://www.sanjuanco.com/184/County-Clerk>
- Filing route: eFileWA. The clerk's page says filers must use it, per the survey.
- Portal: <https://efilewa.tylertech.cloud/OfsEfsp/ui/landing>
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Skagit County

- Court: Skagit County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 205 W Kincaid St, Rm 103, Mount Vernon, WA 98273-4225.
- Directory website: <http://www.skagitcounty.net/Departments/Clerk/main.htm>
- Filing route: Granicus eSubmission. The survey does not say attorneys must use it, and the portal
  does not serve parties.
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Skamania County

- Court: Skamania County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 240 Vancouver Ave, Stevenson, WA 98648-6447.
- Directory website: <https://www.skamaniacounty.org/departments-offices/county-clerk>
- Filing route: TrueFiling (unconfirmed). Confirm the portal on the clerk's page before relying on
  it.
- Portal: <https://tf3.truefiling.com/>
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Snohomish County

- Court: Snohomish County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 3000 Rockefeller Ave, Mission Bldg, Fl 2, MS 605, Everett, WA 98201-4046.
- Directory website: <http://www.snohomishcountywa.gov/177/Superior-Court-Clerk>
- Filing route: eFileWA. Mandatory for attorneys under SCLGR 30. The survey says the portal can
  e-serve.
- Portal: <https://efilewa.tylertech.cloud/OfsEfsp/ui/landing>
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Spokane County

- Court: Spokane County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 1116 W Broadway Ave, Rm 300, Spokane, WA 99260-0090.
- Directory website: <http://www.spokanecounty.org/172/County-Clerk>
- Filing route: TrueFiling, optional. The survey says the court charges no bundle fee. E-service is
  a per-case registration.
- Portal: <https://tf3.truefiling.com/>
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Stevens County

- Court: Stevens County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 215 S Oak St, Rm 206, Colville, WA 99114-2862.
- Directory website: <https://stevenscountywa.municipalcms.com/pview.aspx?id=20838&catid=25>
- Filing route: eFileWA (unconfirmed). A mandate dated 2027-01-01 was unconfirmed in the survey.
  Confirm before relying on it.
- Portal: <https://efilewa.tylertech.cloud/OfsEfsp/ui/landing>
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Thurston County

- Court: Thurston County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 2000 Lakeridge Drive SW, Bldg 2, Olympia, WA 98502-6001.
- Directory website: <https://www.co.thurston.wa.us/clerk/>
- Filing route: clerk's own portal. Whether attorneys must use it was unconfirmed in the survey.
- Portal: <https://clerkefile.co.thurston.wa.us/>
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Wahkiakum County

- Court: Wahkiakum County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 64 Main St, Cathlamet, WA 98612.
- Directory website: <https://www.co.wahkiakum.wa.us/312/Superior-Court-Clerks-Office>
- Filing route: unconfirmed. The 2026-11-11 survey found no confirmed portal. Ask the clerk which
  counter takes the paper.
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Walla Walla County

- Court: Walla Walla County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 315 W Main St, Walla Walla, WA 99362-2864.
- Directory website: <https://www.co.walla-walla.wa.us/government/clerk/index.php>
- Filing route: unconfirmed. The 2026-11-11 survey found no confirmed portal. Ask the clerk which
  counter takes the paper.
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Whatcom County

- Court: Whatcom County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 311 Grand Ave, Ste 301, Bellingham, WA 98225-4038.
- Directory website: <http://www.co.whatcom.wa.us/1944/Superior-Court-Clerk>
- Filing route: e-filing for civil and probate since 2024-04-22. Other case types stay on paper: in
  person, mail, or courier. The vendor was unconfirmed in the survey.
- Shared filing steps: `washington-court-filing`.

A Friday civil motion calendar or the eviction calendar is remote only with permission. The moving party asks the
judicial assistant when the hearing is confirmed. Any other party asks by 3:00 p.m. on Thursday. The clerk's page says
permission is not granted in every case.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Whitman County

- Court: Whitman County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 400 N Main St Ste 235, Colfax, WA 99111-2031.
- Directory website: <http://www.whitmancounty.org/214/Clerk>
- Filing route: eFileWA. The survey does not say attorneys must use it.
- Portal: <https://efilewa.tylertech.cloud/OfsEfsp/ui/landing>
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Yakima County

- Court: Yakima County Superior Court.
- Clerk: the county clerk. Confirm the current name on the clerk's page.
  Read the current counter, hours, phone, and email on the clerk's page the day you file.
- Office: 128 N 2nd St, Rm 323, Yakima, WA 98901-2639.
- Directory website: <https://www.yakimacounty.us/154/Clerk-of-Superior-Court>
- Filing route: eFileWA. The survey says registration includes Tyler training.
- Portal: <https://efilewa.tylertech.cloud/OfsEfsp/ui/landing>
- Shared filing steps: `washington-court-filing`.

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Confirm with the department before treating a hearing as remote.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.
