---
title: "Task"
description: "Work to do on a Project, tracked with a due date and a workflow state."
---
Assignable work on a [Project](project.md), such as drafting a motion, preparing for a consultation, verifying a filing,
or following up on a release handoff. Give each Task a due date based on the work plan. The filing due date or scheduled
consultation is a [Deadline](deadline.md) on the docket. Review open Tasks daily and when the plan changes. Record new
work and progress in Navigator so the portal shows the current work plan.

**Due date.** Navigator stores an optional calendar date in `due_on`. The Project's Tasks tab and workspace Tasks list
show that date, and the Project Overview shows the earliest due date among open Tasks. Tasks appear in the agenda and
work lists.

**CLI.** Run `navigator project task list` from a Project checkout, or supply `--project` with the Project code or UUID.
Create work with `navigator project task create --title "Draft motion" --due-on 2026-12-03`. To work with an existing
Task, pass its UUID to `task show`, `task update`, or `task delete`. Use `task assign`, `task start`, and
`task complete` for assignment and progress. `--assignee` on `task create` and `task assign` takes an email address,
`me` for the signed-in lawyer, or a Person UUID, and refuses anyone who is not a participant on the Project. Add
`--outcome`, `--explanation`, and one `--evidence KIND:UUID` per record to `task complete` to record a Resolution, and
use `task resolve` with the same flags to correct one. Use `task block --note "..." --next-action "..."` to record a
blocker, and `task block --clear` to remove it. The commands use the signed-in Navigator site and print JSON.

**Filing.** A Task that prepares a paper for the court may carry a `filing` record, the same one a
[Deadline](deadline.md) carries: `efiling_system`, `filing_code`, and `court_skill`. The
[`efiling-systems`](../../.agents/skills/efiling-systems/SKILL.md) Agent Skill lists the allowed systems and how to
register an account on each. Pass `--efiling-system`, `--filing-code`, and `--court-skill` to `task create` or `task
update`; `--clear-filing` removes the record.

**State.** A done Task keeps its row. The state moves one step at a time from `todo` to `in_progress` to `done`. The one
step back is the check-off Undo: for five minutes, the person who marked a Task done may return it to the state it left,
audited as a `state_changed` [Task Event](task-event.md). After that, create a new Task if work returns.

**Resolution.** A done Task may carry a `resolution`: an outcome (`completed`, `already_done`, `superseded`, or
`no_action_needed`), a short explanation, links to evidence, and who recorded it and when. Each evidence link names a
Document, Notation, Deadline, or Communication on the same Project. Navigator refuses evidence from any other Project.
The state change and its Resolution are saved in one audited write. A correction replaces the current Resolution and
records a `resolution_recorded` Task Event. An Undo clears it from the Task. In both cases, the Task Events keep every
earlier Resolution. Tasks completed without a Resolution keep working.

**Blocker.** An open Task may carry a `blocker`: what still stands in the way and, optionally, the next action. Saving
or clearing a blocker leaves the state and due date unchanged and records a `blocker_noted` Task Event. When a Task
reaches done, Navigator clears its blocker. Task detail and list reads return both fields, and the detail read includes
the Task's history.

**Assignment is participant-only.** `assignee_id` names a [Person](person.md) who already holds a participation row on
the same Project. Both the store and its foreign key enforce participation.

**Edits and deletion.** Update a Task's title, details, or due date as the work changes. Deleting a Task removes it from
the portal, agenda, and handoffs. Navigator retains the row and audit trail. Creation, editing, assignment, workflow
changes, and deletion record the actor and before and after values in immutable [Task Events](task-event.md).

The table is `project_task`.

**Calendar and reminders.** An open Task with a due date shows on its matter's Google Calendar as a free all-day item,
unless the matter keeps its Tasks off the calendar.

The table is `project_task_calendar_opt_out`.

A Task has no reminder until one is chosen: up to five, at most four weeks before, written to its Google Calendar event.
A change a lawyer makes there is adopted back.

The table is `project_task_reminders`.

Schema: [`project_task`](../../store/postgres/schema.sql). Store: [`store::tasks`](../../store/src/tasks.rs).

A handoff is an internal Task with a responsible role and optional references to an internal Communication, a Deadline,
or a bare engineering issue identifier. Review and save one note on the Project's Tasks tab. Pending handoffs appear at
the top of the firm workbench and in the firm-side agent's `project_status` result. A release trigger becomes ready to
retry when the installed Navigator release meets it. The trigger is evaluated on read. Completing the Task resolves the
handoff and keeps it in Project history.
