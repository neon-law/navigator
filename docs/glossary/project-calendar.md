---
title: "Project Calendar"
description: >-
  A Project Calendar is the shared Google Calendar on the Firm's Workspace that holds one Project's events, shared with
  its firm-side participants.
---

One secondary Google Calendar per [Project](project.md), owned by the Firm's delegated Workspace calendar user and named
for the Project code (prefixed `staging-` on staging). Its Calendar API id is `project.calendar_id`, which the
repository also records as `navigator.yaml` `project.calendar_id`. Every open, confirmed [Deadline](deadline.md) syncs
to one event on it through the [Deadline mirror](deadline-mirror.md); a lawyer's own calendars are [Attorney
Calendars](attorney-calendar.md).

Code: `store::project_calendar::ensure`, `store::project_calendar::sync_membership`, `cloud::calendar`,
`store::calendar_watch::Channel`.

- **Recorded id is checked.** Setup, the mirror, reads and closing verify the recorded id against the expected name
  and delegated owner; a missing or mismatched calendar returns `recorded_resource_missing` and makes the affected
  participants' availability unknown.
- **Event titles** begin with the exact Project code and a colon, as in `sample-litigation: Hearing`. Create each event
  once. Verified civil obligations are all-day and Free; timed appearances reserve Busy time with the Firm's buffer.
- **Membership.** A participant gets reader access when they hold the matching Firm role, a confirmed address on the
  calendar owner's domain or the Firm's approved email domain, and successful Workspace delegation; a Clerk also needs a
  supervising Lawyer DRI. When an assignment ends, the job revokes the reader grant and any event access it marked for
  that participant. It refuses automatic sharing on calendars with public or domain-wide access.
- **Invitations.** By default Project participants get shared access only; a Project or event can instead invite
  eligible participants as guests. Navigator removes only invitations it manages. An assigned guest who becomes
  ineligible stays on the open event until they leave the Project.
- **Changes made in Google Calendar.** The mirror holds a Google push channel on each recorded calendar, renewed two
  days before it expires, and reconciles the Project within seconds of a change, adopting a changed date, title, or
  reminders. Only a hash of each channel's token is kept. A deployment without an HTTPS canonical host opens no channels
  and picks up changes at the next reconcile.
- **Closing** the Project makes writers readers and clears the [Booking Link](booking-link.md); the matter page links
  the calendar until [Project Calendar Retirement](project-calendar-retirement.md) completes. An hourly [event
  backup](project-calendar-event-backup.md) keeps event revisions after the live calendar is deleted.

Provisioning, staff invitations, the CLI, and staging checks are in [Deadlines, Tasks, and
calendars](../deadlines.md#project-calendars).

The table is `calendar_watch_channels`.
