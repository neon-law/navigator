---
title: "Deadline mirror"
description: "The Google Calendar events the nightly reconcile keeps aligned with a matter's Deadlines."
---

The one-to-one copy of a matter's [Deadline](deadline.md) rows as events on its shared [Project
Calendar](project-calendar.md), and the reconcile that keeps the copy honest. A missed deadline is a malpractice event,
so the date lives in two places on purpose: the [Project](project.md) row is the record of what binds, and the calendar
event is where the working day gets looked at. The mirror stops the two from drifting apart silently.

Code: `store::deadline_calendar::reconcile`, `store::deadline_calendar::MirrorOutcome`, `cli::projects::deadline::sync`.

- **Shape.** Civil dates are all-day events and show as Free. An open timed appearance holds Busy time for its duration
  plus the Firm buffer on both sides; an open timestamp-only due date can hold one Busy minute. Open court Deadlines
  carry popup reminders seven, three, and one day before, plus any distinct internal lead.
- **Two-way sync, later change wins.** The mirror records the Deadline ID, a hash of its source fields, and a
  fingerprint of the event Google returned after the last write, and checks that fingerprint before updating or deleting
  the event. A date, time, title or note changed in Google after the Deadline last changed is applied to the Deadline;
  the lawyer's rewritten description stays on the event until the Deadline's notes change in Navigator. [Project
  Calendar Event Links](project-calendar-event-link.md) let it process deletions.
- **Status.** Completing a Deadline marks a verified event's title complete and clears its guests and reminders.
  Cancelling or removing the Deadline clears its event. A sync with no changes leaves the event alone.
- **One engine.** `navigator project deadline sync` drives `POST
  /app/api/integrations/calendar/deadline-mirror` for one matter; a nightly workflow at 04:03 UTC walks every open
  matter, one checkpointed step per matter, so one unreachable calendar cannot stall the night; both accept a dry run. A
  retry is always safe: each event carries its Deadline id, so a second pass patches rather than duplicates.
- **Failure is loud.** Every outcome other than `mirrored` and `skipped_closed` means requested writes did not happen,
  and the verb exits nonzero.

Outcomes and operation are in [Deadlines, Tasks, and calendars](../deadlines.md#deadline-mirror).
