---
title: "Attorney Calendar"
description: "An Attorney Calendar is a Google Calendar id recorded on a Person for free/busy or their own events."
---

One Google Calendar id recorded on a [Person](person.md): the `primary` calendar, extra `freebusy` calendars, or a
private booking calendar. A lawyer-tier sign-in records the Person's Workspace address as `primary` when none is
recorded; a consumer Gmail address is never recorded. The Google OIDC subject on [Person External
Identity](person-external-identity.md) identifies the Person and is not a calendar id. The shared [Project
Calendar](project-calendar.md) remains the matter calendar.

Code: `store::attorney_calendars::AttorneyCalendar`, `store::attorney_calendars::CalendarKind`,
`store::attorney_calendars::booking::reconcile`, `cli::projects::calendar::PersonalCalendarArgs`.

- **Event details** use the events scope and only for the signed-in Person's primary calendar, in a lawyer-tier
  session with calendar access in a Firm. Free/busy for other Firm participants uses the free/busy scope and returns no
  event details.
- **Shared availability.** Navigator also checks the Project Calendars of eligible open Project assignments in the
  authorized Firm, after verifying the recorded id and Project code in the owning Firm's Workspace. They contribute busy
  intervals or access gaps without disclosing another Project's calendar id or titles.
- **A gap is never an empty busy list.** A calendar the delegation cannot read is a gap naming the Person, the role,
  and the missing share or scope.
- **Booking calendar.** A separate private secondary calendar onto which DBOS writes private `Busy` holds (no guests,
  reminders, or matter details) from the attorney's eligible open Project Calendars, so a booking link avoids them. It
  stays out of Navigator's own availability reads.
- Calendar coordinates stay off the Project participant list; a caller outside the Firm that owns the Workspace cannot
  read them.

The CLI and booking setup are in [Deadlines, Tasks, and calendars](../deadlines.md#attorney-calendars).

The table is `person_calendar`.
