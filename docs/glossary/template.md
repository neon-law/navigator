---
title: "Template"
description: >-
  A Template is the authored Markdown file that supplies a Notation’s metadata, questionnaire, workflow, and body.
---

The authored Markdown file a [Notation](../notation.md#notation) is created from: the firm's drafted text plus the
machine that gathers what the text needs. It has four parts: **metadata**, **questionnaire**, **workflow**, and
**body**. A Project repository keeps it under `drafts/` (`templates/` is the alias spelling); Navigator's shared catalog
keeps it under `templates/`. A lawyer calls the same file a **[Draft](draft.md)**.

Code: `store::templates::Template`, `store::templates::resolve`, `store::templates::save_version`,
`store::templates::body_pinned_to`.

- **Metadata is a conceptual grouping, not a literal nested YAML key.** It names the top-level frontmatter keys that
  classify the file (`kind:`, jurisdiction, respondent); a `metadata:` mapping is malformed. The filename stem is the
  Template's stable code. The full anatomy is in [`notation`](../notation.md).
- A Template is versioned by append: `is_current` marks the live row and a change adds a row. Every Notation pins the
  exact row it was created from, so approved text never re-renders from a later revision.
- Each row carries `body_sha256`. A Project row also carries `source_commit_sha`, and the store refuses one without
  both; a [Firm Library](firm-library.md) row carries `firm_id` and both pins; a row of Navigator's shared catalog
  carries no commit. A code resolves Project, then owning Firm, then Navigator's shared catalog. Opening a Notation
  copies both pins onto it, and the renderer refuses a body whose bytes do not match the copied digest.

The table is `template`.
