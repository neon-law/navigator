---
title: "Filing Packet"
description: >-
  A Filing Packet is the set of papers a lawyer reviews for filing: a revision manifest that pins the exact Document
  revisions reviewed, and a Court Paper Folder's packet.yaml that drives the packet check, promote, serve, and view
  verbs.
---

A Filing Packet has two manifests. The revision manifest pins what the lawyer reviewed in Navigator; the folder
manifest, `packet.yaml`, drives the local Court Paper Folder from preflight to service.

## Revision manifest

A Filing Packet manifest lists [Document Revisions](revision.md) in filing order. Each item names its intended source
revision. After [Lawyer Review](lawyer-review.md), record the exact source and PDF revision the lawyer reviewed in the
item's `review` block. Leave that block absent for items awaiting review. Keep the manifest and its report in the
private matter workspace.

```yaml
items:
  - source_revision: 00000000-0000-7000-8000-000000000001
    review:
      source_revision: 00000000-0000-7000-8000-000000000001
      pdf_revision: 00000000-0000-7000-8000-000000000002
  - source_revision: 00000000-0000-7000-8000-000000000003
```

Get the revision IDs from `navigator site document log`. Immediately before handoff, run:

```bash
navigator site document filing-packet-check --project <code> --manifest <path>
```

The report shows each item's current source revision and readiness. Missing or superseded revisions block readiness.
Changing the intended source also requires a new review. The command returns 1 if any item needs attention and 2 if the
check cannot run. The lawyer authorizes any submission separately.

## Court Paper Folder manifest

A Filing Packet is a [Court Paper Folder](court-paper-folder.md) and the `packet.yaml` beside its subfolders. The
manifest records what the papers do not: the court profile key, the case number once the Clerk assigns it, named dates
such as `hearing` and `presentation`, each recipient with a role, a [Service](service.md) method, an address, and the
papers they receive, and the declarant who signs the declaration of service. It lives under the Git-ignored `documents/`
because recipients' addresses are matter facts; `project sync` and `project gate` treat it, and the `packet.html` page
beside it, as working state rather than documents.

```yaml
court: wa-clark-superior
case_number: ""
dates:
  hearing: 2027-01-15
recipients:
  - name: Opposing Counsel
    role: opposing_counsel
    counsel_for: Respondent
    method: e_service
    address: counsel@example.com
declarant:
  name: Pat Sample
  business_address: 300 Sample Road, Sampleton
  executed_at: Sampleton, Washington
```

- `navigator project sync --pull` downloads newer live revisions only. It never uploads, deletes, or refiles; it keeps
  local edits; it moves each replaced local copy to `documents/.replaced/<stamp>/` and prints what changed.
- `navigator project packet check` runs the e-filing preflight over every PDF in `Pre-Filing/` and `File-Ready/` under
  the court profile, a county filing skill's checklist as data. An open finding fails. A blank the next step fills, such
  as an unassigned case number in `Pre-Filing/`, is reported as expected.
- `navigator project packet promote` stamps the case number and dates into each `Pre-Filing/` paper's Word source,
  renders it with LibreOffice, strips the PDF's metadata, and writes it to `File-Ready/` only when the check is clean.
- `navigator project packet serve` prints the recipient-by-paper matrix, flags a recipient listed at two addresses,
  composes the declaration of service, and, after service, records each delivery as a Service.
- `navigator project packet view` writes `packet.html`: the papers by stage with pages, signature, and open blanks; the
  selected PDF; and a Serve tab with the matrix.

- Code: [`projects::packet`](../../cli/src/projects/packet/mod.rs) · Profiles:
  [`courts.yaml`](../../cli/src/projects/packet/courts.yaml) · Stamping: [`word::stamp`](../../word/src/stamp.rs)
