---
title: "Document"
description: "A Document is a Project-scoped Asset with searchable metadata and a content-addressed byte pointer."
---

For a distribution copy, run `navigator site document sanitize --project <code> --file <source.pdf> --out <new.pdf>
--letterhead <approved.pdf>` from the Project checkout. Poppler and Tesseract run locally. The command checks the
first-page header against the approved reference and the Project Brand, checks for draft text, and writes a new PDF from
rendered pages. The report lists source structures omitted from the new PDF. Resolve redaction annotations and optional
layers in a PDF editor before running it. Add `--record` to file the checked copy as a separate internal Document.

Before handing off selected Document revisions, run `navigator site document export-preview --project <code> --revision
<asset-id> --revision <asset-id>`. The preview reports the exact revision, filename, digest, visibility, and Matter
Folder for each selection. Review the Work Product flags before approving delivery. The command reads metadata through
the Firm's Project access and writes no export.

A matter document — a project-scoped [Asset](asset.md) carrying the metadata callers see (`filename`, `kind`, `source`,
`received_at`) alongside the byte pointer. `kind` is a closed asset-lane classification from
[`rules::kind::Kind`](../../rules/src/kind.rs) (`valid_for(Lane::Asset)`). `POST /app/api/projects/{id}/documents` and
`navigator site document upload` require it; omitted or blank is `400 kind_required`. Inbound email attachments still
file as `unclassified`. Each upload path's per-file and per-batch limits, and what a caller over one sees, are in
[Upload limits](../project-repositories.md#upload-limits).

An OCR transcript is another `transcript` Document revision. Its `derived_from` field records the source Document's
asset id, revision number, and SHA-256, so a live document check can tell when the source has moved on. Its
`transcript_quality` is `machine` until a lawyer proofreads and uploads a newer revision as `proofread` on the same
slug. OCR text belongs in object storage and an ignored local body, never in Project Git. `navigator site document
transcribe <pointer>` renders and OCRs each PDF page locally. Use `--text-file` to file a reviewed UTF-8 transcript
against the same source revision.

> **Source of truth = object storage plus the assets row.** When the application generates or proxies a document (a
> rendered retainer PDF, a raw inbound email body), the bytes land in object storage via
> [`cloud::StorageService`](../../cloud/) and the `assets` row is the canonical pointer. A Project repository carries
> the source-side document contract in two root folders: `blobs/` holds each document's committed
> [Pointer](pointer.md), and `documents/` holds the Git-ignored [Blobs](blob.md) staged for, or pulled down by,
> `navigator project sync`. Sync uploads each staged file, writes its Pointer, and keeps the local copy. Neither folder
> is part of the portal bundle or a second document store. Raw legal-document bytes never enter Project Git.

The Documents tab opens one folder at a time. Follow the breadcrumbs to return to a parent folder. The lawyer sees
**Internal** or **Shared with client** on each revision. The client sees folders containing shared files.

- Schema: [`asset` in the PostgreSQL schema](../../store/postgres/schema.sql) Queries:
  [`store::assets`](../../store/src/assets.rs) Model: the PostgreSQL `asset` table
