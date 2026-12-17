---
title: "Deadline"
description: "A Deadline is the Navigator record for a Project event such as a filing date, hearing, or call."
---

A dated obligation or scheduled [Event](event.md) on a [Project](project.md)'s docket. A motion due or a statutory
window closing appears as an all-day event on its governing date. A [Hearing](hearing.md) or client consultation
occupies a timed slot. A [Task](task.md) tracks the work that prepares for the date.

An open Deadline on a closed Project stays on `deadline list` and `deadline brief`, and both mark the Project as closed.
`navigator project close` names each open Deadline and requires complete, cancel, or keep. Pass `--deadlines complete`,
`--deadlines cancel`, or `--deadlines keep` when the close is not interactive; without that flag a scripted close that
still has an open Deadline is refused.

Review upcoming and overdue Deadlines daily and when new information changes the schedule. Verify and calculate the date
from its source and trigger, obtain lawyer confirmation through Court date review for court dates, and record the
confirmed result in Navigator. The portal and calendar use the recorded schedule. Use a Task to obtain a missing trigger
and surface the confirmed date once it is known.

The table is `project_deadlines`. Deadline is the storage and CLI term. Event is the general term on the shared [Project
Calendar](project-calendar.md). Use the specific name, such as Hearing or Filing deadline, when it tells the reader what
to expect.

**History and reminders.** Every change to a Deadline, in Navigator or in Google Calendar, is recorded with who made it
and where.

The table is `project_deadline_events`.

A Deadline carries its kind's default reminders until a lawyer chooses its own: up to five, at most four weeks before.
They are written to its Google Calendar event, and a change a lawyer makes there is adopted back.

The table is `project_deadline_reminders`.

**Title.** `title` is an optional short name for what is due — an answer, a reply brief — of at most 200 characters. A
row recorded without one reads back with no title. The matter page, the `deadline_board`, and the Project's ICS calendar
show the title when a row has one. Clearing it returns the row to untitled.

**Description.** `description` is an optional explanation of what is due. Empty input clears it. It follows the
Deadline's visibility on the matter page and board.

**Filing.** `filing` is an optional record of how the paper a Deadline tracks reaches the court: `efiling_system`, the
system it goes through (`efilenv`, `nyscef`, `cm-ecf`, `serv-u`, `none`, and the rest); `filing_code`, the court's code
for the paper, such as a motion code; and `court_skill`, the court-filing Agent Skill that documents the court. The
[`efiling-systems`](../../.agents/skills/efiling-systems/SKILL.md) Agent Skill lists the allowed systems and how to
register an account on each. On the CLI, pass `--efiling-system`, `--filing-code`, and `--court-skill`; `--clear-filing`
removes the record.

**Completed by a filing.** An open Deadline with a `filing` record can be completed before, on or after its due date by
naming the accepted [E-Filing Transaction](e-filing-transaction.md) that satisfied it: `navigator project deadline
complete <id> --filing <transaction id>`. The due date, court zone and authority stay as stored; `completed_at` keeps
the completion time and `satisfied_by_efiling_id` the filing. One accepted filing can complete several Deadlines, such
as an opposition and its countermotion. A court-order, court-setting or contract Deadline still needs `--confirm`.
Reopening clears both.

**Visibility.** `--visibility internal|client` on the CLI expresses the existing client lead rule. Creation defaults to
internal. Choosing `internal` clears the client lead. Choosing `client` requires an explicit client lead and its
internal lead. Updates preserve visibility unless a new choice is supplied. No second visibility field is stored.

**Authority.** Each Deadline records why its date binds. The authority kinds are `statute`, `court_rule`, `case_law`,
`court_order`, `court_setting`, `contract`, and `internal`. The authority citation identifies the governing source.
Court dates read from filed evidence enter the [Deadline Proposal](deadline-proposal.md) queue. A lawyer changes any
Deadline, a court date or trial day included, at once in the drawer, the CLI, or Google Calendar; an agent's change to a
court date through Navigator MCP goes through a Deadline Proposal. The separate `source` field records the producing
workflow or the lawyer who entered the date.

Use `navigator project deadline list --overdue` to find overdue rows by short ID. Pass one or more IDs to `navigator
project deadline complete` or `navigator project deadline cancel` with `--dry-run` to preview status changes across
participating Projects on the selected host. Use `--confirm` for court-order, court-setting and contract Deadlines. The
shorter IDs can collide. Use the full `id` from `deadline list --json` to resolve a collision.

Run `navigator project deadline defer <id> --to YYYY-MM-DD --dry-run` to preview a move. Use an ISO date or `+3d` from
the current day in each Deadline’s time zone. Timed entries keep the same local clock time. Drop `--dry-run` to apply.
The Deadline keeps its ID, history and replay key. A court or contract deferral needs `--confirm`.

**Stored, never derived.** The due date is written down, not recomputed at read time. A rule can change — a statute is
amended, a court rule is revised — and recomputing would silently move a date the firm already docketed and relied on.
The stored date is the one malpractice exposure attaches to; `authority` records the rule that produced it, so the
derivation stays auditable. Computing court days (per jurisdiction, with holiday calendars and service-method
extensions) is deliberately out of scope — a deadline must never *pretend* to have counted court days.

**Two lead times.** A deadline carries separate internal and client lead times, because the firm is warned before the
client is: the internal lead is never shorter than the client lead. Either may be unset, and an unset client lead means
the client is never warned about that date.

**Idempotency is explicit.** A workflow-written deadline carries a `replay_key` so a replayed [`ctx.run`](ctxrun.md)
step updates its row instead of duplicating it. A hand-entered deadline leaves the key unset, so two genuinely different
pleadings sharing a kind and a trigger date stay two rows — an idempotency key, not a natural key that silently merges
malpractice-relevant records.

**Completion.** A completed Deadline records when it entered that state. Editing its title or due date preserves the
completion time. Reports group completions by UTC week and show an unknown date for older records whose completion time
was never recorded.

**Due date and cutoff.** Use an RFC 3339 `--due-at` with an explicit offset for a timed obligation. For a civil due
date, use `--due-on YYYY-MM-DD` to inherit the matter’s time zone, or override it with `--due-timezone Area/City`. Add
`--cutoff HH:MM:SS` only when the source supplies a local cutoff. The API accepts the same facts in a `due_on` object
with `date` and optional `timezone` and `cutoff`. A civil date appears as an all-day event in Google Calendar and ICS.
The description includes any verified cutoff. Navigator uses the cutoff or the next local midnight for overdue checks.
The civil date stays the same in every viewer's time zone. Existing timestamp-only records keep their recorded instant.
Only appearances — hearings, trial days, depositions, conferences, consults, and calls — hold a timed slot on the
calendar. Navigator stores any other new or rescheduled Deadline given as a timed `--due-at` as its local date in the
matter's zone with that time as its cutoff, so it shows as an all-day item and keeps the exact instant. Rows already
saved keep their form until they are rescheduled. A hearing requires a timed start. Save the notice’s duration with
`--hearing-minutes` and its courtroom address with `--hearing-location`. When the duration is unknown, the calendar
reserves one hour.

**Scheduling.** Timed appearances reserve Busy time on each side of the scheduled duration. Court hearings and trial
days use the longer of the Firm's hearing buffer and ordinary buffer. The hearing defaults are 30 minutes for remote or
unknown attendance, and 60 minutes plus recorded travel for in-person attendance. Other appointments and the filing
submit-by target use the Firm's ordinary buffer, which defaults to 15 minutes. A civil date without a legal cutoff uses
the Firm's end of business in the matter's zone for its submit-by target. ICS preserves the recorded date and exports
its alarm or appearance window. An automated write is refused when an appearance overlaps another or passes the Firm's
daily hearing cap; a lawyer's own write is recorded, since the court sets the date.

**Calendar description.** Google Calendar, the ICS export, and focus blocks render one description in a fixed order:
*What*, *Binds* (hard with its authority, or soft for an internal target), *Due*, *Notes*, the source document by its
path in the matter folder, the matter page, and the *Submit by* target or an appearance's Busy time. Every line is
readable English: dates and times read month first with the zone in plain English ("Monday, November 2, 2026 at 8 p.m.
Eastern Time"), and no line shows a bare id or generated filler. A description a lawyer edits in Google Calendar is the
event's description from then on: its notes become the Deadline's *Notes*, and when the lawyer also changed or removed
Navigator's lines, the sync keeps the lawyer's text on the event as written until the *Notes* change again in Navigator.
A location or color the lawyer sets in Google Calendar stays the same way until Navigator's own value changes.
Invitations use a generic event title and omit the authority citation, notes, source-document link, and location. The
matter page carries those details.

**Effort and capacity.** Use `--effort 30m`, `--effort 4h`, `--effort 3d`, or `--effort 0` on creation or update. A day
represents eight hours of effort. Firm Settings supplies the court, discovery, internal, and tickler defaults when work
is first recorded. The Deadline records whether the estimate came from its category, an entry, or Lawyer Review.
Navigator places the responsible attorney's work in free weekday hours beginning at 9 a.m. within the internal lead
window. The calendar plan covers 30 days and uses a seven-day lead when none is set. The brief and dated agenda flag
competing Deadlines at risk and show booked and available working time. Register a private [Attorney
Calendar](attorney-calendar.md) for Navigator to reserve work in Google Calendar. Each reserved block is titled `Focus:
<code> — <what>` and carries the Deadline's calendar description.

**Whose date it is.** `calendar_role` is closed: `firm` (our obligation), `opponent` (the other side's deadline), or
`hearing` (an appearance). A hearing is not our filing obligation.

**Category.** A Deadline may be `court`, `hearing`, `discovery`, `internal`, `tickler`, `trial_day`, `deposition`,
`conference`, `consult`, or `call`. Creation defaults to `hearing` for the hearing role and `internal` for internal
authority. Supply the category when neither default applies. Google Calendar uses Tomato for court, Grape for hearings
and trial days, Banana for discovery and depositions, and Graphite for internal work and ticklers. ICS and Google
Calendar use the Project code and supplied title. An untitled Deadline uses its category and role to form a title.

`navigator project deadline list` marks any unset category with `category_review_required: true`. After review, use
`navigator project deadline update <id> --category <category>` to select the appropriate closed category.

**Status.** `status` is `open`, `complete`, or `cancelled`. Complete and cancel are transitions. Neither deletes the
row. Reopen restores a cancelled row to open and preserves its id, replay key, and stored fields. Reopening an open row
is a no-op; a complete row cannot be reopened. The one exception is the check-off Undo: for five minutes after a
Deadline is completed, `POST /app/api/projects/{id}/deadlines/{deadline_id}/undo` returns it to open; after that the
completion is final. Replaying a cancelled row refuses without changing it and directs the caller to reopen first.
Replaying a complete row updates its fields while preserving complete status.

A reviewed Task disposition retains the cancelled Deadline and records the reviewer, applied revision, and related Task
when one exists. Use `navigator project deadline task-disposition preview` before converting or retiring old internal
work. Preserve externally binding dates and appearances for review.

`navigator project deadline create` uses the supplied replay key or generates one for the request. If the response is
lost, Navigator reads the original Project and checks the key and requested fields. It returns the saved row when
confirmed. It makes at most two create attempts with the same key. An unconfirmed result includes the key to reuse.

**Calendar revision.** `calendar_sequence` is an internal, monotonic RFC 5545 integer. A new row starts at zero; updates
and status changes increment it atomically. Historical rows keep their timestamp-based exported version until the next
write increments from that version. Values above 2147483647 are refused.

**Who owns it.** `owner_person_id` is the optional Person responsible for the date.

**Where it was read.** `source_document_id` is the optional Document ([Asset](asset.md)) that records the date. It is
not `source`: `source` is still the producing workflow, or `lawyer` for a hand-entered date.

**Lead times, in days.** `internal_lead_days` and `client_lead_days` are the internal and client lead times as whole
days. The internal lead is never shorter than the client lead. A client lead requires an internal lead. Either may be
unset when the client lead is unset.

**Where it shows.** The matter page's *Deadlines* panel lists every open row, soonest first, with the weekday and the
stored local offset. It marks overdue rows and dates within the viewer's lead time (internal or client), shows the
calendar role and authority kind as chips, and lets the reader expand the authority citation. Complete and cancelled
rows remain in a collapsed *Past* section. A client's view lists only rows that carry a client lead time, including in
*Past*; an internal date never reaches it.

On the workspace's *Deadlines* page, select *Mark complete* on an open Deadline. To find completed Deadlines across the
Projects you can access, set *Status* to *Completed* and select *Apply*.

**Slack reminders.** With Slack connected for the Firm, Slack reminders and the nightly digest include confirmed, open
court filing dates and hearings. Older uncategorized rows qualify when they have a hearing role or court authority. The
worker checks the current record at delivery and combines reminders that fall on the same day. When the Deadline is due
within 24 hours, the reminder tags the Lawyer DRIs and the firm-side Deadline owner whose Slack accounts resolve.
**Review in Navigator** opens the Project's Court date review.

**Hard or soft.** A Matter Page's `deadline_board` marks each row *hard* when a statute, court rule, court order, or
contract binds the date, and *soft* for an internal target. The mark is read from `authority_kind`, never stored.
`key_dates_strip` lists the next dates still ahead, with a client's lens measuring *due soon* against the client lead.

- Panel: [`webapp::project_deadlines`](../../webapp/src/project_deadlines.rs) · Store:
  [`store::project_deadlines`](../../store/src/project_deadlines.rs)

Schema: [`project_deadlines`](../../store/postgres/schema.sql).
