---
title: "Deadline mirror"
description: "The Google Calendar events the nightly reconcile keeps aligned with a matter's Deadlines."
---

The one-to-one copy of a matter's [Deadline](deadline.md) rows as events on its shared matter
[Calendar](project-calendar.md), and the nightly reconcile that keeps the copy honest. A missed deadline is a
malpractice event, not a backlog item, so the date lives in two places on purpose: the [Project](project.md) row is the
record of what binds, and the calendar event is where the working day actually gets looked at. The mirror is what stops
the two from drifting apart silently.

The mirror and ICS export put the Project code first, followed by a colon, a known category label, and the action. Civil
dates appear as all-day events. The description shows any supplied cutoff and the internal submit-by target. An open
timed appearance holds Busy time for its scheduled duration plus the Firm buffer on both sides. The recorded start
appears in the description and the supplied address appears in Location. An open timestamp-only due date can hold one
Busy minute. All-day filing dates show as Free. Open court Deadlines carry popup reminders seven, three, and one day
before, plus any distinct internal lead. Google reminder settings are personal to the calendar user.

The mirror records the Deadline ID, a hash of its source fields, and a fingerprint of the event Google returned after
the last write. Before updating or deleting the event, Navigator checks that fingerprint and sends Google the version it
just read. The sync runs both ways: when the event changed in Google, the later change stands. A date, time, title or
note changed in Google after the Deadline last changed is applied to the Deadline; otherwise Navigator's version is
written over the event. An older event without a fingerprint gives up only its date, since its description cannot be
told apart from a lawyer's notes. An event deleted in Google cancels its Deadline with a note, unless the Deadline
changed afterward; see [Project Calendar Event Link](project-calendar-event-link.md). Guests, a call link or attachments
a lawyer adds to a mirrored event stay on it through every write. An unmarked event that carries meeting material may be
someone else's meeting and is never adopted or written. The mirror reconciles upcoming invitations against the [Project
Calendar](project-calendar.md) setting and explicit event guest choices.

For a verified event, completing its Deadline marks the title as complete and clears its guests and reminders.
Cancelling or removing the Deadline clears its event. A sync with no changes leaves the event alone.

Reconciliation runs three ways, all through the same engine. The `navigator project deadline sync` verb drives the
portal's `POST /app/api/integrations/calendar/deadline-mirror` door for one matter; a nightly workflow at 04:03 UTC
walks every open matter under a durable execution, one checkpointed step per matter, so one unreachable calendar cannot
stall the night; and both accept a dry run that plans the inserts, patches, and deletions without making them. The
applied pass ensures the Project Calendar exists and verifies its private access before reconciling invitations. The
[membership job](project-calendar.md) grants calendar access. A missing recorded calendar is reported for review. The
nightly workflow is opt-in by deployment setting. Live writes against Google Calendar require domain-wide delegation for
the calendar scope.

Every outcome other than `mirrored` and `skipped_closed` means requested writes did not happen, and the verb exits
nonzero with the next step. `calendar_unprovisioned` says the matter has no recorded calendar and the provider refused
to create or adopt one; `provider_unauthorized` says Workspace refused the delegated owner; `provider_unavailable` is a
failure a retry clears; `mirror_incomplete` lists each refused row. A dry run of a matter with no calendar asks the
provider first, so a plan the provider would refuse fails the same way. A retry is always safe: each event carries its
Deadline id, so a second pass patches rather than duplicates.
