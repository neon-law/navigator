---
title: "Firm Rules Repository"
description: "The private Forgejo repository a Firm binds to supply supplemental Agent Skills and instructions."
---

A Firm Admin or Owner creates a private repository in the Firm's recorded Forgejo organization and enters its name in
**Firm rules repository** on the Firm edit page. Navigator verifies the repository with a dedicated Forgejo reader bound
to that repository. The Firm detail page links to it. The organization name comes from the Firm's Forgejo record and can
differ from the Navigator Firm slug. The [Firm Library](firm-library.md) is the Firm's shared catalog of Drafts and
defaults. A Firm can name its Firm Library, `library`, as the rules repository so skills, Drafts, and Clauses live in
one repository; `navigator sync` then keeps a single checkout under `.firm/<firm-slug>/`.

Put supplemental skills at `skills/<name>/SKILL.md` and shared Firm instructions in `AGENTS.md`. Run `navigator sync`
from the workspace root to refresh `.firm/<firm-slug>/` and link the skills under `.agents/skills/<firm-slug>/`. Each
Project receives only its owning Firm's links. A same-named Firm skill governs over the Navigator default for that
Firm's Projects. A workspace where every checkout resolves to the same Firm also uses its override for the workspace
link. The Navigator default stays readable under `.agents/skills/<skill>/`.

If a checkout exists at `.firm/<firm-slug>/` for a different origin, move it outside `.firm/` and run sync again. This
preserves the existing checkout while sync clones the repository currently bound to the Firm.
