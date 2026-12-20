---
title: "Matter Folder"
description: "A Matter Folder is one of the lawyer-facing folders in a Project checkout that hold git-ignored bytes."
---

A folder below `documents/` in a Project checkout that holds Git-ignored [Document](document.md) bytes. A Project's
folders are whatever its checkout holds there: a transactional matter, the firm's own records, or a lawyer's own Project
lays out its own, and `navigator project sync` makes that layout the Project's. A [Pointer](pointer.md) lives at
`blobs/<slug>.yaml`, never in a Matter Folder; its optional `folder:` names the folder.

Code: `model::document_pointers::MatterFolder`, `model::document_pointers::MatterFolder::for_kind`,
`cli::document_layout::matter_folder_of`.

- The standard litigation layout is a starting point, not a requirement: `Client Production`, `Correspondence
  (Served)`, `Docket Filings`, `Engagement`, and `Work Product`, whose seven default subfolders carry the `(Work
  Product)` suffix. Sync creates it only on a fresh checkout; it never moves a document into a standard folder or
  recreates one the owner deleted, and it follows a file the owner moves.
- A new file's [Document Identity](document-identity.md) keeps its path below `documents/`.
- Without `folder:`, the folder follows from `kind`: `exhibit` → Client Production, `letter` → Correspondence (Served),
  `pleading`/`filing`/`order` → [Docket Filings](docket-filings.md), `memo` → Research, `motion` → Motions,
  `stipulation` → Stipulations, `transcript` → Client Calls (each `(Work Product)`), `onboarding` → Engagement,
  `receipt` → Costs, all else → Work Product.
- A Pointer's `checkout_path:` names the complete placement below `documents/`, prefix included; moving a provider file
  changes placement, not its slug. Client Submissions is an intake channel, not a Matter Folder: its files land under
  Client Production with their subpaths.
- The Documents page shows only folders holding a Document the reader can see; a client sees each shared Document once,
  as its newest shared revision.

See [Matter folders](../project-repositories.md#matter-folders) for the sync workflow.
