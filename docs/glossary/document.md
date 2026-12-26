---
title: "Document"
description: "A Project-scoped Asset with searchable metadata and a content-addressed byte pointer."
---

A matter document: a Project-scoped [Asset](asset.md) carrying the metadata callers see (`filename`, `kind`, `source`,
`received_at`) alongside a content-addressed byte pointer. The bytes live in object storage and the `asset` row is the
canonical pointer; raw legal-document bytes never enter [Project](project.md) Git.

Code: `store::assets::Asset`, `store::assets::for_project`, `cloud::StorageService`.

- `kind` is a closed asset-lane classification from `rules::kind::Kind` (`valid_for(Lane::Asset)`). Upload through
  `POST /app/api/projects/{id}/documents` or `navigator site document upload` requires it (`400 kind_required`); inbound
  email attachments file as `unclassified`. Limits: [Upload limits](../project-repositories.md#upload-limits).
- In a Project repository, `blobs/` holds each document's committed [Pointer](pointer.md) and `documents/` holds the
  Git-ignored [Blobs](blob.md) that `navigator project sync` uploads or pulls down. Neither is a second document store.
- An OCR transcript is a `transcript` revision whose `derived_from` records the source's asset id, revision number, and
  SHA-256, so a check can tell when the source has moved on. `transcript_quality` is `machine` until a lawyer uploads a
  proofread revision on the same slug. OCR text belongs in object storage and an ignored local body, never Project Git.
- Each live revision has a row in the [Document Index](document-index.md), and its text is searchable by meaning as
  [Document Passages](document-passage.md) when the Firm has chosen an embedding model.
- The lawyer sees **Internal** or **Shared with client** on each revision; the client sees only folders containing
  shared files.

Distribution copies and OCR commands: [Distribution copies and OCR
transcripts](../project-repositories.md#distribution-copies-and-ocr-transcripts).
