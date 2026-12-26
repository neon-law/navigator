---
title: "Project"
description: "A legal matter for one Entity."
---

A **[matter](matter.md)** for one [Entity](entity.md), including a `Human` entity for an individual. It holds the
[retainer](engagement--retainer.md), client [uploads](client-submissions.md), and work product such as
[presentations](presentation.md), [timelines](matter-timeline.md), memos, and demand letters. Each
[Notation](notation.md) belongs to one Project.

Code: `store::projects::Project`, `store::projects::open_matter`, `store::projects::transition_project_with_reason`,
`model::projects::is_valid_code`.

**Opening.** On a Firm matter, an attesting `owner`, `admin`, or `lawyer` serves as the [Lawyer
DRI](directly-responsible-individual-dri.md). An Admin needs Admin membership in the owning [Firm](firm.md). The matter
opens before its retainer. See [self-serve access](../access-model.md) for personal Projects.

**Lifecycle.** Stored status is `open`, `closed`, or `archived`. An open Project reads `active` once Navigator verifies
the executed retainer under the [Official](official.md) rule. Until then, it reads [Pitch](pitch.md), or `open` if its
code starts with `navigator`. A first close requires the reason for closing a pitch or active matter. An active matter
needs a completed onboarding envelope. A pitch needs an [offboarding](offboarding.md) document. Only the [lifecycle
commands](../project-repositories.md#project-lifecycle-commands) change status and derive `closed_at`.

**Code.** A globally unique code of up to 80 lowercase letters, digits, and single hyphens, with alphanumeric ends.
Navigator normalizes the supplied code and rejects collisions. The code keys the matter URL, repository, Drive folder,
and Notion URL. Changes require a [Project Code Rename](project-code-rename.md).

**Firm and billing.** The owning Firm must wear the Project's [Brand](brand.md) through a [Firm Brand](firm-brand.md).
`onboarding_jurisdiction` sets the retainer's governing law and arbitration seat. The matter's `jurisdiction_id`
determines its trust account for [billing](../stripe-billing.md#stripe-draft-routing).

**Repository.** The [Project repository](../project-repositories.md) holds [Templates](template.md) and
[Pointers](pointer.md). The repository URL, forge provisioning, and Git initialization determine `source_state` as
`not_enabled`, `unknown`, `attached`, or `initialized`. `pending` and `failed` are reserved. The checkout gate verifies
coordinates against the live Project. Release preparation and repository push refresh them for review.
`navigator_version` is the [Navigator version the repository
pins](../project-repositories.md#the-navigator-version-a-project-uses), or empty while it is unknown.

**Documents.** Legal files live in private storage as [Assets](asset.md). [Drive ingest](drive-ingest.md) admits files
from Google Drive. Archives survive deletion of the Project's rows.

**Deletion.** A participating lawyer may delete a Project closed for a pitch reason after [calendar
retirement](project-calendar-retirement.md) and preservation of any Navigator-generated offboarding letter in a [Project
Recovery Archive](project-recovery-archive.md). [Legal Holds](legal-hold.md) and retained references bar deletion.

The table is `project`.
