---
name: clark-county-nv-efiling
description: >
  File a document into an existing case in the Eighth Judicial District Court (Clark County, Nevada) through Odyssey
  eFileNV, family or civil division: notices of entry, notices of appearance, answers, motions, oppositions, and
  certificates of service. Covers which court and portal take the filing, the values each field wants, the
  attorney-in-the-loop browser run that fills the envelope up to Summary, filing the accepted, stamped copy back into
  Navigator, pulling down a file-stamped copy of something already on the docket, and reading a case's public docket
  (current department, counsel of record, events) on the court's Odyssey Portal. Use whenever a Clark County
  district-court document is ready to file, the lawyer asks "where do I file this", "file it with the court", or "e-file
  this", asks "do we have the stamped copy", "pull down the docket", or "get the filed version", or needs to know who
  represents a party or which department has the case.
metadata:
  kind: court-filing
  jurisdiction: NV
  county: Clark
  court: "Eighth Judicial District Court, Clark County"
  court-key: eighth_judicial_district_court
  efiling-system: efilenv
  vendor: tyler
  efiling-mandatory: attorneys
  pleading-paper: numbered_rail_trial
---

# File into an existing Clark County district-court case

## 1. Settle where it goes

- **Court**: Eighth Judicial District Court, Clark County, Nevada. A `D-` case number is the Family Division; an `A-`
  case number is Civil.
- **Portal**: Odyssey eFileNV (Tyler), `https://nevada.tylertech.cloud/OfsWeb`. E-filing is mandatory for attorneys in
  this court.
- **Location label**: Family: "Clark District Family Domestic". Civil: the Clark District civil location the portal
  lists.
- **Account**: The signing lawyer's own eFileNV account. The agent never signs in, never sees the password, never stores
  it.

For a proposed stipulation and order, use the assigned department's submission instructions below. Once the order is
entered, use the verified court copy for any **Notice of Entry** the lawyer must file and serve.

### Prepare an agreed order and its Notice of Entry

1. Match the case caption and assigned family department to the docket. Read the department's instructions in the
   [Family Division directory][family-directory]. Confirm the order inbox, subject format, file formats, and copy
   recipients. [Administrative Order 22-07][ao-orders] and the department instructions govern the route.
2. Check the signatures and render the final PDF. Make a matching Word copy when the department requires one. The
   formats vary by department. For example, [Department V][department-v] asks for a PDF on its own page. Keep the draft
   body limited to the department's requested transmittal text.
3. Review the recipients, subject and attachments with the lawyer in an unsent draft. The lawyer sends the draft and
   confirms any follow-up date. Follow [EDCR 5.706][family-rules] and counsel's direction on a contested order.
4. Check the docket for entry and verify the filed copy using §7. Attach the entered order to the Notice of Entry and
   review who must be served and how under [EDCR 5.704][family-rules]. Use the Notice of Entry filing code in §3 after
   counsel approves the filing and service. Confirm the operative event and date before updating a dependent Deadline.

[family-directory]: <https://www.clarkcountycourts.us/departments/judicial/family-division/>
[ao-orders]: <https://www.clarkcountycourts.us/general/court-rules-and-administrative-orders/>
[department-v]: <https://www.clarkcountycourts.us/departments/judicial/family-division/department-v/>
[family-rules]: <https://www.leg.state.nv.us/CourtRules/EighthDCR.html>

## 2. Check the document before the envelope

- It is final: no brackets, no `[INSERT]`, no unfilled placeholder, no draft marker.
- It is a PDF, text-searchable, in the `YYYY.MM.DD_name.pdf` form. Word goes up only where the court asks for Word.
- **The date matches the day it will be submitted.** A certificate of service that says "on the Nth day … I served …
  through the court's electronic filing and service system" is only true if the envelope is submitted that day. Redate
  the signature line(s) and the certificate before filing on any later day. Never redate the date an order was
  *entered*.
- Exhibits ride inside the one PDF unless the court's code calls for separate attachments.

### Prepare a review-only envelope

Run the generic preflight from the Project checkout. Use the latest eFileNV notice for the same case. The filing
attorney and represented party come from the Project caption. Review the service contacts against the current case list
before selecting them in the portal.

```bash
navigator project efiling prepare "File-Ready/<YYYY.MM.DD_short-name>.pdf" \
  --code <filing-code> --description "<full title>" --submission-date <YYYY-MM-DD> \
  --service-notice "mail/<notice>.eml" --host <host>
```

The filing profile covers existing Family Division cases and the listed codes. Confirm the portal's full code label and
eFile and Serve type on Summary. The signing lawyer submits.

<!-- efiling-prepare -->

```yaml
court: Eighth Judicial District Court, Clark County, Nevada
provider: Odyssey eFileNV
portal: https://nevada.tylertech.cloud/OfsWeb
location: Clark District Family Domestic
case_prefix: D-
court_terms: [clark, district court]
filing_type: eFile and Serve
codes: [NOA, NEOJ, NCFN, RPLY]
```

## 3. The values

Every lead PDF is its own filing entry in the envelope, in the order the lawyer wants them docketed: the motion before
its exhibits appendix, the opposition before the countermotion it carries. Each entry takes these values.

- **Filing Code**: Set it first. Search the code's short form; family codes end in `(FAM)`. Confirmed in the portal:
  `Notice of Appearance - NOA (FAM)`, `Notice of Entry of Order - NEOJ (FAM)`, `NCFN`, and `RPLY`. Read the long name
  the portal shows against the document's title before you keep a code. If the short form is not found, search the long
  name and ask the lawyer to choose between close family codes.
- **Filing Type**: **eFile and Serve**, on every entry, chosen after the code. **eFile** dockets without serving, which
  falsifies a certificate of service. **Serve** serves without docketing.
- **Filing Description**: The document's full title, as captioned.
- **Filing on Behalf of**: The party the lawyer represents.
- **Lead Document**: The PDF. Security: the public default, unless the document is sealed or confidential by rule.
- **Service Contacts**: Every opposing counsel and their assistants on the case's e-service list, checked. Compare with
  the last court notice of service in the matter's mail.
- **Payment Account / Filing Attorney**: The lawyer's saved account; the lawyer as Filing Attorney.

A family-division notice (NOA, NEOJ) carries a $0.00 court fee plus a $3.50 e-file fee (October and November 2026); the
Fees panel shows the real figure before Submit. The envelope carries one fee and one receipt however many leads it
holds. The card is authorized at Submit and charged on acceptance. Party Responsible for Fees is the client party; the
saved firm card is the Payment Account.

## 4. Drive the browser, attorney in the loop

Use the attorney's real Chrome through Claude in Chrome. Follow the matter repository's `browser-handoff` skill for
getting the browser and for what to do when the tools are missing.

1. Open a **new tab** at the portal. If it shows a sign-in page, hand the tab to the lawyer and wait. Never type a
   password, a code, or payment details. The portal often lands straight on the Filer Dashboard because the lawyer's
   session is still live.
2. **Case Search**: pick the **Location** first (the case-number box appears only after it), then search the case
   number and confirm the caption. The Location list is a custom widget, not a `<select>`: open it, type a unique word
   ("Domestic") to filter it to one row, then click that row. Zoom and confirm the label before searching.
3. On the case, choose **File Into Case**.
4. Add one filing entry per lead PDF, in docket order. For each entry: set the **Filing Code**, then select **eFile and
   Serve**, then fill the rest from §3. **Filing on Behalf of** opens a party list on click. The Lead Document input
   takes a direct file upload, but the upload tool reads only session-readable paths: copy the PDF from `~/Downloads`
   into the session scratchpad first, and check the sha256 matches. **Save Changes**, then re-read the saved entry.
   Choosing a code after the type has reset the type to **eFile**; a served entry shows a **Service Contacts** panel
   after Save Changes. No Service Contacts panel means the entry will not serve: stop and fix the type.
5. Confirm the service contacts are checked on every entry; do not add or remove a contact without asking.
6. In Fees, select the saved account and the Filing Attorney only. **Save Changes**.
7. Click **Summary**, screenshot it, and show the lawyer: the case, then for every entry its code, type (**eFile and
   Serve**), description, document and page count, and service contacts, then the envelope's fees.
8. **Stop there.** The signing lawyer clicks **Submit** personally. Submit files a court paper, serves opposing counsel,
   and charges a card; the agent never clicks it, nor **Pay**, **Resubmit**, **Cancel Envelope**, or anything on an
   account, payment, or contact settings page. **Save as Draft** is allowed when the lawyer wants to stop midway.

If an entry already went out as **eFile**, send a second envelope with Filing Type **Serve** (code becomes "Service
Only", $0.00) carrying the same PDF. If a screen label differs from these, follow the screen and update this skill.

## 5. After Submit

Use the Gmail MCP connector as the only mailbox path: search, reading, attachments, labels, and archive. Any email the
matter needs stays an unsent draft for counsel. Navigator holds the matter records.

eFileNV writes from the `efilingmail.tylertech.cloud` domain. Every notice carries the envelope number in its subject
(search Gmail for `from:efilingmail.tylertech.cloud <envelope-number>`). An envelope with two leads gets a notice per
lead, so expect these per envelope:

- **Filing Submitted**, about a minute after Submit: court, submitted time, filed-by, and **Fee Details**: the total
  and a link to the printable envelope receipt,
  `https://nevada.tylertech.cloud/OfsWeb/FileAndServeModule/Envelope/ViewPrintableEnvelope?Id=<envelope>`.
- **Notification of Service**, one per lead: filing code, the service contacts, and a 30-day link to the served
  document. This is the lead's service status, not its acceptance.
- **Filing Accepted** or **Filing Returned**, one per lead, minutes to days later: the court-local filed time, clerk
  comments, and the file-stamped copy's link (548 days). One lead can be accepted while another is returned or still
  under review.

Until a lead is accepted, the envelope reads **Submitting** and its eService rows read **Not Sent**; that is normal.

**The receipt** is the printable envelope page. It shows the fees, the payment Transaction Id, Order Id
(`0<envelope>-0`), and Transaction Response (`Authorized` while held). The payment Transaction Id is not the envelope
number and not a lead. To keep a PDF of it, open the page in the lawyer's signed-in browser, clone `#page` without the
elements the live page hides (their computed `display` is `none`), keep only the `tylertech.cloud` stylesheet links,
save that as HTML, and render it with headless Chrome. Read the PDF, then file it once per envelope in Costs:

```bash
navigator site document upload --host <host> --project <code> --kind receipt --visibility internal \
  --folder "Costs" --slug "YYYY.MM.DD_efiling-receipt-envelope-<envelope>.pdf" \
  --description "eFileNV envelope <envelope> receipt: e-file fee \$<amount>, authorized" \
  --file <receipt.pdf>
```

Receipts and submission evidence stay internal. Check the pointer's sha256 against the PDF, then commit the pointer.

Retain each notice privately through Gmail MCP and the approved local EML handoff, then record it from the matter
repository. Each lead is its own row under the shared envelope:

```bash
navigator project efiling record "mail/<YYYY.MM.DD_subject>.eml" \
  --efsp eFileNV --court "Eighth Judicial District Court" --case-number <case-number> --host <host>
```

- A notice that names the lead's **Filing ID** records that lead. When it names only the envelope, pass `--lead
  <filing id>` from the portal's envelope view. Never use the envelope number or the payment Transaction Id as a lead.
- **Filing Submitted** with no lead records the envelope. Pass `--fee-receipt <receipt asset id>` on it once a lead is
  accepted; the fee belongs to the envelope, and a replay keeps the one observation.
- **Notification of Service** marks that lead served without changing its acceptance.
- **Filing Accepted** records the lead's court-local filed time. **Filing Returned** records the clerk's reason and
  leaves every other lead as it was. A returned lead is not a filing: correct, resubmit, and keep its Deadline open.
- Recording the same notice again changes nothing.

Settle the fee only after the card charge posts: `navigator project efiling settle-fee --envelope <envelope> --account
<id> --transaction <id> --confirm`. A retry returns the same Project Cost.

**Archive the emails last.** Once every notice is recorded (or the gap reported), archive each thread by removing its
`INBOX` label: the Gmail connector's `unlabel_thread` with `labelIds: ["INBOX"]`. Archive only; never trash or delete.
Do not archive a Filing Returned until it is fixed and resubmitted. Confirm with a Gmail search such as
`from:efilingmail.tylertech.cloud <envelope-number> in:inbox`, which should return nothing.

## 6. Timing

The portal is open around the clock. A filing submitted on a weekend or a court holiday is generally file-stamped the
next court day; check NEFCR and the court's holiday list when a deadline is close.

## 7. File the stamped copy and close the loop

Use this for every accepted lead, and for a filing already on the docket whose stamped copy the matter does not hold.

1. **Find the link in Gmail.** Run `from:efilingmail.tylertech.cloud "Filing Accepted" <case-number>`, or search the
   envelope number or the filing code. Read the thread with `get_thread` and `messageFormat: FULL_CONTENT`; the
   plain-text body drops the href. The **File Stamped Copy** row's "Download Document" link has the form
   `https://nevada.tylertech.cloud/ViewDocuments.aspx?FID=<guid>`. For the other side's filings, the **Notification of
   Service** email holds a 30-day link to the served copy. An order chambers enters arrives from the
   `clarkcountycourts.us` domain ("Proposed Order Accepted").
2. **Download it.** Open the link in a new tab of the lawyer's signed-in Chrome; it saves to `~/Downloads` under the
   lead document's filename. Run `ls -lt ~/Downloads | head`. If the page asks for the filer's email or will not
   download in the agent's tab, hand it to the lawyer: they download the stamped copy and say where it is.
3. **Verify it is the court's copy.** `pdftotext -l 1 <pdf> - | head` must begin with `Electronically Filed`, the date
   and time, and the Clerk of the Court. `pdfinfo` must show the page count from the Filing Accepted email, and the case
   number must match. Record `shasum -a 256`. Only this verified court copy may be shared with the client.
4. **File it against its lead.** When the submitted revision is in Navigator, pair the stamped copy with the lead:

   ```bash
   navigator project efiling pair <stamped.pdf> --envelope <envelope> --lead <filing id> \
     --filed-on <YYYY-MM-DD> --submitted <asset id> --case-number <case-number> --host <host>
   ```

   Otherwise upload it directly on a topic branch cut from `origin/main`:

   ```bash
   navigator site document upload --host <host> --project <code> --kind filing --folder "Docket Filings" \
     --slug "YYYY.MM.DD_<name>.pdf" \
     --description "<title>, file-stamped <date time>, eFileNV envelope <envelope>" \
     --file <stamped.pdf>
   ```

   Date the slug with the file-stamp date and drop `-final` from the name. Check that the pointer's sha256 matches the
   PDF. Upload from `~/Downloads`, or delete any staging copy under `documents/` afterwards, because `navigator project
   sync` re-uploads a stray file it finds there.
5. **Link the docket row.** Find the existing Docket Entry with `navigator project docket list` and attach the stamped
   copy with `navigator project docket link-document`. If the court has not numbered the entry, leave it pending; never
   invent a docket number.
6. **Check what the client sees.** As the assigned client's view, confirm the stamped copy appears once in Documents and
   in the Timeline. Receipts, notices, and submitted drafts must not appear.
7. **Complete the Deadline.** Complete the filing Deadline the lead satisfied, naming the lead, even before the due
   date: `navigator project deadline complete <deadline id> --filing <lead transaction id>`. Add `--confirm` for a
   court-order or contract Deadline. One accepted lead can complete more than one Deadline, such as an opposition and
   its countermotion.
8. Gate the change, then commit, push, and open the PR as the matter's `push-changes` skill says.

For the full docket, including entries the Firm was never served with, read the court's public portal (§8).

## 8. Read the public docket on the court's portal

Use this before a filing or a letter to a party: to confirm the current department and judicial officer, who is counsel
of record for each side, whether the case is closed, and what was filed after the order you are working from.

1. **Portal**: the Eighth Judicial District Court’s Odyssey Portal,
   `https://www.clarkcountycourts.us/portal`. It is public and needs no sign-in. Open it in a new tab of the lawyer's
   Chrome and click **Smart Search**.
2. **Search**: enter the full case number with its prefix and suffix as displayed (for example `D-YY-NNNNNN-D`), or a
   name as `Last, First`. Clicking the box and typing may leave it unfocused; set the value with `find` ("search
   criteria text input") and `form_input`, then zoom to confirm it took.
3. **reCAPTCHA**: every search shows "I'm not a robot". The agent never completes it. Hand the tab to the lawyer to
   tick the box and click **Submit**, and wait for their word.
4. **Results**: click the case number link in the Cases table. Read the **Details** page with `get_page_text`. It holds:
   - **Case Information**: Court (the current department, for example "Department M"), Judicial Officer, File Date,
     Case Type, and Case Status.
   - **Party**: each party, with an **Active Attorneys** list (Lead Attorney, Attorney, Retained) under the parties
     that have counsel. Minors' and parties' dates of birth are masked.
   - **Events and Hearings**: every filing with its document index number in brackets, and every hearing with its
     judicial officer, time, result, and parties present.
   - **Financial**: each party's assessments and payments.
5. **Read it against the file**:
   - **Department**: cases are reassigned by administrative order; the change appears as an "Administrative
     Reassignment" event and in Case Information. Use the portal's current department in every caption, letter, and
     filing, not the one printed on the decree or in older matter notes.
   - **Counsel of record**: the Active Attorneys list can still name a lawyer after a "Withdrawal of Attorney" or
     "Notice of Withdrawal of Counsel" event. Read the events for withdrawals, substitutions, and unbundled-attorney
     withdrawals before deciding between a notice of appearance and a substitution, and before writing to an opposing
     party directly. A party with no Active Attorneys and no later appearance event is treated as self-represented;
     record the check before contacting them (NRPC 4.2).
   - **Closed case**: a post-decree motion in a "Closed" case carries the reopen fee; check EDCR 5.221 and the Fees
     panel.
   - **Later orders**: list every order, stipulation and order, and notice of entry after the order the motion
     modifies. Each may change the operative terms.
6. **Record the search**: apply `record-search` (portal, search term, date and time, what it covers). The public view
   omits sealed and confidential cases and records. Keep any screenshots and notes in the private Navigator Project,
   never in Git.

If a screen label differs from these, follow the screen and update this skill.

## Common motions

Motions the office actually receives, per the court's own rules of practice (EDCR, ADKT 545) and its Discovery
Commissioner's motion-procedure guide. All read 2026-12-11.

- **Notice of motion with points and authorities** — a motion minimally carries a notice of motion
  ([EDCR 2.20(a)](http://www.clarkcountycourts.us/res/rules-and-orders/ADKT2020545.pdf)), an affidavit of the moving
  counsel ([EDCR 2.34(d)](http://www.clarkcountycourts.us/res/rules-and-orders/ADKT2020545.pdf)), and points and
  authorities; regular-course motions are e-filed. Motion-procedure guide (Commissioner Bulla),
  <http://www.clarkcountycourts.us/res/discovery/Discovery_Forms/MotionProc.PDF>.
- **Oppositions and replies** — oppositions and replies follow the EDCR 2.20 calendaring and briefing rules
  ([EDCR 2.20](http://www.clarkcountycourts.us/res/rules-and-orders/ADKT2020545.pdf)).
- **Order shortening time** — when an order shortening time is granted, the motion must also be **personally
  served** (motion-procedure guide, <http://www.clarkcountycourts.us/res/discovery/Discovery_Forms/MotionProc.PDF>).
- **Stipulations and proposed orders** — the family-division stipulation-and-order route runs under EDCR 5.704/5.706
  and AO 22-07 (section 3 of this skill covers the filing codes).
- **Fee motions** — filed on the DCRR fee-waiver form set the Probate and family divisions publish
  (<https://www.clarkcountycourts.us/departments/clerk/civil-criminal-library/>).

Department procedure varies: Dept XV wants paper courtesy copies of all briefing, affidavits, and exhibits at least 5
days ahead (EDCR 2.20(g), 7.26(d)); Dept XIX wants hard courtesy copies for motions in limine, to dismiss, and for
summary judgment; Dept XXXI wants paper courtesy copies and proof of circulation attached to proposed orders
(<https://www.clarkcountycourts.us/departments/judicial/civil-criminal-divison/>). Follow the department's own page and
update this skill — do not hard-code a department practice into a renderer.

## Notices

- **Notice of motion and hearing** — carries the "Hearing Requested / Not Requested" designation EDCR 2.20 requires
  ([EDCR 2.20](http://www.clarkcountycourts.us/res/rules-and-orders/ADKT2020545.pdf)).
- **Notice of entry and notice of appearance** — filed under the confirmed family-division codes `NOA (FAM)` and
  `NEOJ (FAM)` (section 3 of this skill).
- **Order to shorten time** — granted by the department judge; personal service of the shortened-time motion is
  required once granted (motion-procedure guide,
  <http://www.clarkcountycourts.us/res/discovery/Discovery_Forms/MotionProc.PDF>).
- **EDCR 7.20 cover sheets** — the DV protection-order packet and probate filings carry the EDCR 7.20 cover sheet
  the Clerk publishes (<https://www.clarkcountycourts.us/departments/clerk/civil-criminal-library/>).
- **Family Court Cover Sheet** — a new Family Division case, such as a divorce complaint or a joint petition, opens with
  the NRS 3.275 cover sheet. Fill it from the `nv__clark_family_court_cover_sheet` notation, which reuses the divorce
  intake's answers. Complete the attorney blocks, any missing child birth date, the printed name, and the date at
  review.

## Service and proof of service

- **Rules**: service of filed documents runs under NRCP 5, the Nevada e-filing rules, and the EJDC's e-filing and
  service rules ([EDCR 2.33](http://www.clarkcountycourts.us/res/rules-and-orders/ADKT2020545.pdf)).
- **Local proof forms**: the Clerk's Civil-Criminal Library publishes the Affidavit of Service, Return of Service,
  Consent to Service by Electronic Means, and Acceptance of Service forms
  (<https://www.clarkcountycourts.us/departments/clerk/civil-criminal-library/>).
- **Certificate of service** — compose it, never type it: declare `served_document:` on the pleading and record the
  recipients on the committed document pointer with the `service:` list; the renderer composes the certificate under the
  declarant's perjury declaration. The final-document scan (`rules/src/final_document.rs` `SERVICE_SECTIONS`) raises a
  `Marker::Service` on any blank placeholder inside a service heading, and the attorney of record's filing review checks
  relief parity across the application, memorandum, declaration, stipulation, proposed order, and proof of service —
  never restate those mechanics here.
