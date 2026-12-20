---
title: "Task Event"
description: "An immutable audit entry for a Task change: creation, edit, assignment, state, Resolution, or blocker."
---

Each event names the [Task](task.md), actor, event kind, and before and after values. The kinds are `created`,
`assignee_changed`, `state_changed`, `details_changed`, `deleted`, `resolution_recorded`, and `blocker_noted`. Task
changes retain this history instead of removing a completed Task, replacing its assignment, or overwriting a corrected
or withdrawn Resolution.

Code: `store::tasks::ProjectTaskEvent`.

The table is `project_task_events`.

Schema: [`project_task_events`](../../store/postgres/schema.sql).
