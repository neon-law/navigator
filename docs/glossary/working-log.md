---
title: "Working Log"
description: "An append-only, privileged session log per Project, read newest first by every agent session."
---

An append-only, firm-internal session log stored in Navigator for one [Project](project.md). Every agent session starts
by reading the newest entry and ends by prepending a new one carrying the session timeline, decisions the lawyer made
and what they mean, and a "next session starts here" list.

Working log entries are privileged, internal, and never client-visible. The server exposes no edit or delete path, and
the database rejects updates and deletes; a correction is recorded as a new entry above.

Code: `store::working_log::WorkingLogEntry`, `store::working_log::append`, `store::working_log::latest`,
`portal::working_log_api`.

- `navigator project log add --body-file <path>` prepends an entry through `POST /app/api/projects/{id}/working-log`.
- `navigator project log show [--last N]` reads the newest entries through `GET /app/api/projects/{id}/working-log`.

The table is `working_log`.
