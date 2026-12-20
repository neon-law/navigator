---
title: "Trademark Filing Run"
description: "A Trademark Filing Run is the resumable workflow that takes one trademark application to signature."
---

A Trademark Filing Run takes one [Trademark Application](trademark-application.md) from `check` to the drafted invoice.
`navigator project trademark file <path>` runs its steps in order and records each completed step in the application's
`filing` block, so an interrupted run resumes at the step it stopped on:

1. `check`: the offline rules pass with no error finding.
2. `sheet`: the Trademark Center input sheet is staged under `documents/Work Product/Trademarks/`, and every specimen's
   bytes are present.
3. `entry`: Trademark Center is filled, field by field in sheet order, up to the signature screen. The run stops there.
   The signatory signs, and the lawyer pays and submits; Navigator never signs, pays, or submits.
4. `submission`: `--serial` and `--receipt` record the serial number and stage the filing receipt as an internal
   document.
5. `import`: the TSDR record is imported and its Deadlines are queued on the court-date review queue, once.
6. `task`: a [Task](task.md) to check the USPTO status is opened.
7. `invoice`: the `navigator project invoice create` command for the fee quote is offered for review, then `navigator
   project invoice send`.

Code: `cli::projects::trademark_filing::import`, `cli::projects::trademark_filing::file`.

The browser entry follows the `trademark-center-filing` Agent Skill.
