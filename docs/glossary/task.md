---
title: "Task"
description: "Work to do on a Project, tracked with a due date and a workflow state."
---
Assignable work on a [Project](project.md), such as drafting a motion or preparing for a client consultation. Give each
Task a due date based on the work plan. The filing due date or scheduled consultation is a [Deadline](deadline.md) on
the docket. Review open Tasks daily and when the plan changes. Record new work and progress in Navigator so the portal
shows the current work plan.

**Due date.** Navigator stores an optional calendar date in `due_on`. The Project's Tasks tab and workspace Tasks list
show that date, and the Project Overview shows the earliest due date among open Tasks. Tasks appear in the agenda and
work lists.

**CLI.** Run `navigator project task list` from a Project checkout, or supply `--project` with the Project code or UUID.
Create a Task with `navigator project task create --title "Draft motion" --due-on 2026-12-03`. Use its Task UUID with
`task assign`, `task start`, or `task complete`. The commands use the signed-in Navigator site and print JSON.

**State.** A done Task keeps its row. The state moves one step at a time from `todo` to `in_progress` to `done`, and the
row retains its history. Reopening a done Task is not offered in v1; a new Task expresses work that came back.
**Assignment is participant-only.** `assignee_id` names a [Person](person.md) who already holds a participation row on
the same Project. The store refuses an outsider with a typed denial, and the database refuses one with a foreign key —
an assignee cannot be a Person the matter has never seen. **Every mutation is audited.** Create, assignment, and state
change each append a `project_task_event` — the actor, the event kind, and the row before and after. The database itself
refuses a write that carries no audit context, and the event log is immutable. This is the `project_costs` pattern: the
table, not the caller, keeps the record honest. **Storage.** `project_task` is PostgreSQL-native (`store/src/tasks.rs`)
— a net-new table with no Surreal source. The Project must already be mirrored to PostgreSQL before it can hold Tasks.
Schema: `store/postgres/migrations/20261030120000_create_project_task.sql`.

The table is `project_task`.

A handoff is an internal Task with a responsible role and optional references to an internal Communication, a Deadline,
or a bare engineering issue identifier. Review and save one note on the Project's Tasks tab. Pending handoffs appear at
the top of the firm workbench and in the firm-side agent's `project_status` result. A release trigger becomes ready to
retry when the installed Navigator release meets it. The trigger is evaluated on read. Completing the Task resolves the
handoff and keeps it in Project history.
