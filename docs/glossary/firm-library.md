---
title: "Firm Library"
description: "A Firm Library is the repository of Drafts and defaults every matter of one Firm starts from."
---

The Drafts and defaults every matter of one [Firm](firm.md) starts from, kept in the repository `library` in that Firm's
organization: `<firm-slug>/library`, beside the Firm's [Project](project.md) repositories. `library` is therefore a
reserved Project code (`cloud::workspace::RESERVED_PROJECT_CODES`). A Firm changes its own templates and its default
retainer by committing to this repository, without a change to Navigator.

The repository holds:

- Optional private Legal Plan configuration files — filing rules and the plan's negotiated rates — applied explicitly
  with [the Legal Plan import](../legal-plans.md). Rates never leave the library and the Firm's database.
- `drafts/*.md` — [Drafts](draft.md) in exactly the Project repository format, validated by the same rules.
- `clauses/library.yaml` — optional private [Clause](clause.md) versions in the shared catalog's YAML format. Drafts
  from the Firm and its Projects resolve their pinned versions here first. The required engagement arbitration Clause
  comes from the bundled catalog. A saved Draft body keeps its expanded wording and `clause_sources` pins.
- `retainers/library.yaml` — optional [Retainer Revisions](retainer-revision.md): each Brand's versioned fee terms,
  pinned by onboarding Drafts with `retainer: <key>@<n>`.
- `library.yaml` — a closed manifest. `retainer: <code>` names the [Template](template.md) every new matter of the Firm
  opens on: a Draft in the library, or a shared-catalog code. Its `kind` must open a matter. An unknown key is refused.

`navigator sync` checks out the Firm Library separately when the Firm has a distinct rules repository. The release
preview and live release check the bound library and its `main` branch with the cached Forgejo credential. A missing
binding, empty repository, unverified `main`, or refused credential holds the release. Forgejo can return a 404 for an
absent or hidden repository. Use `navigator site firm library --host <host>` to inspect the binding and ask a Firm
administrator to verify the repository and restore access. A Firm administrator can provision a missing Library with
`navigator site firm provision-forgejo <firm-slug> --library --host <host>`. Navigator initializes an empty repository
with the default Library manifest and reports the verified `main` commit. It preserves the contents of an existing
Library.

The `navigator project gate --offline` command and local rendering read Clauses from the library checkout in the same
Firm namespace as the Project's synced rules. A Project without a synced Firm link can resolve shared Clauses offline.

`store::firm_library::sync` reads the library at `main`'s HEAD from the repository store, the same read a Project
repository's Drafts get, and persists each Draft as a Firm-scoped `template` row (`template.firm_id`) pinned to its
commit SHA and body digest. Byte-identical Drafts write nothing. One invalid Draft, an invalid manifest, or a retainer
that names nothing refuses the whole sync, and the door that asked keeps the shared default.

A Template code resolves Project first, then the Firm that owns the Project (`project.firm_id`), then the shared catalog
(`store::templates::resolve`). A Firm's rows are never read for another Firm's Project and never listed as the shared
catalog. The lawyer retainer form (`/app/lawyer/retainers/new`) offers the Firm's onboarding Drafts and selects its
`retainer`; the client start door opens on that `retainer` instead of the service's mapped template. A Firm with no
library repository, or one with no commits, behaves exactly as before.

Every Firm member's `/app` sidebar lists **Library** under FIRM. It opens the library repository on the Firm's Forgejo
in a new tab, or shows "Not provisioned" when the Firm has no [Forgejo Organization](forgejo-organization.md). A client
sees no such item.

The Firm configures supplemental Agent Skills and instructions in its [Firm rules repository](firm-rules-repository.md).

A court-date proposal can cite an existing file in the Firm Library by its commit and path. Navigator verifies that it
matches a filed Project record or archived Authority and preserves the cited page and highlights in the proposal
revision. See [Review court dates](../deadline-proposals.md).

**Not a [Project Skill](project-skill.md).** A Project Skill is a jurisdiction and practice-area playbook one matter
chooses and pins in its own `navigator.yaml`. The Firm Library is not chosen per matter: it is what every matter of that
Firm starts from, and a Project's own `drafts/` still overrides it code by code.

- Code: [`store::firm_library`](../../store/src/firm_library.rs) · [`store::templates`](../../store/src/templates.rs)
