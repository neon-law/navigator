---
title: "Hearing"
description: "A Hearing is a court appearance recorded as a timed Deadline in Navigator."
---

A Hearing is a type of [Deadline](deadline.md) and appears as a timed [Event](event.md) on the shared [Project
Calendar](project-calendar.md). Record the start, the court's time zone, and any known duration and location. The
calendar reserves Busy time for the hearing and the Firm's scheduling buffer.

Record attendance with the reviewed hearing details. Use remote attendance when the source authorizes it, record a
reason and travel time for in-person attendance, and use unknown while the court's instructions are unverified. When a
hearing with unknown attendance publishes, a linked Task asks the reviewer to confirm the instructions. A verified
request cutoff sets the Task's due date before the cutoff.

`navigator project deadline appearance-plan <deadline-id>` shows the recorded hearing, responsible Person, citation,
attendance mode, and request cutoff. Registration depends on the court’s provider and requires confirmation.

The Firm Owner configures hearing buffers and the per-attorney daily limit with `navigator site firm hearing-policy`.
The Deadline brief and dated agenda show each hearing's mode and the daily count. The configured limits apply to a
proposed or revised slot before publication.

Open **Hearings** in the lawyer workspace or run `navigator project deadline coverage --json` for upcoming court
appearances on visible matters in the current Firm. The board defaults to 14 days in court-local time. It marks
conflicts against the hearing buffer, pending Court date review, and court events on a Project Calendar without a linked
Deadline. A calendar read failure leaves the recorded dates visible and identifies the missing coverage.

The responsible lawyer can offer coverage to a participating lawyer from the Hearing page. Coverage stays proposed until
that lawyer accepts. Home, Calendar and the coverage board show the current assignment. A rescheduled Hearing requires
acceptance for its new schedule.

Open a recorded Hearing from the board, the Project's Deadline list, or the Navigator calendar. The page shows the
recorded attendance details, their sources, and prior appearances from the docket. Client access follows the Project's
Brand and the Deadline's client visibility.

The responsible lawyer records one to three objectives before the hearing. After the appearance, the lawyer who appeared
files the outcome from the Hearing page. The report records who appeared, the result of each objective, and the court's
decision. A next date stated in court enters Court date review as unverified. The report appears in the Hearing history,
and the Activity Log records its filing date.

`navigator project deadline objectives` and `navigator project deadline report` accept `--dry-run` and return JSON. Use
each command's `--help` for its inputs.
