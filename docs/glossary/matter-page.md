---
title: "Matter Page"
description: >-
  A Matter Page is one page of a matter that a Project declares in its navigator.yaml and Navigator renders through each
  reader's own lens.
---

One page of a [Matter](matter.md), declared as a `pages:` entry in the Project [Repository](repository.md)'s
`navigator.yaml` and rendered at `/app/projects/{code}/{slug}`. An entry names a `slug`, a page `kind` (such as
`docket_deadline_board`), a `title`, an optional `draft` path, and its `lenses:` — the [Section](section.md) list each
[Lens](lens.md) shows, in order. Contract: [the gate](../gate.md#declaring-a-matter-page).

Code: `store::matter_pages::MatterPage`, `rules::pages::PageEntry`, `store::matter_pages::replace_for_project`.

- The page is composition, not code: the `kind` names a skeleton the gate checks (`Y021` shape, `D001`–`D005`
  composition), and the renderer sees only sections. A Markdown frontmatter `kind:` naming a page kind fails `S103`.
- `navigator project sync` stores the declared set with the Project, so a render never reads git.
- The reader's lens comes from their participation, re-checked on every request; a non-participant, an unknown slug, and
  a page with no face for the reader are the same 404.
- Built-in sections keep their own paths (`/app/projects/{code}/{section}`), and `Y021` reserves their slugs. Declared
  pages follow Overview and the workbench entries in Project navigation.
- A WhatsApp timeline names its filed export by `document_revision:` UUID and optional `media:` revisions, each with an
  optional RFC 3339 `created_at:`; it has a lawyer lens, and an [Evidence Share](evidence-share.md) grants an invited
  recipient access.

The table is `matter_page`.
