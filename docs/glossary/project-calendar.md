---
title: "Project Calendar"
description: >-
  A Project Calendar is the shared Google Calendar on the Firm's Workspace that holds one Project's events, shared with
  its firm-side participants.
---

One secondary Google Calendar per [Project](project.md), owned by the Firm's delegated Workspace calendar user. Its name
is the Project code, prefixed with `staging-` on staging. Its Calendar API id is `project.calendar_id`, and the
repository records the same id as `navigator.yaml` `project.calendar_id`.

In the portal, Calendar combines recorded dates from the lawyer’s participating Projects. Select a Project Calendar to
include its scheduled events. Navigator checks the recorded calendar ID against the Project before reading it. Private
events appear as Busy. If the provider is unavailable, the portal identifies the failure and still shows recorded matter
dates.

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

When the Firm has a [Workspace calendar owner](firm-calendar-settings.md), DBOS checks assignments on its recorded
calendars every six hours on the [DBOS schedule](../dbos-durability.md#project-calendar-membership). It also provisions
missing calendars for open Projects. A participant needs the matching Firm role, a confirmed address in the owner's
domain, and successful Workspace delegation. Clerks also require a supervising Lawyer DRI. Eligible participants receive
reader access. The job adds the calendar to each participant's Google Calendar list with its events selected, verifies
the entry, and preserves existing display preferences. It requests no sharing email. Navigator includes the calendar in
eligible participants' free/busy checks while the Project is open. Mark an event Busy when it should block scheduling.
Google appointment schedules have their own selection of calendars to check for conflicts.

Create each event once on the shared calendar. Every title begins with the exact Project code and a colon, as in
`sample-litigation: Hearing`. On the Calendar page, select a Project and open **Staff invitations**. **Shared access
only** is the default. **Invite eligible Project staff** adds verified, assigned clerks, lawyers, admins, and owners as
guests. The setting covers direct Google Calendar events, bookings, and mirrored Deadlines. On an event, use **Choose
participants** to save a narrower list, including an empty list. **Use Project setting** restores inheritance.

Use `navigator project calendar invitations` to inspect the setting and eligible participant IDs. Pass `shared` or
`invite` to change the default. Use `navigator project calendar guests <event-id>` with a `--participant <person-id>`
flag for each guest. Omit the flags to save an empty list, or pass `--inherit` to restore the Project setting.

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

When an assignment ends, the job revokes its reader grant and any event access it marked for that participant. It
refuses automatic sharing on calendars with public or domain-wide access. An hourly [event
backup](project-calendar-event-backup.md) preserves event revisions for the Firm.

Closing the Project makes writers readers and clears the [Booking Link](booking-link.md). The firm-side matter page
links to the shared calendar under Resources until [Project Calendar Retirement](project-calendar-retirement.md)
completes. The event backups remain available after the live calendar is deleted.

Every open, confirmed [Deadline](deadline.md) syncs to an event on the shared calendar. Verified civil obligations are
all-day events and show as Free. Timed appearances reserve Busy time with the Firm's buffer. Run `navigator project
deadline sync --dry-run` to inspect the linked organizer event status and managed guest count. Refer edited and
ambiguous entries for review. The booking projection removes verified stale holds after a complete read of assigned
calendars. If Calendar access fails, export the recorded Deadline as ICS.

Run `navigator project calendar` in the Project checkout or give it `--project <code>`. It lists event IDs, summaries,
and times for the next 24 hours by default. Use `--start` and `--end` for an RFC 3339 window of up to 31 days. The
recorded Calendar ID must match the calendar the deployment owns for the Project.

Use `navigator project calendar reconcile-invitation <files> --project <code>` after identifying the Project from the
invitation's source. Supply a local `.ics` file or a local `.eml` export obtained through the Gmail MCP connector.
Navigator checks the signed-in lawyer's participation and compares the invitation UID, recurrence instance, revision,
time and reminders with the lawyer's primary Calendar. Review missing, ambiguous, or unverified entries before the
start. If the Project is unknown, use `--match-project --host <host>` instead of `--project`. Navigator checks the
lawyer's open Projects for a client-side participant on the invitation. An exact Project code before the title's colon
narrows the match to an accessible Project and still requires a matching participant. The output identifies unmatched
and ambiguous invitations for review. An agenda check requires a matched Project.

`navigator project calendar check --start <RFC3339> --end <RFC3339>` checks the Project Calendar, its open
[Deadlines](deadline.md), and the [Attorney Calendars](attorney-calendar.md) of its firm-side participants. The caller
needs firm-side Project access and the Firm's calendar capability.

### Verify a staging calendar

1. Run `navigator project calendar access --project <code> --host <staging-host>`. Read the recorded calendar ID and
   confirm the person is a firm-side participant on the current Project roster. The Project's `readable` field reports
   the deployment's access.
2. Run `navigator project deadline sync --dry-run --project <code> --host <staging-host>`. A successful preview on a
   recorded calendar verifies the delegated owner's access and the expected `staging-<code>` name. Repeat the access
   read and compare the exact ID.
3. In that participant's Google Calendar account, find the ID in their calendar list and read an event on
   it, or confirm a successful empty event read for a bounded window. Record list visibility and event readability
   separately. If events are readable by ID but the calendar is absent from the list, investigate the participant's
   subscription and membership job. Keep the ID and the account details in the private administrative record.

To diagnose one participant’s access, a Firm administrator can run the following command.

```sh
navigator calendar participant-access --firm <firm-id> --person <person-id> --host <host>
```

The report gives each open Project assignment, its eligibility, the managed grant, and available provider ACL evidence.
It also shows the latest periodic membership run and any recorded outcome for the selected Person. A run's outcome
describes that point in time. The provider ACL reports current access.

Add `--project <code> --apply` to reconcile one eligible reader quietly and verify that their calendar can be read.

**Changes made in Google Calendar.** The Deadline mirror opens a Google push channel on each recorded Project Calendar
and renews it two days before it expires. When a lawyer changes an event in Google Calendar, Google notifies the
deployment and the mirror reconciles that Project within seconds, adopting a changed date, title, or reminders. Only a
hash of each channel’s token is kept. A deployment without an HTTPS canonical host opens no channels and picks up
changes at the next reconcile.

The table is `calendar_watch_channels`.

- Provider: [`cloud::calendar`](../../cloud/src/calendar.rs) · setup and close:
  [`store::project_calendar`](../../store/src/project_calendar.rs)
