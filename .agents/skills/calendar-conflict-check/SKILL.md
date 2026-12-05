---
name: calendar-conflict-check
description: Check Calendar access at Project session start and verify availability before naming or accepting a time.
---

# Check calendar access

Follow **Find the term first** in `AGENTS.md` for the Project Calendar and Attorney Calendar definitions.

At session start, read the Project code and host from `navigator.yaml`. Use `navigator site whoami --host <host>` to
identify the signed-in user. Choose a short upcoming window and run both read-only probes:

```bash
navigator calendar events --host <host> --start <RFC3339> --end <RFC3339>
navigator calendar freebusy --project <code> --attorney <signed-in-email> --host <host> \
  --start <RFC3339> --end <RFC3339>
```

The first command reads the user's primary calendar. The second checks that user's availability alongside the shared
Project Calendar and its Deadlines. Pass the signed-in address every time to keep other users outside the check. Report
any failed read and its reason. The user can register their own calendar with `navigator calendar register --host
<host>`. Refer a share or delegation error to the calendar owner or Workspace admin.

If the session uses the Google Calendar chat connector, also call `list_calendars` with a limit of one. A successful
list confirms connector access only. On a scope error, tell the lawyer which read failed and what the connector
reported. Ask them to reconnect it, start a fresh session so it picks up the grant, and repeat the probe. Keep other
matter work moving while calendar access is being repaired.

Eligible open Project Calendars contribute Busy intervals to Navigator availability through membership. Verify with an
existing Busy event where the participant is absent from the guest list. For a Google booking page, also select the
shared calendar in the appointment schedule's calendars to check for availability.

## Check a proposed time

Before proposing or accepting a time, check the actual window with its UTC offset:

```bash
navigator calendar check --project <code> --attorney <signed-in-email> --host <host> \
  --start <RFC3339> --end <RFC3339>
```

Proceed only when the required reads succeed and the check reports `clear: true`. A conflict or duplicate needs another
window. If a required read fails, report availability as unknown and pause scheduling until it succeeds.

## Create, move, or tidy an event

Read the Project code from `navigator.yaml`. For every connector and CLI command, title the event `<code>: <title>`.
Keep an existing prefix once. Before creating, list the events for that day and compare the Project and both ends of the
slot. Reuse a match and rename an unprefixed match in place. Record internal preparation, verification, and follow-up
work as Project Tasks. For legacy internal Deadline markers, use `navigator project deadline task-disposition preview`
and review the source before changing the Navigator record.

When asked to collapse duplicates, keep the prefixed event. Inspect the other event's full guest list. Delete it only
after confirming it is the same Project and slot and has no guests. Preserve events with guests or an unknown guest
list. Move events using a connector authorized to read and write. Report a missing permission and use a connector that
has it.

## Synthetic acceptance check

Use an isolated Google Calendar. Repeat on an isolated Outlook calendar only after the Firm explicitly selects Microsoft
365 Calendar in the browser and grants read and write access. Use synthetic events throughout.

1. Seed a guest-free `Hearing` for a sample Project. Record its event ID, start, and end.
2. Create a reviewed hearing Deadline titled `Hearing` with the same calendar slot. Sync twice, including a repeated
   Deadline entry. List the day. Expect one event with the original ID and title `<code>: Hearing`.
3. Create a meeting titled `<code>: Call` in another slot. Expect exactly that title with one prefix.
4. Seed a guest-free duplicate of the hearing and tidy the slot. Expect the prefixed ID to survive. Repeat with a
   guest on the duplicate. Expect both IDs and the guest list to survive.
