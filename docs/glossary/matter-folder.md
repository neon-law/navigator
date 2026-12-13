---
title: "Matter Folder"
description: "A Matter Folder is one of the lawyer-facing folders in a Project checkout that hold git-ignored bytes."
---

A Matter Folder holds Git-ignored [Document](document.md) bytes in a Project checkout. Not every Project is a litigation
case, so a Project's folders are whatever its checkout holds below `documents/`: a transactional matter, the firm's own
records, or a lawyer's own Project lays out its own, and a litigation matter can add folders named for that case. Sync
keeps each folder the owner makes, follows a file the owner moves, and never moves a document into a standard folder or
recreates one the owner deleted. A Pointer's `folder:` may name any such folder.

The standard folders are a litigation matter's starting point. On a fresh checkout, `navigator project sync` creates
five folders under `documents/`:

- `Client Production`
- `Correspondence (Served)`
- `Docket Filings`
- `Engagement`
- `Work Product`

`Work Product` has seven default subfolders: Client Calls, Correspondence, Discovery, Motions, Pleadings, Research, and
Stipulations. Each carries the `(Work Product)` suffix. Sync leaves the folders in an established checkout to the
lawyer. A matter can add an optional `Emails` folder for original email. Paper correspondence belongs in `Correspondence
(Served)`.

New files synced from a Matter Folder keep the path below `documents/` in their [Document
Identity](document-identity.md). For example, `documents/Docket Filings/DKT 0004 - Notice.pdf` gets `blobs/Docket
Filings/DKT 0004 - Notice.pdf.yaml`. The same path rule applies to Work Product subfolders. Sync uses each existing
Pointer's identity and placement, including recognized legacy folders and rootless slugs.

A document's [Pointer](pointer.md) lives at `blobs/<slug>.yaml`, never in a Matter Folder. Its optional `folder:` key
names the Matter Folder — a `Work Product` subfolder's name is its whole path below `documents/`. Without one, the
folder follows from `kind`: `exhibit` → Client Production, `letter` → Correspondence (Served), `pleading`, `filing`, and
`order` → [Docket Filings](docket-filings.md), `memo` → Research (Work Product), `motion` → Motions (Work Product),
`stipulation` → Stipulations (Work Product), `transcript` → Client Calls (Work Product), `onboarding` → Engagement,
`receipt` → Costs, and all other kinds → Work Product. The `Client Production/Agreements` and `Client
Production/Screenshots` subfolders (LAW-215) hold their documents only where a pointer's `folder:` names them or a
migration filed them there; no `kind` maps to them by default. New files dropped into Motions (Work Product) upload as
`filing` with their folder recorded explicitly.

The Documents page shows folders that contain a Document the reader can see, directly or in a subfolder. Each Document
appears at its path below `documents/`. The page reads the live Document's folder and falls back to its kind's default.
The move form offers the standard folders and each folder the Project laid out for itself. A Project that uses folders
of its own shows only the folders its documents sit in; one on the standard layout also shows the empty standard
folders. A client sees each shared Document once as its newest shared revision.

- Vocabulary: [`store::document_pointers::MatterFolder`](../../model/src/document_pointers.rs) · Layout:
  [`cli/src/document_layout.rs`](../../cli/src/document_layout.rs)

Recursive Drive imports keep placement separate from Document Identity. A Pointer's optional `checkout_path:` names the
complete safe path below `documents/`; it already contains its Matter Folder prefix, so the CLI adds none. Internal tree
paths retain canonical prefixes once. Client Submissions is an external intake channel, not another Matter Folder: its
files are placed under Client Production with their nested subpaths preserved. The original provider root ID and
relative path remain Asset provenance. Moving a provider file changes placement, not its slug.
