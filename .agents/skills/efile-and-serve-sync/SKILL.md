---
name: efile-and-serve-sync
description: >
  Run a court filing end to end across tools, in order: render the paper to the court's format (WA GR 14), file it
  through the e-filing portal with the attorney-in-the-loop, draft the service email with the real signature and
  attachments, then file the evidence back into the matter. Use when a paper must be filed and served today, a clerk
  rejected a filing, or the lawyer says "refile", "file and serve", "fix the filing", or "draft the service email".
---

# File, serve, and record: keeping the pieces in sync

Workspace-level skill, run from the directory that holds the Project repositories. Matter facts stay in the matter
repository; this file names no matter. A matter's own skill supplies its court, portal, and case number.

## Order of work

1. **Read the rejection first.** The clerk's reason arrives by email from the portal vendor (search Gmail through the
   connector for the case number). A rejection with no comment still has a reason: call the clerk before the second
   attempt and ask. Record the call as a note.
2. **Render the paper to the court's format** (below). Measure the PDF; do not eyeball it.
3. **Verify dates.** Use the actual signing, service, and filing dates in their respective fields. Update the
   draft if a planned date changes. For service by mail, verify the USPS deposit date before requesting a signature.
4. **File in the portal, stop before Submit.** The lawyer clicks Submit.
5. **Draft the service email, unsent.** The lawyer sends it after filing.
6. **Record filing evidence** as it arrives. Keep the filing Task open until acceptance is verified.
7. **One Navigator Deadline per action item**, in the same turn.

## Washington GR 14 format (measure these)

- Letter size, one side. First page: at least 3 in blank at the top, 1 in at the bottom and sides. Later pages: 1 in.
- Nothing in the bottom 1 in, footer included. Keep line numbers out of it too.
- No attorney block, caption, or text above the 3 in line on page 1.
- Measure with `pdftotext -bbox` (words' `yMin` from the top, `yMax` from the bottom) and read the render at 80 dpi.
- The blank top is the clerk's file stamp. Say so in the portal's comment to the court, so a reviewer does not read
  it as a layout error.
- Measure Navigator's rendered pleading frame against these margins before filing. If it falls short, report it to
  Navigator by mechanism, with no PII, and render through a GR 14 frame kept git-ignored under `notes/`.
- A demand that its rule requires as a separate pleading goes in as its own document. Do not use a combined
  "appearance and request" filing code for it.

## Portal run (eFileWA, Tyler)

- Sign in; the lawyer's session usually persists in the browser profile. The browser tool opens its own tab group, so it
  cannot drive the lawyer's active tab. Say so; do not ask them to reconnect.
- Start filing > File into existing case > the court name > case number > Actions > File Into Case.
- Filing code, description, comment to the court, **Filing on Behalf of** (the client), upload the PDF. One filing per
  document. Type "eFile Only" unless the other side has registered service contacts; check **Service** for them.
- Fees step wants a payment account even at $0.00. Select the Firm's account, the responsible party, and the filing
  attorney, then **Calculate fees** and read the total.
- Stop on the Summary. After the lawyer submits, read the dashboard's filing history for the new envelope number.

## Service email (draft only, Gmail)

- Use the Gmail MCP connector for every Gmail search, read, attachment, label, archive, and unsent draft. Agents
  never send email. Follow the [email draft skill](../email-draft/SKILL.md) for threading and attachments. Confirm the
  draft is on the correct thread and that the lawyer has the final papers for any attachment handoff.
- Service by email alone is valid only where the rule and the other side allow it. Confirm before relying on it, and
  keep first-class mail as the backstop when a deadline depends on it.

## Evidence back into the matter

- The portal can report submission, acceptance, or rejection. For a Gmail notice, save the original privately through
  the [triage email skill](../triage-email/SKILL.md), file the local copy with Navigator, and archive the notice once
  the filing reads back.
- Upload any stamped copy with `navigator site document upload --kind filing` as an internal Document. Use the
  [case timeline skill](../case-timeline/SKILL.md) to record the court's docket entry and link the conformed copy.

## File a signed proof of service by mail

1. Find or create one open Navigator Task with a due date to track the proof through acceptance. Reuse it on retries
   and move it to in progress with `navigator project task start <id>` when work begins. Record the Document references,
   envelope ID, and filing progress in its details with `navigator project task update <id> --body <details>`.
2. Read the recorded envelope with `navigator project envelope status <project> --envelope-id <id>`. Verify that the
   envelope is completed and the actual declarant signed. Confirm that the signed proof and DocuSign Certificate of
   Completion are filed privately on the same Project. If either is missing, recover it from the verified envelope and
   file it with the Navigator CLI. Link both to the mailing receipt and evidence of USPS deposit in the Task.
3. Compare the signed proof's deposit date, place, papers, and recipients with the mailing record and verify the
   declarant and signing date. For a discrepancy, hold the affected proof and follow the [certified mail
   skill](../certified-mail/SKILL.md#request-the-actual-mailers-signature) for clarification and any corrected proof.
   Keep the Certificate of Completion in the Project and include it in the packet only if the court requires it. Use the
   court's filing route and its instructions for a separate or attached proof.
4. Record the filing reference and receipt on the Task. If the filing is pending, rejected, or missing the proof, keep
   the Task open. Record the reason or missing item and follow up through the same Task until the court accepts the
   proof. On verified acceptance, file the acceptance receipt and conformed proof, or the accepted packet containing it,
   with Navigator. Record or link the court's entry when available and read the record back before running `navigator
   project task complete <id>`.
5. Retain postage invoices and receipts as expense evidence. For an authorized Project Cost, verify the charge and
   check `navigator project cost list` for an existing entry using the verified transaction reference when available.
   Set `category: certified_mail_and_postage` in the receipt metadata and review the charge with `navigator project cost
   create --receipt <document-uuid> --occurred-on YYYY-MM-DD` before confirming. Keep the invoice and payment receipt
   linked to the same charge and reuse its cost. If the evidence cannot distinguish a new charge from a duplicate, hold
   the posting for review.

### Synthetic checks

- A completed envelope has both Documents filed and the mailing evidence linked. The filing Task stays open.
- The court accepts the proof. The filing receipt and conformed proof are recorded and the Task is completed.
- The court rejects the proof. The Task stays open with the rejection reason and the next action.
- An invoice and payment receipt match one postage transaction. Both remain on file and there is one Project Cost.

## Open gaps (report each to Navigator by mechanism, no PII)

- Navigator's WA pleading frame may fall short of GR 14. Measure it as above.
