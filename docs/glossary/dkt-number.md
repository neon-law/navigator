---
title: "DKT Number"
description: >-
  The four-digit, zero-padded court entry number that prefixes a Docket Filings document's name; it equals its Docket
  Entry's number.
---

The four-digit, zero-padded court entry number that prefixes a [Docket Filings](docket-filings.md) document's name; it
equals its [Docket Entry](docket-entry.md)'s number. An attachment keeps its suffix (`DKT 0029-1`).

Code: `model::cases::filing_name`, `cli::projects::docket::renumber::run`.

- **Name.** `DKT NNNN - <title>.<ext>`, flat in `documents/Docket Filings/` with no per-docket subfolder; its
  [Pointer](pointer.md) is `blobs/DKT NNNN - <title>.<ext>.yaml`. The title is the docket's text with each of
  `/ \ : * ? " < > |` and every control character turned into `-`, cut to at most 120 characters within the 255-byte
  filename limit. The entry itself keeps its title verbatim until a lawyer retitles it.
- **Gaps are expected.** An entry with no document, such as an electronically issued summons, has no file.
- **Never a fallback.** A court whose register does not number entries takes the number the Project gives each entry
  (see [Docket Entry](docket-entry.md)); the name never falls back to a date or the case number.
- **Enforced.** `docket ingest`, `docket add --slug`, `docket link-document`, and `docket retitle` apply the name. The
  Project gate requires it once one numbered entry links the document, and accepts an [Unresolved Docket
  Link](unresolved-docket-link.md) without inventing an entry number.
- **Collision.** A Project listing several `dockets:` shares one flat folder, so two cases with the same entry number
  collide; ingest treats the later notice as already filed.

Renaming older filings is in [Project repositories](../project-repositories.md#docket-entries-by-hand).
