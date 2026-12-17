---
title: "Conformed Copy"
description: >-
  The court-stamped copy of a filed document, which records what was filed and on what date.
---

The court-stamped copy of a filed document, which records what was filed and on what date. It is the court's version,
not the firm's: the submitted revision is what the firm sent, and the conformed copy is what the court accepted.

A conformed copy is filed on its [Project](project.md) as a document of kind `filing` under the slug
`efilings/<transaction id>.pdf`, and its [E-Filing Transaction](e-filing-transaction.md) links it to the submitted
revision. It is never a separate, unlinked upload. A transaction carries one only once its status is `accepted`.

For an accepted copy, Navigator links the verified Project case and the matching Docket Entry. A copy without a court
entry number retains a pending number until the register is read. The transaction reports a review reason when its copy,
case, or stamp needs follow-up. The assigned client sees the numbered entry and exact copy when the Document is shared
with the client and any recorded case and entry stamps agree.
