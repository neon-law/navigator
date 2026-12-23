---
name: los-angeles-superior-efiling
description: >
  Files into an existing unlimited civil case in the Superior Court of California, County of Los Angeles (case numbers
  like `25STCVNNNNN`): motions, oppositions, replies, notices, discovery motions, declarations, proposed orders, and
  proofs of service, through a court-approved EFSP. Covers what may not be e-filed, the General Order's PDF and bookmark
  rules, fees, the attorney-in-the-loop browser run that stops at the EFSP's summary, electronic service and its proof,
  the midnight rule, printed courtesy copies, reserving hearing dates in the Court Reservation System, and filing the
  stamped copy back into Navigator. Use whenever a Los Angeles Superior Court civil document is ready to file, a
  deadline depends on that court's docket, or the lawyer asks "where do I file this" for a Los Angeles matter.
metadata:
  kind: court-filing
  court-key: los_angeles_superior_court
  jurisdiction: CA
  county: Los Angeles
  court: "Superior Court of California, County of Los Angeles, unlimited civil"
  efiling-system: california-efsp
  vendor: tyler
  efiling-mandatory: attorneys
  pleading-paper: numbered_rail_trial
---

# File into a Los Angeles Superior Court unlimited civil case

Sources checked on 2026-11-11 include the [First Amended General Order][general-order] (2019-GEN-014-00), the court's
[Civil Efiling FAQ][faq] (rev. 2024-05-24), the [fee schedule][fees] (effective 2026-05-06), and California Rules of
Court [2.251][r2251], [2.257][r2257], and [3.1110][r31110].

The [court's case number matrix][case-numbers], [civil e-filing resource page][efiling], [Local Rules chapter 3][lasc3]
(effective 2026-07-01), and [Code of Civil Procedure section 1010.6][ccp10106] were checked on 2026-12-23.

## 1. Settle where it goes

- **Court.** Superior Court of California, County of Los Angeles, Civil Division. In `YYSTCVNNNNN`, `YY` is the year,
  `ST` is the courthouse code, and `CV` identifies unlimited civil. See the [case number matrix][case-numbers] for the
  courthouse and confirm the current assignment in the case summary (§8).
- **Mandatory?**: **Yes.** Represented parties must e-file in unlimited civil since 2019-01-02 (General Order preamble
  and ¶2(b); CRC 2.253(b); Local Rule 3.4(a); FAQ 3). Exemption is by court order on forms EFS-007/EFS-008 (FAQ 3).
- **Route**: An **approved EFSP**. The court accepts no direct e-filing and no fax filing (FAQ 7-10). Any listed EFSP
  may be used and changed at any time (FAQ 11, 13).
- **EFSP list.** Open **Approved Electronic Filing Service Providers** on the [court's e-filing page][efiling] to view
  the current civil directory. Check the provider's electronic service and payment options (FAQ 16, 57).
- **Account**: The signing lawyer's own EFSP account. Which EFSP the Firm uses is a Firm fact: read it from the Firm's
  own skill, or ask the lawyer. The agent never signs in or handles the password.
- **Complex cases**: A separate general order and document-name list apply (FAQ 72). Not covered here.

## 2. What is not e-filed

General Order ¶4; FAQ 6, 27. These go to the Civil Clerk's Office of the assigned courthouse, 8:30-4:30, or by mail:

- Peremptory challenges (CCP 170.6) and challenges for cause (CCP 170.3).
- Bonds and undertakings.
- Trial and evidentiary-hearing exhibits.
- An ex parte application filed with a new complaint.
- Documents lodged conditionally under seal. The motion to seal *is* e-filed, and a conformed copy goes with the
  lodged documents to the courtroom (FAQ 51).
- Papers attached to a Notice of Lodgment are lodged in paper; the Notice of Lodgment itself is e-filed (¶4(b)).

## 3. Check the document before the envelope

- Final: no brackets, placeholders, or draft marks. Formatted to [CRC 2.100 et
  seq.](https://courts.ca.gov/cms/rules/index.cfm?title=two) (General Order ¶2(a)); FAQ 53 lists non-compliance as a
  rejection ground.
- First page, below the case number: hearing date, time, department, and judge, if known (CRC 3.1110(b)). Pages
  numbered consecutively (3.1110(c)).
- **Text-searchable PDF**, not password-protected (General Order ¶6(a); FAQ 64). Scans at 300 DPI (FAQ 62).
- **Bookmarks** for the table of contents and for every declaration, exhibit, deposition or transcript excerpt, proof
  of service, and points and authorities, each linked to its first page and titled to identify it (General Order
  ¶6(b)-(d); CRC 3.1110(f)(4)). Unbookmarked filings are rejected (FAQ 53).
- **One PDF per document.** Motion, declaration, proposed order, and proof of service are separate PDFs in one envelope
  (¶6(f)-(g); FAQ 41). A proposed order on pleading paper also needs a `.doc`/`.docx` copy (FAQ 42, 45).
- Redact under CRC 1.201: minors' initials, last four of an SSN, birth year only (¶6(j)).
- Signatures (General Order ¶11; CRC 2.257). A document not under penalty of perjury is deemed signed by the e-filer
  (2.257(c)). A declaration needs the declarant's qualifying e-signature or a wet-signed original the filer keeps and
  produces within five days of a demand (2.257(b)). CRC 2.256 is the filer's responsibilities rule, not signatures.
- **Fees** (2026 schedule): motion or other paper requiring a hearing, including a discovery motion or noticed ex parte,
  $60 (GC 70617(a)); summary judgment or adjudication $500; continuance of a hearing $20; stipulation and order $20;
  amended notice of motion and case management statement no fee. A party's **first paper** (answer or other first
  appearance, unlimited) is $435 (GC 70612). EFSP charges are extra and vary (FAQ 14). Fees are assessed by the **Filing
  Document Name**, so pick the exact one from the [Civil Document Name
  List](https://www.lacourt.org/division/efiling/pdf/CivilDocumentNameList.pdf), or a generic "Motion (name extension)"
  with the title typed in (FAQ 25-26).

## 4. Drive the EFSP, attorney in the loop

Use the lawyer's Chrome through Claude in Chrome, in a new tab. Follow the matter repository's `browser-handoff` skill
if it has one.

1. Open the Firm's EFSP. On a sign-in page, hand the tab to the lawyer and wait. Never type a password, a code, or
   payment details, and never solve a CAPTCHA.
2. Start a filing into an **existing case**: court Los Angeles, case type unlimited civil, the **courthouse location**
   the case is assigned to (a wrong location is rejected, FAQ 35), then the case number. Confirm the caption.
3. Add each PDF with its Filing Document Name. Mark the motion as **Lead Document** (FAQ 28). Copy each PDF into the
   session scratchpad first and check its sha256 against the Navigator copy.
4. Filing party and attorney must match the document's caption and signature block (FAQ 53). Payment statement:
   standard fees unless a fee waiver or GC 6103 applies.
5. Service: choose the EFSP's file-and-serve option only if §5 says electronic service is right, and tick the service
   contacts from the last proof of service in the matter. Do not add or remove a contact without asking.
6. Go to the review or summary screen. Screenshot it and show the lawyer: case number, location, each document name and
   page count, lead document, service list, fees.
7. **Stop there.** The lawyer clicks **Submit** and any **Pay** personally. An envelope cannot be cancelled once
   submitted (FAQ 55). The agent never touches account, payment, or contact settings. Saving a draft is allowed.

## 5. Service

- **Service is separate from filing.** Serve through the EFSP or directly
  (CRC 2.251(f)(1); FAQ 57).
- **Recipients.** Under [CCP 1010.6(b)(2)–(3)][ccp10106], represented parties who have appeared must accept electronic
  service of eligible papers. Confirm counsel's electronic service address before first use. An unrepresented party must
  expressly consent under subdivision (c) before receiving electronic service. Check for a filed consent notice or
  opt-in with the court or EFSP. Check whether a statute, rule, or case order requires another method.
- **Service date and extension.** Subdivisions (a)(3)(A) and (a)(4) govern completion and the deemed service date.
  Service on a noncourt day takes the next court day's date. Subject to specific exceptions, (a)(3)(B)–(C) adds two
  court days to a statutory or rule-based notice period or deadline to act or respond after electronic service. The
  extension excludes notices of intention to seek a new trial or to vacate judgment under section 663a, and notices of
  appeal.
- **Proof of service**: e-service is proved under CCP 1013b (CRC 2.251(j)(1)), and the proof must be e-filed (FAQ 46).
  Proof of e-service of moving papers is due at least five court days before the hearing (CRC 2.251(j)(2)).

## 6. After filing

The court aims to accept or reject within two business days; a document is filed only when the court stamps it (FAQ 18
and 21). A rejection notice states the reason: correct and resubmit, and keep the deadline open (FAQ 23). The stamp sits
in the upper right of page 1; a proposed order comes back with a "Received" ribbon, and a signed order follows through
the EFSP or by mail (FAQ 32, 43-44). From the matter repository:

```bash
navigator mail save <gmail-url-of-the-EFSP-acceptance-email>
navigator project efiling record "mail/<YYYY.MM.DD_subject>.eml" \
  --efsp <efsp-name> --court "Superior Court of California, County of Los Angeles" \
  --case-number 25STCVNNNNN --filed-on <YYYY-MM-DD> --host <host>
navigator site document upload --host <host> --project <code> --kind filing --folder "Docket Filings" \
  --slug "YYYY.MM.DD_<name>.pdf" --file <stamped.pdf>
```

Whether `efiling record` can parse this EFSP's acceptance email is unconfirmed; if it refuses, keep the `.eml`, say so,
and do not invent flags. A Journal Technologies "Filing Confirmation" or "Filing Notification" names only the
transaction: read the outcome in the portal's filing list. Pass `--portal-transaction <id>` to check the displayed
identifier against the notice, then pass `--portal-status accepted --accepted-on <YYYY-MM-DD>` or `--portal-status
rejected --reason "<the clerk's reason, word for word>"`, and one `--portal-served "<party>"` or `--portal-not-served
"<party>"` per party the portal lists. A rejection creates no Docket Entry and lists the case's other waiting or
accepted transactions; check each before relying on it. Then complete or move the Deadline the filing satisfied with
`navigator project deadline complete`. File the EFSP receipt as the `clark-county-nv-efiling` skill does. Archive the
EFSP emails (remove `INBOX`) only after the stamped copy is filed; never archive a rejection until it is resubmitted.

## 7. Timing

- **Midnight rule.** [CCP 1010.6(e)(3)][ccp10106], [CRC 2.253(b)(6)][r2253], and [Local Rule 3.4(g)][lasc3] govern.
  If accepted, a filing the court receives electronically before midnight on a court day takes that day's filing date. A
  filing received on a noncourt day takes the next court day's date. Check the acceptance confirmation for the official
  filing date. File by any specified cutoff on the due date (Local Rule 3.4(g)).
- **Ex parte**: application e-filed by 10:00 a.m. the court day before the hearing; opposition by 8:30 a.m. on the
  hearing day, with a printed courtesy copy that day (General Order ¶8; FAQ 48). The applicant must appear (FAQ 49).
- A failed transmission not the filer's fault can be fixed by motion to deem it timely (General Order ¶7(a)(ii)).

## 8. Read the docket, courtesy copies, and deadlines

- **Case summary and document images**. Enter the number in [Civil Case Access][access] and choose **Search**. On the
  summary, choose **Click here to access document images for this case**. The [login][images] opens in a new tab. Hand
  the tab to the lawyer. The lawyer can sign in or continue as a guest, select the docket entries, pay, and download
  each PDF.
- **Purchases**. Purchased documents remain available for 30 days after the receipt date; after 30 days they must be
  re-purchased ([Guest Information][guest]). A guest retrieves past purchases with the receipt number and the last four
  digits of the credit card used. Download each PDF when the purchase completes.
- **File the record**. Save the PDFs under the Project's private `documents/` directory. From the checkout, run
  `navigator project sync`.
- **Hearing dates**: motions are not scheduled by e-filing. Reserve a date in the **Court Reservation System**,
  [portal-lasc.journaltech.com/public-portal](https://portal-lasc.journaltech.com/public-portal/) (FAQ 37), or call the
  department if it does not use CRS. **E-file the motion within three business days** of reserving or the reservation is
  cancelled and the motion rejected (FAQ 38). Rescheduling is allowed until 10 days before the hearing, for $20 (FAQ
  39-40). Some departments require an Informal Discovery Conference before a motion to compel; the reservation is a
  lawyer action, not the agent's.
- **Printed courtesy copies**, with proof of electronic submission, are required regardless of timing for: pleadings and
  motions of 26 pages or more, anything with points and authorities, demurrers, anti-SLAPP filings, summary judgment
  motions, motions to compel further discovery, and anything a standing order requires (General Order ¶9(b); FAQ 60). A
  filing within two days of the hearing needs a courtesy copy in the courtroom by 4:30 p.m. that day, or 10:00 a.m. the
  next business day if e-filed after 4:30 (¶9(a)). Read the department's [Courtroom
  Information](https://www.lacourt.org/courtroominformation/ui/search.aspx?ons=xcivil) page too.

Record every hearing, CRS filing deadline, and opposition or reply date as a Navigator Deadline, citing its source:

```bash
navigator project deadline create --project <code> --host <host> --title "<what is due>" \
  --due-at <RFC 3339 with offset> --authority-kind court_order --authority "<order, notice, or rule>" \
  --calendar-role firm --category court --source lawyer --ics notes/<YYYY.MM.DD>_<slug>.ics
```

Hearings take `--calendar-role hearing --category hearing`.

## Common motions

Use the approved civil EFSP (§4) and verify each paper's accepted conformed copy (§6). Check the assigned department for
reservation and courtesy-copy requirements. Authorities in this catalog checked December 17, 2026.

- **Continue a civil trial.** Under [rule 3.1332][crc31332], counsel files a noticed motion or ex parte application
  supported by declarations showing good cause, even when the parties stipulate. Serve the appearing parties through
  their counsel where represented and retain proof. Verify the continued date from the court's order.
- **Change civil counsel.** For a consent substitution, use the California filing skill's
  [MC-050 workflow][ca-substitution]. For withdrawal by order, moving counsel prepares MC-051, MC-052, and MC-053 under
  [rule 3.1362][crc31362]. Serve the client and all parties that have appeared. Check the rule's address and service
  requirements before filing. A conformed motion shows acceptance. Verify withdrawal from the signed order.

## Notices

- **Civil remote appearance.** Under [rule 3.672][crc3672], use the court's approved notice process or
  [RA-010][ra010] (01/2022) when that form applies. Counsel notifies each person entitled to notice and files the
  declaration of notice or a separate proof. For a trial or evidentiary hearing, check the opposition process before
  relying on the remote setting.

## Service and proof of service

For electronic delivery under [rule 2.251][r2251], compare the EFSP's service confirmation with each required recipient.
The person who performed service can sign [POS-050][pos050] (02/2017), naming the documents, date, and addresses served.
For mailing a substitution of attorney under MC-050, follow its page-two proof workflow. No reviewed DocuSign field map
covers POS-050 here. Use the signed proof workflow ("File a signed proof of service by mail" in the
`efile-and-serve-sync` skill) for mailing. Keep the actual mailing date and signing date separate, retain the mailing
receipt if available, and verify the accepted proof.

Use the Gmail MCP connector for Gmail search, reads, attachments, labels, archive, and drafts. Leave composed mail
unsent for the lawyer.

[ca-substitution]: <california-court-filing.md#substitute-counsel-with-mc-050>
[crc31332]: <https://courts.ca.gov/cms/rules/index/three/rule3_1332>
[crc31362]: <https://courts.ca.gov/cms/rules/index/three/rule3_1362>
[crc3672]: <https://courts.ca.gov/cms/rules/index/three/rule3_672>
[ra010]: <https://selfhelp.courts.ca.gov/jcc-form/RA-010>
[pos050]: <https://selfhelp.courts.ca.gov/jcc-form/POS-050>

[efiling]: <https://www.lacourt.ca.gov/pages/lp/efiling/tp/getting-started-with-efiling-ef>
[general-order]:
  <https://lascpubstorage.blob.core.windows.net/cpw/LIBOPSCivil-36-1stAmendedGeneralOrderMandatoryEfilingCivil.pdf>
[fees]: <https://lascpubstorage.blob.core.windows.net/cpw/LIBSVCExecutiveSupport-414-2026FeeSchedule050626.pdf>
[case-numbers]: <https://www.lacourt.org/division/civil/pdf/civilcasenumbermatrix.pdf>
[lasc3]:
  <https://lascpubstorage.blob.core.windows.net/cts-webgrouppublic/LIBSVCJES/CourtRules/Master/LascCourtRules_CH3.pdf>
[ccp10106]: <https://leginfo.legislature.ca.gov/faces/codes_displaySection.xhtml?lawCode=CCP&sectionNum=1010.6>
[faq]: <https://lascpubstorage.blob.core.windows.net/cpw/LIBOPSCivil-33-CivilEfilingFAQ.pdf>
[r2251]: <https://courts.ca.gov/cms/rules/index.cfm?title=two&linkid=rule2%5F251>
[r2253]: <https://courts.ca.gov/cms/rules/index/two/rule2_253>
[r2257]: <https://courts.ca.gov/cms/rules/index.cfm?title=two&linkid=rule2%5F257>
[r31110]: <https://courts.ca.gov/cms/rules/index.cfm?title=three&linkid=rule3%5F1110>
[access]: <https://www.lacourt.ca.gov/pages/lp/access-a-case/tp/find-case-information/cp/os-civil-case-access>
[images]: <https://www.lacourt.ca.gov/paos/v2web3/Login>
[guest]: <https://www.lacourt.ca.gov/paos/v2web3/GuestInformation>
