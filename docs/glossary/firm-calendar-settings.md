---
title: "Firm Calendar Settings"
description: >
  Firm Calendar Settings select the Google Workspace mailbox that owns a Firm's Project Calendars.
---

A [Firm](firm.md) Owner reads the shared [Project Calendar](project-calendar.md) mailbox with
`navigator site firm calendar-owner <slug>`. Use `--owner <mailbox>` to select Google Calendar for that Firm with either
mail suite. Use `--clear` to clear shared Calendar ownership. A consumer Gmail account cannot grant Workspace
delegation.

Code: `store::firms::calendar_owner`.

Deadline sync requires the Firm's shared calendar owner. A Firm without a shared calendar can export its recorded
Deadlines as ICS files.

The Owner also sets the [Deadline](deadline.md) buffer, end-of-business time, and category effort defaults in Firm
Settings. These settings apply to internal scheduling independently of Google Calendar enrollment.

The table is `firm_calendar_settings`.

Schema: [`firm_calendar_settings`](../../store/postgres/schema.sql).
