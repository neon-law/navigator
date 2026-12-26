---
title: "Presentation"
description: "A Markdown-authored deck of teaching, speaking, or briefing material."
---

A Presentation is a Markdown deck for teaching, speaking, or briefing. The source declares `kind: presentation` and
follows the [slide outline](../frontmatter.md#the-kinds-of-file-and-what-each-one-declares).

Keep matter decks in the Project's Document store.

The public talks catalog and its presentations render anonymously under the firm's chrome at `/presentations`.

**Workshops are anonymous too.** The `/workshops` catalog page and the class material beneath `/workshops/{slug}` both
mount under the firm's chrome with no session boundary, alongside the talks. The repository is open source and the
classes teach the software it publishes, so gating them would put a login door in front of the one document explaining
how to run what anyone can already clone. The certificate `POST` keeps its own gate — who may *claim* a completion
certificate stays an authorization question even when the material is free to read.

Public presentation and workshop material is **repo-authored**. The markdown under
[`server/content/workshops/`](../../server/content/workshops/) is indexed by a hard-coded manifest in
[`portal::workshops::loader`](../../portal/src/workshops/loader.rs): a file the manifest does not name is not published
material, and frontmatter is stripped rather than read. That is deliberate rather than incidental, because two guards
assert the published material agrees with the repository and neither one survives a move into the database — one holds
every code slide byte-identical to the workspace file it cites, and one asserts the Operating workshop's Environment
Matrix names every key in `.env.example`
([`server/tests/deploy_workshop_environment.rs`](../../server/tests/deploy_workshop_environment.rs)). A slide is a claim
*about this repository*, so the repository is what checks it.

A [Workshop](workshop.md) is the matter someone enrols in, which may teach from the repo-authored material — two nouns,
deliberately.
