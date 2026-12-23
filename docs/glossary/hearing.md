---
title: "Hearing"
description: "A Hearing is a court appearance recorded as a timed Deadline in Navigator."
---

A court appearance recorded as a [Deadline](deadline.md) with the hearing role, shown as a timed [Event](event.md) on
the shared [Project Calendar](project-calendar.md). It records the start, the court's time zone, and any known duration
and location, and reserves Busy time for the hearing plus the Firm's scheduling buffer.

Code: `model::project_deadlines::Hearing`, `model::project_deadlines::HearingAttendance`,
`store::hearing_work::coverage`, `cli::projects::deadline::appearance::run`.

- **Attendance.** Remote when the source authorizes it; in person with a reason and travel time; unknown while the
  court's instructions are unverified. A hearing published with unknown attendance gets a linked Task asking the
  reviewer to confirm the instructions, due before any verified request cutoff.
- **Limits.** The Firm's hearing buffers and per-attorney daily limit apply to a proposed or revised slot before
  publication.
- **Coverage.** The responsible lawyer can offer coverage to a participating lawyer; it stays proposed until that lawyer
  accepts, and a rescheduled Hearing needs acceptance for its new schedule.
- **Objectives and report.** The responsible lawyer records one to three objectives beforehand. The lawyer who appeared
  files the outcome: who appeared, the result of each objective, and the court's decision. A next date stated in court
  enters Court date review as unverified.
- **Client access** follows the Project's Brand and the Deadline's client visibility.

Commands, the Court Dates board, and hearing policy are in [Deadlines, Tasks, and calendars](../deadlines.md#hearings).
