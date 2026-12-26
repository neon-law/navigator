---
title: "Pre-Filing PII Check"
description: "Checks local feedback against authorized Project, Person, and Entity identifiers before external filing."
---

The Pre-Filing PII Check flags private identifiers before publication. A Clerk, Lawyer, Admin, or Owner signed in
through `navigator site login` runs the authenticated check. It applies when Git `user.email` is on `neonlaw.com` or
`guiebshook.com`, the identities that can hold matter data; for any other identity the command skips
[Project](project.md) screening and keeps the local checks. The Project scope is the caller's normal participation
scope, including supervised Projects for Clerks.

The CLI keeps the draft and Git content local. It sends blinded candidates to Navigator. The server evaluates them with
a fresh key for the batch and returns a proof and keyed term outputs. The CLI verifies the proof and identifies matches
locally. The API never returns the plaintext identifier list.

- Private terms cover Project codes and names, participating and referenced Persons' names, mailboxes, phones, and
  contact IDs, and client and referenced Entities' names, phones, URLs, contact IDs, and standardized EINs.
- `--term` adds a local term. Generic patterns for contact details, case numbers, and long identifiers also run
  locally. `--git-private-terms-only` limits Git content to stored and explicit terms. Draft files and PR fields keep
  the generic checks.
- For an incomplete Project scan, the command prints the number of unresolved Projects and exits `2`. Unknown or
  ambiguous Project codes, failed authorization, invalid proof, unreadable Git input, and exhausted screening budgets
  also refuse the check.
- Findings name categories, replacement placeholders, and the source line without exposing the matched private value
  or a flagged path.
- The check reports coverage for the identifiers and patterns it scanned. Review the actual text before publication.

[Check before sharing](../public-contributor-safety.md#check-before-sharing) describes setup and flags.
