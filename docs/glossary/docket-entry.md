---
title: "Docket Entry"
description: >-
  One typed entry on a litigation case's docket — the court's own record of what was filed or served.
---

One typed entry on a litigation case's docket — the court's own record of what was filed or served. The generic spine
every case record hangs off, mirroring how a court docket actually works: a numbered list of typed entries rather than a
table per instrument. A new niche instrument type is one value in the closed, code-extended `kind` set, never a
migration.

**The docket is the court's docket.** An entry the court has on its docket (a filing, an order, a notice, a hearing or
trial it set) carries the court's own entry number, exactly as the court's website shows it, and renders as `D.I. n`.
What the spine also records but the court does not docket (discovery served or answered, a subpoena, an expert
disclosure, a settlement, and an `event` such as an engagement letter signed, a meet-and-confer, a mediation or a letter
to a third party) numbers `E1`, `E2`, ... so it can never collide with a court number. It shows as matter activity on
the Case Timeline and carries no D.I. number.

The entry number is **text, not an integer**. Real dockets use attachment sub-numbers such as `29-1`, and an entry list
has to reference them exactly.

An eFileNV service notice can link a filed PDF while its court entry number is pending. Use `navigator project docket
add --number-pending` when the number is missing and supply the date the court set for a hearing. A pending entry
retains its filing and remains visible on the timeline. Renumber leaves its filename in place until a known number is
recorded against the same document.

A filed document is named for the entry's [DKT Number](dkt-number.md).

An entry with **no document attached is a meaningful state**, not an error: it renders as *source pending*.
Staged-versus-pending is derived from whether the document link exists, never from hand-maintained copy.

A **hearing** or **trial** records when the court set the appearance in `scheduled_on`. That field is required for those
two kinds and refused for every other. A continuance is a new docket entry of the same kind carrying the new date and a
`supersedes` link to the prior entry, so the earlier date stays on the record. The project calendar shows the entry no
later entry supersedes. Existing rows that predate `scheduled_on` are reported by a store read; they are never
backfilled. An appearance is a fact the docket records — it is not a Deadlines obligation.

**Docket belongs to litigation.** The case docket is the court record of filings. The cross-practice surface answering
*what is due* is the Deadlines module — litigators speak of *docketing* and corporate lawyers of a *compliance
calendar*, but each maps to one schema noun, the same way Matter maps to Project. This module records what exists; the
Deadlines module answers what is due.

**Read and write path.** `navigator project docket list|add|link-document|supersede` reads and writes a Project's
entries through `GET`/`POST /app/api/projects/{id}/docket` at Lawyer tier, scoped to a participant; `navigator project
docket ingest` records one entry per court notice through the same door. The matter page's calendar joins the docket
with the Project's open Deadlines in date order. The synced `case-timeline` Agent Skill is how a Project keeps its
timeline here rather than in a memo.

**On a Matter Page.** The [Case Timeline](case-timeline.md) (`docket_timeline`) [Section](section.md) renders the
entries with their documents and the open Deadlines in date order, beside `case_caption` and `fact_strip`. Each item's
side (ours, the other side's, or the court's) is derived from the filer, the client Entity and participants, and the
case's recorded posture, never typed; a stipulation counts for both sides and an entry with no filer stays unattributed.
A verified court filing linked to its Docket Entry is client-visible by default. A client's lens shows an entry only
when its document is client-visible. Restricted or sealed copies stay internal, and the client lens withholds those
entries, including their metadata.

**Which case a pleading serves.** A pleading in a Project that litigates more than one case declares `docket:` — a case
number the Project lists under `dockets:` in its `navigator.yaml` — and its caption carries that case number, printed in
the Project's declared spelling after a case-insensitive match. A value the Project has not declared refuses to render,
and a pleading that declares no `docket:` captions itself with the `matter:` block's own case number; the `N133` gate
advisory reports a Project pleading that leaves the key out, so a multi-case filing never rides a quiet default. A
state-court case number of any shape is a valid `dockets:` entry: a California number such as `00CV000000` and a Nevada
district-court number such as `D-26-000000-D` (case-type letter, two-digit year, six digits, department or type suffix)
are declared, matched and printed the same way.

**A register without entry numbers.** A Nevada district court's register of actions lists entries by date, not by a
CM/ECF entry number. The Project numbers those entries itself, in register order: the oldest entry is `1`, and entries
filed the same day keep the register's order. The [DKT Number](dkt-number.md) then applies unchanged. A filed date or
the case number is not an entry number, and the DKT name refuses it.

- Commands: [`store::cases`](../../store/src/cases.rs) · Schema:
  [`case_docket_entry`](../../store/postgres/schema.sql)

The table is `case_docket_entry`.

Schema: [`case_docket_entry`](../../store/postgres/schema.sql).

Docket ingest queues each person on a saved court notice's service list after recording the numbered Docket Entry. A
retry reuses the entry's contact job. Run `navigator project docket service-list-status` for written, pending, and
failed counts. The job writes a Person and a Relationship Log observation without granting Project access.
