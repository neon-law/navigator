---
title: "Deadline"
description: "A Deadline is the Navigator record for a Project event such as a filing date, hearing, or call."
---

A dated obligation or scheduled [Event](event.md) on a [Project](project.md)'s docket. A motion due or a statutory
window closing is an all-day item on its governing date; an appearance (a [Hearing](hearing.md), trial day, deposition,
conference, consult, or call) holds a timed slot. A [Task](task.md) tracks the work that prepares for the date. Deadline
is the storage and CLI term; Event is the general term on the shared [Project Calendar](project-calendar.md).

Code: `store::project_deadlines::Deadline`, `model::project_deadlines::AuthorityKind`,
`cli::projects::deadline::create`, `store::deadline_calendar::reconcile`.

**Authority.** Each Deadline records why its date binds: `statute`, `court_rule`, `case_law`, `court_order`,
`court_setting`, `contract`, or `internal`, with a citation to the governing source. The separate `source` field records
the producing workflow, or `lawyer` for a hand-entered date. Court dates read from filed evidence enter the [Deadline
Proposal](deadline-proposal.md) queue. A lawyer changes any Deadline, a court date or trial day included, at once in the
drawer, the CLI, or Google Calendar; an agent's change to a court date through Navigator MCP goes through a Deadline
Proposal. Completing or cancelling a court-order, court-setting or contract Deadline needs `--confirm`. A court or
contract deferral needs `--confirm`.

**Stored, never derived.** The due date is written down, not recomputed at read time. A rule can change — a statute is
amended, a court rule is revised — and recomputing would silently move a date the firm already docketed and relied on.
The stored date is the one malpractice exposure attaches to; `authority` records the rule that produced it, so the
derivation stays auditable. Computing court days (per jurisdiction, with holiday calendars and service-method
extensions) is deliberately out of scope — a deadline must never *pretend* to have counted court days.

**Two lead times.** `internal_lead_days` and `client_lead_days` are separate, in whole days, because the firm is warned
before the client is: the internal lead is never shorter than the client lead. A client lead requires an internal lead.
Either may be unset, and an unset client lead means the client is never warned about that date. A client's view lists
only rows that carry a client lead time; an internal date never reaches it.

**Idempotency is explicit.** A workflow-written deadline carries a `replay_key` so a replayed [`ctx.run`](ctxrun.md)
step updates its row instead of duplicating it. A hand-entered deadline leaves the key unset, so two genuinely different
pleadings sharing a kind and a trigger date stay two rows — an idempotency key, not a natural key that silently merges
malpractice-relevant records.

**Role and status.** `calendar_role` is `firm` (our obligation), `opponent` (the other side's deadline), or `hearing`
(an appearance, not our filing obligation). `status` is `open`, `complete`, or `cancelled`; neither transition deletes
the row. *Hard* or *soft* is read from `authority_kind`, never stored. Every change, in Navigator or in Google Calendar,
is recorded with who made it and where.

[Deadlines, Tasks, and calendars](../deadlines.md) covers due dates and cutoffs, scheduling buffers, the calendar
description, reminders, effort, completion and deferral, and where Deadlines show.

The table is `project_deadlines`.

The table is `project_deadline_events`.

The table is `project_deadline_reminders`.
