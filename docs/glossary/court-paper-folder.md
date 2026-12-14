---
title: "Court Paper Folder"
description: >-
  A Court Paper Folder is one court filing's folder under a Motions, Pleadings, or Stipulations Work Product Matter
  Folder, holding only Outlines, Drafts, Pre-Filing, Exhibits, and File-Ready.
---

A Court Paper Folder holds one court filing as it is prepared: a directory directly below `Motions (Work Product)`,
`Pleadings (Work Product)`, or `Stipulations (Work Product)` in a [Matter Folder](matter-folder.md) tree, such as
`documents/Work Product/Motions (Work Product)/<Motion>/`. It holds five subfolders and any loose files, such as a memo:

- `Outlines/` — outlines and notes.
- `Drafts/` — one current Word draft per paper, named `YYYY.MM.DD_<kebab-title>-draft-v.N.docx`.
- `Pre-Filing/` — rendered PDFs waiting for a case number or a date, which `navigator project packet promote` moves to
  `File-Ready/`.
- `Exhibits/` — each [Exhibit Set](exhibit-set.md).
- `File-Ready/` — the PDFs to file, named `YYYY.MM.DD_<kebab-title>.pdf` with no `draft` and no version.

When a Pointer moves a document into File-Ready or lands a new revision there on the Project's Forgejo main branch,
Navigator posts an update with the document's Blob attached in the Project's private Slack channel. The Forgejo push
webhook uses HMAC verification. The Firm's Slack bot needs the
[files:write](https://docs.slack.dev/reference/scopes/files.write/) scope and access to the unshared private channel.

The local `navigator project gate` holds each Court Paper Folder to rules `C005`–`C012`: the layout, the names, one
current draft, PDFs only in `File-Ready/`, no drafting placeholder or highlight, and every exhibit cite resolved to one
Exhibit Set and a page inside it. A `packet.yaml` beside the subfolders makes the folder a [Filing
Packet](filing-packet.md). A File-Ready break fails the gate; a draft's only warns. Every other Matter Folder is outside
these rules, so a Project with no court papers is unaffected.

- Rules: [`rules::court_paper`](../../rules/src/court_paper.rs) · Walk:
  [`projects::court_paper`](../../cli/src/projects/court_paper.rs) · Codes:
  [`docs/gate.md`](../gate.md#c-family--content-pages)
