---
title: "Filing Packet"
description: >-
  A Filing Packet is the set of papers a lawyer reviews for filing: a revision manifest that pins the exact Document
  revisions reviewed, and a Court Paper Folder's packet.yaml that drives the packet check, promote, serve, and view
  verbs.
---

A Filing Packet is the set of papers a lawyer reviews for filing, held by two manifests. The revision manifest lists
[Document Revisions](revision.md) in filing order and pins, per item, the exact source and PDF revision the [Lawyer
Review](lawyer-review.md) covered. The folder manifest, `packet.yaml`, sits beside a [Court Paper
Folder](court-paper-folder.md)'s subfolders and drives it from preflight to [Service](service.md).

Code: `cli::projects::packet::Manifest`, `cli::projects::packet::check::check_folder`,
`cli::projects::packet::serve::matrix`, `cli::document_packets::check_filing_packet`.

- A missing or superseded revision blocks readiness, and changing an item's intended source requires a new review. The
  lawyer authorizes any submission separately.
- `packet.yaml` records what the papers do not: the court profile, the case number once the Clerk assigns it, named
  dates, each recipient's role, Service method, address and papers, and the declarant of service. It lives under the
  Git-ignored `documents/` because recipients' addresses are matter facts; the revision manifest and its report stay in
  the private matter workspace.
- `packet promote` writes to `File-Ready/` only when the check is clean. The declaration of service takes its service
  date from the recorded delivery and leaves it blank in an undated dry run; the declarant fills the signing date at
  signing.
- A Clark County initial filing keeps the requested hearing setting, court confirmation, continuance, emergency
  presentation, and waiver as separate evidence, and keeps the prior confirmed setting beside a replacement. An amended
  date stays operative until counsel confirms the revision.

Manifest formats, the `packet` verbs, and the Clark County procedure: [Filing packets](../filing-packets.md).
