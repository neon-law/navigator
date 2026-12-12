---
name: onboarding-retainer
description: >-
  Write, send, or resume a Navigator onboarding retainer (engagement letter). Follow the one standard sequence from
  legal plan to sent envelope. Verify the exact signing copy, pinned clauses, signer, and live Brand. Compare a
  replacement with the last approved agreement before a lawyer decides how to proceed.
---

# Onboarding retainer

## Choose the payer

| Payer | Letter |
| --- | --- |
| Client | State the lawyer-approved fee, what it covers, and when payment is due. |
| ARAG | Use the ARAG plan terms and the verified CaseAssist number. |
| LegalEASE | Use the LegalEASE plan terms and the verified case number. |

Read `navigator project legal-plan show` for the matched Project. For a plan letter, put the plan name and exact Plan
Case Number in the letter's subject and the first sentence under fees. Compare both with the Project and the plan's
authorization before the lawyer approves the letter. Follow the [shared plan workflow](../legal-plan-workflows/SKILL.md)
and the applicable provider skill to confirm coverage. Hold the letter for lawyer review if the payers or terms differ.

## Prepare the onboarding letter

Every engagement letter is the Project's `drafts/onboarding__letter.md`, a `kind: onboarding` Draft. Write it in these
sections, in this order:

1. Jurisdiction and the responsible lawyer.
2. Scope, with what the engagement excludes.
3. Who the Firm represents, and who it does not.
4. Fee. State who pays, the amount or approved rate, when the client is billed, and how plan limits affect additional
   work. Quote the verified authorization. The lawyer approves any separate fee agreement.
5. Costs. List pass-through expenses, who pays them, and the amount above which the client must approve them. Use the
   lawyer-approved terms even when the plan pays the fee in full.
6. The client's options, including other counsel and not engaging.
7. Each side's duties.
8. The client file.
9. Confidentiality and technology use, including AI. Keep the pinned technology Clause (`{{> technology}}`).
10. Conflicts of interest. Keep the scaffold's shared `engagement_conflicts@1` reference (`{{> conflicts}}`) so
    the letter calls for informed consent confirmed in writing when the applicable rules permit proceeding.
11. Arbitration, through the `engagement_arbitration` Clause the scaffold binds (`{{> arbitration}}`).
12. Ending the engagement.
13. Signatures: `By: {{firm.signature}}` / `Date: {{firm.date}}`, then `By: {{client.signature}}` /
    `Date: {{client.date}}`.

The workflow ends `generate_pdf__engagement_pdf` → `pdf_persisted: sent_for_signature__pending`, and that state ends
`signature_received: END` and `signature_declined: END`. A freshly scaffolded letter already carries both; keep them.
The gate refuses an onboarding Draft without `{{client.signature}}` or without the signing state (`N136`). Never replace
a signature placeholder with a blank underscore line: the envelope then has no client signer.

Run these steps in order, and stop at the first one that fails:

1. For a legal-plan matter, record the plan terms: `navigator project legal-plan set` with the verified authorization.
2. Write the letter from the sections above.
3. `navigator project gate`. Fix every error before going on.
4. Push the Project repository (the push-changes skill).
5. `navigator project onboard --delivery emailed`.
6. `navigator site notation fill <notation-id>` with the remaining answers.
7. `navigator site notation approve <notation-id>` once the lawyer has reviewed the rendered letter.
8. `navigator notation envelope prepare <notation-id>`. This creates an unsent DocuSign draft.
9. `navigator notation envelope status <notation-id>`. Confirm it lists the client signer at the client's verified
   address ([signer identity](../signer-identity/SKILL.md)). Stop if it does not.
10. The lawyer approves the document, recipients, and signing fields, using the sender view.
11. `navigator notation envelope send <notation-id>`.
12. `navigator notation envelope status <notation-id>`. Record the envelope ID and status.

## Verify the source and review copy

- Resolve the exact Project, owning Firm and current Brand from the authorized Navigator record. Start from the
  approved Notation and its source version. Use an editable Word copy for lawyer review when needed, then read the
  rendered PDF and the document shown in the sender view. Check the current letterhead, office and recipient against the
  Project. Route a Brand or rendering mismatch to the lawyer before sending.
- Verify the technology and arbitration Clause codes and pinned versions on the Notation. Check the filled-in
  language in the PDF against the approved Clauses, including governing jurisdiction and arbitration seat. The lawyer
  can request regular-weight jurisdiction text as a presentation change. Confirm that this preserves the exact approved
  wording and inputs. Reopen review if a Clause or its inputs change.
- Match the person's signing address to their verified inbound correspondence and the current envelope recipient
  list using [signer identity](../signer-identity/SKILL.md). Check all required signers and signing fields. A
  placeholder or conflicting address requires the lawyer's decision before continuing.
- When a recovery or fee is at issue, reconcile gross recovery, approved expenses, the fee basis and amount,
  and net client proceeds. Show the calculation, expense treatment, and source reference using the exact approved terms.
  Flag conflicting calculations or missing expense evidence for the lawyer before review.

## Resume what is already open

Read the existing Notation and recorded envelope state with the installed `navigator notation envelope status` or
`navigator project envelope status` command. Use `navigator project envelope read` to resolve an existing provider
envelope within the owning Firm. Inspect status and signer steps before preparing any new envelope.

| State | Decision |
| --- | --- |
| Draft, queued or awaiting signatures | Resume the existing Notation or envelope. Verify its next step. |
| Signed or completed | Verify the signed PDF and Certificate of Completion. Route amendments to the lawyer. |
| Voided, declined or expired | Record the actual state and route any proposed replacement to the lawyer. |
| Stale render | Do not prepare an envelope. With the lawyer's approval, supersede the Notation, then onboard again. |
| Missing or conflicting evidence | Verify the Notation, envelope ID and source copy with the lawyer. |

A stale render reports `template_stale: true` in `navigator project notations`, and envelope preparation refuses it with
`render_stale`. Void any envelope on it with `navigator notation envelope void <notation-id> --reason <reason>`,
supersede it with `navigator site notation supersede <notation-id>`, and run `navigator project onboard` again.

## Compare before replacing

Place the last approved PDF, its source and verified signers beside the current envelope's document and state and the
proposed replacement. Record the source version and envelope ID privately. Show which scope terms would be superseded,
any competing fee language or addenda, and which existing signatures would need to be obtained again after a void. If
one copy or signer record is missing, record the gap and hold the change for lawyer review.

The lawyer decides whether to resume, amend, void, or replace after seeing that comparison. Only the lawyer gives
approval to void a specific eligible envelope or dispatch an approved signing copy. Verify the provider state after any
approved action. Keep the exact approved PDF and Clause versions in the private Project. Use Navigator for filing any
authorized original or proof.

Use Gmail MCP as the only mailbox path for Gmail search, reading, attachments, labels, drafts, and archive.

Use the designated Outlook mailbox for Microsoft 365 matters. Keep composed email unsent for the lawyer.
