---
title: "Soft Deletion"
description: >-
  A Soft Deletion hides a document and its whole revision chain from clients for 180 days before the retention purge
  expunges it.
---

How a [Document](document.md) leaves a Project without being destroyed on the spot. Every [Revision](revision.md) of its
[Document Identity](document-identity.md) is stamped together with `deleted_at`, `purge_after` (`deleted_at` plus 180
days), the lawyer-tier person who deleted it, and, when a removed pointer caused it, that commit (`deleted_commit_sha`).
The commands are in [Project repositories](../project-repositories.md); the archive lane is in [Project recovery
archives](../project-recovery-archives.md#soft-deleted-chains-and-the-purge).

Code: `store::assets::soft_delete`, `store::document_retention::restore_chain`,
`portal::expunge::purge::purge_expired_documents`.

- The chain drops out of the client's matter page, client downloads, and default lists. A lawyer can still read it and
  restore it, which clears the stamps and returns the whole revision history. A `closed_repository` archive is never
  soft-deleted.
- The retention lane copies every revision to the private archived-projects bucket and verifies size and SHA-256 before
  removing active copies, keeping any object another unpurged row needs. Until then the chain stays recoverable; reads
  and restores use the verified archived copy.
- When `purge_after` passes, the daily purge runs the governed expunge under the `retention` category with the
  authority each Firm configured (a person holding that Firm's recovery-archive capability) and marks the rows purged.
  No bucket age rule stands in for it.
- Three things stop a purge without an error: a [Legal Hold](legal-hold.md) on the chain, rechecked immediately before
  the expunge; a closed Project with neither a [Closed Repository](closed-repository.md) nor a committed recovery
  generation cut after the close; and missing authority. The purge keeps any archived copy another live or held row
  needs and records each removal so a [Project Recovery Archive](project-recovery-archive.md) reports a purge rather
  than damage.
- A purged document cannot be restored.
