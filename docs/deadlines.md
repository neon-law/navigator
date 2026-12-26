# Deadlines, Tasks, and calendars

How to record and work with [Deadlines](glossary/deadline.md), [Hearings](glossary/hearing.md),
[Tasks](glossary/task.md), [Project Calendars](glossary/project-calendar.md), the [Deadline
mirror](glossary/deadline-mirror.md), and [Attorney Calendars](glossary/attorney-calendar.md). The glossary entries
define the terms; court dates read from filed evidence go through [Court date review](deadline-proposals.md).

## Deadlines

### Review cadence

Review upcoming and overdue Deadlines daily and when new information changes the schedule. Verify and calculate the date
from its source and trigger, obtain lawyer confirmation through Court date review for court dates, and record the
confirmed result in Navigator. The portal and calendar use the recorded schedule. Use a Task to obtain a missing trigger
and surface the confirmed date once it is known. Use the specific name, such as Hearing or Filing deadline, when it
tells the reader what to expect.

### Fields

- **Title.** `title` is an optional short name for what is due — an answer, a reply brief — of at most 200 characters.
  A row recorded without one reads back with no title. The matter page, the `deadline_board`, and the Project's ICS
  calendar show the title when a row has one. Clearing it returns the row to untitled.
- **Description.** `description` is an optional explanation of what is due. Empty input clears it. It follows the
  Deadline's visibility on the matter page and board.
- **Filing.** `filing` is an optional record of how the paper a Deadline tracks reaches the court: `efiling_system`, the
  system it goes through (`efilenv`, `nyscef`, `cm-ecf`, `serv-u`, `none`, and the rest); `filing_code`, the court's
  code for the paper, such as a motion code; and `court_skill`, the court-filing Agent Skill that documents the court.
  The [`efiling-systems`](../.agents/skills/efiling-systems/SKILL.md) Agent Skill lists the allowed systems and how to
  register an account on each. On the CLI, pass `--efiling-system`, `--filing-code`, and `--court-skill`;
  `--clear-filing` removes the record. A Task carries the same record with the same flags on `task create` and `task
  update`.
- **Visibility.** `--visibility internal|client` on the CLI expresses the existing client lead rule. Creation defaults
  to internal. Choosing `internal` clears the client lead. Choosing `client` requires an explicit client lead and its
  internal lead. Updates preserve visibility unless a new choice is supplied. No second visibility field is stored.
- **Owner.** `owner_person_id` is the optional Person responsible for the date. On the CLI, `--owner` takes that
  Person's email or id.
- **Where it was read.** `source_document_id` is the optional Document ([Asset](glossary/asset.md)) that records the
  date. It is not `source`: `source` is still the producing workflow, or `lawyer` for a hand-entered date.
- **Category.** A Deadline may be `court`, `hearing`, `discovery`, `internal`, `tickler`, `trial_day`, `deposition`,
  `conference`, `consult`, `call`, or `status_conference`. Creation defaults to `hearing` for the hearing role and
  `internal` for internal authority. Supply the category when neither default applies. Google Calendar uses Tomato for
  court, Grape for hearings, status conferences and trial days, Banana for discovery and depositions, and Graphite for
  internal work and ticklers. ICS and Google Calendar use the Project code and supplied title. An untitled Deadline uses
  its category and role to form a title. `navigator project deadline list` marks any unset category with
  `category_review_required: true`. After review, use `navigator project deadline update <id> --category <category>` to
  select the appropriate closed category.
- **Calendar revision.** `calendar_sequence` is an internal, monotonic RFC 5545 integer. A new row starts at zero;
  updates and status changes increment it atomically. Historical rows keep their timestamp-based exported version until
  the next write increments from that version. Values above 2147483647 are refused.

### Create

`navigator project deadline create` uses the supplied replay key or generates one for the request. If the response is
lost, Navigator reads the original Project and checks the key and requested fields. It returns the saved row when
confirmed. It makes at most two create attempts with the same key. An unconfirmed result includes the key to reuse.

### Due date and cutoff

Use an RFC 3339 `--due-at` with an explicit offset for a timed obligation. For a civil due date, use `--due-on
YYYY-MM-DD` to inherit the matter's time zone, or override it with `--due-timezone Area/City`. On a timed appearance the
same flag records the zone its start is read in and never moves the start. Add `--cutoff HH:MM:SS` only when the source
supplies a local cutoff. The API accepts the same facts in a `due_on` object with `date` and optional `timezone` and
`cutoff`. A civil date appears as an all-day event in Google Calendar and ICS. The description includes any verified
cutoff. Navigator uses the cutoff or the next local midnight for overdue checks. The civil date stays the same in every
viewer's time zone. Existing timestamp-only records keep their recorded instant.

Only appearances — hearings, trial days, depositions, conferences, consults, and calls — hold a timed slot on the
calendar. Navigator stores any other new or rescheduled Deadline given as a timed `--due-at` as its local date in the
matter's zone with that time as its cutoff, so it shows as an all-day item and keeps the exact instant. Rows already
saved keep their form until they are rescheduled. A hearing requires a timed start. Save the notice's duration with
`--hearing-minutes` and its courtroom address with `--hearing-location`. When the duration is unknown, the calendar
reserves one hour.

### Scheduling

Timed appearances reserve Busy time on each side of the scheduled duration. Court hearings and trial days use the longer
of the Firm's hearing buffer and ordinary buffer. The hearing defaults are 30 minutes for remote or unknown attendance,
and 60 minutes plus recorded travel for in-person attendance. Other appointments and the filing submit-by target use the
Firm's ordinary buffer, which defaults to 15 minutes. A civil date without a legal cutoff uses the Firm's end of
business in the matter's zone for its submit-by target. ICS preserves the recorded date and exports its alarm or
appearance window. An automated write is refused when an appearance overlaps another or passes the Firm's daily hearing
cap; a lawyer's own write is recorded, since the court sets the date.

### Calendar description

Google Calendar, the ICS export, and focus blocks render one description in a fixed order: *What*, *Binds* (soft for an
internal target, otherwise hard with its authority), *Due*, *Notes*, the source document by its path in the matter
folder, the matter page, and the *Submit by* target or an appearance's Busy time. Every line is readable English: dates
and times read month first with the zone in plain English and New York's time beside it ("Tuesday, December 22, 2026 at
10 a.m. Pacific Time (1 p.m. Eastern Time)"), and no line shows a bare id or generated filler. A date with no cutoff
shows no time. The governing zone is the one recorded on the Deadline; then the one confirmed in its Court date review;
then, for a court hearing or trial day, the zone the matter's open cases share; then the matter calendar's. A
description a lawyer edits in Google Calendar is the event's description from then on: its notes become the Deadline's
*Notes*, and when the lawyer also changed or removed Navigator's lines, the sync keeps the lawyer's text on the event as
written until the *Notes* change again in Navigator. A location or color the lawyer sets in Google Calendar stays the
same way until Navigator's own value changes. Invitations use a generic event title and omit the authority citation,
notes, source-document link, and location. The matter page carries those details.

### Reminders

A Deadline carries its kind's default reminders until a lawyer chooses its own: up to five, at most four weeks before.
They are written to its Google Calendar event, and a change a lawyer makes there is adopted back.

### Effort and capacity

Use `--effort 30m`, `--effort 4h`, `--effort 3d`, or `--effort 0` on creation or update. A day represents eight hours of
effort. Firm Settings supplies the court, discovery, internal, and tickler defaults when work is first recorded. The
Deadline records whether the estimate came from its category, an entry, or Lawyer Review. Navigator places the
responsible attorney's work in free weekday hours beginning at 9 a.m. within the internal lead window. The calendar plan
covers 30 days and uses a seven-day lead when none is set. The brief and dated agenda flag competing Deadlines at risk
and show booked and available working time. Register a private [Attorney Calendar](glossary/attorney-calendar.md) for
Navigator to reserve work in Google Calendar. Each reserved block is titled `Focus: <code> — <what>` and carries the
Deadline's calendar description.

### Complete, cancel, reopen, defer

Use `navigator project deadline list --overdue` to find overdue rows by short ID. Pass one or more IDs to `navigator
project deadline complete` or `navigator project deadline cancel` with `--dry-run` to preview status changes across
participating Projects on the selected host. Use `--confirm` for court-order, court-setting and contract Deadlines. The
shorter IDs can collide. Use the full `id` from `deadline list --json` to resolve a collision.

An open Deadline with a `filing` record can be completed before, on or after its due date by naming the accepted
[E-Filing Transaction](glossary/e-filing-transaction.md) that satisfied it: `navigator project deadline complete <id>
--filing <transaction id>`. The due date, court zone and authority stay as stored; `completed_at` keeps the completion
time and `satisfied_by_efiling_id` the filing. One accepted filing can complete several Deadlines, such as an opposition
and its countermotion. A court-order, court-setting or contract Deadline still needs `--confirm`. Reopening clears both.

A completed Deadline records when it entered that state. Editing its title or due date preserves the completion time.
Reports group completions by UTC week and show an unknown date for older records whose completion time was never
recorded.

Complete and cancel are transitions; neither deletes the row. Reopen restores a cancelled row to open and preserves its
id, replay key, and stored fields. Reopening an open row is a no-op; a complete row cannot be reopened. The one
exception is the check-off Undo: for five minutes after a Deadline is completed, `POST
/app/api/projects/{id}/deadlines/{deadline_id}/undo` returns it to open; after that the completion is final. Replaying a
cancelled row refuses without changing it and directs the caller to reopen first. Replaying a complete row updates its
fields while preserving complete status.

Run `navigator project deadline defer <id> --to YYYY-MM-DD --dry-run` to preview a move. Use an ISO date or `+3d` from
the current day in each Deadline's time zone. Timed entries keep the same local clock time. Drop `--dry-run` to apply.
The Deadline keeps its ID, history and replay key. A court or contract deferral needs `--confirm`.

A reviewed Task disposition retains the cancelled Deadline and records the reviewer, applied revision, and related Task
when one exists. Use `navigator project deadline task-disposition preview` before converting or retiring old internal
work. Preserve externally binding dates and appearances for review.

### Closing a Project

Project closure marks open Tasks done with a no-action-needed Resolution and cancels or completes open Deadlines.
Navigator records each change with the lawyer who confirms it. The Project and its scheduling records close together.
Pass `--deadlines cancel` or `--deadlines complete` to confirm closeout in a script. The closing letter’s delivery
confirmation cancels the open Deadlines.

### Where Deadlines show

The matter page's *Deadlines* panel lists every open row, soonest first, with the weekday and the stored local offset.
It marks overdue rows and dates within the viewer's lead time (internal or client), shows the calendar role and
authority kind as chips, and lets the reader expand the authority citation. Complete and cancelled rows remain in a
collapsed *Past* section. A client's view lists only rows that carry a client lead time, including in *Past*; an
internal date never reaches it.

On the workspace's *Deadlines* page, select *Mark complete* on an open Deadline. To find completed Deadlines across the
Projects you can access, set *Status* to *Completed* and select *Apply*.

A Matter Page's `deadline_board` marks each row *hard* when a statute, court rule, court order, court setting, case law,
or contract binds the date, and *soft* for an internal target or an unstated authority. The mark is read from
`authority_kind`, never stored. `key_dates_strip` lists the next dates still ahead, with a client's lens measuring *due
soon* against the client lead.

### Slack reminders

With Slack connected for the Firm, Slack reminders include every confirmed, open Deadline on the Project, including
internal follow-ups and ticklers. The nightly digest lists those open Deadlines. The worker checks the current record at
delivery and combines reminders that fall on the same day. When the Deadline is due within 24 hours, the reminder tags
the Lawyer DRIs and the firm-side Deadline owner whose Slack accounts resolve. **Review in Navigator** opens the
Project's Court date review on a court filing date, hearing, or status conference. Completing or cancelling a Deadline
stops its reminders. A moved date reschedules them.

## Hearings

`navigator project deadline appearance-plan <deadline-id>` shows the recorded hearing, responsible Person, citation,
attendance mode, and request cutoff. Registration depends on the court's provider and requires confirmation.

The Firm Owner configures hearing buffers and the per-attorney daily limit with `navigator site firm hearing-policy`.
The Deadline brief and dated agenda show each hearing's mode and the daily count. The configured limits apply to a
proposed or revised slot before publication.

Open **Court Dates** in the lawyer workspace or run `navigator project deadline coverage --json` for upcoming court
appearances on visible matters in the current Firm. The board defaults to 14 days in court-local time. It marks
conflicts against the hearing buffer, pending Court date review, and court events on a Project Calendar without a linked
Deadline. A calendar read failure leaves the recorded dates visible and identifies the missing coverage.

Open a recorded Hearing from the board, the Project's Deadline list, or the Navigator calendar. The page shows the
recorded attendance details, their sources, and prior appearances from the docket. Home, Calendar and the coverage board
show the current coverage assignment.

The filed report appears in the Hearing history, and the Activity Log records its filing date.
`navigator project deadline objectives` and `navigator project deadline report` accept `--dry-run` and return JSON. Use
each command's `--help` for its inputs.

## Tasks

Run `navigator project task list` from a Project checkout, or supply `--project` with the Project code or UUID. Create
work with `navigator project task create --title "Draft motion" --due-on 2026-12-03`. To work with an existing Task,
pass its UUID to `task show`, `task update`, or `task delete`. Use `task assign`, `task start`, and `task complete` for
assignment and progress. `--assignee` on `task create` and `task assign` takes an email address, `me` for the signed-in
lawyer, or a Person UUID, and refuses anyone who is not a participant on the Project. Add `--outcome`, `--explanation`,
and one `--evidence KIND:UUID` per record to `task complete` to record a Resolution, and use `task resolve` with the
same flags to correct one. Use `task block --note "..." --next-action "..."` to record a blocker, and `task block
--clear` to remove it. The commands use the signed-in Navigator site and print JSON.

The Project's Tasks tab and workspace Tasks list show the due date, and the Project Overview shows the earliest due date
among open Tasks. Tasks appear in the agenda and work lists. Task detail and list reads return the Resolution and
blocker, and the detail read includes the Task's history. Review open Tasks daily and when the plan changes.

Review and save a handoff note on the Project's Tasks tab. Pending handoffs appear at the top of the firm workbench and
in the firm-side agent's `project_status` result. A release trigger becomes ready to retry when the installed Navigator
release meets it. The trigger is evaluated on read. Completing the Task resolves the handoff and keeps it in Project
history.

## Project Calendars

### Provisioning

`navigator project calendar ensure --dry-run` previews calendar-only provisioning. Run the command without `--dry-run`
to create or adopt that calendar and record its ID. The Project page links the saved Calendar in Resources. `navigator
project setup` also provisions the named calendar. A new calendar starts with only its owner. Setup, the Deadline
mirror, and closing check the recorded id against the expected name and delegated owner. A missing or mismatched
calendar returns `recorded_resource_missing`. Run `navigator project deadline sync --dry-run` to check the delegated
owner, Project name, and deployment. Preserve the recorded ID while investigating visibility. Use `navigator project set
--calendar <id>` after verifying the intended replacement. A rerun reuses the verified calendar.

When a deadline sync loses its response, Navigator checks the calendar and event state with a dry run. A completed check
reports whether the calendar is recorded and whether event changes remain. If provider state is still unknown, use
`navigator project deadline sync --dry-run` to check again. An applied sync resumes against the recorded calendar.

### Membership

When the Firm has a [Workspace calendar owner](glossary/firm-calendar-settings.md), DBOS checks assignments on its
recorded calendars every six hours on the [DBOS schedule](dbos-durability.md#project-calendar-membership). It also
provisions missing calendars for open Projects. The job adds the calendar to each eligible participant's Google Calendar
list with its events selected, verifies the entry, and preserves existing display preferences. It requests no sharing
email. Navigator includes the calendar in eligible participants' free/busy checks while the Project is open. Mark an
event Busy when it should block scheduling. Google appointment schedules have their own selection of calendars to check
for conflicts.

The membership job corrects upcoming organizer event titles and reconciles guest choices. For recurring events it
updates individual occurrences, looking 366 days ahead on each pass for a series without an end. It removes only
invitations Navigator manages and preserves retained guests' responses, calendar resources, and manually invited guests.
External invitations require lawyer review. Busy events on the shared calendar contribute to availability in either
mode.

On a simulated-matters deployment (`NAVIGATOR_SIMULATED_MATTERS=true`, the persistent staging row), Project Calendars
and their invitations work as they do in production. A firm member who does not want demo matters on their own calendar
checks **Keep demo matters out of my calendar and Slack** on their profile once. The membership job then revokes their
reader grant, so the calendar leaves their calendar list and every client that syncs it, and invites them to no event.
`eligible_roster` reports them as `simulated_matters_hidden`. A deployment over real matters ignores the setting.

### Staff invitations

On the Calendar page, select a Project and open **Staff invitations**, where the default setting is **Shared access
only**. **Invite eligible Project staff** adds verified, assigned clerks, lawyers, admins, and owners as guests. The
setting covers direct Google Calendar events, bookings, and mirrored Deadlines. On an event, use **Choose participants**
to save a narrower list, including an empty list. **Use Project setting** restores inheritance.

Use `navigator project calendar invitations` to inspect the setting and eligible participant IDs. Pass `shared` or
`invite` to change the default. Use `navigator project calendar guests <event-id>` with a `--participant <person-id>`
flag for each guest. Omit the flags to save an empty list, or pass `--inherit` to restore the Project setting.

### Reading and checking

In the portal, Calendar combines recorded dates from the lawyer's participating Projects. Select a Project Calendar to
include its scheduled events. Navigator checks the recorded calendar ID against the Project before reading it. Private
events appear as Busy. If the provider is unavailable, the portal identifies the failure and still shows recorded matter
dates.

Run `navigator project calendar` in the Project checkout or give it `--project <code>`. It lists event IDs, summaries,
and times for the next 24 hours by default. Use `--start` and `--end` for an RFC 3339 window of up to 31 days. The
recorded Calendar ID must match the calendar the deployment owns for the Project.

`navigator project calendar check --start <RFC3339> --end <RFC3339>` checks the Project Calendar, its open Deadlines,
and the Attorney Calendars of its firm-side participants. The caller needs firm-side Project access and the Firm's
calendar capability.

Run reconciliation when reviewing an incoming invitation, update, or cancellation. To read a Gmail message, use the
Gmail MCP connector's `read_email` with `format: raw` and the message ID returned by the connector. Decode the returned
base64url message to an `.eml` file in an approved private Project location. The command reads inline calendar parts and
attached `.ics` files from that message. Keep the original message and its raw data out of transcripts and repositories.

Use `navigator project calendar reconcile-invitation <files> --project <code>` after identifying the Project from the
invitation's source. Supply the private `.eml` file or a private `.ics` file.

Navigator checks the signed-in lawyer's participation and compares the invitation UID, recurrence instance, revision,
time and reminders with the lawyer's primary Calendar. Review missing, ambiguous, or unverified entries before the
start. If the Project is unknown, use `--match-project --host <host>` in place of `--project`. Navigator checks the
lawyer's open Projects for a client-side participant on the invitation. An exact Project code before the title's colon
narrows the match to an accessible Project and still requires a matching participant. The output identifies unmatched
and ambiguous invitations for review. An agenda check requires a matched Project.

For whole-event cancellations without a start time, the lookup is restricted to the invitation's `UID`.

### Verify a staging calendar

1. Run `navigator project calendar access --project <code> --host <staging-host>`. Read the recorded calendar ID and
   confirm the person is a firm-side participant on the current Project roster. The Project's `readable` field reports
   the deployment's access.
2. Run `navigator project deadline sync --dry-run --project <code> --host <staging-host>`. A successful preview on a
   recorded calendar verifies the delegated owner's access and the expected `staging-<code>` name. Repeat the access
   read and compare the exact ID.
3. In that participant's Google Calendar account, find the ID in their calendar list and read an event on it, or confirm
   a successful empty event read for a bounded window. Record list visibility and event readability separately. If
   events are readable by ID but the calendar is absent from the list, investigate the participant's subscription and
   membership job. Keep the ID and the account details in the private administrative record.

To diagnose one participant's access, a Firm administrator can run the following command.

```sh
navigator calendar participant-access --firm <firm-id> --person <person-id> --host <host>
```

The report gives each open Project assignment, its eligibility, the managed grant, and available provider ACL evidence.
It also shows the latest periodic membership run and any recorded outcome for the selected Person. A run's outcome
describes that point in time. The provider ACL reports current access. Add `--project <code> --apply` to reconcile one
eligible reader quietly and verify that their calendar can be read.

## Deadline mirror

The mirror and ICS export put the Project code first, followed by a colon, a known category label, and the action. The
description shows any supplied cutoff and the internal submit-by target. The recorded start of a timed appearance
appears in the description and the supplied address appears in Location. Google reminder settings are personal to the
calendar user. Guests, a call link or attachments the lawyer adds stay on a mirrored event through each update. An
unstamped event with meeting material stays as it is.

Run `navigator project deadline sync --dry-run` to inspect the linked organizer event status and managed guest count.
Refer edited and ambiguous entries for review. The booking projection removes verified stale holds after a complete read
of assigned calendars. If Calendar access fails, export the recorded Deadline as ICS.

The applied pass ensures the Project Calendar exists and verifies its private access before reconciling invitations. A
missing recorded calendar is reported for review. The nightly workflow is opt-in by deployment setting. Live writes
against Google Calendar require domain-wide delegation for the calendar scope.

Every outcome other than `mirrored` and `skipped_closed` means requested writes did not happen, and the verb exits
nonzero with the next step. `calendar_unprovisioned` says the matter has no recorded calendar and the provider refused
to create or adopt one; `provider_unauthorized` says Workspace refused the delegated owner; `provider_unavailable` is a
failure a retry clears; `mirror_incomplete` lists each row a store or provider failure stopped. A dry run of a matter
with no calendar asks the provider first, so a plan the provider would refuse fails the same way.

## Attorney Calendars

`navigator calendar` shows the signed-in attorney's primary events for the next 24 hours by default. `navigator calendar
access` checks that attorney's recorded calendars, and `navigator calendar freebusy` lists their busy blocks. `navigator
calendar check` exits non-zero when a calendar is unreadable, busy time overlaps, or primary events repeat a title.
`navigator calendar register` records an extra free/busy calendar or replaces the primary one.

`navigator calendar search --start <RFC3339> --end <RFC3339>` returns the signed-in attorney's events and open Deadlines
from the host's matter inventory. Add `--project <code>` to include that shared Project Calendar and limit the Deadline
list to the matter. The end is exclusive and the window can span up to 31 days. A civil Deadline without a filing cutoff
appears in every window that touches its date in its governing time zone. An incomplete search prints the sources it
could read and exits nonzero.

`navigator agenda [--date <YYYY-MM-DD>]` shows open Deadlines, Calendar events, dated Tasks, and overdue work for the
selected local day. It defaults to today. `navigator calendar --date` shows the same agenda. If a Deadline’s notes name
a Gmail draft on a line beginning with `Gmail draft ID:`, the agenda lists the recorded identifier. The report shows the
recorded Deadline owner and any Task next action with its assignee. Pass `--json` for structured output.

### Reserve time for one Deadline

Use `navigator project calendar work-block <deadline-id> --project <code> --start <RFC3339> --timezone <IANA-zone>
--minutes <duration> --dry-run` to preview a private work block. The signed-in Deadline owner can apply it by omitting
`--dry-run`. The command returns the block's times, event ID and available Calendar link. Add `--ics <path>` to save a
private iCalendar copy. The block keeps the Deadline's due date intact and has no guests. A retry or reschedule reuses
the event. Review a block changed directly in Calendar before using Navigator to reschedule it.

### Booking availability

Create the booking calendar as a private secondary Google Calendar in the attorney's Workspace account with the
description `Navigator Booking Availability (production)` or `Navigator Booking Availability (staging)` for that
environment. Register its Calendar ID with `navigator calendar register --booking --calendar <id>`. In the attorney's
existing Notion Calendar scheduling link, enable **Avoid conflicts** and select that secondary calendar once.

The DBOS reconciliation reads the timed Busy intervals on the attorney's eligible open Project Calendars for the next 90
days. It writes private `Busy` holds without guests, reminders, or matter details and removes obsolete holds it can
verify it owns. An open Project joins the sync when its Calendar ID is recorded. A Lawyer assignment still contributes
private Busy holds after promotion to Admin or Owner when the Person qualifies through the Firm's current membership.
Unreadable or unverified recorded calendars leave existing holds in place. The booking calendar stays out of Navigator's
own availability reads.
