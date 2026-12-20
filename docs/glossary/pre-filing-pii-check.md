---
title: "Pre-Filing PII Check"
description: "Checks local feedback against authorized Project, Person, and Entity identifiers before external filing."
---

The Pre-Filing PII Check refuses draft text that carries private identifiers before it is filed in an outside tracker or
published. It scans locally, against the Project, Person, and Entity identifiers the caller's firm-side participation
can see, plus generic patterns for contact details, case numbers, and long identifiers. The draft never leaves the
machine.

Code: `cli::projects::feedback_check::run`, `cli::projects::feedback_check::private_terms`, `cli::feedback_scan::scan`.

- The terms are Project codes and names; participating and referenced Persons' names, mailboxes, phones, and contact
  IDs; and client and referenced Entities' names, phones, URLs, contact IDs, and standardized EINs. `--term` adds
  private names the store does not know. They come from `GET /app/api/projects/{id}/private-terms`, which only a
  firm-side participant reads; anyone else gets the 404 an unknown Project gets.
- **No incomplete check is clean.** With `--all-projects`, a refused matter is skipped, the output's first line is
  `coverage incomplete: N matters unresolved`, and the command exits `2`. A failed Project list read or an unknown or
  ambiguous code refuses the whole check, as does an unreadable Git input.
- Findings name categories, replacement placeholders, and the source line, never the matched private value or a flagged
  path.
- On a registered house site, an exact published site operator or law firm name is public only when it is the entire
  Project title or identifier.
- `--git-private-terms-only` drops the generic patterns for Git content (so fixtures and hashes pass); draft files and
  PR fields keep them.
- A clean scan covers only the identifiers and patterns checked. It does not authorize quoting matter text or replace
  lawyer review; show the checked text to the lawyer before filing.

Flags and the publication workflow: [Check before sharing](../public-contributor-safety.md#check-before-sharing).
