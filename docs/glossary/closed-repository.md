---
title: "Closed Repository"
description: >-
  A Closed Repository is a ZIP archive of a Project's final working tree, filed when the repository is no longer needed.
---

The [Asset](asset.md) kind `rules::kind::Kind::ClosedRepository` (`kind: closed_repository`) names: a zip of a closed
[Project](project.md)'s repository working tree at its final commit, with no git history, filed on the matter once the
repository is redundant. The [Offboarding](../../templates/notations/neon_law/offboarding__letter.md) close uses its
signed closing letter. `navigator project close <code>` fetches `origin/main` and archives that commit when it equals
the local `HEAD` and `main` on each recorded forge, then closes the Project, files the ZIP, and verifies that each
repository is archived. A mismatch names both commits and holds the close. Re-archiving a closed Project files a new
revision of the existing `closed_repository` asset. The readback reports the commit on each configured forge. Asset-lane
only: `Kind::valid_for(Lane::Template)` refuses it, so no template ever declares this kind.

Use `project close --dry-run` to verify the repositories and main commits without filing or archiving. Use
`--no-archive` to close and file while leaving the forges writable. For an already closed Project, run `navigator
project repository archive <code> --dir <checkout>` to resume filing and archiving after fixing the reported refusal.
`--dry-run` also works on this command. `navigator project status <code>` reports the archived flag and commit on each
configured forge when the site and forge sessions can verify them.

`project close <code> --no-repository` closes a Project that has no checkout, or whose Brand host is retired, reading
the live Project through the signed-in session. It files no snapshot and no Closed Repository; a note on the Project
records that none was filed. `navigator site firm retire <slug> --to <firm>` or `--close --reason <reason>` empties a
Firm of every Project without checkouts, then deletes it; `--dry-run` prints the plan.

Deleting the repository from its forge is a separate, deliberate step an operator (or `delete_closed_repository`) takes
only after this document exists and its recorded commit SHA is checked against the live repository's current HEAD. A
Closed Repository is a working-tree snapshot, not the recovery record: deletion also waits until a committed [Project
Recovery Archive](project-recovery-archive.md) cut after the close holds a verified Git bundle with that HEAD, every
required [Handoff Bundle](handoff-bundle.md) is acknowledged, and no [Legal Hold](legal-hold.md) stands on the matter.
