---
title: "Closed Repository"
description: >-
  A Closed Repository is a ZIP archive of a Project's final working tree, filed when the repository is no longer needed.
---

An [Asset](asset.md) kind (`kind: closed_repository`): a ZIP of a closed [Project](project.md)'s repository working tree
at its final commit, with no git history, filed on the matter once the repository is redundant. `navigator project
close` files it after checking that `origin/main`, the local `HEAD`, and `main` on each recorded forge agree; see
[Project lifecycle commands](../project-repositories.md#project-lifecycle-commands).

Code: `rules::kind::Kind::ClosedRepository`, `rules::kind::Kind::valid_for`, `mcp::tools::delete_closed_repository`.

- Asset lane only: `Kind::valid_for(Lane::Template)` refuses it, so no template declares this kind.
- Re-archiving files a new revision of the same asset. A Project closed with `--no-repository` files none, and a note
  records that.
- It is a working-tree snapshot, not the recovery record. Deleting the repository from its forge is a separate,
  deliberate step taken only after this document exists and its recorded commit SHA matches the live HEAD, a committed
  [Project Recovery Archive](project-recovery-archive.md) cut after the close holds a verified Git bundle with that
  HEAD, every required [Handoff Bundle](handoff-bundle.md) is acknowledged, and no [Legal Hold](legal-hold.md) stands on
  the matter.
