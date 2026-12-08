---
name: arag-consult-only
description: >-
  Wind down a consultation-only ARAG case with an existing Navigator Project after the lawyer confirms that no ongoing
  representation was accepted. Use arag-consult-unaccepted for consultations without a Project.
---

# Wind down an ARAG consultation Project

Use the Gmail MCP connector as the only mailbox path for Gmail: search, reading, attachments, labels, drafts, and
archive. Leave every email as an unsent draft for the lawyer to send.

Match the exact CaseAssist confirmation, Firm, Project and consultation. Use [ARAG cases](../arag-cases/SKILL.md) to
verify current coverage and preserve the original evidence.

1. Confirm with the lawyer that the work ended at the consultation. Read the engagement and envelope records.
   A signed letter, work beyond the consultation, or conflicting evidence requires the lawyer's decision before using
   this workflow. If an unsigned envelope is still active, the lawyer decides whether to void it and handles that in the
   provider. Verify the resulting state before preparing a replacement or closing the Project.
2. Draft the lawyer-approved status or non-engagement message in the existing thread through Gmail MCP. Name any
   verified next action and operative deadline the person still needs to address. Use the [email draft
   skill](../email-draft/SKILL.md) and leave the draft unsent for lawyer review and delivery.
3. Verify whether the completed consultation is billable under the current ARAG confirmation and the lawyer's
   approved terms. Prepare only the performed consultation, using the verified work date and any documented duration or
   fee evidence. The lawyer certifies and personally submits the claim. Record the actual filing and preserve the
   receipt through the [ARAG cases skill](../arag-cases/SKILL.md).
4. Close the Project only on the lawyer's direction after recording the decision and verifying any required
   communication, claim evidence or handoff. Use `navigator project close --help` and the normal lifecycle command with
   the lawyer-approved reason, effective time and Project checkout. Verify the live closed status and retained internal
   record. Carry remaining internal follow-ups as Tasks and binding dates as Deadlines.
