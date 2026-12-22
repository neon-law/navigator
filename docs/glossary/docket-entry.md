---
title: "Docket Entry"
description: >-
  One typed entry on a litigation case's docket — the court's own record of what was filed or served.
---

One typed entry on a litigation case's docket — the court's own record of what was filed or served. It is the generic
spine every case record hangs off, as a court docket is: a numbered list of typed entries, not a table per instrument. A
new instrument type is one value in the closed, code-extended `kind` set, never a migration. The docket records what
exists; [Deadlines](deadline.md) answer what is due (litigators' *docketing* and corporate lawyers' *compliance
calendar* both map to Deadline).

Code: `store::cases::DocketEntry`, `store::cases::EntryKind`, `store::cases::record_entry`, `store::cases::retitle`,
`cli::projects::docket`.

- **Numbering.** An entry the court dockets (a filing, an order, a notice, a hearing or trial it set) carries the
  court's own entry number exactly as the court shows it and renders as `D.I. n`. What the court does not docket
  (discovery, a subpoena, an expert disclosure, a settlement, an `event` such as a signed engagement letter or a
  meet-and-confer) numbers `E1`, `E2`, ... so it never collides with a court number. The number is **text, not an
  integer**, because real dockets use attachment sub-numbers such as `29-1`. A filed document is named for the entry's
  [DKT Number](dkt-number.md).
- **Title.** A lawyer can retitle a numbered entry; its number, document, and dates stay. An entry whose number is
  pending keeps its title, because a repeated court notice finds it by that title.
- **A register without entry numbers.** A Nevada district court's register of actions lists entries by date. The
  Project numbers them itself in register order: the oldest is `1`, and same-day entries keep the register's order. A
  filed date or case number is never an entry number.
- **No document is a state**, not an error: it renders as *source pending*, derived from whether the document link
  exists.
- **Hearings and trials** require `scheduled_on`, which every other kind refuses. A continuance is a new entry of the
  same kind with the new date and a `supersedes` link, so the earlier date stays on the record; the calendar shows the
  entry no later entry supersedes. Older rows without `scheduled_on` are reported, never backfilled. An appearance is a
  docket fact, not a Deadline obligation.
- **On a Matter Page**, the [Case Timeline](case-timeline.md) [Section](section.md) shows entries with their documents
  and open Deadlines in date order. Each item's side is derived from the filer, the client Entity and participants, and
  the case's posture, never typed. A verified court filing linked to its entry is client-visible by default; a client's
  lens shows an entry only when its document is client-visible, and withholds restricted or sealed entries, metadata
  included.
- **Which case a pleading serves.** In a Project that litigates more than one case, a pleading declares `docket:`, a
  case number the Project lists under `dockets:` in `navigator.yaml`, and its caption prints that number in the
  Project's declared spelling after a case-insensitive match. An undeclared value refuses to render; a pleading without
  `docket:` uses the `matter:` block's case number, and the `N133` gate advisory reports it. A state-court number of any
  shape (`00CV000000`, `D-26-000000-D`) is a valid `dockets:` entry.

Commands and service-list ingest are in [Project repositories](../project-repositories.md#docket-entries-by-hand).

The table is `case_docket_entry`.
