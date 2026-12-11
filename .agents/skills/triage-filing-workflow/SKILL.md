---
name: triage-filing-workflow
description: Trace a synthetic filing packet through Navigator and route reproducible workflow gaps in Linear.
---

# Triage a filing workflow

Use a synthetic Project and packet to locate the first failing handoff in a filing workflow. Use
[litigation-filing-review](../litigation-filing-review/SKILL.md) for substantive review and the applicable court skill
for portal requirements. Keep triage read-only on live systems. Use fixtures or confirmed staging for trial runs and
simulate filing, signature, and service events. Follow [public contributor safety][safety] before searching or writing
in Linear.

Trace the transitions relevant to the reported problem:

1. **Draft to review.** Identify each item's source revision and filing order. Check that a changed revision invalidates
   stale approval.
2. **Review to readiness.** Check placeholders, required signatures, exhibit references, and which blanks belong to
   the court.
3. **Readiness to distribution.** Check the final artifact against its source revision, format requirements, and PDF
   sanitization through the current Navigator command.
4. **Distribution to filing evidence.** Distinguish submission, acceptance, and return. Verify that the receipt and
   accepted copy link to the exact version when the system supports that link.

For filed Document revisions, run `navigator site document filing-packet-check` to check the manifest against the live
Firm inventory. The reporting command supports the handoff without submitting the packet.

Exercise the reported path first, then vary one input that could hide the failure. For example, replace a reviewed
synthetic draft and check whether the proposed packet still treats the old PDF as ready. Identify downstream symptoms
caused by the same failure. Record what actually ran and where a court, provider, or lawyer decision is still needed.

Search Linear by the failed transition. Reuse a matching issue, route missing instructions to the existing skill, and
use [workflow-to-linear](../workflow-to-linear/SKILL.md) for a distinct product gap. Report the first failure, existing
issue or proposed owner, synthetic acceptance test, and any unverified downstream transitions.

[safety]: ../../../docs/public-contributor-safety.md
