---
title: "Firm Rules Repository"
description: "The private Forgejo repository a Firm binds to supply supplemental Agent Skills and instructions."
---

A Firm Admin or Owner creates a private repository in the Firm's recorded Forgejo organization and enters its name in
**Firm rules repository** on the Firm edit page. Navigator verifies the repository with a dedicated Forgejo reader bound
to that repository. The Firm detail page links to it. The organization name comes from the Firm's Forgejo record and can
differ from the Navigator Firm slug. The [Firm Library](firm-library.md) holds the Firm's Drafts and default retainer.

Put supplemental skills at `skills/<name>/SKILL.md` and shared Firm instructions in `AGENTS.md`. Run `navigator sync`
from the workspace root to refresh `.firm/<firm-slug>/` and link the skills under `.agents/skills/<firm-slug>/`. Each
Project receives only its owning Firm's links. Navigator defaults take precedence on name collisions.

If a checkout exists at `.firm/<firm-slug>/` for a different origin, move it outside `.firm/` and run sync again. This
preserves the existing checkout while sync clones the repository currently bound to the Firm.
