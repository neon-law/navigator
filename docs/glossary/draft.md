---
title: "Draft"
description: "Draft is the lawyer’s English name for a Template."
---

**Draft** is the lawyer's English name for a **[Template](template.md)**: the same authored Markdown file and the same
row. *"Send me the engagement draft"* and *"send me the engagement Template"* name one thing. A Draft carries the four
parts a [Notation](../notation.md#notation) is created from; the anatomy is in [`notation`](../notation.md#template).

Code: `store::drafts::Draft`, `portal::dioxus_app::DRAFTS_PATH`.

- A Project repository keeps these files under `drafts/`; `templates/` is the alias spelling, accepted with a rename
  warning, and a repository uses one of the two. A running Notation is a database record, never a file in the
  repository.
- A Draft is versioned by append exactly as a Template is, and a Notation pins the row it was created from. Authored
  source is never re-uploaded over, unlike a [Document Identity](document-identity.md) slug.
- Every `/templates` path has a `/drafts` twin. Public gallery paths redirect permanently (308) to the canonical route,
  keeping suffix and query; the API (`/app/api/drafts/...`) and `/app/admin/drafts` are served by the canonical handlers
  under the same authorization. An alias request is not counted as a visit.
- In Rust, `store::drafts` re-exports `store::templates` and `Draft` is `Template`, with the canonical ids.

Three lowercase uses of "draft" are not this noun:

- The Notation workflow `state` value `draft`, one state in a running Notation's life beside `lawyer_review` and
  `signed`. Signing advances the same Notation rather than creating a second one.
- The [Document Drafts](document-drafts.md) workflow prefix `document_drafts__*`, a system wait state for web-rendered
  review-document rows.
- `review_document.status`, default `draft`: the status of one attorney-reviewed instrument a client reads, not of its
  authored source.
