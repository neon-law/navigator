---
title: "Certified Mail"
description: "The workflow prefix certified_mail records a lawyer-driven outbound certified-mail submission."
---

The workflow prefix `certified_mail` records a lawyer-driven outbound certified-mail submission. It is an outbound
submission step and must sit behind [Lawyer Review](lawyer-review.md). See
[`notation-authoring`](../notation-authoring.md#what-runs-after-intake--the-step-registry) and
[`workflows::step::STEP_PREFIXES`](../../workflows/src/step.rs).

Code: `workflows::step::STEP_PREFIXES`.

After the lawyer sends the job and the packet and vendor reply are filed, record the proof with `navigator project
communication mailing-proof`. Link the sent packet Communication, the vendor reply Communication and its internal PDF
receipt Document. Record the article number and actual mailing date from the receipt. For a mailing receipt, supply the
delivery check date to create a Task. A return receipt or an unclaimed return records another piece of proof on the same
sent packet.
