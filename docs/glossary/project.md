---
title: "Project"
description: "A Project is what clients call a Matter."
---

A **[Matter](matter.md)** in client English: the durable container every [Notation](../notation.md#notation) lives in. A
Project is always opened against an [Entity](entity.md) — a legal organization, or a `Human` entity for a solo natural
person — and every Notation belongs to exactly one Project. Both foreign keys (`entity_id`, `notations.project_id`) are
`NOT NULL`.

Code: `store::projects::Project`, `store::projects::open_matter`, `store::projects::transition_project_with_reason`,
`model::projects::is_valid_code`.

**Status.** The stored `status` is `open`, `closed`, or `archived`. An open Project reads `active` only under the
[Official](official.md) onboarding execution rule; before execution, a code beginning `navigator` reads `open` and every
other open Project reads [Pitch](pitch.md). Status changes only through the transition command; the descriptive `PATCH`
rejects `status`, so `closed_at` is derived in one place. A first close needs a pitch or active-matter reason. An
active-matter close requires a completed e-signature envelope tied to the onboarding notation; a pitch close requires an
offboarding document on file. See [Project lifecycle commands](../project-repositories.md#project-lifecycle-commands).

**Opening.** A firm matter needs an attesting attorney on the lawyer tier (`owner`, `admin`, or `lawyer`) as its lawyer
DRI; an Admin also needs Admin membership on the owning [Firm](firm.md). Opening creates an empty matter: no door
auto-creates a retainer. A self-serve founder's personal Project is `navigator-<person-id>` on Neon Law, with each
Nevada LLC as its own Notation; the owner files with Nevada and can request attorney help separately. A client's Profile
always links their personal Project and creates it the first time they open it.

**`project.code`** is lowercase letters, digits, and single hyphens, alphanumeric at both ends, at most 80 characters.
It is required at matter-open and stored exactly as supplied (after `store::projects::normalize_code`), because the
repository's `navigator.yaml`, the Drive folder name, and the Notion URL already name it. It is unique within its Firm
and, because `/app/projects/{code}` addresses one Project, across every Firm (`UNIQUE (code)`); a collision is a
conflict, never resolved by generation. The code is the matter's URL and its repository name, which is why it admits no
uppercase or underscores; the internal UUID appears in neither. It changes only through the rename command, which
records a [Project Code Rename](project-code-rename.md).

**`brand` and `firm_id`** record the [Brand](brand.md) and owning [Firm](firm.md); the Firm must wear the brand ([Firm
Brand](firm-brand.md)). **`onboarding_jurisdiction`** is the state whose law and arbitration seat an onboarding letter
names; `jurisdiction_id` governs the matter itself and derives the pooled IOLTA account.

**`source_state`** is derived, never stored: `store::project_surfaces::source_state` computes it from `repository_url`,
`forge_provisioned_at`, and `git_initialized_at` as `not_enabled`, `unknown`, `attached`, or `initialized`; `pending`
and `failed` are reserved.

**Checkout coordinates.** `navigator project gate --check` verifies the checkout's declared coordinates against the live
Project. Release preparation and `navigator project repository push` refresh them from the live Project and include the
manifest diff in the review.

**Documents.** The Project's one source repository (`<firm-slug>/<code>` on Forgejo) holds templates, the
[Portal](portal.md), and [Pointers](pointer.md), never legal files; see [Project
repositories](../project-repositories.md). Documents live in the private documents bucket under
`projects/<code>/documents` and as [Assets](asset.md). Drive is an ingest source only ([Matter
Folder](matter-folder.md), [Project Folder](project-folder.md)). Deleting a Project's rows never deletes its archives.

**Deletion.** A participating lawyer can permanently delete a Project closed for a pitch reason. A linked calendar must
finish [Project Calendar Retirement](project-calendar-retirement.md) first; a Navigator-generated offboarding letter
must first be preserved in a [Project Recovery Archive](project-recovery-archive.md); Legal Holds and references from
retained records block deletion.

The table is `project`.
