---
name: legal-plan-workflows
description: >-
  Sign in to a Legal Plan portal, review a prepared claim with the lawyer, or disengage from a completed plan matter.
  Use the provider's skill for case matching, plan terms, claims, and remittances.
---

# Legal Plan workflows

Use the Gmail MCP connector as the only mailbox path for Gmail search, reading, attachments, labels, drafts, and
archive. Leave all email as unsent drafts for the lawyer to send.

## Sign in

Set `$plan` to `ARAG` or `LegalEASE`. Run `navigator legal-plans --firm "$firm" portal --plan "$plan" open` to reuse the
authorized browser session. When prompted, the lawyer's password manager offers the enrolled account only on approved
origins. The lawyer enrolls or rotates the account with `portal --plan "$plan" enroll --account <username>` under the
same Firm command. To rotate, add `--replace`. The lawyer enters the password at the hidden prompt and completes MFA or
CAPTCHA. Keep credentials out of conversation and logs.

## Review before submission

Run `navigator project billing review --claim "$claim"` before the lawyer submits. Add `--by-complaint` when the case
proceeds by complaint without a separate citation, or `--citation <number>`. Resolve each `needs_evidence` item and show
the lawyer the verified amount, fee shape, time difference, other claims on the case, and the evidence ready to attach.
Leave acceptance of terms, certification, signing, and submission to the lawyer.

## Disengagement

Once the lawyer confirms the covered work is complete, prepare the letter.

```sh
navigator project offboard --outcome "<verified outcome>" --obligation "<remaining client obligation>"
```

Use `--no-obligations` if the lawyer confirms that nothing remains. The lawyer edits and sends the letter. File the
exact sent copy and delivery evidence.

```sh
navigator project offboard --sent-letter <pdf> --delivery-evidence <file> \
  --sent-message <id> --delivered-on <date>
```

Read `navigator project offboard --status` for the draft, sent copy, delivery, claims, and closure. Before routine
closeout, file the delivery evidence and verify the full balance due on each Legal Plan Claim has been received.

While a claim balance is pending, keep the Project open and record a private payment follow-up on the Project. A
remittance notice alone or a partial payment leaves that follow-up open. Confirm that a deposit posted and match it to
the claim. Use `navigator legal-plans payments match` to match a payment notice's lines to their claims by claim number
and record them, or `navigator project billing pay` for a payment with no Explanation of Payment. Read back the
remaining balance with `navigator project billing`. Clear the payment follow-up once verified receipts cover the amount
due. Refer unresolved exceptions to the lawyer before closing.
