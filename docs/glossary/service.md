---
title: "Service"
description: >-
  A Service is one record that one served document reached one recipient by one method on one date, from which a
  certificate of service is composed.
---

One served document × one recipient × one method × one date. A Service is the Project-scoped record that a filed
[Document](document.md) revision reached a party: the method (`personal`, `mail`, `certified_mail`, `overnight`,
`e_service`, or `electronic_by_agreement`), the date, the address or e-service handle, the recipient's counsel-of-record
role where one exists, and who served it. Where Navigator did the sending, it links the evidence: an outgoing
[Letter](letter.md) or a sent email.

Code: `model::project_service::ProjectService`, `store::project_service::create`, `cli::projects::service::add`,
`word::service::compose`.

- **A certificate of service is composed, never typed.** A pleading names the served document in frontmatter as
  `served_document:` (its slug below `documents/`), and the renderer reads the `service:` list on that document's
  [Pointer](pointer.md). With no record, a preview omits the certificate and a final render refuses, naming the missing
  records. It is never rendered blank or with a fill-in line for a date, method, or recipient.
- `navigator project service add|list|show` works through `/app/api/projects/{id}/service` at Lawyer tier, scoped to a
  participant. `navigator project sync` writes the live records into the pointer's `service:` list and keeps a
  hand-recorded block while the live Project has none.
- Distinct from a [Service List](service-list.md): the people a court notice was e-mailed to, which is conflicts data,
  not a record of service by the firm.

The table is `project_service`.
