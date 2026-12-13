---
name: cowlitz-county-wa-district-filing
description: >
  File into an existing Cowlitz County District Court case through eFileWA. Use for a notice of appearance, discovery
  request, declaration, or proof of service, when preparing the PDF, routing service, or saving the accepted copy in
  Navigator.
metadata:
  kind: court-filing
  jurisdiction: WA
  county: Cowlitz
  court: Cowlitz County District Court
  efiling-system: efilewa
  vendor: tyler
  efiling-mandatory: attorneys
  pleading-paper: washington_limited
---

# File in Cowlitz County District Court

## Confirm and prepare

1. Match the citation, notice, or docket to **Cowlitz County District Court** and copy the case number. Confirm
   the link on the [court's site][court] and follow it to [eFileWA][portal]. Cowlitz County Superior Court has a
   separate filing process.
2. Under [Cowlitz LGR 30][rules], attorneys e-file starting September 1, 2026. Check the rule for exceptions,
   including criminal case initiation, items that cannot be scanned, required originals, and court waivers. Use the
   clerk-directed route for an exception. Verify the rule's prehearing deadline and any controlling order.
3. Produce a signed, legible letter-size PDF. [GR 14][format] requires a first-page top margin of at least three
   inches, with one-inch side and bottom margins, and at least one inch on all sides of later pages. Check the local
   rules or form for any special format for the particular paper. Review the final PDF for private material that must be
   redacted or submitted by a protected method.

## Prepare the envelope

1. The lawyer registers or signs in using their own account. Select **Cowlitz County District Court**, search the
   verified case number, confirm the caption, and use **Actions → File Into Case**.
2. Select the filing code applicable to each document. Examples include **Notice of Appearance**, **Request for
   Discovery**, **Declaration**, and **Affidavit / Declaration / Certificate Of Service**. Match the current menu and
   applicable rule or court instructions to the paper before uploading.
3. Use **eFile Only** when service is performed separately. When serving through eFileWA, add and verify every
   correct, eligible service contact, including the prosecuting authority where applicable. Filing alone does not serve
   anyone. Use the applicable service rule or case order for recipients outside approved electronic service.
4. Review the amount and select the applicable payment account, including when the screen requires it for a
   zero-fee filing. Keep payment entry and sign-in with the lawyer. Show the lawyer the exact case, PDFs, codes, fees,
   and service plan. Stop before **Submit** for the lawyer to review and file.

## Verify acceptance and service

Save the submission receipt, then check for clerk acceptance or rejection. Submission and acceptance are separate
statuses. Follow the clerk's directions on a rejection and bring any affected deadline to the lawyer. Verify the
file-stamped PDF matches the approved pages and the correct case. Upload it to the private Navigator Project with
`navigator site document upload --kind filing`. Use `case-timeline` to link the Docket Entry. Save separate delivery or
portal-service evidence and any filed proof of service. Complete the Deadline when the applicable step is evidenced. For
service by mail, use the [certified mail skill](../certified-mail/SKILL.md) to request the mailer's signature.

[court]: <https://www.co.cowlitz.wa.us/186/District-Court>
[portal]: <https://efilewa.tylertech.cloud/OfsEfsp/ui/landing>
[rules]: <https://www.courts.wa.gov/court_rules/pdf/LCR/08/DIS/LCR_Cowlitz_DIS.pdf#page=8>
[format]: <https://www.courts.wa.gov/court_rules/pdf/GR/GA_GR_14_00_00.pdf#page=1>
