---
name: legalease-claims
description: >-
  Verify billable work, prepare a LegalEASE network attorney claim for filing, or verify its submission in the claims
  portal. Use for attorney billing on an existing LegalEASE case.
---

# File a LegalEASE attorney claim

Use the Gmail MCP connector as the only mailbox path for Gmail: search, reading, attachments, labels, drafts, and
archive. Leave every email as an unsent draft for the lawyer to send.

Use the shared [portal sign-in](../legal-plan-workflows/SKILL.md#sign-in) with `LegalEASE`.

## Match the case and verify the benefit

1. After sign-in, open the [LegalEASE attorney claims portal](https://claims.legaleaseplan.com/attorney/cases). If
   access is unavailable, use verified records and flag anything that still requires a portal check.
2. Match the Plan Case Number from the private Project or referral to **LAMP Case ID** in **Cases** or **Claims**.
   The portal also displays **PASS Case ID**. Confirm the member or beneficiary and matter before using the case. If the
   case is missing, use **Go To LAMP** and **View Cases**, or **View All Cases** in the case acceptance email. Check
   **Accepted Cases** and **Inactive Cases** in LAMP. The claims portal directs attorneys to **Generate Claim Forms** in
   LAMP for missing cases. An empty portal list leaves case and payment status unresolved. For referral notice
   reconciliation, use [legal-plan-acceptance](../legal-plan-acceptance/SKILL.md).
3. Verify the authorized services, applicable rates or flat fees, caps, reimbursable costs, filing deadline, and any
   approval or completion requirements against the case and its current plan instructions. Review earlier claims for the
   same work, including pending claims, and reconcile the remaining allowance. If the portal lacks the instructions,
   check the case's benefit materials or ask the attorney to confirm them with [LegalEASE
   Claims/Reimbursements](https://www.legaleaseplan.com/connect).

## Prepare for attorney submission

1. Reconcile the verified terms against the private matter's time, service, and expense records. Prepare descriptions,
   service dates, units or hours, fee and expense amounts, and a total for documented work that is currently billable.
   Keep entries with missing terms, proof, or prior billing evidence on hold and record why in their private Projects.
2. Check the filing route in the case's authorization. The public provider instructions distinguish LegalGuard claims
   that use a claim form from non-LegalGuard payment authorizations. In LAMP, open **Claim Forms** and look for **Claim
   for Payment** and **Download**. A downloadable form confirms generation. Check the **Claims** view or a provider
   receipt for filing. For a LegalGuard claim, check the case's form and instructions for required fields, supporting
   documents, and certification. The published instructions call for a completed form, a detailed invoice, and evidence
   of the invoiced work. Use only the supporting material required and keep descriptions limited to what the provider
   needs. See [LegalEASE provider instructions and the self-service claim form
   walkthrough](https://www.legaleaseplan.com/page/provider-info).
3. For a preparation request, give the attorney a reviewable claim in the private Project. When portal entry and any
   attachments are authorized, use the matched case and check its values against the prepared claim. Stop at the draft
   or review step if one is available. Otherwise, keep the claim in the private Project. The attorney reviews the amount
   and attachments, makes any certifications, and submits the claim.

Use the shared [claim review](../legal-plan-workflows/SKILL.md#review-before-submission) before submission.

## Verify and file the outcome

After the attorney submits, check the matched case for the claim identifier or receipt, submission date, amount, and
current status. File the original confirmation with `navigator project billing receipt` as the ARAG skill shows; it
accepts an emailed, downloaded, or browser-only receipt. Archive an emailed confirmation once its receipt reads back, as
the `message-processing` skill's **Archive the message** section describes. Report the portal's exact status and confirm
payment separately from approval. After an ambiguous error or timeout, check claim history and receipts before the
attorney retries to avoid duplicate billing.

For closure, use the shared [disengagement steps](../legal-plan-workflows/SKILL.md#disengagement).

Keep claim data, case-specific links, credentials, and portal captures out of shared skills and public repositories.
