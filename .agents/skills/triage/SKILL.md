---
name: triage
description: >-
  Run the attorney's matter-by-matter review across the Navigator workspace: release deployment, inbox filing, deadline
  protection, reviewed client drafts, matter overview PDFs, and billing preparation. Invoke with /triage.
---

# Matter triage

Run from the lawyer workspace. Read its instructions, each checkout's contract, and the owning Firm's rules. Keep a
private progress ledger outside Git. Key it by host and Project, then by message ID, reviewed revision, draft ID, and
billing reference as applicable. On resumption, verify existing results before writing. Track the evidence and the
unresolved question for each matter. Revisit a matter whenever new evidence changes a deadline, draft, summary, or
billing decision.

Work across these activities in the order each matter needs. An imminent deadline takes priority over release or filing
work. Verify prerequisites before each dependent action.

## Workspace and release

Inventory live Projects and the immediate checkout manifests. Distinguish clients, pitches, closed matters, and staging
samples. Use the requested published release and the matching CLI. Follow `navigator-fleet-bump` through signed review,
required checks, merge, exact-revision deployment, and configured mirror verification. Preserve unrelated changes.
Record deployment links and failures individually.

## Correspondence

Page through every inbox the workspace uses, including read messages. The Gmail MCP connector is the only way agents
touch a Gmail mailbox. When a Brand's mailbox is not Gmail, follow that Firm's own mailbox skill. Match case numbers,
participants, and content before filing. Complete unambiguous matches without asking; queue ambiguous ones for the
lawyer. Save each original in the git-ignored `mail/`, file it with the Navigator CLI, and verify the internal document,
Communication, thread evidence, and dated pointer. Commit only reviewed pointers to the private matter review. Archive
each filed message as the `message-processing` skill's **Archive the message** section describes. Leave a message in the
inbox only while its match waits for the lawyer, and list each one in the handoff with its reason.

## Dates and deadlines

Review court notices, IEP invitations, agreements, communications, and current Navigator Deadlines before drafting.
Verify the time zone, source, date changes, and calendar coverage. Escalate imminent dates immediately, including dates
that precede a proposed client response period. Record duplicate-free Deadlines, record the work as Tasks, and identify
any failed calendar sync.

## Client drafts

Prepare one unsent client update per client on the relevant matter thread. Resolve any cross-matter or multi-client
confidentiality question first. Verify the lawyer from `navigator site whoami`. Route internal review copies to the
lawyer's project-specific plus address. When changing a dedicated placeholder, preview the same-Person update and
preserve every other field. Keep real client contact information, the lawyer's shared login, and signature recipients
distinct.

Lead with the decision, the next deadline, and the action needed. Give inactive clients 30 days from the actual notice
before considering closure. Preserve earlier obligations and get the lawyer's direction before closing. For signature
requests, identify the instrument, version, signer, capacity, recipient, and open questions. For a disputed agreement,
request the executed copy and the factual basis for reliance. Apply `legal-council`'s Capricorn and Scorpio passes for
terseness, and keep council notes internal.

## Opposing counsel

Prepare a single opposing communication only when the record supports a concrete ask. Check representation, counsel,
recipients, authority, and thread. Protect privileged facts. Inspect the saved draft for sender, recipients, threading,
attachments, and one intact Firm signature. Reuse a matching draft. Every composed email stays unsent for the lawyer to
send personally.

## Matter overviews

Save a separate, privileged `<PROJECT_NAME>.pdf` in the lawyer's Downloads folder for each matter. Cover the client and
scope, current posture, evidence, dated deadlines with sources, upcoming work, decisions, correspondence, and billing
status. Label uncertainties and the as-of date. Verify the file opens, its content matches the matter, and the rendered
pages are readable. Resolve filename collisions before replacing a file.

## Billing

Review the signed terms, payer, coverage, approved time, prior claims, and invoices. Verify the consultation date and
actual duration from the record or the attorney. Check for an existing entry. Search the sending mailbox for a carrier
invoice or submission even when the Navigator invoice register is empty. Record 0.5 hour or more only for consultation
time the evidence supports. Prepare the correct draft invoice or legal-plan claim for eligible services (`arag-cases`,
`legalease-claims`). Verify amounts, supporting documents, and duplicate status. Ask before submitting, invoicing by
email, or charging. The attorney sends all email personally.

## Handoff

Report completed and outstanding outcomes per matter, with artifact locations, exact blockers, and decisions needed.
Keep private records and matter identifiers out of shared skill text and issue trackers. Advance independent matters
while waiting.
