---
title: "Project Calendar Event Link"
description: "A Project Calendar Event Link records which Google Calendar event mirrors which deadline or task."
---

The [Project Calendar](project-calendar.md) syncs both ways. A date, time, title, reminder or note changed in Google
Calendar is applied to the deadline or task, and a change in Navigator is written to the event. When both sides changed
since the last sync, the later change stands.

Navigator records the link each time it sees or writes an event, and drops it when Navigator itself removes the event. A
linked event that Google reports deleted while its deadline or task is still open was deleted in Google Calendar. The
deadline is cancelled and the task checked off, each with a note saying so, and its history names Google as the source;
a lawyer can reopen the deadline. A deadline or task changed in Navigator after the deletion is newer and gets a new
event. A trial day changes only through a Deadline Proposal, so its event comes back.

The table is `project_calendar_event_link`. Its key is the Calendar ID and the provider event ID.
