---
name: kern-county-family-efiling
description: >-
  Prepare a filing in the Family Law Division of Kern County Superior Court, California. Use for an existing family
  case, including requests for order, responses and proof of service, and for filing a returned court copy in Navigator.
metadata:
  kind: court-filing
  jurisdiction: CA
  county: Kern
  court: "Superior Court of California, County of Kern, Family Law"
  efiling-system: california-efsp
  vendor: journal-technologies
  efiling-mandatory: unknown
  pleading-paper: numbered_rail_trial
---

# E-file in Kern County Family Law

## Choose the filing route

- Start from the court's [E-Filing page][efile] and select a provider from **View E-File Providers**.
  Kern Local Rule 1.10 requires electronic filing for represented family-law parties, subject to its exceptions. It
  exempts self-represented filers, attorneys representing minors in family matters, and attorneys in proceedings under
  the Domestic Violence Prevention Act or Elder Abuse and Dependent Adult Civil Protection Act, among others. The rule
  lists hard-copy exceptions, including appeal papers and sealed or proposed sealed documents. Check the specific
  document before uploading it. The court's portal directions distinguish domestic violence restraining orders from
  other family filings. [Kern Local Rule 1.10][rules] · [Court filing directions][efile]
- Confirm the case number, case division and title against the court record. Use the provider's Family Law
  filing code matching the lead document, such as Request for Order, Responsive Declaration to Request for Order, or the
  applicable Proof of Service. Confirm the code and any associated charge on review. If the exact event is unclear,
  verify it with the clerk before filing. Use FL-300 for a request for order and FL-320 for the response unless a
  specific Judicial Council form governs the request. [Cal. Rule of Court 5.92(a)][rfo] · [Forms][family]
- For an ordinary request for order or noticed family motion, the court assigns the hearing date when the
  papers are submitted. Read back the issued hearing information before serving it or recording it as an operative date.
  Use the separate family emergency procedure for ex parte relief. [Kern Local Rules 6.1.3, 6.4–6.5][rules]

## Prepare and submit

1. Use text-searchable PDFs and comply with the rules for bookmarks and exhibit divider pages. Place known
   division, hearing date and time below the document title for a hearing already set. Check the caption and redactions.
   Select the confidential security designation for documents the law requires to be confidential and follow the
   separate procedure for sealed papers. [Kern Local Rules 1.10(i)–(l), 6.1.2][rules]
2. Check the court and provider fees separately. When the court has granted a fee waiver, select the
   fee-waiver designation in the envelope. For a new request, use the court's fee-waiver packet and verify the
   provider's handling before approval. [Kern Local Rule 1.10(f)][rules] · [Court fee-waiver packet][packets]
3. The lawyer signs into the provider. Prepare the envelope to its review screen and show the lawyer the
   case, filing code, each PDF and attachment, security setting, service option, and fee. The lawyer authorizes the
   charge and submits. Save the submission receipt. For eligible filings the court distinguishes a receipt on a court
   day from one on a non-court day. Check the acceptance timestamp and any earlier cutoff that applies to the particular
   filing. [Kern Local Rule 1.10(d), (k)][rules]

## Serve and record the filed copy

- Have counsel confirm the method. Cal. Rule of Court 5.92(f) requires summons-style service in specified
  circumstances, including temporary emergency orders or an opposing party that has not appeared. Check its separate
  postjudgment service rule when applicable. For authorized electronic service, verify the service list and save the
  separate proof. File proof of service before the matter is called. [Cal. Rule of Court 5.92(f)][rfo] ·
  [Rule&nbsp;2.251][service] · [Kern Local Rule 6.5][rules]
- Read the court's filing confirmation and download the endorsed or conformed PDF. Use the Project's
  `case-timeline` skill to file and link the court copy and the `deadline` skill to queue the clerk's assigned hearing.
  Use `message-processing` for email receipts. If rejected, preserve the notice in Navigator, keep the filing Deadline
  open, and return the correction to the lawyer for submission.

[efile]: <https://www.kern.courts.ca.gov/online-services/e-file/e-filing>
[rules]: <https://www.kern.courts.ca.gov/system/files/general/local-rules-court-effective-7126.pdf>
[rfo]: <https://courts.ca.gov/cms/rules/index/five/rule5_92>
[family]: <https://www.kern.courts.ca.gov/divisions/family-law>
[packets]: <https://www.kern.courts.ca.gov/self-help/self-help-court-form-packets>
[service]: <https://courts.ca.gov/cms/rules/index/two/rule2_251>
