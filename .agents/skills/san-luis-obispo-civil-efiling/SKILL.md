---
name: san-luis-obispo-civil-efiling
description: >-
  Prepare limited or unlimited civil filings in San Luis Obispo County Superior Court, California. Use to choose the
  electronic filing provider, obtain the correct motion date, handle service, and file the court copy in Navigator.
metadata:
  kind: court-filing
  jurisdiction: CA
  county: San Luis Obispo
  court: "Superior Court of California, County of San Luis Obispo, civil"
  efiling-system: california-efsp
  vendor: tyler
  efiling-mandatory: attorneys
  pleading-paper: numbered_rail_trial
---

# E-file in San Luis Obispo County civil court

## Confirm the case and motion calendar

- Counsel files electronically in limited and unlimited civil cases, subject to an applicable exception
  or court order. Self-represented parties are exempt. Select a current provider from the court's [Online Case Filing
  page][efile]. Use the clerk's migration instructions on that page if the provider cannot find an older case. [Local
  Rule 31.06][local]
- The clerk assigns ordinary civil motion dates upon filing. Reserve a date only for ex parte applications
  or motions under Code of Civil Procedure sections 128.5 or 128.7. Use the ex parte notice and filing cutoffs in the
  local rule when applicable. Once the clerk assigns a hearing, give the interested parties notice of the date, time,
  and location. File proof of service with that information at least five court days before the hearing. Check the
  operative notice and applicable service time with counsel. [Local Rules 7.05.1 and 7.12][local]
- Check the department's [tentative rulings page][tentatives] and any assigned judge's orders for
  appearance, courtesy-copy, or delivery instructions. Track compliance with a courtesy-copy request separately from the
  accepted filing. [Local Rule 7.11.1][local]

## Prepare the envelope

1. Match the court, location, docket number, and party against the current record. Choose the Civil filing
   code for the actual lead document, for example the provider's corresponding answer, specific motion, or
   proof-of-service entry. Read its description, verify the filing fee and lead versus supporting document assignment,
   and resolve any unclear code before submission. The court assigns responsibility for case type selection and
   identifier redaction to the filer. [Court filing instructions][efile]
2. Use final text-searchable PDFs with the required exhibits, bookmarks, signature, and redactions.
   Separate confidential or sealed material according to its applicable procedure and the court's orders. Check the
   schedule for the filing fee and the provider's screen for its own charge. If seeking or using a fee waiver, verify
   how it appears in the envelope before the lawyer reviews the fee total. [Cal. Rule of Court 2.256][format] · [Local
   Rules, Appendix I][local] · [Court filing instructions][efile]
3. The lawyer signs into the approved provider and submits. At the final review screen, show the case,
   filing codes, document list, confidentiality, payment and service. Keep the submission receipt, then verify the
   court's acceptance and the endorsed copy. Check the current court-day cutoff for the filing and use any earlier
   case-specific cutoff that applies. [Court filing instructions][efile]

## Serve and file the result in Navigator

Use electronic service when authorized, checking the recipients and service addresses first. Arrange the required
alternative for a party who must be served another way. Preserve the service confirmation and file proof, including the
hearing information when Local Rule 7.05.1 applies. File the endorsed PDF and link the Docket Entry through
`case-timeline`, process any notice email through `message-processing`, and record the assigned hearing and applicable
service Deadline through `deadline`. For a rejection, preserve the notice and return the corrected filing to the lawyer
without treating the submission receipt as acceptance. [Cal. Rule of Court 2.251][service] · [Local Rule 7.05.1][local]

[efile]: <https://www.slo.courts.ca.gov/online-services/online-case-filing>
[local]: <https://www.slo.courts.ca.gov/system/files/local-rules/local-rules-be-effective-july-1-2026_0.pdf>
[tentatives]: <https://www.slo.courts.ca.gov/online-services/tentative-rulings>
[format]: <https://courts.ca.gov/cms/rules/index/two/rule2_256>
[service]: <https://courts.ca.gov/cms/rules/index/two/rule2_251>
