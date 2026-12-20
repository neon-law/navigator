---
title: "Firm Library"
description: "A Firm Library is a Firm's shared catalog of the Drafts and defaults its matters start from."
---

The [Firm](firm.md)'s shared catalog: the Drafts and defaults every matter of the Firm starts from, kept in the
repository `<firm-slug>/library` beside the Firm's [Project](project.md) repositories. `library` is therefore a reserved
Project code. A Firm changes its own templates and default retainer by committing to this repository, without a change
to Navigator. It is not a [Project Skill](project-skill.md): every matter of the Firm starts from it, and a Project's
own `drafts/` still overrides it code by code.

Code: `store::firm_library::sync`, `store::templates::resolve`, `model::workspace::RESERVED_PROJECT_CODES`.

The repository holds:

- `drafts/*.md` — [Drafts](draft.md) in the Project repository format, validated by the same rules.
- `clauses/library.yaml` — optional private [Clause](clause.md) versions. Firm and Project Drafts resolve their pinned
  versions here first; the required engagement arbitration Clause comes from the bundled catalog. A saved Draft body
  keeps its expanded wording and `clause_sources` pins.
- `retainers/library.yaml` — optional [Retainer Revisions](retainer-revision.md), pinned with `retainer: <key>@<n>`.
- Optional private Legal Plan configuration, applied with [the Legal Plan import](../legal-plans.md). Rates never leave
  the library and the Firm's database.
- `library.yaml` — a closed manifest. `retainer: <code>` names the [Template](template.md) every new matter of the Firm
  opens on; its `kind` must open a matter. An unknown key is refused.

Sync reads `main`'s HEAD and stores each Draft as a Firm-scoped `template` row pinned to its commit SHA and body digest.
One invalid Draft, an invalid manifest, or a retainer that names nothing refuses the whole sync, and the shared default
stays. A Template code resolves Project first, then the owning Firm, then Navigator's shared catalog; a Firm's rows are
never read for another Firm's Project. A Firm with no library, or an empty one, uses Navigator's shared catalog.

A court-date proposal can cite a Firm Library file by commit and path; see [Review court
dates](../deadline-proposals.md). Release checks, provisioning, and the sidebar link are in [Firm and Brand
administration](../firm-and-brand-administration.md#firm-library-releases); supplemental Agent Skills live in the [Firm
rules repository](firm-rules-repository.md).
