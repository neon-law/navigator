---
name: clark-county-wa-efiling
description: >
  File into, and read the docket of, a case in Clark County Superior Court (Vancouver, Washington): notices of
  appearance, responses, motions, declarations, and proposed orders through the Clerk's Serv-U e-file site; pulling the
  case summary (via `washington-court-records`) and Clark's OnBase images; and getting the date-stamped copy back into
  Navigator. Covers the court's paper rules (GR 14 margins, caption, PROPOSED labels on filed orders and none on the
  presentation copy, working copies, LCR 6(g) shortened time, official-reporter citations), what cannot be e-filed, the
  9:00-4:30 filing window, fees by E-Check, and service, which e-filing does not do. Use whenever a Clark County,
  Washington superior-court paper is being drafted or is ready to file, a deadline depends on that court's docket, or
  the lawyer asks "where do I file this" for a Washington matter in Vancouver. Clark County, Nevada is a different court
  and skill (`clark-county-nv-efiling`).
metadata:
  kind: court-filing
  jurisdiction: WA
  county: Clark
  court: Clark County Superior Court
  court-key: clark_county_superior_court
  efiling-system: serv-u
  vendor: solarwinds
  efiling-mandatory: optional
  pleading-paper: washington_superior
---

# File into a Clark County, Washington superior-court case

Sources, checked 2026-11-11 (§3 re-read 2026-12-10): the Clerk's [Electronic Filing for Superior
Court](https://clark.wa.gov/clerk/electronic-filing-superior-court) page, its Serv-U instructions (4/11/2023),
troubleshooting sheet (rev. 2025-11-06) and Q&A, and [Access to Records](https://clark.wa.gov/clerk/access-records). If
a screen or rule differs, follow the court and update this skill.

## 1. Settle where it goes

- **Court**: Clark County Superior Court, 1200 Franklin St., Vancouver, WA. Family-law case numbers carry type `3` (e.g.
  `25-3-NNNNN-D`); a `-2-` number is civil, including protection orders. The last digit is a check digit, not a county
  code (`washington-court-records` §3).
- **Portal**: **Serv-U**, `https://efile-sc.clark.wa.gov/`. A county FTP-style upload site, not Tyler and not eFileWA.
  Usernames start with `SC_`.
- **Mandatory?**: No. E-filing is open to attorneys, GALs, schools, and agencies; paper by mail or in person is still
  accepted.
- **Account**: The signing lawyer's registered Serv-U account. Registration is a form emailed to the Clerk's e-file
  registration address (file named `FirstnameLastname.pdf`) and takes **4-6 weeks**, followed by test filings. The agent
  never signs in or handles the password.
- **District Court**: Separate system and rules (`clark.wa.gov/district-court/electronic-filing`). Not covered here.

**Before relying on this route, confirm the lawyer holds a Serv-U account.** If not, register now, and file on paper
(mail or the Clerk's counter) until it is active.

## Common motions

Checked 2026-12-12 against the [local rules][clark-lr], [court forms][sc-forms], and [filing instructions][efile].
Confirm the division, assigned department, and case-specific orders first.

- **Civil motion.** File the signed motion, supporting papers, and the court's general citation form. Follow LCR 6(d)
  for timing and LCR 6(f) for working copies. Check the separate rule for motions with a specific filing timetable.
- **Temporary family-law order.** In a pending case, use FL Divorce 223 with FL All Family 185 and the supporting
  papers applicable to the relief. Check LCR 4.1(c) for financial or parenting documents and their filing treatment.
- **Trial continuance.** In an ordinary civil trial setting, include the written acknowledgment required by LCR
  40(c) and the affidavit supporting the request under CR 40(d) and (e). Keep the current setting until the court grants
  a continuance and confirms the new date. Refer remote appearance requests to the assigned department for its current
  procedure and verify the authorization before advising anyone to appear remotely.

## Notices

- **Civil notice of appearance.** The defendant or defense counsel signs the written notice and serves the person
  named on the summons under [CR 4(a)(3)][cr4]. For a self-represented family party, verify whether statewide form FL
  All Family 118 applies. Use a counsel-reviewed notice for an attorney appearance.
- **Withdrawal and substitution.** Where [CR 71(d)][cr71] applies, file and serve a notice with the effective date,
  contact details, bar numbers, and signatures of both lawyers. Court-appointed counsel needs an order under CR 71(b).
- **Hearing notice.** Use the general citation form from the [court's forms list][sc-forms] where the applicable
  rule calls for it. Follow the later hearing-setting instructions for verifying the department and calendar.

## Service and proof of service

Apply [CR 5][cr5] to papers it governs. Serve counsel for represented parties unless a rule or order directs service on
the party.

Use [FL All Family 112][fl112] (01/2022) for mailing or hand-delivering eligible family papers after the summons and
petition. Check the form instructions and the governing rule before routing initial or mandatory personal service.

For mailed service, record the actual mailing date separately from the signing date and identify the signer who can
attest to mailing. Use a reviewed field map for the exact form revision before preparing an unsent DocuSign draft. FL
All Family 112 has no reviewed placement map in this profile. Keep the signed proof, available mailing receipt, and
conformed filed copy with the matter.

Eligible papers use Serv-U or the Clerk's paper route. An upload receipt confirms transmission. Verify acceptance
against the stamped return before completing the filing. Use the Gmail MCP connector for Gmail search, reads,
attachments, labels, archiving, and unsent drafts. Keep composed mail for the lawyer to send.

## 2. What cannot be e-filed

These go on paper, by mail or in person, to the Clerk's Office:

- **Judge-signed orders.** An e-filed order is filed only as a *proposed* order. Originals go to the Clerk.
- **Ex parte orders and filings.** Present in person or mail. The ex parte fee is $30. For an emergency order, see
  below.
- Out-of-state child custody matters, habeas petitions, foreign judgments.
- Original wills and codicils (including a new probate with an original will), letters testamentary, of guardianship,
  or of administration, small estates, probate and guardianship bonds.
- Certified records for appeal, negotiable instruments, bail bonds.
- Anything handed up at a hearing or trial, and bench copies.
- Documents under a foreign government's seal, in camera submissions, interpleader or surplus-funds petitions,
  garnishment or execution affidavits, Clerk-issued writs, and aggravated-murder case documents.

### An emergency order in a case that opens online

Obtain the cause number under §4. Separately, the order itself still has to reach a judicial officer. Before drafting
the presentation plan, have the lawyer confirm with the Clerk's e-file line:

1. Whether the supporting motion and declarations may be e-filed, or must go on paper with the order.
2. Which department hears the matter.
3. How that department takes presentation. LCR 7(b)(2)(B) allows in-person or electronic presentation "as directed by
   the judicial officer".

Plan for someone local to present the paper order with the $30 ex parte fee unless the department directs electronic
presentation. Record the answers in the matter before relying on them.

## 3. Court paper rules

The court-format module, laid out as `court-filing-drafts` describes. Each line is a rule a reviewer can check against
the paper, with its source. Read 2026-12-10 from the [Local Court Rules effective September 1, 2026][clark-lr] (the
consolidated PDF on the court's [local rules page][clark-lr-page]), the courts.wa.gov rule PDFs, and the Clerk's pages.

**Navigator applies part of this automatically.** When `matter.court` in `navigator.yaml` names Clark County Superior
Court, Washington, `navigator notation pdf` and `notation word` render GR 14 paper with the page count at the top left
of page 1. A final export of an order refuses a filed copy without PROPOSED in `caption_title` and `footer_title`, and
refuses a copy marked `presentation_copy: true` that carries it. Check the remaining rules by hand.

**Use the consolidated September 1, 2026 PDF, not the standalone "Civil Rules (LCR)" PDF** linked beside it. The
standalone PDF letters LCR 6 as (d), (a), (b), (c), (h) while its own text cross-refers to "(f)" for working copies; the
consolidated PDF letters it (d) through (h). Cite shortened time as **LCR 6(g)** and working copies as **LCR 6(f)**.

### Paper and margins

- Letter size, 8-1/2 by 11 inches, printed on one side only ([GR 14(a)][gr14]).
- First page: top margin at least 3 inches; bottom and side margins at least 1 inch. Every later page: at least 1-inch
  margins ([GR 14(a)][gr14]).
- No colored pages, highlighting, or other colored markings, attachments included where practical ([GR 14(a)][gr14]).
  The Clerk rejects color e-filings; scan black and white at 300 DPI ([Clerk e-filing page][efile]).
- Total page count of each pleading written or typed in the **upper-left corner** ([Clerk e-filing page][efile]).
- Family-law motion submissions have per-party page limits: a party's declaration 6 pages, up to three non-party
  declarations of 3 pages each, a reply declaration 3 pages, ten exhibits and 25 exhibit pages per declaration ([LCR
  4.1(d)(8)(D)][clark-lr]). Exhibits over 20 pages need an exhibit index as the first page and consecutive page numbers
  ([LCR 4.1(d)(8)(E)][clark-lr]). Civil-protection submissions carry the same shape of limits ([LCR
  9(a)(2)(B)-(C)][clark-lr]).
- A civil-motion reply is at most 4 pages, except replies on CR 12 or CR 56 motions ([LCR 6(d)][clark-lr]).

### Caption

- Name of the court, title of the action, file number if known, and what the paper is ([CR 10(a)][cr10]).
- Complaint: every party's name. Any later paper: the first party on each side, with an indication of the others
  ([CR 10(a)(1)][cr10]).
- A paper filed after the whole file is sealed carries a special caption such as "Sealed File" directly below the case
  number on page 1 ([LCR 79(d)(4)(B)][clark-lr]).
- Recommended, not required: leave the top right of page 1 for the Clerk's stamp, and title the paper by purpose and
  party, such as "Respondent's Motion for ..." rather than "Motion" ([CR 10(e)(1)-(2)][cr10]).

### Footer

- A proposed order filed with the Clerk says **PROPOSED** in the caption **and** the footer; the Clerk may reject one
  that does not ([LCR 7(b)(2)(A)][clark-lr]).
- Recommended, not required: an abbreviated title and page number at the bottom left of every page, and the preparing
  attorney's name, mailing address, and phone at the bottom right of page 1 ([CR 10(e)(3)][cr10]).

### Signature block

- Every paper filed with the Clerk is dated by its preparer; the signer's name is typed under the signature; an attorney
  adds the WSBA number ([LCR 7(b)(3)(B)][clark-lr]).
- An order presented for signature carries some of the order's text on the signature page and is signed by the
  presenter at the **lower left** of that page ([LCR 7(b)(3)(A)][clark-lr]).
- Electronic or digital signatures are valid on pleadings, declarations, and orders, with no GR 17 declaration needed
  ([LGR 30(b)(5)][clark-lr]).

### Citations

- Cite Washington cases to the official reports (Wash., Wn.2d, Wn.3d, Wn. App., Wn. App. 2d) when the case is in them;
  only otherwise cite P., P.2d, or P.3d ([GR 14 app. 1 ¶ 9][gr14-app], style sheet effective November 24, 2026, under
  [GR 14(d)][gr14]). Before filing, check each Washington case for an official cite that has since been published.
- The Bluebook, 22nd edition, governs everything the style sheet does not change ([GR 14 app. 1 ¶ 1][gr14-app]).

### Proposed orders

- Filed copy: labeled PROPOSED in caption and footer. A judicial officer never signs a proposed order filed with the
  Clerk; only orders a judicial officer has signed are filed without the label ([LCR 7(b)(2)(A)][clark-lr]).
- Presentation copy: hand the judicial officer a separate copy with **no "proposed" in the caption or footer**, at
  presentation, in person or electronically as that officer directs ([LCR 7(b)(2)(B)][clark-lr]). Proposed orders may be
  emailed to the department's judicial assistant, never the judicial officer's own address ([LAR
  0.4(b)(1)-(2)][clark-lr]).
- Serv-U files an e-filed order only as proposed; a signed original goes to the Clerk on paper ([Clerk e-filing
  page][efile]).
- Family law, after a ruling: circulate the proposed order by 11:00 a.m. five court days before presentation; objections
  by 11:00 a.m. three court days before; submit the updated order, with changes after circulation identified, by 11:00
  a.m. one court day before ([LCR 4.1(d)(9)(F)][clark-lr]). Objections stay within two pages or a redline ([LCR
  4.1(d)(9)(E)][clark-lr]).

### Working copies

- Every motion cited before the court: deliver paper working copies to the assigned department when the hearing is cited
  or the response is filed ([LCR 6(f)(1)][clark-lr]).
- Upper right corner of each working copy, four lines: `Date of Hearing:`, `Time of Hearing:`, `Judicial Officer Hearing
  the Matter:`, `Assigned Department` ([LCR 6(f)(1)][clark-lr]).
- Bench copies are never e-filed ([Clerk e-filing page][efile]).

### Shortened time

- Acting on less notice than a rule requires takes a motion, an affidavit, and an order shortening time
  ([LCR 6(g)][clark-lr]).
- Presented ex parte to the assigned department, the motion carries a written certification that the other appearing
  parties had notice of the request, or a written certification of good cause for giving none ([LCR 6(g)][clark-lr]).
- A temporary restraining order without notice needs an affidavit or verified complaint showing immediate, irreparable
  injury and the attorney's written certification of notice efforts and reasons; the order is endorsed with date and
  hour and expires within 14 days unless extended ([CR 65(b)][cr65]).

### Filing window

- Motion timing, civil and family law: motion, with its note or citation, filed and served 10 court days before the
  hearing; response 5 court days; reply 3 court days ([LCR 6(d)-(e)][clark-lr]). Statewide floor is 5 days ([CR
  6(d)][cr6]).
- Serv-U ([Clerk e-filing page][efile]) and the Clerk's counter ([Clerk's Office][clerk]) accept filings 9:00 a.m. to
  4:30 p.m., Monday to Friday, except holidays. An e-filing received after 4:30 is filed at the start of the next
  business day.
- Service is separate. Mail service is complete on the third day after mailing ([CR 5(b)(2)(A)][cr5]) and adds 3 days to
  a response period ([CR 6(e)][cr6]). Consented electronic service is complete on transmission before 5:00 p.m. on a
  judicial day; later, at 9:00 a.m. the next judicial day ([CR 5(b)(7)][cr5]).
- Fees (Clerk's schedule effective 2026-06-11): ex parte presentation $30 each; civil filing or counterclaim $290;
  dissolution $364; modification in an existing case $56; jury demand $250 (12) or $125 (6) ([fee schedule][fees]).

### Unverified

Not found in a primary source on 2026-12-10. Do not state these as rules; confirm with the department or Clerk.

- A required footer format (document title, "page X of Y"). No Clark rule sets one; CR 10(e)(3) only recommends
  title and page number.
- Line-numbered pleading paper or a font size. LCR 10 was rescinded effective 2022-09-01; CR 10(e)(6) only recommends
  numbered paper.
- Where and how working copies are physically delivered to each department.
- The ex parte docket's days, times, and room.

### Note a hearing on the assigned department's calendar

When the Clerk directs counsel to select a date, identify the assigned department and the correct docket for the relief
requested. Open the hearing year's calendar from the [Clerk's current docket calendars][cal]. Check the date, Pacific
time, department, and open or closed markings for that specific docket. Allow time for the applicable notice period and
method of service. Ask the department about a special setting if the matter requires one.

Prepare the Notice of Hearing with the cause number, hearing purpose, selected date and time, department, and verified
appearance instructions. Counsel signs and dates the notice. File it as directed. Save the receipt and conformed copy,
then verify the case-specific setting on the docket or with the Clerk. Keep any calendar hold tentative until verified.
Update the hold with the confirmed details and record the applicable service and proof deadlines in the matter.

For an initial TEDRA petition, check the summons and petition requirements and the Clerk's role in fixing the hearing
time under [RCW 11.96A.100(2)–(4)][tedra-procedure]. Give all required recipients the hearing notice, ordinarily at
least 20 days before the hearing, and file proof at or before the hearing under [RCW 11.96A.110][tedra-notice]. Schedule
any emergency TRO presentation separately under §2.

## 4. Check the document before uploading

Set `court: wa-clark-superior` in the filing's `packet.yaml` and run `navigator project packet check` on the Court Paper
Folder. Its court profile applies the page-count corner, black and white, 300 DPI, one paper per file, the GR 30
signature, and the PROPOSED labels below. Read each open finding before uploading; the list stays the reference.

- Final: no brackets, placeholders, or draft marks. Meets every rule in §3.
- Inspect each required signature on the rendered page, including an image signature. If a returned copy lacks a
  required signature, retain it, confirm the correction procedure, and verify the corrected copy before releasing it for
  service.
- **Total page count written or typed in the upper-left corner** of each pleading.
- Signed: `s/ <Name>`, WSBA No., firm, address, phone, and email (GR 30), or wet-signed and scanned. A client's or
  witness's declaration may be signed electronically, including through DocuSign: GR 30(d)(2)(A) (amended effective
  2026-09-01) lets attorneys and nonattorneys "use an electronic signature to sign electronic documents, signed under
  penalty of perjury", and GR 30(a)(4) counts an "electronic sound, symbol, or process" adopted with intent to sign; GR
  13(a) allows a declaration signed "in accordance with GR 30". The signature block carries the declarant's printed name
  and, if available, a mailing address, email, and phone (GR 30(d)(2)(A)). The declaration carries the GR 13 statement —
  penalty of perjury under the laws of the State of Washington, with the date and place of signing — so the envelope
  gives the signer a date field as well as a signature field. Clark County's 2026 local rules add no
  electronic-signature rule; LCR 7(b)(3)(B) requires the paper dated and the name typed under the signature. File the
  completed PDF; the Certificate of Completion stays in the matter and is filed only if the signature is challenged.
- **PDF or TIFF only**, black and white, **300 DPI**. Color or the wrong resolution is rejected by the e-file clerk.
- One document per file. The Clerk's instructions set no naming pattern; a working convention is
  `<case-number> <Document Title>.pdf` so the clerk can docket it from the name alone. Rename the Navigator
  `YYYY.MM.DD_name.pdf` copy for upload only.
- **Sealed family-law or guardianship material (GR 22):** the sealed cover sheet is page 1 of the sealed document, and
  the same cover sheet is e-filed again separately as a one-page public document.
- **A fee-bearing filing** (jury demand, notice of appeal, modification petition, counterclaim, third-party complaint,
  arbitration; see the [fee schedule](https://clark.wa.gov/clerk/fee-schedule)): call the Clerk's e-file line, listed on
  the e-filing page, **before** uploading. Payment is by E-Check online only; a filing without payment may be rejected.

### Open a new case before using Serv-U

1. Prepare the registered filer’s email to the new-case address on the [Clerk’s e-filing page][efile].
   Attach the Case Information Cover Sheet and a copy of the petition or complaint. Include the Confidential Information
   Form for family law, firearms, or domestic violence matters.
2. The Clerk adds the case and contacts the filer to collect the filing fee and provide the assigned cause number.
3. Enter that number on the cover sheet and initial pleadings. File them through Serv-U. A case number purchased for
   e-filing requires electronic filing of all initial pleadings. See the [Clerk's new-case instructions][efile].

For tracked new cases, follow the [Clark County initial filing packet][initial-packet]. Prepare the intake draft from
the packet, record the sent intake, fee receipt, and cause-number notice, then promote the numbered pleadings. Keep each
paper open until its own accepted receipt. Record a rejection and the corrected submission as separate replies.

## 5. Drive the browser, attorney in the loop

Use the lawyer's Chrome through Claude in Chrome, in a new tab.

**The upload is the filing.** Serv-U has no envelope, form, filing code, or submit button. A file dropped on the Home
folder, or added with **Upload**, is filed when the Clerk's system receives it. Several files may go in one drop. The
lawyer does the drop; the agent never does.

1. Open `https://efile-sc.clark.wa.gov/`. The login page, `/WebClientNew/Login`, repeats the filing hours and the
   proposed-order and ex parte limits. Hand the tab to the lawyer and wait. Never type a username, password, or payment
   detail. When the browser has autofilled the login, the lawyer still clicks **Login**; the agent never does.
2. The signed-in page reads **Serv-U Client**, folder **Home**, with **Upload**, **New folder**, **Refresh**, and
   **More** above a file list. A new account's list holds only `Your Firm is ____.txt`, which names the firm the account
   is registered under; the Clerk may enter that name without punctuation. If it names another firm, stop and tell the
   lawyer (the registration address updates it).
3. Stage each PDF: run `navigator project efiling check <pdf> --submission-date YYYY-MM-DD` for the preflight findings,
   then `navigator project efiling files <pdf>…` for each file's name, page count, SHA-256, and size in bytes.
4. **Stop and show the lawyer** each file's name, page count, and the case number printed on each pleading. The lawyer
   drops or uploads the files.
5. **Read back.** After the lawyer uploads, click **Refresh**. For each file, compare the listed name, upload time, and
   size with the staged file, and report every file with its name, time, and size, naming any mismatch.
6. A file can be renamed or deleted only until the Clerk's system pulls it into OnBase. Fix a wrong name immediately
   (checkbox, then **Rename** or **Delete**); after that, call the Clerk's e-file line.

## 6. Service is separate

For initial process, verify the governing summons, notice, recipients and service method before dispatch. Use `navigator
project packet clark review` to compare the submitted PDF with the signature page on the exact court return. Record
counsel's review before assembling the recipient packets with `packet serve --dry-run`. Record each Service after the
server reports that delivery. Apply CR 5 to later papers where it governs.

Uploading to Serv-U **dockets only. It serves no one.** For service under CR 5, serve each required party by email only
where that party has consented in writing to electronic service, otherwise by mail (adding three days) or hand delivery.
File a certificate or declaration of service. A party under a no-contact order is served by a third party or process
server only, never by the client.

## 7. After the upload

- Each email address on the account receives an automated receipt with the **date-stamped copy attached** once the
  document loads into OnBase. Check junk mail if it does not arrive.
- From the Gmail MCP connector, save the receipt and the stamped attachment, then file the stamped copy:

```bash
navigator site document upload --host <host> --project <code> --kind filing --folder "Docket Filings" \
  --slug "YYYY.MM.DD_<name>.pdf" --file <stamped.pdf>
```

- For a tracked new case, run `navigator project packet clark record` for each clerk reply. For other filings,
  complete the filing Task and Deadline after the paper's receipt. Note the upload time and the filed date.
- Record the requested setting, court confirmation, emergency presentation, waiver, and actual service from their
  own evidence. For a continuance, retain the prior setting and queue the new cited dates for counsel review.
- Log the upload to the Project's private Slack channel: the papers, the upload time, and the filed date.
- Archive the receipt thread (remove `INBOX`) only after the stamped copy is filed.

## 8. Timing

**Filing hours are 9:00 a.m. to 4:30 p.m. Pacific, Monday to Friday, excluding court holidays.** A document is filed
when the Clerk's system receives it during those hours; anything received later is filed at the start of the next
business day. Upload well before 4:30 on a deadline day.

## 9. Read the docket and the case schedule

Finding the case and reading its docket is statewide: follow `washington-court-records`. What is particular to Clark
County:

- **Document images** need the Clerk's paid **OnBase** subscription (civil and domestic files from 1985; one
  subscription shared by up to five attorneys, one user at a time). Without it, order copies through the Clerk's [Access
  to Records](https://clark.wa.gov/clerk/access-records) page ($0.50 a page, $5 certified first page plus $1 a page).
- Family-law motion and Domestic Relations dockets:
  [calendars](https://clark.wa.gov/clerk/superior-court-commissioners-calendar-and-civil-motion-and-family-law-dockets)
  and [Domestic Relations dockets](https://clark.wa.gov/clerk/domestic-relations-dockets).

Record each date as a Navigator Deadline as `washington-court-records` §5 shows.

[clark-lr]: <https://clark.wa.gov/media/document/232986>
[clark-lr-page]: <https://clark.wa.gov/superior-court/local-rules>
[gr14]: <https://www.courts.wa.gov/court%5Frules/pdf/GR/GA%5FGR%5F14%5F00%5F00.pdf>
[gr14-app]: <https://www.courts.wa.gov/court%5Frules/pdf/GR/GA%5FGR%5F14%5FAppendix.pdf>
[cr4]: <https://www.courts.wa.gov/court%5Frules/pdf/CR/SUP%5FCR%5F04%5F00%5F00.pdf>
[cr5]: <https://www.courts.wa.gov/court%5Frules/pdf/CR/SUP%5FCR%5F05%5F00%5F00.pdf>
[cr6]: <https://www.courts.wa.gov/court%5Frules/pdf/CR/SUP%5FCR%5F06%5F00%5F00.pdf>
[cr10]: <https://www.courts.wa.gov/court%5Frules/pdf/CR/SUP%5FCR%5F10%5F00%5F00.pdf>
[cr65]: <https://www.courts.wa.gov/court%5Frules/pdf/CR/SUP%5FCR%5F65%5F00%5F00.pdf>
[cr71]: <https://www.courts.wa.gov/court%5Frules/pdf/CR/SUP%5FCR%5F71%5F00%5F00.pdf>
[sc-forms]: <https://clark.wa.gov/superior-court/forms>
[fl112]: <https://www.courts.wa.gov/forms/?fa=forms.static>
[efile]: <https://clark.wa.gov/clerk/electronic-filing-superior-court>
[clerk]: <https://clark.wa.gov/clerk>
[fees]: <https://clark.wa.gov/clerk/fee-schedule>

[cal]: <https://clark.wa.gov/clerk/superior-court-commissioners-calendar-and-civil-motion-and-family-law-dockets>
[tedra-procedure]: <https://app.leg.wa.gov/RCW/default.aspx?cite=11.96A.100>
[tedra-notice]: <https://app.leg.wa.gov/RCW/default.aspx?cite=11.96A.110>

[initial-packet]: <https://github.com/neon-law/navigator/blob/main/docs/glossary/filing-packet.md>
