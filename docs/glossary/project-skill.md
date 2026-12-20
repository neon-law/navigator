---
title: "Project Skill"
description: "A Project Skill is a jurisdiction and practice-area playbook that bundles Notation codes."
---

One practice playbook in the catalog at `skills/<jurisdiction_code_lowercase>/<practice_area>.md`: a jurisdiction, a
practice area, a name, a version, and the [`Notation`](../notation.md#notation) `code`s it bundles. Running `navigator
project skill use` pins one onto a [Project](project.md)'s `navigator.yaml`, scaffolding each bundled Notation `code`
into `templates/` so an attorney does not assemble the shelf by hand.

Code: `rules::project_skill::ProjectSkill`.

For an agent procedure written for one matter, see [Project Agent Skill](project-agent-skill.md). Pinning a catalog
playbook updates the Project manifest and scaffolds its Notations. Agent procedures live in `.agents/skills/`.

The catalog directory is compiled into the `navigator` binary at build time, so `navigator project skill list/show` need
no network call or database connection. `jurisdiction` is validated offline against the seeded codes in
[`store/seeds/Jurisdiction.yaml`](../../store/seeds/Jurisdiction.yaml) — a free-text value or an unrecognized code fails
to parse. Pinning is by version string, not a Git commit: a Project's `navigator.yaml` records `{jurisdiction,
practice_area, version}`, and `navigator project skill status` (and `navigator project gate --check`, through the same
shared resolver) reports whether that pin still resolves against the compiled-in catalog.

The pinned pair is a [Kit](kit.md). When `navigator.yaml` names a live deployment, `navigator project skill use` also
writes the Kit version through to the matter row as `kit_version`, so the record survives a missing local checkout.

- Reference: [`docs/project-skills.md`](../project-skills.md)
