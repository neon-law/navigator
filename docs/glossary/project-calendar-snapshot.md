---
title: "Project Calendar Snapshot"
description: "The court dates on a matter's Google Calendar as last synced, kept so a page never waits on Google."
---

A snapshot holds the hearings, arraignments, and trials on one [Project Calendar](project-calendar.md), from a year back
to five years ahead, and the time it was read. A private event is kept without its title. The Court Dates page reads
snapshots and shows when they were last synced.

The `ProjectCalendarSnapshot` workflow replaces every snapshot of a Firm each hour, and when a lawyer selects **Sync
now**. A calendar that cannot be read keeps its last snapshot. The page names a matter whose snapshot is missing or more
than two hours old.

Code: `store::project_calendar_snapshot`.

The table is `project_calendar_snapshot`.
