---
title: "Closeout Check"
description: >-
  A Closeout Check is one of two derived facts about a matter at its close: billing complete and testimonial complete.
---

A **Closeout Check** is one of two facts derived for a [Project](project.md) when it closes. Neither is stored; each is
read from the records that hold it, so it turns complete as soon as those records do.

Code: `store::closeout_checks::CloseoutChecks`.

- **Billing complete**: something was billed (an issued [Matter Invoice](matter-invoice.md) or a [Legal Plan
  Claim](legal-plan-claim.md)) and nothing is left to bill or collect: no [Work In Progress](work-in-progress.md), no
  [Outstanding Balance](outstanding-balance.md), no pending, draft or disputed invoice, every Legal Plan Claim approved
  or denied, and every approved amount received.
- **Testimonial complete**: a [Testimonial](testimonial.md) is recorded for the Project.

The lawyer's Projects list shows both checks beside each closed matter, with what still holds billing open in the
billing check's hover text. `navigator project status` prints them, and `navigator project close` warns about any that
are not complete. Before routine completion, Navigator requires an ARAG or LegalEASE claim decision and confirmed net
receipts covering any approved amount. A payment reversal restores the unpaid balance. Withdrawals and declined pitches
can close with either check open.

- Vocabulary: [`store::closeout_checks`](../../store/src/closeout_checks.rs)
