---
title: "Pre-Filing PII Check"
description: "Checks local feedback against authorized Project, Person, and Entity identifiers before external filing."
---

The pre-filing PII check refuses feedback containing private identifiers before it is filed in an outside tracker.
`navigator project feedback-check --all-projects` reads the complete Project list visible through the caller's firm-side
participation and resolves each Project by its stable id. It scans the draft title and body locally against Project
codes and names, participating and referenced Persons' display and structured names, mailboxes, phones and contact IDs,
and client and referenced Entities' names, phones, URLs, contact IDs and standardized EINs. Other supplemental metadata
stays out of the response. Generic patterns also refuse contact details, case numbers and long identifiers. Add `--term`
for private names the store does not know. Show the checked text to the lawyer before filing.

On registered house sites, the check treats an exact published site operator or law firm name as public when it is the
entire Project title or identifier. Titles with additional text, Project codes, participant names, other identifiers,
and explicitly supplied private terms still receive the usual checks.

The terms come from `GET /app/api/projects/{id}/private-terms` with the caller's `site login` session. Only a firm-side
participant reads that door; others receive the same 404 an unknown Project receives. `--host`, or the checkout's host,
picks the deployment. A refused per-Project read names that Project's code. With `--all-projects`, the check continues
past a refused matter, scans every matter whose terms resolved, and prints `coverage incomplete: N matters unresolved`
as the first line of its output — a partially covered scan is never clean, and the command exits `2`. A failed Project
list read, unknown code, or ambiguous code refuses the whole check. No incomplete check ever counts as clean. The draft
never leaves the machine. Findings name categories and replacement placeholders, not the matched private values.

`--staged` checks staged paths and added text. `--range <revision range>` (for example `origin/main..HEAD`) checks every
outgoing commit's message, paths, and added text, including text removed again before the branch tip. `--pr-title` and
`--pr-body-file` check the exact pull request draft. Findings identify the source and line without repeating a flagged
path. An unreadable Git input refuses the check.

`--git-private-terms-only` uses resolved or explicit private terms for Git content so generic patterns do not flag every
synthetic fixture or hash. Draft files and PR fields retain generic checks. The [publication
workflow](../public-contributor-safety.md#check-before-sharing) pairs this with snapshot and PII scanning and review of
binary files.

`--project <Project code>` limits a scan to explicitly selected Projects. Without `--all-projects` or `--project`,
`--term` and generic-pattern scanning work offline. A clean scan is coverage for the identifiers and patterns checked;
it does not authorize quoting matter text or replace lawyer review.

See [`cli::projects::feedback_check`](../../cli/src/projects/feedback_check.rs) and
[`cli::feedback_scan::scan`](../../cli/src/feedback_scan.rs).
