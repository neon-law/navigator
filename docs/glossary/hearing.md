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
attendance mode, and any request cutoff. The plan is a read of Navigator’s evidence. Registration depends on the
court’s provider and requires its own confirmation.

The Firm Owner configures hearing buffers and the per-attorney daily limit with `navigator site firm hearing-policy`.
The Deadline brief and dated agenda show each hearing's mode and the daily count. The configured limits apply to a
proposed or revised slot before publication.
