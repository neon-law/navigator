---
name: litigation-filing-review
description: >-
  Review litigation papers for filing, challenge grounds for denial, or compare proposed and entered orders. Preserve
  attorney-of-record approval.
---

# Litigation Filing Review

Review a complete litigation filing package before submission. The attorney of record owns the legal judgment, signs off
on the result, and authorizes filing; this review does not replace that.

## Before filing

Do not approve the package until the attorney of record can answer each item from the actual record and current law:

1. **Jurisdiction and posture.** Identify the tribunal, governing jurisdiction, procedural vehicle, pending posture,
   filing deadline, notice basis, and the decision the filing asks the tribunal to make.
2. **Current authority and rules.** Verify every material legal proposition against current primary authority. Check
   the governing procedural rules, local rules, standing orders, and judge-specific requirements in authoritative
   sources. Record the sources and verification date in the matter workspace.
3. **Element-to-proof matrix.** Map each required element or discretionary factor to its governing authority, admissible
   proof, declaration paragraph, exhibit and page, objection risk, and any unresolved proof gap. Argument and unattached
   exhibits are not proof.
4. **Record pinpoints.** Give each material factual proposition a pinpoint citation to a declaration paragraph and, when
   applicable, an exhibit page. Confirm that exhibit labels, cited pages, authentication, and the assembled attachments
   match.
5. **Procedural history.** Disclose and explain adverse procedural history that could affect the requested relief,
   including prior applications and rulings. State its present effect; do not omit, minimize, or bury it.
6. **Relief parity.** Compare the requested relief across the application, memorandum, declaration, stipulation,
   proposed order, and proof of service. Resolve every mismatch in scope, amount, deadline, party, condition, and
   service representation. Mark an inapplicable component explicitly and explain why it is absent.
7. **Shortest plausible denial.** Draft the shortest plausible order or bench ruling that denies the request. Identify
   the missing element, authority, proof, procedure, notice, or proposed-order term that supports it. Close the gap, or
   have the attorney of record expressly accept it, before filing. [[adversarial-review]] runs this red team with the
   Legal Council and rewrites the paper before this gate.

End with a clear attorney-of-record decision: approved for filing, changes required, or do not file. Preserve the review
record in the matter workspace. Keep client names, contact details, matter facts, source PDFs, and legal work product
out of this public repository and any external planning surface.

## Recheck revised papers

When a revision changes a factual claim or citation, reopen the affected finding. Record the exact paragraph or page,
read the surrounding text and sequence, and repeat the check on the revised copy. Carry unresolved findings into the
lawyer's decision. Use the Firm's private review instructions when they apply.

For a PDF that uses the Project Brand's letterhead, use the existing distribution-copy command from the Project
checkout. Supply the approved letterhead reference and review the output against the approved source.

```bash
navigator site document sanitize --project <code> --file <source.pdf> --out <new.pdf> --letterhead <approved.pdf>
```

Run `navigator site document filing-packet-check` on the exact reviewed Document revisions immediately before the
lawyer's filing handoff. When an item changes, record a new review of the current source and its PDF.

## After a ruling

Compare the proposed order line by line with the entered order. Record additions, deletions, changed findings, narrowed
or expanded relief, deadlines, service obligations, and issues the tribunal left unresolved. Capture only reusable
lessons in general guidance or templates. Keep matter-specific facts, source documents, and strategic analysis in the
matter workspace.
