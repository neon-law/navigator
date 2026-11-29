---
title: "Firm Calendar Settings"
description: >
  Firm Calendar Settings select the Google Workspace mailbox that owns a Firm's Project Calendars.
---

A Firm Owner reads the shared [Project Calendar](project-calendar.md) mailbox with `navigator site firm calendar-owner
<slug>`. Use `--owner <mailbox>` to select Google Calendar for that Firm with either mail suite. Use `--clear` to clear
shared Calendar ownership. A consumer Gmail account cannot grant Workspace delegation.

When the Firm has no shared owner and the Project has no recorded calendar, a participating lawyer's explicit `navigator
project deadline sync` mirrors open timed Deadlines to their verified Workspace primary calendar. A scheduled sync uses
the shared Project Calendar.

The Owner also sets the [Deadline](deadline.md) buffer, end-of-business time, and category effort defaults in Firm
Settings. These settings apply to internal scheduling independently of Google Calendar enrollment.

The table is `firm_calendar_settings`.

Schema: [`firm_calendar_settings`](../../store/postgres/schema.sql).
