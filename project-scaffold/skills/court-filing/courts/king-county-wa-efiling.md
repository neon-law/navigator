---
name: king-county-wa-efiling
description: >
  File in King County Superior Court, Washington: the county clerk, the filing route (Clerk's eFiling (KC Script)), and
  whether a remote appearance is allowed. Use when a King County superior-court paper is ready, a deadline depends on
  that court, or the lawyer asks where to file a King County matter.
metadata:
  kind: court-filing
  court-key: king_county_superior_court
  jurisdiction: WA
  county: King
  court: King County Superior Court
  efiling-system: king-county-script
  vendor: court
  efiling-mandatory: attorneys
  pleading-paper: washington_superior
---

# File in King County Superior Court

Sources, checked 2026-12-06: the Washington State Court Directory (updated 2026-11-04) and the Washington superior-court
e-filing survey in `washington-superior-court-efiling` (surveyed 2026-11-11). Follow the court when a page disagrees,
and update this skill.

## Where the paper goes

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

## Common motions

Checked 2026-12-21 against [LCR 7][lcr7], [LCR 40][lcr40], [LFLR 5 and 6][lflr], and the Clerk's [forms][forms]. Use the
[KC Script filing guide][existing-case] and confirm the case assignment area and assigned department.

- **Ordinary civil motion.** Use a counsel-reviewed, signed motion with the local Notice of Court Date. Add signed
  declarations or exhibits when needed. Submit the proposed order with the working copies under LCR 7(b)(4)–(5). Follow
  any separate rule that sets a different hearing schedule or filing procedure.
- **Family-law motion before a commissioner.** For relief without a specific mandatory form, the statewide
  forms include [FL All Family 181 and 182][wa-forms]. Select the correct calendar under LFLR 5 and reserve the hearing
  under LFLR 6. File the signed motion, supporting papers, and the correct local notice or order setting the hearing.
  Prepare the proposed order and Working Papers Submission List for the applicable procedure.
- **Contested civil trial continuance.** Counsel submits a signed written motion to the assigned judge or, if
  unassigned, the Chief Civil Department under LCR 40(e)(2). The court decides on the papers. Keep the existing date
  until the court grants the continuance, then check the signed order and the revised case schedule.

## Notices

- **Civil appearance.** A defendant or defense counsel signs a counsel-reviewed written notice and serves the person
  who signed the summons under [CR 4(a)(3)][cr4]. Verify the scope and the governing rule for a limited appearance.
- **Substitution.** For civil matters governed by [CR 71(d)][cr71], file and serve a counsel-reviewed notice with the
  effective date, contact and bar details, and both lawyers' signatures. Counsel appointed by the court needs a
  withdrawal order under CR 71(b).
- **Hearing notice.** Select the [Clerk's Notice of Court Date][forms] for the actual civil or family-law calendar.
  Serve the notice with the signed motion and required supporting papers. Check special calendars and case orders.

## Service and proof of service

For papers governed by [CR 5][cr5], serve the required parties through counsel where represented. Attorneys use KC
Script e-service under [LGR 30][lgr30]. Check exceptions for required personal service, unrepresented parties who have
not registered for e-service, and attorneys with a waiver.

For eligible family papers mailed or hand-delivered after the summons and petition, use [FL All Family 112][wa-forms]
(01/2022). The person who served signs the proof. For mailing, capture the actual mailing date and place, recipient and
address, document list, and signing date. Keep the mailing date separate from the signing date. FL All Family 112 has no
reviewed DocuSign placement map in this profile. Counsel verifies the signature, mailing-date, signing-date, and
case-specific fields on the exact revision. Keep any DocuSign request in draft for counsel to review.

File eligible papers and signed proof through KC Script. Check each document for **Filed** in **E-Filing Submissions**
and verify the filed document against the case docket. Keep the signed proof, available mailing receipt, and conformed
filed copy. Keep any correspondence in draft for the lawyer to send.

## Remote appearances

The hearing notice and the superior court's published calendar control. A district-court or juvenile link is a different
court. Use the court's [family-law hearing instructions][remote] for covered calendars. For other calendars, confirm the
assigned department's process for requesting permission and verify the court's authorization.

## Who decides

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

[lcr7]:
  <https://kingcounty.gov/en/dept/dja/courts-jails-legal-system/superior-court-local-rules/local-civil-rules/lcr-7/>
[lcr40]:
  <https://kingcounty.gov/en/dept/dja/courts-jails-legal-system/superior-court-local-rules/local-civil-rules/lcr-40>
[lflr]: <https://kingcounty.gov/en/dept/dja/courts-jails-legal-system/superior-court-local-rules/local-family-law-rules>
[lgr30]:
  <https://kingcounty.gov/en/dept/dja/courts-jails-legal-system/superior-court-local-rules/local-general-rules/lgr-30>
[forms]: <https://kingcounty.gov/en/dept/dja/courts-jails-legal-system/court-forms-document-filing/forms>
[existing-case]:
  <https://kingcounty.gov/en/dept/dja/courts-jails-legal-system/case-records/records-access/portal-instructions>
[cr4]: <https://www.courts.wa.gov/court_rules/pdf/CR/SUP_CR_04_00_00.pdf>
[cr5]: <https://www.courts.wa.gov/court_rules/pdf/CR/SUP_CR_05_00_00.pdf>
[cr71]: <https://www.courts.wa.gov/court_rules/pdf/CR/SUP_CR_71_00_00.pdf>
[wa-forms]: <https://www.courts.wa.gov/FORMS/index.cfm?fa=forms.static>
[remote]: <https://kingcounty.gov/courts/superior-court/family/virtual-hearings.aspx>
