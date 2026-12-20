---
title: "Task"
description: "Work to do on a Project, tracked with a due date and a workflow state."
---

Assignable work on a [Project](project.md), such as drafting a motion, preparing for a consultation, verifying a filing,
or following up on a release handoff. Its optional `due_on` date comes from the work plan; the filing due date or
scheduled consultation it prepares for is a [Deadline](deadline.md).

Code: `store::tasks::ProjectTask`, `store::tasks::TaskState`, `cli::projects::task::TaskCmd`,
`store::task_calendar::reconcile`.

- **State.** `todo` → `in_progress` → `done`, one step at a time; a done Task keeps its row. The only step back is the
  check-off Undo: for five minutes, the person who marked a Task done may return it to the state it left, audited as a
  `state_changed` [Task Event](task-event.md). After that, create a new Task if work returns.
- **Resolution.** A done Task may carry an outcome (`completed`, `already_done`, `superseded`, or `no_action_needed`), a
  short explanation, and evidence links to a Document, Notation, Deadline, or Communication on the same Project;
  evidence from any other Project is refused. It is saved in one audited write with the state change. A correction
  replaces it and records `resolution_recorded`; an Undo clears it; Task Events keep every earlier Resolution.
- **Blocker.** An open Task may carry what stands in the way and, optionally, the next action. Saving or clearing it
  changes neither state nor due date and records `blocker_noted`. Reaching done clears it.
- **Assignment is participant-only.** `assignee_id` names a [Person](person.md) who already holds a participation row
  on the same Project; the store and its foreign key both enforce it.
- **Deletion** removes a Task from the portal, agenda, and handoffs but keeps the row. Every change records the actor
  and before and after values in immutable [Task Events](task-event.md).
- **Filing.** A Task that prepares a court paper may carry the same `filing` record a Deadline carries.
- **Handoff.** An internal Task with a responsible role and optional references to an internal Communication, a
  Deadline, or a bare engineering issue identifier.

The CLI and where Tasks show are in [Deadlines, Tasks, and calendars](../deadlines.md#tasks).

The table is `project_task`.

An open Task with a due date shows on its matter's Google Calendar as a free all-day item, unless the matter keeps its
Tasks off the calendar.

The table is `project_task_calendar_opt_out`.

A Task has no reminder until one is chosen: up to five, at most four weeks before, written to its Google Calendar event;
a change a lawyer makes there is adopted back.

The table is `project_task_reminders`.
