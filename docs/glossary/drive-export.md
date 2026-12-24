---
title: "Drive Export"
description: >-
  A Drive Export copies a Project's current documents to a Google shared drive after every merge to main.
---

Navigator storage stays the authority for a [Project](project.md)'s documents. The export is a readable copy. Navigator
never reads documents from it, and it is separate from the [Drive Ingest Folder](drive-ingest-folder.md) and [Client
Submissions](client-submissions.md).

An Owner sets one shared drive ID for the [Firm](firm.md) on the Firm edit page. A Firm with no ID has no export, and
each merge says so. Navigator refuses to export to a drive that allows sharing outside its members or outside the
organization, and to the drive it reads documents from.

After a merge passes its document check, the Project's CD run asks Navigator to export. Navigator copies the files. The
runner receives no document and no Drive credential, and it can start only its own Project's export.

- Each Project has one folder named for its code. Documents keep their names and paths inside it.
- Every run compares all current documents with Drive and sends only what is missing or changed. The first run also
  copies older documents.
- Each document keeps one Drive file. A revision replaces that file's bytes. Navigator checks the size and SHA-256 that
  Drive reports after each upload.
- A run writes the revision current when it runs, so a late run cannot replace a newer one.
- A document purged from Navigator is deleted from Drive too, unless a Legal Hold protects it. Navigator tries again
  until the deletion succeeds.
- A document whose pointer was removed stays in Drive. The result names it for review.

`navigator push` shows the result for the merge commit. Repository backups are a separate daily job.

Code: `store::drive_export`, `cloud::drive::ExportDrive`, `store::firms::export_drive`.

The table is `drive_export_item`. It records each item's Drive file.

The table is `drive_export_run`. It records each run's result.

The table is `drive_export_purge`. It records the revisions a purge keeps out of later exports.
