---
name: today
description: Give a read-only brief of today's Navigator Deadlines, calendar events, and Tasks. Use for /today.
---

# Today

Use the lawyer's local date and IANA time zone. Honor the requested Project or host scope. For a workspace-wide brief,
use the production hosts identified in the workspace instructions or top-level Project manifests. Include staging only
when requested. Read under the lawyer's existing Navigator session for each host.

## Read the agenda

Check the installed command's help before choosing flags.

- For each in-scope host, run `navigator calendar --date <YYYY-MM-DD> --timezone <zone> --host <host> --json` when
  supported. Read `entries` and `overdue` for events, Deadlines, and Tasks. Use `undated_tasks` for open Tasks without a
  due date. Check `coverage.deadlines`, `coverage.calendar`, and `coverage.tasks` independently.
- Use `navigator project deadline brief --due-by <YYYY-MM-DD> --timezone <zone> --host <host> --json` if the dated
  agenda is unavailable. For one Project, use the same command with `--project <code>`.
- For a workspace-wide brief on older releases, use `navigator calendar events` with `--host`, `--start` and `--end`
  when supported. Pass consecutive local midnights in RFC 3339 for the bounds.
- For an agenda without Task coverage, use `navigator project task list --open --host <host>` when supported. Add
  `--project <code>` for one Project. Filter dated rows to today or earlier and count open undated Tasks. Use the
  workspace Tasks page at `/app/tasks` when the Task CLI read fails, and report which Projects it covered.
- Keep successful results when another read fails. A nonzero exit can come with useful JSON and incomplete coverage.
  Report unreadable hosts, Projects, and calendars. Say a category is empty only for the scope that was read.
- Deduplicate Deadline IDs across hosts and preserve the original Project, Deadline and source links. Distinct rows
  with the same title remain distinct. Collapse repeated calendar events when their event ID and start time match.

## Present the brief

Lead with hearings and the Firm's court, statutory, and contract work due today or still open past the recorded time.
Flag unverified dates, placeholder times, and missing authority when relevant. Use recorded times and sources. Leave
legal date calculations and confirmation to the lawyer. Label opponent obligations so the lawyer can see what to watch.

Then list today's calendar events and Tasks, followed by overdue Tasks. Group repeated operational work, such as release
follow-ups, with a count and keep individual record links available. Show the date, time zone and coverage. Keep the
brief in the lawyer's session.

Keep `/today` read-only. The Gmail MCP connector is the only path for Gmail mailbox operations. Agents never send email.
Every composed email remains an unsent draft for the lawyer to send personally.
