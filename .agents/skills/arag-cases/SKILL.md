---
name: arag-cases
description: >-
  Verify an ARAG CaseAssist referral and its benefits, prepare a covered claim for lawyer filing, or reconcile an ARAG
  remittance to an existing Navigator Project.
---

# ARAG cases

Use the Gmail MCP connector as the only mailbox path for Gmail: search, reading, attachments, labels, drafts, and
archive. Leave every email as an unsent draft for the lawyer to send.

## Sign in

Open the portal with `navigator legal-plans --firm "$firm" portal --plan ARAG open`. It reuses a signed-in browser
session. When the portal asks for sign-in, the lawyer's password manager offers the enrolled account on the approved
origins only. The lawyer enrolls or rotates the account once with `portal --plan ARAG enroll --account <username>`
(`--replace` to rotate) and types the password at the hidden prompt. Never handle, read, or print the password. The
lawyer completes MFA and CAPTCHA.

## Verify the case

Open the ARAG Network Attorney portal through the Firm's authorized session. Use the authenticated case record to verify
the CaseAssist confirmation number, covered person, matter, scope, and current terms. The notification and member ID
help locate the record. Review any deductible, cap, exclusions, or required approval on the current confirmation and
with the lawyer. Keep those details with the private Project or Firm intake. See [the CaseAssist
confirmation](https://www.araglegal.com/case/caseassist-confirmation).

## Referral and engagement

1. Match the exact CaseAssist confirmation and matter facts to the lawyer's authorized Navigator Projects. Confirm
   the Firm, host, participants, and actual representation status. Check live inventory as well as local checkouts. Ask
   the lawyer to resolve competing matches, conflicts, and a proposed new Project before changing records.
2. Record verified coverage in the matched Project. Use the [signer identity skill](../signer-identity/SKILL.md)
   for an authorized engagement. Record the referral, conflicts decision, and lawyer-approved scope through their
   existing Navigator workflows. A referral or prepared engagement letter may still be awaiting acceptance.
3. Leave replies in the original thread as unsent drafts for the lawyer. Use [message
   processing](../message-processing/SKILL.md) to retain authorized originals privately.

For consultations without ongoing representation, verify the live inventory. Use the [Project
workflow](../arag-consult-only/SKILL.md) or the [intake workflow](../arag-consult-unaccepted/SKILL.md).

## Claims

Read `navigator project billing status --project "$project" --host "$host"`. Reconcile the performed work, verified
coverage terms, prior claim entries, and provider evidence. Prepare the claim and required proof in the matched Project.
Check the current provider instructions on certification, deadlines, and permitted amounts. The lawyer reviews the
proposed filing and personally certifies and selects **Submit Claim** in the portal. [ARAG Network Attorney
information](https://www.araglegal.com/attorneys/).

Before the lawyer submits, run `navigator project billing review --claim "$claim"`; add `--by-complaint` when the case
proceeds by complaint without a separate citation, or `--citation <number>`. Resolve each `needs_evidence` item and show
the lawyer the verified amount, fee shape, time difference, other claims on the case, and the evidence ready to attach.
Stop before accepting terms, certifying, signing, or submitting.

After the lawyer submits, save the original confirmation (the email as `.eml`, the downloaded file, or the browser-only
page as a PDF or screenshot) and file it on the claim:

```sh
navigator project billing receipt --claim "$claim" --on "$filed_on" \
  --provider-reference "$reference" --filed-cents "$filed_cents" --file "$confirmation"
```

It records or matches the submission, links the receipt, and completes the filing Deadline. A retry with the same
reference returns the earlier filing. Approval and payment are separate entries.

## Disengagement

Once the lawyer confirms the covered work is complete, draft the letter with `navigator project offboard --outcome
"<verified outcome>" --obligation "<remaining client obligation>"` (or `--no-obligations`). The lawyer edits and sends
it. File the exact sent copy and delivery evidence with `navigator project offboard --sent-letter <pdf>
--delivery-evidence <file> --sent-message <id> --delivered-on <date>`. `navigator project offboard --status` shows the
draft, sent copy, delivery, claims, and closure separately. The matter closes only after delivery is filed.

## Remittances

1. Read the original notice and each remittance line. Match its CaseAssist confirmation number to exactly one
   authorized Project and verify that the claim reference and covered work agree. Use the payment or E-number as
   remittance evidence after the match. If the notice only gives a payment number, look up the underlying case reference
   in the authorized provider record.
2. For a notice covering one matched Project, retain the raw message privately through Gmail MCP and the approved
   local EML handoff. Use `navigator mail parse --host "$host" --project "$project" --visibility internal "$eml"`.
   Verify the original internal document and its Communication, including any attachments authorized for that Project.
   Reuse an existing filing on a retry.
3. Keep unmatched and multi-Project originals in the Firm's approved private records. Any Project receives only
   its authorized line evidence after the lawyer confirms the match. Report the unresolved items privately.
4. Record a payment only after the lawyer confirms the actual received amount, date, claim UUID and remittance
   reference. Reconcile against existing payment entries first, then verify the updated claim status.

```sh
navigator project billing pay --host "$host" --project "$project" --claim "$claim" \
  --on "$received_date" --reference "$remittance_reference" --cents "$received_cents"
```
