---
title: "Matter Timeline"
description: >-
  A Matter Timeline is a matter's Timeline tab: its dated record in one list, read through the firm's lens or the
  client's.
---

The Timeline tab of a [Matter](matter.md) (`/app/projects/{code}/matter-timeline`). It reads stored records only and
derives no date.

Code: `webapp::matter_redesign::MatterTimeline`.

The firm's Timeline lists the matter's [Docket Entries](docket-entry.md), its [Deadlines](deadline.md) and court dates,
the events on its [Project Calendar](project-calendar.md), and its other activity: communications, documents, Deadline
changes, and signed Notations. Each kind has a filter. Calendar events come from the latest backed-up revision of each
event ([Project Calendar Event Backup](project-calendar-event-backup.md)). Cancelled events and the events Navigator
mirrors from a Deadline or Task ([Project Calendar Event Link](project-calendar-event-link.md)) are left out, since the
Timeline shows the Deadline itself.

The client's Timeline shows three things only:

- the public docket: Docket Entries on the court's docket, linking the verified filed Document, which is shared with
  the client by default; restricted or sealed copies stay withheld;
- communication with the other side: client-visible messages from or to a counterparty participant or opposing
  counsel; a firm-internal note or an unshared call never appears;
- the Project Calendar events the reading client is invited to.

- Views: [`webapp::matter_redesign`](../../webapp/src/matter_redesign.rs) (firm) and
  [`webapp::client_timeline`](../../webapp/src/client_timeline.rs) (client)
- Calendar read: `store::project_calendar::recorded_events`
