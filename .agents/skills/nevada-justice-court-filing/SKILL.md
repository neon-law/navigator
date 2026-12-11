---
name: nevada-justice-court-filing
description: >
  Prepare a notice of appearance, discovery request, continuance, or remote-appearance request in Reno, Sparks, Incline
  Village–Crystal Bay, Wadsworth, and New River Township justice courts. Use for choosing a filing channel, serving the
  prosecuting authority or parties, and recording receipts and court dates in Navigator.
metadata:
  kind: filing-guide
---

# File in a Nevada justice court

## Select the right court

Match the township, case number, and hearing date to the citation or most recent court notice.

When the court is uncertain, check the [Nevada judicial map][court-map] and ask the clerk to confirm. A district court
uses its own filing portal, calendars, and appearance instructions. For East Fork and Tahoe, use
`douglas-county-nv-filing`.

- **Reno Justice Court.** [eFileNV][reno] for civil and criminal cases. Follow the local order linked by the court
  for registration and paper exceptions.
- **Sparks Justice Court.** [eFileNV][sparks] for civil cases. Confirm how the clerk receives the criminal paper.
- **Incline Village–Crystal Bay Justice Court.** Use the [court site][incline] to contact the appropriate division
  and confirm the filing channel.
- **Wadsworth Township Justice Court.** Use the [Judiciary's directory][wadsworth] to confirm counter, mail, or
  other clerk-approved delivery for that paper.
- **New River Township Justice Court.** Start at the [Churchill County court site][new-river]. Ask the clerk how
  to deliver the paper and receive a conformed copy.

An online payment link or case lookup does not establish filing access. If the clerk accepts paper, confirm the address,
hours, fee, copy count, and return route with the receiving office. When e-filing, use the court-linked portal, let the
lawyer register or sign in with the correct role, and select the exact court and **File Into Case**. Review case number,
filing code, lead PDF, attachments, fee and payment account, and actual service recipients.

## Prepare filing and service

- **Notice of appearance.** Use the court caption and confirmed case number. Include counsel's identification,
  bar number, signature, and service information. Use the court's current form or confirm any local requirements.
- **Criminal discovery.** Route the written request to the prosecuting authority for the case under
  [NRS 174.235 and 174.285][criminal]. Check the arraignment date and any case order for timing. Retain delivery
  evidence. File a copy with the court only when applicable instructions require it.
- **Continuance or remote appearance.** Use the case's court instructions and any current form. Identify the
  affected hearing, requested relief, reasons, and the other party's position if required. Serve the request through the
  required channel. Keep the original setting on the calendar until the court approves a change.
- **Service.** Confirm the recipients and applicable rules from the case. In civil cases see
  [JCRCP 5][civil] and the [electronic filing rules][electronic]. Check who is eligible for portal service and whether
  it was selected and completed. Arrange other authorized service separately. Preserve proof of the method and date.

## Hand off and record the result

Show the lawyer the final document, exact case, selected route, payment, and service plan. The lawyer enters account or
payment information and performs submission and service. Prepare email as a draft. Copy any paper filing packet for a
conformed return. Save the accepted or conformed document and service evidence in the private Navigator Project with
`navigator site document upload --kind filing` and use `case-timeline` to link the Docket Entry. Record operative dates
from the case notice or order with `deadline` and amend them when the court changes them.

[court-map]: <https://nvcourts.gov/aoc/statistics/nevada_judicial_map>
[reno]: <https://www.washoecounty.gov/rjc/efile/index.php>
[sparks]: <https://www.washoecounty.gov/sjc/civildepartment/EFiling.php>
[incline]: <https://www.washoecounty.gov/ijc/index.php>
[wadsworth]: <https://nvcourts.gov/find_a_court/justice_courts/wadsworth_township_justice_court>
[new-river]: <https://churchillcountynv.gov/158/Justice-Court>
[criminal]: <https://www.leg.state.nv.us/Division/Legal/LawLibrary/NRS/NRS-174.html>
[civil]: <https://www.leg.state.nv.us/courtrules/JCRCP.html>
[electronic]: <https://www.leg.state.nv.us/Division/Legal/Lawlibrary/CourtRules/NEFCR.html>
